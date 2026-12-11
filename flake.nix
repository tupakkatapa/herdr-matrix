{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";
    flake-parts.url = "github:hercules-ci/flake-parts";
    git-hooks.url = "github:cachix/git-hooks.nix";
    git-hooks.inputs.nixpkgs.follows = "nixpkgs";
    treefmt-nix.url = "github:numtide/treefmt-nix";
    treefmt-nix.inputs.nixpkgs.follows = "nixpkgs";
    # RustSec's advisories, pinned: `checks.audit` reads them offline
    advisory-db = {
      url = "github:rustsec/advisory-db";
      flake = false;
    };
  };

  outputs = { self, ... } @inputs:
    inputs.flake-parts.lib.mkFlake { inherit inputs; } {
      systems = inputs.nixpkgs.lib.systems.flakeExposed;
      imports = [
        inputs.git-hooks.flakeModule
        inputs.treefmt-nix.flakeModule
      ];

      perSystem =
        { self'
        , pkgs
        , config
        , ...
        }:
        {
          # Code formatter -> 'nix fmt'
          treefmt.config = {
            projectRootFile = "flake.nix";
            flakeFormatter = true;
            flakeCheck = true;
            programs = {
              nixpkgs-fmt.enable = true;
              deadnix.enable = true;
              statix.enable = true;
              rustfmt.enable = true;
              taplo.enable = true;
            };
          };

          # Pre-commit hooks
          pre-commit.check.enable = false;
          pre-commit.settings.hooks = {
            treefmt = {
              enable = true;
              package = config.treefmt.build.wrapper;
            };
            pedantic-clippy = {
              enable = true;
              entry = "cargo clippy --all-targets -- -D clippy::pedantic -D clippy::cognitive_complexity";
              files = "\\.rs$|^Cargo\\.(toml|lock)$";
              pass_filenames = false;
            };
            cargo-test = {
              enable = true;
              entry = "cargo test";
              # Everything the tests read
              files = "\\.rs$|^Cargo\\.(toml|lock)$|^docs/(guide|REFERENCE)\\.md$|^src/kind/kinds\\.json$|^tests/fixtures/";
              pass_filenames = false;
            };
            flake-check = {
              enable = true;
              entry = "nix flake check";
              files = "\\.nix$|^Cargo\\.(toml|lock)$|^call/|^docs/guide\\.md$|^src/kind/kinds\\.json$|^flake\\.lock$";
              pass_filenames = false;
            };
          };

          # Development shell -> 'nix develop' or 'direnv allow'
          devShells.default = pkgs.mkShell {
            packages = with pkgs; [
              cargo
              clippy
              rustc
              rustfmt
              rust-analyzer
              pre-commit
              sqlite
              ffmpeg-headless
            ];
            # As the package builds it: `herdr-matrix wake` reads calendar expressions with it
            HERDR_MATRIX_SYSTEMD_ANALYZE = "${pkgs.systemd}/bin/systemd-analyze";
            shellHook = config.pre-commit.installationScript;
          };

          checks = import ./nix/checks { inherit self self' inputs pkgs; };

          # Packages -> 'nix build' or 'nix run'
          packages = {
            herdr-matrix = pkgs.callPackage ./nix/packages/herdr-matrix { };
            herdr-matrix-call = pkgs.callPackage ./nix/packages/herdr-matrix-call { };
            keyword-model = pkgs.callPackage ./nix/packages/keyword-model { };
            audio-cpp = pkgs.callPackage ./nix/packages/audio-cpp { };
            default = self'.packages.herdr-matrix;
          };
        };

      flake = {
        homeModules = {
          herdr-matrix = import ./nix/homeModules/herdr-matrix;
          default = self.homeModules.herdr-matrix;
        };
        nixosModules = {
          herdr-matrix-gate = import ./nix/nixosModules/herdr-matrix-gate.nix;
          default = self.nixosModules.herdr-matrix-gate;
        };
      };
    };
}
