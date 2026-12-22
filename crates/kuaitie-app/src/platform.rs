//! Windows clipboard, hotkey registration and synthetic Ctrl+V. None of these
//! operations changes uTools or its data. Non-Windows builds keep pure helpers
//! testable but cannot run the desktop entry point.

#[cfg(feature = "desktop")]
use anyhow::{anyhow, bail, Result};
#[cfg(feature = "desktop")]
use std::sync::Mutex;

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

#[cfg(all(feature = "desktop", windows))]
pub fn paste_foreground() {
    // The caller already waited for the OS to hide KuaiTie's window and to give
    // focus back to the previous application.
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::KEYBDINPUT;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_KEYBOARD, KEYEVENTF_KEYUP, VK_CONTROL, VK_MENU, VK_V,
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
        return;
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
        key(VK_MENU, 0),
        key(VK_V, 0),
        key(VK_V, KEYEVENTF_KEYUP),
        key(VK_MENU, KEYEVENTF_KEYUP),
        key(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        );
    }
}

/// Non-Windows desktop builds keep the same call site; there is no synthetic
/// Ctrl+V to send, so the copy still happens and only the paste is skipped.
#[cfg(all(feature = "desktop", not(windows)))]
pub fn paste_foreground() {}

#[cfg(feature = "desktop")]
pub struct Hotkey {
    manager: Mutex<Option<global_hotkey::GlobalHotKeyManager>>,
    current: [Option<global_hotkey::hotkey::HotKey>; HOTKEY_SLOTS],
    ids: [Option<u32>; HOTKEY_SLOTS],
}

/// Slot 0 opens quick search; slot 1 opens the new-note editor.
#[cfg(feature = "desktop")]
pub const HOTKEY_SLOTS: usize = 2;

#[cfg(feature = "desktop")]
fn build_hotkey(label: &str) -> Result<global_hotkey::hotkey::HotKey> {
    let chord = crate::hotkeys::parse(label).ok_or_else(|| anyhow!("热键格式无效"))?;
    if !chord.ctrl && !chord.alt && !chord.shift {
        bail!("热键需要 Ctrl、Alt 或 Shift 修饰键");
    }
    let code = match chord.key {
        crate::hotkeys::Key::Space => global_hotkey::hotkey::Code::Space,
        crate::hotkeys::Key::Char(c) => match c.to_ascii_uppercase() {
            'A' => global_hotkey::hotkey::Code::KeyA,
            'B' => global_hotkey::hotkey::Code::KeyB,
            'C' => global_hotkey::hotkey::Code::KeyC,
            'D' => global_hotkey::hotkey::Code::KeyD,
            'E' => global_hotkey::hotkey::Code::KeyE,
            'F' => global_hotkey::hotkey::Code::KeyF,
            'G' => global_hotkey::hotkey::Code::KeyG,
            'H' => global_hotkey::hotkey::Code::KeyH,
            'I' => global_hotkey::hotkey::Code::KeyI,
            'J' => global_hotkey::hotkey::Code::KeyJ,
            'K' => global_hotkey::hotkey::Code::KeyK,
            'L' => global_hotkey::hotkey::Code::KeyL,
            'M' => global_hotkey::hotkey::Code::KeyM,
            'N' => global_hotkey::hotkey::Code::KeyN,
            'O' => global_hotkey::hotkey::Code::KeyO,
            'P' => global_hotkey::hotkey::Code::KeyP,
            'Q' => global_hotkey::hotkey::Code::KeyQ,
            'R' => global_hotkey::hotkey::Code::KeyR,
            'S' => global_hotkey::hotkey::Code::KeyS,
            'T' => global_hotkey::hotkey::Code::KeyT,
            'U' => global_hotkey::hotkey::Code::KeyU,
            'V' => global_hotkey::hotkey::Code::KeyV,
            'W' => global_hotkey::hotkey::Code::KeyW,
            'X' => global_hotkey::hotkey::Code::KeyX,
            'Y' => global_hotkey::hotkey::Code::KeyY,
            'Z' => global_hotkey::hotkey::Code::KeyZ,
            '0' => global_hotkey::hotkey::Code::Digit0,
            '1' => global_hotkey::hotkey::Code::Digit1,
            '2' => global_hotkey::hotkey::Code::Digit2,
            '3' => global_hotkey::hotkey::Code::Digit3,
            '4' => global_hotkey::hotkey::Code::Digit4,
            '5' => global_hotkey::hotkey::Code::Digit5,
            '6' => global_hotkey::hotkey::Code::Digit6,
            '7' => global_hotkey::hotkey::Code::Digit7,
            '8' => global_hotkey::hotkey::Code::Digit8,
            '9' => global_hotkey::hotkey::Code::Digit9,
            _ => bail!("不支持的热键字母或数字"),
        },
        crate::hotkeys::Key::F(n) => match n {
            1 => global_hotkey::hotkey::Code::F1,
            2 => global_hotkey::hotkey::Code::F2,
            3 => global_hotkey::hotkey::Code::F3,
            4 => global_hotkey::hotkey::Code::F4,
            5 => global_hotkey::hotkey::Code::F5,
            6 => global_hotkey::hotkey::Code::F6,
            7 => global_hotkey::hotkey::Code::F7,
            8 => global_hotkey::hotkey::Code::F8,
            9 => global_hotkey::hotkey::Code::F9,
            10 => global_hotkey::hotkey::Code::F10,
            11 => global_hotkey::hotkey::Code::F11,
            12 => global_hotkey::hotkey::Code::F12,
            _ => bail!("全局热键支持 F1–F12"),
        },
    };
    let modifiers = global_hotkey::hotkey::Modifiers::empty()
        | if chord.ctrl {
            global_hotkey::hotkey::Modifiers::CONTROL
        } else {
            global_hotkey::hotkey::Modifiers::empty()
        }
        | if chord.alt {
            global_hotkey::hotkey::Modifiers::ALT
        } else {
            global_hotkey::hotkey::Modifiers::empty()
        }
        | if chord.shift {
            global_hotkey::hotkey::Modifiers::SHIFT
        } else {
            global_hotkey::hotkey::Modifiers::empty()
        };
    Ok(global_hotkey::hotkey::HotKey::new(Some(modifiers), code))
}

