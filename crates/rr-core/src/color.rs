//! Colour helpers.

use crate::pyval;
use crate::{Error, Result};
use serde_json::Value;

/// Returns an upper-case `#RRGGBB` for `#RRGGBB` / `RRGGBB` input (Python `normalize_color`; non-string
/// values are converted with `str()` first, so the number `123456` becomes `#123456`).
pub fn normalize_color(value: &Value) -> Result<String> {
    normalize_color_str(&pyval::to_str(value))
}

/// Same as [`normalize_color`] for a string.
pub fn normalize_color_str(text: &str) -> Result<String> {
    let color = text.trim();
    let digits = color.strip_prefix('#').unwrap_or(color);
    if digits.len() != 6 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::new(
            "Color must be a six-digit hex value, such as #00FFAA.",
        ));
    }
    Ok(format!("#{}", digits.to_ascii_uppercase()))
}

/// Parses `#RRGGBB` (any case) into `(r, g, b)`.
pub fn parse_rgb(color: &str) -> Option<(u8, u8, u8)> {
    let digits = color.strip_prefix('#')?;
    if digits.len() != 6 || !digits.is_ascii() {
        return None;
    }
    let part = |i: usize| u8::from_str_radix(&digits[i..i + 2], 16).ok();
    Some((part(0)?, part(2)?, part(4)?))
}

const CHAT_FALLBACK_COLORS: [&str; 6] = [
    "#55B9FF", "#E5A4FF", "#62D6A4", "#FFB86B", "#F08BAA", "#A7A2FF",
];

/// Stable per-user colour for chat names without a colour of their own.
pub fn fallback_chat_color(username: &str) -> &'static str {
    let index: u64 = username
        .chars()
        .enumerate()
        .map(|(position, c)| (position as u64 + 1) * u64::from(c as u32))
        .sum();
    CHAT_FALLBACK_COLORS[(index % CHAT_FALLBACK_COLORS.len() as u64) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_with_and_without_hash_and_uppercases() {
        assert_eq!(normalize_color(&json!("#00ffaa")).unwrap(), "#00FFAA");
        assert_eq!(normalize_color(&json!("  00ffaa ")).unwrap(), "#00FFAA");
        assert_eq!(normalize_color(&json!(123456)).unwrap(), "#123456");
    }

    #[test]
    fn rejects_everything_else() {
        for bad in [
            json!("#fff"),
            json!("red"),
            json!(""),
            json!(null),
            json!("#00FFAAFF"),
            json!("##00FFAA"),
            json!("#GG0000"),
            json!([1]),
        ] {
            assert!(normalize_color(&bad).is_err(), "{bad}");
        }
        // multibyte input must not panic on slicing
        assert!(normalize_color(&json!("#ääää")).is_err());
        assert_eq!(parse_rgb("#ääää"), None);
    }

    #[test]
    fn rgb_and_fallback() {
        assert_eq!(parse_rgb("#00FFAA"), Some((0, 255, 170)));
        assert_eq!(parse_rgb("00FFAA"), None);
        assert_eq!(fallback_chat_color("a"), CHAT_FALLBACK_COLORS[97 % 6]);
        assert_eq!(
            fallback_chat_color("ab"),
            CHAT_FALLBACK_COLORS[(97 + 2 * 98) % 6]
        );
    }
}
