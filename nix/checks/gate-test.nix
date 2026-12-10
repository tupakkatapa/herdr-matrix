# The chat gate in a VM, against a homeserver of a few lines that answers
# only with the token of `tokenFile`, and the confined agents of its user
{ pkgs, module, homeManager }:
let
  inherit (pkgs) lib;
  # The program of each confined agent: what it finds in its sandbox, by
  # the agent's name
  probe = pkgs.writeShellScript "probe" ''
    set -euo pipefail
    export PATH=${lib.makeBinPath [ pkgs.coreutils pkgs.gnugrep pkgs.findutils pkgs.curl ]}:$PATH
    home=/home/alice
    me=$1
    fail() { echo "$me: $*"; exit 1; }
    absent() { for p in "$@"; do if [ -e "$p" ] || [ -L "$p" ]; then fail "present: $p"; fi; done; }
    never() { if "$@" 2>/dev/null; then fail "did: $*"; fi; }
    refused() {
      local want=$1 out
      shift
      if out=$("$@" 2>&1); then fail "not refused: $*"; fi
      [ "$out" = "$want" ] || fail "$*: $out"
    }
    online() { (exec 3<>/dev/tcp/127.0.0.1/8008) 2>/dev/null; }

    # A name lookup, as `lookup`
    if [ "$me" = lookup ]; then
      [ "$(curl -sS -m 10 http://internet.test/answer)" = "from the internet" ] || fail "no internet"
      echo "probed $me"
      exit 0
    fi
    # A start beside a symlink at the instruction file, as `linked`
    if [ "$me" = linked ]; then
      [ -L "$CLAUDE_CONFIG_DIR/CLAUDE.md" ] || fail "no symlink"
      echo "probed $me"
      exit 0
    fi
    absent $home/secret $home/.config /run/agenix /nix/var
    [ "$(cat /proc/$PPID/comm)" = bwrap ] || fail "started by $(cat /proc/$PPID/comm)"
    for agent in bare nora mia olga; do
      [ "$agent" = "$me" ] || absent "$home/$agent"
    done
    [ "$PWD" = "$home/$me" ] || fail "in $PWD"
    touch "$home/$me/made"
    case $me in
      bare) kind=pi state=''${PI_CODING_AGENT_DIR-} other=''${CLAUDE_CONFIG_DIR-}''${XDG_DATA_HOME-} instructions=AGENTS.md ;;
      olga)
        kind=opencode state=$home/.local/state/herdr-matrix/agents/olga/opencode other=''${CLAUDE_CONFIG_DIR-}''${PI_CODING_AGENT_DIR-} instructions=config/opencode/AGENTS.md
        xdg=''${XDG_CONFIG_HOME-}:''${XDG_DATA_HOME-}:''${XDG_STATE_HOME-}:''${XDG_CACHE_HOME-}
        [ "$xdg" = "$state/config:$state/data:$state/state:$state/cache" ] || fail "XDG $xdg"
        ;;
      *) kind=claude state=''${CLAUDE_CONFIG_DIR-} other=''${PI_CODING_AGENT_DIR-}''${XDG_DATA_HOME-} instructions=CLAUDE.md ;;
    esac
    [ "$state" = "$home/.local/state/herdr-matrix/agents/$me/$kind" ] || fail "state $state"
    [ -z "$other" ] || fail "state of another kind: $other"
    [ "''${HERDR_AGENT-}" = "$kind" ] || fail "HERDR_AGENT ''${HERDR_AGENT-}"
    touch "$state/made"
    [ "$(ls $home/.cache/herdr-matrix/agents)" = "$me" ] || fail "files of others"
    never touch "$home/.cache/herdr-matrix/agents/$me/made"
    absent $home/.cache/herdr-matrix/prompts
    [ -z "''${HERDR_PANE_ID-}''${XDG_RUNTIME_DIR-}" ] || fail "environment of the pane"
    never grep -qsx sleep /proc/[0-9]*/comm
    echo data > /tmp/shot.png
    if [ "$me" = nora ]; then
      [ "$(cat "$state/CLAUDE.md")" = "nora's own" ] || fail "own instructions"
    else
      [ "$(cat "$state/$instructions")" = "$(herdr-matrix guide)" ] || fail "guide at $instructions"
    fi
    never tee -a "$state/$instructions" </dev/null
    reactions=$home/.cache/herdr-matrix/reactions

    case $me in
      bare)
        absent /run/herdr-matrix-gate $home/.cache/herdr-matrix/uploads "$reactions"
        [ -z "''${HERDR_MATRIX_REACTIONS-}" ] || fail "HERDR_MATRIX_REACTIONS ''${HERDR_MATRIX_REACTIONS-}"
        code=0
        herdr-matrix react 👀 >/dev/null 2>&1 || code=$?
        [ "$code" = 1 ] || fail "react without the grant: exit $code"
        refused "herdr-matrix: the gate is not set up for this user" herdr-matrix chats rooms
        refused "herdr-matrix: send works only in a herdr pane: HERDR_PANE_ID is not set" herdr-matrix send /tmp/shot.png
        never online
        ports=/run/user/1000/herdr-matrix/ports
        [ "$(find /run/user -maxdepth 4)" = "$(printf '%s\n' /run/user{,/1000{,/herdr-matrix{,/ports{,/bare}}}})" ] || fail "runtime: $(find /run/user)"
        [ "$(curl -sS --retry 5 --retry-connrefused --retry-delay 1 http://127.0.0.1:11434/answer)" = "from the model" ] || fail "no answer"
        never curl -sS -m 2 http://127.0.0.1:8081/answer
        never touch $ports/bare/made
        [ "$(cat "$state/models.json")" = '{"providers":{}}' ] || fail "models.json"
        never tee -a "$state/models.json" </dev/null
        never rm -f "$state/models.json"
        read -r _ _ _ _ group session _ </proc/$$/stat
        listeners=0
        for p in /proc/[0-9]*; do
          case $(cat "$p/comm") in socat*) ;; *) continue ;; esac
          read -r pid _ _ _ pgrp sid _ <"$p/stat"
          [ "$pgrp" != "$group" ] && [ "$sid" != "$session" ] || fail "socat $pid in the agent's group"
          [ "$(readlink "$p/fd/0")" = /dev/null ] || fail "socat $pid reads $(readlink "$p/fd/0")"
          never grep -qz '^HERDR_AGENT=' "$p/environ"
          [ "$sid" != "$pid" ] || listeners=$((listeners + 1))
        done
        [ "$listeners" = 1 ] || fail "$listeners listeners"
        ;;
      nora)
        absent /run/user
        [ "$(ls /run/herdr-matrix-gate)" = alice.nora ] || fail "gate sockets"
        absent $home/.cache/herdr-matrix/uploads
        [ "$(ls "$reactions")" = nora ] || fail "reaction queues of others"
        rooms=$(herdr-matrix chats rooms)
        grep -qF '!bridged:x' <<<"$rooms" || fail "$rooms"
        never grep -qF '!other:x' <<<"$rooms"
        found=$(herdr-matrix chats read '!bridged:x')
        grep -qF 'hello from signal' <<<"$found" || fail "$found"
        found=$(herdr-matrix chats search '!bridged:x' hello)
        grep -qF 'hello from signal' <<<"$found" || fail "$found"
        refused "herdr-matrix: not a bridged chat" herdr-matrix chats read '!other:x'
        refused "herdr-matrix: not allowed for this agent" herdr-matrix chats send '!bridged:x' hi
        refused "herdr-matrix: send works only in a herdr pane: HERDR_PANE_ID is not set" herdr-matrix send /tmp/shot.png
        never online
        ;;
      mia)
        read -r _ _ _ _ group _ tty fg _ </proc/$$/stat
        [ "$tty" != 0 ] && [ "$group" = "$fg" ] || fail "not in the foreground group of a terminal: tty $tty"
        never online
        never grep -qF @herdr-matrix-host /proc/net/unix
        [ "$(curl -sS -m 10 http://internet.test/answer)" = "from the internet" ] || fail "no internet"
        [ "$(curl -sS --retry 5 --retry-connrefused --retry-delay 1 http://127.0.0.1:11434/answer)" = "from the model" ] || fail "no answer through the port"
        never curl -sS -m 2 http://127.0.0.1:8081/answer
        [ "$(ls /run/herdr-matrix-gate)" = alice.mia ] || fail "gate sockets"
        [ "$(ls $home/.cache/herdr-matrix/uploads)" = mia ] || fail "queues of others"
        rooms=$(herdr-matrix chats rooms)
        grep -qF '!other:x' <<<"$rooms" || fail "$rooms"
        herdr-matrix chats send '!other:x' hi
        refused "herdr-matrix: not a bridged chat" herdr-matrix chats send '!herdr:x' hi
        herdr-matrix send /tmp/shot.png Look
        [ "$(ls "$reactions")" = mia ] || fail "reaction queues of others"
        herdr-matrix react 👀
        queued=("$reactions"/mia/*.json)
        [ "''${#queued[@]}" = 1 ] || fail "reactions: ''${queued[*]}"
        [ -f "''${queued[0]}" ] || fail "no reaction queued"
        ;;
    esac
    echo "probed $me"
  '';
  homeserver = pkgs.writeText "homeserver.py" ''
    import json
    from http.server import BaseHTTPRequestHandler, HTTPServer
    from urllib.parse import parse_qs, unquote, urlsplit

    ROOMS = {
        "!bridged:x": ["@owner:x", "@signal_1:x"],
        "!herdr:x": ["@owner:x", "@signal_1:x", "@herdr_x:x"],
        "!other:x": ["@owner:x", "@signal_2:x"],
    }
    EVENT = {
        "type": "m.room.message",
        "sender": "@signal_1:x",
        "origin_server_ts": 1794832200000,
        "content": {"msgtype": "m.text", "body": "hello from signal"},
    }


    def member(user):
        return {
            "type": "m.room.member",
            "state_key": user,
            "content": {"membership": "join"},
        }


    class Homeserver(BaseHTTPRequestHandler):
        def route(self):
            with open("/run/gate-token") as f:
                token = f.read().strip()
            if self.headers.get("Authorization") != f"Bearer {token}":
                return 401, {"errcode": "M_UNKNOWN_TOKEN"}
            url = urlsplit(self.path)
            parts = [unquote(p) for p in url.path.split("/")[4:]]
            match parts:
                case ["account", "whoami"]:
                    return 200, {"user_id": "@owner:x"}
                case ["joined_rooms"]:
                    return 200, {"joined_rooms": list(ROOMS)}
                case ["rooms", room, "members"] if room in ROOMS:
                    return 200, {"chunk": [member(u) for u in ROOMS[room]]}
                case ["rooms", room, "state", "m.room.name", ""]:
                    return 200, {"name": room[1:].split(":")[0]}
                case ["rooms", room, "messages"]:
                    first = "from" not in parse_qs(url.query)
                    return 200, {"chunk": [EVENT] if first else [], "end": "e"}
                case ["rooms", room, "send", "m.room.message", _]:
                    return 200, {"event_id": "$sent"}
            return 404, {"errcode": "M_NOT_FOUND"}

        def do_GET(self):
            status, body = self.route()
            data = json.dumps(body).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        do_PUT = do_GET


    HTTPServer(("127.0.0.1", 8008), Homeserver).serve_forever()
  '';
  # A whisper-server of a few lines: on 127.0.0.1:8080 in the network of its
  # unit, where nothing listens outside
  whisperServer = pkgs.writeShellScriptBin "whisper-server" ''
    exec ${pkgs.python3.interpreter} ${pkgs.writeText "whisper-server.py" ''
      import json
      from http.server import BaseHTTPRequestHandler, HTTPServer


      class Whisper(BaseHTTPRequestHandler):
          def do_POST(self):
              body = self.rfile.read(int(self.headers["Content-Length"]))
              heard = self.path == "/inference" and b'name="file"' in body
              segment = {"text": " heard in the unit", "start": 0.0, "end": 1.0}
              data = json.dumps({"segments": [segment]} if heard else {"error": "no file"}).encode()
              self.send_response(200 if heard else 400)
              self.send_header("Content-Type", "application/json")
              self.send_header("Content-Length", str(len(data)))
              self.end_headers()
              self.wfile.write(data)


      HTTPServer(("127.0.0.1", 8080), Whisper).serve_forever()
    ''}
  '';
  # The name of a model of `hash` at `url`, as the module stores it
  hash = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=";
  modelName = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855-ggml.bin";
in
pkgs.testers.runNixOSTest {
  name = "herdr-matrix-gate";
  nodes.machine = { config, nodes, ... }: {
    imports = [ module homeManager ];
    users.users.alice.isNormalUser = true;
    users.users.bob.isNormalUser = true;
    home-manager.users.alice.xdg.configHome = "/home/alice/.config";
    home-manager.users.alice.programs.herdr = {
      enable = true;
      matrix = {
        enable = true;
        homeserver = "http://127.0.0.1:8008";
        owner = "@owner:x";
        environmentFile = "/run/env";
        avatar = "/a.png";
        gate = {
          enable = true;
          tokenFile = "/run/gate-token";
        };
        transcribe = {
          enable = true;
          keepLoaded = true;
          package = whisperServer;
          model = { url = "https://e.org/ggml.bin"; inherit hash; };
          vad = null;
        };
        agents = {
          bare = {
            cwd = "/home/alice/bare";
            kind = "pi";
            sandbox = {
              enable = true;
              program = [ "${probe}" ];
              files."models.json" = pkgs.writeText "models.json" (builtins.toJSON { providers = { }; });
              allow = { network = false; sendFiles = false; react = false; ports."11434" = "127.0.0.1:8081"; };
            };
          };
          nora = {
            cwd = "/home/alice/nora";
            sandbox = {
              enable = true;
              program = [ "${probe}" ];
              files."CLAUDE.md" = pkgs.writeText "CLAUDE.md" "nora's own";
              allow = { network = false; sendFiles = false; chats = { read = true; rooms = [ "!bridged:x" ]; }; };
            };
          };
          mia = {
            cwd = "/home/alice/mia";
            sandbox = {
              enable = true;
              program = [ "${probe}" ];
              allow = { chats = { read = true; send = true; }; sendFiles = true; network = true; ports."11434" = "127.0.0.1:8081"; };
            };
          };
          olga = {
            cwd = "/home/alice/olga";
            kind = "opencode";
            sandbox = {
              enable = true;
              program = [ "${probe}" ];
              allow = { network = false; sendFiles = false; react = false; };
            };
          };
        };
      };
    };
    # As Home Manager's NixOS module installs `home.packages`, and alice's
    # user units of `allow.ports` and the whisper server, for a user manager
    # that runs from boot. The whisper server starts by hand, once its
    # model is there
    users.users.alice.packages = config.home-manager.users.alice.home.packages;
    users.users.alice.linger = true;
    systemd.user =
      let
        units = config.home-manager.users.alice.systemd.user;
        ports = lib.filterAttrs (name: _: lib.hasPrefix "herdr-matrix-port-" name);
        services = lib.filterAttrs (name: _: lib.hasPrefix "herdr-matrix-port-" name || name == "herdr-matrix-hear");
      in
      {
        sockets = lib.mapAttrs (_: u: { unitConfig = u.Unit; socketConfig = u.Socket; wantedBy = u.Install.WantedBy; }) (ports units.sockets);
        services = lib.mapAttrs (_: u: { unitConfig = u.Unit; serviceConfig = u.Service; }) (services units.services);
      };
    environment.systemPackages = [ pkgs.curl ];
    home-manager.users.bob = { };
    systemd.services.homeserver = {
      wantedBy = [ "multi-user.target" ];
      serviceConfig.ExecStart = "${pkgs.python3.interpreter} ${homeserver}";
    };
    # The model of the agents `bare` and `mia`, reached only through their ports
    systemd.services.model = {
      wantedBy = [ "multi-user.target" ];
      serviceConfig.ExecStart = "${pkgs.python3.interpreter} -m http.server 8081 --bind 127.0.0.1 --directory ${pkgs.writeTextDir "answer" "from the model"}";
    };
    # An abstract unix socket of the host, which no confined agent reaches
    systemd.services.abstract = {
      wantedBy = [ "multi-user.target" ];
      serviceConfig.ExecStart = "${lib.getExe pkgs.socat} ABSTRACT-LISTEN:herdr-matrix-host,fork EXEC:true";
    };
    # The node `internet` is the way out and the name server
    networking.defaultGateway = nodes.internet.networking.primaryIPAddress;
    networking.nameservers = [ nodes.internet.networking.primaryIPAddress ];
    # Its stub at 127.0.0.53 is the resolver of /etc/resolv.conf
    services.resolved.enable = true;
  };
  # The internet of an agent with `allow.network`: a web server and the name
  # `internet.test`
  nodes.internet = { config, ... }: {
    networking.firewall.allowedTCPPorts = [ 53 80 ];
    networking.firewall.allowedUDPPorts = [ 53 ];
    services.dnsmasq = {
      enable = true;
      resolveLocalQueries = false;
      settings = { no-resolv = true; address = "/internet.test/${config.networking.primaryIPAddress}"; };
    };
    systemd.services.web = {
      wantedBy = [ "multi-user.target" ];
      serviceConfig.ExecStart = "${pkgs.python3.interpreter} -m http.server 80 --directory ${pkgs.writeTextDir "answer" "from the internet"}";
    };
  };
  testScript = ''
    start_all()
    internet.wait_for_unit("dnsmasq.service")
    internet.wait_for_open_port(80)
    machine.wait_for_unit("multi-user.target")
    machine.wait_for_open_port(8008)
    machine.succeed("printf %s s3cret-gate-token > /run/gate-token && chmod 0400 /run/gate-token")

    rooms = machine.succeed("sudo -u alice herdr-matrix chats rooms")
    assert "!bridged:x" in rooms and "!herdr:x" not in rooms, rooms
    read = machine.succeed("sudo -u alice herdr-matrix chats read '!bridged:x'")
    assert '"body": "hello from signal"' in read, read
    machine.succeed("sudo -u alice herdr-matrix chats send '!bridged:x' hi")
    refused = machine.fail("sudo -u alice herdr-matrix chats send '!herdr:x' hi 2>&1")
    assert refused.strip() == "herdr-matrix: not a bridged chat", refused

    machine.fail("systemctl cat herdr-matrix-gate-bob.socket")
    bob = machine.fail("sudo -u bob herdr-matrix chats rooms 2>&1")
    assert bob.strip() == "herdr-matrix: the gate is not set up for this user", bob
    denied = machine.fail(
        "sudo -u bob env HERDR_MATRIX_GATE_SOCKET=/run/herdr-matrix-gate/alice herdr-matrix chats rooms 2>&1"
    )
    assert "Permission denied" in denied, denied

    machine.fail("sudo -u alice cat /run/gate-token")
    machine.fail("sudo -u bob cat /run/gate-token")
    uid = machine.succeed("id -u herdr-matrix-gate").strip()
    machine.wait_until_succeeds(
        f"journalctl -o verbose -u 'herdr-matrix-gate-alice@*' | grep -E '^ +_UID={uid}$'"
    )
    machine.succeed("! journalctl --no-pager | grep -F s3cret-gate-token")

    # Confined agents: each runs the probe through its command, as alice
    import json

    machine.succeed("mkdir -p /run/agenix /run/user && echo s > /run/agenix/secret && test -e /nix/var/nix")
    machine.succeed(
        "sudo -u alice sh -c 'umask 077 && mkdir -p ~/bare ~/nora ~/mia ~/olga ~/.config/herdr ~/.cache/herdr-matrix/prompts && echo s > ~/secret'"
    )
    machine.wait_for_open_port(8081)
    machine.wait_for_unit("herdr-matrix-port-bare-11434.socket", "alice")
    machine.wait_for_unit("herdr-matrix-port-mia-11434.socket", "alice")
    machine.wait_until_succeeds("grep -qF @herdr-matrix-host /proc/net/unix")
    machine.succeed("curl -sS -m 10 http://internet.test/answer")
    launcher = "/etc/profiles/per-user/alice/bin/herdr-matrix-agent-bare bare 2>&1"
    unset = machine.fail(f"sudo -u alice {launcher}")
    assert unset.strip() == "herdr-matrix-agent-bare: XDG_RUNTIME_DIR is not set; allow.ports needs it", unset
    down = machine.fail(f"sudo -u alice env XDG_RUNTIME_DIR=/tmp {launcher}")
    assert down.strip() == "herdr-matrix-agent-bare: the sockets of allow.ports are not up: no /tmp/herdr-matrix/ports/bare", down
    machine.execute("sudo -u alice sleep 600 >/dev/null 2>&1 &")
    machine.wait_until_succeeds("pgrep -u alice -x sleep")
    for agent, kind in [("bare", "pi"), ("nora", "claude"), ("mia", "claude"), ("olga", "opencode")]:
        run = (
            "env HERDR_PANE_ID=w1:p1 XDG_RUNTIME_DIR=/run/user/1000"
            f" /etc/profiles/per-user/alice/bin/herdr-matrix-agent-{agent} {agent} 2>&1"
        )
        # mia in a terminal, as in a pane: the agent stays in its foreground group
        if agent == "mia":
            run = f"script -qec '{run}' /dev/null"
        probed = machine.succeed(f"sudo -u alice {run}")
        assert probed.strip().endswith(f"probed {agent}"), probed
        machine.succeed(f"test -e /home/alice/{agent}/made")
        machine.succeed(f"test -e /home/alice/.local/state/herdr-matrix/agents/{agent}/{kind}/made")
    modes = machine.succeed(
        "cd /home/alice && stat -c %a .cache/herdr-matrix .cache/herdr-matrix/uploads .cache/herdr-matrix/uploads/mia"
        " .cache/herdr-matrix/agents .cache/herdr-matrix/agents/nora .local/state/herdr-matrix/agents/nora/claude"
        " .local/state/herdr-matrix/agents/bare/pi /run/user/1000/herdr-matrix /run/user/1000/herdr-matrix/ports/bare"
    )
    assert set(modes.split()) == {"700"}, modes
    entry = json.loads(machine.succeed("cat /home/alice/.cache/herdr-matrix/uploads/mia/*.json"))
    assert (entry["pane"], entry["name"], entry["caption"]) == ("", "shot.png", "Look"), entry
    machine.succeed("test \"$(cat /home/alice/.cache/herdr-matrix/uploads/mia/*.data)\" = data")
    machine.succeed("test \"$(stat -c %a /run/user/1000/herdr-matrix/ports/bare/11434)\" = 600")
    machine.succeed("test -f /home/alice/.local/state/herdr-matrix/agents/bare/pi/models.json")
    machine.succeed("test ! -s /home/alice/.local/state/herdr-matrix/agents/bare/pi/models.json")
    entry = json.loads(machine.succeed("cat /home/alice/.cache/herdr-matrix/reactions/mia/*.json"))
    assert (entry["pane"], entry["key"]) == ("", "👀"), entry
    machine.succeed(
        "sudo -u alice sh -c 'cd ~/.local/state/herdr-matrix/agents/mia/claude && rm -f CLAUDE.md && ln -s /nowhere CLAUDE.md'"
    )
    linked = machine.succeed(
        "sudo -u alice env XDG_RUNTIME_DIR=/run/user/1000 /etc/profiles/per-user/alice/bin/herdr-matrix-agent-mia linked 2>&1"
    )
    assert linked.strip().endswith("probed linked"), linked
    # A host whose resolver is no stub on its loopback
    machine.succeed("ln -sfn /run/systemd/resolve/resolv.conf /etc/resolv.conf")
    looked = machine.succeed(
        "sudo -u alice env XDG_RUNTIME_DIR=/run/user/1000 /etc/profiles/per-user/alice/bin/herdr-matrix-agent-mia lookup 2>&1"
    )
    assert looked.strip().endswith("probed lookup"), looked
    machine.succeed("systemctl cat herdr-matrix-gate-alice.nora.socket herdr-matrix-gate-alice.mia.socket")
    machine.fail("systemctl cat herdr-matrix-gate-alice.bare.socket")

    # The whisper server in its confined unit, in a network namespace of its
    # own, reached only through its socket
    machine.succeed("sudo -u alice sh -c 'mkdir -p ~/.config/herdr/models && touch ~/.config/herdr/models/${modelName}'")
    status, out = machine.systemctl("start herdr-matrix-hear", "alice")
    assert status == 0, out
    sock = "/run/user/1000/herdr-matrix/hear/hear.sock"
    machine.wait_until_succeeds(f"test -S {sock}")
    machine.succeed("printf 'RIFF\\0\\0\\0\\0WAVE' > /tmp/hear.wav && chmod 0644 /tmp/hear.wav")
    post = f"curl -sf --unix-socket {sock} -F file=@/tmp/hear.wav http://localhost/inference"
    heard = machine.wait_until_succeeds(f"sudo -u alice {post}")
    assert json.loads(heard)["segments"][0]["text"] == " heard in the unit", heard
    pid = machine.succeed("pgrep -u alice -f whisper-server.py").strip()
    unit_net = machine.succeed(f"readlink /proc/{pid}/ns/net").strip()
    host_net = machine.succeed("readlink /proc/1/ns/net").strip()
    assert unit_net != host_net, (unit_net, host_net)
    # 7: curl could not connect
    status, out = machine.execute("curl -sS -F file=@/tmp/hear.wav http://127.0.0.1:8080/inference")
    assert status == 7, (status, out)
    machine.fail(f"sudo -u bob {post}")
    modes = machine.succeed(f"stat -c %a /run/user/1000/herdr-matrix/hear {sock}")
    assert modes.split() == ["700", "600"], modes
  '';
}
