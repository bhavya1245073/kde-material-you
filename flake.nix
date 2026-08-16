{
  description = "Material You colours for KDE/Qt apps, Konsole, terminals and window decorations";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = {
    nixpkgs,
    flake-utils,
    ...
  }:
    flake-utils.lib.eachDefaultSystem (system: let
      pkgs = nixpkgs.legacyPackages.${system};
    in {
      packages = {
        kde-material-you = pkgs.callPackage ./default.nix {};
        default = pkgs.callPackage ./default.nix {};
      };

      devShells.default = pkgs.mkShell {
        packages = with pkgs; [
          cargo
          rustc
          rustfmt
          clippy
          rust-analyzer
          # What the binary shells out to, so `cargo run` behaves like the
          # wrapped build does.
          glib
          dbus
          kdePackages.kconfig
          jq
        ];
      };

      formatter = pkgs.alejandra;
    });
}
