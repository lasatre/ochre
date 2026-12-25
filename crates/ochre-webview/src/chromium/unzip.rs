//! Just enough of the zip format for the one archive Ochre unpacks.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

fn u16_at(b: &[u8], at: usize) -> usize {
    b.get(at..at + 2)
        .map_or(0, |b| usize::from(u16::from_le_bytes([b[0], b[1]])))
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Unpacks `archive` into `to`, checking every file's size and CRC. Links and names that leave
/// the folder are refused.
pub fn unpack(archive: &Path, to: &Path) -> Result<(), String> {
    let bad = |what: &str| format!("the download is damaged ({what})");
    let io = |e: std::io::Error| e.to_string();
    let mut file = std::fs::File::open(archive).map_err(io)?;
    let len = file.metadata().map_err(io)?.len();
    // The end record is 22 bytes and a comment of at most 64 KB.
    let tail_len = len.min(22 + 65_535);
    file.seek(SeekFrom::Start(len - tail_len)).map_err(io)?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).map_err(io)?;
    let end = tail
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .ok_or_else(|| bad("no end record"))?;
    let (size, start) = (u32_at(&tail, end + 12), u32_at(&tail, end + 16));
    if start == u32::MAX || u64::from(start) + u64::from(size) > len {
        return Err(bad("no directory"));
    }
    let mut directory = vec![0; size as usize];
    file.seek(SeekFrom::Start(start.into())).map_err(io)?;
    file.read_exact(&mut directory).map_err(io)?;

    let mut entry = &directory[..];
    while entry.starts_with(b"PK\x01\x02") {
        let (name_len, extra, comment) = (u16_at(entry, 28), u16_at(entry, 30), u16_at(entry, 32));
        let name = entry
            .get(46..46 + name_len)
            .and_then(|n| std::str::from_utf8(n).ok())
            .ok_or_else(|| bad("a name"))?;
        let (method, crc) = (u16_at(entry, 10), u32_at(entry, 16));
        let (packed, full) = (u32_at(entry, 20), u32_at(entry, 24));
        let (mode, offset) = (u32_at(entry, 38) >> 16, u32_at(entry, 42));
        let path = super::install::inside(name).ok_or_else(|| bad("a name"))?;
        if mode & 0o170_000 == 0o120_000 {
            return Err(bad("a link"));
        }
        let target = to.join(path);
        if name.ends_with('/') {
            std::fs::create_dir_all(&target).map_err(io)?;
        } else {
            if let Some(dir) = target.parent() {
                std::fs::create_dir_all(dir).map_err(io)?;
            }
            let mut local = [0u8; 30];
            file.seek(SeekFrom::Start(offset.into())).map_err(io)?;
            file.read_exact(&mut local).map_err(io)?;
            let skip = (u16_at(&local, 26) + u16_at(&local, 28)) as i64;
            file.seek(SeekFrom::Current(skip)).map_err(io)?;
            let body = (&mut file).take(packed.into());
            let mut from: Box<dyn Read + '_> = match method {
                0 => Box::new(body),
                8 => Box::new(flate2::read::DeflateDecoder::new(body)),
                _ => return Err(bad("how it is packed")),
            };
            let mut out = std::io::BufWriter::new(std::fs::File::create(&target).map_err(io)?);
            let mut sum = flate2::Crc::new();
            let mut buffer = vec![0; 128 * 1024];
            loop {
                let read = from.read(&mut buffer).map_err(io)?;
                if read == 0 {
                    break;
                }
                sum.update(&buffer[..read]);
                if sum.amount() > full {
                    break;
                }
                out.write_all(&buffer[..read]).map_err(io)?;
            }
            out.flush().map_err(io)?;
            if sum.sum() != crc || sum.amount() != full {
                return Err(bad(name));
            }
            use std::os::unix::fs::PermissionsExt;
            let mode = if mode & 0o111 != 0 { 0o755 } else { 0o644 };
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode)).map_err(io)?;
        }
        entry = entry
            .get(46 + name_len + extra + comment..)
            .unwrap_or_default();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One stored file named `name`, holding `hi`, claiming `crc`.
    fn zip(name: &str, crc: u32, mode: u32) -> Vec<u8> {
        let n = name.len() as u16;
        let mut z = b"PK\x03\x04".to_vec();
        z.extend([0; 22]);
        z.extend(n.to_le_bytes());
        z.extend([0; 2]);
        z.extend(name.as_bytes());
        z.extend(b"hi");
        let start = z.len() as u32;
        z.extend(b"PK\x01\x02");
        z.extend([0; 12]);
        z.extend(crc.to_le_bytes());
        z.extend(2u32.to_le_bytes());
        z.extend(2u32.to_le_bytes());
        z.extend(n.to_le_bytes());
        z.extend([0; 8]);
        z.extend((mode << 16).to_le_bytes());
        z.extend(0u32.to_le_bytes());
        z.extend(name.as_bytes());
        let size = z.len() as u32 - start;
        z.extend(b"PK\x05\x06");
        z.extend([0; 8]);
        z.extend(size.to_le_bytes());
        z.extend(start.to_le_bytes());
        z.extend([0; 2]);
        z
    }

    fn unpacked(bytes: &[u8]) -> (tempfile::TempDir, Result<(), String>) {
        let dir = tempfile::tempdir().expect("dir");
        let archive = dir.path().join("a.zip");
        std::fs::write(&archive, bytes).expect("write");
        let result = unpack(&archive, &dir.path().join("out"));
        (dir, result)
    }

    #[test]
    fn a_file_comes_out_as_it_went_in_and_may_run() {
        use std::os::unix::fs::PermissionsExt;
        let mut crc = flate2::Crc::new();
        crc.update(b"hi");
        let (dir, result) = unpacked(&zip("d/f", crc.sum(), 0o100_755));
        assert_eq!(result, Ok(()));
        let file = dir.path().join("out/d/f");
        assert_eq!(std::fs::read(&file).expect("file"), b"hi");
        let mode = std::fs::metadata(&file).expect("file").permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        // The same archive with a wrong sum, a name that leaves the folder, and a link.
        assert!(unpacked(&zip("d/f", 1, 0o100_644)).1.is_err());
        let (dir, result) = unpacked(&zip("../f", crc.sum(), 0o100_644));
        assert!(result.is_err() && !dir.path().join("f").exists());
        assert!(unpacked(&zip("l", crc.sum(), 0o120_777)).1.is_err());
        assert!(unpacked(b"not a zip").1.is_err());
    }
}
