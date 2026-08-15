# kde-material-you — Material You colours for KDE/Qt apps, Konsole,
# KSyntaxHighlighting, window decorations and terminals.
#
# A Rust rewrite of luisbocanegra/kde-material-you-colors, which is not in
# nixpkgs and whose Python needs materialyoucolor, dbus-python and a Plasma
# session to be present. This one is a single binary with no runtime Python.
#
# `material-colors` comes from a git revision rather than crates.io because the
# released version's 2025-spec getters carry an off-by-one that this port needs
# fixed; see the "Divergences" notes in src/scheme.rs.
{
  lib,
  rustPlatform,
  makeWrapper,
  glib,
  dbus,
  kdePackages,
}: let
  # Everything the binary shells out to. Each one is optional at runtime — a
  # missing tool is skipped with a debug line, not an error — but the binary is
  # called from shell scripts and from Quickshell, neither of which has a useful
  # PATH, so they are pinned here rather than in the module that installs it.
  # That also means `pkgs.kde-material-you` is correct on its own, which matters
  # because a Quickshell plugin can ask for it by name in `runtimeDeps`.
  #
  #   glib     gdbus (KConfig's ConfigChanged signal), gsettings (light/dark)
  #   dbus     dbus-send (KGlobalSettings, KWin, Konsole session profiles)
  #   kconfig  kwriteconfig6/kreadconfig6, the fallback when gdbus is missing
  #
  # plasma-apply-colorscheme is deliberately absent: everything it does has
  # already been written directly, and pulling plasma-workspace in for it would
  # dwarf this closure. Install it separately if you want that path.
  runtimeTools = [
    glib
    dbus
    kdePackages.kconfig
  ];
in
  rustPlatform.buildRustPackage {
    pname = "kde-material-you";
    version = "1.0.0";

    src = lib.cleanSourceWith {
      src = ./.;
      # Keep the store path free of the local dev tree, so a `cargo build` in the
      # working copy does not invalidate the derivation.
      filter = path: type: let
        name = baseNameOf path;
      in
        !(name == "target" && type == "directory") && name != "result" && name != ".direnv";
    };

    cargoLock = {
      lockFile = ./Cargo.lock;
      outputHashes = {
        "material-colors-0.5.0" = "sha256-BeRRcH2/YbqbhRSRsTOAEwxJoMfMG/ij3BkZdu5qqf0=";
      };
    };

    nativeBuildInputs = [makeWrapper];

    postInstall = ''
      wrapProgram "$out/bin/kde-material-you" \
        --suffix PATH : ${lib.escapeShellArg (lib.makeBinPath runtimeTools)}
    '';

    # The suite is pure: it renders into temporary directories and the reload
    # layer runs in dry-run mode, so no session bus is needed.
    doCheck = true;

    meta = {
      description = "Material You colours for KDE/Qt apps, Konsole, KSyntaxHighlighting and terminals";
      longDescription = ''
        Generates a Material You palette from a wallpaper (or a single colour) and
        applies it to Plasma/Qt colour schemes, kdeglobals, Konsole,
        KSyntaxHighlighting themes, Breeze/Klassy window decorations, pywal's
        cache files and foot's palette, then notifies the running session.

        A one-shot command rather than a daemon: the shell already knows when the
        wallpaper changed. Both light and dark are written on every run, so
        switching mode does not regenerate anything.

        Settings are layered: built-in defaults, then a TOML config file, then the
        end4-pC shell's `material-you-colors` plugin settings, then the command
        line.
      '';
      homepage = "https://github.com/luisbocanegra/kde-material-you-colors";
      license = lib.licenses.mit;
      mainProgram = "kde-material-you";
      platforms = lib.platforms.linux;
    };
  }
