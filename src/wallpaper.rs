//! Finding out what to generate colours from.
//!
//! Upstream only ever asks Plasma: it reads the wallpaper out of
//! `plasma-org.kde.plasma.desktop-appletsrc`, which means it does nothing at all
//! outside a Plasma session. This port asks the shell it is wired into first and
//! falls back to Plasma, so the same binary works under end4-pC on Hyprland and
//! under Plasma proper.
//!
//! The order is deliberate: an explicit colour beats an explicit wallpaper,
//! anything explicit beats what a session reports, and the shell's own config
//! beats the matugen state file because the state file lags a wallpaper change
//! by however long matugen takes.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::Value;

use crate::color::Color;
use crate::config::Config;
use crate::paths::Paths;
use crate::{debug_at, warn_at};

/// Extensions end4-pC accepts as a video wallpaper. There is nothing to score in
/// a video, so the thumbnail the shell generated beside it is used instead.
const VIDEO_EXTENSIONS: [&str; 5] = ["mp4", "webm", "mkv", "avi", "mov"];

/// What the palette is built from, and where it came from.
#[derive(Clone, Debug)]
pub struct Source {
    pub kind: Kind,
    /// For the log line and for `--verbose`.
    pub origin: &'static str,
}

#[derive(Clone, Debug)]
pub enum Kind {
    Image(PathBuf),
    Color(Color),
}

impl Source {
    /// What goes in pywal's `wallpaper` field: the image path, or the literal
    /// colour when there is no image.
    pub fn label(&self) -> String {
        match &self.kind {
            Kind::Image(path) => path.display().to_string(),
            Kind::Color(color) => color.hex(),
        }
    }
}

