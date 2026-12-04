//! BGRA to NV12 (BT.709, limited range), the layout H.264 encoders take: a full-size Y plane
//! then interleaved half-size U and V.

pub fn nv12_len(width: u32, height: u32) -> usize {
    width as usize * height as usize * 3 / 2
}

/// Converts `bgra` (`width * height * 4` bytes) into `out` (`nv12_len` bytes); sides are even.
pub fn bgra_to_nv12(bgra: &[u8], width: u32, height: u32, out: &mut Vec<u8>) {
    let (w, h) = (width as usize, height as usize);
    out.resize(nv12_len(width, height), 0);
    let (luma, chroma) = out.split_at_mut(w * h);
    let y_of = |b: i32, g: i32, r: i32| ((47 * r + 157 * g + 16 * b + 128) >> 8) + 16;
    for (row, line) in bgra.chunks_exact(w * 4).enumerate().take(h) {
        for (x, px) in line.as_chunks::<4>().0.iter().enumerate() {
            let y = y_of(i32::from(px[0]), i32::from(px[1]), i32::from(px[2]));
            luma[row * w + x] = y.clamp(16, 235) as u8;
        }
    }
    for cy in 0..h / 2 {
        for cx in 0..w / 2 {
            let (mut b, mut g, mut r) = (0i32, 0i32, 0i32);
            for (dy, dx) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                let at = ((cy * 2 + dy) * w + cx * 2 + dx) * 4;
                b += i32::from(bgra[at]);
                g += i32::from(bgra[at + 1]);
                r += i32::from(bgra[at + 2]);
            }
            let (b, g, r) = ((b + 2) >> 2, (g + 2) >> 2, (r + 2) >> 2);
            let u = ((-26 * r - 86 * g + 112 * b + 128) >> 8) + 128;
            let v = ((112 * r - 102 * g - 10 * b + 128) >> 8) + 128;
            let at = cy * w + cx * 2;
            chroma[at] = u.clamp(16, 240) as u8;
            chroma[at + 1] = v.clamp(16, 240) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(b: u8, g: u8, r: u8) -> Vec<u8> {
        let mut nv12 = vec![];
        bgra_to_nv12(&[b, g, r, 255].repeat(16), 4, 4, &mut nv12);
        nv12
    }

    #[test]
    fn black_and_white_use_the_limited_range() {
        let black = solid(0, 0, 0);
        assert_eq!((black[0], black[16], black[17]), (16, 128, 128));
        let white = solid(255, 255, 255);
        assert_eq!((white[0], white[16], white[17]), (235, 128, 128));
    }

    #[test]
    fn red_has_a_high_v_and_low_u() {
        let red = solid(0, 0, 255);
        assert!(red[17] > 200 && red[16] < 110, "{:?}", &red[16..18]);
        assert_eq!(red.len(), nv12_len(4, 4));
    }
}
