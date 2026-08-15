//! Telling the running session that the colours changed.
//!
//! Upstream does this with the `dbus-python` bindings and `plasma-apply-colorscheme`,
//! which makes it a hard dependency on a Plasma session. Everything here is
//! best-effort instead: each helper looks for the tool it needs, does nothing
//! (bar a debug line) when it is missing, and never fails the run. That is what
//! lets the same binary work under Plasma, under a bare Wayland compositor with
//! only Qt apps installed, and inside a build sandbox with no session bus.
//!
//! The one non-obvious part is [`Reloader::kconfig_changed`]. KConfig's own
//! change notification is a D-Bus signal whose argument is a
//! `QHash<QString, QByteArrayList>`; Qt marshals `QByteArray` as `ay`, so the
//! signature is `a{saay}`. `gdbus emit` can send that, but its bytestring
//! literals (`b'…'`) carry a trailing NUL that Qt would keep inside the
//! `QByteArray`, so the key names are spelled out as explicit byte arrays.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::{debug_at, warn_at};

/// One KConfig group and the keys that changed in it.
pub type Changes = Vec<(String, Vec<String>)>;

#[derive(Clone, Copy, Debug, Default)]
pub struct Reloader {
    /// Report what would be done without touching the session.
    pub dry_run: bool,
}

impl Reloader {
    pub fn new(dry_run: bool) -> Self {
        Self { dry_run }
    }

    /// Emit KConfig's `ConfigChanged` signal for `file` (`"kdeglobals"`), so
    /// every `KConfigWatcher` in the session re-reads it.
    ///
    /// Falls back to `kwriteconfig6 --notify`, which re-writes one key through
    /// Qt and lets Qt emit the signal, when `gdbus` is missing.
    pub fn kconfig_changed(&self, file: &str, changes: &Changes) -> bool {
        if changes.is_empty() {
            return false;
        }

        let dict: Vec<String> = changes
            .iter()
            .map(|(group, keys)| {
                let keys: Vec<String> = keys.iter().map(|key| byte_array(key)).collect();

                format!("'{}': [{}]", group.replace('\'', ""), keys.join(", "))
            })
            .collect();

        let argument = format!("@a{{saay}} {{{}}}", dict.join(", "));

        if self.run(
            "gdbus",
            &[
                "emit",
                "--session",
                "--object-path",
                &format!("/{file}"),
                "--signal",
                "org.kde.kconfig.notify.ConfigChanged",
                &argument,
            ],
        ) {
            return true;
        }

        // Second chance: let Qt build the signal for us. KConfig only emits for
        // values that actually changed, so the real value is written twice, with
        // an empty one in between.
        let Some((group, keys)) = changes.first() else {
            return false;
        };
        let Some(key) = keys.first() else {
            return false;
        };

        let Some(value) = self.output(
            "kreadconfig6",
            &["--file", file, "--group", group, "--key", key],
        ) else {
            return false;
        };

        self.run(
            "kwriteconfig6",
            &["--file", file, "--group", group, "--key", key, ""],
        );

        self.run(
            "kwriteconfig6",
            &[
                "--notify",
                "--file",
                file,
                "--group",
                group,
                "--key",
                key,
                value.trim(),
            ],
        )
    }

    /// The pre-KF6 palette change broadcast. Some Qt apps and older styles
    /// still only listen to this one.
    pub fn kglobalsettings_palette_changed(&self) -> bool {
        self.run(
            "dbus-send",
            &[
                "--session",
                "--type=signal",
                "/KGlobalSettings",
                "org.kde.KGlobalSettings.notifyChange",
                "int32:0",
                "int32:0",
            ],
        )
    }

    /// `plasma-apply-colorscheme`, when running an actual Plasma session.
    /// Everything it does has already been written directly; this only exists so
    /// that Plasma's own bookkeeping agrees with us.
    pub fn plasma_apply_colorscheme(&self, scheme: &Path) -> bool {
        if !desktop_is_kde() {
            debug_at!("not a Plasma session, skipping plasma-apply-colorscheme");

            return false;
        }

        self.run("plasma-apply-colorscheme", &[&scheme.to_string_lossy()])
    }

