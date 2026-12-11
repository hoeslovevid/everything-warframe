use std::ops::Range;

pub const MAX_PIXELS: usize = 4_194_304;
const BORDER: usize = 16;
const MAX_OUTPUT_WIDTH: usize = 1800;
const MAX_OUTPUT_HEIGHT: usize = 1800;

#[derive(Clone, Copy)]
pub enum Filter {
    Contrast,
    Riven,
    RelicTheme { colors: [[u8; 3]; 2], tolerance: u8 },
    RelicEquinox,
    RelicStalker,
    RelicHighContrast,
    Adaptive,
}

pub struct Crop<'a> {
    pub pixels: &'a [u8],
    pub width: usize,
    pub height: usize,
    pub bgra: bool,
}

#[derive(Clone, Copy)]
struct Rgb(i32, i32, i32);

impl Rgb {
    fn luminance(self) -> i32 {
        let Self(r, g, b) = self;
        (299 * r + 587 * g + 114 * b) / 1000
    }

    fn extrema(self) -> (i32, i32) {
        let Self(r, g, b) = self;
        (r.min(g).min(b), r.max(g).max(b))
    }

    fn hsl(self) -> (f32, f32, f32) {
        let (min, max) = self.extrema();
        let sum = (min + max) as f32;
        let lightness = sum / 510.0;
        let delta = (max - min) as f32;
        if delta == 0.0 {
            return (0.0, 0.0, lightness);
        }
        let Self(r, g, b) = self;
        let hue = if max == r {
            (g - b) as f32 / delta
        } else if max == g {
            (b - r) as f32 / delta + 2.0
        } else {
            (r - g) as f32 / delta + 4.0
        };
        (
            (hue * 60.0).rem_euclid(360.0),
            delta / sum.min(510.0 - sum),
            lightness,
        )
    }

    fn within(self, color: [u8; 3], distance: u8) -> bool {
        let Self(r, g, b) = self;
        (r - i32::from(color[0])).abs()
            + (g - i32::from(color[1])).abs()
            + (b - i32::from(color[2])).abs()
            <= i32::from(distance)
    }
}

fn pixels<'a>(crop: &'a Crop<'a>) -> impl Iterator<Item = Rgb> + 'a {
    let (red, blue) = if crop.bgra { (2, 0) } else { (0, 2) };
    crop.pixels
        .chunks_exact(4)
        .map(move |p| Rgb(p[red].into(), p[1].into(), p[blue].into()))
}

fn theme_glyph(pixel: Rgb, filter: Filter) -> bool {
    if let Filter::RelicTheme { colors, tolerance } = filter {
        return colors
            .into_iter()
            .any(|color| pixel.within(color, tolerance));
    }
    let (h, s, l) = pixel.hsl();
    match filter {
        Filter::RelicEquinox => s <= 0.2 && l >= 0.55,
        Filter::RelicStalker => s >= 0.61 && (0.25..=0.65).contains(&l) && (h <= 5.0 || h >= 350.0),
        Filter::RelicHighContrast => {
            s >= 0.6 && (0.23..=0.45).contains(&l) && (200.0..=215.0).contains(&h)
        }
        _ => false,
    }
}

fn relic_glyph(pixel: Rgb) -> bool {
    let Rgb(r, g, b) = pixel;
    let (min, max) = pixel.extrema();
    pixel.luminance() >= 168 || (max >= 140 && max - min >= 28 && r >= g && r > b)
}

fn riven_glyph(pixel: Rgb, relaxed: bool) -> bool {
    let Rgb(r, g, b) = pixel;
    let (min, max) = pixel.extrema();
    let sat = max - min;
    let gray = 299 * r + 587 * g + 114 * b;
    let warm_art = r > b + 24 && r >= g + 4 && sat >= 28;
    if relaxed {
        return !warm_art && gray >= 72_000;
    }
    if warm_art && max >= 100 {
        return false;
    }
    let lavender = gray >= 68_000 && max >= 78 && b >= r + 4 && b + 8 >= g && sat >= 12;
    let pale_stat = (78_000..=210_000).contains(&gray) && sat <= 48 && (b - r).abs() <= 28;
    lavender || pale_stat || (gray >= 120_000 && b >= r - 18)
}

fn mask(crop: &Crop<'_>, output: &mut [u8], is_glyph: impl Fn(Rgb) -> bool) -> usize {
    let mut count = 0;
    for (pixel, value) in pixels(crop).zip(output) {
        let keep = is_glyph(pixel);
        count += usize::from(keep);
        *value = if keep { 0 } else { 255 };
    }
    count
}