/// Somewhere a wallpaper path might come from, and what to call it in the log.
type Candidate = (&'static str, fn(&Paths) -> Option<PathBuf>);

/// Work out what to theme from, in the documented order.
pub fn resolve(config: &Config, paths: &Paths) -> Result<Source> {
    if let Some(color) = config.color {
        return Ok(Source {
            kind: Kind::Color(color),
            origin: "the configured colour",
        });
    }

    if let Some(path) = &config.wallpaper {
        // Explicit means explicit: a typo in `--wallpaper` should say so rather
        // than quietly theme from whatever the session happens to be showing.
        let path = usable_image(path, paths)
            .with_context(|| format!("the given wallpaper {}", path.display()))?;

        return Ok(Source {
            kind: Kind::Image(path),
            origin: "the given wallpaper",
        });
    }

    let candidates: [Candidate; 3] = [
        ("the shell's config", from_shell_config),
        ("the shell's wallpaper state", from_shell_state),
        ("Plasma's containments", from_plasma),
    ];

    for (origin, find) in candidates {
        let Some(path) = find(paths) else {
            continue;
        };

        match usable_image(&path, paths) {
            Ok(path) => {
                debug_at!("wallpaper from {origin}: {}", path.display());

                return Ok(Source {
                    kind: Kind::Image(path),
                    origin,
                });
            }
            Err(err) => warn_at!("{origin} names {}: {err}", path.display()),
        }
    }

    bail!(
        "nothing to theme from: pass --wallpaper or --color, or set [source] in {}",
        paths.config_file().display()
    )
}

/// Turn a wallpaper path into something that can actually be scored: check it
/// exists, and swap a video for the thumbnail the shell made of it.
fn usable_image(path: &Path, paths: &Paths) -> Result<PathBuf> {
    if is_video(path) {
        let thumbnail = shell_json(paths)
            .as_ref()
            .and_then(|json| json_string(json, &["background", "thumbnailPath"]))
            .map(PathBuf::from)
            .filter(|thumbnail| thumbnail.is_file());

        return match thumbnail {
            Some(thumbnail) => Ok(thumbnail),
            None => bail!("is a video and no thumbnail has been generated for it yet"),
        };
    }

    if !path.is_file() {
        bail!("is not a file");
    }

    Ok(path.to_path_buf())
}

fn is_video(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .is_some_and(|extension| VIDEO_EXTENSIONS.contains(&extension.as_str()))
}

fn shell_json(paths: &Paths) -> Option<Value> {
    let text = fs::read_to_string(paths.shell_config_file()).ok()?;

    match serde_json::from_str(&text) {
        Ok(json) => Some(json),
        Err(err) => {
            warn_at!(
                "{} is not valid JSON: {err}",
                paths.shell_config_file().display()
            );

            None
        }
    }
}

/// Walk a JSON object by key and return the string at the end of the path.
fn json_string(json: &Value, path: &[&str]) -> Option<String> {
    let mut current = json;

    for key in path {
        current = current.get(key)?;
    }

    let value = current.as_str()?;

    (!value.is_empty()).then(|| value.to_string())
}

fn from_shell_config(paths: &Paths) -> Option<PathBuf> {
    json_string(&shell_json(paths)?, &["background", "wallpaperPath"]).map(PathBuf::from)
}

fn from_shell_state(paths: &Paths) -> Option<PathBuf> {
    let text = fs::read_to_string(paths.shell_wallpaper_file()).ok()?;
    let path = text.trim();

    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// Plasma keeps one containment per screen, each with its own wallpaper plugin.
/// The group is
/// `[Containments][<n>][Wallpaper][org.kde.image][General]` with an `Image` key
/// holding a `file://` URL, or a directory when the slideshow plugin is in use.
fn from_plasma(paths: &Paths) -> Option<PathBuf> {
    let ini = crate::ini::Ini::load(paths.plasma_appletsrc()).ok()?;

    let mut found: Vec<(usize, PathBuf)> = Vec::new();

    for (group, pairs) in ini.groups() {
        if !group.starts_with("Containments][") || !group.contains("][Wallpaper][") {
            continue;
        }

        let Some(image) = pairs.get("Image").or_else(|| pairs.get("PreviewImage")) else {
            continue;
        };

        // `Containments][3][Wallpaper][org.kde.image][General` -> 3.
        let Some(index) = group
            .split("][")
            .nth(1)
            .and_then(|index| index.parse::<usize>().ok())
        else {
            continue;
        };

        found.push((index, PathBuf::from(strip_file_url(image))));
    }

    // Containment numbers are not screen numbers and are not contiguous, so the
    // `monitor` option indexes them in ascending order.
    found.sort_by_key(|(index, _)| *index);

    found
        .into_iter()
        .map(|(_, path)| path)
        .find(|path| path.is_file())
}

fn strip_file_url(value: &str) -> String {
    let value = value.trim();
    let path = value.strip_prefix("file://").unwrap_or(value);

    // KConfig escapes a leading `[` and `,` in values; a wallpaper path with
    // either in it is rare but cheap to handle.
    path.replace("\\,", ",")
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::ini::write_atomic;

    fn root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "kde-material-you-wallpaper-{}-{name}",
            std::process::id()
        ));

        let _ = fs::remove_dir_all(&root);

        root
    }

    fn image(path: &Path) {
        // A 1x1 PNG is enough: nothing in this module decodes it.
        write_atomic(path, b"not really a png").expect("writable");
    }

    #[test]
    fn a_colour_wins_over_everything_else() {
        let paths = Paths::under(root("colour"));
        let config = Config {
            color: Some("#5b7fbd".parse().unwrap()),
            wallpaper: Some(PathBuf::from("/definitely/missing.png")),
            ..Config::default()
        };

        let source = resolve(&config, &paths).expect("a colour needs nothing on disk");

        assert!(matches!(source.kind, Kind::Color(_)));
        assert_eq!(source.label(), "#5b7fbd");
    }

    #[test]
    fn an_explicit_wallpaper_that_is_missing_is_an_error() {
        let paths = Paths::under(root("missing"));
        let config = Config {
            wallpaper: Some(PathBuf::from("/definitely/missing.png")),
            ..Config::default()
        };

        let err = resolve(&config, &paths).expect_err("a typo must not be papered over");

        assert!(err.to_string().contains("missing.png"), "{err}");
    }

    #[test]
    fn the_shell_config_is_preferred_over_the_state_file() {
        let root = root("order");
        let paths = Paths::under(&root);
        let wanted = root.join("from-config.png");
        let other = root.join("from-state.png");

        image(&wanted);
        image(&other);

        write_atomic(
            paths.shell_config_file(),
            format!(
                r#"{{"background":{{"wallpaperPath":"{}"}}}}"#,
                wanted.display()
            )
            .as_bytes(),
        )
        .expect("writable");
        write_atomic(
            paths.shell_wallpaper_file(),
            other.display().to_string().as_bytes(),
        )
        .expect("writable");

        let source = resolve(&Config::default(), &paths).expect("the config names a real file");

        assert_eq!(source.origin, "the shell's config");
        assert!(matches!(source.kind, Kind::Image(path) if path == wanted));
    }

    #[test]
    fn a_video_wallpaper_falls_back_to_its_thumbnail() {
        let root = root("video");
        let paths = Paths::under(&root);
        let video = root.join("clip.mkv");
        let thumbnail = root.join("clip.mkv.jpg");

        image(&video);
        image(&thumbnail);

        write_atomic(
            paths.shell_config_file(),
            format!(
                r#"{{"background":{{"wallpaperPath":"{}","thumbnailPath":"{}"}}}}"#,
                video.display(),
                thumbnail.display()
            )
            .as_bytes(),
        )
        .expect("writable");

        let source = resolve(&Config::default(), &paths).expect("the thumbnail is there");

        assert!(matches!(source.kind, Kind::Image(path) if path == thumbnail));
    }

    #[test]
    fn plasma_containments_are_read_in_screen_order() {
        let root = root("plasma");
        let paths = Paths::under(&root);
        let first = root.join("one.png");

        image(&first);

        write_atomic(
            paths.plasma_appletsrc(),
            format!(
                "[Containments][12][Wallpaper][org.kde.image][General]\n\
                 Image=file://{}\n\
                 \n\
                 [Containments][3][Wallpaper][org.kde.image][General]\n\
                 Image=file:///definitely/missing.png\n",
                first.display()
            )
            .as_bytes(),
        )
        .expect("writable");

        // Containment 3 sorts first but names a file that is gone, so the
        // search moves on rather than failing.
        let source = resolve(&Config::default(), &paths).expect("containment 12 is usable");

        assert_eq!(source.origin, "Plasma's containments");
        assert!(matches!(source.kind, Kind::Image(path) if path == first));
    }

    #[test]
    fn with_nothing_to_go_on_it_says_so() {
        let paths = Paths::under(root("empty"));
        let err = resolve(&Config::default(), &paths).expect_err("an empty root has no wallpaper");

        assert!(err.to_string().contains("--wallpaper"), "{err}");
    }

    #[test]
    fn file_urls_lose_their_scheme() {
        assert_eq!(strip_file_url("file:///a/b.png"), "/a/b.png");
        assert_eq!(strip_file_url("  /a/b.png  "), "/a/b.png");
        assert_eq!(strip_file_url("file:///a/b\\,c.png"), "/a/b,c.png");
    }
}
