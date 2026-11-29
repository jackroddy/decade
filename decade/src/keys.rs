use crate::wire::{KEY_LEFTALT, KEY_LEFTCTRL, KEY_LEFTMETA, KEY_LEFTSHIFT};

/// The evdev codes of a chord such as `super+shift+t`: its modifiers, then its key.
pub(crate) fn chord(text: &str) -> Result<(Vec<u32>, u32), String> {
    let mut modifiers = Vec::new();
    let mut parts: Vec<&str> = text.split('+').collect();
    let key = parts.pop().ok_or("an empty chord")?;
    for part in parts {
        modifiers.push(match named_key(part) {
            Some(key @ (KEY_LEFTMETA | KEY_LEFTSHIFT | KEY_LEFTCTRL | KEY_LEFTALT)) => key,
            _ => return Err(format!("{part} is not a modifier")),
        });
    }
    let key = named_key(key)
        .or_else(|| {
            let mut chars = key.chars();
            match (chars.next(), chars.next()) {
                (Some(ch), None) => char_key(ch.to_ascii_lowercase()).map(|(key, _)| key),
                _ => None,
            }
        })
        .ok_or(format!("no key named {key}"))?;
    Ok((modifiers, key))
}

fn named_key(name: &str) -> Option<u32> {
    Some(match name.to_lowercase().as_str() {
        "escape" | "esc" => 1,
        "backspace" => 14,
        "tab" => 15,
        "return" | "enter" => 28,
        "space" => 57,
        "ctrl" => KEY_LEFTCTRL,
        "shift" => KEY_LEFTSHIFT,
        "alt" => KEY_LEFTALT,
        "super" => KEY_LEFTMETA,
        "up" => 103,
        "left" => 105,
        "right" => 106,
        "down" => 108,
        "home" => 102,
        "end" => 107,
        "delete" => 111,
        _ => return None,
    })
}

/// The evdev key that types `ch` on a US layout, and whether it needs Shift.
pub(crate) fn char_key(ch: char) -> Option<(u32, bool)> {
    const ROWS: [(&str, &str, u32); 4] = [
        ("1234567890-=", "!@#$%^&*()_+", 2),
        ("qwertyuiop[]", "QWERTYUIOP{}", 16),
        ("asdfghjkl;'`", "ASDFGHJKL:\"~", 30),
        ("\\zxcvbnm,./", "|ZXCVBNM<>?", 43),
    ];
    if ch == ' ' {
        return Some((57, false));
    }
    ROWS.iter().find_map(|&(plain, shifted, first)| {
        let find = |row: &str| row.chars().position(|c| c == ch).map(|i| first + i as u32);
        find(plain)
            .map(|key| (key, false))
            .or_else(|| find(shifted).map(|key| (key, true)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_name_modifiers_then_one_key() {
        assert_eq!(
            chord("super+shift+space").unwrap(),
            (vec![KEY_LEFTMETA, KEY_LEFTSHIFT], 57)
        );
        assert_eq!(chord("ctrl+h").unwrap(), (vec![KEY_LEFTCTRL], 35));
        assert_eq!(chord("Return").unwrap(), (vec![], 28));
        assert!(chord("hyper+a").is_err());
    }

    #[test]
    fn typed_characters_map_to_keys_with_shift_where_needed() {
        assert_eq!(char_key('a'), Some((30, false)));
        assert_eq!(char_key('~'), Some((41, true)));
        assert_eq!(char_key('/'), Some((53, false)));
        assert_eq!(char_key('Z'), Some((44, true)));
        assert_eq!(char_key('é'), None);
    }
}
