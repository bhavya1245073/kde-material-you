//! Turning a wallpaper (or a single colour) into a full Material You palette.
//!
//! Port of `utils/m3_scheme_utils.py` and `utils/extra_image_utils.py`, built on
//! the `material-colors` crate for the colour science.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{anyhow, Context, Result};
use material_colors::blend;
use material_colors::color::Rgb;
use material_colors::dislike::fix_if_disliked;
use material_colors::dynamic_color::color_spec::ColorSpec;
use material_colors::dynamic_color::color_spec_2021::ColorSpec2021;
use material_colors::dynamic_color::color_spec_2025::ColorSpec2025;
use material_colors::dynamic_color::contrast_curve::ContrastCurve;
use material_colors::dynamic_color::dynamic_scheme::Platform;
use material_colors::dynamic_color::tone_delta_pair::{
    DeltaConstraint, ToneDeltaPair, TonePolarity,
};
use material_colors::dynamic_color::{DynamicColor, DynamicScheme};
use material_colors::hct::Hct;
use material_colors::palette::TonalPalette;
use material_colors::quantize::{Quantizer, QuantizerCelebi};
use material_colors::score::Score;
use material_colors::temperature::TemperatureCache;
use material_colors::utils::math::sanitize_degrees_double;

use crate::color::Color;

// Part of this module's vocabulary rather than an implementation detail: the
// config layer and the CLI both carry a variant and a spec version around, so
// they are re-exported here instead of every caller depending on
// `material_colors` directly.
pub use material_colors::dynamic_color::color_spec::SpecVersion;
pub use material_colors::dynamic_color::Variant;

/// The scheme variants, in the order upstream numbers them (`-sv 0` .. `-sv 8`).
pub static VARIANTS: [(&str, Variant); 9] = [
    ("content", Variant::Content),
    ("expressive", Variant::Expressive),
    ("fidelity", Variant::Fidelity),
    ("monochrome", Variant::Monochrome),
    ("neutral", Variant::Neutral),
    ("tonal-spot", Variant::TonalSpot),
    ("vibrant", Variant::Vibrant),
    ("rainbow", Variant::Rainbow),
    ("fruit-salad", Variant::FruitSalad),
];

/// Accepts `5`, `tonal-spot`, `tonal_spot` and matugen's `scheme-tonal-spot`.
pub fn parse_variant(value: &str) -> Result<Variant> {
    let value = value.trim();

    if let Ok(index) = value.parse::<usize>() {
        return VARIANTS
            .get(index)
            .map(|(_, variant)| variant.clone())
            .ok_or_else(|| {
                anyhow!(
                    "scheme variant out of range (0..={}): {index}",
                    VARIANTS.len() - 1
                )
            });
    }

    let needle = value
        .trim_start_matches("scheme-")
        .replace('_', "-")
        .to_ascii_lowercase();

    VARIANTS
        .iter()
        .find(|(name, _)| *name == needle)
        .map(|(_, variant)| variant.clone())
        .ok_or_else(|| {
            anyhow!(
                "unknown scheme variant {value:?}; expected one of {}",
                VARIANTS
                    .iter()
                    .map(|(name, _)| *name)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
}

pub fn variant_name(variant: &Variant) -> &'static str {
    VARIANTS
        .iter()
        .find(|(_, candidate)| candidate == variant)
        .map(|(name, _)| *name)
        .unwrap_or("tonal-spot")
}

pub fn parse_spec_version(value: &str) -> Result<SpecVersion> {
    match value.trim() {
        "2021" => Ok(SpecVersion::Spec2021),
        "2025" => Ok(SpecVersion::Spec2025),
        other => Err(anyhow!(
            "unknown spec version {other:?}; expected 2021 or 2025"
        )),
    }
}

pub fn spec_version_name(spec: SpecVersion) -> &'static str {
    match spec {
        SpecVersion::Spec2021 => "2021",
        SpecVersion::Spec2025 => "2025",
        SpecVersion::Spec2026 => "2026",
    }
}

/// One Material colour role: its upstream (camelCase) name, whether the spec
/// treats it as a background — `DynamicColor::is_background` is private in the
/// crate — and how to fetch it from a spec delegate.
struct Role {
    name: &'static str,
    is_background: bool,
    get: fn(&dyn ColorSpec) -> Option<DynamicColor>,
}

macro_rules! roles {
    ($($name:literal => $method:ident $($background:literal)?),* $(,)?) => {
        &[$(Role {
            name: $name,
            is_background: false $(|| $background)?,
            get: |spec| spec.$method().into_option(),
        }),*]
    };
}

/// Lets the macro treat `DynamicColor` and `Option<DynamicColor>` returns alike
/// (`*Dim` roles only exist in the 2025 spec).
trait IntoOptionalColor {
    fn into_option(self) -> Option<DynamicColor>;
}

impl IntoOptionalColor for DynamicColor {
    fn into_option(self) -> Option<DynamicColor> {
        Some(self)
    }
}

impl IntoOptionalColor for Option<DynamicColor> {
    fn into_option(self) -> Option<DynamicColor> {
        self
    }
}

/// Every role, in the order upstream emits them. The `true` marks the roles the
/// 2025 spec flags as backgrounds, which is what the tone multiplier acts on.
static ROLES: &[Role] = roles![
    "background" => background true,
    "onBackground" => on_background,
    "surface" => surface true,
    "surfaceDim" => surface_dim true,
    "surfaceBright" => surface_bright true,
    "surfaceContainerLowest" => surface_container_lowest true,
    "surfaceContainerLow" => surface_container_low true,
    "surfaceContainer" => surface_container true,
    "surfaceContainerHigh" => surface_container_high true,
    "surfaceContainerHighest" => surface_container_highest true,
    "onSurface" => on_surface,
    "surfaceVariant" => surface_variant true,
    "onSurfaceVariant" => on_surface_variant,
    "outline" => outline,
    "outlineVariant" => outline_variant,
    "inverseSurface" => inverse_surface true,
    "inverseOnSurface" => inverse_on_surface,
    "shadow" => shadow,
    "scrim" => scrim,
    "surfaceTint" => surface_tint true,
    "primary" => primary true,
    "primaryDim" => primary_dim true,
    "onPrimary" => on_primary,
    "primaryContainer" => primary_container true,
    "onPrimaryContainer" => on_primary_container,
    "inversePrimary" => inverse_primary,
    "primaryFixed" => primary_fixed true,
    "primaryFixedDim" => primary_fixed_dim true,
    "onPrimaryFixed" => on_primary_fixed,
    "onPrimaryFixedVariant" => on_primary_fixed_variant,
    "secondary" => secondary true,
    "secondaryDim" => secondary_dim true,
    "onSecondary" => on_secondary,
    "secondaryContainer" => secondary_container true,
    "onSecondaryContainer" => on_secondary_container,
    "secondaryFixed" => secondary_fixed true,
    "secondaryFixedDim" => secondary_fixed_dim true,
    "onSecondaryFixed" => on_secondary_fixed,
    "onSecondaryFixedVariant" => on_secondary_fixed_variant,
    "tertiary" => tertiary true,
    "tertiaryDim" => tertiary_dim true,
    "onTertiary" => on_tertiary,
    "tertiaryContainer" => tertiary_container true,
    "onTertiaryContainer" => on_tertiary_container,
    "tertiaryFixed" => tertiary_fixed true,
    "tertiaryFixedDim" => tertiary_fixed_dim true,
    "onTertiaryFixed" => on_tertiary_fixed,
    "onTertiaryFixedVariant" => on_tertiary_fixed_variant,
    "error" => error true,
    "errorDim" => error_dim true,
    "onError" => on_error,
    "errorContainer" => error_container true,
    "onErrorContainer" => on_error_container,
    "primaryPaletteKeyColor" => primary_palette_key_color,
    "secondaryPaletteKeyColor" => secondary_palette_key_color,
    "tertiaryPaletteKeyColor" => tertiary_palette_key_color,
    "neutralPaletteKeyColor" => neutral_palette_key_color,
    "neutralVariantPaletteKeyColor" => neutral_variant_palette_key_color,
    "errorPaletteKeyColor" => error_palette_key_color,
];

fn spec_delegate(version: SpecVersion) -> &'static dyn ColorSpec {
    match version {
        SpecVersion::Spec2021 => &ColorSpec2021,
        // 2026 is unfinished in the crate; treat it as 2025.
        SpecVersion::Spec2025 | SpecVersion::Spec2026 => &ColorSpec2025,
    }
}

