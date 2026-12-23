//! Windows notification-area host.
//!
//! The tray icon is created and pumped on its own thread. It owns a hidden
//! top-level window so Explorer can deliver callback messages even while the
//! main KuaiTie window is hidden. Menu commands are forwarded together with a
//! repaint wake-up; nothing here polls the UI thread.

#[cfg(feature = "desktop")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    ShowMain,
    QuickSearch,
    AddNote,
    Settings,
    Quit,
}

#[cfg(all(feature = "desktop", windows))]
mod imp {
    use super::TrayEvent;
    use anyhow::{anyhow, Result};
    use std::mem::size_of;
    use std::sync::mpsc::{self, Sender};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO,
        NIIF_NOSOUND, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NOTIFYICONDATAW,
        NOTIFYICONDATAW_0, NOTIFYICON_VERSION_4,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
        GetWindowLongPtrW, PostMessageW, RegisterClassW, RegisterWindowMessageW,
        SetForegroundWindow, SetWindowLongPtrW, TrackPopupMenu, TranslateMessage, CW_USEDEFAULT,
        GWLP_USERDATA, MF_SEPARATOR, MF_STRING, TPM_BOTTOMALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
        WM_APP, WM_CANCELMODE, WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL,
        WM_RBUTTONUP, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    const TRAY_WINDOW_CLASS: &str = "KuaiTieTrayHost";
    const TRAY_CALLBACK: u32 = WM_APP + 1;
    const TRAY_WAKE: u32 = WM_APP + 2;
    const TRAY_REBUILD: u32 = WM_APP + 3;
    const NIN_SELECT: u32 = 0x400;
    const MENU_OPEN: u32 = 1;
    const MENU_QUICK: u32 = 2;
    const MENU_ADD: u32 = 3;
    const MENU_SETTINGS: u32 = 4;
    const MENU_QUIT: u32 = 9;

    enum Request {
        Stop,
        Notify { title: String, body: String },
    }

    pub struct Tray {
        tx: Sender<Request>,
        hwnd: isize,
        join: Option<JoinHandle<()>>,
    }

    struct TrayProcState {
        ctx: eframe::egui::Context,
        events: Sender<TrayEvent>,
        /// Id of the Explorer "TaskbarCreated" broadcast. Explorer sends it
        /// with `SendMessage`, so it reaches `tray_proc` while `run` is waiting
        /// in `GetMessageW` and is never returned by `GetMessageW` itself.
        taskbar_created: u32,
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn icon_handle() -> *mut std::ffi::c_void {
        let png: &[u8] = include_bytes!("../../../assets/kuaitie.png");
        // Since Windows Vista user32 accepts PNG-compressed icon resources, so
        // the tray uses the same icon as the window without a second build
        // dependency or a generated .ico file.
        unsafe {
            CreateIconFromResourceEx(png.as_ptr(), png.len() as u32, 1, 0x0003_0000, 32, 32, 0)
        }
    }

    fn empty_nid(hwnd: HWND, hicon: *mut std::ffi::c_void) -> NOTIFYICONDATAW {
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.hIcon = hicon;
        nid
    }

    fn send_event(state: &TrayProcState, event: TrayEvent) {
        let _ = state.events.send(event);
        // Quit also needs a wake-up: a hidden window receives no redraws. It
        // is shown briefly so the UI loop can process the queued exit.
        crate::platform::window::reveal_if_hidden(event == TrayEvent::QuickSearch);
        state.ctx.request_repaint();
    }

    /// # Safety
    ///
    /// The returned pointer is valid only while `GWLP_USERDATA` still holds it:
    /// the tray thread clears that slot before `Box::from_raw`, and this
    /// procedure runs on the same thread, so the pointer must not be stored
    /// beyond the current callback.
    unsafe fn state_of(hwnd: HWND) -> Option<*const TrayProcState> {
        let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayProcState;
        if raw.is_null() {
            None
        } else {
            Some(raw)
        }
    }

    unsafe fn append(menu: *mut std::ffi::c_void, id: usize, label: &str) {
        let text = wide(label);
        AppendMenuW(menu, MF_STRING, id, text.as_ptr());
    }

    unsafe fn show_menu(hwnd: HWND, state: &TrayProcState) {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        append(menu, MENU_OPEN as usize, "打开 KuaiTie");
        append(menu, MENU_QUICK as usize, "快速搜索");
        append(menu, MENU_ADD as usize, "添加记录");
        append(menu, MENU_SETTINGS as usize, "设置…");
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        append(menu, MENU_QUIT as usize, "退出 KuaiTie");
        let mut point = POINT { x: 0, y: 0 };
        GetCursorPos(&mut point);
        SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            point.x,
            point.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        if command != 0 {
            let event = match command as u32 {
                MENU_OPEN => Some(TrayEvent::ShowMain),
                MENU_QUICK => Some(TrayEvent::QuickSearch),
                MENU_ADD => Some(TrayEvent::AddNote),
                MENU_SETTINGS => Some(TrayEvent::Settings),
                MENU_QUIT => Some(TrayEvent::Quit),
                _ => None,
            };
            if let Some(event) = event {
                send_event(state, event);
            }
        }
    }

