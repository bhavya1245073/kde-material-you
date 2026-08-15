//! Where the settings come from, and in what order they win.
//!
//! Four layers, each overriding the one before it:
//!
//! 1. the defaults in this file;
//! 2. a config file — `~/.config/kde-material-you/config.toml` if it exists,
//!    otherwise upstream's `~/.config/kde-material-you-colors/config.conf`,
//!    so a machine that used the Python version keeps its settings;
//! 3. the shell's GUI, from the `material-you-colors` plugin's entry in
//!    `~/.config/illogical-impulse/plugins.json`;
//! 4. the command line.
//!
//! Layer 3 is what makes the settings live in the shell's Settings GUI without
//! this binary growing a UI. The plugin declares a schema in its manifest, the
//! GUI generates a form from it and writes the values, and both entry points —
//! the plugin re-running this binary, and `switchwall.sh` calling it through the
//! hook — read the same values. It is deliberately above the config file, which
//! is Nix-managed and read-only, and below the command line, which carries
//! per-run intent such as the palette type the shell picked for the wallpaper.
//!
//! Unknown keys are a warning, never an error. Upstream has options this port
//! does not implement (Kvantum, icon themes, its own daemon), and a config file
//! carried over from it should still work for everything that *is* implemented
//! rather than refusing to start.
//!
//! [`Config`] is the merged result. It is deliberately flat: the nesting exists
//! only in the TOML, so that the file reads like documentation, and
//! [`Config::scheme_options`] / [`theme_options`](Config::theme_options) /
//! [`target_options`](Config::target_options) hand out the three option structs
//! the rest of the crate actually takes.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;

use crate::color::Color;
use crate::ini::Ini;
use crate::paths::Paths;
use crate::scheme::{self, SchemeOptions, SpecVersion, Variant};
use crate::targets::TargetOptions;
use crate::theme::ThemeOptions;
use crate::{debug_at, warn_at};

/// The plugin whose settings are this port's GUI layer. Its `manifest.json`
/// declares the schema; [`Config::apply_plugin_key`] consumes the keys.
pub const PLUGIN_ID: &str = "material-you-colors";

/// Light, dark, or "whatever the session is using".
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Mode {
    #[default]
    Auto,
    Light,
    Dark,
}

impl Mode {
    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" | "session" | "follow" => Ok(Self::Auto),
            "light" | "false" | "no" => Ok(Self::Light),
            "dark" | "true" | "yes" => Ok(Self::Dark),
            other => bail!("unknown mode {other:?}, expected auto, light or dark"),
        }
    }

    /// `None` for [`Mode::Auto`], so a caller can fall back to detection.
    pub const fn dark(self) -> Option<bool> {
        match self {
            Self::Auto => None,
            Self::Light => Some(false),
            Self::Dark => Some(true),
        }
    }

    const fn of(dark: bool) -> Self {
        if dark {
            Self::Dark
        } else {
            Self::Light
        }
    }
}

/// Everything the binary needs to know, after all three layers are merged.
///
/// No `Debug`: `material_colors::Variant` has none, and a derived one here would
/// force every other field to be printed through a manual impl for no gain.
#[derive(Clone)]
pub struct Config {
    // -- Where the colours come from --------------------------------------
    /// An image to score. Ignored when `color` is set.
    pub wallpaper: Option<PathBuf>,
    /// A seed colour, used instead of scoring an image.
    pub color: Option<Color>,
    /// Which screen's wallpaper to read out of Plasma's containments.
    pub monitor: usize,
    /// Which of the scored colours to seed from, best first.
    pub ncolor: usize,

    // -- The scheme --------------------------------------------------------
    pub mode: Mode,
    pub variant: Variant,
    pub spec_version: SpecVersion,
    pub contrast: f64,
    pub chroma_multiplier: f64,
    pub tone_multiplier: f64,
    /// At least seven colours, replacing the ones scored from the wallpaper.
    pub custom_colors: Option<Vec<Color>>,

    // -- What the result looks like ---------------------------------------
    pub frame_contrast: f64,
    pub toolbar_opacity: f64,
    pub toolbar_opacity_dark: f64,

    // -- Consumers ---------------------------------------------------------
    pub targets: TargetOptions,

    // -- Afterwards --------------------------------------------------------
    /// Run through `sh -c` once everything is written and reloaded.
    pub on_change_hook: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        let scheme = SchemeOptions::default();
        let theme = ThemeOptions::default();

        Self {
            wallpaper: None,
            color: None,
            monitor: 0,
            ncolor: 0,
            mode: Mode::Auto,
            variant: scheme.variant,
            spec_version: scheme.spec_version,
            contrast: scheme.contrast_level,
            chroma_multiplier: scheme.chroma_multiplier,
            tone_multiplier: scheme.tone_multiplier,
            custom_colors: None,
            frame_contrast: theme.frame_contrast,
            toolbar_opacity: theme.toolbar_opacity,
            toolbar_opacity_dark: theme.toolbar_opacity_dark,
            targets: TargetOptions::default(),
            on_change_hook: None,
        }
    }
}

