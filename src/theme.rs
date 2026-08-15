//! Turns a [`MaterialScheme`] into theme *data*: the 24-colour terminal
//! palette, the Plasma `.colors` documents, the KSyntaxHighlighting themes and
//! the window-button colours.
//!
//! Everything here is pure — no file is read or written, no process is spawned.
//! That lives in [`crate::targets`]. Keeping the two apart is what makes the
//! rendering testable against upstream's Python without touching a real
//! `$HOME`.
//!
//! The Plasma and KSyntax documents come from the templates in
//! `src/templates/`, which are upstream's dictionaries dumped verbatim with
//! every computed value replaced by an `@placeholder@`. A placeholder is one of
//!
//! * a Material role name, e.g. `@surfaceContainerHigh@`;
//! * `@tones_<palette>_<tone>@`, e.g. `@tones_secondary_35@`;
//! * `@extra_<name>_<role>@`, e.g. `@extra_negative_onColor@`;
//! * `@pywal0@`, the terminal background for that mode;
//! * `@frame_contrast@`, `@wm_active_background@`, `@wm_inactive_background@`.
//!
//! An unknown placeholder is a hard error, so a typo in a template fails the
//! test suite instead of quietly writing the literal text into a user's config.
//!
//! Two deliberate deviations from upstream, both in the terminal palette:
//!
//! * The light scheme's `cursor` uses the *light* `onSurface`. Upstream reads
//!   `colors_dark["onSurface"]` for both modes, which puts a near-white cursor
//!   on a near-white background.
//! * `palettes.error` is never consulted here (upstream assigns it and then
//!   never uses it), so this port's fixed error palette cannot change a theme.

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

use crate::color::{blend_to_contrast, sort_by_luminance, Color};
use crate::scheme::MaterialScheme;

const PLASMA_LIGHT: &str = include_str!("templates/plasma-light.colors.in");
const PLASMA_DARK: &str = include_str!("templates/plasma-dark.colors.in");
const KSYNTAX_LIGHT: &str = include_str!("templates/ksyntax-light.theme.in");
const KSYNTAX_DARK: &str = include_str!("templates/ksyntax-dark.theme.in");

/// Fixed hues upstream uses for the window buttons that have no Material role.
const KEEP_ABOVE: Color = Color::new(0x11, 0x8c, 0xff);
const KEEP_BELOW: Color = Color::new(0x5d, 0x00, 0xb9);
const ON_ALL_DESKTOPS: Color = Color::new(0x00, 0xb9, 0xb9);
const SHADE: Color = Color::new(0xb9, 0x00, 0xb6);

/// Everything about a theme that is not derived from the seed colour.
#[derive(Clone, Debug)]
pub struct ThemeOptions {
    /// Recorded in the exported JSON as pywal's `wallpaper` field; the image
    /// path, or the literal colour when there is no image.
    pub wallpaper: String,
    /// Percentages, 0..=100.
    pub toolbar_opacity: f64,
    pub toolbar_opacity_dark: f64,
    pub frame_contrast: f64,
    /// Replaces the colours picked from the wallpaper. Upstream requires at
    /// least seven and leaves them unsorted, so the terminal palette follows
    /// the order given here.
    pub custom_colors: Option<Vec<Color>>,
}

impl Default for ThemeOptions {
    fn default() -> Self {
        Self {
            wallpaper: String::new(),
            toolbar_opacity: 100.0,
            toolbar_opacity_dark: 100.0,
            frame_contrast: 0.2,
            custom_colors: None,
        }
    }
}

/// A 24-colour terminal palette plus pywal's "special" colours.
///
/// `colors` is laid out the way pywal numbers it: 0..8 normal, 8..16 intense
/// (the bold ANSI colours), 16..24 faint.
#[derive(Clone, Debug)]
pub struct PywalScheme {
    pub background: Color,
    pub background_intense: Color,
    pub background_faint: Color,
    pub foreground: Color,
    pub foreground_intense: Color,
    pub foreground_faint: Color,
    pub cursor: Color,
    pub colors: [Color; 24],
}