    pub fn kwin_reconfigure(&self) -> bool {
        self.dbus_call("org.kde.KWin", "/KWin", "org.kde.KWin.reconfigure", &[])
    }

    /// KWin's cross-fade, so a colour change is not a hard cut.
    pub fn kwin_blend_changes(&self) -> bool {
        self.dbus_call(
            "org.kde.KWin",
            "/org/kde/KWin/BlendChanges",
            "org.kde.KWin.BlendChanges.start",
            &[],
        )
    }

    /// Klassy caches decoration colours and only drops the cache on this signal.
    pub fn klassy_update_decoration_cache(&self) -> bool {
        self.run(
            "dbus-send",
            &[
                "--session",
                "--type=signal",
                "/KlassyDecoration",
                "org.kde.Klassy.Style.updateDecorationColorCache",
            ],
        )
    }

    pub fn kde_rounded_corners_reload(&self) -> bool {
        self.dbus_call(
            "org.kde.KWin",
            "/Effects",
            "org.kde.kwin.Effects.reconfigureEffect",
            &["string:kwin4_effect_shapecorners"],
        )
    }

    // -- Konsole ----------------------------------------------------------

    /// Every running Konsole window's bus name.
    pub fn konsole_services(&self) -> Vec<String> {
        let Some(names) = self.output(
            "dbus-send",
            &[
                "--session",
                "--print-reply",
                "--dest=org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus.ListNames",
            ],
        ) else {
            return Vec::new();
        };

        quoted_strings(&names)
            .into_iter()
            .filter(|name| name.starts_with("org.kde.konsole"))
            .collect()
    }

