//! Small pure hotkey parser, independent of the Windows registration API.

pub const DEFAULT_HOTKEY: &str = "Ctrl+Alt+Space";
/// Global shortcut that opens the quick-search palette (original `search`).
pub const DEFAULT_SEARCH_HOTKEY: &str = "Ctrl+Alt+Space";
/// Global shortcut that opens the new-note editor (original `record` / add).
pub const DEFAULT_ADD_HOTKEY: &str = "Ctrl+Alt+N";

/// What pressing the search chord should do. `ctx.viewport().focused` can lag
/// behind `Visible(false)` on Windows: a hidden window may still be reported
/// as focused until another window activates. The application therefore keeps
/// its own visibility flag and uses this pure decision table, so a second
/// press after closing to tray always reopens the overlay instead of hiding
/// an already hidden window forever.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchPress {
    HideQuick,
    ShowQuick,
    RefocusQuick,
}

pub fn search_press_action(window_visible: bool, focused: bool, on_quick: bool) -> SearchPress {
    if window_visible && on_quick {
        if focused {
            SearchPress::HideQuick
        } else {
            SearchPress::RefocusQuick
        }
    } else {
        SearchPress::ShowQuick
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: Key,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    F(u8),
    Space,
}

pub fn parse(input: &str) -> Option<Chord> {
    let mut chord = Chord {
        ctrl: false,
        alt: false,
        shift: false,
        key: Key::Space,
    };
    let parts: Vec<&str> = input
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return None;
    }
    for (i, part) in parts.iter().enumerate() {
        let lower = part.to_ascii_lowercase();
        if i + 1 == parts.len() {
            let key = match lower.as_str() {
                "space" => Key::Space,
                _ if lower.len() == 1 => Key::Char(lower.chars().next()?),
                _ => Key::F(lower.strip_prefix('f')?.parse().ok()?),
            };
            // RegisterHotKey cannot bind the F13–F24 codes on ordinary
            // keyboards, so the parser only accepts the reachable F1–F12.
            if let Key::F(n) = key {
                if !(1..=12).contains(&n) {
                    return None;
                }
            }
            chord.key = key;
        } else {
            match lower.as_str() {
                "ctrl" | "control" => chord.ctrl = true,
                "alt" | "option" => chord.alt = true,
                "shift" => chord.shift = true,
                _ => return None,
            }
        }
    }
    Some(chord)
}

/// Resolve a user chord to a virtual-key code. Modifier-only chords are not
/// supported. Letters and digits map to their ASCII virtual-key codes.
pub fn vk(chord: Chord) -> Option<u32> {
    match chord.key {
        Key::Char(c) if c.is_ascii_alphanumeric() => Some(c.to_ascii_uppercase() as u32),
        Key::F(n) if (1..=12).contains(&n) => Some(0x70 + u32::from(n) - 1),
        Key::Space => Some(0x20),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_is_valid() {
        let c = parse(DEFAULT_HOTKEY).unwrap();
        assert!(c.ctrl && c.alt && !c.shift);
        assert_eq!(c.key, Key::Space);
        assert_eq!(vk(c), Some(0x20));
        let add = parse(DEFAULT_ADD_HOTKEY).unwrap();
        assert!(add.ctrl && add.alt && !add.shift);
        assert_eq!(vk(add), Some(0x4e));
        assert_ne!(parse(DEFAULT_SEARCH_HOTKEY), Some(add));
    }
    #[test]
    fn accepts_letters_and_f_keys() {
        assert_eq!(parse("Shift+F12").unwrap().key, Key::F(12));
        assert_eq!(vk(parse("shift+f12").unwrap()), Some(0x7b));
        assert_eq!(vk(parse("Ctrl+Shift+K").unwrap()), Some(0x4b));
        assert_eq!(parse("Meta+X"), None);
        assert_eq!(parse("Ctrl+"), None);
        assert_eq!(parse("F13"), None);
        assert_eq!(parse("F25"), None);
    }
    #[test]
    fn search_chord_toggles_only_when_overlay_is_actually_visible() {
        use SearchPress::*;
        // Hidden window with stale focused=true must still reopen the overlay.
        assert_eq!(search_press_action(false, true, true), ShowQuick);
        assert_eq!(search_press_action(false, false, true), ShowQuick);
        // Visible but in the background: bring it forward, do not hide it.
        assert_eq!(search_press_action(true, false, true), RefocusQuick);
        // Visible and focused overlay: second press hides it.
        assert_eq!(search_press_action(true, true, true), HideQuick);
        // Visible main library: chord switches to the tag overlay.
        assert_eq!(search_press_action(true, true, false), ShowQuick);
    }
}