impl PywalScheme {
    pub fn normal(&self) -> &[Color] {
        &self.colors[0..8]
    }

    pub fn intense(&self) -> &[Color] {
        &self.colors[8..16]
    }

    pub fn faint(&self) -> &[Color] {
        &self.colors[16..24]
    }

    /// pywal's `colors.json`, as upstream writes it.
    pub fn to_json(&self, wallpaper: &str) -> Value {
        let mut colors = serde_json::Map::new();

        for (index, color) in self.colors.iter().enumerate() {
            colors.insert(format!("color{index}"), Value::String(color.hex()));
        }

        json!({
            "wallpaper": wallpaper,
            "checksum": "",
            "alpha": "100",
            "special": {
                "background": self.background.hex(),
                "backgroundIntense": self.background_intense.hex(),
                "backgroundFaint": self.background_faint.hex(),
                "foreground": self.foreground.hex(),
                "foregroundIntense": self.foreground_intense.hex(),
                "foregroundFaint": self.foreground_faint.hex(),
                "cursor": self.cursor.hex(),
            },
            "colors": Value::Object(colors),
        })
    }
}

/// The window-decoration button colours, for Sierra Breeze Enhanced and Breeze.
#[derive(Clone, Copy, Debug)]
pub struct TitlebarButtons {
    pub close: Color,
    pub minimize: Color,
    pub maximize: Color,
    pub keep_above: Color,
    pub keep_below: Color,
    pub on_all_desktops: Color,
    pub shade: Color,
    /// One colour for every button in an inactive window.
    pub inactive: Color,
}

impl TitlebarButtons {
    /// The active buttons paired with the Breeze `[Windeco]` key they belong
    /// to, in upstream's order.
    pub fn active_pairs(&self) -> [(&'static str, Color); 7] {
        [
            ("Close", self.close),
            ("Maximize", self.maximize),
            ("Minimize", self.minimize),
            ("KeepAbove", self.keep_above),
            ("KeepBelow", self.keep_below),
            ("OnAllDesktops", self.on_all_desktops),
            ("Shade", self.shade),
        ]
    }
}

pub struct Theme {
    scheme: MaterialScheme,
    options: ThemeOptions,
    light: PywalScheme,
    dark: PywalScheme,
}

impl Theme {
    pub fn new(scheme: MaterialScheme, options: ThemeOptions) -> Result<Self> {
        let best = match &options.custom_colors {
            Some(colors) => colors.clone(),
            None => scheme.best.clone(),
        };

        let sorted = options.custom_colors.is_none();

        Ok(Self {
            light: pywal_scheme(&scheme, &best, sorted, false)?,
            dark: pywal_scheme(&scheme, &best, sorted, true)?,
            scheme,
            options,
        })
    }

    pub fn scheme(&self) -> &MaterialScheme {
        &self.scheme
    }

    pub fn options(&self) -> &ThemeOptions {
        &self.options
    }

    pub fn pywal(&self, dark: bool) -> &PywalScheme {
        if dark {
            &self.dark
        } else {
            &self.light
        }
    }

    pub fn toolbar_opacity(&self, dark: bool) -> f64 {
        if dark {
            self.options.toolbar_opacity_dark
        } else {
            self.options.toolbar_opacity
        }
    }

    /// The rendered Plasma colour scheme, ready to write to
    /// `~/.local/share/color-schemes/MaterialYou{Light,Dark}.colors`.
    pub fn plasma_scheme(&self, dark: bool) -> Result<String> {
        self.render(if dark { PLASMA_DARK } else { PLASMA_LIGHT }, dark)
            .with_context(|| format!("rendering the {} Plasma colour scheme", mode_name(dark)))
    }

    /// The rendered KSyntaxHighlighting theme (a JSON document).
    pub fn ksyntax_theme(&self, dark: bool) -> Result<String> {
        self.render(if dark { KSYNTAX_DARK } else { KSYNTAX_LIGHT }, dark)
            .with_context(|| format!("rendering the {} syntax theme", mode_name(dark)))
    }