// ---------------------------------------------------------------------------
// Divergences from `material-colors`
//
// The crate is a port of material-color-utilities, but it drifts from MCU (and
// therefore from the Python `materialyoucolor` that upstream
// kde-material-you-colors uses) in several places. Each is corrected here so
// this port produces the same colours as upstream, and the whole set is
// verified numerically against `materialyoucolor` across every seed/variant/
// spec combination.
//
// The corrections:
//
//  1. MCU only defines 2025 behaviour for four variants and falls back to 2021
//     for the rest; the crate has no such fallback. See
//     [`effective_spec_version`].
//  2. Three 2025 roles read the neutral palette in MCU and the neutral-variant
//     palette in the crate. See [`NEUTRAL_PALETTE_ROLES`].
//  3. `DynamicScheme::get_piecewise_value` computes its loop bound as
//     `min(breakpoints.len(), hues.len() - 1)` where MCU uses
//     `min(breakpoints.len() - 1, hues.len())`, so the last interval of every
//     table is never tested and the function falls through to the source hue.
//     For a rotation table that means `sanitize(source_hue + source_hue)`.
//  4. `SchemeVibrant` gives the 2021 neutral-variant palette chroma 10; MCU
//     uses 12.
//  5. The crate's 2021 `secondaryContainer`/`onSecondaryContainer` swap the
//     monochrome and default branches (and use tone 90 where MCU uses 85).
//  6. The crate dropped `extendSpecVersion`, so its four `*Dim` accessors
//     return `None` under a 2021 scheme; MCU defines them only in the 2025
//     spec, which means they keep their 2025 formula in a 2021 scheme rather
//     than disappearing.
//
// (3) and (4) live inside the crate's palette delegates, and its 2021 delegates
// are `todo!()` anyway, so both palette tables are ported here in full and the
// crate's are never called.
// ---------------------------------------------------------------------------

/// MCU only defines 2025 behaviour for four variants; for the rest
/// `DynamicScheme` silently falls back to the 2021 spec. `material-colors` has
/// no such fallback, so asking it for, say, `content` + 2025 yields colours no
/// MCU implementation would produce.
fn effective_spec_version(variant: &Variant, requested: SpecVersion) -> SpecVersion {
    match variant {
        Variant::Expressive | Variant::Vibrant | Variant::TonalSpot | Variant::Neutral => requested,
        _ => SpecVersion::Spec2021,
    }
}

/// Roles whose 2025 definition reads the *neutral* palette in MCU, but which
/// `material-colors` wires to the neutral-variant palette. Left uncorrected,
/// outlines and secondary text come out noticeably more saturated.
const NEUTRAL_PALETTE_ROLES: [&str; 3] = ["onSurfaceVariant", "outline", "outlineVariant"];

/// Roles MCU declares only in the 2025 spec. `extendSpecVersion` therefore has
/// no 2021 definition to fall back to, and these four keep their 2025 tone
/// formula even when the scheme asks for 2021 — which is why upstream exports
/// them for every spec version.
///
/// The crate dropped `extendSpecVersion` entirely, so its `*_dim` accessors
/// return `None` under a 2021 scheme, and the colours they *do* return under a
/// 2025 scheme wire their background and their tone-delta basis to the 2025
/// `surfaceContainerHigh`/`primary` unconditionally. Both are re-created here
/// with the surrounding chain dispatched on the scheme's spec version, which is
/// what `extendSpecVersion` does for every other role.
fn spec_2025_only_role(name: &str) -> Option<DynamicColor> {
    Some(match name {
        "primaryDim" => primary_dim(),
        "secondaryDim" => secondary_dim(),
        "tertiaryDim" => tertiary_dim(),
        "errorDim" => error_dim(),
        _ => return None,
    })
}

/// MCU's `DynamicScheme.getPiecewiseValue`: the value for the interval
/// containing `source_hue`, or `source_hue` when nothing matches.
fn piecewise_value(source_hue: f64, breakpoints: &[f64], values: &[f64]) -> f64 {
    let size = breakpoints.len().saturating_sub(1).min(values.len());

    for index in 0..size {
        if source_hue >= breakpoints[index] && source_hue < breakpoints[index + 1] {
            return sanitize_degrees_double(values[index]);
        }
    }

    source_hue
}

/// MCU's `DynamicScheme.getRotatedHue`: `source_hue` turned by the rotation of
/// the interval it falls in.
fn rotated_hue(source_hue: f64, breakpoints: &[f64], rotations: &[f64]) -> f64 {
    let mut rotation = piecewise_value(source_hue, breakpoints, rotations);

    if breakpoints.len().saturating_sub(1).min(rotations.len()) == 0 {
        rotation = 0.0;
    }

    sanitize_degrees_double(source_hue + rotation)
}

