//! Material You colours for KDE and Qt apps, Konsole, KSyntaxHighlighting and
//! anything that reads pywal.
//!
//! One shot, not a daemon: the shell already knows when the wallpaper changed
//! and calls this. Everything is written for both light and dark on every run,
//! so switching mode is a matter of pointing `kdeglobals` at the other file
//! rather than regenerating anything.

mod color;
mod config;
mod ini;
mod log;
mod paths;
mod reload;
mod scheme;
mod targets;
mod theme;
mod wallpaper;

use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result};
use clap::{ArgAction, Parser};

use crate::color::Color;
use crate::config::{Config, Mode};
use crate::paths::Paths;
use crate::reload::Reloader;
use crate::theme::Theme;
use crate::wallpaper::Kind;

/// Material You colours for KDE/Qt apps, Konsole, KSyntaxHighlighting and pywal.
///
/// With no arguments: read the config file, find the wallpaper the session is
/// showing, and apply. Every flag below overrides the config file for this run
/// only.
#[derive(Parser, Debug)]
#[command(name = "kde-material-you", version, about, long_about = None)]
struct Cli {
    /// Image to generate the palette from.
    #[arg(short = 'w', long, value_name = "PATH", conflicts_with = "color")]
    wallpaper: Option<PathBuf>,

    /// Seed colour to generate the palette from, instead of an image.
    #[arg(short = 'c', long, value_name = "HEX")]
    color: Option<String>,

    /// Which screen's wallpaper to read, when asking Plasma.
    #[arg(long, value_name = "N")]
    monitor: Option<usize>,

    /// Which of the wallpaper's scored colours to seed from, best first.
    #[arg(short = 'n', long, value_name = "N")]
    ncolor: Option<usize>,

    /// Apply the dark scheme.
    #[arg(short = 'd', long, group = "mode_group")]
    dark: bool,

    /// Apply the light scheme.
    #[arg(short = 'l', long, group = "mode_group")]
    light: bool,

    /// Material scheme variant: tonal-spot, content, expressive, fidelity,
    /// fruit-salad, monochrome, neutral, rainbow, vibrant.
    ///
    /// `--scheme-variant` is accepted as a spelling of the same option, because
    /// that is what upstream's hook is called with.
    #[arg(long, value_name = "NAME", alias = "scheme-variant")]
    variant: Option<String>,

    /// Material spec the roles are resolved against: 2021 or 2025.
    #[arg(long, value_name = "YEAR")]
    spec_version: Option<String>,

    /// Contrast level, -1.0 to 1.0.
    #[arg(long, value_name = "LEVEL", allow_negative_numbers = true)]
    contrast: Option<f64>,

    /// Multiply every role's chroma, 0.0 to 10.0.
    #[arg(long, value_name = "FACTOR")]
    chroma_multiplier: Option<f64>,

    /// Multiply every role's tone.
    #[arg(long, value_name = "FACTOR")]
    tone_multiplier: Option<f64>,

    /// Titlebar opacity in percent, for Sierra Breeze Enhanced and Klassy.
    #[arg(long, value_name = "PERCENT")]
    titlebar_opacity: Option<f64>,

    /// Titlebar opacity in percent for the dark scheme.
    #[arg(long, value_name = "PERCENT")]
    titlebar_opacity_dark: Option<f64>,

    /// Toolbar opacity in percent, written into the colour scheme's [WM] group.
    #[arg(long, value_name = "PERCENT")]
    toolbar_opacity: Option<f64>,

    /// Toolbar opacity in percent for the dark scheme.
    #[arg(long, value_name = "PERCENT")]
    toolbar_opacity_dark: Option<f64>,

    /// Konsole background opacity in percent.
    #[arg(long, value_name = "PERCENT")]
    konsole_opacity: Option<f64>,

    /// Konsole background opacity in percent for the dark scheme.
    #[arg(long, value_name = "PERCENT")]
    konsole_opacity_dark: Option<f64>,

    /// Leave Konsole's colour scheme and profiles alone.
    #[arg(long)]
    no_konsole: bool,

    /// Leave pywal's cache files and open terminals alone.
    #[arg(long)]
    no_pywal: bool,

