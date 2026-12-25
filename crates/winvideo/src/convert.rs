//! Captured pixels to what the encoder takes: BGRA with row padding in, NV12 (BT.709 limited range) out, scaled to
//! the encoded size. Plain code, tested on any machine.

/// Fit inside the maximum size keeping the aspect ratio, with even sides (H.264).
pub fn fit(width: u32, height: u32, max_width: u32, max_height: u32) -> (u32, u32) {
    let scale = (max_width as f64 / width as f64).min(max_height as f64 / height as f64).min(1.0);
    let even = |v: u32| (((v as f64 * scale).round() as u32) & !1).max(2);
    (even(width), even(height))
}

/// The source picture: `stride` is the length of a row in bytes, padding included.
pub struct Bgra<'a> { pub data: &'a [u8], pub width: usize, pub height: usize, pub stride: usize }

/// `out` is resized to `w * h * 3 / 2`. A different size is sampled bilinearly.
pub fn bgra_to_nv12(src: &Bgra, w: usize, h: usize, out: &mut Vec<u8>) {
    out.resize(w * h * 3 / 2, 0);
    let scaled;
    let (data, stride) = if (src.width, src.height) == (w, h) { (src.data, src.stride) } else { scaled = scale(src, w, h); (&scaled[..], w * 4) };
    let (luma, chroma) = out.split_at_mut(w * h);
    for (y, row) in luma.chunks_exact_mut(w).enumerate() {
        for (x, p) in row.iter_mut().zip(data[y * stride..].chunks_exact(4)) {
            let (b, g, r) = (p[0] as i32, p[1] as i32, p[2] as i32);
            *x = (((47 * r + 157 * g + 16 * b + 128) >> 8) + 16) as u8;
        }
    }
    for (y, row) in chroma.chunks_exact_mut(w).enumerate() {
        let (top, bottom) = (&data[y * 2 * stride..], &data[(y * 2 + 1) * stride..]);
        for (x, uv) in row.chunks_exact_mut(2).enumerate() {
            // One colour sample for each 2x2 block: the average of the four pixels.
            let sum = |c: usize| (top[x * 8 + c] as i32 + top[x * 8 + 4 + c] as i32 + bottom[x * 8 + c] as i32 + bottom[x * 8 + 4 + c] as i32 + 2) >> 2;
            let (b, g, r) = (sum(0), sum(1), sum(2));
            uv[0] = (((-26 * r - 86 * g + 112 * b + 128) >> 8) + 128) as u8;
            uv[1] = (((112 * r - 102 * g - 10 * b + 128) >> 8) + 128) as u8;
        }
    }
}

fn scale(src: &Bgra, w: usize, h: usize) -> Vec<u8> {
    // Source position of each output pixel centre in 1/256 units, clamped to the edges.
    let at = |i: usize, from: usize, to: usize| {
        let p = (((i * 2 + 1) * from * 128) / to).saturating_sub(128);
        ((p >> 8).min(from - 1), (p >> 8).min(from - 1).saturating_add(1).min(from - 1), (p & 255) as u32)
    };
    let columns: Vec<_> = (0..w).map(|x| at(x, src.width, w)).collect();
    let mut out = vec![0u8; w * h * 4];
    for (y, row) in out.chunks_exact_mut(w * 4).enumerate() {
        let (y0, y1, fy) = at(y, src.height, h);
        let (a, b) = (&src.data[y0 * src.stride..], &src.data[y1 * src.stride..]);
        for (px, &(x0, x1, fx)) in row.chunks_exact_mut(4).zip(&columns) {
            for c in 0..3 {
                let top = a[x0 * 4 + c] as u32 * (256 - fx) + a[x1 * 4 + c] as u32 * fx;
                let bottom = b[x0 * 4 + c] as u32 * (256 - fx) + b[x1 * 4 + c] as u32 * fx;
                px[c] = ((top * (256 - fy) + bottom * fy + 32768) >> 16) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(b: u8, g: u8, r: u8, w: usize, h: usize, stride: usize) -> Vec<u8> {
        let mut d = vec![7u8; stride * h]; // padding holds rubbish, which must not be read
        for y in 0..h { for x in 0..w { d[y * stride + x * 4..][..4].copy_from_slice(&[b, g, r, 255]); } }
        d
    }

    #[test]
    fn colours_match_bt709_limited_range() {
        // (BGR in, expected Y, U, V)
        for (bgr, yuv) in [((0, 0, 0), (16, 128, 128)), ((255, 255, 255), (235, 128, 128)), ((0, 0, 255), (63, 102, 240)), ((255, 0, 0), (32, 240, 118))] {
            let d = solid(bgr.0, bgr.1, bgr.2, 4, 4, 24);
            let mut out = vec![];
            bgra_to_nv12(&Bgra { data: &d, width: 4, height: 4, stride: 24 }, 4, 4, &mut out);
            let got = (out[0] as i32, out[16] as i32, out[17] as i32);
            assert!((got.0 - yuv.0).abs() <= 1 && (got.1 - yuv.1).abs() <= 1 && (got.2 - yuv.2).abs() <= 1, "{bgr:?}: {got:?}");
        }
    }

    #[test]
    fn scaling_keeps_solid_colour_and_fit_keeps_shape() {
        let d = solid(10, 200, 30, 10, 6, 48);
        let (mut a, mut b) = (vec![], vec![]);
        bgra_to_nv12(&Bgra { data: &d, width: 10, height: 6, stride: 48 }, 4, 2, &mut a);
        bgra_to_nv12(&Bgra { data: &d, width: 10, height: 6, stride: 48 }, 10, 6, &mut b);
        assert_eq!(a.len(), 12);
        assert!(a[..8].iter().all(|&y| y == b[0]) && a[8..10] == b[60..62]);
        assert_eq!(fit(3840, 2160, 1920, 1080), (1920, 1080));
        assert_eq!(fit(2560, 1600, 1920, 1080), (1728, 1080));
        assert_eq!(fit(1366, 768, 1920, 1080), (1366, 768));
    }
}
