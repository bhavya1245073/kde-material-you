//! A small, order- and comment-preserving reader/writer for the INI-ish files
//! KDE uses (`kdeglobals`, `*.colors`, `breezerc`, konsole profiles, ...).
//!
//! Nothing here tries to be a general INI implementation. It keeps the parts of
//! a file it does not understand verbatim, so merging a handful of keys into a
//! user's `kdeglobals` never loses their font, style or shortcut settings.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};

#[derive(Clone, Debug)]
enum Entry {
    /// `key=value`
    Pair { key: String, value: String },
    /// Comments and blank lines, kept exactly as they were read.
    Verbatim(String),
}

#[derive(Clone, Debug)]
struct Group {
    /// Group name without the enclosing brackets. Nested KDE groups keep their
    /// inner brackets, e.g. `Colors:Header][Inactive`.
    name: String,
    entries: Vec<Entry>,
}

#[derive(Clone, Debug, Default)]
pub struct Ini {
    /// Comments that appear before the first group.
    preamble: Vec<String>,
    groups: Vec<Group>,
}

impl Ini {
    pub fn new() -> Self {
        Self::default()
    }

    /// Read `path`, or return an empty document when it does not exist.
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();

        match fs::read_to_string(path) {
            Ok(text) => Ok(Self::parse(&text)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::new()),
            Err(err) => Err(err).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn parse(text: &str) -> Self {
        let mut ini = Self::new();

        for line in text.lines() {
            let trimmed = line.trim();

            if let Some(name) = trimmed
                .strip_prefix('[')
                .and_then(|rest| rest.strip_suffix(']'))
                .filter(|name| !name.is_empty())
            {
                ini.groups.push(Group {
                    name: name.to_string(),
                    entries: Vec::new(),
                });

                continue;
            }

            let entry = match trimmed.split_once('=') {
                Some((key, value)) if !trimmed.starts_with('#') && !trimmed.starts_with(';') => {
                    Entry::Pair {
                        key: key.trim().to_string(),
                        value: value.trim().to_string(),
                    }
                }
                _ => Entry::Verbatim(line.to_string()),
            };

            match ini.groups.last_mut() {
                Some(group) => group.entries.push(entry),
                None => {
                    if let Entry::Verbatim(line) = entry {
                        ini.preamble.push(line);
                    }
                }
            }
        }

        ini
    }

    pub fn has_group(&self, group: &str) -> bool {
        self.groups.iter().any(|candidate| candidate.name == group)
    }

    pub fn get(&self, group: &str, key: &str) -> Option<&str> {
        self.groups
            .iter()
            .find(|candidate| candidate.name == group)?
            .entries
            .iter()
            .rev()
            .find_map(|entry| match entry {
                Entry::Pair { key: k, value } if k == key => Some(value.as_str()),
                _ => None,
            })
    }

    /// Set `key` in `group`, creating either as needed. An existing key keeps
    /// its position in the file.
    pub fn set(&mut self, group: &str, key: &str, value: impl Into<String>) {
        let value = value.into();

        let group = match self
            .groups
            .iter_mut()
            .find(|candidate| candidate.name == group)
        {
            Some(group) => group,
            None => {
                self.groups.push(Group {
                    name: group.to_string(),
                    entries: Vec::new(),
                });

                self.groups.last_mut().expect("just pushed")
            }
        };

        for entry in &mut group.entries {
            if let Entry::Pair { key: k, value: v } = entry {
                if k == key {
                    *v = value;

                    return;
                }
            }
        }

        group.entries.push(Entry::Pair {
            key: key.to_string(),
            value,
        });
    }

    pub fn set_all<K, V>(&mut self, group: &str, pairs: impl IntoIterator<Item = (K, V)>)
    where
        K: AsRef<str>,
        V: Into<String>,
    {
        for (key, value) in pairs {
            self.set(group, key.as_ref(), value);
        }
    }

    /// Drop a single key. Returns whether it was there.
    pub fn remove(&mut self, group: &str, key: &str) -> bool {
        let Some(group) = self
            .groups
            .iter_mut()
            .find(|candidate| candidate.name == group)
        else {
            return false;
        };

        let before = group.entries.len();

        group
            .entries
            .retain(|entry| !matches!(entry, Entry::Pair { key: k, .. } if k == key));

        group.entries.len() != before
    }

    /// Every group and its key/value pairs, in file order. Comments are not
    /// included; this is for hashing and for copying groups between files.
    pub fn groups(&self) -> impl Iterator<Item = (&str, BTreeMap<&str, &str>)> {
        self.groups.iter().map(|group| {
            let pairs = group
                .entries
                .iter()
                .filter_map(|entry| match entry {
                    Entry::Pair { key, value } => Some((key.as_str(), value.as_str())),
                    Entry::Verbatim(_) => None,
                })
                .collect();

            (group.name.as_str(), pairs)
        })
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();

        for line in &self.preamble {
            out.push_str(line);
            out.push('\n');
        }

        for (index, group) in self.groups.iter().enumerate() {
            if index > 0 || !self.preamble.is_empty() {
                out.push('\n');
            }

            out.push('[');
            out.push_str(&group.name);
            out.push_str("]\n");

            for entry in &group.entries {
                match entry {
                    Entry::Pair { key, value } => {
                        out.push_str(key);
                        out.push('=');
                        out.push_str(value);
                        out.push('\n');
                    }
                    Entry::Verbatim(line) => {
                        let line = line.trim_end();

                        if !line.is_empty() {
                            out.push_str(line);
                            out.push('\n');
                        }
                    }
                }
            }
        }

        out
    }
}

/// Write `contents` to `path` atomically, creating parent directories.
pub fn write_atomic(path: impl AsRef<Path>, contents: &[u8]) -> Result<()> {
    let path = path.as_ref();

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }

    // The pid keeps two runs at once (the watcher and a manual invocation) from
    // renaming each other's half-written file away.
    let temporary = path.with_file_name(format!(
        ".{}.kmy-{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));

    {
        let mut file = fs::File::create(&temporary)
            .with_context(|| format!("creating {}", temporary.display()))?;

        file.write_all(contents)
            .and_then(|()| file.sync_all())
            .with_context(|| format!("writing {}", temporary.display()))?;
    }

    fs::rename(&temporary, path).with_context(|| format!("replacing {}", path.display()))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_comments_and_nested_groups() {
        let text = "# a comment\n[General]\nwidgetStyle=Breeze\n\n[Colors:Header][Inactive]\nBackgroundNormal=1,2,3\n";
        let ini = Ini::parse(text);

        assert!(ini.has_group("Colors:Header][Inactive"));
        assert_eq!(ini.get("General", "widgetStyle"), Some("Breeze"));
        assert!(ini.to_text().contains("[Colors:Header][Inactive]"));
        assert!(ini.to_text().contains("# a comment"));
    }

    #[test]
    fn set_keeps_unrelated_keys() {
        let mut ini = Ini::parse("[General]\nwidgetStyle=Breeze\nfont=Lexend\n");

        ini.set("General", "ColorScheme", "MaterialYouDark");

        let text = ini.to_text();

        assert!(text.contains("widgetStyle=Breeze"));
        assert!(text.contains("font=Lexend"));
        assert!(text.contains("ColorScheme=MaterialYouDark"));
    }

    #[test]
    fn remove_reports_whether_the_key_was_there() {
        let mut ini = Ini::parse("[General]\nAccentColor=1,2,3\nfont=Lexend\n");

        assert!(ini.remove("General", "AccentColor"));
        assert!(!ini.remove("General", "AccentColor"));
        assert!(!ini.remove("Nope", "AccentColor"));

        let text = ini.to_text();

        assert!(!text.contains("AccentColor"));
        assert!(text.contains("font=Lexend"));
    }
}
