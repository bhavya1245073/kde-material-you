//! Where everything is read from and written to.
//!
//! Upstream hardcodes `$HOME/.config` and `$HOME/.local/share`. This honours the
//! XDG base directory variables instead, which is what makes the port behave on
//! a machine that moves them, and lets the tests point the whole layout at a
//! temporary directory.

use std::env;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Plasma colour scheme (and file) names.
pub const LIGHT_SCHEME: &str = "MaterialYouLight";
pub const DARK_SCHEME: &str = "MaterialYouDark";

/// Konsole colour scheme names. The alternate is a byte-identical copy under a
/// different name: Konsole only re-reads a scheme when the name changes, so the
/// profile switch has to have somewhere to switch *to*.
pub const KONSOLE_SCHEME: &str = "MaterialYou";
pub const KONSOLE_SCHEME_ALT: &str = "MaterialYouAlt";
pub const KONSOLE_TEMP_PROFILE: &str = "TempMyou";
pub const KONSOLE_FALLBACK_PROFILE: &str = "Profile 1";

/// The KSyntaxHighlighting theme file stems.
pub const KSYNTAX_LIGHT: &str = "material-you-light";
pub const KSYNTAX_DARK: &str = "material-you-dark";

#[derive(Clone, Debug)]
pub struct Paths {
    config: PathBuf,
    data: PathBuf,
    cache: PathBuf,
    state: PathBuf,
    runtime: PathBuf,
    temporary: PathBuf,
}

impl Paths {
    /// The real layout, from the XDG variables with the usual fallbacks.
    pub fn from_env() -> Result<Self> {
        let home = env::var_os("HOME")
            .map(PathBuf::from)
            .context("HOME is not set")?;

        let dir = |var: &str, default: &str| -> PathBuf {
            match env::var_os(var) {
                Some(value) if !value.is_empty() => PathBuf::from(value),
                _ => home.join(default),
            }
        };

        Ok(Self {
            config: dir("XDG_CONFIG_HOME", ".config"),
            data: dir("XDG_DATA_HOME", ".local/share"),
            cache: dir("XDG_CACHE_HOME", ".cache"),
            state: dir("XDG_STATE_HOME", ".local/state"),
            runtime: match env::var_os("XDG_RUNTIME_DIR") {
                Some(value) if !value.is_empty() => PathBuf::from(value),
                _ => env::temp_dir(),
            },
            temporary: env::temp_dir(),
        })
    }

    /// A self-contained layout below `root`, for tests and `--root` runs.
    pub fn under(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref();

        Self {
            config: root.join("config"),
            data: root.join("share"),
            cache: root.join("cache"),
            state: root.join("state"),
            runtime: root.join("run"),
            temporary: root.join("tmp"),
        }
    }

    // -- Configuration ----------------------------------------------------

    /// This port's own config file.
    pub fn config_file(&self) -> PathBuf {
        self.config.join("kde-material-you/config.toml")
    }

    /// Upstream's config file, read when ours does not exist.
    pub fn upstream_config_file(&self) -> PathBuf {
        self.config.join("kde-material-you-colors/config.conf")
    }

    // -- The shell this port is wired into --------------------------------

    /// end4-pC's own config, whose `background.wallpaperPath` is the wallpaper
    /// the session is actually showing.
    pub fn shell_config_file(&self) -> PathBuf {
        self.config.join("illogical-impulse/config.json")
    }

    /// Per-plugin settings, written by the shell's Settings GUI. The
    /// `material-you-colors` plugin's entry is this port's GUI layer; see
    /// [`crate::config`].
    pub fn shell_plugins_file(&self) -> PathBuf {
        self.config.join("illogical-impulse/plugins.json")
    }

    /// The file matugen's `wallpaper.txt` template writes, a second opinion for
    /// when the shell config has no wallpaper recorded yet.
    pub fn shell_wallpaper_file(&self) -> PathBuf {
        self.state
            .join("quickshell/user/generated/wallpaper/path.txt")
    }

    // -- Plasma / Qt ------------------------------------------------------

    /// Where Plasma keeps the desktop containments, and with them the wallpaper
    /// of each screen.
    pub fn plasma_appletsrc(&self) -> PathBuf {
        self.config.join("plasma-org.kde.plasma.desktop-appletsrc")
    }

    pub fn color_schemes_dir(&self) -> PathBuf {
        self.data.join("color-schemes")
    }

