//! Everything that gets written to disk, and the order it happens in.
//!
//! Each submodule owns one consumer of the generated colours and knows nothing
//! about the others. They all go through [`Sink`], which handles the two things
//! every writer needs: atomic writes, and the "edit this file only if the app
//! that owns it is actually installed" rule that upstream applies to `breezerc`,
//! `klassyrc` and `kwinrc`.

pub mod konsole;
pub mod ksyntax;
pub mod plasma;
pub mod pywal;
pub mod terminal;
pub mod titlebar;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::ini::{write_atomic, Ini};
use crate::paths::Paths;
use crate::reload::Reloader;
use crate::theme::Theme;
use crate::{debug_at, info_at};

/// Which consumers to write, and the settings that only they care about.
///
/// The names match upstream's config keys so a `kde-material-you-colors`
/// `config.conf` can be translated one-to-one.
#[derive(Clone, Debug)]
pub struct TargetOptions {
    /// Write the Konsole colour scheme and switch profiles (`disable_konsole`).
    pub konsole: bool,
    pub konsole_opacity: f64,
    pub konsole_opacity_dark: f64,
    pub konsole_blur: bool,
    /// The profile to theme when `konsolerc` names none.
    pub konsole_profile: Option<String>,
    /// Breeze / Sierra Breeze Enhanced window button colours.
    pub sierra_breeze_buttons: bool,
    /// Tint Klassy's thin window outline.
    pub klassy_windeco_outline: bool,
    /// Tint the KWin "Rounded Corners" effect outline.
    pub kde_rounded_corners_outline: bool,
    /// Titlebar opacity percentages, applied to Sierra Breeze Enhanced and
    /// Klassy. `None` leaves both alone.
    pub titlebar_opacity: Option<f64>,
    pub titlebar_opacity_dark: Option<f64>,
    /// Space separated window classes that get the darker-titlebar KWin rule.
    pub darker_window_list: Option<String>,
    /// Write pywal's cache files and push escape sequences to open terminals.
    pub pywal: bool,
    /// Write the include file foot reads, and extend the escape sequences with
    /// the 256-colour slots a prompt uses. Needs `pywal` for the sequences.
    pub terminal: bool,
    /// Use this mode for everything a terminal sees — the pywal exports, the
    /// Konsole scheme and the darker-titlebar rule — instead of the mode being
    /// applied to the rest of the session (upstream's `pywal_light`).
    pub pywal_dark: Option<bool>,
    /// Also hand the scheme to `plasma-apply-colorscheme`, when in a Plasma
    /// session. Everything it does has already been written directly.
    pub plasma_apply: bool,
    /// Notify the session at all.
    pub reload: bool,
    /// Work out what would happen without touching anything.
    pub dry_run: bool,
}

impl Default for TargetOptions {
    fn default() -> Self {
        Self {
            konsole: true,
            konsole_opacity: 100.0,
            konsole_opacity_dark: 100.0,
            konsole_blur: false,
            konsole_profile: None,
            sierra_breeze_buttons: true,
            klassy_windeco_outline: true,
            kde_rounded_corners_outline: true,
            titlebar_opacity: None,
            titlebar_opacity_dark: None,
            darker_window_list: None,
            pywal: true,
            terminal: true,
            pywal_dark: None,
            plasma_apply: true,
            reload: true,
            dry_run: false,
        }
    }
}

/// What a run did, for `--verbose` and for the tests.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub written: Vec<PathBuf>,
    /// Target name and why it was left alone.
    pub skipped: Vec<(String, String)>,
    pub reloaded: Vec<String>,
}

impl Report {
    pub fn summary(&self) -> String {
        let mut out = String::new();

        let _ = writeln!(out, "wrote {} file(s)", self.written.len());

        for path in &self.written {
            let _ = writeln!(out, "  {}", path.display());
        }

        for (target, reason) in &self.skipped {
            let _ = writeln!(out, "  skipped {target}: {reason}");
        }

        if !self.reloaded.is_empty() {
            let _ = writeln!(out, "reloaded: {}", self.reloaded.join(", "));
        }

        out
    }

