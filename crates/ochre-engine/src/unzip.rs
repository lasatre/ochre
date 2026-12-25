//! Unpacks zip archives where the system's `tar` cannot (GNU tar on Linux; Windows and macOS have
//! bsdtar, which can) and `unzip` may not be installed.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

struct Entry {
    name: String,
    deflated: bool,
    crc: u32,
    packed: u64,
    size: u64,
    offset: u64,
    /// The Unix mode, 0 when the archive was made elsewhere.
    mode: u32,
}

const DAMAGED: &str = "the zip file is damaged";
const MAX_DIRECTORY_BYTES: u64 = 64 * 1024 * 1024;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn entries(file: &mut std::fs::File) -> Result<Vec<Entry>, String> {
    let io = |e: std::io::Error| e.to_string();
    // The end record is the last thing in the file, before a comment of at most 64 KiB.
    let len = file.seek(SeekFrom::End(0)).map_err(io)?;
    let tail_at = len.saturating_sub(65_557);
    file.seek(SeekFrom::Start(tail_at)).map_err(io)?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).map_err(io)?;
    let end = tail
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .ok_or(DAMAGED)?;
    let size = u32_at(&tail, end + 12).ok_or(DAMAGED)?;
    let start = u32_at(&tail, end + 16).ok_or(DAMAGED)?;
    if size == u32::MAX || start == u32::MAX {
        return Err("the zip file is too large".into());
    }
    if u64::from(size) > MAX_DIRECTORY_BYTES {
        return Err(DAMAGED.into());
    }
    file.seek(SeekFrom::Start(start.into())).map_err(io)?;
    let mut directory = vec![0; size as usize];
    file.read_exact(&mut directory).map_err(io)?;
    let mut out = Vec::new();
    let mut rest = directory.as_slice();
    while !rest.is_empty() {
        let (entry, length) = parse_entry(rest)?;
        out.push(entry);
        rest = rest.get(length..).ok_or(DAMAGED)?;
    }
    Ok(out)
}

/// The entry a central directory starts with, and its length there.
fn parse_entry(b: &[u8]) -> Result<(Entry, usize), String> {
    if !b.starts_with(b"PK\x01\x02") {
        return Err(DAMAGED.into());
    }
    let short = |at| u16_at(b, at).ok_or(DAMAGED);
    let long = |at| u32_at(b, at).ok_or(DAMAGED);
    let (name, extra, comment) = (short(28)?, short(30)?, short(32)?);
    let name_end = 46 + usize::from(name);
    let entry = Entry {
        name: String::from_utf8_lossy(b.get(46..name_end).ok_or(DAMAGED)?).into_owned(),
        deflated: match short(10)? {
            0 => false,
            8 => true,
            _ => return Err("the zip file is packed in a way Ochre cannot read".into()),
        },
        crc: long(16)?,
        packed: long(20)?.into(),
        size: long(24)?.into(),
        offset: long(42)?.into(),
        // The high byte of "made by" is 3 for Unix.
        mode: if short(4)? >> 8 == 3 {
            long(38)? >> 16
        } else {
            0
        },
    };
    if short(8)? & 1 != 0 {
        return Err("the zip file has a password".into());
    }
    let large = u64::from(u32::MAX);
    if [entry.packed, entry.size, entry.offset].contains(&large) {
        return Err("the zip file is too large".into());
    }
    Ok((entry, name_end + usize::from(extra) + usize::from(comment)))
}

/// Where a name leads below the target folder; `None` when that is not certain.
fn inside(name: &str) -> Option<PathBuf> {
    let mut path = PathBuf::new();
    for part in name
        .split(['/', '\\'])
        .filter(|p| !p.is_empty() && *p != ".")
    {
        if part == ".." || part.contains([':', '\0']) {
            return None;
        }
        path.push(part);
    }
    (!name.starts_with(['/', '\\']) && !path.as_os_str().is_empty()).then_some(path)
}

/// Whether a link at `link` stays below the target folder.
fn stays(link: &Path, to: &str) -> bool {
    let mut depth = link.components().count() as i64 - 1;
    !to.starts_with('/')
        && to
            .split('/')
            .filter(|p| !p.is_empty() && *p != ".")
            .all(|p| {
                depth += if p == ".." { -1 } else { 1 };
                depth >= 0
            })
}

fn copy(file: &mut std::fs::File, entry: &Entry, to: &mut dyn Write) -> Result<(), String> {
    let io = |e: std::io::Error| e.to_string();
    let mut head = [0; 30];
    file.seek(SeekFrom::Start(entry.offset)).map_err(io)?;
    file.read_exact(&mut head).map_err(io)?;
    if !head.starts_with(b"PK\x03\x04") {
        return Err(DAMAGED.into());
    }
    let skip = u16_at(&head, 26).ok_or(DAMAGED)? as i64 + u16_at(&head, 28).ok_or(DAMAGED)? as i64;
    file.seek(SeekFrom::Current(skip)).map_err(io)?;
    let packed = file.take(entry.packed);
    let mut content: Box<dyn Read> = if entry.deflated {
        Box::new(flate2::read::DeflateDecoder::new(packed))
    } else {
        Box::new(packed)
    };
    // One byte more than it says shows that it lies.
    let mut content = flate2::CrcReader::new((&mut content).take(entry.size + 1));
    let written = std::io::copy(&mut content, to).map_err(io)?;
    if written != entry.size || content.crc().sum() != entry.crc {
        return Err(DAMAGED.into());
    }
    Ok(())
}