impl Config {
    /// Read the config file and then the shell's GUI settings. A missing file at
    /// either layer is not an error; a malformed one is.
    pub fn load(paths: &Paths, explicit: Option<&PathBuf>) -> Result<Self> {
        let mut config = Self::default();

        config.apply_config_file(paths, explicit)?;
        config.apply_plugin_settings(paths);

        Ok(config)
    }

    fn apply_config_file(&mut self, paths: &Paths, explicit: Option<&PathBuf>) -> Result<()> {
        let (path, upstream) = match explicit {
            // An explicit `--config` decides its own format by extension, so
            // `--config /dev/null` and an upstream file both work.
            Some(path) => {
                let upstream = path.extension().is_some_and(|ext| ext == "conf");

                (path.clone(), upstream)
            }
            None => {
                let own = paths.config_file();

                if own.exists() {
                    (own, false)
                } else {
                    (paths.upstream_config_file(), true)
                }
            }
        };

        if !path.exists() {
            debug_at!("no config file at {}", path.display());

            return Ok(());
        }

        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;

        if upstream {
            debug_at!("reading upstream config {}", path.display());
            self.apply_upstream(&text)?;
        } else {
            debug_at!("reading config {}", path.display());
            self.apply_toml(&text, &path)?;
        }

        Ok(())
    }

    fn apply_toml(&mut self, text: &str, path: &std::path::Path) -> Result<()> {
        let file: File =
            toml::from_str(text).with_context(|| format!("parsing {}", path.display()))?;

        file.warn_about_unknown_keys();
        file.apply(self)
            .with_context(|| format!("in {}", path.display()))
    }

    /// Upstream's `config.conf`: one `[CUSTOM]` group of flat keys, with
    /// Python's `True`/`False` for booleans.
    fn apply_upstream(&mut self, text: &str) -> Result<()> {
        let ini = Ini::parse(text);

        let Some((_, pairs)) = ini.groups().find(|(name, _)| *name == "CUSTOM") else {
            warn_at!("upstream config has no [CUSTOM] group, ignoring it");

            return Ok(());
        };

        for (key, value) in pairs {
            let value = value.trim();

            if value.is_empty() {
                continue;
            }

            if let Err(err) = self.apply_upstream_key(key, value) {
                warn_at!("upstream config: {key} = {value}: {err}");
            }
        }

        Ok(())
    }

    fn apply_upstream_key(&mut self, key: &str, value: &str) -> Result<()> {
        // Python's booleans, and the 0/1 an older config may hold.
        let flag = |value: &str| -> Result<bool> {
            match value.to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" => Ok(true),
                "false" | "0" | "no" | "off" => Ok(false),
                other => bail!("expected a boolean, got {other:?}"),
            }
        };
        let number = |value: &str| -> Result<f64> { Ok(value.parse::<f64>()?) };
        let count = |value: &str| -> Result<usize> { Ok(value.parse::<usize>()?) };

        match key {
            "monitor" => self.monitor = count(value)?,
            "file" | "wallpaper" => self.wallpaper = Some(PathBuf::from(expand_tilde(value))),
            "color" => self.color = Some(value.parse()?),
            "ncolor" => self.ncolor = count(value)?,
            // Upstream spells the mode as `light`, so it is inverted here.
            "light" => self.mode = Mode::of(!flag(value)?),
            "dark" => self.mode = Mode::of(flag(value)?),
            "scheme_variant" => self.variant = scheme::parse_variant(value)?,
            "spec_version" => self.spec_version = scheme::parse_spec_version(value)?,
            "contrast" | "contrast_level" => self.contrast = number(value)?,
            "chroma_multiplier" => self.chroma_multiplier = number(value)?,
            "tone_multiplier" => self.tone_multiplier = number(value)?,
            "custom_colors_list" => self.custom_colors = Some(parse_color_list(value)?),
            "frame_contrast" => self.frame_contrast = number(value)?,
            "toolbar_opacity" => self.toolbar_opacity = number(value)?,
            "toolbar_opacity_dark" => self.toolbar_opacity_dark = number(value)?,
            "titlebar_opacity" => self.targets.titlebar_opacity = Some(number(value)?),
            "titlebar_opacity_dark" => self.targets.titlebar_opacity_dark = Some(number(value)?),
            "darker_window_list" => self.targets.darker_window_list = Some(value.to_string()),
            "disable_konsole" => self.targets.konsole = !flag(value)?,
            "konsole_opacity" => self.targets.konsole_opacity = number(value)?,
            "konsole_opacity_dark" => self.targets.konsole_opacity_dark = number(value)?,
            "konsole_blur" => self.targets.konsole_blur = flag(value)?,
            "konsole_profile" => self.targets.konsole_profile = Some(value.to_string()),
            "sierra_breeze_buttons_color" => self.targets.sierra_breeze_buttons = flag(value)?,
            "klassy_windeco_outline" => self.targets.klassy_windeco_outline = flag(value)?,
            "kde_rounded_corners_outline" => {
                self.targets.kde_rounded_corners_outline = flag(value)?;
            }
            "pywal" => self.targets.pywal = flag(value)?,
            "pywal_light" => self.targets.pywal_dark = Some(!flag(value)?),
            "terminal" => self.targets.terminal = flag(value)?,
            "on_change_hook" => self.on_change_hook = Some(value.to_string()),

            // Implemented by upstream's daemon and its Kvantum / icon-theme
            // handling, none of which this port has. Named explicitly so they
            // are silently accepted rather than warned about on every run.
            "plugin"
            | "iconslight"
            | "iconsdark"
            | "disable_kvantum"
            | "qdbus_executable"
            | "lbmultiplier"
            | "dbmultiplier"
            | "sbe_titlebar_opacity"
            | "once_after_change"
            | "screenshot_only"
            | "startup_delay" => {
                debug_at!("upstream config: {key} is not implemented by this port");
            }

            other => warn_at!("upstream config: unknown key {other:?}"),
        }