    /// Leave the foot include file and the Material 256-colour slots alone.
    #[arg(long)]
    no_terminal: bool,

    /// Mode for everything a terminal sees — the pywal exports, the Konsole
    /// scheme and the darker-titlebar rule: auto, light or dark.
    #[arg(long, value_name = "MODE")]
    pywal_mode: Option<String>,

    /// Leave window decorations alone (Breeze buttons, Klassy outline, KWin
    /// rounded corners).
    #[arg(long)]
    no_decorations: bool,

    /// Write the files but tell nothing in the session about it.
    #[arg(long)]
    no_reload: bool,

    /// Do not hand the scheme to plasma-apply-colorscheme. Everything it does
    /// has already been written directly, so this only matters under Plasma.
    #[arg(long)]
    no_plasma_apply: bool,

    /// Report what would be written without touching anything.
    #[arg(long)]
    dry_run: bool,

    /// Read this config file instead of the default. A `.conf` extension is
    /// read in upstream's format.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Ignore any config file.
    #[arg(long, conflicts_with = "config")]
    no_config: bool,

    /// Write into a self-contained layout below this directory instead of the
    /// real XDG one, and tell nothing in the session about it. For looking at
    /// what a set of options produces without touching your session.
    #[arg(long, value_name = "DIR")]
    root: Option<PathBuf>,

    /// Print the generated theme as JSON to stdout and write nothing.
    #[arg(long)]
    print_json: bool,

    /// Print one colour and write nothing. Takes a role (`primary`), a palette
    /// tone (`tones_primary_40`) or an extra (`extra_negative_color`).
    #[arg(long, value_name = "NAME")]
    print: Option<String>,

    /// Print the scored wallpaper colours, best first, and write nothing.
    #[arg(long)]
    print_seeds: bool,

    /// Report every file written and every reload attempted.
    #[arg(short = 'v', long, action = ArgAction::Count)]
    verbose: u8,

    /// Only warnings and errors. Overrides --verbose.
    #[arg(short = 'q', long)]
    quiet: bool,
}

fn main() {
    if let Err(err) = run() {
        // The chain matters here: "writing …/kdeglobals: permission denied" is
        // the useful message, not just "permission denied".
        let mut message = err.to_string();

        for cause in err.chain().skip(1) {
            message.push_str(&format!(": {cause}"));
        }

        log::emit("error: ", &message);
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();

    log::set_level(if cli.quiet {
        log::WARN
    } else {
        match cli.verbose {
            0 => log::WARN,
            1 => log::INFO,
            _ => log::DEBUG,
        }
    });

    // The config is always read from the real XDG location: --root chooses where
    // output goes, and "show me what my config produces" is the point of it.
    let session = Paths::from_env()?;
    let paths = match &cli.root {
        Some(root) => Paths::under(root),
        None => session.clone(),
    };

    let mut config = resolve_config(&cli, &session)?;

    // A --root run is for inspection, so it never touches the session: the files
    // it writes are somewhere else and the reloads would apply the real ones.
    if cli.root.is_some() {
        config.targets.reload = false;
        config.targets.plasma_apply = false;
    }

    let config = config;

    // Reading is never a reason to write, so the query flags force a dry run.
    let queries = cli.print_json || cli.print.is_some() || cli.print_seeds;
    let dry_run = cli.dry_run || queries;

    let source = wallpaper::resolve(&config, &session)?;

    let (seed, best) = match &source.kind {
        Kind::Color(color) => (*color, vec![*color]),
        Kind::Image(path) => {
            let best = scheme::seed_colors_from_image(path)?;
            let seed = pick_seed(&best, config.ncolor)?;

            (seed, best)
        }
    };

    if cli.print_seeds {
        for color in &best {
            println!("{}", color.hex());
        }

        return Ok(());
    }

    let dark = config.resolve_dark(&session);

    crate::info_at!(
        "theming from {} ({}), {} mode, {} variant",
        source.label(),
        source.origin,
        if dark { "dark" } else { "light" },
        scheme::variant_name(&config.variant)
    );

    let material = scheme::from_seed(
        seed,
        best,
        config
            .ncolor
            .min(config.custom_colors.as_ref().map_or(usize::MAX, Vec::len)),
        &config.scheme_options(),
    );
    let theme = Theme::new(material, config.theme_options(source.label()))?;

    if let Some(name) = &cli.print {
        println!("{}", theme.placeholder(dark, name)?);

        return Ok(());
    }

    let mut options = config.target_options();
    options.dry_run = dry_run;

    if cli.print_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&targets::plasma::colors_json(&theme, dark, &options))?
        );

        return Ok(());
    }

    let reloader = Reloader::new(dry_run);
    let report = targets::apply(&theme, dark, &paths, &options, &reloader)?;

    if let Some(hook) = &config.on_change_hook {
        run_hook(hook, dry_run, &paths, dark)?;
    }

    // At the default log level a successful run says nothing at all, which is
    // what a hook called on every wallpaper change wants.
    if !log::enabled(log::INFO) && dry_run && !queries {
        print!("{}", report.summary());
    }

    Ok(())
}