/// Unpacks `archive` into `target`, with each file's executable bit. Nothing is written when a
/// name leads out of it.
pub fn unpack(archive: &Path, target: &Path) -> Result<(), String> {
    let mut file = std::fs::File::open(archive).map_err(|e| e.to_string())?;
    let entries = entries(&mut file)?;
    let mut paths = Vec::new();
    for entry in &entries {
        let path = inside(&entry.name).ok_or_else(|| format!("unsafe path: {}", entry.name))?;
        paths.push(path);
    }
    let io = |e: std::io::Error| e.to_string();
    let mut links = Vec::new();
    for (entry, path) in entries.iter().zip(&paths) {
        let to = target.join(path);
        if entry.name.ends_with('/') {
            std::fs::create_dir_all(&to).map_err(io)?;
            continue;
        }
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        if entry.mode & 0o170_000 == 0o120_000 {
            let mut text = Vec::new();
            copy(&mut file, entry, &mut text)?;
            let text = String::from_utf8(text).map_err(|_| DAMAGED)?;
            if !stays(path, &text) {
                return Err(format!("unsafe link: {}", entry.name));
            }
            links.push((to, text));
            continue;
        }
        let mut out = std::fs::File::create(&to).map_err(io)?;
        copy(&mut file, entry, &mut out)?;
        if entry.mode & 0o111 != 0 {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::Permissions::from_mode(0o755);
            out.set_permissions(mode).map_err(io)?;
        }
    }
    // Links come last, so that nothing is written through one.
    for (at, to) in links {
        std::os::unix::fs::symlink(to, at).map_err(io)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    /// A zip file as Info-ZIP writes one: `(name, mode, content)`, every other one deflated.
    fn zip(files: &[(&str, u32, &str)]) -> Vec<u8> {
        let (mut out, mut directory) = (Vec::new(), Vec::new());
        for (i, (name, mode, content)) in files.iter().enumerate() {
            let mut crc = flate2::Crc::new();
            crc.update(content.as_bytes());
            let packed = if i % 2 == 0 {
                content.as_bytes().to_vec()
            } else {
                let mut e = flate2::write::DeflateEncoder::new(Vec::new(), Default::default());
                e.write_all(content.as_bytes()).expect("packs");
                e.finish().expect("packs")
            };
            let offset = out.len() as u32;
            let mut common = Vec::new();
            for n in [20u16, 0, if i % 2 == 0 { 0 } else { 8 }, 0, 0] {
                common.extend(n.to_le_bytes());
            }
            for n in [crc.sum(), packed.len() as u32, content.len() as u32] {
                common.extend(n.to_le_bytes());
            }
            common.extend((name.len() as u16).to_le_bytes());
            common.extend(0u16.to_le_bytes());
            out.extend(b"PK\x03\x04");
            out.extend(&common);
            out.extend(name.as_bytes());
            out.extend(&packed);
            directory.extend(b"PK\x01\x02");
            directory.extend((3u16 << 8 | 20).to_le_bytes());
            directory.extend(&common);
            directory.extend([0; 6]);
            directory.extend((mode << 16).to_le_bytes());
            directory.extend(offset.to_le_bytes());
            directory.extend(name.as_bytes());
        }
        let start = out.len() as u32;
        out.extend(&directory);
        out.extend(b"PK\x05\x06");
        out.extend([0; 4]);
        out.extend([(files.len() as u16).to_le_bytes(); 2].concat());
        out.extend((directory.len() as u32).to_le_bytes());
        out.extend(start.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out
    }

    fn unpacked(bytes: &[u8]) -> (ochre_testdir::TempDir, Result<(), String>) {
        let dir = ochre_testdir::tempdir().expect("a folder");
        std::fs::write(dir.path().join("a.zip"), bytes).expect("written");
        let result = unpack(&dir.path().join("a.zip"), &dir.path().join("out"));
        (dir, result)
    }

    #[test]
    fn files_come_out_whole_with_their_modes_and_links() {
        let text = "hello ".repeat(5000);
        let (dir, result) = unpacked(&zip(&[
            ("bin/", 0o040_755, ""),
            ("bin/agent", 0o100_755, &text),
            ("readme.txt", 0o100_644, "read me"),
            ("bin/link", 0o120_777, "../readme.txt"),
        ]));
        assert_eq!(result, Ok(()));
        let out = dir.path().join("out");
        let mode = |name: &str| {
            let meta = std::fs::metadata(out.join(name)).expect(name);
            meta.permissions().mode() & 0o111
        };
        assert_eq!(
            std::fs::read_to_string(out.join("bin/agent")).expect("read"),
            text
        );
        assert_eq!(
            std::fs::read_to_string(out.join("bin/link")).expect("read"),
            "read me"
        );
        assert_eq!((mode("bin/agent"), mode("readme.txt")), (0o111, 0));
    }

    #[test]
    fn nothing_leaves_the_folder_and_damage_shows() {
        for name in ["../evil", "/evil", "a/../../evil", "c:evil"] {
            let (dir, result) = unpacked(&zip(&[("fine", 0, "x"), (name, 0, "x")]));
            assert!(result.is_err(), "{name}");
            assert!(!dir.path().join("out/fine").exists());
        }
        for to in ["/etc/passwd", "../outside", "a/../../outside"] {
            let (_dir, result) = unpacked(&zip(&[("link", 0o120_777, to)]));
            assert!(result.is_err(), "{to}");
        }
        let mut bytes = zip(&[("name", 0, "content")]);
        let at = bytes
            .windows(7)
            .position(|w| w == b"content")
            .expect("there");
        bytes[at] ^= 1;
        assert_eq!(unpacked(&bytes).1, Err(DAMAGED.to_owned()));
        assert!(unpacked(b"not a zip").1.is_err());
    }
}