        Ok(())
    }

    /// The shell's GUI layer: the `material-you-colors` plugin's settings.
    ///
    /// Never fails a run. A missing file means the shell has not been started
    /// yet, a missing entry means the plugin is not installed, and
    /// `enabled: false` means the user turned it off — all three are ordinary
    /// states in which the config file's values simply stand.
    fn apply_plugin_settings(&mut self, paths: &Paths) {
        let path = paths.shell_plugins_file();

        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) => {
                debug_at!("no GUI settings at {}: {err}", path.display());

                return;
            }
        };

        let json: serde_json::Value = match serde_json::from_str(&text) {
            Ok(json) => json,
            Err(err) => {
                warn_at!("{} is not valid JSON: {err}", path.display());

                return;
            }
        };

        let Some(entry) = json.get(PLUGIN_ID) else {
            debug_at!("the {PLUGIN_ID} plugin has no entry in {}", path.display());

            return;
        };

        // The plugin's own manifest decides the default, so absence means "on"
        // only if the manifest says so; the GUI writes the key either way, and a
        // hand-written file that omits it is treated as enabled.
        if entry
            .get("enabled")
            .is_some_and(|value| value == &serde_json::Value::Bool(false))
        {
            debug_at!("the {PLUGIN_ID} plugin is disabled, keeping the config file's values");

            return;
        }

        let Some(settings) = entry.get("settings").and_then(serde_json::Value::as_object) else {
            debug_at!("the {PLUGIN_ID} plugin has no settings yet");

            return;
        };

        debug_at!("applying {} GUI setting(s)", settings.len());

        // Interdependent, and read together because a JSON object has no key
        // order to rely on: the switch decides whether the two values are used
        // at all, and it may well be serialised after them.
        const TITLEBAR: [&str; 3] = [
            "titlebarOpacityEnable",
            "titlebarOpacity",
            "titlebarOpacityDark",
        ];

        if let Some(enable) = settings
            .get(TITLEBAR[0])
            .and_then(serde_json::Value::as_bool)
        {
            let opacity = |key: &str| settings.get(key).and_then(serde_json::Value::as_f64);

            if enable {
                self.targets.titlebar_opacity = opacity(TITLEBAR[1]);
                self.targets.titlebar_opacity_dark = opacity(TITLEBAR[2]);
            } else {
                // Distinct from 100%: it means leave Klassy and Sierra Breeze
                // Enhanced's opacity keys alone entirely.
                self.targets.titlebar_opacity = None;
                self.targets.titlebar_opacity_dark = None;
            }
        }

        for (key, value) in settings {
            if TITLEBAR.contains(&key.as_str()) {
                continue;
            }

            if let Err(err) = self.apply_plugin_key(key, value) {
                warn_at!("GUI setting {key} = {value}: {err}");
            }
        }
    }

    /// One key from the plugin's settings. The names are the `key`s in the
    /// plugin's `manifest.json`, and the two have to be changed together.
    fn apply_plugin_key(&mut self, key: &str, value: &serde_json::Value) -> Result<()> {
        let flag = |value: &serde_json::Value| -> Result<bool> {
            value.as_bool().ok_or_else(|| anyhow!("expected a boolean"))
        };
        let number = |value: &serde_json::Value| -> Result<f64> {
            value.as_f64().ok_or_else(|| anyhow!("expected a number"))
        };
        let count = |value: &serde_json::Value| -> Result<usize> {
            value
                .as_u64()
                .map(|value| value as usize)
                .ok_or_else(|| anyhow!("expected a non-negative whole number"))
        };
        fn text(value: &serde_json::Value) -> Result<&str> {
            value.as_str().ok_or_else(|| anyhow!("expected a string"))
        }

        match key {
            // -- what the palette is built from ---------------------------
            "ncolor" => self.ncolor = count(value)?,
            "contrast" => self.contrast = number(value)?,
            "chromaMultiplier" => self.chroma_multiplier = number(value)?,
            "toneMultiplier" => self.tone_multiplier = number(value)?,

            // -- how it looks ---------------------------------------------
            "frameContrast" => self.frame_contrast = number(value)?,
            "toolbarOpacity" => self.toolbar_opacity = number(value)?,
            "toolbarOpacityDark" => self.toolbar_opacity_dark = number(value)?,

            // -- consumers -------------------------------------------------
            "konsole" => self.targets.konsole = flag(value)?,
            "konsoleOpacity" => self.targets.konsole_opacity = number(value)?,
            "konsoleOpacityDark" => self.targets.konsole_opacity_dark = number(value)?,
            "konsoleBlur" => self.targets.konsole_blur = flag(value)?,
            "pywal" => self.targets.pywal = flag(value)?,
            "terminal" => self.targets.terminal = flag(value)?,
            "pywalMode" => self.targets.pywal_dark = Mode::parse(text(value)?)?.dark(),

            // -- window decorations ---------------------------------------
            "decorations" => {
                let on = flag(value)?;

                self.targets.sierra_breeze_buttons = on;
                self.targets.klassy_windeco_outline = on;
                self.targets.kde_rounded_corners_outline = on;
            }
            "darkerWindowList" => {
                let list = text(value)?.trim();

                self.targets.darker_window_list = (!list.is_empty()).then(|| list.to_string());
            }

            // -- afterwards ------------------------------------------------
            "onChangeHook" => {
                let hook = text(value)?.trim();

                self.on_change_hook = (!hook.is_empty()).then(|| hook.to_string());
            }

            other => warn_at!("GUI setting: unknown key {other:?}"),
        }

        Ok(())
    }

    /// Resolve [`Mode::Auto`] against the running session.    ///
    /// `gsettings` comes first: it is what the shell's own light/dark toggle
    /// writes, and so is the closest thing to a declared intent. `kdeglobals`
    /// is only a record of what this binary last wrote, which is why it is the
    /// fallback rather than the source of truth.
    pub fn resolve_dark(&self, paths: &Paths) -> bool {
        if let Some(dark) = self.mode.dark() {
            return dark;
        }

        if let Some(value) = crate::reload::capture(
            "gsettings",
            &["get", "org.gnome.desktop.interface", "color-scheme"],
        ) {
            let value = value.trim().trim_matches('\'');

            if value.contains("dark") {
                debug_at!("mode: dark, from gsettings");

                return true;
            }

            if value.contains("light") {
                debug_at!("mode: light, from gsettings");

                return false;
            }
        }

        if let Some(dark) = crate::targets::plasma::current_mode(paths) {
            debug_at!(
                "mode: {}, from kdeglobals",
                if dark { "dark" } else { "light" }
            );

            return dark;
        }

        debug_at!("mode: dark, by default");

        true
    }

    pub fn scheme_options(&self) -> SchemeOptions {
        SchemeOptions {
            variant: self.variant.clone(),
            spec_version: self.spec_version,
            contrast_level: self.contrast,
            chroma_multiplier: self.chroma_multiplier,
            tone_multiplier: self.tone_multiplier,
        }
    }

    pub fn theme_options(&self, wallpaper: String) -> ThemeOptions {
        ThemeOptions {
            wallpaper,
            toolbar_opacity: self.toolbar_opacity,
            toolbar_opacity_dark: self.toolbar_opacity_dark,
            frame_contrast: self.frame_contrast,
            custom_colors: self.custom_colors.clone(),
        }
    }

    pub fn target_options(&self) -> TargetOptions {
        self.targets.clone()
    }
}

