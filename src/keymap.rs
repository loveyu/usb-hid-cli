use anyhow::{Result, bail};

// HID 修饰键位掩码
pub const MOD_LCTRL: u8 = 0x01;
pub const MOD_LSHIFT: u8 = 0x02;
pub const MOD_LALT: u8 = 0x04;
pub const MOD_LGUI: u8 = 0x08;
pub const MOD_RCTRL: u8 = 0x10;
pub const MOD_RSHIFT: u8 = 0x20;
pub const MOD_RALT: u8 = 0x40;
pub const MOD_RGUI: u8 = 0x80;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyAction {
    Standard { modifier: u8, keys: [u8; 6] },
    Media([u8; 3]),
}

/// 解析单个按键或组合键表达式（例如 "enter"、"ctrl+c"、"ctrl+shift+t"、"volup"）
pub fn parse_key_combo(expr: &str) -> Result<KeyAction> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        bail!("按键表达式不能为空");
    }

    // 单独一个 "+" 字符直接按 Shift+= 处理
    if trimmed == "+" {
        let (modifier, code) = char_to_hid('+')?;
        return Ok(KeyAction::Standard {
            modifier,
            keys: [code, 0, 0, 0, 0, 0],
        });
    }

    let (prefix, trailing_plus) = match trimmed.strip_suffix("++") {
        Some(rest) if !rest.is_empty() => (rest, true),
        _ => (trimmed, false),
    };
    let mut parts: Vec<&str> = prefix.split('+').map(str::trim).collect();
    if parts.iter().any(|p| p.is_empty()) {
        bail!("无效的组合键格式: {expr}");
    }
    if trailing_plus {
        parts.push("+");
    }

    // 多媒体键不允许与普通键盘修饰键混用
    if parts.len() == 1
        && let Some(media) = media_key_mask(&parts[0].to_ascii_lowercase())
    {
        return Ok(KeyAction::Media(media));
    }

    let mut modifier: u8 = 0;
    let mut keys = [0u8; 6];
    let mut key_count = 0usize;

    for part in parts {
        let lower = part.to_ascii_lowercase();
        if let Some(m) = modifier_mask(&lower) {
            modifier |= m;
            continue;
        }
        if media_key_mask(&lower).is_some() {
            bail!("多媒体键不支持与其他按键组合: {expr}");
        }
        let (extra_mod, code) = named_key_to_hid(&lower, part)?;
        modifier |= extra_mod;
        if key_count >= keys.len() {
            bail!("标准 USB HID 键盘单次最多同时按下 6 个普通按键: {expr}");
        }
        if !keys[..key_count].contains(&code) {
            keys[key_count] = code;
            key_count += 1;
        }
    }

    if modifier == 0 && key_count == 0 {
        bail!("未解析到有效按键: {expr}");
    }

    Ok(KeyAction::Standard { modifier, keys })
}

/// 将文本转换为 HID 按键序列，折叠 Windows CRLF (\r\n) 为单次回车
pub fn text_to_hid_strokes(text: &str, append_enter: bool) -> Result<Vec<(u8, u8)>> {
    let mut strokes = Vec::with_capacity(text.len() + usize::from(append_enter));
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' && chars.peek() == Some(&'\n') {
            chars.next();
            strokes.push(char_to_hid('\n')?);
            continue;
        }
        strokes.push(char_to_hid(ch)?);
    }
    if append_enter {
        strokes.push(char_to_hid('\n')?);
    }
    Ok(strokes)
}