    pub fn titlebar_buttons(&self, dark: bool) -> TitlebarButtons {
        let roles = self.scheme.roles(dark);
        let primary = &self.scheme.palettes.primary;

        let active = roles.expect("onBackground");
        let inactive = roles
            .expect("surfaceContainerHighest")
            .blend(roles.expect("secondary"), 0.32);

        // Dark blends the fixed hue *into* the foreground; light blends the
        // foreground into the hue, by much less. Upstream's asymmetry.
        if dark {
            TitlebarButtons {
                close: active.blend(primary.tone(80), 0.7),
                minimize: active.blend(primary.tone(70), 0.7),
                maximize: active.blend(primary.tone(70), 0.7),
                keep_above: active.blend(KEEP_ABOVE, 0.7),
                keep_below: active.blend(KEEP_BELOW, 0.7),
                on_all_desktops: active.blend(ON_ALL_DESKTOPS, 0.7),
                shade: active.blend(SHADE, 0.7),
                inactive,
            }
        } else {
            TitlebarButtons {
                close: primary.tone(50).blend(active, 0.05),
                minimize: primary.tone(60).blend(active, 0.05),
                maximize: primary.tone(70).blend(active, 0.05),
                keep_above: KEEP_ABOVE.blend(active, 0.05),
                keep_below: KEEP_BELOW.blend(active, 0.05),
                on_all_desktops: ON_ALL_DESKTOPS.blend(active, 0.05),
                shade: SHADE.blend(active, 0.05),
                inactive,
            }
        }
    }

    fn render(&self, template: &str, dark: bool) -> Result<String> {
        render(template, |name| self.placeholder(dark, name))
    }

    /// Resolve one template placeholder. Public so the CLI can print a single
    /// value and so tests can enumerate them.
    pub fn placeholder(&self, dark: bool, name: &str) -> Result<String> {
        let roles = self.scheme.roles(dark);

        if let Some(rest) = name.strip_prefix("extra_") {
            let (color, role) = rest
                .rsplit_once('_')
                .ok_or_else(|| anyhow!("expected extra_<name>_<role>"))?;

            return Ok(self.scheme.extras(dark).get(color)?.role(role)?.hex());
        }

        if let Some(rest) = name.strip_prefix("tones_") {
            let (palette, tone) = rest
                .rsplit_once('_')
                .ok_or_else(|| anyhow!("expected tones_<palette>_<tone>"))?;

            let tone: usize = tone.parse().with_context(|| format!("bad tone {tone:?}"))?;

            if tone > 99 {
                bail!("tone {tone} is out of range (0..=99)");
            }

            return Ok(self.scheme.palettes.ramp(palette)?.tone(tone).hex());
        }

        match name {
            "pywal0" => Ok(self.pywal(dark).background.hex()),
            // Python's `str(float)` and Rust's `{:?}` agree: 0.2, 1.0, 0.0.
            "frame_contrast" => Ok(format!("{:?}", self.options.frame_contrast)),
            "wm_active_background" => Ok(roles
                .expect("surfaceContainerHighest")
                .hex_with_opacity(self.toolbar_opacity(dark))),
            "wm_inactive_background" => Ok(roles
                .expect("secondaryContainer")
                .hex_with_opacity(self.toolbar_opacity(dark))),
            role => Ok(roles.get(role)?.hex()),
        }
    }
}

/// `MaterialYouLight` / `MaterialYouDark`: the scheme name Plasma keys off, and
/// the stem of every file this port writes for it.
pub const fn color_scheme_name(dark: bool) -> &'static str {
    if dark {
        "MaterialYouDark"
    } else {
        "MaterialYouLight"
    }
}

const fn mode_name(dark: bool) -> &'static str {
    if dark {
        "dark"
    } else {
        "light"
    }
}

/// Substitute every `@placeholder@` in `template`.
///
/// An `@` that does not open a placeholder is emitted verbatim, which is what
/// keeps the e-mail addresses in the KSyntax copyright headers intact.
fn render(template: &str, lookup: impl Fn(&str) -> Result<String>) -> Result<String> {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;

    while let Some(start) = rest.find('@') {
        out.push_str(&rest[..start]);

        let after = &rest[start + 1..];

        match after.split_once('@') {
            Some((name, tail)) if is_placeholder(name) => {
                out.push_str(
                    &lookup(name).with_context(|| format!("template placeholder @{name}@"))?,
                );

                rest = tail;
            }
            _ => {
                out.push('@');

                rest = after;
            }
        }
    }

    out.push_str(rest);

    Ok(out)
}

