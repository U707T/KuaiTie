//! Windows clipboard, hotkey registration and synthetic Ctrl+V. None of these
//! operations changes uTools or its data. Non-Windows builds keep pure helpers
//! testable but cannot run the desktop entry point.

#[cfg(feature = "desktop")]
use anyhow::{anyhow, bail, Result};
#[cfg(feature = "desktop")]
use std::sync::Mutex;

#[cfg(all(feature = "desktop", not(test)))]
pub enum ClipboardData { Text(String), Image { width: usize, height: usize, rgba: Vec<u8> } }

/// Clipboard access can briefly fail while another process owns it. Only the
/// open/retry boundary is retried; clipboard contents are never logged.
#[cfg(all(feature = "desktop", not(test)))]
pub fn set_clipboard(data: ClipboardData) -> Result<()> {
    let mut last = None;
    for attempt in 0..6 {
        let mut clip = match arboard::Clipboard::new() { Ok(c) => c, Err(e) => { last=Some(e.to_string()); if attempt<5 {std::thread::sleep(std::time::Duration::from_millis(25));} continue; } };
        let result = match &data {
            ClipboardData::Text(text) => clip.set_text(text.clone()).map_err(|e| e.to_string()),
            ClipboardData::Image { width, height, rgba } => clip.set_image(arboard::ImageData { width: *width, height: *height, bytes: rgba.as_slice().into() }).map_err(|e| e.to_string()),
        };
        if result.is_ok() { return Ok(()); }
        last = result.err();
        if attempt < 5 { std::thread::sleep(std::time::Duration::from_millis(25)); }
    }
    Err(anyhow!("剪贴板正被其他程序占用：{}", last.unwrap_or_default()))
}

#[cfg(all(feature = "desktop", windows))]
pub fn paste_foreground() {
    // Let the native window hide and focus return to the previous application.
    std::thread::sleep(std::time::Duration::from_millis(140));
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT, INPUT_KEYBOARD, KEYEVENTF_KEYUP, VK_CONTROL, VK_MENU, VK_V};
    let key = |vk: u16, flags: u32| INPUT { r#type: INPUT_KEYBOARD, Anonymous: windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT_0 { ki: windows_sys::Win32::UI::Input::KeyboardAndMouse::KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } } };
    // Avoid injecting V while the user is still physically holding a modifier.
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LSHIFT, VK_RSHIFT, VK_LCONTROL, VK_RCONTROL, VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN};
    let held = [VK_LSHIFT,VK_RSHIFT,VK_LCONTROL,VK_RCONTROL,VK_LMENU,VK_RMENU,VK_LWIN,VK_RWIN].into_iter().any(|k| unsafe { GetAsyncKeyState(i32::from(k)) } < 0);
    if held { return; }
    let inputs = [key(VK_CONTROL,0), key(VK_MENU,0), key(VK_V,0), key(VK_V,KEYEVENTF_KEYUP), key(VK_MENU,KEYEVENTF_KEYUP), key(VK_CONTROL,KEYEVENTF_KEYUP)];
    unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32); }
}

#[cfg(all(feature = "desktop", not(test)))]
pub struct Hotkey {
    manager: Mutex<Option<global_hotkey::GlobalHotKeyManager>>,
    pub current: Option<global_hotkey::hotkey::HotKey>,
    pub id: Option<u32>,
}

