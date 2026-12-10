{
  description = "lakeija: a coding agent whose only tool is a virtual bash";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { nixpkgs, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "x86_64-darwin"
        "aarch64-darwin"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          packages = [
            pkgs.cargo
            pkgs.rustc
            pkgs.clippy
            pkgs.rustfmt
            pkgs.rust-analyzer
            pkgs.git
            # The polyglot exercises' tests, run by `lakeija-evals sandbox-test python`.
            (pkgs.python3.withPackages (ps: [ ps.pytest ]))
          ]
          # The jail of the `git` command; bubblewrap does not build on Darwin.
          ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [ pkgs.bubblewrap ];
          RUST_SRC_PATH = pkgs.rustPlatform.rustLibSrc;
          # A compile cache shared by the Rust projects on a machine. Only where kache
          # is installed; a value that is already set wins.
          shellHook = ''
            kache=
            if command -v kache >/dev/null 2>&1; then
              kache=kache
            elif [ -x "$HOME/.cargo/bin/kache" ]; then
              kache="$HOME/.cargo/bin/kache"
            fi
            if [ -n "$kache" ]; then
              export RUSTC_WRAPPER="''${RUSTC_WRAPPER-$kache}"
              export KACHE_CACHE_DIR="''${KACHE_CACHE_DIR:-$HOME/.cache/kache}"
              export KACHE_MAX_SIZE="''${KACHE_MAX_SIZE:-20GiB}"
              export KACHE_AUTO_RECOVER_MIN_FREE_BYTES="''${KACHE_AUTO_RECOVER_MIN_FREE_BYTES:-4GiB}"
            fi
            unset kache
          '';
        };
      });
    };
}