fn relic_text_band(image: &[u8], width: usize, height: usize) -> Option<Range<usize>> {
    let minimum_ink = (width as f64 * 0.012).max(2.0);
    let mut runs: Vec<Range<usize>> = Vec::new();
    for (y, row) in image.chunks_exact(width).enumerate() {
        let ink = row.iter().filter(|&&value| value < 100).count() as f64;
        if ink < minimum_ink || ink >= width as f64 * 0.72 {
            continue;
        }
        match runs.last_mut() {
            Some(run) if y < run.end + 3 => run.end = y + 1,
            _ => runs.push(y..y + 1),
        }
    }
    let mut best = None;
    let mut best_score = 0.0;
    for run in runs {
        if run.len() < 4 || (run.len() - 1) as f64 > height as f64 * 0.65 {
            continue;
        }
        let rows = run.start.saturating_sub(3)..(run.end + 3).min(height);
        let min_column_ink = (rows.len() as f64 * 0.1).max(2.0);
        let (mut columns, mut glyphs, mut previous_ink) = (0, 0, false);
        for x in 0..width {
            let ink =
                rows.clone().filter(|y| image[y * width + x] == 0).count() as f64 >= min_column_ink;
            columns += usize::from(ink);
            glyphs += usize::from(ink && !previous_ink);
            previous_ink = ink;
        }
        if (columns as f64) < width as f64 * 0.15 || glyphs < 3 {
            continue;
        }
        let center = (rows.start + rows.end) as f64 / (2 * height) as f64;
        let score = glyphs.min(24) as f64 / 24.0 * 0.6 + columns as f64 / width as f64 * 0.4
            - (center - 0.5).abs() * 0.05;
        if score > best_score {
            best_score = score;
            best = Some(rows);
        }
    }
    best
}

/// Suppress slow gradients from card art while retaining small, bright glyph strokes.
fn adaptive(crop: &Crop<'_>, image: &mut [u8]) {
    let stride = crop.width + 1;
    let mut integral = vec![0u32; stride * (crop.height + 1)];
    for y in 0..crop.height {
        let mut row_sum = 0u32;
        for x in 0..crop.width {
            row_sum += u32::from(image[y * crop.width + x]);
            integral[(y + 1) * stride + x + 1] = integral[y * stride + x + 1] + row_sum;
        }
    }
    let radius = (crop.width / 32).clamp(5, 24);
    for y in 0..crop.height {
        let top = y.saturating_sub(radius);
        let bottom = (y + radius + 1).min(crop.height);
        for x in 0..crop.width {
            let left = x.saturating_sub(radius);
            let right = (x + radius + 1).min(crop.width);
            let sum = integral[bottom * stride + right] + integral[top * stride + left]
                - integral[bottom * stride + left]
                - integral[top * stride + right];
            let average = sum as i32 / ((bottom - top) * (right - left)) as i32;
            let value = &mut image[y * crop.width + x];
            let contrast = i32::from(*value) - average;
            *value = (255 - (contrast - 9).max(0) * 10).clamp(0, 255) as u8;
        }
    }
}

/// Render a padded 8-bit PGM directly. Leptonica reads PGM without PNG compression
/// on the hot path and the Rust library can return grayscale to a native OCR API.
pub fn prepare(crop: Crop<'_>, filter: Filter, target_width: usize) -> Option<Vec<u8>> {
    let size = crop.width.checked_mul(crop.height)?;
    if size > MAX_PIXELS
        || size.checked_mul(4)? != crop.pixels.len()
        || crop.width < 2
        || crop.height < 2
    {
        return None;
    }
    let mut image = vec![255; size];
    let mut rows = 0..crop.height;
    match filter {
        Filter::Contrast | Filter::Adaptive => {
            for (value, pixel) in image.iter_mut().zip(pixels(&crop)) {
                *value = pixel.luminance() as u8;
            }
            if matches!(filter, Filter::Adaptive) {
                adaptive(&crop, &mut image);
            } else {
                let mut histogram = [0usize; 256];
                for &value in &image {
                    histogram[value as usize] += 1;
                }
                let low = percentile(histogram.iter().copied(), size / 100);
                let high = 255 - percentile(histogram.iter().rev().copied(), size / 100);
                let range = (high - low).max(1);
                for value in &mut image {
                    let normalized = ((i32::from(*value) - low) * 255 / range).clamp(0, 255);
                    *value = ((255 - normalized) * 13 / 10 - 12).clamp(0, 255) as u8;
                }
            }
        }
        Filter::Riven => {
            let kept = mask(&crop, &mut image, |pixel| riven_glyph(pixel, false));
            if kept * 100 < size {
                mask(&crop, &mut image, |pixel| riven_glyph(pixel, true));
            }
            // Riven grades depend on exact digits. Preserve the current
            // Lanczos/sharpen operations after sending the isolated mask.
            let mut pgm = pgm_header(crop.width, crop.height);
            pgm.extend(image);
            return Some(pgm);
        }
        _ => {
            let kept = mask(&crop, &mut image, |pixel| theme_glyph(pixel, filter));
            if kept * 250 < size || kept * 100 > size * 12 {
                mask(&crop, &mut image, relic_glyph);
            }
            if let Some(band) = relic_text_band(&image, crop.width, crop.height) {
                rows = band;
            }
        }
    }
    let max_width_for_aspect = (MAX_OUTPUT_HEIGHT * crop.width / rows.len()).max(1);
    let width = target_width
        .clamp(64, MAX_OUTPUT_WIDTH)
        .min(max_width_for_aspect);
    let height = ((rows.len() * width + crop.width / 2) / crop.width).clamp(1, MAX_OUTPUT_HEIGHT);
    let stride = width + 2 * BORDER;
    let padded_height = height + 2 * BORDER;
    let mut pgm = pgm_header(stride, padded_height);
    let header_len = pgm.len();
    pgm.resize(header_len + stride * padded_height, 255);
    resize(
        &image[rows.start * crop.width..rows.end * crop.width],
        (crop.width, rows.len()),
        &mut pgm[header_len..],
        (width, height),
        stride,
    );
    Some(pgm)
}