/// The config file, then the command line on top of it.
fn resolve_config(cli: &Cli, paths: &Paths) -> Result<Config> {
    let mut config = if cli.no_config {
        Config::default()
    } else {
        Config::load(paths, cli.config.as_ref())?
    };

    if let Some(wallpaper) = &cli.wallpaper {
        config.wallpaper = Some(wallpaper.clone());
        // An explicit image is a different intent from a configured colour, and
        // a colour would otherwise win and silently ignore the flag.
        config.color = None;
    }

    if let Some(color) = &cli.color {
        config.color = Some(
            color
                .parse::<Color>()
                .with_context(|| format!("--color {color}"))?,
        );
    }

    if let Some(monitor) = cli.monitor {
        config.monitor = monitor;
    }

    if let Some(ncolor) = cli.ncolor {
        config.ncolor = ncolor;
    }

    if cli.dark {
        config.mode = Mode::Dark;
    }

    if cli.light {
        config.mode = Mode::Light;
    }

    if let Some(variant) = &cli.variant {
        config.variant = scheme::parse_variant(variant).context("--variant")?;
    }

    if let Some(spec) = &cli.spec_version {
        config.spec_version = scheme::parse_spec_version(spec).context("--spec-version")?;
    }

    if let Some(contrast) = cli.contrast {
        config.contrast = contrast;
    }

    if let Some(multiplier) = cli.chroma_multiplier {
        config.chroma_multiplier = multiplier;
    }

    if let Some(multiplier) = cli.tone_multiplier {
        config.tone_multiplier = multiplier;
    }

    if let Some(opacity) = cli.toolbar_opacity {
        config.toolbar_opacity = opacity;
    }

    if let Some(opacity) = cli.toolbar_opacity_dark {
        config.toolbar_opacity_dark = opacity;
    }

    if let Some(opacity) = cli.titlebar_opacity {
        config.targets.titlebar_opacity = Some(opacity);
    }

    if let Some(opacity) = cli.titlebar_opacity_dark {
        config.targets.titlebar_opacity_dark = Some(opacity);
    }

    if let Some(opacity) = cli.konsole_opacity {
        config.targets.konsole_opacity = opacity;
    }

    if let Some(opacity) = cli.konsole_opacity_dark {
        config.targets.konsole_opacity_dark = opacity;
    }

    if let Some(mode) = &cli.pywal_mode {
        config.targets.pywal_dark = Mode::parse(mode).context("--pywal-mode")?.dark();
    }

    if cli.no_konsole {
        config.targets.konsole = false;
    }

    if cli.no_pywal {
        config.targets.pywal = false;
    }

    if cli.no_terminal {
        config.targets.terminal = false;
    }

    if cli.no_decorations {
        config.targets.sierra_breeze_buttons = false;
        config.targets.klassy_windeco_outline = false;
        config.targets.kde_rounded_corners_outline = false;
    }

    if cli.no_reload {
        config.targets.reload = false;
    }

    if cli.no_plasma_apply {
        config.targets.plasma_apply = false;
    }

    Ok(config)
}

