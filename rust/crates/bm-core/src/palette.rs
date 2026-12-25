//! Palette color extraction — a Rust port of the app's `PaletteProcessor`.
//!
//! Takes raw RGBA pixels and produces a [`PaletteColor`]: background, vibrant
//! primary color, and primary/secondary text colors whose contrast against the
//! background is guaranteed to be at least 4.5 (WCAG AA), matching the
//! original's invariant.
//!
//! Simplifications vs. the androidx-based original (documented, behavior
//! preserving at the API level):
//! - Quantization is a 4-bits-per-channel histogram with averaged colors
//!   instead of Celebi + androidx Palette swatches/regions.
//! - Swatch selection follows the original's constants and rules (dominant
//!   background with white/black handling, vibrance scoring, contrast
//!   enforcement) but without region-based filtering.
//!
//! Constants mirror `PaletteProcessor`: white/black lightness thresholds,
//! population fractions, and text lightness differences (20 → 0.20, -10 →
//! -0.10 in HSL lightness units).

/// A color packed as `0xRRGGBB`.
pub type Rgb = u32;

pub const BLACK: Rgb = 0x000000;
pub const WHITE: Rgb = 0xFFFFFF;

/// Background, vibrant primary, and text colors for a cover image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaletteColor {
    pub background: Rgb,
    pub primary: Rgb,
    pub primary_text: Rgb,
    pub secondary_text: Rgb,
}

pub const MIN_CONTRAST: f32 = 4.5;
const BLACK_MAX_LIGHTNESS: f32 = 0.08;
const WHITE_MIN_LIGHTNESS: f32 = 0.90;
const POPULATION_FRACTION_FOR_WHITE_OR_BLACK: f32 = 2.5;
const MIN_SATURATION_WHEN_DECIDING: f32 = 0.19;
const POPULATION_FRACTION_FOR_DOMINANT: f32 = 0.01;
const MINIMUM_IMAGE_FRACTION: f32 = 0.002;
const LIGHTNESS_TEXT_DIFFERENCE_LIGHT: f32 = 0.20;
const LIGHTNESS_TEXT_DIFFERENCE_DARK: f32 = -0.10;

// ---------------------------------------------------------------------------
// Color science (androidx NotificationColorUtil / ColorUtils equivalents)
// ---------------------------------------------------------------------------

