//! The 64-bit perceptual hash the funnel collapses near duplicates with (the Linux service's
//! `phash64`): 32x32 grayscale, a 2D DCT-II, the top-left 8x8 coefficients without the DC term,
//! thresholded at their median.

use image::imageops::FilterType;
use image::{DynamicImage, GrayImage};

const SIZE: usize = 32;

/// Grayscale with Pillow's `L` weights (ITU-R 601-2), so the hash matches the Linux one closely.
fn luma(image: &DynamicImage) -> GrayImage {
    let rgb = image.to_rgb8();
    GrayImage::from_fn(rgb.width(), rgb.height(), |x, y| {
        let [r, g, b] = rgb.get_pixel(x, y).0;
        let l = (u32::from(r) * 19595 + u32::from(g) * 38470 + u32::from(b) * 7471 + 0x8000) >> 16;
        image::Luma([l as u8])
    })
}

/// The hash of a decoded image.
pub fn phash64(image: &DynamicImage) -> u64 {
    let gray = image::imageops::resize(&luma(image), SIZE as u32, SIZE as u32, FilterType::CatmullRom);
    let pixels: Vec<f64> = gray.as_raw().iter().map(|&p| f64::from(p)).collect();
    let cos: Vec<Vec<f64>> = (0..8)
        .map(|u| {
            (0..SIZE)
                .map(|x| (((2 * x + 1) * u) as f64 * std::f64::consts::PI / (2 * SIZE) as f64).cos())
                .collect()
        })
        .collect();
    let row_dct: Vec<[f64; 8]> = (0..SIZE)
        .map(|y| {
            let mut out = [0.0; 8];
            for (u, c) in cos.iter().enumerate() {
                out[u] = (0..SIZE).map(|x| pixels[y * SIZE + x] * c[x]).sum();
            }
            out
        })
        .collect();
    let mut flat = Vec::with_capacity(63);
    for v in 0..8 {
        for u in 0..8 {
            if v == 0 && u == 0 {
                continue;
            }
            flat.push((0..SIZE).map(|y| row_dct[y][u] * cos[v][y]).sum::<f64>());
        }
    }
    let mut ordered = flat.clone();
    ordered.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = ordered[ordered.len() / 2];
    flat.iter().fold(0u64, |bits, &value| (bits << 1) | u64::from(value > median))
}

/// The hash of an encoded image, or None when it does not decode.
pub fn phash_bytes(payload: &[u8]) -> Option<u64> {
    image::load_from_memory(payload).ok().map(|i| phash64(&i))
}

/// How many bits two hashes differ in.
pub fn hamming(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    fn picture(f: impl Fn(u32, u32) -> [u8; 3]) -> DynamicImage {
        DynamicImage::ImageRgb8(RgbImage::from_fn(64, 48, |x, y| Rgb(f(x, y))))
    }

    #[test]
    fn a_slightly_changed_picture_is_a_near_duplicate_and_another_is_not() {
        // Textured (no near-zero coefficients to flip), and brightened without clipping: only
        // the DC term moves, which the hash leaves out.
        let texture = |x: u32, y: u32| 20 + ((x * x + 3 * x * y + y * y / 2) % 160);
        let base = picture(|x, y| [texture(x, y) as u8, texture(y, x) as u8, 60]);
        let brighter = picture(|x, y| [(texture(x, y) + 12) as u8, (texture(y, x) + 12) as u8, 72]);
        let stripes = picture(|x, _| if (x / 8) % 2 == 0 { [230, 230, 230] } else { [10, 10, 10] });
        let a = phash64(&base);
        let near = hamming(a, phash64(&brighter));
        let far = hamming(a, phash64(&stripes));
        assert!(near <= crate::PHASH_HAMMING_MAX, "near {near}");
        assert!(far > crate::PHASH_HAMMING_MAX, "far {far}");
    }

    #[test]
    fn hashes_use_all_64_bits_and_undecodable_bytes_have_none() {
        assert_eq!(hamming(0, u64::MAX), 64);
        assert_eq!(phash_bytes(b"not an image"), None);
    }
}