/// 将 US 键盘可打印 ASCII 字符及常见控制符转换为 (modifier, hid_keycode)
pub fn char_to_hid(ch: char) -> Result<(u8, u8)> {
    let pair = match ch {
        'a'..='z' => (0, 0x04 + (ch as u8 - b'a')),
        'A'..='Z' => (MOD_LSHIFT, 0x04 + (ch as u8 - b'A')),
        '1'..='9' => (0, 0x1E + (ch as u8 - b'1')),
        '0' => (0, 0x27),
        '\n' | '\r' => (0, 0x28),
        '\t' => (0, 0x2B),
        ' ' => (0, 0x2C),
        '-' => (0, 0x2D),
        '=' => (0, 0x2E),
        '[' => (0, 0x2F),
        ']' => (0, 0x30),
        '\\' => (0, 0x31),
        ';' => (0, 0x33),
        '\'' => (0, 0x34),
        '`' => (0, 0x35),
        ',' => (0, 0x36),
        '.' => (0, 0x37),
        '/' => (0, 0x38),
        '!' => (MOD_LSHIFT, 0x1E),
        '@' => (MOD_LSHIFT, 0x1F),
        '#' => (MOD_LSHIFT, 0x20),
        '$' => (MOD_LSHIFT, 0x21),
        '%' => (MOD_LSHIFT, 0x22),
        '^' => (MOD_LSHIFT, 0x23),
        '&' => (MOD_LSHIFT, 0x24),
        '*' => (MOD_LSHIFT, 0x25),
        '(' => (MOD_LSHIFT, 0x26),
        ')' => (MOD_LSHIFT, 0x27),
        '_' => (MOD_LSHIFT, 0x2D),
        '+' => (MOD_LSHIFT, 0x2E),
        '{' => (MOD_LSHIFT, 0x2F),
        '}' => (MOD_LSHIFT, 0x30),
        '|' => (MOD_LSHIFT, 0x31),
        ':' => (MOD_LSHIFT, 0x33),
        '"' => (MOD_LSHIFT, 0x34),
        '~' => (MOD_LSHIFT, 0x35),
        '<' => (MOD_LSHIFT, 0x36),
        '>' => (MOD_LSHIFT, 0x37),
        '?' => (MOD_LSHIFT, 0x38),
        _ => bail!("不支持的字符（仅支持 US 键盘 ASCII 字符）: {:?}", ch),
    };
    Ok(pair)
}

fn modifier_mask(name: &str) -> Option<u8> {
    match name {
        "ctrl" | "control" | "lctrl" | "leftctrl" => Some(MOD_LCTRL),
        "rctrl" | "rightctrl" => Some(MOD_RCTRL),
        "shift" | "lshift" | "leftshift" => Some(MOD_LSHIFT),
        "rshift" | "rightshift" => Some(MOD_RSHIFT),
        "alt" | "lalt" | "leftalt" | "option" => Some(MOD_LALT),
        "ralt" | "rightalt" | "altgr" => Some(MOD_RALT),
        "win" | "gui" | "super" | "meta" | "cmd" | "lgui" | "lwin" => Some(MOD_LGUI),
        "rgui" | "rwin" | "rsuper" | "rcmd" => Some(MOD_RGUI),
        _ => None,
    }
}

/// 对应 CH9329/CH9329F Consumer Control 3 字节位图（已按实机 HID 描述符核对）
fn media_key_mask(name: &str) -> Option<[u8; 3]> {
    match name {
        "volup" | "volumeup" | "volume_up" => Some([0x01, 0x00, 0x00]),
        "voldown" | "volumedown" | "volume_down" => Some([0x02, 0x00, 0x00]),
        "mute" => Some([0x04, 0x00, 0x00]),
        "playpause" | "play_pause" | "play" => Some([0x08, 0x00, 0x00]),
        "next" | "nexttrack" => Some([0x10, 0x00, 0x00]),
        "prev" | "previous" | "prevtrack" => Some([0x20, 0x00, 0x00]),
        "stop" => Some([0x40, 0x00, 0x00]),
        "eject" => Some([0x80, 0x00, 0x00]),
        _ => None,
    }
}

