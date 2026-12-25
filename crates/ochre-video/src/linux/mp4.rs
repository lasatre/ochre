//! A plain MP4 file with one H.264 track of a constant rate: the pictures first, and the index
//! after them when the recording ends.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

/// Ticks per frame; the track's clock runs `fps` times as fast.
const TICKS: u32 = 1_000;
/// NAL unit types.
const IDR: u8 = 5;
const SPS: u8 = 7;
const PPS: u8 = 8;
const DELIMITER: u8 = 9;

pub struct Mp4File {
    out: BufWriter<File>,
    width: u16,
    height: u16,
    fps: u32,
    /// Where the pictures' box starts, and how long it is so far (its header included).
    media_at: u64,
    media: u64,
    sizes: Vec<u32>,
    keyframes: Vec<u32>,
    sps: Vec<u8>,
    pps: Vec<u8>,
}

fn io(error: std::io::Error) -> String {
    format!("the video file: {error}")
}

/// A box: its size, its name and its content.
fn atom(name: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let size = 8 + parts.iter().map(|part| part.len()).sum::<usize>();
    let mut out = Vec::with_capacity(size);
    out.extend((size as u32).to_be_bytes());
    out.extend(name);
    for part in parts {
        out.extend(*part);
    }
    out
}

fn numbers(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

fn shorts(values: &[u16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// The NAL units of an Annex B stream, without their start codes.
fn nal_units(stream: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut at = 0;
    while at + 3 <= stream.len() {
        if stream[at..at + 3] == [0, 0, 1] {
            starts.push(at);
            at += 3;
        } else {
            at += 1;
        }
    }
    let ends = starts.iter().skip(1).copied().chain([stream.len()]);
    starts
        .iter()
        .zip(ends)
        .map(|(start, end)| {
            let unit = &stream[start + 3..end];
            // Zeros before the next start code belong to it, not to this unit.
            let kept = unit
                .iter()
                .rposition(|b| *b != 0)
                .map_or(0, |last| last + 1);
            &unit[..kept]
        })
        .filter(|unit| !unit.is_empty())
        .collect()
}

impl Mp4File {
    pub fn create(path: &Path, width: u32, height: u32, fps: u32) -> Result<Self, String> {
        let side = |side: u32| u16::try_from(side).map_err(|_| "the video is too large");
        let (width, height) = (side(width)?, side(height)?);
        let mut out = BufWriter::new(File::create(path).map_err(io)?);
        let kind = atom(b"ftyp", &[b"isom", &numbers(&[0x200]), b"isomiso2avc1mp41"]);
        out.write_all(&kind).map_err(io)?;
        // The length is 64 bits wide and filled in at the end.
        out.write_all(&atom(b"mdat", &[&[0; 8]])).map_err(io)?;
        Ok(Self {
            out,
            width,
            height,
            fps,
            media_at: kind.len() as u64,
            media: 16,
            sizes: Vec::new(),
            keyframes: Vec::new(),
            sps: Vec::new(),
            pps: Vec::new(),
        })
    }

    /// Adds one encoded frame, as the encoder's Annex B stream.
    pub fn append(&mut self, stream: &[u8]) -> Result<(), String> {
        let mut size = 0u32;
        let mut key = false;
        for unit in nal_units(stream) {
            match unit[0] & 0x1f {
                SPS => {
                    if self.sps.is_empty() {
                        self.sps = unit.to_vec();
                    }
                    continue;
                }
                PPS => {
                    if self.pps.is_empty() {
                        self.pps = unit.to_vec();
                    }
                    continue;
                }
                DELIMITER => continue,
                IDR => key = true,
                _ => {}
            }
            let length = u32::try_from(unit.len()).map_err(|_| "a frame is too large")?;
            self.out.write_all(&length.to_be_bytes()).map_err(io)?;
            self.out.write_all(unit).map_err(io)?;
            size += 4 + length;
        }
        if size == 0 {
            return Err("the encoder left out a frame".to_owned());
        }
        self.sizes.push(size);
        self.media += u64::from(size);
        if key {
            self.keyframes.push(self.sizes.len() as u32);
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<(), String> {
        if self.sps.len() < 4 || self.pps.is_empty() {
            return Err("the video has no pictures".to_owned());
        }
        let index = self.index();
        self.out.write_all(&index).map_err(io)?;
        self.out.seek(SeekFrom::Start(self.media_at)).map_err(io)?;
        // A size of 1 says that the 64-bit one follows the name.
        self.out.write_all(&1u32.to_be_bytes()).map_err(io)?;
        self.out.write_all(b"mdat").map_err(io)?;
        self.out.write_all(&self.media.to_be_bytes()).map_err(io)?;
        self.out.flush().map_err(io)
    }

    fn index(&self) -> Vec<u8> {
        let count = self.sizes.len() as u32;
        let scale = self.fps * TICKS;
        let ticks = count.saturating_mul(TICKS);
        let millis = (u64::from(count) * 1_000 / u64::from(self.fps)) as u32;
        let (w, h) = (u32::from(self.width), u32::from(self.height));
        let one = 0x0001_0000u32;
        let matrix = numbers(&[one, 0, 0, 0, one, 0, 0, 0, 0x4000_0000]);

        let movie = atom(
            b"mvhd",
            &[
                &numbers(&[0, 0, 0, 1_000, millis, one]),
                &shorts(&[0x0100, 0]),
                &[0; 8],
                &matrix,
                &[0; 24],
                &numbers(&[2]),
            ],
        );
        // Flags 3: the track is enabled and part of the film.
        let track = atom(
            b"tkhd",
            &[
                &numbers(&[3, 0, 0, 1, 0, millis]),
                &[0; 16],
                &matrix,
                &numbers(&[w << 16, h << 16]),
            ],
        );
        // 0x55c4 is the language code of "und".
        let clock = atom(
            b"mdhd",
            &[&numbers(&[0, 0, 0, scale, ticks]), &shorts(&[0x55c4, 0])],
        );
        let handler = atom(b"hdlr", &[&[0; 8], b"vide", &[0; 12], b"VideoHandler\0"]);
        let source = atom(
            b"dinf",
            &[&atom(
                b"dref",
                &[&numbers(&[0, 1]), &atom(b"url ", &[&numbers(&[1])])],
            )],
        );
        let table = atom(
            b"stbl",
            &[
                &atom(b"stsd", &[&numbers(&[0, 1]), &self.picture_format()]),
                &atom(b"stts", &[&numbers(&[0, 1, count, TICKS])]),
                &atom(
                    b"stss",
                    &[
                        &numbers(&[0, self.keyframes.len() as u32]),
                        &numbers(&self.keyframes),
                    ],
                ),
                &self.chunks(count),
                &atom(b"stsz", &[&numbers(&[0, 0, count]), &numbers(&self.sizes)]),
                &self.offsets(),
            ],
        );
        let info = atom(
            b"minf",
            &[&atom(b"vmhd", &[&numbers(&[1]), &[0; 8]]), &source, &table],
        );
        let media = atom(b"mdia", &[&clock, &handler, &info]);
        atom(b"moov", &[&movie, &atom(b"trak", &[&track, &media])])
    }

    fn picture_format(&self) -> Vec<u8> {
        let mut config = vec![1, self.sps[1], self.sps[2], self.sps[3], 0xff, 0xe1];
        config.extend((self.sps.len() as u16).to_be_bytes());
        config.extend(&self.sps);
        config.push(1);
        config.extend((self.pps.len() as u16).to_be_bytes());
        config.extend(&self.pps);
        // High profile says its chroma format and bit depths again: 4:2:0 and 8 bits.
        if self.sps[1] >= 100 {
            config.extend([0xfd, 0xf8, 0xf8, 0]);
        }
        let mut name = [0u8; 32];
        name[..5].copy_from_slice(b"\x04H264");
        atom(
            b"avc1",
            &[
                &[0, 0, 0, 0, 0, 0, 0, 1],
                &[0; 16],
                &shorts(&[self.width, self.height]),
                // 72 dots an inch.
                &numbers(&[0x0048_0000, 0x0048_0000, 0]),
                &shorts(&[1]),
                &name,
                &shorts(&[24, 0xffff]),
                &atom(b"avcC", &[&config]),
                // BT.709 in the limited range.
                &atom(b"colr", &[b"nclx", &shorts(&[1, 1, 1]), &[0]]),
            ],
        )
    }

    /// A chunk is a second of video, so a player reads a long file in steps.
    fn chunks(&self, count: u32) -> Vec<u8> {
        let (full, rest) = (count / self.fps, count % self.fps);
        let mut runs = Vec::new();
        if full > 0 {
            runs.extend([1, self.fps, 1]);
        }
        if rest > 0 {
            runs.extend([full + 1, rest, 1]);
        }
        atom(
            b"stsc",
            &[&numbers(&[0, runs.len() as u32 / 3]), &numbers(&runs)],
        )
    }

    fn offsets(&self) -> Vec<u8> {
        let mut at = self.media_at + 16;
        let offsets: Vec<u64> = self
            .sizes
            .chunks(self.fps as usize)
            .map(|chunk| {
                let start = at;
                at += chunk.iter().map(|size| u64::from(*size)).sum::<u64>();
                start
            })
            .collect();
        let bytes: Vec<u8> = offsets.iter().flat_map(|o| o.to_be_bytes()).collect();
        atom(b"co64", &[&numbers(&[0, offsets.len() as u32]), &bytes])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_splits_into_its_units() {
        let stream = [
            0, 0, 0, 1, 0x67, 9, 0, 0, 1, 0x68, 8, 0, 0, 0, 1, 0x65, 1, 0, 2,
        ];
        assert_eq!(
            nal_units(&stream),
            [&[0x67, 9][..], &[0x68, 8], &[0x65, 1, 0, 2]]
        );
        assert!(nal_units(&[1, 2, 3]).is_empty());
    }
}
