//! Minimal, dependency-free archive writers (tar.gz and zip).
//!
//! `rr-tools` may only depend on std, serde_json and sha2, and the release must not rely on tools that differ
//! between runners (Windows has no `gzip`, macOS has no GNU `tar`).  The output is deterministic: all timestamps are
//! fixed, so packaging the same binaries twice yields the same archive and the same checksum.

use std::fmt;

/// One file inside an archive.  `path` uses `/` separators and is relative to the archive root.
#[derive(Debug, Clone)]
pub struct Entry {
    pub path: String,
    pub data: Vec<u8>,
    pub executable: bool,
}

impl Entry {
    pub fn new(path: impl Into<String>, data: Vec<u8>, executable: bool) -> Self {
        Self {
            path: path.into(),
            data,
            executable,
        }
    }

    fn mode(&self) -> u32 {
        if self.executable {
            0o755
        } else {
            0o644
        }
    }
}

#[derive(Debug)]
pub struct ArchiveError(pub String);

impl fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ArchiveError {}

fn crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *slot = c;
    }
    table
}

pub fn crc32(data: &[u8]) -> u32 {
    let table = crc32_table();
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc = table[((crc ^ u32::from(byte)) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

// ---------------------------------------------------------------------------------------------------------------
// Deflate: one block with the fixed Huffman code and a hash-chain LZ77 matcher.  Not as small as zlib -9, but
// simple enough to verify by reading, and typically 60-70 % of the input for executables.
// ---------------------------------------------------------------------------------------------------------------

const WINDOW: usize = 32768;
const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;
const MAX_CHAIN: usize = 48;
const HASH_BITS: u32 = 15;

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

struct BitWriter {
    out: Vec<u8>,
    acc: u64,
    nbits: u32,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            out: Vec::new(),
            acc: 0,
            nbits: 0,
        }
    }

    /// Deflate packs bits starting at the least significant bit of each byte.
    fn put(&mut self, value: u32, count: u32) {
        self.acc |= u64::from(value) << self.nbits;
        self.nbits += count;
        while self.nbits >= 8 {
            self.out.push((self.acc & 0xFF) as u8);
            self.acc >>= 8;
            self.nbits -= 8;
        }
    }

    /// Huffman codes are defined most significant bit first, so they are reversed before packing.
    fn put_code(&mut self, code: u32, len: u32) {
        let reversed = code.reverse_bits() >> (32 - len);
        self.put(reversed, len);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.nbits > 0 {
            self.out.push((self.acc & 0xFF) as u8);
        }
        self.out
    }
}

fn put_literal_or_length_symbol(w: &mut BitWriter, sym: u32) {
    match sym {
        0..=143 => w.put_code(0x30 + sym, 8),
        144..=255 => w.put_code(0x190 + (sym - 144), 9),
        256..=279 => w.put_code(sym - 256, 7),
        _ => w.put_code(0xC0 + (sym - 280), 8),
    }
}

fn index_of_base(table: &[u16], value: usize) -> usize {
    table
        .iter()
        .rposition(|&base| usize::from(base) <= value)
        .unwrap_or(0)
}

fn hash3(data: &[u8], pos: usize) -> usize {
    let v =
        u32::from(data[pos]) | (u32::from(data[pos + 1]) << 8) | (u32::from(data[pos + 2]) << 16);
    (v.wrapping_mul(0x9E37_79B1) >> (32 - HASH_BITS)) as usize
}

pub fn deflate(data: &[u8]) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.put(1, 1); // BFINAL
    w.put(1, 2); // BTYPE = fixed Huffman
    let mut head = vec![u32::MAX; 1 << HASH_BITS];
    let mut prev = vec![u32::MAX; WINDOW];
    let insert = |pos: usize, head: &mut Vec<u32>, prev: &mut Vec<u32>| {
        if pos + MIN_MATCH <= data.len() {
            let h = hash3(data, pos);
            prev[pos & (WINDOW - 1)] = head[h];
            head[h] = pos as u32;
        }
    };
    let mut i = 0usize;
    while i < data.len() {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;
        if i + MIN_MATCH <= data.len() {
            let max_len = MAX_MATCH.min(data.len() - i);
            let mut candidate = head[hash3(data, i)];
            let mut chain = MAX_CHAIN;
            while candidate != u32::MAX && chain > 0 {
                let p = candidate as usize;
                let dist = i - p;
                if dist > WINDOW {
                    break;
                }
                let mut len = 0usize;
                while len < max_len && data[p + len] == data[i + len] {
                    len += 1;
                }
                if len > best_len {
                    best_len = len;
                    best_dist = dist;
                    if len == max_len {
                        break;
                    }
                }
                let next = prev[p & (WINDOW - 1)];
                // A slot that was reused for a newer position points forward: the chain is stale.
                if next == u32::MAX || (next as usize) >= p {
                    break;
                }
                candidate = next;
                chain -= 1;
            }
        }
        if best_len >= MIN_MATCH {
            let li = index_of_base(&LEN_BASE, best_len);
            put_literal_or_length_symbol(&mut w, 257 + li as u32);
            if LEN_EXTRA[li] > 0 {
                w.put(
                    (best_len - usize::from(LEN_BASE[li])) as u32,
                    u32::from(LEN_EXTRA[li]),
                );
            }
            let di = index_of_base(&DIST_BASE, best_dist);
            w.put_code(di as u32, 5);
            if DIST_EXTRA[di] > 0 {
                w.put(
                    (best_dist - usize::from(DIST_BASE[di])) as u32,
                    u32::from(DIST_EXTRA[di]),
                );
            }
            for k in 0..best_len {
                insert(i + k, &mut head, &mut prev);
            }
            i += best_len;
        } else {
            put_literal_or_length_symbol(&mut w, u32::from(data[i]));
            insert(i, &mut head, &mut prev);
            i += 1;
        }
    }
    put_literal_or_length_symbol(&mut w, 256);
    w.finish()
}