    /// Was this path written this run? Used by the tests to assert on a run's
    /// effects without reading the files back.
    #[cfg(test)]
    pub fn wrote(&self, path: impl AsRef<Path>) -> bool {
        let path = path.as_ref();

        self.written.iter().any(|written| written == path)
    }
}

/// Whether a file that does not exist yet should be created.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IfMissing {
    /// The owning app is not installed, or has never been run: leave it alone.
    Skip,
    Create,
}

/// The writers' only way to touch the filesystem.
pub struct Sink {
    dry_run: bool,
    pub report: Report,
}

impl Sink {
    pub fn new(dry_run: bool) -> Self {
        Self {
            dry_run,
            report: Report::default(),
        }
    }

    pub fn write(&mut self, path: impl AsRef<Path>, contents: &str) -> Result<()> {
        let path = path.as_ref();

        if self.dry_run {
            debug_at!("would write {}", path.display());
        } else {
            write_atomic(path, contents.as_bytes())
                .with_context(|| format!("writing {}", path.display()))?;
        }

        self.report.written.push(path.to_path_buf());

        Ok(())
    }

    pub fn skip(&mut self, target: &str, reason: impl Into<String>) {
        let reason = reason.into();

        debug_at!("skipping {target}: {reason}");
        self.report.skipped.push((target.to_string(), reason));
    }

    /// Load an INI file, hand it to `edit`, and write it back. Returns whether
    /// anything was written.
    pub fn edit(
        &mut self,
        target: &str,
        path: impl AsRef<Path>,
        if_missing: IfMissing,
        edit: impl FnOnce(&mut Ini) -> Result<bool>,
    ) -> Result<bool> {
        let path = path.as_ref();
        let exists = path.exists();

        if !exists && if_missing == IfMissing::Skip {
            self.skip(target, format!("{} does not exist", path.display()));

            return Ok(false);
        }

        let mut ini = if exists {
            Ini::load(path).with_context(|| format!("reading {}", path.display()))?
        } else {
            Ini::new()
        };

        if !edit(&mut ini)? {
            self.skip(target, "nothing to change");

            return Ok(false);
        }

        self.write(path, &ini.to_text())?;

        Ok(true)
    }
}

/// Write every enabled target, then tell the session about it.
///
/// `dark` is the mode being applied now; both modes are always written to disk so
/// that switching is a matter of pointing `kdeglobals` at the other file.
pub fn apply(
    theme: &Theme,
    dark: bool,
    paths: &Paths,
    options: &TargetOptions,
    reloader: &Reloader,
) -> Result<Report> {
    let mut sink = Sink::new(options.dry_run);

    // Upstream's `pywal_light`: terminals can stay dark while the rest of the
    // session goes light, so everything a terminal sees uses this mode.
    let terminal_dark = options.pywal_dark.unwrap_or(dark);

    // Plasma / Qt colour schemes, and the kdeglobals merge that makes them take
    // effect without Plasma being installed.
    plasma::write_schemes(theme, paths, &mut sink)?;

    let changes = plasma::merge_kdeglobals(theme, paths, dark, &mut sink)?;

    ksyntax::write_themes(theme, paths, &mut sink)?;

    if options.konsole {
        konsole::write_scheme(theme, paths, terminal_dark, options, &mut sink)?;
    } else {
        sink.skip("konsole", "disabled");
    }

    titlebar::apply(theme, paths, dark, options, &mut sink)?;

    if options.pywal {
        pywal::write_exports(theme, paths, terminal_dark, &mut sink)?;
    } else {
        sink.skip("pywal", "disabled");
    }

    if options.terminal {
        terminal::write_theme(theme, paths, &mut sink)?;
    } else {
        sink.skip("terminal palette", "disabled");
    }

    plasma::write_colors_json(theme, paths, dark, options, &mut sink)?;

    if options.reload {
        reload(theme, paths, dark, options, reloader, &changes, &mut sink);
    } else {
        sink.skip("reload", "disabled");
    }

    if crate::log::enabled(crate::log::INFO) {
        info_at!("{}", sink.report.summary().trim_end());
    }

    Ok(sink.report)
}