/// `~/…` in a config file, which upstream's Python expanded and TOML does not.
fn expand_tilde(value: &str) -> String {
    let Some(rest) = value.strip_prefix('~') else {
        return value.to_string();
    };

    if !(rest.is_empty() || rest.starts_with('/')) {
        return value.to_string();
    }

    match std::env::var("HOME") {
        Ok(home) => format!("{home}{rest}"),
        Err(_) => value.to_string(),
    }
}

/// `#aabbcc, #ddeeff` or a JSON-ish `["#aabbcc", …]`, both of which upstream
/// accepts in `custom_colors_list`.
fn parse_color_list(value: &str) -> Result<Vec<Color>> {
    let colors: Vec<Color> = value
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|part| part.trim().trim_matches('"').trim_matches('\''))
        .filter(|part| !part.is_empty())
        .map(str::parse)
        .collect::<Result<_>>()?;

    if colors.len() < 7 {
        bail!(
            "custom colours need at least 7 entries to fill the terminal palette, got {}",
            colors.len()
        );
    }

    Ok(colors)
}

// ─────────────────────────────────────────────────────── the TOML file ──

/// The on-disk shape of `config.toml`.
///
/// Every table and every key is optional, and unknown keys are collected rather
/// than rejected so that a typo can be reported by name.
#[derive(Deserialize, Default, Debug)]
#[serde(rename_all = "kebab-case")]
struct File {
    source: Option<Source>,
    scheme: Option<Scheme>,
    appearance: Option<Appearance>,
    konsole: Option<Konsole>,
    decorations: Option<Decorations>,
    pywal: Option<Pywal>,
    reload: Option<Reload>,
    hooks: Option<Hooks>,

    #[serde(flatten)]
    unknown: BTreeMap<String, toml::Value>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(rename_all = "kebab-case")]
struct Source {
    wallpaper: Option<String>,
    color: Option<String>,
    monitor: Option<usize>,
    ncolor: Option<usize>,

    #[serde(flatten)]
    unknown: BTreeMap<String, toml::Value>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(rename_all = "kebab-case")]
struct Scheme {
    variant: Option<String>,
    spec_version: Option<String>,
    contrast: Option<f64>,
    chroma_multiplier: Option<f64>,
    tone_multiplier: Option<f64>,
    custom_colors: Option<Vec<String>>,

    #[serde(flatten)]
    unknown: BTreeMap<String, toml::Value>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(rename_all = "kebab-case")]
