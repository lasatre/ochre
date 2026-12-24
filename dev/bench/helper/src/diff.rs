//! Which parts of a picture changed. The window is cut into 16 x 16 tiles; a frame is described by the
//! tiles that differ from the frame before, each with a hash, so a reader can also tell when a tile went
//! back to what it was.

use serde_json::{Value, json};
use std::io::Read as _;

pub const TILE: usize = 16;

pub struct Tiles {
    width: usize,
    height: usize,
    hashes: Vec<u32>,
}

impl Tiles {
    pub fn new(width: usize, height: usize) -> Self {
        let count = width.div_ceil(TILE) * height.div_ceil(TILE);
        Self {
            width,
            height,
            hashes: vec![0; count],
        }
    }

    pub fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// Takes 4-byte pixels, rows `stride` bytes apart. Returns `[tile, hash]` for every changed tile.
    pub fn next(&mut self, pixels: &[u8], stride: usize) -> Vec<(usize, u32)> {
        let columns = self.width.div_ceil(TILE);
        let mut changed = Vec::new();
        let mut row = vec![0u64; columns];
        for (line, top) in (0..self.height).step_by(TILE).enumerate() {
            row.fill(0xcbf2_9ce4_8422_2325);
            for y in top..(top + TILE).min(self.height) {
                let bytes = &pixels[y * stride..y * stride + self.width * 4];
                for (hash, tile) in row.iter_mut().zip(bytes.chunks(TILE * 4)) {
                    for word in tile.chunks(8) {
                        let mut w = [0; 8];
                        w[..word.len()].copy_from_slice(word);
                        *hash = (*hash ^ u64::from_le_bytes(w))
                            .wrapping_mul(0x9e37_79b9_7f4a_7c15)
                            .rotate_left(29);
                    }
                }
            }
            for (column, hash) in row.iter().enumerate() {
                let short = (hash ^ (hash >> 32)) as u32;
                let at = line * columns + column;
                if self.hashes[at] != short {
                    self.hashes[at] = short;
                    changed.push((at, short));
                }
            }
        }
        changed
    }
}

pub fn line(t: f64, changed: &[(usize, u32)]) -> Value {
    json!({"e": "f", "t": t, "c": changed})
}

/// `diff <width> <height> <ms per frame> <file>`: raw frames one after another, for tests.
pub fn run(args: &[String]) -> Result<(), String> {
    let [width, height, step, file] = args else {
        return Err("diff <width> <height> <ms per frame> <file>".into());
    };
    let number = |s: &String| s.parse::<usize>().map_err(|e| format!("{s}: {e}"));
    let (width, height) = (number(width)?, number(height)?);
    let step: f64 = step.parse().map_err(|e| format!("{step}: {e}"))?;
    let mut file = std::fs::File::open(file).map_err(|e| e.to_string())?;
    let mut tiles = Tiles::new(width, height);
    let mut frame = vec![0; width * height * 4];
    println!(
        "{}",
        json!({"e": "size", "t": 0.0, "w": width, "h": height, "tile": TILE})
    );
    let mut t = 0.0;
    while file.read_exact(&mut frame).is_ok() {
        println!("{}", line(t, &tiles.next(&frame, width * 4)));
        t += step;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_pixel_changes_one_tile_and_back() {
        let (w, h) = (40, 20);
        let mut frame = vec![9u8; w * h * 4];
        let mut tiles = Tiles::new(w, h);
        assert_eq!(tiles.next(&frame, w * 4).len(), 3 * 2);
        assert!(tiles.next(&frame, w * 4).is_empty());
        let at = (17 * w + 39) * 4;
        frame[at] = 10;
        let there = tiles.next(&frame, w * 4);
        assert_eq!(there.iter().map(|c| c.0).collect::<Vec<_>>(), [5]);
        frame[at] = 9;
        let back = tiles.next(&frame, w * 4);
        assert_eq!(back[0].0, 5);
        assert_ne!(back[0].1, there[0].1);
    }

    #[test]
    fn rows_may_be_padded() {
        let mut tiles = Tiles::new(2, 2);
        let a = [
            1, 1, 1, 1, 2, 2, 2, 2, 0, 0, 0, 0, 3, 3, 3, 3, 4, 4, 4, 4, 0, 0, 0, 0,
        ];
        tiles.next(&a, 12);
        let mut padded = a;
        padded[8] = 77;
        assert!(tiles.next(&padded, 12).is_empty(), "padding is not picture");
    }
}
