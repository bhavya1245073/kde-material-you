//! Plasma / Qt colour schemes.
//!
//! Two things happen here. The `.colors` files go into
//! `$XDG_DATA_HOME/color-schemes`, exactly as upstream writes them, so Plasma's
//! own colour KCM lists them. Then the same colours are merged straight into
//! `kdeglobals`, which is what `plasma-apply-colorscheme` would have done — and
//! is the whole reason this port works on a machine with no Plasma session, where
//! Qt applications read `kdeglobals` and nothing else.
//!
//! One cosmetic deviation from upstream: the darker-titlebar copies write their
//! header background as `r,g,b` like every other colour in the file, where
//! upstream writes the pywal hex string. KConfig accepts both spellings.

use std::fs;

use anyhow::Result;
use serde_json::{json, Map, Value};

use super::{IfMissing, Sink, TargetOptions};
use crate::color::Color;
use crate::ini::Ini;
use crate::paths::{self, Paths};
use crate::reload::Changes;
use crate::scheme::{spec_version_name, variant_name, MaterialScheme, BASE_TEXT_STATES};
use crate::theme::Theme;

/// Write both modes: the scheme, the copy `plasma-apply-colorscheme` needs to be
/// able to switch away from, and the two darker-titlebar variants the KWin rule
/// alternates between.
pub fn write_schemes(theme: &Theme, paths: &Paths, sink: &mut Sink) -> Result<()> {
    for dark in [false, true] {
        let text = theme.plasma_scheme(dark)?;

        sink.write(paths.plasma_scheme(dark, ""), &text)?;
        sink.write(paths.plasma_scheme(dark, "2"), &text)?;

        let label = if dark { "Dark" } else { "Light" };
        let header = theme.pywal(dark).background.rgb_triplet();
        let mut scheme = Ini::parse(&text);

        scheme.set("Colors:Header][Inactive", "BackgroundNormal", &header);
        scheme.set("Colors:Header", "BackgroundNormal", &header);

        for suffix in ["", "2"] {
            scheme.set(
                "General",
                "Name",
                format!("Material You {label} (darker titlebar{suffix})"),
            );

            sink.write(
                paths.plasma_scheme(dark, &format!("_darker_titlebar{suffix}")),
                &scheme.to_text(),
            )?;
        }
    }

    Ok(())
}

/// Merge the mode being applied into `kdeglobals`, and report which groups and
/// keys changed so the session can be told precisely what to re-read.
pub fn merge_kdeglobals(
    theme: &Theme,
    paths: &Paths,
    dark: bool,
    sink: &mut Sink,
) -> Result<Changes> {
    let text = theme.plasma_scheme(dark)?;
    let scheme = Ini::parse(&text);
    let hash = sha1_smol::Sha1::from(text.as_bytes()).digest().to_string();
    let mut changes: Changes = Vec::new();

    sink.edit(
        "kdeglobals",
        paths.kdeglobals(),
        IfMissing::Create,
        |globals| {
            for (group, pairs) in scheme.groups() {
                let wanted = group.starts_with("Colors:")
                    || group.starts_with("ColorEffects:")
                    || group == "WM";

                if !wanted {
                    continue;
                }

                globals.set_all(group, pairs.iter().map(|(key, value)| (*key, *value)));
                changes.push((
                    notify_group(group),
                    pairs.keys().map(|key| (*key).to_string()).collect(),
                ));
            }

            // ColorSchemeHash first: it is the one key guaranteed to change when
            // the colours do, which the notification fallback relies on.
            let mut general = vec!["ColorSchemeHash".to_string()];

            globals.set("General", "ColorSchemeHash", hash.as_str());

            for key in ["ColorScheme", "shadeSortColumn"] {
                if let Some(value) = scheme.get("General", key) {
                    globals.set("General", key, value.to_string());
                    general.push(key.to_string());
                }
            }

            // An explicit accent colour overrides the scheme's own colours in
            // Plasma 6, which would undo half of what we just wrote.
            if globals.remove("General", "AccentColor") {
                general.push("AccentColor".to_string());
            }

            changes.insert(0, ("General".to_string(), general));

            let mut kde = Vec::new();

            for key in ["contrast", "frameContrast"] {
                if let Some(value) = scheme.get("KDE", key) {
                    globals.set("KDE", key, value.to_string());
                    kde.push(key.to_string());
                }
            }

            if !kde.is_empty() {
                changes.push(("KDE".to_string(), kde));
            }

            Ok(true)
        },
    )?;

    Ok(changes)
}