struct Appearance {
    mode: Option<String>,
    frame_contrast: Option<f64>,
    toolbar_opacity: Option<f64>,
    toolbar_opacity_dark: Option<f64>,
    titlebar_opacity: Option<f64>,
    titlebar_opacity_dark: Option<f64>,
    darker_window_list: Option<Vec<String>>,

    #[serde(flatten)]
    unknown: BTreeMap<String, toml::Value>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(rename_all = "kebab-case")]
struct Konsole {
    enable: Option<bool>,
    opacity: Option<f64>,
    opacity_dark: Option<f64>,
    blur: Option<bool>,
    profile: Option<String>,

    #[serde(flatten)]
    unknown: BTreeMap<String, toml::Value>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(rename_all = "kebab-case")]
struct Decorations {
    sierra_breeze_buttons: Option<bool>,
    klassy_windeco_outline: Option<bool>,
    kde_rounded_corners_outline: Option<bool>,

    #[serde(flatten)]
    unknown: BTreeMap<String, toml::Value>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(rename_all = "kebab-case")]
struct Pywal {
    enable: Option<bool>,
    mode: Option<String>,
    /// The foot include file and the Material 256-colour slots.
    terminal: Option<bool>,

    #[serde(flatten)]
    unknown: BTreeMap<String, toml::Value>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(rename_all = "kebab-case")]
struct Reload {
    enable: Option<bool>,
    plasma_apply: Option<bool>,

    #[serde(flatten)]
    unknown: BTreeMap<String, toml::Value>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(rename_all = "kebab-case")]
struct Hooks {
    on_change: Option<String>,

    #[serde(flatten)]
    unknown: BTreeMap<String, toml::Value>,
}

impl File {
    fn warn_about_unknown_keys(&self) {
        let warn = |table: &str, unknown: &BTreeMap<String, toml::Value>| {
            for key in unknown.keys() {
                warn_at!("config: unknown key {key:?} in [{table}]");
            }
        };

        for key in self.unknown.keys() {
            warn_at!("config: unknown top-level key {key:?}");
        }

        if let Some(table) = &self.source {
            warn("source", &table.unknown);
        }
        if let Some(table) = &self.scheme {
            warn("scheme", &table.unknown);
        }
        if let Some(table) = &self.appearance {
            warn("appearance", &table.unknown);
        }
        if let Some(table) = &self.konsole {
            warn("konsole", &table.unknown);
        }
        if let Some(table) = &self.decorations {
            warn("decorations", &table.unknown);
        }
        if let Some(table) = &self.pywal {
            warn("pywal", &table.unknown);
        }
        if let Some(table) = &self.reload {
            warn("reload", &table.unknown);
        }
        if let Some(table) = &self.hooks {
            warn("hooks", &table.unknown);
        }
    }