/// The six palettes a `DynamicScheme` is built from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PaletteKind {
    Primary,
    Secondary,
    Tertiary,
    Neutral,
    NeutralVariant,
    Error,
}

/// Whether the variant treats the seed colour as authoritative, so palettes
/// keep its exact chroma. MCU calls this `isFidelity`.
fn is_fidelity(variant: &Variant) -> bool {
    matches!(variant, Variant::Fidelity | Variant::Content)
}

fn hue_chroma(hue: f64, chroma: f64) -> TonalPalette {
    TonalPalette::from_hue_and_chroma(hue, chroma)
}

/// MCU's 2021 palette delegate (`SpecVersion.SPEC_2021`). Returns `None` for
/// [`PaletteKind::Error`]: the 2021 spec has no variant-specific error palette,
/// so the caller falls back to MCU's fixed red.
fn palette_2021(kind: PaletteKind, variant: &Variant, source: Hct) -> Option<TonalPalette> {
    let hue = source.get_hue();
    let chroma = source.get_chroma();
    let turn = |degrees: f64| sanitize_degrees_double(hue + degrees);

    // The expressive/vibrant rotation tables, shared by secondary and tertiary.
    let expressive = [0.0, 21.0, 51.0, 121.0, 151.0, 191.0, 271.0, 321.0, 360.0];
    let vibrant = [0.0, 41.0, 61.0, 101.0, 131.0, 181.0, 251.0, 301.0, 360.0];

    Some(match kind {
        PaletteKind::Primary => match variant {
            Variant::Content | Variant::Fidelity => hue_chroma(hue, chroma),
            Variant::FruitSalad => hue_chroma(turn(-50.0), 48.0),
            Variant::Monochrome => hue_chroma(hue, 0.0),
            Variant::Neutral => hue_chroma(hue, 12.0),
            Variant::Rainbow => hue_chroma(hue, 48.0),
            Variant::TonalSpot => hue_chroma(hue, 36.0),
            Variant::Expressive => hue_chroma(turn(240.0), 40.0),
            Variant::Vibrant => hue_chroma(hue, 200.0),
        },
        PaletteKind::Secondary => match variant {
            Variant::Content | Variant::Fidelity => {
                hue_chroma(hue, (chroma - 32.0).max(chroma * 0.5))
            }
            Variant::FruitSalad => hue_chroma(turn(-50.0), 36.0),
            Variant::Monochrome => hue_chroma(hue, 0.0),
            Variant::Neutral => hue_chroma(hue, 8.0),
            Variant::Rainbow => hue_chroma(hue, 16.0),
            Variant::TonalSpot => hue_chroma(hue, 16.0),
            Variant::Expressive => hue_chroma(
                rotated_hue(
                    hue,
                    &expressive,
                    &[45.0, 95.0, 45.0, 20.0, 45.0, 90.0, 45.0, 45.0, 45.0],
                ),
                24.0,
            ),
            Variant::Vibrant => hue_chroma(
                rotated_hue(
                    hue,
                    &vibrant,
                    &[18.0, 15.0, 10.0, 12.0, 15.0, 18.0, 15.0, 12.0, 12.0],
                ),
                24.0,
            ),
        },
        PaletteKind::Tertiary => match variant {
            // Third of six analogous colours, then nudged away from the hues
            // MCU considers universally disliked.
            Variant::Content => TonalPalette::from_hct(fix_if_disliked(
                TemperatureCache::new(source).analogous_generic::<3, 6>()[2],
            )),
            Variant::Fidelity => {
                TonalPalette::from_hct(fix_if_disliked(TemperatureCache::new(source).complement()))
            }
            Variant::FruitSalad => hue_chroma(hue, 36.0),
            Variant::Monochrome => hue_chroma(hue, 0.0),
            Variant::Neutral => hue_chroma(hue, 16.0),
            Variant::Rainbow | Variant::TonalSpot => hue_chroma(turn(60.0), 24.0),
            Variant::Expressive => hue_chroma(
                rotated_hue(
                    hue,
                    &expressive,
                    &[120.0, 120.0, 20.0, 45.0, 20.0, 15.0, 20.0, 120.0, 120.0],
                ),
                32.0,
            ),
            Variant::Vibrant => hue_chroma(
                rotated_hue(
                    hue,
                    &vibrant,
                    &[35.0, 30.0, 20.0, 25.0, 30.0, 35.0, 30.0, 25.0, 25.0],
                ),
                32.0,
            ),
        },
        PaletteKind::Neutral => match variant {
            Variant::Content | Variant::Fidelity => hue_chroma(hue, chroma / 8.0),
            Variant::FruitSalad => hue_chroma(hue, 10.0),
            Variant::Monochrome => hue_chroma(hue, 0.0),
            Variant::Neutral => hue_chroma(hue, 2.0),
            Variant::Rainbow => hue_chroma(hue, 0.0),
            Variant::TonalSpot => hue_chroma(hue, 6.0),
            Variant::Expressive => hue_chroma(turn(15.0), 8.0),
            Variant::Vibrant => hue_chroma(hue, 10.0),
        },
        PaletteKind::NeutralVariant => match variant {
            Variant::Content | Variant::Fidelity => hue_chroma(hue, chroma / 8.0 + 4.0),
            Variant::FruitSalad => hue_chroma(hue, 16.0),
            Variant::Monochrome => hue_chroma(hue, 0.0),
            Variant::Neutral => hue_chroma(hue, 2.0),
            Variant::Rainbow => hue_chroma(hue, 0.0),
            Variant::TonalSpot => hue_chroma(hue, 8.0),
            Variant::Expressive => hue_chroma(turn(15.0), 12.0),
            Variant::Vibrant => hue_chroma(hue, 12.0),
        },
        PaletteKind::Error => return None,
    })
}

/// The 2025 expressive neutral hue and chroma, which the neutral and
/// neutral-variant palettes share.
fn expressive_neutral(source: Hct, is_dark: bool) -> (f64, f64) {
    let hue = rotated_hue(
        source.get_hue(),
        &[0.0, 71.0, 124.0, 253.0, 278.0, 300.0, 360.0],
        &[10.0, 0.0, 10.0, 0.0, 10.0, 0.0],
    );

    let chroma = if is_dark {
        if Hct::is_yellow(hue) {
            6.0
        } else {
            14.0
        }
    } else {
        18.0
    };

    (hue, chroma)
}

/// The 2025 vibrant neutral hue and chroma.
fn vibrant_neutral(source: Hct) -> (f64, f64) {
    let hue = rotated_hue(
        source.get_hue(),
        &[0.0, 38.0, 105.0, 140.0, 333.0, 360.0],
        &[-14.0, 10.0, -14.0, 10.0, -14.0],
    );

    (hue, 28.0)
}