fn is_placeholder(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

/// Upstream's terminal-palette pipeline, kept step for step.
///
/// Seven accent colours are collected: the wallpaper's own colours first, then
/// alternating primary/tertiary tones climbing from 50 in steps of 8. Each is
/// pushed towards a fixed contrast against the background, the last seven are
/// sorted by luminance, and the three bands (normal, intense, faint) blend them
/// back towards the foreground by 0.95, 0.82 and 0.7.
fn pywal_scheme(
    scheme: &MaterialScheme,
    best: &[Color],
    sorted: bool,
    dark: bool,
) -> Result<PywalScheme> {
    let roles = scheme.roles(dark);
    let palettes = &scheme.palettes;

    let background = roles.expect("surface");
    let accent = palettes.secondary.tone(if dark { 90 } else { 25 });
    let lighten_towards = palettes.neutral.tone(99);
    let blend_base = palettes.neutral.tone(if dark { 99 } else { 1 });

    let mut normal = vec![background];
    let mut intense = vec![background.blend(accent, 0.8)];
    let mut faint = vec![background.blend(accent, 0.7)];

    // Dark wants light accents on a dark background (contrast measured with the
    // candidate as the lighter colour); light wants the opposite, against a
    // lower target.
    let contrasted = |color: Color| {
        if dark {
            blend_to_contrast(color, background, lighten_towards, 2.5, 0.01, true)
        } else {
            blend_to_contrast(
                color,
                background,
                palettes.neutral.tone(10),
                2.0,
                0.01,
                false,
            )
        }
    };

    // Wallpaper colours are lifted out of the shadows in both modes; the light
    // mode saturates them first. Palette tones get only the saturation bump.
    let from_wallpaper = |color: Color| {
        if dark {
            color.lighten_to(0.2, lighten_towards)
        } else {
            color.with_saturation(1.0).lighten_to(0.2, lighten_towards)
        }
    };

    let from_palette = |color: Color| {
        if dark {
            color.lighten_to(0.2, lighten_towards)
        } else {
            color.with_saturation(1.0)
        }
    };

    let mut tone = 50;

    for index in 0..7 {
        if normal.len() > 7 {
            break;
        }

        if index < best.len() {
            normal.push(contrasted(from_wallpaper(best[index])));

            continue;
        }

        if normal.len() <= 7 {
            normal.push(contrasted(from_palette(palettes.primary.tone(tone))));
        }

        if normal.len() <= 7 {
            normal.push(contrasted(from_palette(palettes.tertiary.tone(tone))));
        }

        if tone < 91 {
            tone += 8;
        }
    }

    let accents = {
        let tail = &normal[normal.len().saturating_sub(7)..];

        if sorted {
            sort_by_luminance(tail)
        } else {
            tail.to_vec()
        }
    };

    normal.truncate(1);

    for accent in accents {
        normal.push(blend_base.blend(accent, 0.95));
        intense.push(blend_base.blend(accent, 0.82));
        faint.push(background.blend(accent, 0.7));
    }

    let bands: Vec<Color> = normal.into_iter().chain(intense).chain(faint).collect();

    let primary = roles.expect("primary");
    let dim = palettes.neutral.tone(8);

    Ok(PywalScheme {
        background,
        // A 0.0 blend is just `dim`; upstream keeps the call, so the intent
        // (background tinted by primary) stays visible.
        background_intense: dim.blend(primary, 0.0),
        background_faint: dim.blend(primary, 0.35),
        foreground: background.blend(accent, 0.98),
        foreground_intense: accent,
        foreground_faint: background.blend(accent, 0.88),
        cursor: roles.expect("onSurface"),
        colors: bands.try_into().map_err(|bands: Vec<Color>| {
            anyhow!("built {} terminal colours, expected 24", bands.len())
        })?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::ini::Ini;
    use crate::scheme::{self, SchemeOptions};

    fn theme(seed: &str) -> Theme {
        let seed: Color = seed.parse().unwrap();
        let scheme = scheme::from_seed(seed, vec![seed], 0, &SchemeOptions::default());

        Theme::new(scheme, ThemeOptions::default()).unwrap()
    }

    #[test]
    fn renders_every_placeholder_in_both_modes() {
        let theme = theme("#5b7fbd");

        for dark in [false, true] {
            let plasma = theme.plasma_scheme(dark).unwrap();

            assert!(!plasma.contains('@'), "unsubstituted placeholder: {plasma}");

            let ini = Ini::parse(&plasma);

            assert_eq!(
                ini.get("General", "ColorScheme"),
                Some(color_scheme_name(dark))
            );
            assert_eq!(ini.get("KDE", "frameContrast"), Some("0.2"));
            assert!(ini
                .get("Colors:Window", "BackgroundNormal")
                .unwrap()
                .starts_with('#'));
            // Opacity 100 -> fully opaque `#aarrggbb`.
            assert!(ini
                .get("WM", "activeBackground")
                .unwrap()
                .starts_with("#ff"));

            let syntax = theme.ksyntax_theme(dark).unwrap();
            let parsed: Value = serde_json::from_str(&syntax).unwrap();

            assert_eq!(
                parsed["metadata"]["name"],
                json!(if dark {
                    "Material You Dark"
                } else {
                    "Material You Light"
                })
            );
            assert_eq!(
                parsed["editor-colors"]["BackgroundColor"],
                json!(theme.pywal(dark).background.hex())
            );
            // The copyright header's e-mail addresses must survive the renderer.
            assert!(syntax.contains("vkrause@kde.org"));
        }
    }

    #[test]
    fn unknown_placeholders_are_errors_and_stray_at_signs_are_not() {
        let theme = theme("#5b7fbd");

        assert!(theme.placeholder(false, "surfaceNope").is_err());
        assert!(theme.placeholder(false, "tones_primary_100").is_err());
        assert!(theme.placeholder(false, "tones_nope_50").is_err());
        assert!(theme.placeholder(false, "extra_nope_color").is_err());
        assert!(theme.placeholder(false, "extra_link_nope").is_err());

        assert_eq!(
            render("a@b.c @primary@ x@", |_| Ok("V".to_string())).unwrap(),
            "a@b.c V x@"
        );
        assert!(render("@nope@", |_| Err(anyhow!("no"))).is_err());
    }

    /// Skipped under `upstream-gamma-bug`: that feature deliberately restores a
    /// broken transfer function, under which a blend is no longer colour-exact.
    #[cfg(not(feature = "upstream-gamma-bug"))]
    #[test]
    fn terminal_palette_follows_upstreams_pipeline() {
        let theme = theme("#5b7fbd");

        for dark in [false, true] {
            let pywal = theme.pywal(dark);

            assert_eq!(
                pywal.colors[0],
                theme.scheme().roles(dark).expect("surface")
            );
            assert_eq!(pywal.normal().len(), 8);
            assert_eq!(
                pywal.foreground_intense,
                theme
                    .scheme()
                    .palettes
                    .secondary
                    .tone(if dark { 90 } else { 25 })
            );

            // Sorted by luminance, so the accents climb.
            let luminances: Vec<f64> = pywal.normal()[1..].iter().map(|c| c.luminance()).collect();

            assert!(luminances.windows(2).all(|pair| pair[0] <= pair[1]));

            assert_eq!(
                pywal.to_json("wp.png")["colors"]["color23"],
                json!(pywal.colors[23].hex())
            );
        }

        // Custom colours are used in the order given, not sorted.
        let seed: Color = "#5b7fbd".parse().unwrap();
        let custom: Vec<Color> = [
            "#ff0000", "#00ff00", "#0000ff", "#ffff00", "#ff00ff", "#00ffff", "#888888",
        ]
        .iter()
        .map(|hex| hex.parse().unwrap())
        .collect();

        let scheme = scheme::from_seed(seed, vec![seed], 0, &SchemeOptions::default());
        let custom_theme = Theme::new(
            scheme,
            ThemeOptions {
                custom_colors: Some(custom.clone()),
                ..ThemeOptions::default()
            },
        )
        .unwrap();

        let normal = custom_theme.pywal(true).normal();
        let reddish = normal[1];

        assert!(
            reddish.r > reddish.g && reddish.r > reddish.b,
            "{}",
            reddish.hex()
        );
    }

    #[test]
    fn titlebar_buttons_differ_per_mode() {
        let theme = theme("#5b7fbd");

        let dark = theme.titlebar_buttons(true);
        let light = theme.titlebar_buttons(false);

        assert_eq!(dark.minimize, dark.maximize);
        assert_ne!(light.minimize, light.maximize);
        assert_ne!(dark.close, light.close);
        assert_eq!(dark.active_pairs().len(), 7);
    }

    /// Pinned output for one configuration.
    ///
    /// These are this port's values, not upstream's: they include the sRGB
    /// transfer fix, which shifts every blend by up to two 8-bit steps. The
    /// equivalence to upstream is checked separately, by building with
    /// `--features upstream-gamma-bug` and diffing against
    /// `kde_material_you_colors.schemeconfigs.ThemeConfig` (128 configurations,
    /// 72 576 values, exact apart from the three deviations below).
    #[cfg(not(feature = "upstream-gamma-bug"))]
    #[test]
    fn matches_the_pinned_reference() {
        let seed: Color = "#5b7fbd".parse().unwrap();
        let scheme = scheme::from_seed(seed, vec![seed], 0, &SchemeOptions::default());
        let theme = Theme::new(
            scheme,
            ThemeOptions {
                toolbar_opacity: 90.0,
                toolbar_opacity_dark: 80.0,
                ..ThemeOptions::default()
            },
        )
        .unwrap();

        let dark = theme.pywal(true);

        assert_eq!(dark.background.hex(), "#0d0e12");
        assert_eq!(dark.foreground.hex(), "#d5ddf4");
        assert_eq!(dark.colors[1].hex(), "#8fa7d4");
        assert_eq!(dark.colors[8].hex(), "#abb2c5");
        assert_eq!(dark.colors[23].hex(), "#76829a");

        assert_eq!(theme.pywal(false).colors[1].hex(), "#311083");

        // Deviation: upstream uses the dark scheme's `onSurface` in both modes,
        // so its light cursor is #e3e5ef on a #fdfbff background.
        assert_eq!(theme.pywal(false).cursor.hex(), "#2f323a");
        assert_eq!(theme.pywal(true).cursor.hex(), "#e3e5ef");

        assert_eq!(
            theme.titlebar_buttons(true).close.rgb_triplet(),
            "190,208,246"
        );
        assert_eq!(
            theme.titlebar_buttons(true).inactive.rgb_triplet(),
            "79,84,95"
        );
        assert_eq!(
            theme.titlebar_buttons(false).close.rgb_triplet(),
            "93,115,158"
        );

        // Toolbar opacity reaches `[WM]` as the alpha byte: 80% -> 0xcc.
        let plasma = Ini::parse(&theme.plasma_scheme(true).unwrap());

        assert_eq!(plasma.get("WM", "activeBackground"), Some("#cc22262d"));
        assert_eq!(plasma.get("WM", "inactiveBackground"), Some("#cc333c4d"));

        let plasma = Ini::parse(&theme.plasma_scheme(false).unwrap());

        assert_eq!(plasma.get("WM", "activeBackground"), Some("#e6dddfe9"));

        // Deviation: the light syntax theme reads the light extras. Upstream
        // reads the dark ones, giving #470020 on a white editor background.
        let syntax: Value = serde_json::from_str(&theme.ksyntax_theme(false).unwrap()).unwrap();

        assert_eq!(syntax["editor-colors"]["MarkError"], json!("#fff7f7"));
        assert_eq!(syntax["editor-colors"]["MarkWarning"], json!("#fff7f5"));
    }
}