#[cfg(all(feature = "desktop", not(test)))]
impl Hotkey {
    pub fn new() -> Self { Self { manager: Mutex::new(None), current: None, id: None } }
    pub fn register(&mut self, label: &str) -> Result<()> {
        let chord = crate::hotkeys::parse(label).ok_or_else(|| anyhow!("热键格式无效"))?;
        if !chord.ctrl && !chord.alt && !chord.shift { bail!("热键需要 Ctrl、Alt 或 Shift 修饰键"); }
        let hk = global_hotkey::hotkey::HotKey::new(Some(global_hotkey::hotkey::Modifiers::new(chord.ctrl,chord.alt,chord.shift,false)), match chord.key {
            crate::hotkeys::Key::Space => global_hotkey::hotkey::Code::Space,
            crate::hotkeys::Key::Char(c) => global_hotkey::hotkey::Code::from(format!("Key{}",c.to_ascii_uppercase()).as_str()),
            crate::hotkeys::Key::F(n) => global_hotkey::hotkey::Code::from(format!("F{n}").as_str()),
        });
        let mut guard = self.manager.lock().map_err(|_| anyhow!("热键锁失效"))?;
        if *guard == None { *guard = Some(global_hotkey::GlobalHotKeyManager::new().map_err(|e| anyhow!("{e}"))?); }
        let mgr = guard.as_ref().unwrap();
        if let Some(old) = self.current { let _=mgr.unregister(old); }
        self.current=None; self.id=None;
        mgr.register(hk).map_err(|_| anyhow!("热键已被其他程序占用：{label}"))?;
        self.current=Some(hk); self.id=Some(hk.id()); Ok(())
    }
}
#[cfg(all(feature = "desktop", not(test)))]
impl Drop for Hotkey { fn drop(&mut self) { if let Ok(mut guard)=self.manager.lock() { if let (Some(mgr),Some(hk))=(guard.as_ref(),self.current) {let _=mgr.unregister(hk);} } } }

/// Screen capture stays in memory until the editor confirms Save. No files
/// are created in the uTools temp directory.
#[cfg(all(feature = "desktop", windows))]
pub fn capture_screen() -> Result<(usize,usize,Vec<u8>, &'static str)> {
    use windows_sys::Win32::Graphics::Gdi::{BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY, CAPTUREBLT};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    let (w,h)=(unsafe { GetSystemMetrics(SM_CXSCREEN) },unsafe { GetSystemMetrics(SM_CYSCREEN) });
    if w<=0 || h<=0 {bail!("无法读取屏幕尺寸");}
    let nbytes=usize::try_from(w as i64*h as i64*4).map_err(|_|anyhow!("屏幕尺寸溢出"))?;
    if nbytes>64*1024*1024 {bail!("屏幕截图超过 64 MB 内存上限");}
    unsafe {
        let screen=GetDC(std::ptr::null_mut()); if screen.is_null(){bail!("无法访问屏幕");}
        let mem=CreateCompatibleDC(screen); let bmp=CreateCompatibleBitmap(screen,w,h);
        if mem.is_null()||bmp.is_null(){if !bmp.is_null(){DeleteObject(bmp);} if !mem.is_null(){DeleteDC(mem);} ReleaseDC(std::ptr::null_mut(),screen);bail!("截图缓冲创建失败");}
        let old=SelectObject(mem,bmp);
        let copied=BitBlt(mem,0,0,w,h,screen,0,0,SRCCOPY|CAPTUREBLT);
        SelectObject(mem,old);
        let mut info: BITMAPINFO=std::mem::zeroed();
        info.bmiHeader.biSize=std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth=w; info.bmiHeader.biHeight=-h; info.bmiHeader.biPlanes=1; info.bmiHeader.biBitCount=32; info.bmiHeader.biCompression=BI_RGB;
        let mut bgra=vec![0u8;nbytes];
        let got=if copied!=0 {GetDIBits(mem,bmp,0,h as u32,bgra.as_mut_ptr().cast(),&mut info,DIB_RGB_COLORS)} else {0};
        DeleteObject(bmp); DeleteDC(mem); ReleaseDC(std::ptr::null_mut(),screen);
        if got==0 {bail!("截屏读取失败");}
        // GDI BI_RGB is BGRA; alpha is unused. Output tightly packed PNG.
        let mut rgba=Vec::with_capacity(nbytes);
        for p in bgra.chunks_exact(4){rgba.extend_from_slice(&[p[2],p[1],p[0],255]);}
        let mut out=Vec::new();
        {
            let encoder=image::codecs::png::PngEncoder::new(&mut out);
            image::ImageEncoder::write_image(encoder,rgba.as_slice(),w as u32,h as u32,image::ExtendedColorType::Rgba8)?;
        }
        Ok((w as usize,h as usize,out,"image/png"))
    }
}
