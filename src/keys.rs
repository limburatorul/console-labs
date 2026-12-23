//! Keys and pastes turned into the bytes a shell expects.

use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Clone, Copy, Default)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

/// The bytes for a key that types no character; `None` leaves the key to Windows, which answers with WM_CHAR.
pub fn encode(key: VIRTUAL_KEY, m: Mods, app_cursor: bool) -> Option<String> {
    let code = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8;
    let letter = |c: char, ss3: bool| match (code, ss3) {
        (1, true) => format!("\x1bO{c}"),
        (1, false) => format!("\x1b[{c}"),
        _ => format!("\x1b[1;{code}{c}"),
    };
    let tilde = |n: u8| if code == 1 { format!("\x1b[{n}~") } else { format!("\x1b[{n};{code}~") };
    Some(match key {
        VK_UP => letter('A', app_cursor),
        VK_DOWN => letter('B', app_cursor),
        VK_RIGHT => letter('C', app_cursor),
        VK_LEFT => letter('D', app_cursor),
        VK_HOME => letter('H', app_cursor),
        VK_END => letter('F', app_cursor),
        VK_INSERT => tilde(2),
        VK_DELETE => tilde(3),
        VK_PRIOR => tilde(5),
        VK_NEXT => tilde(6),
        VK_F4 if m.alt => return None, // closes the window
        VK_F1 => letter('P', true),
        VK_F2 => letter('Q', true),
        VK_F3 => letter('R', true),
        VK_F4 => letter('S', true),
        k if (VK_F5.0..=VK_F12.0).contains(&k.0) => tilde([15, 17, 18, 19, 20, 21, 23, 24][(k.0 - VK_F5.0) as usize]),
        VK_TAB if m.shift && !m.alt => "\x1b[Z".into(),
        VK_BACK if m.alt => "\x1b\x7f".into(),
        VK_BACK if m.ctrl => "\x08".into(),
        VK_BACK => "\x7f".into(),
        VK_SPACE if m.ctrl && !m.alt => "\0".into(),
        // the console host's own key format: plain VT has no way to tell these from Enter
        VK_RETURN if m.shift || (m.ctrl && !m.alt) => {
            let state = 0x10 * m.shift as u8 + 0x08 * m.ctrl as u8;
            format!("\x1b[13;28;13;1;{state};1_\x1b[13;28;13;0;{state};1_")
        }
        _ => return None,
    })
}

/// Clipboard text as typed input. Escape characters are dropped: they could end the bracket early or drive the shell.
pub fn paste(text: &str, bracketed: bool) -> String {
    let text = text.replace("\r\n", "\r").replace('\n', "\r").replace('\x1b', "");
    if bracketed { format!("\x1b[200~{text}\x1b[201~") } else { text }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        let (none, ctrl) = (Mods::default(), Mods { ctrl: true, ..Default::default() });
        let alt = Mods { alt: true, ..Default::default() };
        assert_eq!(encode(VK_UP, none, false).unwrap(), "\x1b[A");
        assert_eq!(encode(VK_UP, none, true).unwrap(), "\x1bOA");
        assert_eq!(encode(VK_LEFT, ctrl, true).unwrap(), "\x1b[1;5D");
        assert_eq!(encode(VK_DELETE, ctrl, false).unwrap(), "\x1b[3;5~");
        assert_eq!(encode(VK_F5, none, false).unwrap(), "\x1b[15~");
        assert_eq!(encode(VK_F12, none, false).unwrap(), "\x1b[24~");
        assert_eq!(encode(VK_F4, alt, false), None);
        assert_eq!(encode(VK_A, none, false), None);
        assert_eq!(encode(VK_RETURN, none, false), None);
    }

    #[test]
    fn paste_cannot_leave_its_brackets() {
        assert_eq!(paste("a\r\nb\nc", false), "a\rb\rc");
        assert_eq!(paste("x\x1b[201~calc\n", true), "\x1b[200~x[201~calc\r\x1b[201~");
    }
}
