//! Bounded BGRA conversion shared by the indexer and notification area.
//! The buffers are top-down, tightly packed and premultiplied for Direct2D.

use crate::IconPixels;

/// Shell and tray callers request small icons. Keep even unusual source
/// bitmaps at or below 4 MiB and reject invalid dimensions before touching GDI.
pub fn byte_len(width: i32, height: i32) -> Option<usize> {
    if !(1..=1024).contains(&width) || !(1..=1024).contains(&height) {
        return None;
    }
    Some(width as usize * height as usize * 4)
}

/// Convert the complete uncompressed scan lines from GetDIBits. RGB-only
/// bitmaps use zero as padding, so treat an absent alpha plane as opaque.
pub fn from_shell(width: i32, height: i32, lines: i32, mut bgra: Vec<u8>) -> Option<IconPixels> {
    if lines != height || bgra.len() != byte_len(width, height)? {
        return None;
    }
    let (pixels, _) = bgra.as_chunks_mut::<4>();
    if pixels.iter().all(|p| p[3] == 0) {
        pixels.iter_mut().for_each(|p| p[3] = 255);
    } else if pixels.iter().any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3]) {
        for p in pixels {
            let a = u32::from(p[3]);
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * a + 127) / 255) as u8;
            }
        }
    }
    Some(IconPixels::new(width as u32, height as u32, bgra))
}

/// Over black an icon displays its premultiplied color. Over white the
/// difference is 1 - alpha. Reuse the black buffer for the result.
pub fn from_coverage(side: i32, mut black: Vec<u8>, white: &[u8]) -> Option<IconPixels> {
    if black.len() != byte_len(side, side)? || white.len() != black.len() {
        return None;
    }
    let mut visible = false;
    for (b, w) in black.as_chunks_mut::<4>().0.iter_mut().zip(white.as_chunks::<4>().0) {
        let difference = w[0]
            .saturating_sub(b[0])
            .max(w[1].saturating_sub(b[1]))
            .max(w[2].saturating_sub(b[2]));
        let alpha = 255 - difference;
        visible |= alpha != 0;
        for c in &mut b[..3] {
            *c = (*c).min(alpha);
        }
        b[3] = alpha;
    }
    visible.then_some(IconPixels::new(side as u32, side as u32, black))
}

/// Resample with the same widened triangle filter on both axes. Compute
/// weights once per destination coordinate and reuse their storage.
pub fn resample(source: IconPixels, size: i32) -> Option<IconPixels> {
    let length = byte_len(size, size)?;
    let (sw, sh) = (source.width as usize, source.height as usize);
    if source.bgra.len() != byte_len(source.width as i32, source.height as i32)? {
        return None;
    }
    let side = size as usize;
    if sw == side && sh == side {
        return Some(source);
    }
    let mut weights = Vec::with_capacity(2 * sw.max(sh).div_ceil(side) + 1);
    let mut wide = vec![[0f32; 4]; side * sh];
    for x in 0..side {
        let first = taps(sw, side, x, &mut weights);
        for (row, input) in wide
            .chunks_exact_mut(side)
            .zip(source.bgra.as_chunks::<4>().0.chunks_exact(sw))
        {
            let out = &mut row[x];
            for (pixel, weight) in input[first..].iter().zip(&weights) {
                for c in 0..4 {
                    out[c] += pixel[c] as f32 * weight;
                }
            }
        }
    }
    let mut bgra = vec![0u8; length];
    for (y, out) in bgra.as_chunks_mut::<4>().0.chunks_exact_mut(side).enumerate() {
        let first = taps(sh, side, y, &mut weights);
        for (x, dst) in out.iter_mut().enumerate() {
            let mut pixel = [0f32; 4];
            for (row, weight) in wide[first * side..].chunks_exact(side).zip(&weights) {
                for c in 0..4 {
                    pixel[c] += row[x][c] * weight;
                }
            }
            *dst = pixel.map(|value| value.round().clamp(0.0, 255.0) as u8);
        }
    }
    Some(IconPixels::new(size as u32, size as u32, bgra))
}

