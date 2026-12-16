//! Agnostic color and palette representations for LeanShell rendering backends.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_hex(hex: u32, a: f32) -> Self {
        Self {
            r: ((hex >> 16) & 0xFF) as f32 / 255.0,
            g: ((hex >> 8) & 0xFF) as f32 / 255.0,
            b: (hex & 0xFF) as f32 / 255.0,
            a,
        }
    }
}

/// Brand accent color.
pub const BRAND: u32 = 0x0891B2;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub background: Color,
    pub text: Color,
    pub subtext: Color,
    pub placeholder: Color,
    pub row_selected: Color,
    pub divider: Color,
    pub accent: Color,
    pub text_selection: Color,
    pub tile: Color,
    pub scrollbar: Color,
    pub background_solid: Color,
}

impl Palette {
    pub fn new(dark: bool, translucent: bool) -> Self {
        if dark {
            Self {
                background: if translucent {
                    Color::from_hex(0x1C1C1C, 0.3)
                } else {
                    Color::from_hex(0x202020, 1.0)
                },
                text: Color::from_hex(0xF5F5F5, 1.0),
                subtext: Color::from_hex(0xFFFFFF, 0.58),
                placeholder: Color::from_hex(0xFFFFFF, 0.42),
                row_selected: Color::from_hex(0xFFFFFF, 0.08),
                divider: Color::from_hex(0xFFFFFF, 0.08),
                accent: Color::from_hex(0x22D3EE, 1.0),
                text_selection: Color::from_hex(BRAND, 0.6),
                tile: Color::from_hex(0xFFFFFF, 0.07),
                scrollbar: Color::from_hex(0xFFFFFF, 0.22),
                background_solid: Color::from_hex(0x1C1C1C, 1.0),
            }
        } else {
            Self {
                background: if translucent {
                    Color::from_hex(0xF3F3F3, 0.4)
                } else {
                    Color::from_hex(0xF9F9F9, 1.0)
                },
                text: Color::from_hex(0x1B1B1B, 1.0),
                subtext: Color::from_hex(0x000000, 0.58),
                placeholder: Color::from_hex(0x000000, 0.42),
                row_selected: Color::from_hex(0x000000, 0.06),
                divider: Color::from_hex(0x000000, 0.08),
                accent: Color::from_hex(BRAND, 1.0),
                text_selection: Color::from_hex(BRAND, 0.35),
                tile: Color::from_hex(0x000000, 0.05),
                scrollbar: Color::from_hex(0x000000, 0.22),
                background_solid: Color::from_hex(0xF3F3F3, 1.0),
            }
        }
    }
}

impl Color {
    /// Nominal sRGB sample over an opaque base. A blurred wallpaper is
    /// unknown; use the theme tint as the estimate, never a screenshot.
    fn sample(self, base: Self) -> Self {
        let channel = |c: f32, b: f32| b + self.a * (c - b);
        Self::rgba(
            channel(self.r, base.r),
            channel(self.g, base.g),
            channel(self.b, base.b),
            1.0,
        )
    }

    /// W3C relative luminance for an opaque sRGB sample.
    fn luminance(self) -> f32 {
        fn linear(v: f32) -> f32 {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        }
        linear(self.r) * 0.2126 + linear(self.g) * 0.7152 + linear(self.b) * 0.0722
    }
}

fn ratio(a: f32, b: f32) -> f32 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Colors for a result title across both normal and selected rows.
/// The control accent is independent of the color used to mark matches.
pub struct RowInk {
    pub dark_surface: bool,
    pub text: Color,
    pub matched: Color,
    pub selection: Color,
}

impl RowInk {
    // Cyan steps toward the better black/white endpoint. Keep a distinct
    // hue when possible. DirectWrite also gives matched ranges extra weight.
    const ON_DARK: [u32; 6] = [0x22D3EE, 0x67E8F9, 0xA5F3FC, 0xCFFAFE, 0xECFEFF, 0xFFFFFF];
    const ON_LIGHT: [u32; 6] = [0x0C7088, 0x155E75, 0x164E63, 0x083344, 0x041E26, 0x000000];

    pub const fn default_match(dark: bool) -> u32 {
        if dark { Self::ON_DARK[0] } else { Self::ON_LIGHT[0] }
    }

    /// Called on theme changes, not per title, glyph or highlight range.
    pub fn choose(fill: Color, base: Color) -> Self {
        let surface = fill.sample(base);
        let normal = surface.luminance();
        let dark_surface = ratio(1.0, normal) >= ratio(0.0, normal);
        let (steps, natural, opacity) = if dark_surface {
            (Self::ON_DARK, 0xF5F5F5, 0.08)
        } else {
            (Self::ON_LIGHT, 0x1B1B1B, 0.055)
        };
        let endpoint = steps[steps.len() - 1];
        let mut selection = Color::from_hex(endpoint, opacity);
        let mut selected = selection.sample(surface).luminance();
        // Near mid-gray the usual selection overlay can push the row past
        // the threshold for *both* inks. Shade away from the text instead.
        if ratio(if dark_surface { 1.0 } else { 0.0 }, selected) < 4.5 {
            selection = Color::from_hex(0xFFFFFF ^ endpoint, opacity);
            selected = selection.sample(surface).luminance();
        }
        let legible = |rgb: &u32| {
            let ink = Color::from_hex(*rgb, 1.0).luminance();
            ratio(ink, normal).min(ratio(ink, selected)) >= 4.5
        };
        let regular = if legible(&natural) { natural } else { endpoint };
        let matched = steps.into_iter().find(legible).unwrap_or(endpoint);
        Self {
            dark_surface,
            text: Color::from_hex(regular, 1.0),
            matched: Color::from_hex(matched, 1.0),
            selection,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nominal_default_rows_keep_their_text_and_separate_accents() {
        assert!((ratio(1.0, 0.0) - 21.0).abs() < 1e-5);
        for dark in [true, false] {
            for translucent in [true, false] {
                let palette = Palette::new(dark, translucent);
                let base = Color::from_hex(if dark { 0x1C1C1C } else { 0xFFFFFF }, 1.0);
                let ink = RowInk::choose(palette.background, base);
                assert_eq!(ink.dark_surface, dark);
                assert_eq!(ink.text, palette.text);
                assert_eq!(ink.matched, Color::from_hex(RowInk::default_match(dark), 1.0));
                if !dark {
                    assert_ne!(ink.matched, palette.accent);
                }
            }
        }
    }

    #[test]
    fn normal_and_selected_titles_survive_tints_and_partial_opacity() {
        let mut samples = 0;
        for base in [0x1C1C1C, 0xFFFFFF] {
            let base = Color::from_hex(base, 1.0);
            for rgb in (0..=255)
                .map(|v| v * 0x010101)
                .chain((0..4096).map(|i| (((i & 0xf00) << 8) | ((i & 0xf0) << 4) | (i & 0x0f)) * 17))
            {
                for alpha in [0.0, 0.1, 0.3, 0.4, 0.5, 0.625, 0.75, 1.0] {
                    let fill = Color::from_hex(rgb, alpha);
                    let normal = fill.sample(base);
                    let ink = RowInk::choose(fill, base);
                    for background in [normal, ink.selection.sample(normal)] {
                        for color in [ink.text, ink.matched] {
                            assert!(
                                ratio(color.luminance(), background.luminance()) >= 4.5,
                                "{rgb:06X} at {alpha}"
                            );
                        }
                    }
                    samples += 1;
                }
            }
        }
        assert_eq!(samples, 69_632);
    }
}
