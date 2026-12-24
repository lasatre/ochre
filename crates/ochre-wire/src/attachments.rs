//! Attachment links in a message, as T3 sends them: `[label](attachment:<file>)`.

/// The scheme message links use for attachment files.
pub const SCHEME: &str = "attachment:";

/// One `[label](attachment:file)` link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    /// Byte range of the whole link (with a leading `!`).
    pub range: std::ops::Range<usize>,
    pub label: String,
    pub file: String,
}

pub fn references(text: &str) -> Vec<Reference> {
    let marker = format!("]({SCHEME}");
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find(&marker).map(|i| i + from) {
        let after = at + marker.len();
        let (Some(open), Some(close)) = (text[..at].rfind('['), text[after..].find(')')) else {
            break;
        };
        let start = if text[..open].ends_with('!') {
            open - 1
        } else {
            open
        };
        let file = &text[after..after + close];
        if !file.is_empty() && !file.contains(['/', '\\']) && start >= from {
            out.push(Reference {
                range: start..after + close + 1,
                label: text[open + 1..at].to_owned(),
                file: file.to_owned(),
            });
        }
        from = after + close + 1;
    }
    out
}

/// The largest file a message takes (T3's `PROVIDER_SEND_TURN_MAX_FILE_BYTES`).
pub const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;

/// The extension of the image `bytes` hold, when it is one Claude accepts.
pub fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some("png"),
        [0xff, 0xd8, 0xff, ..] => Some("jpg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("webp"),
        _ => None,
    }
}

/// How much of a file [`image_size`] needs: a JPEG keeps its size behind its metadata.
pub const IMAGE_HEAD_BYTES: u64 = 256 * 1024;

/// The width and height an image's first bytes declare (PNG, JPEG, GIF, WebP).
pub fn image_size(head: &[u8]) -> Option<(u32, u32)> {
    let le16 = |at: usize| {
        Some(u32::from(u16::from_le_bytes(
            *head.get(at..)?.first_chunk()?,
        )))
    };
    let be16 = |at: usize| {
        Some(u32::from(u16::from_be_bytes(
            *head.get(at..)?.first_chunk()?,
        )))
    };
    let be32 = |at: usize| Some(u32::from_be_bytes(*head.get(at..)?.first_chunk()?));
    let size = match sniff_image(head)? {
        "png" => (be32(16)?, be32(20)?),
        "gif" => (le16(6)?, le16(8)?),
        "webp" => match head.get(12..16)? {
            b"VP8 " => (le16(26)? & 0x3fff, le16(28)? & 0x3fff),
            b"VP8L" => {
                let bits = u32::from_le_bytes(*head.get(21..)?.first_chunk()?);
                ((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1)
            }
            b"VP8X" => {
                let le24 = |at: usize| Some(le16(at)? | u32::from(*head.get(at + 2)?) << 16);
                (le24(24)? + 1, le24(27)? + 1)
            }
            _ => return None,
        },
        _ => {
            let mut at = 2;
            loop {
                if *head.get(at)? != 0xff {
                    return None;
                }
                match *head.get(at + 1)? {
                    0xff => at += 1,
                    0x01 | 0xd0..=0xd7 => at += 2,
                    // The frame headers; C4, C8 and CC are tables.
                    0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => {
                        break (be16(at + 7)?, be16(at + 5)?);
                    }
                    _ => at += 2 + be16(at + 2)? as usize,
                }
            }
        }
    };
    (size.0 > 0 && size.1 > 0).then_some(size)
}

/// The image media type for a file name, when it is one Claude accepts.
pub fn image_type(file: &str) -> Option<&'static str> {
    let ext = file.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn an_images_size_is_read_from_its_head() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend([0, 0, 2, 0xab, 0, 0, 0, 88]);
        assert_eq!(image_size(&png), Some((683, 88)));
        assert_eq!(image_size(&png[..20]), None);
        assert_eq!(image_size(b"GIF89a\x0a\0\x05\0"), Some((10, 5)));
        // An APP0 segment, then the frame.
        let jpeg = [
            0xff, 0xd8, 0xff, 0xe0, 0, 4, 1, 2, 0xff, 0xc2, 0, 17, 8, 0, 88, 2, 0xab, 3,
        ];
        assert_eq!(image_size(&jpeg), Some((683, 88)));
        assert_eq!(image_size(&jpeg[..12]), None);
        let webp = |kind: &[u8; 4], rest: &[u8]| {
            let mut b = b"RIFF\0\0\0\0WEBP".to_vec();
            b.extend(kind);
            b.extend([0; 4]);
            b.extend(rest);
            b
        };
        assert_eq!(
            image_size(&webp(b"VP8X", &[0, 0, 0, 0, 0xaa, 2, 0, 87, 0, 0])),
            Some((683, 88))
        );
        let bits = (682u32 | 87 << 14).to_le_bytes();
        let lossless = [&[0x2f][..], &bits].concat();
        assert_eq!(image_size(&webp(b"VP8L", &lossless)), Some((683, 88)));
        assert_eq!(
            image_size(&webp(b"VP8 ", &[0, 0, 0, 0x9d, 1, 0x2a, 0xab, 2, 88, 0])),
            Some((683, 88))
        );
        assert_eq!(image_size(b"not a picture"), None);
    }
}