    /// The `/Sessions/N` object paths of one Konsole window.
    pub fn konsole_sessions(&self, service: &str) -> Vec<String> {
        let Some(xml) = self.output(
            "dbus-send",
            &[
                "--session",
                "--print-reply",
                &format!("--dest={service}"),
                "/Sessions",
                "org.freedesktop.DBus.Introspectable.Introspect",
            ],
        ) else {
            return Vec::new();
        };

        // The reply is one big quoted XML string; the children are <node name="1"/>.
        xml.split("<node name=\"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .filter(|name| name.chars().all(|c| c.is_ascii_digit()))
            .map(|name| format!("/Sessions/{name}"))
            .collect()
    }

    pub fn konsole_profile(&self, service: &str, session: &str) -> Option<String> {
        let reply = self.output(
            "dbus-send",
            &[
                "--session",
                "--print-reply",
                &format!("--dest={service}"),
                session,
                "org.kde.konsole.Session.profile",
            ],
        )?;

        quoted_strings(&reply).into_iter().next()
    }

    pub fn konsole_set_profile(&self, service: &str, session: &str, profile: &str) -> bool {
        self.run(
            "dbus-send",
            &[
                "--session",
                &format!("--dest={service}"),
                session,
                "org.kde.konsole.Session.setProfile",
                &format!("string:{profile}"),
            ],
        )
    }

    // -- Terminals --------------------------------------------------------

    /// Write `sequences` to every pseudo terminal of this user, which is how a
    /// palette reaches terminals that are already open.
    pub fn send_terminal_sequences(&self, sequences: &str) -> usize {
        if self.dry_run {
            debug_at!("would send escape sequences to open terminals");

            return 0;
        }

        let Ok(entries) = fs::read_dir("/dev/pts") else {
            return 0;
        };

        let mut sent = 0;

        for entry in entries.flatten() {
            let path = entry.path();

            if path.file_name() == Some(OsStr::new("ptmx")) {
                continue;
            }

            // Writing to another user's terminal is denied, which is fine.
            if fs::write(&path, sequences).is_ok() {
                sent += 1;
            }
        }

        debug_at!("sent escape sequences to {sent} terminal(s)");

        sent
    }

    // -- Plumbing ---------------------------------------------------------

    fn dbus_call(&self, dest: &str, path: &str, method: &str, args: &[&str]) -> bool {
        let mut argv = vec![
            "--session".to_string(),
            format!("--dest={dest}"),
            path.to_string(),
            method.to_string(),
        ];

        argv.extend(args.iter().map(|arg| (*arg).to_string()));

        let argv: Vec<&str> = argv.iter().map(String::as_str).collect();

        self.run("dbus-send", &argv)
    }

    fn run(&self, program: &str, args: &[&str]) -> bool {
        if find_in_path(program).is_none() {
            debug_at!("{program} not found, skipping");

            return false;
        }

        if self.dry_run {
            debug_at!("would run: {program} {}", args.join(" "));

            return true;
        }

        debug_at!("running: {program} {}", args.join(" "));

        match Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
        {
            Ok(output) if output.status.success() => true,
            Ok(output) => {
                debug_at!(
                    "{program} exited with {}: {}",
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim()
                );

                false
            }
            Err(error) => {
                warn_at!("could not run {program}: {error}");

                false
            }
        }
    }

    fn output(&self, program: &str, args: &[&str]) -> Option<String> {
        capture(program, args)
    }
}

/// Run `program` and return its standard output, or `None` when it is not
/// installed or exits non-zero.
pub fn capture(program: &str, args: &[&str]) -> Option<String> {
    if find_in_path(program).is_none() {
        debug_at!("{program} not found, skipping");

        return None;
    }

    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;

    if !output.status.success() {
        debug_at!("{program} exited with {}", output.status);

        return None;
    }

    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `[0x43, 0x6f, …]`, the NUL-free spelling of a GVariant `ay`.
fn byte_array(text: &str) -> String {
    let bytes: Vec<String> = text
        .as_bytes()
        .iter()
        .map(|byte| format!("0x{byte:02x}"))
        .collect();

    format!("[{}]", bytes.join(", "))
}

/// Every `"…"` in a `dbus-send --print-reply` transcript.
fn quoted_strings(reply: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = reply;

    while let Some(start) = rest.find('"') {
        rest = &rest[start + 1..];

        let Some(end) = rest.find('"') else { break };

        out.push(rest[..end].to_string());
        rest = &rest[end + 1..];
    }

    out
}

pub fn desktop_is_kde() -> bool {
    env::var("XDG_CURRENT_DESKTOP")
        .map(|value| {
            value
                .split(':')
                .any(|part| part.eq_ignore_ascii_case("KDE"))
        })
        .unwrap_or(false)
}

pub fn find_in_path(program: &str) -> Option<PathBuf> {
    if program.contains('/') {
        let path = PathBuf::from(program);

        return path.is_file().then_some(path);
    }

    env::var_os("PATH").and_then(|paths| {
        env::split_paths(&paths)
            .map(|dir| dir.join(program))
            .find(|candidate| candidate.is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_names_become_nul_free_byte_arrays() {
        assert_eq!(byte_array("ABC"), "[0x41, 0x42, 0x43]");
    }

    #[test]
    fn dbus_replies_give_up_their_strings() {
        let reply = "   array [\n      string \"org.kde.konsole-1\"\n      string \"a.b\"\n   ]\n";

        assert_eq!(quoted_strings(reply), ["org.kde.konsole-1", "a.b"]);
    }

    #[test]
    fn a_dry_run_reports_without_running_anything() {
        let reloader = Reloader::new(true);
        let changes = vec![("General".to_string(), vec!["ColorScheme".to_string()])];

        // True when gdbus exists, false when it does not; either way nothing ran.
        let _ = reloader.kconfig_changed("kdeglobals", &changes);
        assert_eq!(reloader.send_terminal_sequences("\x1b]11;#000000\x1b\\"), 0);
    }

    #[test]
    fn a_program_that_cannot_exist_is_not_in_path() {
        assert!(find_in_path("kde-material-you-definitely-not-installed").is_none());
    }
}