/// MCU's 2025 palette delegate, for [`Platform::Phone`] — this port never asks
/// for `Platform::Watch`, so the watch branches are not carried over.
///
/// MCU defines 2025 behaviour for four variants only; the rest are handed back
/// to [`palette_2021`], mirroring `_maybe_fallback_spec_version`.
fn palette_2025(
    kind: PaletteKind,
    variant: &Variant,
    source: Hct,
    is_dark: bool,
) -> Option<TonalPalette> {
    if !matches!(
        variant,
        Variant::Neutral | Variant::TonalSpot | Variant::Expressive | Variant::Vibrant
    ) {
        return palette_2021(kind, variant, source);
    }

    let hue = source.get_hue();

    Some(match kind {
        PaletteKind::Primary => match variant {
            Variant::Neutral => hue_chroma(hue, if Hct::is_blue(hue) { 12.0 } else { 8.0 }),
            Variant::TonalSpot => hue_chroma(hue, if is_dark { 26.0 } else { 32.0 }),
            Variant::Expressive => hue_chroma(hue, if is_dark { 36.0 } else { 48.0 }),
            _ => hue_chroma(hue, 74.0),
        },
        PaletteKind::Secondary => match variant {
            Variant::Neutral => hue_chroma(hue, if Hct::is_blue(hue) { 6.0 } else { 4.0 }),
            Variant::TonalSpot => hue_chroma(hue, 16.0),
            Variant::Expressive => hue_chroma(
                rotated_hue(
                    hue,
                    &[0.0, 105.0, 140.0, 204.0, 253.0, 278.0, 300.0, 333.0, 360.0],
                    &[-160.0, 155.0, -100.0, 96.0, -96.0, -156.0, -165.0, -160.0],
                ),
                if is_dark { 16.0 } else { 24.0 },
            ),
            _ => {
                let (hue, _) = vibrant_neutral(source);

                hue_chroma(hue, 56.0)
            }
        },
        PaletteKind::Tertiary => match variant {
            Variant::Neutral => hue_chroma(
                rotated_hue(
                    hue,
                    &[0.0, 38.0, 105.0, 161.0, 204.0, 278.0, 333.0, 360.0],
                    &[-32.0, 26.0, 10.0, -39.0, 24.0, -15.0, -32.0],
                ),
                20.0,
            ),
            Variant::TonalSpot => hue_chroma(
                rotated_hue(
                    hue,
                    &[0.0, 20.0, 71.0, 161.0, 333.0, 360.0],
                    &[-40.0, 48.0, -32.0, 40.0, -32.0],
                ),
                28.0,
            ),
            Variant::Expressive => hue_chroma(
                rotated_hue(
                    hue,
                    &[0.0, 105.0, 140.0, 204.0, 253.0, 278.0, 300.0, 333.0, 360.0],
                    &[-165.0, 160.0, -105.0, 101.0, -101.0, -160.0, -170.0, -165.0],
                ),
                48.0,
            ),
            _ => hue_chroma(
                rotated_hue(
                    hue,
                    &[0.0, 38.0, 71.0, 105.0, 140.0, 161.0, 253.0, 333.0, 360.0],
                    &[-72.0, 35.0, 24.0, -24.0, 62.0, 50.0, 62.0, -72.0],
                ),
                56.0,
            ),
        },
        PaletteKind::Neutral => match variant {
            Variant::Neutral => hue_chroma(hue, 1.4),
            Variant::TonalSpot => hue_chroma(hue, 5.0),
            Variant::Expressive => {
                let (hue, chroma) = expressive_neutral(source, is_dark);

                hue_chroma(hue, chroma)
            }
            _ => {
                let (hue, chroma) = vibrant_neutral(source);

                hue_chroma(hue, chroma)
            }
        },
        PaletteKind::NeutralVariant => match variant {
            Variant::Neutral => hue_chroma(hue, 1.4 * 2.2),
            Variant::TonalSpot => hue_chroma(hue, 5.0 * 1.7),
            Variant::Expressive => {
                let (hue, chroma) = expressive_neutral(source, is_dark);

                // Greens get a gentler boost, so they do not read as olive.
                let multiplier = if (105.0..125.0).contains(&hue) {
                    1.6
                } else {
                    2.3
                };

                hue_chroma(hue, chroma * multiplier)
            }
            _ => {
                let (hue, chroma) = vibrant_neutral(source);

                hue_chroma(hue, chroma * 1.29)
            }
        },
        PaletteKind::Error => {
            // Note this is `getPiecewiseHue` — the table value *is* the hue —
            // not `getRotatedHue`. The crate rotates instead, which drags the
            // error colour towards the seed and turns "red" blue.
            let hue = piecewise_value(
                hue,
                &[0.0, 3.0, 13.0, 23.0, 33.0, 43.0, 153.0, 273.0, 360.0],
                &[12.0, 22.0, 32.0, 12.0, 22.0, 32.0, 22.0, 12.0],
            );

            let chroma = match variant {
                Variant::Neutral => 50.0,
                Variant::TonalSpot => 60.0,
                Variant::Expressive => 64.0,
                _ => 80.0,
            };

            hue_chroma(hue, chroma)
        }
    })
}

/// MCU's `findDesiredChromaByTone`: walk away from `tone` until the requested
/// `chroma` is reachable, and answer with the tone that gets closest.
///
/// The crate has this, but as `pub(super)`.
fn find_desired_chroma_by_tone(hue: f64, chroma: f64, tone: f64, by_decreasing_tone: bool) -> f64 {
    let mut answer = tone;
    let mut closest = Hct::from(hue, chroma, tone);

    if closest.get_chroma() >= chroma {
        return answer;
    }

    let mut chroma_peak = closest.get_chroma();

    while closest.get_chroma() < chroma {
        answer += if by_decreasing_tone { -1.0 } else { 1.0 };

        let potential = Hct::from(hue, chroma, answer);

        // Past the chroma peak for this hue: no lighter/darker tone will do
        // better than what we have.
        if chroma_peak > potential.get_chroma() {
            break;
        }

        if (potential.get_chroma() - chroma).abs() < 0.4 {
            break;
        }

        if (potential.get_chroma() - chroma).abs() < (closest.get_chroma() - chroma).abs() {
            closest = potential;
        }

        chroma_peak = chroma_peak.max(potential.get_chroma());
    }

    answer
}

