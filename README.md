# kde-material-you

Generates a [Material You](https://m3.material.io/styles/color/system/overview)
palette from your wallpaper and applies it to KDE/Qt apps, Konsole, terminals,
window decorations and anything that reads pywal.

A Rust rewrite of [luisbocanegra/kde-material-you-colors][upstream]. One binary,
no runtime Python, no daemon, and no requirement that you run Plasma.

```
kde-material-you                       # theme from the current wallpaper
kde-material-you --color '#5b7fbd'     # theme from one colour
kde-material-you --print-json | jq .   # just show me the palette
```

[upstream]: https://github.com/luisbocanegra/kde-material-you-colors

## Why a rewrite

Upstream is good and this owes it everything — the colour maths, the file
formats, the choice of which KDE keys matter. But it wants `materialyoucolor`,
`dbus-python` and a live Plasma session, it runs as a daemon polling for
wallpaper changes, and it is not packaged in nixpkgs.

This one:

- **is a single static-ish binary.** No Python at runtime.
- **is a one-shot command.** Your wallpaper switcher already knows when the
  wallpaper changed; it can just run this. No daemon, no polling.
- **treats every external tool as optional.** A missing `gdbus`,
  `kwriteconfig6` or `plasma-apply-colorscheme` is a debug line, not a failure.
  The same build works under Plasma, under Hyprland, and inside a build sandbox.
- **writes light and dark on every run,** so switching mode reapplies rather
  than regenerates.
- **only edits a file if the app that owns it is installed.** No stray Konsole
  profiles on a machine without Konsole.

## What it writes

| Target | Path |
| --- | --- |
| Plasma/Qt colour schemes | `~/.local/share/color-schemes/MaterialYou{Light,Dark}*.colors` |
| Qt app colours | `~/.config/kdeglobals` — `[Colors:*]`, `[WM]`, `ColorScheme` |
| Konsole | `~/.local/share/konsole/*` |
| KSyntaxHighlighting | `~/.local/share/org.kde.syntax-highlighting/themes/material-you-*.theme` |
| pywal consumers | `~/.cache/wal/*` |
| foot | a palette file with both `[colors-dark]` and `[colors-light]` |
| open terminals | OSC escape sequences, including the 256-colour slots a prompt like Starship uses |
| Window decorations | Breeze, Sierra Breeze Enhanced, Klassy, KWin's rounded-corner outline |

A typical run writes about thirty files. It preserves order, comments and
unknown keys in every INI it touches, so a hand-set `widgetStyle` survives a
re-theme.

## Install

### Nix

```nix
{
  inputs.kde-material-you.url = "github:bhavya1245073/kde-material-you";

  # then, in a module
  environment.systemPackages = [inputs.kde-material-you.packages.${pkgs.system}.default];
}
```

Or without adding an input:

```sh
nix run github:bhavya1245073/kde-material-you -- --print-seeds
```

### Cargo

```sh
cargo install --git https://github.com/bhavya1245073/kde-material-you
```

You'll want `glib` (for `gdbus`/`gsettings`), `dbus` and `kconfig` (for
`kwriteconfig6`) on `PATH`. The Nix package wraps them in for you.

## Configuration

Four layers, each overriding the one before:

1. built-in defaults
2. `~/.config/kde-material-you/config.toml`, or upstream's
   `~/.config/kde-material-you-colors/config.conf` if that's what you have
3. the [end4-pC][end4] shell's `material-you-colors` plugin settings, from
   `~/.config/illogical-impulse/plugins.json` — so the settings have a GUI
   without this program shipping one
4. command-line flags

[end4]: https://github.com/bhavya1245073/end4-pC

```toml
# ~/.config/kde-material-you/config.toml
variant = "tonal-spot"      # content expressive fidelity monochrome neutral
                            # tonal-spot vibrant rainbow fruit-salad
ncolor = 0                  # which of the wallpaper's scored colours to use
contrast = 0.0              # -1.0 .. 1.0
chroma-multiplier = 1.0
tone-multiplier = 1.0

terminal = true
pywal = true
konsole = true
decorations = true

toolbar-opacity = 100
titlebar-opacity = 100
darker-window-list = "code foot"    # window classes that get a darker titlebar
on-change-hook = ""                 # runs with $KDE_MATERIAL_YOU_JSON set
```

Unknown keys warn and are ignored, so a config written for a newer version
never stops the current one from working.

## Trying things without touching your session

```sh
kde-material-you --print-seeds                   # the wallpaper's scored colours
kde-material-you --print primary                 # one role
kde-material-you --print tones_primary_40        # one palette tone
kde-material-you --print-json | jq .schemes.dark # the whole generated theme
kde-material-you --root /tmp/try -v              # write elsewhere, notify nothing
kde-material-you --color '#5b7fbd' --dry-run -vv # what it would do, and with what
```

`--root` redirects every output into a self-contained XDG layout and disables
the reloads, while still reading your real config — so "what does this setting
actually do" is answerable without repainting your desktop.

## How it's put together

Pure and effectful are kept apart, so the interesting part is testable:

| Module | Responsibility |
| --- | --- |
| `scheme.rs` | wallpaper or colour → Material palette |
| `theme.rs` | palette → theme data. Reads nothing, writes nothing, spawns nothing |
| `targets/` | one module per consumer; all writes go through a sink that does atomic writes and the "only if the app exists" rule |
| `reload.rs` | telling the running session, all best-effort |
| `config.rs` | the four layers above |
| `wallpaper.rs` | what to theme from: flag, shell config, matugen state, Plasma containments |

`cargo test` runs 58 tests, including one that pins the rendered output for a
fixed seed and one that pins the exact set of settings keys the GUI may send.

### Deliberate differences from upstream

Three, each recorded in the source at the point it matters, and each where
upstream's own output looks like a bug:

- a near-white cursor on a near-white light background
- the light syntax theme reading the dark palette's error colours
- a misplaced parenthesis in the linear→sRGB transfer

The last is available behind a `upstream-gamma-bug` cargo feature purely so a
differential test against upstream's Python can demand an exact match. Never
enable it in a real build; it darkens every blended colour.

## Development

This is developed inside a NixOS configuration and mirrored here with
`git subtree`, so the commit history mentions that repo.

```sh
cargo test
cargo clippy --all-targets
nix build
```

## License

MIT, same as upstream.
