// crossterm 키 이벤트를 PTY 입력 바이트로 인코딩 (xterm 호환)
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// 키 하나를 PTY로 보낼 바이트로 바꾼다. `app_cursor`는 DECCKM(애플리케이션 커서 모드) 여부.
pub fn encode_key(key: &KeyEvent, app_cursor: bool) -> Option<Vec<u8>> {
    let m = key.modifiers;
    let ctrl = m.contains(KeyModifiers::CONTROL);
    let alt = m.contains(KeyModifiers::ALT);
    let shift = m.contains(KeyModifiers::SHIFT);

    // xterm 수정자 파라미터: 1 + shift(1) + alt(2) + ctrl(4)
    let modp = 1 + (shift as u8) + 2 * (alt as u8) + 4 * (ctrl as u8);

    let csi_mod = |final_byte: char| -> Vec<u8> {
        if modp > 1 {
            format!("\x1b[1;{modp}{final_byte}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{final_byte}").into_bytes()
        } else {
            format!("\x1b[{final_byte}").into_bytes()
        }
    };
    let tilde = |n: u8| -> Vec<u8> {
        if modp > 1 { format!("\x1b[{n};{modp}~").into_bytes() } else { format!("\x1b[{n}~").into_bytes() }
    };

    let mut out = match key.code {
        KeyCode::Char(c) => {
            if ctrl {
                let b = match c.to_ascii_lowercase() {
                    c @ 'a'..='z' => (c as u8) - b'a' + 1,
                    ' ' | '@' | '2' => 0,
                    '[' | '3' => 0x1b,
                    '\\' | '4' => 0x1c,
                    ']' | '5' => 0x1d,
                    '^' | '6' => 0x1e,
                    '_' | '-' | '7' => 0x1f,
                    '?' | '8' => 0x7f,
                    _ => return Some(c.to_string().into_bytes()),
                };
                vec![b]
            } else {
                c.to_string().into_bytes()
            }
        }
        KeyCode::Enter => vec![b'\r'],
        KeyCode::Tab => vec![b'\t'],
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Backspace => {
            if ctrl {
                vec![0x08]
            } else {
                vec![0x7f]
            }
        }
        KeyCode::Esc => vec![0x1b],
        KeyCode::Up => csi_mod('A'),
        KeyCode::Down => csi_mod('B'),
        KeyCode::Right => csi_mod('C'),
        KeyCode::Left => csi_mod('D'),
        KeyCode::Home => csi_mod('H'),
        KeyCode::End => csi_mod('F'),
        KeyCode::Insert => tilde(2),
        KeyCode::Delete => tilde(3),
        KeyCode::PageUp => tilde(5),
        KeyCode::PageDown => tilde(6),
        KeyCode::F(n) => match n {
            1..=4 => {
                let f = [b'P', b'Q', b'R', b'S'][(n - 1) as usize] as char;
                if modp > 1 { format!("\x1b[1;{modp}{f}").into_bytes() } else { format!("\x1bO{f}").into_bytes() }
            }
            5 => tilde(15),
            6 => tilde(17),
            7 => tilde(18),
            8 => tilde(19),
            9 => tilde(20),
            10 => tilde(21),
            11 => tilde(23),
            12 => tilde(24),
            _ => return None,
        },
        _ => return None,
    };

    // Alt+문자는 ESC 접두로 보낸다 (meta-sends-escape).
    if alt && matches!(key.code, KeyCode::Char(_) | KeyCode::Backspace | KeyCode::Enter) {
        out.insert(0, 0x1b);
    }
    Some(out)
}

/// 붙여넣기 텍스트를 PTY 바이트로 만든다. 대상 앱이 2004 모드일 때만 감싼다.
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let body = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed { format!("\x1b[200~{body}\x1b[201~").into_bytes() } else { body.into_bytes() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{KeyEventKind, KeyEventState};

    fn k(code: KeyCode, m: KeyModifiers) -> KeyEvent {
        KeyEvent { code, modifiers: m, kind: KeyEventKind::Press, state: KeyEventState::NONE }
    }

    #[test]
    fn basic_keys() {
        assert_eq!(encode_key(&k(KeyCode::Char('a'), KeyModifiers::NONE), false).unwrap(), b"a");
        assert_eq!(encode_key(&k(KeyCode::Char('한'), KeyModifiers::NONE), false).unwrap(), "한".as_bytes());
        assert_eq!(encode_key(&k(KeyCode::Char('c'), KeyModifiers::CONTROL), false).unwrap(), vec![3]);
        assert_eq!(encode_key(&k(KeyCode::Enter, KeyModifiers::NONE), false).unwrap(), b"\r");
        assert_eq!(encode_key(&k(KeyCode::Backspace, KeyModifiers::NONE), false).unwrap(), vec![0x7f]);
        assert_eq!(encode_key(&k(KeyCode::Char('x'), KeyModifiers::ALT), false).unwrap(), b"\x1bx");
    }

    #[test]
    fn cursor_keys_respect_modes() {
        assert_eq!(encode_key(&k(KeyCode::Up, KeyModifiers::NONE), false).unwrap(), b"\x1b[A");
        assert_eq!(encode_key(&k(KeyCode::Up, KeyModifiers::NONE), true).unwrap(), b"\x1bOA");
        assert_eq!(encode_key(&k(KeyCode::Right, KeyModifiers::CONTROL), true).unwrap(), b"\x1b[1;5C");
        assert_eq!(encode_key(&k(KeyCode::Delete, KeyModifiers::NONE), false).unwrap(), b"\x1b[3~");
        assert_eq!(encode_key(&k(KeyCode::F(1), KeyModifiers::NONE), false).unwrap(), b"\x1bOP");
    }

    #[test]
    fn paste() {
        assert_eq!(encode_paste("a\nb", false), b"a\rb");
        assert_eq!(encode_paste("한\n글", true), "\x1b[200~한\r글\x1b[201~".as_bytes());
    }
}