/// The 2021 `secondaryContainer`, with MCU's branch order restored.
fn secondary_container_2021() -> DynamicColor {
    DynamicColor::background_color(
        "secondary_container",
        |scheme| &scheme.secondary_palette,
        |scheme| {
            let initial_tone = if scheme.is_dark { 30.0 } else { 90.0 };

            if matches!(scheme.variant, Variant::Monochrome) {
                // The crate tests fidelity first and answers 90 here.
                return if scheme.is_dark { 30.0 } else { 85.0 };
            }

            if !is_fidelity(&scheme.variant) {
                return initial_tone;
            }

            find_desired_chroma_by_tone(
                scheme.secondary_palette.hue(),
                scheme.secondary_palette.chroma(),
                initial_tone,
                !scheme.is_dark,
            )
        },
    )
    .with_background(ColorSpec2021::highest_surface)
    .with_contrast_curve(|_| {
        Some(ContrastCurve {
            low: 1.0,
            normal: 1.0,
            medium: 3.0,
            high: 4.5,
        })
    })
    .with_tone_delta_pair(|_| {
        Some(ToneDeltaPair::new(
            secondary_container_2021(),
            ColorSpec2021.secondary(),
            10.0,
            TonePolarity::RelativeLighter,
            false,
            DeltaConstraint::Nearer,
        ))
    })
}

/// The 2021 `onSecondaryContainer`. The crate orders its branches
/// fidelity/dark/monochrome/default, which puts the monochrome tone (30) on
/// every non-monochrome light scheme; MCU tests monochrome first and answers 30
/// for light schemes generally.
fn on_secondary_container_2021() -> DynamicColor {
    DynamicColor::foreground_color(
        "on_secondary_container",
        |scheme| &scheme.secondary_palette,
        |scheme| {
            if matches!(scheme.variant, Variant::Monochrome) {
                return if scheme.is_dark { 90.0 } else { 10.0 };
            }

            if !is_fidelity(&scheme.variant) {
                return if scheme.is_dark { 90.0 } else { 30.0 };
            }

            DynamicColor::foreground_tone(secondary_container_2021().tone(scheme), 4.5)
        },
    )
    .with_background(|_| Some(secondary_container_2021()))
    .with_contrast_curve(|_| {
        Some(ContrastCurve {
            low: 3.0,
            normal: 4.5,
            medium: 7.0,
            high: 11.0,
        })
    })
}

/// The 2021 `onPrimary`. The crate transcribes the low end of its contrast
/// curve as 3.0; MCU uses 4.5. `ContrastCurve::get` only consults `low` at
/// negative contrast levels, so this is invisible until the user asks for
/// reduced contrast.
fn on_primary_2021() -> DynamicColor {
    DynamicColor::foreground_color(
        "on_primary",
        |scheme| &scheme.primary_palette,
        |scheme| {
            if matches!(scheme.variant, Variant::Monochrome) {
                if scheme.is_dark {
                    10.0
                } else {
                    90.0
                }
            } else if scheme.is_dark {
                20.0
            } else {
                100.0
            }
        },
    )
    .with_background(|_| Some(ColorSpec2021.primary()))
    .with_contrast_curve(|_| {
        Some(ContrastCurve {
            low: 4.5,
            normal: 7.0,
            medium: 11.0,
            high: 21.0,
        })
    })
}

/// The corrected 2021 definition for a role, if this port carries one.
fn role_override_2021(name: &str) -> Option<DynamicColor> {
    match name {
        "onPrimary" => Some(on_primary_2021()),
        "secondaryContainer" => Some(secondary_container_2021()),
        "onSecondaryContainer" => Some(on_secondary_container_2021()),
        _ => None,
    }
}

/// MCU's `getCurve`: the 2025 spec's fixed table of contrast curves.
fn contrast_curve_for(default_contrast: f64) -> ContrastCurve {
    let (medium, high) = match default_contrast {
        1.5 => (3.0, 5.5),
        3.0 => (4.5, 7.0),
        4.5 | 6.0 => (7.0, 11.0),
        7.0 | 9.0 => (11.0, 21.0),
        11.0 | 21.0 => (21.0, 21.0),
        _ => (7.0, 21.0),
    };

    ContrastCurve {
        low: default_contrast,
        normal: default_contrast,
        medium,
        high,
    }
}

/// MCU's `findBestToneForChroma`: walk from `tone` towards the tone that
/// realises the most of `chroma` for this hue.
fn find_best_tone_for_chroma(hue: f64, chroma: f64, tone: f64, by_decreasing_tone: bool) -> f64 {
    let mut tone = tone;
    let mut answer = tone;
    let mut best = Hct::from(hue, chroma, answer);

    while best.get_chroma() < chroma {
        if !(0.0..=100.0).contains(&tone) {
            break;
        }

        tone += if by_decreasing_tone { -1.0 } else { 1.0 };

        let candidate = Hct::from(hue, chroma, tone);

        if best.get_chroma() < candidate.get_chroma() {
            best = candidate;
            answer = tone;
        }
    }

    answer
}

/// The most colourful tone of `palette`, searching down from 100.
fn t_max_c(palette: &TonalPalette, lower_bound: f64, upper_bound: f64) -> f64 {
    find_best_tone_for_chroma(palette.hue(), palette.chroma(), 100.0, true)
        .clamp(lower_bound, upper_bound)
}

/// The most colourful tone of `palette`, searching up from 0.
fn t_min_c(palette: &TonalPalette) -> f64 {
    find_best_tone_for_chroma(palette.hue(), palette.chroma(), 0.0, false).clamp(0.0, 100.0)
}

/// The container every `*Dim` role contrasts against, per spec version.
fn dim_background(scheme: &DynamicScheme) -> Option<DynamicColor> {
    Some(spec_delegate(scheme.spec_version).surface_container_high())
}

fn primary_dim() -> DynamicColor {
    DynamicColor::background_color(
        "primary_dim",
        |scheme| &scheme.primary_palette,
        |scheme| match scheme.variant {
            Variant::Neutral => 85.0,
            Variant::TonalSpot => t_max_c(&scheme.primary_palette, 0.0, 90.0),
            _ => t_max_c(&scheme.primary_palette, 0.0, 100.0),
        },
    )
    .with_background(dim_background)
    .with_contrast_curve(|_| Some(contrast_curve_for(4.5)))
    .with_tone_delta_pair(|scheme| {
        Some(ToneDeltaPair::new(
            primary_dim(),
            spec_delegate(scheme.spec_version).primary(),
            5.0,
            TonePolarity::Darker,
            true,
            DeltaConstraint::Farther,
        ))
    })
}

fn secondary_dim() -> DynamicColor {
    DynamicColor::background_color(
        "secondary_dim",
        |scheme| &scheme.secondary_palette,
        |scheme| match scheme.variant {
            Variant::Neutral => 85.0,
            _ => t_max_c(&scheme.secondary_palette, 0.0, 90.0),
        },
    )
    .with_background(dim_background)
    .with_contrast_curve(|_| Some(contrast_curve_for(4.5)))
    .with_tone_delta_pair(|scheme| {
        Some(ToneDeltaPair::new(
            secondary_dim(),
            spec_delegate(scheme.spec_version).secondary(),
            5.0,
            TonePolarity::Darker,
            true,
            DeltaConstraint::Farther,
        ))
    })
}

