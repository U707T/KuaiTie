//! Windows clipboard, hotkey registration and synthetic Ctrl+V. None of these
//! operations changes uTools or its data. Non-Windows builds keep pure helpers
//! testable but cannot run the desktop entry point.

#[cfg(feature = "desktop")]
use anyhow::{anyhow, bail, Result};

#[cfg(feature = "desktop")]
pub enum ClipboardData {
    Text(String),
    Image {
        width: usize,
        height: usize,
        rgba: Vec<u8>,
    },
}

/// Clipboard access can briefly fail while another process owns it. Only the
/// open/retry boundary is retried; clipboard contents are never logged.
#[cfg(feature = "desktop")]
pub fn set_clipboard(data: ClipboardData) -> Result<()> {
    let mut last = None;
    for attempt in 0..6 {
        let mut clip = match arboard::Clipboard::new() {
            Ok(c) => c,
            Err(e) => {
                last = Some(e.to_string());
                if attempt < 5 {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                continue;
            }
        };
        let result = match &data {
            ClipboardData::Text(text) => clip.set_text(text.clone()).map_err(|e| e.to_string()),
            ClipboardData::Image {
                width,
                height,
                rgba,
            } => clip
                .set_image(arboard::ImageData {
                    width: *width,
                    height: *height,
                    bytes: rgba.as_slice().into(),
                })
                .map_err(|e| e.to_string()),
        };
        if result.is_ok() {
            return Ok(());
        }
        last = result.err();
        if attempt < 5 {
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }
    Err(anyhow!(
        "剪贴板正被其他程序占用：{}",
        last.unwrap_or_default()
    ))
}

/// Read plain text from the system clipboard for hotkey-launched search and
/// note entry. Non-text clipboard formats are intentionally ignored; contents
/// are never logged or persisted unless the user saves a note.
#[cfg(feature = "desktop")]
pub fn read_clipboard_text() -> Option<String> {
    let mut clip = arboard::Clipboard::new().ok()?;
    clip.get_text().ok()
}

#[cfg(all(feature = "desktop", windows))]
pub fn paste_foreground() -> bool {
    // The caller already waited for the OS to hide KuaiTie's window and to give
    // focus back to the previous application.
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::KEYBDINPUT;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_KEYBOARD, KEYEVENTF_KEYUP, VK_CONTROL, VK_V,
    };
    // Never inject V while a physical modifier is down: Ctrl/Alt+V is a
    // different shortcut and would act on the wrong window.
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RMENU,
        VK_RSHIFT, VK_RWIN,
    };
    let held = || {
        [
            VK_LSHIFT,
            VK_RSHIFT,
            VK_LCONTROL,
            VK_RCONTROL,
            VK_LMENU,
            VK_RMENU,
            VK_LWIN,
            VK_RWIN,
        ]
        .into_iter()
        .any(|k| unsafe { GetAsyncKeyState(i32::from(k)) } < 0)
    };
    // The hotkey chord is normally still held when the paste is scheduled, so
    // wait up to ~400 ms for the user to release it instead of dropping the
    // paste silently.
    for _ in 0..20 {
        if !held() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if held() {
        return false;
    }
    let key = |vk: u16, flags: u32| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [
        key(VK_CONTROL, 0),
        key(VK_V, 0),
        key(VK_V, KEYEVENTF_KEYUP),
        key(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
    sent as usize == inputs.len()
}

/// Non-Windows desktop builds keep the same call site; there is no synthetic
/// Ctrl+V to send, so the copy still happens and only the paste is skipped.
#[cfg(all(feature = "desktop", not(windows)))]
pub fn paste_foreground() -> bool {
    false
}

/// Native window visibility helpers for the single KuaiTie viewport.
///
/// `ViewportCommand::Visible` goes through winit's flag machinery, which has
/// proven unreliable when the same window is repeatedly hidden and re-shown
/// from a hidden state on Windows. These small Win32 wrappers are used for the
/// actual show/hide step; egui still owns the window and the native events
/// (WM_SHOWWINDOW, WM_SIZE, WM_ACTIVATE) update winit's state in response.
#[cfg(all(feature = "desktop", windows))]
pub mod window {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::sync::atomic::{AtomicIsize, Ordering};

    static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);

    pub fn set_main(hwnd: isize) {
        use windows_sys::Win32::UI::WindowsAndMessaging::IsWindow;
        // The HWND is published on the first frame and used later by the hotkey
        // and tray threads. A destroyed (or recycled) handle must never be
        // stored: those threads would then act on an unrelated window.
        if hwnd != 0 && unsafe { IsWindow(hwnd as _) } == 0 {
            return;
        }
        MAIN_HWND.store(hwnd, Ordering::SeqCst);
    }

    /// Drop the published handle once the native window is gone, so a later
    /// hotkey or tray command cannot target a stale/rewritten HWND value.
    ///
    /// The viewport teardown calls this; the attribute keeps the bin crate
    /// warning-free until that call site exists.
    #[allow(dead_code)]
    pub fn clear_main() {
        MAIN_HWND.store(0, Ordering::SeqCst);
    }

    pub fn main() -> isize {
        MAIN_HWND.load(Ordering::SeqCst)
    }

    pub fn hwnd_of(frame: &eframe::Frame) -> Option<isize> {
        let handle = frame.window_handle().ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
            _ => None,
        }
    }

    /// Called from the hotkey/tray threads when they receive a command. A
    /// window hidden through winit stops receiving redraws, so `ctx.request_repaint()`
    /// alone cannot wake it. Showing the native window first restarts the paint
    /// loop; the queued command is then consumed by the next `update`.
    pub fn reveal_if_hidden(topmost: bool) -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;
        let hwnd = main();
        if hwnd == 0 {
            return false;
        }
        if unsafe { IsWindowVisible(hwnd as _) } == 0 {
            show(hwnd, topmost);
            focus(hwnd);
            true
        } else {
            false
        }
    }

    /// Show the window without activating it (the caller can then focus it
    /// explicitly). `topmost` requests the floating overlay level.
    pub fn show(hwnd: isize, topmost: bool) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, ShowWindowAsync, HWND_NOTOPMOST, HWND_TOPMOST, SWP_ASYNCWINDOWPOS,
            SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_SHOW,
        };
        unsafe {
            // The hotkey/tray threads call these helpers while the UI thread may
            // be inside its own window call, so never block on a synchronous
            // cross-thread window message.
            ShowWindowAsync(hwnd as _, SW_SHOW);
            SetWindowPos(
                hwnd as _,
                if topmost {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                },
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_ASYNCWINDOWPOS,
            );
        }
    }

    pub fn hide(hwnd: isize) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, ShowWindowAsync, HWND_NOTOPMOST, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE,
            SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE,
        };
        unsafe {
            SetWindowPos(
                hwnd as _,
                HWND_NOTOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_ASYNCWINDOWPOS,
            );
            ShowWindowAsync(hwnd as _, SW_HIDE);
        }
    }

    /// Bring the window to the foreground even when the foreground window
    /// belongs to another process. Windows allows this because the hotkey was
    /// just pressed (our thread received the foreground-lock permission).
    pub fn focus(hwnd: isize) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            BringWindowToTop, GetForegroundWindow, IsIconic, SetForegroundWindow, ShowWindowAsync,
            SW_RESTORE,
        };
        unsafe {
            if IsIconic(hwnd as _) != 0 {
                ShowWindowAsync(hwnd as _, SW_RESTORE);
            }
            if GetForegroundWindow() != hwnd as _ {
                BringWindowToTop(hwnd as _);
                SetForegroundWindow(hwnd as _);
            }
        }
    }

    /// Per-monitor centred position and size for the floating search overlay.
    pub fn place(hwnd: isize, width: f32, height: f32, top_fraction: f32, ppp: f32) {
        use windows_sys::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SetWindowPos, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
            SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOZORDER,
        };
        unsafe {
            let w = (width * ppp).round() as i32;
            let h = (height * ppp).round() as i32;
            // Centre on the display that owns the window, not on the whole
            // virtual desktop: on a multi-monitor setup the virtual desktop
            // centre falls into the seam between two screens.
            let mut work: Option<(i32, i32, i32, i32)> = None;
            if hwnd != 0 {
                let monitor = MonitorFromWindow(hwnd as _, MONITOR_DEFAULTTONEAREST);
                if !monitor.is_null() {
                    let mut info: MONITORINFO = std::mem::zeroed();
                    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                    if GetMonitorInfoW(monitor, &mut info) != 0 {
                        let rc = info.rcWork;
                        work = Some((rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top));
                    }
                }
            }
            // No usable monitor (or no HWND yet): keep the virtual-desktop
            // calculation so the overlay still lands somewhere sensible.
            let (left, top, area_w, area_h) = match work {
                Some(area) => area,
                None => (
                    GetSystemMetrics(SM_XVIRTUALSCREEN),
                    GetSystemMetrics(SM_YVIRTUALSCREEN),
                    GetSystemMetrics(SM_CXVIRTUALSCREEN),
                    GetSystemMetrics(SM_CYVIRTUALSCREEN),
                ),
            };
            let x = left + ((area_w - w) / 2).max(0);
            let y = top + (((area_h - h) as f32) * top_fraction).max(0.0) as i32;
            SetWindowPos(
                hwnd as _,
                std::ptr::null_mut(),
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }
}

