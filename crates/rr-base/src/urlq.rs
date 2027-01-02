//! Tiny URL helpers matching Python's `urllib.parse` (`unquote`, `parse_qs`).

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// `urllib.parse.unquote`: `%XX` escapes decoded as UTF-8 (invalid bytes become U+FFFD); `+` stays.
pub fn unquote(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(a), Some(b)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(a * 16 + b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `urllib.parse.unquote_plus` (form decoding of query strings).
pub fn unquote_plus(text: &str) -> String {
    unquote(&text.replace('+', " "))
}

/// `urllib.parse.parse_qs`: all values per key in order of appearance.  Without `keep_blank` empty values are
/// dropped.
pub fn parse_qs(query: &str, keep_blank: bool) -> Vec<(String, Vec<String>)> {
    let mut result: Vec<(String, Vec<String>)> = Vec::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        if value.is_empty() && !keep_blank {
            continue;
        }
        let (name, value) = (unquote_plus(name), unquote_plus(value));
        match result.iter_mut().find(|(k, _)| *k == name) {
            Some((_, values)) => values.push(value),
            None => result.push((name, vec![value])),
        }
    }
    result
}

/// First value of `key` (blank values dropped, like `parse_qs(query).get(key, [default])[0]`).
pub fn first(query: &str, key: &str) -> Option<String> {
    parse_qs(query, false)
        .into_iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, mut v)| {
            if v.is_empty() {
                None
            } else {
                Some(v.remove(0))
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unquote_matches_python() {
        assert_eq!(unquote("HELLO%20W%C3%96RLD"), "HELLO WÖRLD");
        assert_eq!(unquote("100%"), "100%");
        assert_eq!(unquote("a%zzb%4"), "a%zzb%4");
        assert_eq!(unquote("%41%"), "A%");
        assert_eq!(unquote("a+b"), "a+b");
        assert_eq!(unquote("%FF"), "\u{fffd}");
    }

    #[test]
    fn parse_qs_matches_python() {
        let q = parse_qs("text=a+b&color=%23ff0000&text=second&flag&empty=", true);
        assert_eq!(q[0], ("text".into(), vec!["a b".into(), "second".into()]));
        assert_eq!(q[1].1, vec!["#ff0000"]);
        assert_eq!(q[2], ("flag".into(), vec!["".into()]));
        assert_eq!(parse_qs("a=&b=1", false).len(), 1);
        assert_eq!(first("wait=2&wait=3", "wait").as_deref(), Some("2"));
        assert_eq!(first("source_id=", "source_id"), None);
    }
}