fn tertiary_dim() -> DynamicColor {
    DynamicColor::background_color(
        "tertiary_dim",
        |scheme| &scheme.tertiary_palette,
        |scheme| match scheme.variant {
            Variant::TonalSpot => t_max_c(&scheme.tertiary_palette, 0.0, 90.0),
            _ => t_max_c(&scheme.tertiary_palette, 0.0, 100.0),
        },
    )
    .with_background(dim_background)
    .with_contrast_curve(|_| Some(contrast_curve_for(4.5)))
    .with_tone_delta_pair(|scheme| {
        Some(ToneDeltaPair::new(
            tertiary_dim(),
            spec_delegate(scheme.spec_version).tertiary(),
            5.0,
            TonePolarity::Darker,
            true,
            DeltaConstraint::Farther,
        ))
    })
}

fn error_dim() -> DynamicColor {
    DynamicColor::background_color(
        "error_dim",
        |scheme| &scheme.error_palette,
        |scheme| t_min_c(&scheme.error_palette),
    )
    .with_background(dim_background)
    .with_contrast_curve(|_| Some(contrast_curve_for(4.5)))
    .with_tone_delta_pair(|scheme| {
        Some(ToneDeltaPair::new(
            error_dim(),
            spec_delegate(scheme.spec_version).error(),
            5.0,
            TonePolarity::Darker,
            true,
            DeltaConstraint::Farther,
        ))
    })
}

/// MCU's `TonalPalette.tone`, including the tone-99 special case that
/// `material-colors` omits: for yellow hues, tone 99 is the channel-wise
/// average of tones 98 and 100, because solving for it directly overshoots into
/// pink. Left uncorrected, `#f67400`'s tertiary ramp ends `#fffbff` instead of
/// `#fffde6`.
fn palette_tone(palette: &TonalPalette, tone: i32) -> Rgb {
    if tone != 99 || !Hct::is_yellow(palette.hue()) {
        return palette.tone(tone);
    }

    let low = palette.tone(98);
    let high = palette.tone(100);

    // Python's `round` breaks ties to even, and a sum of two channels is often
    // odd, so this is not `.round()`.
    let average = |a: u8, b: u8| ((f64::from(a) + f64::from(b)) / 2.0).round_ties_even() as u8;

    Rgb::new(
        average(low.red, high.red),
        average(low.green, high.green),
        average(low.blue, high.blue),
    )
}

/// The resolved colour roles for one mode, keyed by upstream's camelCase names
/// and kept in upstream's order.
#[derive(Clone, Debug, Default)]
pub struct Roles {
    order: Vec<&'static str>,
    values: HashMap<&'static str, Color>,
}

impl Roles {
    pub fn get(&self, name: &str) -> Result<Color> {
        self.values
            .get(name)
            .copied()
            .ok_or_else(|| anyhow!("no such Material colour role: {name}"))
    }

    /// Panics only on a typo in this crate's own templates.
    pub fn expect(&self, name: &str) -> Color {
        self.get(name).unwrap_or_else(|err| panic!("{err}"))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&'static str, Color)> + '_ {
        self.order.iter().map(|name| (*name, self.values[name]))
    }
}

/// A 100-entry tonal ramp (tones 0..=99), as upstream exports them.
#[derive(Clone, Debug)]
pub struct Ramp(pub Vec<Color>);

impl Ramp {
    fn of(palette: &TonalPalette) -> Self {
        Self(
            (0..100)
                .map(|tone| Color::from_rgb(palette_tone(palette, tone)))
                .collect(),
        )
    }