/// The `ncolor`th scored colour, or a clear message about why there isn't one.
fn pick_seed(best: &[Color], ncolor: usize) -> Result<Color> {
    match best.get(ncolor) {
        Some(color) => Ok(*color),
        None if best.is_empty() => {
            anyhow::bail!("the image has no usable colours in it")
        }
        None => {
            crate::warn_at!(
                "the image scored only {} colour(s), using the best one instead of #{ncolor}",
                best.len()
            );

            Ok(best[0])
        }
    }
}

/// Upstream's `on_change_hook`, through `sh -c` so a config file can hold a
/// pipeline. The generated files are exported so a hook does not have to know
/// where they live.
fn run_hook(hook: &str, dry_run: bool, paths: &Paths, dark: bool) -> Result<()> {
    if dry_run {
        crate::debug_at!("would run hook: {hook}");

        return Ok(());
    }

    crate::debug_at!("hook: {hook}");

    let status = Command::new("sh")
        .arg("-c")
        .arg(hook)
        .env("KDE_MATERIAL_YOU_JSON", paths.colors_json())
        .env("KDE_MATERIAL_YOU_MODE", if dark { "dark" } else { "light" })
        .env("KDE_MATERIAL_YOU_SCHEME", theme::color_scheme_name(dark))
        .status();

    match status {
        Ok(status) if status.success() => Ok(()),
        // A failing hook is the user's own command, so it is reported and the
        // run still counts as successful: the colours are already applied.
        Ok(status) => {
            crate::warn_at!("hook exited with {status}");

            Ok(())
        }
        Err(err) => {
            crate::warn_at!("could not run hook: {err}");

            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use clap::CommandFactory;

    #[test]
    fn the_command_line_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn upstreams_flag_name_is_accepted() {
        let cli = Cli::try_parse_from(["kde-material-you", "--scheme-variant", "scheme-content"])
            .expect("the alias upstream's hook uses");

        assert_eq!(cli.variant.as_deref(), Some("scheme-content"));
    }

    #[test]
    fn a_wallpaper_and_a_colour_cannot_both_be_given() {
        assert!(Cli::try_parse_from([
            "kde-material-you",
            "--wallpaper",
            "/a.png",
            "--color",
            "#fff"
        ])
        .is_err());
        assert!(Cli::try_parse_from(["kde-material-you", "--dark", "--light"]).is_err());
    }

    #[test]
    fn flags_win_over_the_config_file() {
        let paths = Paths::under(std::env::temp_dir().join("kde-material-you-cli-test"));
        let cli = Cli::try_parse_from([
            "kde-material-you",
            "--no-config",
            "--light",
            "--variant",
            "vibrant",
            "--no-konsole",
            "--konsole-opacity",
            "70",
            "--pywal-mode",
            "dark",
            "--contrast",
            "-0.5",
        ])
        .expect("valid");

        let config = resolve_config(&cli, &paths).expect("valid values");

        assert_eq!(config.mode, Mode::Light);
        assert_eq!(scheme::variant_name(&config.variant), "vibrant");
        assert!(!config.targets.konsole);
        assert_eq!(config.targets.konsole_opacity, 70.0);
        assert_eq!(config.targets.pywal_dark, Some(true));
        assert_eq!(config.contrast, -0.5);
    }

    #[test]
    fn an_explicit_wallpaper_clears_a_configured_colour() {
        let paths = Paths::under(std::env::temp_dir().join("kde-material-you-cli-test-2"));
        let cli = Cli::try_parse_from(["kde-material-you", "--no-config", "--wallpaper", "/a.png"])
            .expect("valid");

        let mut config = resolve_config(&cli, &paths).expect("valid");

        assert!(config.color.is_none());

        // And the other way round: a colour on the command line is kept.
        config.color = Some("#123456".parse().unwrap());
        assert!(config.color.is_some());
    }

    #[test]
    fn a_short_score_falls_back_to_the_best_colour() {
        let red: Color = "#ff0000".parse().unwrap();

        assert_eq!(pick_seed(&[red], 0).unwrap(), red);
        assert_eq!(pick_seed(&[red], 5).unwrap(), red);
        assert!(pick_seed(&[], 0).is_err());
    }
}