fn reload(
    theme: &Theme,
    paths: &Paths,
    dark: bool,
    options: &TargetOptions,
    reloader: &Reloader,
    changes: &crate::reload::Changes,
    sink: &mut Sink,
) {
    let done = |name: &str, ok: bool, sink: &mut Sink| {
        if ok {
            sink.report.reloaded.push(name.to_string());
        }
    };

    if options.plasma_apply {
        // Upstream applies the copy first: plasma-apply-colorscheme refuses to
        // apply the scheme that is already active, so the copy is what forces the
        // second, real apply to be seen as a change.
        reloader.plasma_apply_colorscheme(&paths.plasma_scheme(dark, "2"));

        let ok = reloader.plasma_apply_colorscheme(&paths.plasma_scheme(dark, ""));

        done("plasma-apply-colorscheme", ok, sink);
    }

    done(
        "kdeglobals",
        reloader.kconfig_changed("kdeglobals", changes),
        sink,
    );
    done(
        "kglobalsettings",
        reloader.kglobalsettings_palette_changed(),
        sink,
    );

    if options.pywal {
        // The Material 256-colour slots go out in the same write as pywal's, so
        // a terminal never briefly shows one palette's accents against the
        // other's background.
        let sequences = if options.terminal {
            terminal::sequences(theme, options.pywal_dark.unwrap_or(dark))
        } else {
            Ok(pywal::sequences(
                theme.pywal(options.pywal_dark.unwrap_or(dark)),
            ))
        };

        match sequences {
            Ok(sequences) => {
                let sent = reloader.send_terminal_sequences(&sequences);

                done("terminals", sent > 0, sink);
            }
            // A bad role name in the slot table, which the tests catch; not
            // worth failing an otherwise complete run for.
            Err(err) => crate::warn_at!("terminal palette: {err}"),
        }
    }

    if options.konsole {
        let switched = konsole::reload(paths, options, reloader);

        done("konsole", switched, sink);
    }

    let mut kwin = false;

    if options.klassy_windeco_outline || options.titlebar_opacity.is_some() {
        kwin |= reloader.klassy_update_decoration_cache();
    }

    if options.kde_rounded_corners_outline {
        kwin |= reloader.kde_rounded_corners_reload();
    }

    if options.sierra_breeze_buttons
        || options.klassy_windeco_outline
        || options.kde_rounded_corners_outline
        || options.darker_window_list.is_some()
        || options.titlebar_opacity.is_some()
        || options.titlebar_opacity_dark.is_some()
    {
        reloader.kwin_blend_changes();
        kwin |= reloader.kwin_reconfigure();
    }

    done("kwin", kwin, sink);
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use crate::color::Color;
    use crate::ini::Ini;
    use crate::scheme::{self, SchemeOptions};
    use crate::theme::ThemeOptions;

    /// A directory of our own, so a test never touches the real session.
    fn root(name: &str) -> PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);

        let root = std::env::temp_dir().join(format!(
            "kde-material-you-test-{}-{name}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));

        let _ = fs::remove_dir_all(&root);

        root
    }

    fn theme() -> Theme {
        let seed = Color::new(0x8c, 0x6a, 0xff);
        let scheme = scheme::from_seed(seed, vec![seed], 0, &SchemeOptions::default());

        Theme::new(
            scheme,
            ThemeOptions {
                wallpaper: "/tmp/wall.png".to_string(),
                ..ThemeOptions::default()
            },
        )
        .expect("the templates render")
    }

    /// Everything a run writes, in a throwaway root, with the session left alone.
    fn run(root: &Path, options: TargetOptions) -> (Report, Paths) {
        let paths = Paths::under(root);
        let report = apply(
            &theme(),
            true,
            &paths,
            &TargetOptions {
                reload: false,
                plasma_apply: false,
                ..options
            },
            &Reloader::new(true),
        )
        .expect("a run into an empty root cannot fail");

        (report, paths)
    }

    #[test]
    fn a_run_writes_every_target_it_owns() {
        let root = root("full");
        let (report, paths) = run(&root, TargetOptions::default());

        // Both modes, both copies, both darker-titlebar variants.
        for dark in [false, true] {
            for suffix in ["", "2", "_darker_titlebar", "_darker_titlebar2"] {
                let scheme = paths.plasma_scheme(dark, suffix);

                assert!(report.wrote(&scheme), "missing {}", scheme.display());
                assert!(scheme.is_file());
            }
        }

        let globals = Ini::load(paths.kdeglobals()).expect("kdeglobals is readable");

        assert_eq!(
            globals.get("General", "ColorScheme"),
            Some("MaterialYouDark")
        );
        assert_eq!(globals.get("KDE", "contrast"), Some("4"));
        assert!(globals.get("General", "ColorSchemeHash").is_some());
        assert!(globals.get("Colors:Window", "BackgroundNormal").is_some());
        assert!(globals.get("WM", "activeBackground").is_some());

        let konsole = Ini::load(paths.konsole_scheme("MaterialYou")).expect("readable");

        assert_eq!(konsole.get("General", "Description"), Some("MaterialYou"));
        assert_eq!(konsole.get("General", "Opacity"), Some("1.0"));
        assert_eq!(konsole.get("General", "Blur"), Some("false"));
        assert!(konsole.get("Color7Faint", "Color").is_some());

        // Konsole has never run in this root, so the fallback profile is created.
        let profile = Ini::load(paths.konsole_profile("Profile 1")).expect("readable");

        assert_eq!(
            profile.get("Appearance", "ColorScheme"),
            Some("MaterialYou")
        );
        assert_eq!(profile.get("General", "Parent"), Some("FALLBACK/"));

        let temporary = Ini::load(paths.konsole_profile("TempMyou")).expect("readable");

        assert_eq!(temporary.get("General", "Parent"), Some("Profile 1"));
        assert_eq!(
            Ini::load(paths.konsolerc())
                .expect("readable")
                .get("Desktop Entry", "DefaultProfile"),
            Some("Profile 1.profile")
        );

        for name in ["colors.json", "colors.sh", "sequences", "colors-kitty.conf"] {
            assert!(paths.wal_file(name).is_file(), "missing {name}");
        }

        assert!(paths.ksyntax_theme(true).is_file());
        assert!(paths.colors_json().is_file());

        // No breeze, klassy or kwin config in this root: left alone, not created.
        for path in [paths.breezerc(), paths.klassyrc(), paths.kwinrc()] {
            assert!(!path.exists(), "created {}", path.display());
        }

        assert!(report
            .skipped
            .iter()
            .any(|(target, _)| target == "window button colours"));
    }

    #[test]
    fn existing_settings_survive_the_merge() {
        let root = root("merge");
        let paths = Paths::under(&root);

        crate::ini::write_atomic(
            paths.kdeglobals(),
            b"[General]\nwidgetStyle=Breeze\nAccentColor=1,2,3\n\n[Icons]\nTheme=Papirus\n",
        )
        .expect("writable");

        run(&root, TargetOptions::default());

        let globals = Ini::load(paths.kdeglobals()).expect("readable");

        assert_eq!(globals.get("General", "widgetStyle"), Some("Breeze"));
        assert_eq!(globals.get("Icons", "Theme"), Some("Papirus"));
        // An explicit accent would override the generated colours.
        assert_eq!(globals.get("General", "AccentColor"), None);
    }

    #[test]
    fn decorations_are_themed_only_where_they_are_installed() {
        let root = root("decorations");
        let paths = Paths::under(&root);

        crate::ini::write_atomic(paths.breezerc(), b"[Common]\nOutlineIntensity=2\n")
            .expect("writable");
        crate::ini::write_atomic(paths.klassyrc(), b"[Style]\nCornerRadius=8\n").expect("writable");

        let (report, _) = run(
            &root,
            TargetOptions {
                titlebar_opacity: Some(80.0),
                titlebar_opacity_dark: Some(60.0),
                darker_window_list: Some("code Alacritty".to_string()),
                ..TargetOptions::default()
            },
        );

        // breezerc exists but has no [Windeco]: upstream skips it, and so do we.
        let breezerc = Ini::load(paths.breezerc()).expect("readable");

        assert!(!breezerc.has_group("Windeco"));
        assert_eq!(breezerc.get("Common", "OutlineIntensity"), Some("2"));

        let klassy = Ini::load(paths.klassyrc()).expect("readable");

        assert_eq!(klassy.get("Style", "CornerRadius"), Some("8"));
        assert_eq!(
            klassy.get("TitleBarOpacity", "ActiveTitleBarOpacity"),
            Some("60")
        );
        assert_eq!(
            klassy.get("WindowOutlineStyle", "ThinWindowOutlineStyleActive"),
            Some("WindowOutlineCustomColor")
        );
        assert!(klassy
            .get("WindowOutlineStyle", "WindowOutlineCustomColorActive")
            .is_some_and(|color| color.starts_with('#')));

        // kwinrc was never created, so the rounded-corners effect is skipped...
        assert!(!paths.kwinrc().exists());
        // ...but the window rule is KWin's own file and gets created.
        let rules = Ini::load(paths.kwinrulesrc()).expect("readable");

        assert_eq!(rules.get("General", "rules"), Some("1"));
        assert_eq!(rules.get("General", "count"), Some("1"));
        assert_eq!(rules.get("1", "wmclass"), Some("(code|Alacritty)"));
        assert_eq!(rules.get("1", "wmclassmatch"), Some("3"));
        assert_eq!(
            rules.get("1", "decocolor"),
            Some("MaterialYouDark_darker_titlebar")
        );

        assert!(report.wrote(paths.kwinrulesrc()));
    }

    #[test]
    fn the_window_rule_alternates_so_kwin_notices() {
        let root = root("alternate");
        let options = TargetOptions {
            darker_window_list: Some("code".to_string()),
            ..TargetOptions::default()
        };

        let (_, paths) = run(&root, options.clone());
        let first = Ini::load(paths.kwinrulesrc())
            .expect("readable")
            .get("1", "decocolor")
            .map(str::to_string);

        run(&root, options);

        let second = Ini::load(paths.kwinrulesrc())
            .expect("readable")
            .get("1", "decocolor")
            .map(str::to_string);

        assert_eq!(first.as_deref(), Some("MaterialYouDark_darker_titlebar"));
        assert_eq!(second.as_deref(), Some("MaterialYouDark_darker_titlebar2"));
        // Still one rule, not two.
        assert_eq!(
            Ini::load(paths.kwinrulesrc())
                .expect("readable")
                .get("General", "rules"),
            Some("1")
        );
    }

    #[test]
    fn a_dry_run_writes_nothing() {
        let root = root("dry");
        let paths = Paths::under(&root);
        let report = apply(
            &theme(),
            false,
            &paths,
            &TargetOptions {
                dry_run: true,
                reload: false,
                plasma_apply: false,
                ..TargetOptions::default()
            },
            &Reloader::new(true),
        )
        .expect("a dry run cannot fail");

        assert!(!report.written.is_empty());
        assert!(!root.exists());
    }
}