    unsafe extern "system" fn tray_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // Explorer announces a restarted taskbar with a broadcast that is
        // delivered straight to this procedure. Hand it to the message loop as
        // a posted message so the icon is re-added from `run`.
        if let Some(state) = state_of(hwnd) {
            if (*state).taskbar_created != 0 && msg == (*state).taskbar_created {
                PostMessageW(hwnd, TRAY_REBUILD, 0, 0);
                return 0;
            }
        }
        if msg == TRAY_CALLBACK {
            if let Some(state) = state_of(hwnd) {
                let state = &*state;
                // NOTIFYICON_VERSION_4 puts the notification code in the low
                // word of lParam; older shells put the mouse message there.
                let event = (lparam as u32) & 0xFFFF;
                if event == WM_CONTEXTMENU || event == WM_RBUTTONUP {
                    show_menu(hwnd, state);
                } else if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK || event == NIN_SELECT
                {
                    send_event(state, TrayEvent::ShowMain);
                }
            }
            return 0;
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn notify(hwnd: HWND, hicon: *mut std::ffi::c_void, title: &str, body: &str) {
        let mut nid = empty_nid(hwnd, hicon);
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = NIIF_INFO | NIIF_NOSOUND;
        for (dst, src) in nid.szInfoTitle.iter_mut().zip(title.encode_utf16()) {
            *dst = src;
        }
        for (dst, src) in nid.szInfo.iter_mut().zip(body.encode_utf16()) {
            *dst = src;
        }
        unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    /// Remove the notification icon for `hwnd`/uID 1.
    ///
    /// `Shell_NotifyIconW` may be called from any thread, so shutdown removes
    /// the icon itself instead of depending on the worker thread reaching the
    /// end of `run`. If the worker is stuck (for example inside the modal
    /// `TrackPopupMenu` loop) and is later detached, the icon would otherwise
    /// stay in the notification area as a dead, unresponsive entry.
    fn remove_icon(hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        let mut nid = empty_nid(hwnd as HWND, std::ptr::null_mut());
        nid.uFlags = 0;
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    fn run(
        ctx: eframe::egui::Context,
        events: Sender<TrayEvent>,
        rx: mpsc::Receiver<Request>,
        ready: Sender<std::result::Result<isize, String>>,
    ) {
        let class = wide(TRAY_WINDOW_CLASS);
        let title = wide("KuaiTie Tray");
        let hwnd = unsafe {
            let hinstance = GetModuleHandleW(std::ptr::null());
            let class = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(tray_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class.as_ptr(),
            };
            RegisterClassW(&class);
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.lpszClassName,
                title.as_ptr(),
                WS_POPUP,
                CW_USEDEFAULT,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinstance,
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            let _ = ready.send(Err(format!(
                "创建托盘宿主窗口失败：{}",
                std::io::Error::last_os_error()
            )));
            return;
        }
        let hicon = icon_handle();
        if hicon.is_null() {
            unsafe {
                DestroyWindow(hwnd);
            }
            let _ = ready.send(Err("无法从内嵌 PNG 创建托盘图标".into()));
            return;
        }
        // Explorer broadcasts a registered window message after it restarts.
        // Every icon was dropped with the old taskbar, so the tray has to add
        // its icon again or it disappears until the process is restarted.
        let taskbar_created = wide("TaskbarCreated");
        let wm_taskbar_created = unsafe { RegisterWindowMessageW(taskbar_created.as_ptr()) };
        let state = Box::new(TrayProcState {
            ctx,
            events,
            taskbar_created: wm_taskbar_created,
        });
        let state_ptr = Box::into_raw(state);
        let mut nid = empty_nid(hwnd, hicon);
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        nid.uCallbackMessage = TRAY_CALLBACK;
        for (dst, src) in nid.szTip.iter_mut().zip("KuaiTie · 快贴".encode_utf16()) {
            *dst = src;
        }
        let added = unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            Shell_NotifyIconW(NIM_ADD, &nid) != 0
        };
        if !added {
            let err = std::io::Error::last_os_error();
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let _ = Box::from_raw(state_ptr);
                DestroyIcon(hicon);
                DestroyWindow(hwnd);
            }
            let _ = ready.send(Err(format!("系统托盘图标添加失败：{err}")));
            return;
        }
        let mut versioned = nid;
        versioned.Anonymous = NOTIFYICONDATAW_0 {
            uVersion: NOTIFYICON_VERSION_4,
        };
        unsafe {
            Shell_NotifyIconW(NIM_SETVERSION, &versioned);
        }
        let _ = ready.send(Ok(hwnd as isize));
        // A startup timeout may already have queued Request::Stop before the
        // owner knows the HWND. Wake this message loop once after publishing
        // readiness so that queued requests are drained even in that race.
        unsafe {
            PostMessageW(hwnd, TRAY_WAKE, 0, 0);
        }
        loop {
            let mut msg = unsafe { std::mem::zeroed() };
            let got = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
            if got <= 0 {
                break;
            }
            // `tray_proc` forwards the Explorer broadcast here as TRAY_REBUILD
            // (a sent message never surfaces from GetMessageW itself); the raw
            // id is kept as well in case a shell delivers it as a normal one.
            if msg.message == TRAY_REBUILD
                || (wm_taskbar_created != 0 && msg.message == wm_taskbar_created)
            {
                // Re-adding restores the pre-restart icon; the shell also needs
                // the version-4 callback layout re-applied for the new instance.
                unsafe {
                    Shell_NotifyIconW(NIM_ADD, &nid);
                    Shell_NotifyIconW(NIM_SETVERSION, &versioned);
                }
                continue;
            }
            if msg.message == TRAY_WAKE {
                let mut stop = false;
                loop {
                    match rx.try_recv() {
                        Ok(Request::Stop) => {
                            stop = true;
                            break;
                        }
                        Ok(Request::Notify { title, body }) => {
                            notify(hwnd, hicon, &title, &body);
                        }
                        Err(mpsc::TryRecvError::Empty) => break,
                        Err(mpsc::TryRecvError::Disconnected) => {
                            stop = true;
                            break;
                        }
                    }
                }
                if stop {
                    break;
                }
                continue;
            }
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        unsafe {
            let mut remove = empty_nid(hwnd, hicon);
            remove.uFlags = 0;
            Shell_NotifyIconW(NIM_DELETE, &remove);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = Box::from_raw(state_ptr);
            DestroyIcon(hicon);
            DestroyWindow(hwnd);
        }
    }

    impl Tray {
        pub fn new(ctx: eframe::egui::Context, events: Sender<TrayEvent>) -> Result<Self> {
            let (tx, rx) = mpsc::channel();
            let (ready_tx, ready_rx) = mpsc::channel();
            let join = thread::Builder::new()
                .name("kuaitie-tray".into())
                .spawn(move || run(ctx, events, rx, ready_tx))
                .map_err(|e| anyhow!("启动托盘线程失败：{e}"))?;
            match ready_rx.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(hwnd)) => Ok(Self {
                    tx,
                    hwnd,
                    join: Some(join),
                }),
                Ok(Err(message)) => {
                    let _ = join.join();
                    Err(anyhow!(message))
                }
                Err(_) => {
                    let _ = tx.send(Request::Stop);
                    // The UI must not hang forever if native startup failed
                    // before an HWND was published and the worker never wakes.
                    wait_for_shutdown(join, Duration::from_millis(500));
                    Err(anyhow!("托盘服务未响应"))
                }
            }
        }

        pub fn notify(&self, title: &str, body: &str) {
            let _ = self.tx.send(Request::Notify {
                title: title.to_string(),
                body: body.to_string(),
            });
            unsafe {
                PostMessageW(self.hwnd as HWND, TRAY_WAKE, 0, 0);
            }
        }
    }