/// gzip container (RFC 1952) with a zero timestamp so the output is reproducible.
pub fn gzip(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 0xFF];
    out.extend(deflate(data));
    out.extend(crc32(data).to_le_bytes());
    out.extend((data.len() as u32).to_le_bytes());
    out
}

// ---------------------------------------------------------------------------------------------------------------
// tar (ustar)
// ---------------------------------------------------------------------------------------------------------------

fn write_octal(field: &mut [u8], value: u64) {
    let width = field.len() - 1;
    let text = format!("{value:0width$o}");
    field[..width].copy_from_slice(text.as_bytes());
    field[width] = 0;
}

fn split_tar_name(path: &str) -> Result<(String, String), ArchiveError> {
    if path.len() <= 100 {
        return Ok((String::new(), path.to_string()));
    }
    // ustar stores up to 155 bytes of directory prefix plus a 100 byte name.
    for (idx, _) in path.match_indices('/') {
        let (prefix, name) = (&path[..idx], &path[idx + 1..]);
        if prefix.len() <= 155 && name.len() <= 100 && !name.is_empty() {
            return Ok((prefix.to_string(), name.to_string()));
        }
    }
    Err(ArchiveError(format!(
        "path too long for a tar archive: {path}"
    )))
}

pub fn tar(entries: &[Entry]) -> Result<Vec<u8>, ArchiveError> {
    let mut out = Vec::new();
    for entry in entries {
        let (prefix, name) = split_tar_name(&entry.path)?;
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        write_octal(&mut header[100..108], u64::from(entry.mode()));
        write_octal(&mut header[108..116], 0);
        write_octal(&mut header[116..124], 0);
        write_octal(&mut header[124..136], entry.data.len() as u64);
        write_octal(&mut header[136..148], 0);
        header[148..156].fill(b' ');
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        header[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
        let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
        let text = format!("{sum:06o}\0 ");
        header[148..156].copy_from_slice(text.as_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(&entry.data);
        let pad = (512 - entry.data.len() % 512) % 512;
        out.extend(std::iter::repeat_n(0u8, pad));
    }
    out.extend(std::iter::repeat_n(0u8, 1024));
    Ok(out)
}

pub fn tar_gz(entries: &[Entry]) -> Result<Vec<u8>, ArchiveError> {
    Ok(gzip(&tar(entries)?))
}

// ---------------------------------------------------------------------------------------------------------------
// zip
// ---------------------------------------------------------------------------------------------------------------

const DOS_TIME: u16 = 0;
const DOS_DATE: u16 = (1 << 5) | 1; // 1980-01-01, the earliest representable date

pub fn zip(entries: &[Entry]) -> Result<Vec<u8>, ArchiveError> {
    if entries.len() > usize::from(u16::MAX) {
        return Err(ArchiveError("too many files for a zip archive".into()));
    }
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for entry in entries {
        let crc = crc32(&entry.data);
        let packed = deflate(&entry.data);
        let (method, payload): (u16, &[u8]) = if packed.len() < entry.data.len() {
            (8, &packed)
        } else {
            (0, &entry.data)
        };
        let too_big = |n: usize| u32::try_from(n).is_err();
        if too_big(entry.data.len()) || too_big(payload.len()) || too_big(out.len()) {
            return Err(ArchiveError(format!(
                "{} is too large for a zip archive",
                entry.path
            )));
        }
        let name = entry.path.as_bytes();
        let offset = out.len() as u32;
        out.extend(0x0403_4B50u32.to_le_bytes());
        out.extend(20u16.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(method.to_le_bytes());
        out.extend(DOS_TIME.to_le_bytes());
        out.extend(DOS_DATE.to_le_bytes());
        out.extend(crc.to_le_bytes());
        out.extend((payload.len() as u32).to_le_bytes());
        out.extend((entry.data.len() as u32).to_le_bytes());
        out.extend((name.len() as u16).to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(payload);

        central.extend(0x0201_4B50u32.to_le_bytes());
        central.extend(((3u16 << 8) | 20).to_le_bytes()); // made on Unix: the mode below is honoured
        central.extend(20u16.to_le_bytes());
        central.extend(0u16.to_le_bytes());
        central.extend(method.to_le_bytes());
        central.extend(DOS_TIME.to_le_bytes());
        central.extend(DOS_DATE.to_le_bytes());
        central.extend(crc.to_le_bytes());
        central.extend((payload.len() as u32).to_le_bytes());
        central.extend((entry.data.len() as u32).to_le_bytes());
        central.extend((name.len() as u16).to_le_bytes());
        central.extend(0u16.to_le_bytes());
        central.extend(0u16.to_le_bytes());
        central.extend(0u16.to_le_bytes());
        central.extend(0u16.to_le_bytes());
        central.extend(((0o100000 | entry.mode()) << 16).to_le_bytes());
        central.extend(offset.to_le_bytes());
        central.extend_from_slice(name);
    }
    if u32::try_from(out.len() + central.len()).is_err() {
        return Err(ArchiveError("zip archive larger than 4 GiB".into()));
    }
    let central_offset = out.len() as u32;
    let central_len = central.len() as u32;
    out.extend(central);
    out.extend(0x0605_4B50u32.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend(central_len.to_le_bytes());
    out.extend(central_offset.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    Ok(out)
}

/// Readers used by the tests (and by nothing else): they decode only what the writers above produce.
#[cfg(test)]
pub mod reader {
    use super::*;

    struct Bits<'a> {
        data: &'a [u8],
        pos: usize,
    }

    impl Bits<'_> {
        fn bit(&mut self) -> u32 {
            let byte = self.data[self.pos / 8];
            let bit = (byte >> (self.pos % 8)) & 1;
            self.pos += 1;
            u32::from(bit)
        }
        fn bits(&mut self, n: u32) -> u32 {
            (0..n).fold(0, |acc, i| acc | (self.bit() << i))
        }
        fn code(&mut self, n: u32) -> u32 {
            (0..n).fold(0, |acc, _| (acc << 1) | self.bit())
        }
    }

    pub fn inflate(data: &[u8]) -> Vec<u8> {
        let mut r = Bits { data, pos: 0 };
        let mut out: Vec<u8> = Vec::new();
        loop {
            let last = r.bit();
            let kind = r.bits(2);
            match kind {
                0 => {
                    r.pos = r.pos.div_ceil(8) * 8;
                    let len = r.bits(16) as usize;
                    r.bits(16);
                    for _ in 0..len {
                        out.push(r.bits(8) as u8);
                    }
                }
                1 => loop {
                    let mut c = r.code(7);
                    let sym = if c <= 0x17 {
                        256 + c
                    } else {
                        c = (c << 1) | r.bit();
                        if (0x30..=0xBF).contains(&c) {
                            c - 0x30
                        } else if (0xC0..=0xC7).contains(&c) {
                            280 + c - 0xC0
                        } else {
                            c = (c << 1) | r.bit();
                            144 + c - 0x190
                        }
                    };
                    if sym < 256 {
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let li = (sym - 257) as usize;
                        let len =
                            usize::from(LEN_BASE[li]) + r.bits(u32::from(LEN_EXTRA[li])) as usize;
                        let di = r.code(5) as usize;
                        let dist =
                            usize::from(DIST_BASE[di]) + r.bits(u32::from(DIST_EXTRA[di])) as usize;
                        for _ in 0..len {
                            out.push(out[out.len() - dist]);
                        }
                    }
                },
                _ => panic!("unsupported deflate block type {kind}"),
            }
            if last == 1 {
                return out;
            }
        }
    }

    pub fn gunzip(data: &[u8]) -> Vec<u8> {
        assert_eq!(&data[..3], &[0x1F, 0x8B, 8]);
        let body = &data[10..data.len() - 8];
        let out = inflate(body);
        let trailer = &data[data.len() - 8..];
        assert_eq!(
            u32::from_le_bytes(trailer[..4].try_into().unwrap()),
            crc32(&out)
        );
        assert_eq!(
            u32::from_le_bytes(trailer[4..].try_into().unwrap()) as usize,
            out.len()
        );
        out
    }

    /// Returns (path, data, mode) for every regular file.
    pub fn untar(data: &[u8]) -> Vec<(String, Vec<u8>, u32)> {
        let mut files = Vec::new();
        let mut pos = 0;
        while pos + 512 <= data.len() && data[pos..pos + 512].iter().any(|&b| b != 0) {
            let header = &data[pos..pos + 512];
            let text = |range: std::ops::Range<usize>| {
                String::from_utf8_lossy(&header[range])
                    .trim_end_matches('\0')
                    .to_string()
            };
            let octal =
                |range: std::ops::Range<usize>| u64::from_str_radix(text(range).trim(), 8).unwrap();
            let mut expected = header.to_vec();
            expected[148..156].fill(b' ');
            let sum: u32 = expected.iter().map(|&b| u32::from(b)).sum();
            assert_eq!(u64::from(sum), octal(148..154), "tar checksum");
            let prefix = text(345..500);
            let name = text(0..100);
            let path = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let size = octal(124..135) as usize;
            let mode = octal(100..107) as u32;
            files.push((path, data[pos + 512..pos + 512 + size].to_vec(), mode));
            pos += 512 + size.div_ceil(512) * 512;
        }
        files
    }

    pub fn unzip(data: &[u8]) -> Vec<(String, Vec<u8>, u32)> {
        let u16at = |p: usize| u16::from_le_bytes(data[p..p + 2].try_into().unwrap());
        let u32at = |p: usize| u32::from_le_bytes(data[p..p + 4].try_into().unwrap());
        let eocd = data.len() - 22;
        assert_eq!(u32at(eocd), 0x0605_4B50);
        let count = usize::from(u16at(eocd + 10));
        let mut pos = u32at(eocd + 16) as usize;
        let mut files = Vec::new();
        for _ in 0..count {
            assert_eq!(u32at(pos), 0x0201_4B50);
            let method = u16at(pos + 10);
            let crc = u32at(pos + 16);
            let csize = u32at(pos + 20) as usize;
            let usize_ = u32at(pos + 24) as usize;
            let nlen = usize::from(u16at(pos + 28));
            let mode = u32at(pos + 38) >> 16;
            let local = u32at(pos + 42) as usize;
            let name = String::from_utf8(data[pos + 46..pos + 46 + nlen].to_vec()).unwrap();
            let lnlen = usize::from(u16at(local + 26));
            let lelen = usize::from(u16at(local + 28));
            let start = local + 30 + lnlen + lelen;
            let raw = &data[start..start + csize];
            let body = if method == 8 {
                inflate(raw)
            } else {
                raw.to_vec()
            };
            assert_eq!(body.len(), usize_);
            assert_eq!(crc32(&body), crc);
            files.push((name, body, mode & 0o777));
            pos += 46 + nlen;
        }
        files
    }
}

#[cfg(test)]
mod tests {
    use super::reader::*;
    use super::*;

    fn sample(len: usize) -> Vec<u8> {
        let mut state = 12345u32;
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            // Mix of repetitive text and noise, like a real executable.
            if (state >> 28) < 10 {
                out.extend_from_slice(b"RubberRingFollower ");
            } else {
                out.push((state >> 16) as u8);
            }
        }
        out.truncate(len);
        out
    }

    #[test]
    fn crc32_matches_the_reference_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn deflate_round_trips_and_compresses() {
        for len in [0usize, 1, 2, 3, 100, 70_000, 400_000] {
            let data = sample(len);
            assert_eq!(inflate(&deflate(&data)), data, "length {len}");
        }
        let zeros = vec![0u8; 100_000];
        let packed = deflate(&zeros);
        assert!(packed.len() < 1_000, "{} bytes", packed.len());
        assert_eq!(inflate(&packed), zeros);
    }

    #[test]
    fn gzip_round_trips() {
        let data = sample(50_000);
        assert_eq!(gunzip(&gzip(&data)), data);
    }

    #[test]
    fn tar_keeps_names_modes_and_long_paths() {
        let long = format!("{}/{}", "d".repeat(90), "f".repeat(60));
        let entries = vec![
            Entry::new("Run", b"binary".to_vec(), true),
            Entry::new("docs/README.md", vec![b'x'; 1024], false),
            Entry::new(long.clone(), b"deep".to_vec(), false),
        ];
        let files = untar(&tar(&entries).unwrap());
        assert_eq!(files.len(), 3);
        assert_eq!(files[0], ("Run".to_string(), b"binary".to_vec(), 0o755));
        assert_eq!(files[1].0, "docs/README.md");
        assert_eq!(files[1].1.len(), 1024);
        assert_eq!(files[1].2, 0o644);
        assert_eq!(files[2].0, long);
        assert!(tar(&[Entry::new("x".repeat(300), vec![], false)]).is_err());
    }

    #[test]
    fn zip_round_trips_with_modes() {
        let entries = vec![
            Entry::new("App/App", sample(30_000), true),
            Entry::new("App/tiny", b"ab".to_vec(), false),
        ];
        let files = unzip(&zip(&entries).unwrap());
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].0, "App/App");
        assert_eq!(files[0].1, entries[0].data);
        assert_eq!(files[0].2, 0o755);
        assert_eq!(files[1].1, b"ab");
        assert_eq!(files[1].2, 0o644);
    }

    #[test]
    fn archives_are_deterministic() {
        let entries = vec![Entry::new("a", sample(5_000), false)];
        assert_eq!(tar_gz(&entries).unwrap(), tar_gz(&entries).unwrap());
        assert_eq!(zip(&entries).unwrap(), zip(&entries).unwrap());
    }
}
