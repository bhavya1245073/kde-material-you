//! Colour primitives and the colour maths that `kde-material-you-colors`
//! layers on top of the Material colour utilities.
//!
//! Everything here is a port of `kde_material_you_colors/utils/color_utils.py`
//! with two deliberate deviations, both documented at their call site:
//!
//! * [`srgb_transfer`] uses the sRGB standard's `1.055 * x^(1/2.4) - 0.055`.
//!   Upstream brackets it as `1.055 * (x^(1/2.4) - 0.055)`, which darkens every
//!   blended colour by roughly 0.8/255.
//! * [`Color::blend`] linearises each channel with its own component (upstream
//!   feeds the red transfer function all three, which happens to be harmless
//!   because the three transfer functions are identical).

use std::fmt;
use std::str::FromStr;

use anyhow::{bail, Result};
use material_colors::color::Rgb;

/// An opaque 8-bit sRGB colour.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Color {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub const fn from_rgb(rgb: Rgb) -> Self {
        Self::new(rgb.red, rgb.green, rgb.blue)
    }

    pub const fn to_rgb(self) -> Rgb {
        Rgb::new(self.r, self.g, self.b)
    }

    /// `#rrggbb`.
    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// `r,g,b`, the form KDE config files want.
    pub fn rgb_triplet(self) -> String {
        format!("{},{},{}", self.r, self.g, self.b)
    }

    /// `#aarrggbb`, where `opacity` is a percentage. Matches upstream's
    /// `hex2alpha`, including its `ceil` and its two-digit padding.
    pub fn hex_with_opacity(self, opacity: f64) -> String {
        let alpha = (opacity * 2.55).ceil().clamp(0.0, 255.0) as u32;
        format!("#{:02x}{:02x}{:02x}{:02x}", alpha, self.r, self.g, self.b)
    }

    /// Relative luminance, using linearised sRGB and the WCAG coefficients.
    pub fn luminance(self) -> f64 {
        0.2126 * srgb_to_linear(self.r)
            + 0.7152 * srgb_to_linear(self.g)
            + 0.0722 * srgb_to_linear(self.b)
    }

    /// Blend `self` towards `other` by `ratio` in the Oklab colour space.
    pub fn blend(self, other: Color, ratio: f64) -> Color {
        let inverse = 1.0 - ratio;

        let (l1, m1, s1) = self.to_oklab_lms();
        let (l2, m2, s2) = other.to_oklab_lms();

        let l = cube(l1 * inverse + l2 * ratio);
        let m = cube(m1 * inverse + m2 * ratio);
        let s = cube(s1 * inverse + s2 * ratio);

        Color::new(
            linear_to_srgb(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s),
            linear_to_srgb(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s),
            linear_to_srgb(-0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s),
        )
    }

    fn to_oklab_lms(self) -> (f64, f64, f64) {
        let r = srgb_to_linear(self.r);
        let g = srgb_to_linear(self.g);
        let b = srgb_to_linear(self.b);

        (
            (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt(),
            (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt(),
            (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt(),
        )
    }

    /// HSV round trip that replaces the saturation, mirroring Python's
    /// `colorsys` on a 0..=255 value axis.
    pub fn with_saturation(self, saturation: f64) -> Color {
        let (h, _, v) = self.to_hsv();
        Color::from_hsv(h, saturation, v)
    }

    /// HSV round trip that replaces the value.
    pub fn with_value(self, value: f64) -> Color {
        let (h, s, _) = self.to_hsv();
        Color::from_hsv(h, s, value)
    }

    /// Raise very dark colours towards the light, then blend a fifth of
    /// `blend` into the result. Upstream calls this `lighteen_color`.
    pub fn lighten_to(self, min_luminance: f64, blend: Color) -> Color {
        let luminance = self.luminance();
        let lightened = if luminance < min_luminance {
            self.with_value(255.0 * (1.0 - luminance))
        } else {
            self
        };

        lightened.blend(blend, 0.2)
    }

    /// Hue in 0..1, saturation in 0..1, value in 0..=255.
    fn to_hsv(self) -> (f64, f64, f64) {
        let r = f64::from(self.r);
        let g = f64::from(self.g);
        let b = f64::from(self.b);

        let max = r.max(g).max(b);
        let min = r.min(g).min(b);

        if max == min {
            return (0.0, 0.0, max);
        }

        let span = max - min;
        let saturation = span / max;
        let rc = (max - r) / span;
        let gc = (max - g) / span;
        let bc = (max - b) / span;

        let hue = if r == max {
            bc - gc
        } else if g == max {
            2.0 + rc - bc
        } else {
            4.0 + gc - rc
        };

        ((hue / 6.0).rem_euclid(1.0), saturation, max)
    }

    fn from_hsv(hue: f64, saturation: f64, value: f64) -> Color {
        let truncate = |v: f64| v.clamp(0.0, 255.0) as u8;

        if saturation == 0.0 {
            let v = truncate(value);

            return Color::new(v, v, v);
        }

        let sector = (hue * 6.0) as i64;
        let fraction = hue * 6.0 - sector as f64;
        let p = value * (1.0 - saturation);
        let q = value * (1.0 - saturation * fraction);
        let t = value * (1.0 - saturation * (1.0 - fraction));

        let (r, g, b) = match sector.rem_euclid(6) {
            0 => (value, t, p),
            1 => (q, value, p),
            2 => (p, value, t),
            3 => (p, q, value),
            4 => (t, p, value),
            _ => (value, p, q),
        };

        Color::new(truncate(r), truncate(g), truncate(b))
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.hex())
    }
}

impl From<Rgb> for Color {
    fn from(value: Rgb) -> Self {
        Self::from_rgb(value)
    }
}

impl From<Color> for Rgb {
    fn from(value: Color) -> Self {
        value.to_rgb()
    }
}

impl FromStr for Color {
    type Err = anyhow::Error;

    /// Accepts `#rgb`, `#rrggbb`, `rrggbb` and `r,g,b`.
    fn from_str(s: &str) -> Result<Self> {
        let s = s.trim();

        if s.contains(',') {
            let parts: Vec<&str> = s.split(',').map(str::trim).collect();

            if parts.len() != 3 {
                bail!("not an r,g,b colour: {s:?}");
            }

            let mut channels = [0u8; 3];

            for (slot, part) in channels.iter_mut().zip(parts) {
                *slot = part
                    .parse::<u8>()
                    .map_err(|_| anyhow::anyhow!("not an r,g,b colour: {s:?}"))?;
            }

            return Ok(Color::new(channels[0], channels[1], channels[2]));
        }

        let hex = s.strip_prefix('#').unwrap_or(s);
        let hex = match hex.len() {
            // #abc -> #aabbcc
            3 => hex.chars().flat_map(|c| [c, c]).collect::<String>(),
            // #aarrggbb -> #rrggbb
            8 => hex[2..].to_string(),
            6 => hex.to_string(),
            _ => bail!("not a hex colour: {s:?}"),
        };

        let value = u32::from_str_radix(&hex, 16)
            .map_err(|_| anyhow::anyhow!("not a hex colour: {s:?}"))?;

        Ok(Color::new(
            ((value >> 16) & 0xff) as u8,
            ((value >> 8) & 0xff) as u8,
            (value & 0xff) as u8,
        ))
    }
}

fn cube(x: f64) -> f64 {
    x * x * x
}

/// sRGB -> linear, per channel byte.
fn srgb_to_linear(channel: u8) -> f64 {
    let x = f64::from(channel) / 255.0;

    if x >= 0.04045 {
        ((x + 0.055) / 1.055).powf(2.4)
    } else {
        x / 12.92
    }
}

/// linear -> sRGB.
///
/// The `upstream-gamma-bug` feature reproduces upstream's misplaced
/// parenthesis. Nothing but the differential tests against upstream's Python
/// should ever enable it: it exists so those tests can demand an exact match
/// instead of tolerating a rounding window.
fn srgb_transfer(x: f64) -> f64 {
    if x >= 0.0031308 {
        if cfg!(feature = "upstream-gamma-bug") {
            1.055 * (x.powf(1.0 / 2.4) - 0.055)
        } else {
            1.055 * x.powf(1.0 / 2.4) - 0.055
        }
    } else {
        12.92 * x
    }
}

fn linear_to_srgb(x: f64) -> u8 {
    (srgb_transfer(x) * 255.0).round().clamp(0.0, 255.0) as u8
}

/// WCAG contrast ratio. The caller decides which colour is the lighter one;
/// upstream relies on that too, so a "ratio" below 1.0 is possible and
/// meaningful to [`blend_to_contrast`].
pub fn contrast_ratio(lighter: Color, darker: Color) -> f64 {
    (lighter.luminance() + 0.05) / (darker.luminance() + 0.05)
}

/// Blend `lighter` towards `blend` in `step` increments until it reaches
/// `min_contrast` against `darker`. When the pair already has enough contrast,
/// a fixed 0.12 blend is applied instead (upstream behaviour, which keeps the
/// terminal palette from looking untouched).
pub fn blend_to_contrast(
    lighter: Color,
    darker: Color,
    blend: Color,
    min_contrast: f64,
    step: f64,
    dark: bool,
) -> Color {
    let measure = |candidate: Color| {
        if dark {
            contrast_ratio(candidate, darker)
        } else {
            contrast_ratio(darker, candidate)
        }
    };

    if measure(lighter) >= min_contrast {
        return lighter.blend(blend, 0.12);
    }

    let mut ratio = 0.0;
    let mut candidate = lighter;

    // The blend can saturate before reaching the target; bail out at 1.0
    // instead of spinning (upstream loops forever in that case).
    while measure(candidate) < min_contrast && ratio < 1.0 {
        ratio += step;
        candidate = lighter.blend(blend, ratio);
    }

    candidate
}

/// Sort ascending by luminance.
pub fn sort_by_luminance(colors: &[Color]) -> Vec<Color> {
    let mut sorted: Vec<Color> = colors.to_vec();

    sorted.sort_by(|a, b| a.luminance().total_cmp(&b.luminance()));

    sorted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(hex: &str) -> Color {
        hex.parse().unwrap()
    }

    #[test]
    fn parses_every_accepted_spelling() {
        assert_eq!(c("#aabbcc"), Color::new(0xaa, 0xbb, 0xcc));
        assert_eq!(c("aabbcc"), Color::new(0xaa, 0xbb, 0xcc));
        assert_eq!(c("#abc"), Color::new(0xaa, 0xbb, 0xcc));
        assert_eq!(c("#ffaabbcc"), Color::new(0xaa, 0xbb, 0xcc));
        assert_eq!(c("170, 187,204"), Color::new(0xaa, 0xbb, 0xcc));
        assert!("#gg0000".parse::<Color>().is_err());
    }

    /// Skipped under `upstream-gamma-bug`: that feature deliberately restores a
    /// broken transfer function, under which a blend is no longer colour-exact.
    #[cfg(not(feature = "upstream-gamma-bug"))]
    #[test]
    fn blend_endpoints_are_the_inputs() {
        let a = c("#ff0000");
        let b = c("#00ff00");

        assert_eq!(a.blend(b, 0.0), a);
        assert_eq!(a.blend(b, 1.0), b);
    }

    #[test]
    fn luminance_is_monotonic_in_lightness() {
        assert!(c("#000000").luminance() < c("#808080").luminance());
        assert!(c("#808080").luminance() < c("#ffffff").luminance());
        assert!((c("#ffffff").luminance() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn opacity_is_ceiled_like_upstream() {
        assert_eq!(c("#ff0000").hex_with_opacity(100.0), "#ffff0000");
        assert_eq!(c("#ff0000").hex_with_opacity(50.0), "#80ff0000");
        assert_eq!(c("#ff0000").hex_with_opacity(0.0), "#00ff0000");
    }

    #[test]
    fn blend_to_contrast_reaches_the_target() {
        let bg = c("#1a1a22");
        let out = blend_to_contrast(c("#475ac6"), bg, c("#ffffff"), 4.5, 0.01, true);

        assert!(contrast_ratio(out, bg) >= 4.5);
    }
}