/// The whole generated theme as JSON, for anything that wants to read the
/// colours back: Quickshell, scripts, the settings GUI.
pub fn write_colors_json(
    theme: &Theme,
    paths: &Paths,
    dark: bool,
    options: &TargetOptions,
    sink: &mut Sink,
) -> Result<()> {
    let text = serde_json::to_string_pretty(&colors_json(theme, dark, options))? + "\n";

    sink.write(paths.colors_json(), &text)?;

    // Upstream's consumers look in $TMPDIR; keep them working.
    if let Some(legacy) = paths.legacy_colors_json() {
        sink.write(legacy, &text)?;
    }

    Ok(())
}

/// The generated theme as JSON, the same document that is written to
/// `colors.json`.
pub fn colors_json(theme: &Theme, dark: bool, options: &TargetOptions) -> Value {
    let scheme = theme.scheme();
    let wallpaper = &theme.options().wallpaper;
    let is_color = wallpaper.parse::<Color>().is_ok();

    json!({
        "best": scheme.best.iter().map(|color| color.hex()).collect::<Vec<_>>(),
        "seed": {
            "index": scheme.seed_index,
            "color": scheme.seed.hex(),
        },
        "schemes": {
            "light": roles_json(scheme, false),
            "dark": roles_json(scheme, true),
        },
        "palettes": palettes_json(scheme),
        "custom": extras_json(scheme),
        "pywal": {
            "light": theme.pywal(false).to_json(wallpaper),
            "dark": theme.pywal(true).to_json(wallpaper),
        },
        "wallpaper": {
            "type": if is_color { "color" } else { "image" },
            "data": wallpaper,
        },
        // Upstream calls this "light"; "dark" is here because every other API in
        // this crate is expressed that way round.
        "light": !dark,
        "dark": dark,
        "config": {
            "scheme_variant": variant_name(&scheme.variant),
            "spec_version": spec_version_name(scheme.spec_version),
            "frame_contrast": theme.options().frame_contrast,
            "toolbar_opacity": theme.options().toolbar_opacity,
            "toolbar_opacity_dark": theme.options().toolbar_opacity_dark,
            "konsole_opacity": options.konsole_opacity,
            "konsole_opacity_dark": options.konsole_opacity_dark,
        },
    })
}

fn roles_json(scheme: &MaterialScheme, dark: bool) -> Value {
    let mut out = Map::new();

    for (name, color) in scheme.roles(dark).iter() {
        out.insert(name.to_string(), Value::String(color.hex()));
    }

    Value::Object(out)
}

fn palettes_json(scheme: &MaterialScheme) -> Value {
    let ramp = |name: &str| -> Value {
        let tones = scheme
            .palettes
            .ramp(name)
            .expect("palette name from this crate")
            .0
            .iter()
            .map(|color| Value::String(color.hex()))
            .collect::<Vec<_>>();

        Value::Array(tones)
    };

    json!({
        "primary": ramp("primary"),
        "secondary": ramp("secondary"),
        "tertiary": ramp("tertiary"),
        "neutral": ramp("neutral"),
        "neutralVariant": ramp("neutralVariant"),
        "error": ramp("error"),
    })
}

fn extras_json(scheme: &MaterialScheme) -> Value {
    let mut out = Map::new();

    for (name, base) in BASE_TEXT_STATES {
        let one = |dark: bool| -> Value {
            let extra = scheme
                .extras(dark)
                .get(name)
                .expect("extra name from this crate");

            json!({
                "color": extra.color.hex(),
                "onColor": extra.on_color.hex(),
                "container": extra.container.hex(),
                "onContainer": extra.on_container.hex(),
            })
        };

        out.insert(
            name.to_string(),
            json!({
                "source": scheme.seed.hex(),
                "value": base.hex(),
                "light": one(false),
                "dark": one(true),
            }),
        );
    }

    Value::Object(out)
}

/// Which mode is applied right now, from `kdeglobals`: by scheme name, and
/// failing that by comparing the stored hash against the generated files.
pub fn current_mode(paths: &Paths) -> Option<bool> {
    let globals = Ini::load(paths.kdeglobals()).ok()?;

    if let Some(name) = globals.get("General", "ColorScheme") {
        if name.contains(paths::LIGHT_SCHEME) {
            return Some(false);
        }

        if name.contains(paths::DARK_SCHEME) {
            return Some(true);
        }
    }

    let hash = globals.get("General", "ColorSchemeHash")?;

    [true, false].into_iter().find(|dark| {
        fs::read(paths.plasma_scheme(*dark, ""))
            .map(|bytes| sha1_smol::Sha1::from(&bytes).digest().to_string() == hash)
            .unwrap_or(false)
    })
}

/// KConfig identifies nested groups with an ASCII group separator, not with
/// KDE's `][` file spelling.
fn notify_group(group: &str) -> String {
    group.replace("][", "\u{1d}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_groups_use_the_kconfig_separator() {
        assert_eq!(
            notify_group("Colors:Header][Inactive"),
            "Colors:Header\u{1d}Inactive"
        );
        assert_eq!(notify_group("General"), "General");
    }
}