/// The first source index and the normalized contributions to one output.
fn taps(source: usize, destination: usize, at: usize, weights: &mut Vec<f32>) -> usize {
    let scale = source as f32 / destination as f32;
    let radius = scale.max(1.0);
    let center = (at as f32 + 0.5) * scale - 0.5;
    let first = (center - radius).ceil().max(0.0) as usize;
    let last = ((center + radius).floor() as isize).clamp(0, source as isize - 1) as usize;
    weights.clear();
    weights.extend((first..=last).map(|index| (1.0 - (index as f32 - center).abs() / radius).max(0.0)));
    let total: f32 = weights.iter().sum();
    if total > 0.0 {
        weights.iter_mut().for_each(|weight| *weight /= total);
    } else {
        weights.fill(1.0);
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrong_dimensions_and_partial_rows_never_reach_rendering() {
        for n in [i32::MIN, -1, 0, 1025, i32::MAX] {
            assert_eq!(byte_len(n, 1), None);
            assert_eq!(byte_len(1, n), None);
        }
        assert_eq!(byte_len(1024, 1024), Some(4 * 1024 * 1024));
        assert_eq!(from_shell(2, 2, 1, vec![0; 16]), None);
        assert_eq!(from_shell(2, 2, 2, vec![0; 15]), None);
        assert_eq!(from_coverage(1, vec![0; 4], &[0; 3]), None);
        assert_eq!(resample(IconPixels::new(2, 2, vec![0; 12]), 2), None);
        assert_eq!(resample(IconPixels::new(1, 1, vec![0; 4]), 0), None);
    }

    #[test]
    fn shell_rgb_and_alpha_planes_have_distinct_conversion_rules() {
        assert_eq!(from_shell(1, 1, 1, vec![7, 8, 9, 0]).unwrap().bgra, [7, 8, 9, 255]);
        assert_eq!(
            from_shell(1, 1, 1, vec![60, 0, 128, 128]).unwrap().bgra,
            [60, 0, 128, 128]
        );
        assert_eq!(
            from_shell(1, 1, 1, vec![255, 128, 0, 128]).unwrap().bgra,
            [128, 64, 0, 128]
        );
    }

    #[test]
    fn coverage_reuses_storage_and_drops_fully_transparent_icons() {
        assert_eq!(from_coverage(1, vec![0; 4], &[255; 4]), None);
        let black = vec![100, 64, 32, 0];
        let ptr = black.as_ptr();
        let image = from_coverage(1, black, &[227, 191, 159, 255]).unwrap();
        assert_eq!(image.bgra, [100, 64, 32, 128]);
        let unchanged = resample(image, 1).unwrap();
        assert_eq!(unchanged.bgra.as_ptr(), ptr);
    }

    #[test]
    fn resampling_keeps_a_flat_color() {
        let source = IconPixels::new(2, 2, [10u8, 20, 30, 40].repeat(4));
        let resized = resample(source, 5).unwrap();
        assert_eq!((resized.width, resized.height), (5, 5));
        assert!(resized.bgra.chunks(4).all(|p| p == [10, 20, 30, 40]));
    }

    #[test]
    fn shrinking_averages_neighbouring_pixels() {
        // Two opaque columns, one black and one white, become one gray column.
        let source = IconPixels::new(2, 1, vec![0, 0, 0, 255, 255, 255, 255, 255]);
        let resized = resample(source, 1).unwrap();
        assert_eq!(resized.bgra, [128, 128, 128, 255]);
    }

    #[test]
    fn upscaling_keeps_premultiplied_alpha_consistent() {
        // A half-transparent white pixel stays premultiplied instead of
        // brightening into a fringe.
        let source = IconPixels::new(1, 1, vec![128, 128, 128, 128]);
        let resized = resample(source, 2).unwrap();
        assert!(resized.bgra.chunks(4).all(|p| p == [128, 128, 128, 128]));
    }

    #[test]
    fn edges_blend_without_dark_fringes() {
        // Opaque white beside fully transparent: the blend is half-covered
        // white, so color and alpha stay equal in premultiplied form.
        let source = IconPixels::new(2, 1, vec![255, 255, 255, 255, 0, 0, 0, 0]);
        let resized = resample(source, 1).unwrap();
        assert_eq!(resized.bgra, [128, 128, 128, 128]);
    }
}