fn channel(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.03928 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG relative luminance of a `0xRRGGBB` color.
pub fn relative_luminance(rgb: Rgb) -> f32 {
    let r = channel(((rgb >> 16) & 0xFF) as u8);
    let g = channel(((rgb >> 8) & 0xFF) as u8);
    let b = channel((rgb & 0xFF) as u8);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// WCAG contrast ratio between two colors (1..=21).
pub fn contrast_ratio(a: Rgb, b: Rgb) -> f32 {
    let l1 = relative_luminance(a);
    let l2 = relative_luminance(b);
    let (lighter, darker) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (lighter + 0.05) / (darker + 0.05)
}

/// Convert `0xRRGGBB` to HSL (h: 0..360, s/l: 0..1).
pub fn rgb_to_hsl(rgb: Rgb) -> [f32; 3] {
    let r = ((rgb >> 16) & 0xFF) as f32 / 255.0;
    let g = ((rgb >> 8) & 0xFF) as f32 / 255.0;
    let b = (rgb & 0xFF) as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if (max - min).abs() < f32::EPSILON {
        return [0.0, 0.0, l];
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if max == r {
        ((g - b) / d + if g < b { 6.0 } else { 0.0 }) * 60.0
    } else if max == g {
        ((b - r) / d + 2.0) * 60.0
    } else {
        ((r - g) / d + 4.0) * 60.0
    };
    [h, s, l]
}

/// Convert HSL back to `0xRRGGBB`.
pub fn hsl_to_rgb(hsl: [f32; 3]) -> Rgb {
    let [h, s, l] = hsl;
    if s <= f32::EPSILON {
        let v = (l * 255.0).round() as u32;
        return (v << 16) | (v << 8) | v;
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue = |mut t: f32| -> f32 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    let h = h / 360.0;
    let to_byte = |c: f32| (c * 255.0).round().clamp(0.0, 255.0) as u32;
    let r = to_byte(hue(h + 1.0 / 3.0));
    let g = to_byte(hue(h));
    let b = to_byte(hue(h - 1.0 / 3.0));
    (r << 16) | (g << 8) | b
}

/// Shift HSL lightness by `delta`, clamped to 0..1.
pub fn change_lightness(rgb: Rgb, delta: f32) -> Rgb {
    let mut hsl = rgb_to_hsl(rgb);
    hsl[2] = (hsl[2] + delta).clamp(0.0, 1.0);
    hsl_to_rgb(hsl)
}

/// Whether a color is effectively white or black (app thresholds).
pub fn is_white_or_black(rgb: Rgb) -> bool {
    let l = rgb_to_hsl(rgb)[2];
    l <= BLACK_MAX_LIGHTNESS || l >= WHITE_MIN_LIGHTNESS
}

// ---------------------------------------------------------------------------
// Quantization and swatch selection
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Swatch {
    rgb: Rgb,
    population: u32,
    hsl: [f32; 3],
}

/// Histogram-quantize RGBA pixels into averaged color swatches.
/// Samples are strided so at most ~4096 pixels are processed.
fn quantize(pixels: &[u8], width: usize, height: usize) -> Vec<Swatch> {
    let total = width * height;
    let stride = (total / 4096).max(1);
    // 4 bits per channel -> 4096 buckets; track population and color sums.
    let mut pop = [0u32; 4096];
    let mut sums = [[0u32; 3]; 4096];
    for i in (0..total).step_by(stride) {
        let o = i * 4;
        let r = pixels[o] as usize;
        let g = pixels[o + 1] as usize;
        let b = pixels[o + 2] as usize;
        let index = (r >> 4) << 8 | (g >> 4) << 4 | (b >> 4);
        pop[index] += 1;
        sums[index][0] += r as u32;
        sums[index][1] += g as u32;
        sums[index][2] += b as u32;
    }
    let mut swatches = Vec::new();
    for index in 0..4096 {
        if pop[index] == 0 {
            continue;
        }
        let n = pop[index];
        let rgb = ((sums[index][0] / n) << 16) | ((sums[index][1] / n) << 8) | (sums[index][2] / n);
        swatches.push(Swatch {
            rgb,
            population: n,
            hsl: rgb_to_hsl(rgb),
        });
    }
    swatches
}

/// Extract palette colors from RGBA pixels (`width*height*4` bytes).
/// Returns None for empty/invalid input (callers should use an error color).
pub fn extract_palette(pixels: &[u8], width: usize, height: usize) -> Option<PaletteColor> {
    if width == 0 || height == 0 || pixels.len() < width * height * 4 {
        return None;
    }
    let swatches = quantize(pixels, width, height);
    if swatches.is_empty() {
        return None;
    }
    let total_population: u32 = swatches.iter().map(|s| s.population).sum();
    let min_population = (total_population as f32 * MINIMUM_IMAGE_FRACTION) as u32;

    let dominant = swatches.iter().max_by_key(|s| s.population).copied()?;

    // Background: dominant color, unless it is white/black and a sufficiently
    // large non-extreme swatch exists (original's 2.5x population rule).
    let background = if !is_white_or_black(dominant.rgb) {
        dominant.rgb
    } else {
        let second = swatches
            .iter()
            .filter(|s| s.rgb != dominant.rgb && !is_white_or_black(s.rgb))
            .max_by_key(|s| s.population);
        match second {
            Some(s)
                if dominant.population as f32 / s.population as f32
                    <= POPULATION_FRACTION_FOR_WHITE_OR_BLACK =>
            {
                s.rgb
            }
            _ => dominant.rgb,
        }
    };

    // Vibrant primary: highest population*saturation score among colored,
    // sufficiently populated swatches.
    let vibrant = swatches
        .iter()
        .filter(|s| !is_white_or_black(s.rgb) && s.population >= min_population)
        .max_by(|a, b| {
            let score = |s: &Swatch| s.population as f32 * s.hsl[1];
            score(a).partial_cmp(&score(b)).unwrap()
        })
        .map(|s| s.rgb)
        .unwrap_or(background);

    // Foreground candidate: most vibrant colored swatch that is not the
    // background, preferring the opposite lightness of the background.
    let background_light = relative_luminance(background) > 0.5;
    let candidate = swatches
        .iter()
        .filter(|s| {
            !is_white_or_black(s.rgb)
                && s.rgb != background
                && s.population >= min_population
                && (s.hsl[1] > MIN_SATURATION_WHEN_DECIDING
                    || s.population as f32 / dominant.population as f32
                        >= POPULATION_FRACTION_FOR_DOMINANT)
                && (if background_light {
                    s.hsl[2] < 0.6
                } else {
                    s.hsl[2] > 0.4
                })
        })
        .max_by(|a, b| {
            let score = |s: &Swatch| s.population as f32 * s.hsl[1];
            score(a).partial_cmp(&score(b)).unwrap()
        })
        .map(|s| s.rgb)
        .unwrap_or(if background_light { BLACK } else { WHITE });

    let (primary_text, secondary_text) = ensure_colors(background, candidate);

    Some(PaletteColor {
        background,
        primary: vibrant,
        primary_text,
        secondary_text,
    })
}

/// Guarantee text contrast against the background (original's `ensureColors`).
fn ensure_colors(background: Rgb, foreground: Rgb) -> (Rgb, Rgb) {
    let background_light = (relative_luminance(background) > relative_luminance(foreground)
        && contrast_ratio(background, BLACK) >= MIN_CONTRAST)
        || (relative_luminance(background) <= relative_luminance(foreground)
            && contrast_ratio(background, WHITE) < MIN_CONTRAST);

    let mut primary = foreground;
    if contrast_ratio(primary, background) < MIN_CONTRAST {
        // Push the candidate towards the contrasting extreme until it passes.
        for step in 1..=10 {
            let delta = if background_light {
                -0.1 * step as f32
            } else {
                0.1 * step as f32
            };
            let adjusted = change_lightness(foreground, delta);
            if contrast_ratio(adjusted, background) >= MIN_CONTRAST {
                primary = adjusted;
                break;
            }
            primary = adjusted;
        }
        if contrast_ratio(primary, background) < MIN_CONTRAST {
            // Fallback: pure black or white always reaches the threshold.
            primary = if contrast_ratio(BLACK, background) >= contrast_ratio(WHITE, background) {
                BLACK
            } else {
                WHITE
            };
        }
    }

    let mut secondary = change_lightness(
        primary,
        if background_light {
            LIGHTNESS_TEXT_DIFFERENCE_LIGHT
        } else {
            LIGHTNESS_TEXT_DIFFERENCE_DARK
        },
    );
    if contrast_ratio(secondary, background) < MIN_CONTRAST {
        secondary = primary;
    }
    (primary, secondary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_rgba(width: usize, height: usize, rgb: Rgb) -> Vec<u8> {
        let mut pixels = Vec::with_capacity(width * height * 4);
        for _ in 0..width * height {
            pixels.extend_from_slice(&[
                ((rgb >> 16) & 0xFF) as u8,
                ((rgb >> 8) & 0xFF) as u8,
                (rgb & 0xFF) as u8,
                0xFF,
            ]);
        }
        pixels
    }

    #[test]
    fn luminance_and_contrast_known_values() {
        assert!((relative_luminance(WHITE) - 1.0).abs() < 0.001);
        assert!(relative_luminance(BLACK).abs() < 0.001);
        assert!((contrast_ratio(WHITE, BLACK) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(WHITE, WHITE) - 1.0).abs() < 0.001);
    }

    #[test]
    fn hsl_roundtrip() {
        for rgb in [0xFF0000, 0x00FF00, 0x0000FF, 0x808080, 0x123456, 0xABCDEF] {
            let back = hsl_to_rgb(rgb_to_hsl(rgb));
            let dr = ((back >> 16) & 0xFF) as i32 - ((rgb >> 16) & 0xFF) as i32;
            let dg = ((back >> 8) & 0xFF) as i32 - ((rgb >> 8) & 0xFF) as i32;
            let db = (back & 0xFF) as i32 - (rgb & 0xFF) as i32;
            assert!(
                dr.abs() <= 1 && dg.abs() <= 1 && db.abs() <= 1,
                "{rgb:#x} -> {back:#x}"
            );
        }
    }

    #[test]
    fn white_or_black_detection() {
        assert!(is_white_or_black(WHITE));
        assert!(is_white_or_black(BLACK));
        assert!(!is_white_or_black(0xFF0000));
        assert!(!is_white_or_black(0x808080));
    }

    #[test]
    fn solid_red_image() {
        let pixels = solid_rgba(32, 32, 0xCC2222);
        let palette = extract_palette(&pixels, 32, 32).unwrap();
        // Background stays red-ish; text must contrast.
        assert!(
            (palette.background >> 16) > 0x80,
            "background {:#x}",
            palette.background
        );
        assert!(contrast_ratio(palette.primary_text, palette.background) >= MIN_CONTRAST);
        assert!(contrast_ratio(palette.secondary_text, palette.background) >= MIN_CONTRAST);
        // Vibrant primary is the red itself.
        assert!((palette.primary >> 16) > 0x80);
    }

    #[test]
    fn solid_white_image_gets_dark_text() {
        let pixels = solid_rgba(16, 16, WHITE);
        let palette = extract_palette(&pixels, 16, 16).unwrap();
        assert_eq!(palette.background, WHITE);
        assert!(contrast_ratio(palette.primary_text, WHITE) >= MIN_CONTRAST);
        assert!(contrast_ratio(palette.secondary_text, WHITE) >= MIN_CONTRAST);
        assert!(
            relative_luminance(palette.primary_text) < 0.2,
            "text must be dark"
        );
    }

    #[test]
    fn solid_black_image_gets_light_text() {
        let pixels = solid_rgba(16, 16, BLACK);
        let palette = extract_palette(&pixels, 16, 16).unwrap();
        assert_eq!(palette.background, BLACK);
        assert!(contrast_ratio(palette.primary_text, BLACK) >= MIN_CONTRAST);
        assert!(contrast_ratio(palette.secondary_text, BLACK) >= MIN_CONTRAST);
        assert!(
            relative_luminance(palette.primary_text) > 0.8,
            "text must be light"
        );
    }

    #[test]
    fn mixed_white_red_image_prefers_red_background() {
        // Half white, half saturated red: white may dominate population, but
        // the red swatch should win the background when not overwhelming.
        let mut pixels = solid_rgba(16, 16, WHITE);
        pixels.extend_from_slice(&solid_rgba(16, 16, 0xD02020));
        let palette = extract_palette(&pixels, 32, 16).unwrap();
        assert!(
            (palette.background >> 16) > 0x80,
            "background {:#x}",
            palette.background
        );
        assert!(contrast_ratio(palette.primary_text, palette.background) >= MIN_CONTRAST);
    }

    #[test]
    fn empty_input_returns_none() {
        assert!(extract_palette(&[], 0, 0).is_none());
        assert!(extract_palette(&[0u8; 4], 2, 2).is_none());
    }

    #[test]
    fn contrast_invariant_on_varied_images() {
        // Deterministic pseudo-random images: text contrast must always pass.
        let mut state = 0x12345678u32;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        for _ in 0..25 {
            let mut pixels = Vec::with_capacity(24 * 24 * 4);
            for _ in 0..24 * 24 {
                pixels.extend_from_slice(&[
                    (next() >> 24) as u8,
                    (next() >> 16) as u8,
                    (next() >> 8) as u8,
                    0xFF,
                ]);
            }
            let palette = extract_palette(&pixels, 24, 24).unwrap();
            assert!(
                contrast_ratio(palette.primary_text, palette.background) >= MIN_CONTRAST,
                "primary text contrast failed for {palette:?}"
            );
            assert!(
                contrast_ratio(palette.secondary_text, palette.background) >= MIN_CONTRAST,
                "secondary text contrast failed for {palette:?}"
            );
        }
    }
}