#[cfg(feature = "desktop")]
impl Hotkey {
    pub fn new() -> Self {
        Self {
            manager: Mutex::new(None),
            current: [None; HOTKEY_SLOTS],
            ids: [None; HOTKEY_SLOTS],
        }
    }
    pub fn id(&self, slot: usize) -> Option<u32> {
        self.ids.get(slot).copied().flatten()
    }
    pub fn has(&self, slot: usize) -> bool {
        self.id(slot).is_some()
    }
    pub fn register(&mut self, slot: usize, label: &str) -> Result<()> {
        if slot >= HOTKEY_SLOTS {
            bail!("热键槽位无效");
        }
        let hk = build_hotkey(label)?;
        for other in 0..HOTKEY_SLOTS {
            if other != slot && self.current[other].is_some_and(|existing| existing == hk) {
                bail!("两个全局热键不能相同：{label}");
            }
        }
        let mut guard = self.manager.lock().map_err(|_| anyhow!("热键锁失效"))?;
        if guard.is_none() {
            *guard = Some(global_hotkey::GlobalHotKeyManager::new().map_err(|e| anyhow!("{e}"))?);
        }
        let mgr = guard.as_ref().unwrap();
        let previous = self.current[slot];
        if let Some(old) = previous {
            let _ = mgr.unregister(old);
        }
        self.current[slot] = None;
        self.ids[slot] = None;
        if mgr.register(hk).is_err() {
            // Keep the previously working chord instead of leaving the user
            // without any global hotkey after a failed edit.
            let restored = match previous {
                Some(old) => mgr.register(old).is_ok(),
                None => false,
            };
            if let (true, Some(old)) = (restored, previous) {
                self.current[slot] = Some(old);
                self.ids[slot] = Some(old.id());
            }
            let message = if restored {
                format!("热键已被其他程序占用：{label}，已恢复原热键")
            } else {
                format!("热键已被其他程序占用：{label}")
            };
            return Err(anyhow!(message));
        }
        self.current[slot] = Some(hk);
        self.ids[slot] = Some(hk.id());
        Ok(())
    }
}
#[cfg(feature = "desktop")]
impl Drop for Hotkey {
    fn drop(&mut self) {
        if let Ok(guard) = self.manager.lock() {
            if let Some(mgr) = guard.as_ref() {
                for hk in self.current.iter().flatten() {
                    let _ = mgr.unregister(*hk);
                }
            }
        }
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
