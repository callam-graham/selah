//! Chapters of MP4 files (`.m4b` audiobooks above all), which symphonia does
//! not read: the `chpl` box in `moov/udta`, in the form ffmpeg, mp4v2 and
//! most audiobook tools write.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use selah_protocol::Chapter;

/// Larger than any real chapter list: 255 chapters with 255-byte names.
const MAX_CHPL: u64 = 1 << 17;

pub fn mp4(path: &Path) -> io::Result<Vec<Chapter>> {
    let mut file = File::open(path)?;
    let mut range = (0, file.metadata()?.len());
    for name in [b"moov", b"udta", b"chpl"] {
        match find_box(&mut file, range, name)? {
            Some(inner) => range = inner,
            None => return Ok(Vec::new()),
        }
    }
    let size = range.1 - range.0;
    if size > MAX_CHPL {
        return Ok(Vec::new());
    }
    file.seek(SeekFrom::Start(range.0))?;
    let mut data = Vec::new();
    file.take(size).read_to_end(&mut data)?;
    Ok(parse_chpl(&data).unwrap_or_default())
}

/// The contents of the first `name` box between two offsets.
fn find_box(file: &mut File, (mut at, end): (u64, u64), name: &[u8; 4]) -> io::Result<Option<(u64, u64)>> {
    while end.saturating_sub(at) >= 8 {
        file.seek(SeekFrom::Start(at))?;
        let mut header = [0; 8];
        file.read_exact(&mut header)?;
        let mut body = at + 8;
        let mut size = u64::from(u32::from_be_bytes([header[0], header[1], header[2], header[3]]));
        if size == 1 {
            let mut large = [0; 8];
            file.read_exact(&mut large)?;
            size = u64::from_be_bytes(large);
            body += 8;
        } else if size == 0 {
            size = end - at;
        }
        let Some(next) = at.checked_add(size).filter(|n| *n >= body && *n <= end) else { return Ok(None) };
        if &header[4..] == name {
            return Ok(Some((body, next)));
        }
        at = next;
    }
    Ok(None)
}

/// Version and flags, four reserved bytes (version 1), a count, then for each
/// chapter its start in units of 100 ns and a length-prefixed name.
fn parse_chpl(data: &[u8]) -> Option<Vec<Chapter>> {
    let mut rest = data.get(if *data.first()? == 1 { 8 } else { 4 }..)?;
    let count = *rest.first()?;
    rest = &rest[1..];
    let mut out = Vec::new();
    for n in 1..=count {
        let (start, tail) = rest.split_first_chunk::<8>()?;
        let (len, tail) = tail.split_first()?;
        let (name, tail) = tail.split_at_checked(usize::from(*len))?;
        rest = tail;
        let name = String::from_utf8_lossy(name).trim().to_owned();
        out.push(Chapter {
            start_ms: u64::from_be_bytes(*start) / 10_000,
            title: if name.is_empty() { format!("Chapter {n}") } else { name },
        });
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = u32::try_from(body.len() + 8).unwrap().to_be_bytes().to_vec();
        out.extend(name);
        out.extend(body);
        out
    }

    fn chpl() -> Vec<u8> {
        let mut body = vec![1, 0, 0, 0, 0, 0, 0, 0, 2];
        for (start, name) in [(0u64, "One"), (600_000_000, "")] {
            body.extend(start.to_be_bytes());
            body.push(u8::try_from(name.len()).unwrap());
            body.extend(name.bytes());
        }
        body
    }

    #[test]
    fn reads_chapters() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let moov =
            boxed(b"moov", &[boxed(b"mvhd", &[0; 20]), boxed(b"udta", &boxed(b"chpl", &chpl()))].concat());
        std::fs::write(file.path(), [boxed(b"ftyp", b"M4B "), moov].concat()).unwrap();
        let got = mp4(file.path()).unwrap();
        assert_eq!(
            got,
            [
                Chapter { start_ms: 0, title: "One".into() },
                Chapter { start_ms: 60_000, title: "Chapter 2".into() }
            ]
        );
    }

    #[test]
    fn survives_damage() {
        let whole = chpl();
        for len in 0..whole.len() {
            assert_eq!(parse_chpl(&whole[..len]), None);
        }
        let file = tempfile::NamedTempFile::new().unwrap();
        // A box that claims to be longer than the file, and one of size 1 with a tiny large size.
        for bytes in [&b"\xff\xff\xff\xffmoov"[..], b"\0\0\0\x01moov\0\0\0\0\0\0\0\x02"] {
            std::fs::write(file.path(), bytes).unwrap();
            assert!(mp4(file.path()).unwrap().is_empty());
        }
    }
}