    fn apply(self, config: &mut Config) -> Result<()> {
        if let Some(source) = self.source {
            if let Some(wallpaper) = source.wallpaper {
                config.wallpaper = Some(PathBuf::from(expand_tilde(&wallpaper)));
            }
            if let Some(color) = source.color {
                config.color = Some(color.parse().context("[source] color")?);
            }
            if let Some(monitor) = source.monitor {
                config.monitor = monitor;
            }
            if let Some(ncolor) = source.ncolor {
                config.ncolor = ncolor;
            }
        }

        if let Some(scheme) = self.scheme {
            if let Some(variant) = scheme.variant {
                config.variant =
                    crate::scheme::parse_variant(&variant).context("[scheme] variant")?;
            }
            if let Some(spec) = scheme.spec_version {
                config.spec_version =
                    crate::scheme::parse_spec_version(&spec).context("[scheme] spec-version")?;
            }
            if let Some(contrast) = scheme.contrast {
                config.contrast = contrast;
            }
            if let Some(multiplier) = scheme.chroma_multiplier {
                config.chroma_multiplier = multiplier;
            }
            if let Some(multiplier) = scheme.tone_multiplier {
                config.tone_multiplier = multiplier;
            }
            if let Some(colors) = scheme.custom_colors {
                if !colors.is_empty() {
                    config.custom_colors = Some(
                        parse_color_list(&colors.join(",")).context("[scheme] custom-colors")?,
                    );
                }
            }
        }

        if let Some(appearance) = self.appearance {
            if let Some(mode) = appearance.mode {
                config.mode = Mode::parse(&mode).context("[appearance] mode")?;
            }
            if let Some(contrast) = appearance.frame_contrast {
                config.frame_contrast = contrast;
            }
            if let Some(opacity) = appearance.toolbar_opacity {
                config.toolbar_opacity = opacity;
            }
            if let Some(opacity) = appearance.toolbar_opacity_dark {
                config.toolbar_opacity_dark = opacity;
            }
            if let Some(opacity) = appearance.titlebar_opacity {
                config.targets.titlebar_opacity = Some(opacity);
            }
            if let Some(opacity) = appearance.titlebar_opacity_dark {
                config.targets.titlebar_opacity_dark = Some(opacity);
            }
            if let Some(list) = appearance.darker_window_list {
                // The KWin rule matches on a space separated list, which is
                // easier to keep tidy as a TOML array.
                config.targets.darker_window_list = (!list.is_empty()).then(|| list.join(" "));
            }
        }

        if let Some(konsole) = self.konsole {
            if let Some(enable) = konsole.enable {
                config.targets.konsole = enable;
            }
            if let Some(opacity) = konsole.opacity {
                config.targets.konsole_opacity = opacity;
            }
            if let Some(opacity) = konsole.opacity_dark {
                config.targets.konsole_opacity_dark = opacity;
            }
            if let Some(blur) = konsole.blur {
                config.targets.konsole_blur = blur;
            }
            if let Some(profile) = konsole.profile {
                config.targets.konsole_profile = (!profile.is_empty()).then_some(profile);
            }
        }

        if let Some(decorations) = self.decorations {
            if let Some(enable) = decorations.sierra_breeze_buttons {
                config.targets.sierra_breeze_buttons = enable;
            }
            if let Some(enable) = decorations.klassy_windeco_outline {
                config.targets.klassy_windeco_outline = enable;
            }
            if let Some(enable) = decorations.kde_rounded_corners_outline {
                config.targets.kde_rounded_corners_outline = enable;
            }
        }

        if let Some(pywal) = self.pywal {
            if let Some(enable) = pywal.enable {
                config.targets.pywal = enable;
            }
            if let Some(enable) = pywal.terminal {
                config.targets.terminal = enable;
            }
            if let Some(mode) = pywal.mode {
                config.targets.pywal_dark = Mode::parse(&mode).context("[pywal] mode")?.dark();
            }
        }

        if let Some(reload) = self.reload {
            if let Some(enable) = reload.enable {
                config.targets.reload = enable;
            }
            if let Some(enable) = reload.plasma_apply {
                config.targets.plasma_apply = enable;
            }
        }

        if let Some(hooks) = self.hooks {
            if let Some(hook) = hooks.on_change {
                config.on_change_hook = (!hook.is_empty()).then_some(hook);
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;

    #[test]
    fn modes_parse_from_every_spelling() {
        assert_eq!(Mode::parse("auto").unwrap(), Mode::Auto);
        assert_eq!(Mode::parse(" Dark ").unwrap(), Mode::Dark);
        assert_eq!(Mode::parse("LIGHT").unwrap(), Mode::Light);
        assert_eq!(Mode::Auto.dark(), None);
        assert_eq!(Mode::Dark.dark(), Some(true));
        assert!(Mode::parse("nope").is_err());
    }

    #[test]
    fn the_toml_file_overrides_only_what_it_names() {
        let mut config = Config::default();
        let file: File = toml::from_str(
            r##"
            [source]
            color = "#5b7fbd"
            ncolor = 2

            [scheme]
            variant = "expressive"
            spec-version = "2021"
            contrast = 0.5

            [appearance]
            mode = "light"
            toolbar-opacity = 80
            darker-window-list = ["code", "Alacritty"]

            [konsole]
            enable = false

            [pywal]
            mode = "dark"

            [hooks]
            on-change = "notify-send done"
            "##,
        )
        .expect("valid TOML");

        file.apply(&mut config).expect("valid values");

        assert_eq!(
            config.color.map(|color| color.hex()).as_deref(),
            Some("#5b7fbd")
        );
        assert_eq!(config.ncolor, 2);
        // `Variant` has no `Debug`, so no `assert_eq!` here.
        assert!(config.variant == Variant::Expressive);
        assert_eq!(config.spec_version, SpecVersion::Spec2021);
        assert_eq!(config.contrast, 0.5);
        assert_eq!(config.mode, Mode::Light);
        assert_eq!(config.toolbar_opacity, 80.0);
        // Untouched by the file, so still the default.
        assert_eq!(config.toolbar_opacity_dark, 100.0);
        assert_eq!(
            config.targets.darker_window_list.as_deref(),
            Some("code Alacritty")
        );
        assert!(!config.targets.konsole);
        assert_eq!(config.targets.pywal_dark, Some(true));
        assert_eq!(config.on_change_hook.as_deref(), Some("notify-send done"));
    }

    #[test]
    fn unknown_toml_keys_are_kept_for_the_warning_and_do_not_fail() {
        let file: File = toml::from_str(
            r#"
            nonsense = 1

            [source]
            wallpaper = "/tmp/a.png"
            typo = true
            "#,
        )
        .expect("unknown keys are collected, not rejected");

        assert!(file.unknown.contains_key("nonsense"));
        assert!(file.source.as_ref().unwrap().unknown.contains_key("typo"));

        // And it still applies the keys it did understand.
        let mut config = Config::default();
        file.apply(&mut config).unwrap();
        assert_eq!(
            config.wallpaper.as_deref(),
            Some(std::path::Path::new("/tmp/a.png"))
        );
    }

    #[test]
    fn an_upstream_config_conf_is_understood() {
        let mut config = Config::default();

        config
            .apply_upstream(
                "[CUSTOM]\n\
                 light = False\n\
                 scheme_variant = 3\n\
                 ncolor = 1\n\
                 konsole_opacity = 90\n\
                 disable_konsole = True\n\
                 darker_window_list = code Alacritty\n\
                 pywal_light = True\n\
                 titlebar_opacity = 75\n\
                 custom_colors_list = #ff0000, #00ff00, #0000ff, #ffff00, #ff00ff, #00ffff, #888888\n\
                 plugin = something\n\
                 nonsense = 1\n",
            )
            .expect("unknown keys only warn");

        assert_eq!(config.mode, Mode::Dark);
        // Upstream numbers the variants, and 3 is monochrome.
        assert!(config.variant == Variant::Monochrome);
        assert_eq!(config.ncolor, 1);
        assert_eq!(config.targets.konsole_opacity, 90.0);
        assert!(!config.targets.konsole);
        assert_eq!(
            config.targets.darker_window_list.as_deref(),
            Some("code Alacritty")
        );
        assert_eq!(config.targets.pywal_dark, Some(false));
        assert_eq!(config.targets.titlebar_opacity, Some(75.0));
        assert_eq!(config.custom_colors.as_ref().map(Vec::len), Some(7));
    }

    #[test]
    fn custom_colour_lists_need_seven_entries() {
        assert!(parse_color_list("#ff0000, #00ff00").is_err());
        assert_eq!(
            parse_color_list(
                r##"["#ff0000","#00ff00","#0000ff","#ffff00","#ff00ff","#00ffff","#888888"]"##
            )
            .unwrap()
            .len(),
            7
        );
    }

    #[test]
    fn a_leading_tilde_becomes_the_home_directory() {
        std::env::set_var("HOME", "/home/test");

        assert_eq!(expand_tilde("~/a.png"), "/home/test/a.png");
        assert_eq!(expand_tilde("~"), "/home/test");
        // Not a home reference: another user, or a real relative path.
        assert_eq!(expand_tilde("~other/a.png"), "~other/a.png");
        assert_eq!(expand_tilde("/tmp/a.png"), "/tmp/a.png");
    }

    // ------------------------------------------------- the GUI layer --

    fn plugins_json(root: &std::path::Path, body: &str) -> Paths {
        let paths = Paths::under(root);

        crate::ini::write_atomic(paths.shell_plugins_file(), body.as_bytes()).expect("writable");

        paths
    }

    fn root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "kde-material-you-config-{}-{name}",
            std::process::id()
        ));

        let _ = std::fs::remove_dir_all(&root);

        root
    }

