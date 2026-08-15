//! Konsole colour scheme and profiles.
//!
//! Konsole re-reads a colour scheme only when the profile changes, so upstream's
//! trick is kept: two identical schemes and a child profile that differs from the
//! real one in nothing but its scheme name. Switching a session between the two
//! repaints it without changing its font, keybindings or anything else.

use anyhow::Result;

use super::{IfMissing, Sink, TargetOptions};
use crate::ini::{write_atomic, Ini};
use crate::paths::{
    Paths, KONSOLE_FALLBACK_PROFILE, KONSOLE_SCHEME, KONSOLE_SCHEME_ALT, KONSOLE_TEMP_PROFILE,
};
use crate::reload::Reloader;
use crate::theme::Theme;
use crate::{debug_at, info_at};

/// The colour scheme, its mirror copy, the profile they belong to, and the
/// throwaway profile used to force a repaint.
pub fn write_scheme(
    theme: &Theme,
    paths: &Paths,
    dark: bool,
    options: &TargetOptions,
    sink: &mut Sink,
) -> Result<()> {
    let colors = theme.pywal(dark);
    let opacity = if dark {
        options.konsole_opacity_dark
    } else {
        options.konsole_opacity
    }
    .clamp(0.0, 100.0)
        / 100.0;

    // Keep whatever else the user has in there; only the colours are ours.
    let mut scheme = Ini::load(paths.konsole_scheme(KONSOLE_SCHEME))?;

    scheme.set("Background", "Color", colors.background.rgb_triplet());
    scheme.set(
        "BackgroundIntense",
        "Color",
        colors.background_intense.rgb_triplet(),
    );
    scheme.set(
        "BackgroundFaint",
        "Color",
        colors.background_faint.rgb_triplet(),
    );

    for index in 0..8 {
        scheme.set(
            &format!("Color{index}"),
            "Color",
            colors.normal()[index].rgb_triplet(),
        );
        scheme.set(
            &format!("Color{index}Intense"),
            "Color",
            colors.intense()[index].rgb_triplet(),
        );
        scheme.set(
            &format!("Color{index}Faint"),
            "Color",
            colors.faint()[index].rgb_triplet(),
        );
    }

    scheme.set("Foreground", "Color", colors.foreground.rgb_triplet());
    scheme.set(
        "ForegroundIntense",
        "Color",
        colors.foreground_intense.rgb_triplet(),
    );
    scheme.set(
        "ForegroundFaint",
        "Color",
        colors.foreground_faint.rgb_triplet(),
    );

    // Python writes floats as `1.0`; Konsole parses either spelling, and matching
    // upstream keeps a hand-edited file diff-clean.
    scheme.set("General", "Opacity", format!("{opacity:?}"));
    scheme.set("General", "Blur", options.konsole_blur.to_string());
    scheme.set("General", "Description", KONSOLE_SCHEME);

    sink.write(paths.konsole_scheme(KONSOLE_SCHEME), &scheme.to_text())?;

    scheme.set("General", "Description", KONSOLE_SCHEME_ALT);

    sink.write(paths.konsole_scheme(KONSOLE_SCHEME_ALT), &scheme.to_text())?;

    write_profiles(paths, options, sink)?;

    Ok(())
}

/// Point a profile at the generated scheme, creating it and the `konsolerc`
/// entry when Konsole has never been run.
fn write_profiles(paths: &Paths, options: &TargetOptions, sink: &mut Sink) -> Result<()> {
    let profile = match default_profile(paths) {
        Some(profile) => profile,
        None => {
            let profile = fallback_profile(options);

            info_at!("no default Konsole profile, using '{profile}'");

            let entry = format!("{profile}.profile");

            sink.edit(
                "konsolerc",
                paths.konsolerc(),
                IfMissing::Create,
                |konsolerc| {
                    konsolerc.set("Desktop Entry", "DefaultProfile", entry);

                    Ok(true)
                },
            )?;

            profile
        }
    };

    let path = paths.konsole_profile(&profile);
    let existed = path.exists();

    sink.edit("konsole profile", &path, IfMissing::Create, |file| {
        if !existed {
            file.set("General", "Name", profile.clone());
            file.set("General", "Parent", "FALLBACK/");
        }

        file.set("Appearance", "ColorScheme", KONSOLE_SCHEME);

        Ok(true)
    })?;

    // The mirror profile inherits everything but the colour scheme, and is
    // rewritten from scratch: it is ours alone.
    let mut temporary = Ini::new();

    temporary.set("Appearance", "ColorScheme", KONSOLE_SCHEME_ALT);
    temporary.set("General", "Name", KONSOLE_TEMP_PROFILE);
    temporary.set("General", "Parent", profile);

    sink.write(
        paths.konsole_profile(KONSOLE_TEMP_PROFILE),
        &temporary.to_text(),
    )?;

    Ok(())
}

/// Flip every open session between the real profile and the mirror, which is
/// what makes Konsole pick the new colours up.
pub fn reload(paths: &Paths, options: &TargetOptions, reloader: &Reloader) -> bool {
    let profile = default_profile(paths).unwrap_or_else(|| fallback_profile(options));
    let services = reloader.konsole_services();

    if services.is_empty() {
        debug_at!("no Konsole windows running");

        return false;
    }

    let mut switched = false;

    for service in services {
        for session in reloader.konsole_sessions(&service) {
            let current = reloader.konsole_profile(&service, &session);
            let target = if current.as_deref() == Some(profile.as_str()) {
                KONSOLE_TEMP_PROFILE
            } else {
                profile.as_str()
            };

            if !reloader.konsole_set_profile(&service, &session, target) {
                continue;
            }

            switched = true;

            // New sessions started from a shell rc file read this to stay in step.
            if !reloader.dry_run {
                let _ = write_atomic(paths.konsole_active_profile(), target.as_bytes());
            }
        }
    }

    switched
}

/// The profile named in `konsolerc`, without its `.profile` suffix.
fn default_profile(paths: &Paths) -> Option<String> {
    let konsolerc = Ini::load(paths.konsolerc()).ok()?;
    let profile = konsolerc.get("Desktop Entry", "DefaultProfile")?.trim();
    let profile = profile.strip_suffix(".profile").unwrap_or(profile);

    (!profile.is_empty()).then(|| profile.to_string())
}

fn fallback_profile(options: &TargetOptions) -> String {
    options
        .konsole_profile
        .clone()
        .unwrap_or_else(|| KONSOLE_FALLBACK_PROFILE.to_string())
}