    impl Drop for Tray {
        fn drop(&mut self) {
            let _ = self.tx.send(Request::Stop);
            unsafe {
                // Cancel a menu that is (or is about to be) open: `TrackPopupMenu`
                // runs its own modal loop inside `tray_proc`, so without this the
                // worker cannot return to `GetMessageW` to see TRAY_WAKE.
                let _ = PostMessageW(self.hwnd as HWND, WM_CANCELMODE, 0, 0);
                let _ = PostMessageW(self.hwnd as HWND, TRAY_WAKE, 0, 0);
            }
            if let Some(join) = self.join.take() {
                wait_for_shutdown(join, Duration::from_millis(500));
            }
            // The worker removes the icon at the end of `run`; if it had to be
            // detached (stuck menu, failed wake, 500 ms timeout) that cleanup
            // never runs and the notification area keeps a dead icon. Removing
            // it here is idempotent for the normal path.
            remove_icon(self.hwnd);
        }
    }

    fn wait_for_shutdown(join: JoinHandle<()>, timeout: Duration) {
        let until = std::time::Instant::now() + timeout;
        while !join.is_finished() && std::time::Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
        // Dropping an unfinished join handle detaches the tiny host thread;
        // importantly, UI shutdown cannot wait forever on a failed Win32 wake.
        if join.is_finished() {
            let _ = join.join();
        }
    }
}

#[cfg(all(feature = "desktop", windows))]
pub use imp::Tray;

#[cfg(all(feature = "desktop", not(windows)))]
pub struct Tray;
#[cfg(all(feature = "desktop", not(windows)))]
impl Tray {
    pub fn new(
        _ctx: eframe::egui::Context,
        _events: std::sync::mpsc::Sender<TrayEvent>,
    ) -> Result<Self, anyhow::Error> {
        Err(anyhow::anyhow!("系统托盘仅支持 Windows"))
    }
    pub fn notify(&self, _title: &str, _body: &str) {}
}