#[cfg(feature = "desktop")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyAction {
    Search,
    Add,
}

/// Global shortcuts live on a dedicated message-loop thread. `RegisterHotKey`
/// delivers `WM_HOTKEY` to that thread's queue, and the thread wakes egui
/// directly instead of relying on a hidden window being repainted on a timer.
/// This is what keeps Ctrl+Alt+Space responsive after the main window is closed
/// to the tray.
#[cfg(all(feature = "desktop", windows))]
mod win_hotkey {
    use super::HotkeyAction;
    use crate::hotkeys::{self, Chord};
    use anyhow::{anyhow, Result};
    use std::sync::mpsc::{self, Sender};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, PeekMessageW, PostThreadMessageW, TranslateMessage, MSG,
        PM_NOREMOVE, WM_HOTKEY,
    };

    /// Thread message used to wake the hotkey loop when the UI submits a new
    /// chord or asks the thread to stop.
    const WAKE: u32 = 0x8000 + 21;

    enum Request {
        Register {
            slot: usize,
            label: String,
            reply: Sender<Result<(), String>>,
        },
        Stop,
    }

    pub struct Hotkey {
        tx: Sender<Request>,
        thread_id: u32,
        join: Option<JoinHandle<()>>,
    }

    fn modifiers(chord: Chord) -> u32 {
        let mut mods = MOD_NOREPEAT;
        if chord.ctrl {
            mods |= MOD_CONTROL;
        }
        if chord.alt {
            mods |= MOD_ALT;
        }
        if chord.shift {
            mods |= MOD_SHIFT;
        }
        mods
    }

    fn apply(
        current: &mut [Option<(Chord, u32)>; 2],
        slot: usize,
        label: &str,
    ) -> Result<(), String> {
        if slot >= current.len() {
            return Err("热键槽位无效".into());
        }
        let chord = hotkeys::parse(label).ok_or_else(|| "热键格式无效".to_string())?;
        if !chord.ctrl && !chord.alt && !chord.shift {
            return Err("热键需要 Ctrl、Alt 或 Shift 修饰键".into());
        }
        let Some(vk) = hotkeys::vk(chord) else {
            return Err("不支持的热键，请使用字母、数字、F1–F12 或 Space".into());
        };
        if current
            .iter()
            .enumerate()
            .any(|(i, other)| i != slot && other.is_some_and(|(c, _)| c == chord))
        {
            return Err(format!("两个全局热键不能相同：{label}"));
        }
        let id = (slot + 1) as i32;
        let previous = current[slot];
        if previous.is_some() {
            unsafe {
                UnregisterHotKey(std::ptr::null_mut(), id);
            }
            current[slot] = None;
        }
        let registered = unsafe { RegisterHotKey(std::ptr::null_mut(), id, modifiers(chord), vk) };
        if registered == 0 {
            let error = std::io::Error::last_os_error();
            let restored = if let Some((old, old_vk)) = previous {
                let ok =
                    unsafe { RegisterHotKey(std::ptr::null_mut(), id, modifiers(old), old_vk) }
                        != 0;
                if ok {
                    current[slot] = Some((old, old_vk));
                }
                ok
            } else {
                false
            };
            let reason = if error.raw_os_error() == Some(1409) {
                format!("热键已被其他程序占用：{label}")
            } else {
                format!("无法注册热键 {label}：{error}")
            };
            return Err(if restored {
                format!("{reason}，已恢复原热键")
            } else {
                reason
            });
        }
        current[slot] = Some((chord, vk));
        Ok(())
    }

    fn run(
        ctx: eframe::egui::Context,
        events: Sender<HotkeyAction>,
        rx: mpsc::Receiver<Request>,
        ready: Sender<u32>,
    ) {
        use windows_sys::Win32::System::Threading::GetCurrentThreadId;
        // A thread has no message queue until it calls a message function.
        // Create it BEFORE publishing the thread id; otherwise the first
        // `PostThreadMessageW(WAKE)` from the UI thread is lost and the first
        // RegisterHotKey request waits forever.
        let mut probe: MSG = unsafe { std::mem::zeroed() };
        unsafe {
            PeekMessageW(&mut probe, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
        }
        let _ = ready.send(unsafe { GetCurrentThreadId() });
        let mut current: [Option<(Chord, u32)>; 2] = [None, None];
        loop {
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            let got = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
            if got <= 0 {
                break;
            }
            if msg.message == WM_HOTKEY {
                let action = match msg.wParam as i32 {
                    1 => Some(HotkeyAction::Search),
                    2 => Some(HotkeyAction::Add),
                    _ => None,
                };
                if let Some(action) = action {
                    let _ = events.send(action);
                    // A winit window hidden with ShowWindow(SW_HIDE) stops
                    // receiving RedrawRequested on Windows. Showing it natively
                    // before the repaint lets the UI thread process the queued
                    // action; the UI state machine then sets final size/level.
                    super::window::reveal_if_hidden(action == HotkeyAction::Search);
                    ctx.request_repaint();
                }
                continue;
            }
            if msg.message == WAKE {
                let mut stop = false;
                loop {
                    match rx.try_recv() {
                        Ok(Request::Register { slot, label, reply }) => {
                            let _ = reply.send(apply(&mut current, slot, &label));
                        }
                        Ok(Request::Stop) => {
                            stop = true;
                            break;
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
        for (slot, item) in current.iter().enumerate() {
            if item.is_some() {
                unsafe {
                    UnregisterHotKey(std::ptr::null_mut(), (slot + 1) as i32);
                }
            }
        }
    }

    impl Hotkey {
        pub fn new(ctx: eframe::egui::Context, events: Sender<HotkeyAction>) -> Self {
            let (tx, rx) = mpsc::channel();
            let (ready_tx, ready_rx) = mpsc::channel();
            let join = thread::Builder::new()
                .name("kuaitie-hotkeys".into())
                .spawn(move || run(ctx, events, rx, ready_tx))
                .expect("启动全局热键线程失败");
            // A timeout leaves `thread_id` at 0. The thread is then left to
            // detach in `Drop` (its queue cannot be woken without an id), and
            // `register` reports the service as unavailable instead of failing
            // on every later chord.
            let thread_id = ready_rx.recv_timeout(Duration::from_secs(3)).unwrap_or(0);
            Self {
                tx,
                thread_id,
                join: Some(join),
            }
        }

        /// Whether the hotkey thread published its message-queue id in time.
        #[allow(dead_code)]
        pub fn is_ready(&self) -> bool {
            self.thread_id != 0
        }

        pub fn register(&mut self, slot: usize, label: &str) -> Result<()> {
            if self.thread_id == 0 {
                return Err(anyhow!("热键服务尚未就绪"));
            }
            let (reply_tx, reply_rx) = mpsc::channel();
            self.tx
                .send(Request::Register {
                    slot,
                    label: label.to_string(),
                    reply: reply_tx,
                })
                .map_err(|_| anyhow!("热键服务不可用"))?;
            unsafe {
                PostThreadMessageW(self.thread_id, WAKE, 0, 0);
            }
            match reply_rx.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(())) => Ok(()),
                Ok(Err(message)) => Err(anyhow!(message)),
                Err(_) => Err(anyhow!("热键服务未响应")),
            }
        }
    }

    impl Drop for Hotkey {
        fn drop(&mut self) {
            let _ = self.tx.send(Request::Stop);
            // Without a published thread id there is no message queue to wake;
            // posting to 0 would go to the current thread's queue instead. Wait
            // briefly and then let the (already stopping) thread detach.
            if self.thread_id != 0 {
                unsafe {
                    let _ = PostThreadMessageW(self.thread_id, WAKE, 0, 0);
                }
            }
            if let Some(join) = self.join.take() {
                let until = std::time::Instant::now() + Duration::from_millis(500);
                while !join.is_finished() && std::time::Instant::now() < until {
                    thread::sleep(Duration::from_millis(5));
                }
                if join.is_finished() {
                    let _ = join.join();
                }
            }
        }
    }
}

#[cfg(all(feature = "desktop", windows))]
pub use win_hotkey::Hotkey;

/// Non-Windows desktop builds compile the same UI; the shortcut service is
/// unavailable there and reports that when the user tries to register a chord.
#[cfg(all(feature = "desktop", not(windows)))]
pub struct Hotkey;
#[cfg(all(feature = "desktop", not(windows)))]
impl Hotkey {
    pub fn new(
        _ctx: eframe::egui::Context,
        _events: std::sync::mpsc::Sender<HotkeyAction>,
    ) -> Self {
        Self
    }
    #[allow(dead_code)]
    pub fn is_ready(&self) -> bool {
        false
    }
    pub fn register(&mut self, _slot: usize, _label: &str) -> Result<()> {
        bail!("全局热键仅支持 Windows")
    }
}

/// Screen capture stays in memory until the editor confirms Save. No files
/// are created in the uTools temp directory.
#[cfg(all(feature = "desktop", windows))]
pub fn capture_screen() -> Result<(usize, usize, Vec<u8>, &'static str)> {
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT,
        DIB_RGB_COLORS, SRCCOPY,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
        SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    };
    // The whole virtual desktop, so a screenshot on a second monitor (or a
    // monitor left of the primary one, i.e. negative origin) is not cropped.
    let (mut x, mut y) = (unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) }, unsafe {
        GetSystemMetrics(SM_YVIRTUALSCREEN)
    });
    let (mut w, mut h) = (unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }, unsafe {
        GetSystemMetrics(SM_CYVIRTUALSCREEN)
    });
    if w <= 0 || h <= 0 {
        x = 0;
        y = 0;
        w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    }
    if w <= 0 || h <= 0 {
        bail!("无法读取屏幕尺寸");
    }
    let nbytes = usize::try_from(w as i64 * h as i64 * 4).map_err(|_| anyhow!("屏幕尺寸溢出"))?;
    if nbytes > 64 * 1024 * 1024 {
        // Very wide desktops: fall back to the primary monitor instead of
        // refusing the whole feature.
        x = 0;
        y = 0;
        w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        let primary =
            usize::try_from(w as i64 * h as i64 * 4).map_err(|_| anyhow!("屏幕尺寸溢出"))?;
        if w <= 0 || h <= 0 || primary > 64 * 1024 * 1024 {
            bail!("屏幕截图超过 64 MB 内存上限");
        }
    }
    let nbytes = usize::try_from(w as i64 * h as i64 * 4).map_err(|_| anyhow!("屏幕尺寸溢出"))?;
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        if screen.is_null() {
            bail!("无法访问屏幕");
        }
        let mem = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        if mem.is_null() || bmp.is_null() {
            if !bmp.is_null() {
                DeleteObject(bmp);
            }
            if !mem.is_null() {
                DeleteDC(mem);
            }
            ReleaseDC(std::ptr::null_mut(), screen);
            bail!("截图缓冲创建失败");
        }
        let old = SelectObject(mem, bmp);
        let copied = BitBlt(mem, 0, 0, w, h, screen, x, y, SRCCOPY | CAPTUREBLT);
        SelectObject(mem, old);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut bgra = vec![0u8; nbytes];
        let got = if copied != 0 {
            GetDIBits(
                mem,
                bmp,
                0,
                h as u32,
                bgra.as_mut_ptr().cast(),
                &mut info,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };
        DeleteObject(bmp);
        DeleteDC(mem);
        ReleaseDC(std::ptr::null_mut(), screen);
        if got == 0 {
            bail!("截屏读取失败");
        }
        // GDI BI_RGB is BGRA; alpha is unused. Output tightly packed PNG.
        let mut rgba = Vec::with_capacity(nbytes);
        for p in bgra.chunks_exact(4) {
            rgba.extend_from_slice(&[p[2], p[1], p[0], 255]);
        }
        let mut out = Vec::new();
        {
            let encoder = image::codecs::png::PngEncoder::new(&mut out);
            image::ImageEncoder::write_image(
                encoder,
                rgba.as_slice(),
                w as u32,
                h as u32,
                image::ExtendedColorType::Rgba8,
            )?;
        }
        Ok((w as usize, h as usize, out, "image/png"))
    }
}