fn pgm_header(width: usize, height: usize) -> Vec<u8> {
    format!("P5\n{width} {height}\n255\n").into_bytes()
}

fn percentile(histogram: impl Iterator<Item = usize>, rank: usize) -> i32 {
    let mut count = 0;
    for (value, frequency) in histogram.enumerate() {
        count += frequency;
        if count > rank {
            return value as i32;
        }
    }
    255
}

fn resize(
    src: &[u8],
    (sw, sh): (usize, usize),
    dst: &mut [u8],
    (dw, dh): (usize, usize),
    stride: usize,
) {
    let horizontal = resize_weights(sw, dw);
    let vertical = resize_weights(sh, dh);
    let mut intermediate = vec![0.0; sh * dw];
    for (source, row) in src.chunks_exact(sw).zip(intermediate.chunks_exact_mut(dw)) {
        for (column, (start, weights)) in row.iter_mut().zip(&horizontal) {
            *column = source[*start..]
                .iter()
                .zip(weights)
                .map(|(&p, w)| f32::from(p) * w)
                .sum();
        }
    }
    for (y, (top, weights)) in vertical.iter().enumerate() {
        let start = (y + BORDER) * stride + BORDER;
        for (x, pixel) in dst[start..start + dw].iter_mut().enumerate() {
            let sum: f32 = intermediate[*top * dw + x..]
                .iter()
                .step_by(dw)
                .zip(weights)
                .map(|(p, w)| p * w)
                .sum();
            *pixel = sum.round() as u8;
        }
    }
}

/// Lanczos3 retains small glyph strokes during upscaling.
fn resize_weights(source: usize, destination: usize) -> Vec<(usize, Vec<f32>)> {
    let scale = source as f32 / destination as f32;
    let sampling = scale.max(1.0);
    let support = 3.0 * sampling;
    let sinc = |x: f32| {
        let angle = std::f32::consts::PI * x;
        if angle.abs() < f32::EPSILON {
            1.0
        } else {
            angle.sin() / angle
        }
    };
    (0..destination)
        .map(|position| {
            let center = (position as f32 + 0.5) * scale - 0.5;
            let start = ((center - support).ceil() as usize).min(source - 1);
            let end = ((center + support).floor() as usize).min(source - 1);
            let mut weights: Vec<_> = (start..=end)
                .map(|index| {
                    let x = (index as f32 - center) / sampling;
                    sinc(x) * sinc(x / 3.0)
                })
                .collect();
            let sum: f32 = weights.iter().sum();
            for weight in &mut weights {
                *weight /= sum;
            }
            (start, weights)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_reward_text_row_ahead_of_a_ducat_icon() {
        let mut mask = vec![255; 100 * 40];
        for y in 9..16 {
            for x in 12..87 {
                if x % 6 < 3 {
                    mask[y * 100 + x] = 0;
                }
            }
        }
        for y in 25..33 {
            mask[y * 100 + 44..y * 100 + 58].fill(0);
        }
        assert_eq!(relic_text_band(&mask, 100, 40), Some(6..19));
    }

    #[test]
    fn adaptive_contrast_keeps_small_marks_on_a_bright_background() {
        let mut image = vec![140; 64 * 24];
        for y in 12..14 {
            image[y * 64 + 30..y * 64 + 35].fill(191);
        }
        let crop = Crop {
            pixels: &[],
            width: 64,
            height: 24,
            bgra: false,
        };
        adaptive(&crop, &mut image);
        assert_eq!(image[12 * 64 + 32], 0);
        assert_eq!(image[12 * 64 + 40], 255);
    }

    #[test]
    fn accepts_bgra_and_rgba_and_checks_input_length() {
        let rgba = [143, 117, 190, 255].repeat(128);
        let bgra = [190, 117, 143, 255].repeat(128);
        let render = |pixels, bgra| {
            prepare(
                Crop {
                    pixels,
                    bgra,
                    width: 16,
                    height: 8,
                },
                Filter::Riven,
                64,
            )
        };
        let pgm = render(&rgba, false).unwrap();
        assert_eq!(Some(&pgm), render(&bgra, true).as_ref());
        assert!(pgm.starts_with(b"P5\n16 8\n255\n"));
        assert!(render(&rgba[..rgba.len() - 1], false).is_none());
    }
}