    #[test]
    fn the_gui_layer_overrides_the_config_file() {
        let paths = plugins_json(
            &root("gui"),
            r#"{
                "material-you-colors": {
                    "enabled": true,
                    "settings": {
                        "ncolor": 3,
                        "contrast": 0.25,
                        "chromaMultiplier": 1.5,
                        "toolbarOpacity": 70,
                        "konsole": false,
                        "konsoleOpacity": 85,
                        "terminal": false,
                        "pywalMode": "light",
                        "decorations": false,
                        "darkerWindowList": "  code foot  ",
                        "onChangeHook": "notify-send done"
                    }
                }
            }"#,
        );

        let mut config = Config {
            // Whatever the Nix-managed config.toml said.
            ncolor: 0,
            toolbar_opacity: 100.0,
            ..Config::default()
        };

        config.apply_plugin_settings(&paths);

        assert_eq!(config.ncolor, 3);
        assert_eq!(config.contrast, 0.25);
        assert_eq!(config.chroma_multiplier, 1.5);
        assert_eq!(config.toolbar_opacity, 70.0);
        assert!(!config.targets.konsole);
        assert_eq!(config.targets.konsole_opacity, 85.0);
        assert!(!config.targets.terminal);
        assert_eq!(config.targets.pywal_dark, Some(false));
        // One switch drives all three decoration targets.
        assert!(!config.targets.sierra_breeze_buttons);
        assert!(!config.targets.klassy_windeco_outline);
        assert!(!config.targets.kde_rounded_corners_outline);
        assert_eq!(
            config.targets.darker_window_list.as_deref(),
            Some("code foot")
        );
        assert_eq!(config.on_change_hook.as_deref(), Some("notify-send done"));
    }

    #[test]
    fn a_disabled_plugin_leaves_the_config_file_alone() {
        let paths = plugins_json(
            &root("disabled"),
            r#"{"material-you-colors": {"enabled": false, "settings": {"ncolor": 5}}}"#,
        );

        let mut config = Config::default();

        config.apply_plugin_settings(&paths);

        assert_eq!(config.ncolor, 0);
    }

    #[test]
    fn the_titlebar_switch_is_read_with_its_values_not_in_key_order() {
        // The switch is serialised *after* the values it governs, which is the
        // case an in-order loop would get wrong.
        let off = plugins_json(
            &root("titlebar-off"),
            r#"{"material-you-colors": {"settings": {
                "titlebarOpacity": 60,
                "titlebarOpacityDark": 40,
                "titlebarOpacityEnable": false
            }}}"#,
        );

        let mut config = Config::default();
        config.apply_plugin_settings(&off);

        assert_eq!(config.targets.titlebar_opacity, None);
        assert_eq!(config.targets.titlebar_opacity_dark, None);

        let on = plugins_json(
            &root("titlebar-on"),
            r#"{"material-you-colors": {"settings": {
                "titlebarOpacity": 60,
                "titlebarOpacityDark": 40,
                "titlebarOpacityEnable": true
            }}}"#,
        );

        let mut config = Config::default();
        config.apply_plugin_settings(&on);

        assert_eq!(config.targets.titlebar_opacity, Some(60.0));
        assert_eq!(config.targets.titlebar_opacity_dark, Some(40.0));
    }

    /// The GUI keys this port accepts, which is the contract with the plugin's
    /// `manifest.json` in the shell tree (`plugins/material-you-colors/`).
    ///
    /// Pinned as a list so that adding a match arm without adding the control, or
    /// the other way round, fails here instead of showing up as a
    /// "GUI setting: unknown key" warning in the journal.
    const GUI_KEYS: [&str; 20] = [
        "ncolor",
        "contrast",
        "chromaMultiplier",
        "toneMultiplier",
        "frameContrast",
        "toolbarOpacity",
        "toolbarOpacityDark",
        "terminal",
        "pywal",
        "pywalMode",
        "konsole",
        "konsoleOpacity",
        "konsoleOpacityDark",
        "konsoleBlur",
        "decorations",
        "titlebarOpacityEnable",
        "titlebarOpacity",
        "titlebarOpacityDark",
        "darkerWindowList",
        "onChangeHook",
    ];

    /// A value for each key that differs from the built-in default, so "this key
    /// did nothing" and "this key was already the default" cannot be confused.
    fn gui_value(key: &str) -> serde_json::Value {
        match key {
            "ncolor" => json!(2),
            "contrast" => json!(0.5),
            "chromaMultiplier" => json!(1.5),
            "toneMultiplier" => json!(0.75),
            "frameContrast" => json!(0.6),
            "toolbarOpacity" => json!(70),
            "toolbarOpacityDark" => json!(60),
            "konsoleOpacity" => json!(80),
            "konsoleOpacityDark" => json!(75),
            "titlebarOpacity" => json!(90),
            "titlebarOpacityDark" => json!(85),
            "pywalMode" => json!("dark"),
            "darkerWindowList" => json!("code"),
            "onChangeHook" => json!("true"),
            // On by default, so the interesting value is off.
            "terminal" | "pywal" | "konsole" | "decorations" => json!(false),
            // Off by default.
            "konsoleBlur" | "titlebarOpacityEnable" => json!(true),
            other => unreachable!("no test value for GUI key {other:?}"),
        }
    }

    #[test]
    fn every_gui_key_in_the_plugin_manifest_is_understood() {
        let settings: serde_json::Map<String, serde_json::Value> = GUI_KEYS
            .iter()
            .map(|key| ((*key).to_string(), gui_value(key)))
            .collect();

        let body = serde_json::to_string(&json!({
            PLUGIN_ID: { "enabled": true, "settings": settings }
        }))
        .expect("serialisable");

        let paths = plugins_json(&root("schema"), &body);
        let mut config = Config::default();

        // `apply_plugin_key` warns on an unknown key rather than failing, so the
        // assertion is on the effect: every key has to have changed something.
        config.apply_plugin_settings(&paths);

        assert_eq!(config.ncolor, 2);
        assert_eq!(config.contrast, 0.5);
        assert_eq!(config.chroma_multiplier, 1.5);
        assert_eq!(config.tone_multiplier, 0.75);
        assert_eq!(config.frame_contrast, 0.6);
        assert_eq!(config.toolbar_opacity, 70.0);
        assert_eq!(config.toolbar_opacity_dark, 60.0);
        assert_eq!(config.targets.konsole_opacity, 80.0);
        assert_eq!(config.targets.konsole_opacity_dark, 75.0);
        assert_eq!(config.targets.titlebar_opacity, Some(90.0));
        assert_eq!(config.targets.titlebar_opacity_dark, Some(85.0));
        assert_eq!(config.targets.pywal_dark, Some(true));
        assert_eq!(config.targets.darker_window_list.as_deref(), Some("code"));
        assert_eq!(config.on_change_hook.as_deref(), Some("true"));
        assert!(config.targets.konsole_blur);
        assert!(!config.targets.terminal);
        assert!(!config.targets.pywal);
        assert!(!config.targets.konsole);
        assert!(!config.targets.sierra_breeze_buttons);
        assert!(!config.targets.klassy_windeco_outline);
        assert!(!config.targets.kde_rounded_corners_outline);
    }

    #[test]
    fn a_missing_or_broken_plugins_file_is_not_an_error() {
        let mut config = Config::default();

        // No file at all.
        config.apply_plugin_settings(&Paths::under(root("no-file")));
        assert_eq!(config.ncolor, 0);

        // Not JSON.
        config.apply_plugin_settings(&plugins_json(&root("bad-json"), "{not json"));
        assert_eq!(config.ncolor, 0);

        // Valid JSON, no entry for us.
        config.apply_plugin_settings(&plugins_json(&root("other"), r#"{"dock": {}}"#));
        assert_eq!(config.ncolor, 0);

        // Our entry, but a value of the wrong type: warned about, others applied.
        config.apply_plugin_settings(&plugins_json(
            &root("wrong-type"),
            r#"{"material-you-colors": {"settings": {"ncolor": "three", "konsole": false}}}"#,
        ));
        assert_eq!(config.ncolor, 0);
        assert!(!config.targets.konsole);
    }
}
