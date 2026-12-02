{ self, pkgs, lib, home, herdr, matrix, gate, pass, ... }:
let
  # The parts of NixOS the gate's module reads and writes
  system = {
    options = {
      users.users = lib.mkOption {
        type = lib.types.attrsOf lib.types.anything;
        default = { };
      };
      users.groups = lib.mkOption {
        type = lib.types.attrsOf lib.types.anything;
        default = { };
      };
      environment.systemPackages = lib.mkOption {
        type = lib.types.listOf lib.types.anything;
        default = [ ];
      };
      systemd.sockets = lib.mkOption {
        type = lib.types.attrsOf lib.types.anything;
        default = { };
      };
      systemd.services = lib.mkOption {
        type = lib.types.attrsOf lib.types.anything;
        default = { };
      };
    };
  };
  # `home-manager.users` of Home Manager's NixOS module, with the home module
  homeManager = { config, ... }: {
    options.home-manager.users = lib.mkOption {
      type = lib.types.attrsOf (lib.types.submoduleWith {
        modules = [
          self.homeModules.default
          home
          herdr
          ({ name, ... }: {
            home.username = lib.mkDefault name;
            home.homeDirectory = lib.mkDefault "/home/${name}";
          })
        ];
        specialArgs = { inherit pkgs; osConfig = config; };
      });
      default = { };
    };
  };
  nixos = modules:
    (lib.evalModules {
      modules = [ self.nixosModules.default system ] ++ modules;
    }).config;
in
{
  # Without a user with the gate on, the system holds no gate unit, user or group
  gate-module =
    let
      empty = config:
        config.herdr-matrix.gate.present
        && config.systemd.sockets == { }
        && config.systemd.services == { }
        && config.users.users == { }
        && config.users.groups == { }
        && config.environment.systemPackages == [ ];
    in
    pass "herdr-matrix-gate-module" {
      alone = empty (nixos [ ]);
      without-gate = empty (nixos [
        homeManager
        {
          home-manager.users.alice.programs.herdr = { enable = true; inherit matrix; };
          home-manager.users.bob = { };
        }
      ]);
    };
  # A confined agent with chats gets a socket and service of its own, with
  # its commands and rooms; the user's own units stay as they are
  gate-agents =
    let
      withAgents = agents: nixos [
        homeManager
        {
          home-manager.users.alice.programs.herdr = {
            enable = true;
            matrix = matrix // { inherit gate agents; };
          };
        }
      ];
      plain = withAgents { quiet.cwd = "/w/q"; };
      confined = withAgents {
        quiet.cwd = "/w/q";
        nora = { cwd = "/w/n"; sandbox = { enable = true; allow.chats = { read = true; rooms = [ "!a:x" "!b%:x" ]; }; }; };
        mia = { cwd = "/w/m"; sandbox = { enable = true; allow.chats = { read = true; send = true; }; }; };
        bare = { cwd = "/w/b"; sandbox.enable = true; };
      };
      service = config: name: config.systemd.services."herdr-matrix-gate-${name}@";
      env = name: (service confined "alice.${name}").environment;
    in
    pass "herdr-matrix-gate-agents" {
      plain-sockets = lib.attrNames plain.systemd.sockets == [ "herdr-matrix-gate-alice" ];
      confined-sockets = lib.attrNames confined.systemd.sockets
      == [ "herdr-matrix-gate-alice" "herdr-matrix-gate-alice.mia" "herdr-matrix-gate-alice.nora" ];
      user-socket-unchanged = confined.systemd.sockets.herdr-matrix-gate-alice == plain.systemd.sockets.herdr-matrix-gate-alice;
      user-service-unchanged = service confined "alice" == service plain "alice";
      user-all-commands = !((service plain "alice").environment ? HERDR_MATRIX_GATE_COMMANDS);
      agent-socket = confined.systemd.sockets."herdr-matrix-gate-alice.nora".socketConfig
      == plain.systemd.sockets.herdr-matrix-gate-alice.socketConfig // {
        ListenStream = "/run/herdr-matrix-gate/alice.nora/socket";
      };
      agent-service = (service confined "alice.nora").serviceConfig == (service plain "alice").serviceConfig;
      reader-rooms = env "nora" == (service plain "alice").environment // {
        HERDR_MATRIX_GATE_COMMANDS = "rooms read search";
        HERDR_MATRIX_GATE_ROOMS = "!a:x !b%%:x";
      };
      sender = env "mia" == (service plain "alice").environment // {
        HERDR_MATRIX_GATE_COMMANDS = "rooms read search send";
      };
    };
}
  // lib.optionalAttrs pkgs.stdenv.isLinux {
  gate = import ./gate-test.nix {
    inherit pkgs homeManager;
    module = self.nixosModules.default;
  };
}