    /// `…/color-schemes/MaterialYouDark<suffix>.colors`.
    pub fn plasma_scheme(&self, dark: bool, suffix: &str) -> PathBuf {
        let name = if dark { DARK_SCHEME } else { LIGHT_SCHEME };

        self.color_schemes_dir()
            .join(format!("{name}{suffix}.colors"))
    }

    pub fn kdeglobals(&self) -> PathBuf {
        self.config.join("kdeglobals")
    }

    pub fn kwinrc(&self) -> PathBuf {
        self.config.join("kwinrc")
    }

    pub fn kwinrulesrc(&self) -> PathBuf {
        self.config.join("kwinrulesrc")
    }

    // -- Window decorations ----------------------------------------------

    pub fn breezerc(&self) -> PathBuf {
        self.config.join("breezerc")
    }

    pub fn sierra_breeze_enhanced_rc(&self) -> PathBuf {
        self.config.join("sierrabreezeenhancedrc")
    }

    pub fn klassyrc(&self) -> PathBuf {
        self.config.join("klassy/klassyrc")
    }

    // -- Konsole ----------------------------------------------------------

    pub fn konsole_dir(&self) -> PathBuf {
        self.data.join("konsole")
    }

    pub fn konsole_scheme(&self, name: &str) -> PathBuf {
        self.konsole_dir().join(format!("{name}.colorscheme"))
    }

    pub fn konsole_profile(&self, name: &str) -> PathBuf {
        self.konsole_dir().join(format!("{name}.profile"))
    }

    pub fn konsolerc(&self) -> PathBuf {
        self.config.join("konsolerc")
    }

    /// The profile name the last reload switched to, so a shell rc file can
    /// pick it up for newly opened sessions.
    pub fn konsole_active_profile(&self) -> PathBuf {
        self.runtime.join("kde-material-you-konsole-profile")
    }

    // -- KSyntaxHighlighting ---------------------------------------------

    pub fn ksyntax_themes_dir(&self) -> PathBuf {
        self.data.join("org.kde.syntax-highlighting/themes")
    }

    pub fn ksyntax_theme(&self, dark: bool) -> PathBuf {
        let stem = if dark { KSYNTAX_DARK } else { KSYNTAX_LIGHT };

        self.ksyntax_themes_dir().join(format!("{stem}.theme"))
    }

    // -- pywal ------------------------------------------------------------

    /// pywal's cache directory, which is where every pywal consumer looks.
    pub fn wal_dir(&self) -> PathBuf {
        self.cache.join("wal")
    }

    pub fn wal_file(&self, name: &str) -> PathBuf {
        self.wal_dir().join(name)
    }

    // -- Terminals --------------------------------------------------------

    /// The palette foot pulls in with `include=`.
    ///
    /// It lives under the shell's generated state rather than in `~/.config`
    /// because it is generated output, and because that is the path foot is
    /// already pointed at by this configuration.
    pub fn foot_theme(&self) -> PathBuf {
        self.state
            .join("quickshell/user/generated/terminal/foot-theme.ini")
    }

    // -- Our own state ----------------------------------------------------

    pub fn own_state_dir(&self) -> PathBuf {
        self.state.join("kde-material-you")
    }

    /// The full generated scheme, for anything that wants to read the colours
    /// back (Quickshell, scripts, the GUI).
    pub fn colors_json(&self) -> PathBuf {
        self.own_state_dir().join("colors.json")
    }

    /// Upstream wrote its JSON to `$TMPDIR/kde-material-you-colors-$USER.json`.
    /// Anything that still looks there keeps working.
    pub fn legacy_colors_json(&self) -> Option<PathBuf> {
        let user = env::var("USER").ok()?;

        Some(
            self.temporary
                .join(format!("kde-material-you-colors-{user}.json")),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rooted_layout_keeps_everything_inside_it() {
        let paths = Paths::under("/tmp/root");

        assert_eq!(
            paths.plasma_scheme(true, "_darker_titlebar"),
            Path::new("/tmp/root/share/color-schemes/MaterialYouDark_darker_titlebar.colors")
        );
        assert_eq!(
            paths.konsole_scheme(KONSOLE_SCHEME_ALT),
            Path::new("/tmp/root/share/konsole/MaterialYouAlt.colorscheme")
        );
        assert_eq!(
            paths.ksyntax_theme(false),
            Path::new(
                "/tmp/root/share/org.kde.syntax-highlighting/themes/material-you-light.theme"
            )
        );
        assert_eq!(
            paths.klassyrc(),
            Path::new("/tmp/root/config/klassy/klassyrc")
        );
        assert_eq!(
            paths.wal_file("colors.sh"),
            Path::new("/tmp/root/cache/wal/colors.sh")
        );
    }
}
