# The checks of `nix flake check`: one file per subject, with the fixtures they share
{ self, self', inputs, pkgs }:
let
  inherit (pkgs) lib;
  # The parts of `programs.herdr` the module reads
  herdr = {
    options = {
      programs.herdr.enable = lib.mkEnableOption "herdr";
      programs.herdr.package = lib.mkOption {
        type = lib.types.package;
        default = pkgs.emptyDirectory;
      };
    };
  };
  # The parts of Home Manager the module reads
  home = { config, ... }: {
    options = {
      home.username = lib.mkOption {
        type = lib.types.str;
        default = "u";
      };
      home.homeDirectory = lib.mkOption {
        type = lib.types.str;
        default = "/home/u";
      };
      xdg.configHome = lib.mkOption {
        type = lib.types.str;
        default = "/home/u/.config";
      };
      xdg.cacheHome = lib.mkOption {
        type = lib.types.str;
        default = "${config.home.homeDirectory}/.cache";
      };
      xdg.stateHome = lib.mkOption {
        type = lib.types.str;
        default = "${config.home.homeDirectory}/.local/state";
      };
      home.packages = lib.mkOption {
        type = lib.types.listOf lib.types.package;
        default = [ ];
      };
      systemd.user.services = lib.mkOption {
        type = lib.types.attrsOf lib.types.anything;
        default = { };
      };
      systemd.user.timers = lib.mkOption {
        type = lib.types.attrsOf lib.types.anything;
        default = { };
      };
      systemd.user.sockets = lib.mkOption {
        type = lib.types.attrsOf lib.types.anything;
        default = { };
      };
      assertions = lib.mkOption {
        type = lib.types.listOf lib.types.anything;
        default = [ ];
      };
      warnings = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ ];
      };
    };
  };
  evalWith = args: config:
    (lib.evalModules {
      modules = [ self.homeModules.default home herdr config ];
      specialArgs = { inherit pkgs; } // args;
    }).config;
  matrix = {
    enable = true;
    homeserver = "https://m.example.org/a%b\"c";
    owner = "@a:example.org";
    environmentFile = "/run/env";
    avatar = "/a.png";
  };
  gate = { enable = true; tokenFile = "/run/gate-token"; };
  os = { herdr-matrix.gate.present = true; };
  # Prints the arguments the prompt units call it with, one per line
  echo = pkgs.writeShellScriptBin "herdr-matrix" ''printf '%s\n' "$@"'';
  service = config: config.systemd.user.services.herdr-matrix;
  agentsFile = config: lib.findFirst (lib.hasPrefix "\"HERDR_MATRIX_AGENTS=") null (service config).Service.Environment;
  # True when each named clause holds, else a failure that names those that do not
  holds = clauses:
    let failed = lib.attrNames (lib.filterAttrs (_: clause: !clause) clauses); in
    failed == [ ] || throw "these clauses do not hold: ${lib.concatStringsSep ", " failed}";
  pass = name: clauses: assert holds clauses; pkgs.runCommand name { } "touch $out";
  fails = message: config: lib.elem { assertion = false; inherit message; } config.assertions;
  ok = config: lib.all (a: a.assertion) config.assertions;
  args = {
    inherit self self' inputs pkgs lib herdr home evalWith matrix gate os echo service agentsFile holds pass fails ok;
  };
in
lib.mergeAttrsList (map (file: import file args) [
  ./module.nix
  ./sandbox.nix
  ./gate.nix
  ./models.nix
  ./audit.nix
  ./call-clippy.nix
  ./call-test.nix
])