    pub fn tone(&self, tone: usize) -> Color {
        self.0[tone.min(99)]
    }
}

#[derive(Clone, Debug)]
pub struct Palettes {
    pub primary: Ramp,
    pub secondary: Ramp,
    pub tertiary: Ramp,
    pub neutral: Ramp,
    pub neutral_variant: Ramp,
    pub error: Ramp,
}

impl Palettes {
    /// Resolve `neutral.99`-style names used by this crate's templates.
    pub fn ramp(&self, name: &str) -> Result<&Ramp> {
        Ok(match name {
            "primary" => &self.primary,
            "secondary" => &self.secondary,
            "tertiary" => &self.tertiary,
            "neutral" => &self.neutral,
            "neutralVariant" | "neutral_variant" => &self.neutral_variant,
            "error" => &self.error,
            other => return Err(anyhow!("no such tonal palette: {other}")),
        })
    }
}

/// One of KDE's semantic text colours (link, visited, negative, neutral,
/// positive), harmonised towards the seed colour.
#[derive(Clone, Copy, Debug)]
pub struct ExtraColor {
    pub color: Color,
    pub on_color: Color,
    pub container: Color,
    pub on_container: Color,
}

impl ExtraColor {
    pub fn role(&self, role: &str) -> Result<Color> {
        Ok(match role {
            "color" => self.color,
            "onColor" => self.on_color,
            "container" => self.container,
            "onContainer" => self.on_container,
            other => return Err(anyhow!("no such extra colour role: {other}")),
        })
    }
}

/// The five KDE text states, for one mode.
#[derive(Clone, Debug, Default)]
pub struct Extras(pub Vec<(&'static str, ExtraColor)>);

impl Extras {
    pub fn get(&self, name: &str) -> Result<ExtraColor> {
        self.0
            .iter()
            .find(|(candidate, _)| *candidate == name)
            .map(|(_, color)| *color)
            .ok_or_else(|| anyhow!("no such extra colour: {name}"))
    }
}

/// Breeze's semantic text colours, which upstream harmonises into every scheme.
pub const BASE_TEXT_STATES: [(&str, Color); 5] = [
    ("link", Color::new(0x29, 0x80, 0xb9)),
    ("visited", Color::new(0x9b, 0x59, 0xb6)),
    ("negative", Color::new(0xda, 0x44, 0x53)),
    ("neutral", Color::new(0xf6, 0x74, 0x00)),
    ("positive", Color::new(0x27, 0xae, 0x60)),
];

/// Everything derived from one seed colour.
#[derive(Clone)]
pub struct MaterialScheme {
    /// Scored seed candidates from the wallpaper, best first.
    pub best: Vec<Color>,
    pub seed_index: usize,
    pub seed: Color,
    pub variant: Variant,
    pub spec_version: SpecVersion,
    pub light: Roles,
    pub dark: Roles,
    pub light_extras: Extras,
    pub dark_extras: Extras,
    /// Tonal ramps, which are mode independent.
    pub palettes: Palettes,
}

impl MaterialScheme {
    pub fn roles(&self, dark: bool) -> &Roles {
        if dark {
            &self.dark
        } else {
            &self.light
        }
    }

    pub fn extras(&self, dark: bool) -> &Extras {
        if dark {
            &self.dark_extras
        } else {
            &self.light_extras
        }
    }
}

/// How the palette should be tweaked after the spec resolves it. All of these
/// are upstream config options.
#[derive(Clone)]
pub struct SchemeOptions {
    pub variant: Variant,
    pub spec_version: SpecVersion,
    pub contrast_level: f64,
    pub chroma_multiplier: f64,
    pub tone_multiplier: f64,
}

impl Default for SchemeOptions {
    fn default() -> Self {
        Self {
            variant: Variant::TonalSpot,
            spec_version: SpecVersion::Spec2025,
            contrast_level: 0.0,
            chroma_multiplier: 1.0,
            tone_multiplier: 1.0,
        }
    }
}

/// Upstream's `clip`: clamp, or fall back when the value is missing.
fn clip(value: f64, min: f64, max: f64) -> f64 {
    value.clamp(min, max)
}

fn build_scheme(seed: Hct, is_dark: bool, options: &SchemeOptions) -> DynamicScheme {
    let variant = &options.variant;
    let contrast = options.contrast_level;
    let platform = Platform::Phone;
    let spec = effective_spec_version(variant, options.spec_version);

    // The crate's `MaterialDynamicColors` always resolves against the 2021
    // spec, so the scheme is built by hand to let the 2025 spec work end to
    // end. Both palette tables are ported in this module: the crate's 2021
    // getters are `todo!()`, its per-variant `TonalPalette::by_variant` gets
    // vibrant's neutral-variant chroma wrong, and its 2025 getters inherit the
    // `get_piecewise_value` off-by-one.
    let palette = |kind: PaletteKind| match spec {
        SpecVersion::Spec2021 => palette_2021(kind, variant, seed),
        _ => palette_2025(kind, variant, seed, is_dark),
    };

    let mut scheme = DynamicScheme::new(
        seed,
        variant.clone(),
        is_dark,
        Some(contrast),
        palette(PaletteKind::Primary).expect("primary palette is defined for every variant"),
        palette(PaletteKind::Secondary).expect("secondary palette is defined for every variant"),
        palette(PaletteKind::Tertiary).expect("tertiary palette is defined for every variant"),
        palette(PaletteKind::Neutral).expect("neutral palette is defined for every variant"),
        palette(PaletteKind::NeutralVariant)
            .expect("neutral-variant palette is defined for every variant"),
        // MCU's fallback when the spec has no error palette for the variant.
        Some(palette(PaletteKind::Error).unwrap_or_else(|| hue_chroma(25.0, 84.0))),
    )
    .with_spec_version(spec);

    scheme.platform = platform;
    scheme
}

/// Resolve every role, applying the chroma and tone multipliers the way
/// upstream's `getColors` does — including the truncation of the tone, which
/// happens even at the default multiplier of 1.
fn resolve_roles(scheme: &DynamicScheme, options: &SchemeOptions) -> Roles {
    let spec = spec_delegate(scheme.spec_version);
    let chroma_multiplier = clip(options.chroma_multiplier, 0.0, 10.0);
    let tone_floor = if scheme.is_dark { 0.0 } else { 0.5 };
    let tone_multiplier = clip(options.tone_multiplier, tone_floor, 1.5);

    // See `NEUTRAL_PALETTE_ROLES`. The 2025 spec never reads the
    // neutral-variant palette itself, so aliasing it to the neutral palette for
    // those three roles reproduces MCU exactly. The roles that *do* want the
    // neutral-variant palette (`surfaceVariant`) fall through to the 2021
    // definition and so still see the unmodified scheme.
    let neutral_scheme = (scheme.spec_version != SpecVersion::Spec2021).then(|| {
        let mut fixed = scheme.clone();
        fixed.neutral_variant_palette = fixed.neutral_palette;

        fixed
    });

    let mut roles = Roles::default();

    for role in ROLES {
        // The `*Dim` roles first: they exist only in the 2025 spec, so they are
        // resolved the same way whatever version the scheme asks for.
        let color = if let Some(dim) = spec_2025_only_role(role.name) {
            Some(dim)
        } else if scheme.spec_version == SpecVersion::Spec2021 {
            role_override_2021(role.name).or_else(|| (role.get)(spec))
        } else {
            (role.get)(spec)
        };

        let Some(color) = color else {
            continue;
        };

        let scheme = match neutral_scheme.as_ref() {
            Some(fixed) if NEUTRAL_PALETTE_ROLES.contains(&role.name) => fixed,
            _ => scheme,
        };

        let mut hct = color.get_hct(scheme);

        if role.is_background {
            hct.set_tone((hct.get_tone() * tone_multiplier).trunc());
        }

        hct.set_chroma(hct.get_chroma() * chroma_multiplier);

        roles.order.push(role.name);
        roles.values.insert(role.name, Color::from_rgb(hct.into()));
    }

    roles
}

/// Upstream's `static_color`: harmonise `color` towards the seed, then read it
/// back out through the error roles, which gives a Material-consistent
/// container/on-container pair for an arbitrary colour.
fn static_color(scheme: &DynamicScheme, color: Color, harmonize: bool) -> ExtraColor {
    let source: Rgb = if harmonize {
        blend::harmonize(color.to_rgb(), scheme.source_color_hct.into())
    } else {
        color.to_rgb()
    };

    // Upstream mutates the scheme it was handed, which leaks the last custom
    // colour into the exported error palette. Work on a copy instead.
    let mut scheme = scheme.clone();
    scheme.error_palette = TonalPalette::from_hct(Hct::new(source));

    let spec = spec_delegate(scheme.spec_version);

    ExtraColor {
        color: Color::from_rgb(spec.error().get_rgb(&scheme)),
        on_color: Color::from_rgb(spec.on_error().get_rgb(&scheme)),
        container: Color::from_rgb(spec.error_container().get_rgb(&scheme)),
        on_container: Color::from_rgb(spec.on_error_container().get_rgb(&scheme)),
    }
}

fn extras_for(scheme: &DynamicScheme) -> Extras {
    Extras(
        BASE_TEXT_STATES
            .iter()
            .map(|(name, color)| (*name, static_color(scheme, *color, true)))
            .collect(),
    )
}

/// Build both modes from a seed colour.
pub fn from_seed(
    seed: Color,
    best: Vec<Color>,
    seed_index: usize,
    options: &SchemeOptions,
) -> MaterialScheme {
    let seed_hct = Hct::new(seed.to_rgb());

    let light = build_scheme(seed_hct, false, options);
    let dark = build_scheme(seed_hct, true, options);

    MaterialScheme {
        best,
        seed_index,
        seed,
        variant: options.variant.clone(),
        spec_version: effective_spec_version(&options.variant, options.spec_version),
        light: resolve_roles(&light, options),
        dark: resolve_roles(&dark, options),
        light_extras: extras_for(&light),
        dark_extras: extras_for(&dark),
        palettes: Palettes {
            primary: Ramp::of(&light.primary_palette),
            secondary: Ramp::of(&light.secondary_palette),
            tertiary: Ramp::of(&light.tertiary_palette),
            neutral: Ramp::of(&light.neutral_palette),
            neutral_variant: Ramp::of(&light.neutral_variant_palette),
            error: Ramp::of(&light.error_palette),
        },
    }
}

/// Score an image down to its most usable colours, best first. Matches
/// upstream: proportional resize to 128px wide with Lanczos, Celebi quantiser
/// with 128 buckets, then Material's scorer asking for seven colours.
pub fn seed_colors_from_image(path: impl AsRef<Path>) -> Result<Vec<Color>> {
    let path = path.as_ref();
    let image = image::open(path).with_context(|| format!("reading image {}", path.display()))?;

    let width = 128u32;
    let height = ((f64::from(image.height()) * f64::from(width)) / f64::from(image.width().max(1)))
        .round() as u32;
    let image = image
        .resize_exact(width, height.max(1), image::imageops::FilterType::Lanczos3)
        .to_rgb8();

    let pixels: Vec<Rgb> = image
        .pixels()
        .map(|pixel| Rgb::new(pixel[0], pixel[1], pixel[2]))
        .collect();

    let quantized = QuantizerCelebi::quantize(&pixels, 128);
    let ranked = Score::score(
        &quantized.color_to_count,
        // Seven, to fill the ANSI colour slots.
        Some(7),
        // Google Blue, upstream's fallback for images with no usable colour.
        Some(Rgb::new(66, 133, 244)),
        Some(true),
    );

    Ok(ranked.into_iter().map(Color::from_rgb).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variants_parse_from_every_spelling() {
        assert!(parse_variant("5").unwrap() == Variant::TonalSpot);
        assert!(parse_variant("tonal-spot").unwrap() == Variant::TonalSpot);
        assert!(parse_variant("scheme-tonal-spot").unwrap() == Variant::TonalSpot);
        assert!(parse_variant("fruit_salad").unwrap() == Variant::FruitSalad);
        assert!(parse_variant("9").is_err());
        assert!(parse_variant("nope").is_err());
        assert_eq!(variant_name(&Variant::FruitSalad), "fruit-salad");
    }

    #[test]
    fn resolves_all_roles_in_both_specs() {
        let seed: Color = "#5b7fbd".parse().unwrap();

        for spec in [SpecVersion::Spec2021, SpecVersion::Spec2025] {
            let options = SchemeOptions {
                spec_version: spec,
                ..SchemeOptions::default()
            };
            let scheme = from_seed(seed, vec![seed], 0, &options);

            // Including the four *Dim roles, which the 2021 spec inherits from
            // the 2025 one rather than dropping. See `spec_2025_only_role`.
            assert_eq!(scheme.dark.iter().count(), 59);
            assert!(scheme.dark.get("surfaceContainer").is_ok());
            assert!(scheme.light.get("primary").is_ok());
            assert!(scheme.light.get("primaryDim").is_ok());
            assert_eq!(scheme.palettes.neutral.0.len(), 100);
            assert!(scheme.dark_extras.get("negative").is_ok());
        }
    }

    /// Values taken from `materialyoucolor` 3.0.4, the library upstream
    /// kde-material-you-colors uses. Each one covers a place where
    /// `material-colors` disagrees with it; see the "Divergences" section.
    #[test]
    fn matches_the_python_reference() {
        let scheme = |seed: &str, variant: Variant, spec: SpecVersion, contrast: f64| {
            let seed: Color = seed.parse().unwrap();

            from_seed(
                seed,
                vec![seed],
                0,
                &SchemeOptions {
                    variant,
                    spec_version: spec,
                    contrast_level: contrast,
                    ..SchemeOptions::default()
                },
            )
        };

        // `get_piecewise_value`'s loop bound: the expressive neutral table's
        // last interval, which the crate never tests.
        let expressive = scheme("#9b59b6", Variant::Expressive, SpecVersion::Spec2025, 0.0);
        assert_eq!(expressive.palettes.neutral.tone(30).hex(), "#524157");

        // The 2021 neutral-variant chroma for vibrant (12, not 10).
        let vibrant = scheme("#5b7fbd", Variant::Vibrant, SpecVersion::Spec2021, 0.0);
        assert_eq!(vibrant.light.expect("outline").hex(), "#717785");

        // The 2021 `onSecondaryContainer` branch order.
        let tonal_spot = scheme("#5b7fbd", Variant::TonalSpot, SpecVersion::Spec2021, 0.0);
        assert_eq!(
            tonal_spot.light.expect("onSecondaryContainer").hex(),
            "#3e4759"
        );

        // The 2021 `secondaryContainer` monochrome tone (85, not 90).
        let monochrome = scheme("#5b7fbd", Variant::Monochrome, SpecVersion::Spec2021, 0.0);
        assert_eq!(
            monochrome.light.expect("secondaryContainer").hex(),
            "#d1d1d1"
        );

        // `*Dim` under a 2021 scheme: present, and contrasted against the 2021
        // `surfaceContainerHigh`.
        assert_eq!(tonal_spot.light.expect("primaryDim").hex(), "#325082");

        // The tone-99 yellow special case.
        let content = scheme("#f67400", Variant::Content, SpecVersion::Spec2021, 0.0);
        assert_eq!(content.palettes.tertiary.tone(99).hex(), "#fffde6");

        // The 2021 `onPrimary` contrast curve at reduced contrast.
        let reduced = scheme("#ffff00", Variant::TonalSpot, SpecVersion::Spec2021, -1.0);
        assert_eq!(reduced.dark.expect("onPrimary").hex(), "#2b2b00");
    }

    #[test]
    fn dark_surfaces_are_darker_than_light_ones() {
        let seed: Color = "#5b7fbd".parse().unwrap();
        let scheme = from_seed(seed, vec![seed], 0, &SchemeOptions::default());

        assert!(
            scheme.dark.expect("surface").luminance() < scheme.light.expect("surface").luminance(),
            "dark surface should be darker than the light one"
        );
    }
}
