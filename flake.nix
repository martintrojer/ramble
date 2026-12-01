{
  description = "ramble: A read-only TUI markdown reader with a built-in notebook index.";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  outputs =
    { self, nixpkgs }:
    let
      ramble-package =
        {
          lib,
          stdenv,
          rustPlatform,
          sqlite,
          git,
          tmux,
        }:
        rustPlatform.buildRustPackage {
          pname = "ramble";
          version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package.version;

          src = lib.fileset.toSource {
            root = ./.;
            fileset = lib.fileset.unions [
              ./src
              ./tests
              ./config.default.toml
              ./Cargo.toml
              ./Cargo.lock
              ./README.md
              ./LICENSE
            ];
          };

          cargoLock = {
            lockFile = ./Cargo.lock;
          };

          strictDeps = true;

          buildInputs = [ sqlite ];

          nativeCheckInputs = [ git ] ++ lib.optional stdenv.hostPlatform.isLinux tmux;

          preCheck = ''
            export HOME="$(mktemp -d)"
            export MDROOTS_CACHE_DIR="$(mktemp -d)"
            export TMUX_TMPDIR="$(mktemp -d)"
            export TERM=xterm-256color
          '';

          postInstall = ''
            # fake-lsp is a test helper binary used by tests/lsp.rs, not part of the release.
            rm -f $out/bin/fake-lsp
          '';

          meta = {
            description = "Read-only TUI markdown reader with a built-in notebook index";
            homepage = "https://github.com/martintrojer/ramble";
            license = lib.licenses.mit;
            mainProgram = "ramble";
            platforms = lib.platforms.unix;
          };
        };

      inherit (nixpkgs) lib;
      systems = lib.systems.flakeExposed;
      forAllSystems = lib.genAttrs systems;
      nixpkgsFor = forAllSystems (system: nixpkgs.legacyPackages.${system});
    in
    {
      checks = forAllSystems (system: {
        inherit (self.packages.${system}) ramble ramble-debug;
      });

      devShells = forAllSystems (
        system:
        let
          pkgs = nixpkgsFor.${system};
        in
        {
          default = pkgs.mkShell {
            packages = [
              pkgs.rustc
              pkgs.cargo
              pkgs.clippy
              pkgs.rustfmt
              pkgs.git
              pkgs.tmux
            ];
          };
        }
      );

      formatter = forAllSystems (system: nixpkgsFor.${system}.nixfmt);

      packages = forAllSystems (
        system:
        let
          ramble = nixpkgsFor.${system}.callPackage ramble-package { };
        in
        {
          inherit ramble;
          ramble-debug = ramble.overrideAttrs (
            newAttrs: oldAttrs: {
              pname = oldAttrs.pname + "-debug";
              cargoBuildType = "debug";
              cargoCheckType = newAttrs.cargoBuildType;
              dontStrip = true;
            }
          );
          default = ramble;
        }
      );

      overlays.default = final: _: {
        ramble = final.callPackage ramble-package { };
      };
    };
}
