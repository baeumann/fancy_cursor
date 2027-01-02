//! Small helpers without dependencies: random ids and wall-clock seconds.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Seconds since the Unix epoch (Python `time.time()`).
pub fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// A non-cryptographic random `u64` (std's per-process random hasher keys mixed with time and a counter).
/// Fine for event/message ids; add-on session tokens belong to the base app and should use an OS source.
pub fn random_u64() -> u64 {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    hasher.finish()
}

fn random_bytes16() -> [u8; 16] {
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&random_u64().to_le_bytes());
    out[8..].copy_from_slice(&random_u64().to_le_bytes());
    out
}

/// 32 lowercase hex characters of a random UUID v4 (Python `uuid.uuid4().hex`).
pub fn uuid4_hex() -> String {
    let mut b = random_bytes16();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Hyphenated random UUID v4 (Python `str(uuid.uuid4())`).
pub fn uuid4() -> String {
    let h = uuid4_hex();
    format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

/// `true` when `s` is `#RGB` or `#RRGGBB` (hex digits, either case).
pub fn is_hex_color_3_or_6(s: &str) -> bool {
    match s.strip_prefix('#') {
        Some(rest) => matches!(rest.len(), 3 | 6) && rest.chars().all(|c| c.is_ascii_hexdigit()),
        None => false,
    }
}

/// Writes `contents` to `path` through a `<path>.tmp` sibling and a rename, creating parent directories.
pub fn write_atomic(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuids_look_right_and_differ() {
        let a = uuid4();
        let b = uuid4();
        assert_ne!(a, b);
        assert_eq!(a.len(), 36);
        assert_eq!(a.as_bytes()[14], b'4');
        assert_eq!(uuid4_hex().len(), 32);
    }

    #[test]
    fn hex_colors() {
        assert!(is_hex_color_3_or_6("#abc"));
        assert!(is_hex_color_3_or_6("#A1b2C3"));
        assert!(!is_hex_color_3_or_6("#abcd"));
        assert!(!is_hex_color_3_or_6("abc"));
        assert!(!is_hex_color_3_or_6("#ggg"));
    }
}