fn named_key_to_hid(lower: &str, original: &str) -> Result<(u8, u8)> {
    let code = match lower {
        "enter" | "return" | "ret" => 0x28,
        "esc" | "escape" => 0x29,
        "backspace" | "bs" => 0x2A,
        "tab" => 0x2B,
        "space" | "spc" => 0x2C,
        "minus" => 0x2D,
        "equal" | "equals" => 0x2E,
        "lbracket" | "leftbracket" => 0x2F,
        "rbracket" | "rightbracket" => 0x30,
        "backslash" => 0x31,
        "semicolon" => 0x33,
        "quote" | "apostrophe" => 0x34,
        "grave" | "backtick" => 0x35,
        "comma" => 0x36,
        "dot" | "period" => 0x37,
        "slash" => 0x38,
        "capslock" | "caps" => 0x39,
        "f1" => 0x3A,
        "f2" => 0x3B,
        "f3" => 0x3C,
        "f4" => 0x3D,
        "f5" => 0x3E,
        "f6" => 0x3F,
        "f7" => 0x40,
        "f8" => 0x41,
        "f9" => 0x42,
        "f10" => 0x43,
        "f11" => 0x44,
        "f12" => 0x45,
        "printscreen" | "prtsc" | "prtscr" => 0x46,
        "scrolllock" => 0x47,
        "pause" | "break" => 0x48,
        "insert" | "ins" => 0x49,
        "home" => 0x4A,
        "pageup" | "pgup" => 0x4B,
        "delete" | "del" => 0x4C,
        "end" => 0x4D,
        "pagedown" | "pgdn" => 0x4E,
        "right" => 0x4F,
        "left" => 0x50,
        "down" => 0x51,
        "up" => 0x52,
        "numlock" => 0x53,
        "menu" | "app" => 0x65,
        "plus" => return char_to_hid('+'),
        _ => {
            let mut chars = original.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                // 字母键名统一映射为无 Shift 的基础键码；需大写请使用 `shift+a` 或 `type`
                if ch.is_ascii_alphabetic() {
                    return Ok((0, 0x04 + (ch.to_ascii_lowercase() as u8 - b'a')));
                }
                return char_to_hid(ch);
            }
            bail!("未知按键名称: {original}");
        }
    };
    Ok((0, code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_common_key_combos() {
        assert_eq!(
            parse_key_combo("ctrl+c").unwrap(),
            KeyAction::Standard {
                modifier: MOD_LCTRL,
                keys: [0x06, 0, 0, 0, 0, 0],
            }
        );
        assert_eq!(
            parse_key_combo("ctrl+shift+t").unwrap(),
            KeyAction::Standard {
                modifier: MOD_LCTRL | MOD_LSHIFT,
                keys: [0x17, 0, 0, 0, 0, 0],
            }
        );
        assert_eq!(
            parse_key_combo("alt+f4").unwrap(),
            KeyAction::Standard {
                modifier: MOD_LALT,
                keys: [0x3D, 0, 0, 0, 0, 0],
            }
        );
        assert_eq!(
            parse_key_combo("volup").unwrap(),
            KeyAction::Media([0x01, 0x00, 0x00])
        );
        assert_eq!(
            parse_key_combo("ctrl++").unwrap(),
            KeyAction::Standard {
                modifier: MOD_LCTRL | MOD_LSHIFT,
                keys: [0x2E, 0, 0, 0, 0, 0],
            }
        );
    }

    #[test]
    fn reject_invalid_combos() {
        assert!(parse_key_combo("").is_err());
        assert!(parse_key_combo("ctrl+").is_err());
        assert!(parse_key_combo("++").is_err());
        assert!(parse_key_combo("ctrl+++").is_err());
        assert!(parse_key_combo("ctrl+volup").is_err());
        assert!(parse_key_combo("a+b+c+d+e+f+g").is_err());
        assert!(parse_key_combo("unknownkey").is_err());
    }

    #[test]
    fn map_ascii_characters() {
        assert_eq!(char_to_hid('a').unwrap(), (0, 0x04));
        assert_eq!(char_to_hid('A').unwrap(), (MOD_LSHIFT, 0x04));
        assert_eq!(char_to_hid('!').unwrap(), (MOD_LSHIFT, 0x1E));
        assert_eq!(char_to_hid('\n').unwrap(), (0, 0x28));
        assert!(char_to_hid('中').is_err());
    }

    #[test]
    fn crlf_folds_to_single_enter() {
        let strokes = text_to_hid_strokes("a\r\nb\nc", true).unwrap();
        assert_eq!(
            strokes,
            vec![
                (0, 0x04), // a
                (0, 0x28), // \r\n -> single Enter
                (0, 0x05), // b
                (0, 0x28), // \n -> Enter
                (0, 0x06), // c
                (0, 0x28), // append_enter
            ]
        );
    }
}
