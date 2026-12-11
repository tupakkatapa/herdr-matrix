{ self, pkgs, lib, evalWith, matrix, gate, os, echo, agentsFile, fails, ok, ... }:
{
  # A confined agent: its command on the user's PATH, its places in the
  # agents file, and bwrap with only what it is granted; an agent without
  # a sandbox stays as it is, and a bad sandbox fails evaluation
  module-sandbox =
    let
      confined = base: agents: evalWith { osConfig = os; } {
        programs.herdr = {
          enable = true;
          matrix = matrix // { package = echo; inherit agents; } // base;
        };
      };
      nora = sandbox: extra: confined { inherit gate; } {
        nora = { cwd = "/w/n o"; inherit sandbox; } // extra;
        quiet.cwd = "/w/q";
      };
      full = nora
        {
          enable = true;
          program = [ "/bin/probe" "a b" ];
          environment.K = "it's $x";
          allow = { readPaths = [ "/r o" ]; network = true; chats = { read = true; send = true; rooms = [ "!a:x" ]; }; sendFiles = true; };
        }
        { };
      bare = nora { enable = true; allow = { network = false; sendFiles = false; }; } { };
      plain = nora { enable = true; } { };
      mute = nora { enable = true; allow.react = false; } { };
      woken = nora { enable = true; allow.wake = true; } { };
      wakeless = nora { enable = true; allow.wake = true; } { wakes.enable = false; };
      unwoken = nora { } { wakes.enable = false; };
      wakesQueue = "/home/u/.cache/herdr-matrix/wakes/nora";
      statused = nora { enable = true; allow.status = true; } { };
      statusless = nora { enable = true; allow.status = true; } { status.enable = false; };
      unstatused = nora { } { status.enable = false; };
      statusQueue = "/home/u/.cache/herdr-matrix/status/nora";
      polled = nora { enable = true; allow.poll = true; } { };
      pollless = nora { enable = true; allow.poll = true; } { poll.enable = false; };
      unpolled = nora { } { poll.enable = false; };
      pollsQueue = "/home/u/.cache/herdr-matrix/polls/nora";
      hooked = nora { enable = true; } { hooks = true; };
      events = "/home/u/.cache/herdr-matrix/events/nora";
      pi = nora { enable = true; } { kind = "pi"; };
      ported = nora
        {
          enable = true;
          files = { "models.json" = "/m.json"; "a b/s.json" = "/s o.json"; };
          allow = { network = false; ports = { "11434" = "10.23.0.18:11444"; "2000" = "[::1]:80"; }; };
        }
        { kind = "pi"; };
      port = "herdr-matrix-port-nora-11434";
      at = "programs.herdr.matrix.agents.nora";
      badFile = key: fails "${at}.sandbox.files.${lib.strings.escapeNixIdentifier key}: the key must be a path in the state directory, without an empty, `.` or `..` part. Use a relative path, such as \"models.json\"."
        (nora { enable = true; files.${key} = "/m.json"; } { });
      badPort = key: fails "${at}.sandbox.allow.ports.${lib.strings.escapeNixIdentifier key}: the key is the port inside the sandbox, a number from 1024 to 65535. Use a port in that range."
        (nora { enable = true; allow = { network = false; ports.${key} = "h:1"; }; } { });
      badAddress = address: fails "${at}.sandbox.allow.ports.\"2000\" = ${builtins.toJSON address}: the address outside must be `host:port`. Write it as host:port, such as \"10.23.0.18:11444\" or \"[::1]:80\"."
        (nora { enable = true; allow = { network = false; ports."2000" = address; }; } { });
      unconfined = set: fails "${at}: ${set}, but sandbox.enable is false. Set sandbox.enable = true, or remove ${if lib.hasSuffix "are set" set then "them" else "it"}.";
      inHome = cwd: confined { } { nora = { inherit cwd; sandbox.enable = true; }; };
      wrapper = config: "${lib.findFirst (p: p.name == "herdr-matrix-agent-nora") null config.home.packages}/bin/herdr-matrix-agent-nora";
      file = config: lib.removeSuffix "\"" (lib.removePrefix "\"HERDR_MATRIX_AGENTS=" (agentsFile config));
      places = {
        id = "nora";
        state = "/home/u/.local/state/herdr-matrix/agents/nora/claude";
        uploads = "/home/u/.cache/herdr-matrix/uploads/nora";
        reactions = "/home/u/.cache/herdr-matrix/reactions/nora";
        files = "/home/u/.cache/herdr-matrix/agents/nora";
      };
      piState = "/home/u/.local/state/herdr-matrix/agents/nora/pi";
      guide = "${echo}/share/herdr-matrix/guide.md";
      unguided = nora { enable = true; guide = false; } { };
      owned = nora { enable = true; files."CLAUDE.md" = "/c.md"; } { };
      piOwned = nora { enable = true; files."CLAUDE.md" = "/c.md"; } { kind = "pi"; };
      opencode = nora { enable = true; } { kind = "opencode"; };
      # The record of the turns, and each folder above it
      recorded = confined { inherit gate; record.enable = true; } {
        nora = { cwd = "/w/n o"; sandbox = { enable = true; allow.chats.read = true; }; };
      };
      recordDirs = [ "/home/u/.local/state/herdr-matrix/record" "/home/u/.local/state/herdr-matrix" "/home/u/.local/state" "/home/u/.local" "/home/u" "/home" "/" ];
      ocState = "/home/u/.local/state/herdr-matrix/agents/nora/opencode";
      # The bot's own files: no folder of a confined agent is in or above them
      cache = "/home/u/.cache/herdr-matrix";
      state = "/home/u/.local/state/herdr-matrix";
      where = dir: "${builtins.toJSON dir}, where the bot keeps the audio of calls, its queues and the record";
      ownCwd = dir: cwd: fails "${at}.cwd = ${builtins.toJSON cwd}: the folder of a confined agent must not be in or above ${where dir}. Use a folder outside it." (inHome cwd);
      reading = paths: nora { enable = true; allow.readPaths = paths; } { };
      ownRead = dir: path: fails "${at}.sandbox.allow.readPaths = [ ${builtins.toJSON path} ]: ${builtins.toJSON path} is in or above ${where dir}. Remove it, or name a folder outside it." (reading [ path ]);
      # The kinds of the option are those of the table
      labels = ((lib.evalModules {
        modules = [ self.homeModules.default { _module.check = false; } ];
        specialArgs = { inherit pkgs; };
      }).options.programs.herdr.matrix.agents.type.getSubOptions [ ]).kind.type.functor.payload.values;
    in
    assert labels == lib.attrNames (lib.importJSON "${self}/src/kind/kinds.json")
      && ok recorded
      && ok opencode
      && ok (nora { program = [ "opencode" ]; } { kind = "opencode"; })
      && ok full
      && ok bare
      && map lib.getName full.home.packages == [ "herdr-matrix" "herdr-matrix-agent-nora" ]
      && unconfined "sandbox.allow.sendFiles is set" (nora { allow.sendFiles = false; } { })
      && unconfined "sandbox.allow.react is set" (nora { allow.react = false; } { })
      && ok mute
      && unconfined "sandbox.allow.wake is set" (nora { allow.wake = true; } { })
      && ok woken
      && ok unwoken
      && unconfined "sandbox.allow.status is set" (nora { allow.status = true; } { })
      && ok statused
      && ok unstatused
      && unconfined "sandbox.allow.poll is set" (nora { allow.poll = true; } { })
      && ok polled
      && ok unpolled
      && ok hooked
      && unconfined "sandbox.guide is set" (nora { guide = false; } { })
      && ok unguided
      && unconfined "sandbox.program is set" (nora { program = [ "x" ]; } { })
      && unconfined "sandbox.program is set" (nora { program = [ "claude" ]; } { kind = "pi"; })
      && unconfined "sandbox.program, sandbox.allow.network and sandbox.allow.chats.rooms are set"
      (nora { program = [ "x" ]; allow = { network = false; chats.rooms = [ "!a:x" ]; }; } { })
      && ok (nora { program = [ "pi" ]; } { kind = "pi"; })
      && ok pi
      && fails "${at}.sandbox.allow.chats.read = true: the agent's chats go through the chat gate. Set programs.herdr.matrix.gate.enable = true." (confined { } {
      nora = { cwd = "/w/n"; sandbox = { enable = true; allow.chats.read = true; }; };
    })
      && fails "${at}.sandbox.allow.chats.send = true: the agent's chats go through the chat gate. Set programs.herdr.matrix.gate.enable = true." (confined { } {
      nora = { cwd = "/w/n"; sandbox = { enable = true; allow.chats.send = true; }; };
    })
      && fails "${at}.sandbox.allow.chats.rooms = [ \"!a:x\" ]: the rooms limit sandbox.allow.chats.read and send, and neither is on. Set sandbox.allow.chats.read or sandbox.allow.chats.send to true, or remove the rooms."
      (nora { enable = true; allow.chats.rooms = [ "!a:x" ]; } { })
      && fails "programs.herdr.matrix.agents.\"no.ra\": the attribute name of a confined agent names its command, directories and socket, so it takes only letters, digits, `_` and `-`. Rename it, such as \"no-ra\"." (confined { } {
      "no.ra" = { cwd = "/w/n"; sandbox.enable = true; };
    })
      && lib.all (cwd: fails "${at}.cwd = ${builtins.toJSON cwd}: the folder of a confined agent must not hold the home directory. Use a folder inside it, such as \"/home/u/Workspace/nora\"." (inHome cwd)) [ "/home/u" "/home/u/" "/home" "/" "/home//u" ]
      && lib.all (cwd: fails "${at}.cwd = ${builtins.toJSON cwd}: the folder of a confined agent must not hold a `.` or `..` part. Write the path without them." (inHome cwd)) [ "/home/u/." "/home/u/x/.." "/home/u/./x" ]
      && ok (inHome "/home/u/w")
      && ok (inHome "/home/u/x/")
      && ok (inHome "/home/uw")
      && lib.all (ownCwd cache) [ "/home/u/.cache/herdr-matrix" "/home/u/.cache/herdr-matrix/" "/home/u/.cache/herdr-matrix/agents/nora" "/home/u/.cache" "/home/u//.cache" ]
      && lib.all (ownCwd state) [ "/home/u/.local/state/herdr-matrix/x" "/home/u/.local/state" "/home/u/.local" ]
      && ok (inHome "/home/u/.cache/herdr-matrixx")
      && ok (inHome "/home/u/.cache/other")
      && lib.all (ownRead cache) [ "/home/u/.cache/herdr-matrix/calls" "/home" "/" "/home//u/.cache/herdr-matrix" ]
      && lib.all (ownRead state) [ "/home/u/.local/state" "/home/u/.local/state/herdr-matrix/record/" ]
      && fails "${at}.sandbox.allow.readPaths = [ \"/home/u/x/../.cache\" ]: \"/home/u/x/../.cache\" holds a `.` or `..` part. Write the path without them." (reading [ "/home/u/x/../.cache" ])
      && ok (reading [ "/home/u/.cache/x" "/home/u/.local/state/other" "/run/systemd/resolve" ])
      && ok ported
      && unconfined "sandbox.files is set" (nora { files."m" = "/m"; } { })
      && unconfined "sandbox.allow.network and sandbox.allow.ports are set" (nora { allow = { network = false; ports."2000" = "h:1"; }; } { })
      && ok (nora { enable = true; allow.ports."2000" = "h:1"; } { })
      && lib.all badFile [ "/abs" "../x" "a/../b" "a/" "a//b" "." "" ]
      && ok (nora { enable = true; files."a/.b/c" = "/m"; } { })
      && lib.all badPort [ "80" "1023" "65536" "01024" "0x400" "" "999999999999999999999" ]
      && lib.all badAddress [ "h" ":1" "h:" "h:p" "a b:1" "h:1 x" "::1:80" "h:1%2" ]
      && ok (nora { enable = true; allow = { network = false; ports = { "1024" = "my-host.lan:1"; "65535" = "10.0.0.1:65535"; }; }; } { })
      && bare.warnings == [ "${at}.sandbox.allow.network = false: the agent has no network and no sandbox.allow.ports, so it cannot reach a model. Name the model's address in sandbox.allow.ports, or set sandbox.allow.network = true." ]
      && ported.warnings == [ ]
      && plain.warnings == [ ]
      && plain.systemd.user.sockets == { }
      && lib.attrNames ported.systemd.user.sockets == [ port "herdr-matrix-port-nora-2000" ]
      && ported.systemd.user.sockets.${port} == {
      Unit.Description = "herdr-matrix port 11434 of nora";
      Socket = { ListenStream = "%t/herdr-matrix/ports/nora/11434"; SocketMode = "0600"; DirectoryMode = "0700"; };
      Install.WantedBy = [ "sockets.target" ];
    }
      && ported.systemd.user.services.${port} == {
      Unit = { Description = "herdr-matrix port 11434 of nora"; Requires = [ "${port}.socket" ]; After = [ "${port}.socket" ]; };
      Service.ExecStart = "${pkgs.systemd}/lib/systemd/systemd-socket-proxyd --exit-idle-time=5min 10.23.0.18:11444";
    }
      && ported.systemd.user.services."herdr-matrix-port-nora-2000".Service.ExecStart
      == "${pkgs.systemd}/lib/systemd/systemd-socket-proxyd --exit-idle-time=5min [::1]:80";
    pkgs.runCommand "herdr-matrix-module-sandbox" { nativeBuildInputs = [ pkgs.jq ]; } ''
      jq -e '. == [
        {"cwd": "/w/n o", "name": null, "prefix": null, "avatar": null, "chat": true, "kind": "claude", "sandbox": ${builtins.toJSON places}},
        {"cwd": "/w/q", "name": null, "prefix": null, "avatar": null, "chat": true, "kind": "claude"}
      ]' ${file full}
      jq -e '.[0].sandbox == ${builtins.toJSON (builtins.removeAttrs places [ "reactions" ])}' ${file mute}
      jq -e '.[0] == {"cwd": "/w/n o", "name": null, "prefix": null, "avatar": null, "chat": true, "kind": "pi",
        "sandbox": ${builtins.toJSON (places // { state = piState; })}}' ${file pi}
      full=${wrapper full}
      bare=${wrapper bare}
      for want in \
        "--unshare-all --unshare-user --info-fd 3 --userns-block-fd 4 --block-fd 4 --die-with-parent --clearenv" \
        "--ro-bind /nix/store /nix/store --ro-bind /etc /etc --ro-bind /run/current-system /run/current-system" \
        "--proc /proc --dev /dev --tmpfs /tmp --tmpfs /home/u" \
        "--bind '/w/n o' '/w/n o' --bind ${places.state} ${places.state} --ro-bind ${places.files} ${places.files}" \
        "--bind ${places.uploads} ${places.uploads}" \
        "--bind ${places.reactions} ${places.reactions}" \
        "--bind /run/herdr-matrix-gate/u.nora /run/herdr-matrix-gate/u.nora" \
        "--ro-bind '/r o' '/r o' --chdir '/w/n o'" \
        "--setenv HOME /home/u --setenv CLAUDE_CONFIG_DIR ${places.state} --setenv HERDR_AGENT claude --setenv HERDR_MATRIX_SEEN ${places.files}/seen.json" \
        "--setenv HERDR_MATRIX_GATE_SOCKET /run/herdr-matrix-gate/u.nora/socket" \
        "--setenv HERDR_MATRIX_UPLOADS ${places.uploads}" \
        "--setenv HERDR_MATRIX_REACTIONS ${places.reactions}" \
        "--setenv K 'it'\'''s \$x'" \
        "-- /bin/probe 'a b' \"\$@\""
      do
        grep -qF -- "$want" "$full" || { echo "missing: $want"; exit 1; }
      done
      grep -qF -- "--unshare-all --die-with-parent --clearenv" "$bare"
      grep -qF -- "-- claude \"\$@\"" "$bare"
      for absent in --share-net --unshare-user --info-fd pasta resolv.conf --new-session HERDR_MATRIX_GATE_SOCKET HERDR_MATRIX_UPLOADS /run/herdr-matrix-gate /uploads/; do
        if grep -qF -- "$absent" "$bare"; then echo "present: $absent"; exit 1; fi
      done
      if grep -qF -- --new-session "$full"; then exit 1; fi
      plain=${wrapper plain}
      grep -qF -- "--unshare-all --unshare-user --info-fd 3 --userns-block-fd 4 --block-fd 4 --die-with-parent" "$plain"
      grep -qF -- "/bin/pasta --config-net --quiet -T none -U none -t none -u none --no-map-gw --dns-forward 169.254.1.1 \"\$pid\" || fail" "$plain"
      grep -qF -- "/bin/timeout 10 /nix/store/" "$plain"
      grep -qF -- "-herdr-matrix-resolv.conf \"\$(/nix/store/" "$plain"
      grep -qF -- "/bin/readlink -m /etc/resolv.conf)\" --setenv PATH" "$plain"
      for tool in mktemp mkfifo rm id readlink grep sleep; do
        if grep -qE -- "(^|[ (!])$tool " "$plain"; then echo "from PATH: $tool"; exit 1; fi
      done
      if grep -qF -- --share-net "$plain"; then exit 1; fi
      grep -qF -- "--setenv HERDR_MATRIX_UPLOADS" "$plain"
      if grep -qF -- /run/herdr-matrix-gate "$plain"; then exit 1; fi
      for want in \
        "if [ ! -L ${places.state}/CLAUDE.md ] && [ ! -s ${places.state}/CLAUDE.md ]; then" \
        "guide=(--ro-bind ${guide} ${places.state}/CLAUDE.md)" \
        "--setenv HERDR_MATRIX_REACTIONS ${places.reactions} \"\''${guide[@]}\" \\"
      do
        grep -qF -- "$want" "$plain" || { echo "missing: $want"; exit 1; }
      done
      for launcher in ${wrapper unguided} ${wrapper owned} ${wrapper piOwned}; do
        for absent in guide.md 'guide[@]'; do
          if grep -qF -- "$absent" "$launcher"; then echo "present in $launcher: $absent"; exit 1; fi
        done
      done
      grep -qF -- "--ro-bind /c.md ${places.state}/CLAUDE.md" ${wrapper owned}
      mute=${wrapper mute}
      grep -qF -- "--setenv HERDR_MATRIX_UPLOADS" "$mute"
      for absent in HERDR_MATRIX_REACTIONS /reactions/; do
        if grep -qF -- "$absent" "$mute"; then echo "present: $absent"; exit 1; fi
      done
      jq -e '.[0].sandbox == ${builtins.toJSON (places // { wakes = wakesQueue; })}' ${file woken}
      jq -e '.[0].sandbox == ${builtins.toJSON places} and (.[0] | has("wakes") | not)' ${file wakeless}
      jq -e '.[0].wakes == false and (.[0] | has("sandbox") | not) and (.[1] | has("wakes") | not)' ${file unwoken}
      jq -e 'map(has("wakes")) == [false, false]' ${file plain}
      woken=${wrapper woken}
      for want in \
        "${places.reactions} ${wakesQueue})" \
        "--bind ${wakesQueue} ${wakesQueue}" \
        "--setenv HERDR_MATRIX_REACTIONS ${places.reactions} --setenv HERDR_MATRIX_WAKES ${wakesQueue}"
      do
        grep -qF -- "$want" "$woken" || { echo "missing: $want"; exit 1; }
      done
      for launcher in "$full" "$bare" "$plain" "$mute" ${wrapper wakeless}; do
        for absent in HERDR_MATRIX_WAKES /wakes/; do
          if grep -qF -- "$absent" "$launcher"; then echo "present in $launcher: $absent"; exit 1; fi
        done
      done
      jq -e '.[0].sandbox == ${builtins.toJSON (places // { status = statusQueue; })}' ${file statused}
      jq -e '.[0].sandbox == ${builtins.toJSON places} and (.[0] | has("status") | not)' ${file statusless}
      jq -e '.[0].status == false and (.[0] | has("sandbox") | not) and (.[1] | has("status") | not)' ${file unstatused}
      jq -e 'map(has("status")) == [false, false]' ${file plain}
      statused=${wrapper statused}
      for want in \
        "${places.reactions} ${statusQueue})" \
        "--bind ${statusQueue} ${statusQueue}" \
        "--setenv HERDR_MATRIX_REACTIONS ${places.reactions} --setenv HERDR_MATRIX_STATUS ${statusQueue}"
      do
        grep -qF -- "$want" "$statused" || { echo "missing: $want"; exit 1; }
      done
      for launcher in "$full" "$bare" "$plain" "$mute" "$woken" ${wrapper statusless}; do
        for absent in HERDR_MATRIX_STATUS /status/; do
          if grep -qF -- "$absent" "$launcher"; then echo "present in $launcher: $absent"; exit 1; fi
        done
      done
      jq -e '.[0].sandbox == ${builtins.toJSON (places // { poll = pollsQueue; })}' ${file polled}
      jq -e '.[0].sandbox == ${builtins.toJSON places} and (.[0] | has("poll") | not)' ${file pollless}
      jq -e '.[0].poll == false and (.[0] | has("sandbox") | not) and (.[1] | has("poll") | not)' ${file unpolled}
      jq -e 'map(has("poll")) == [false, false]' ${file plain}
      polled=${wrapper polled}
      for want in \
        "${places.reactions} ${pollsQueue})" \
        "--bind ${pollsQueue} ${pollsQueue}" \
        "--setenv HERDR_MATRIX_REACTIONS ${places.reactions} --setenv HERDR_MATRIX_POLLS ${pollsQueue}"
      do
        grep -qF -- "$want" "$polled" || { echo "missing: $want"; exit 1; }
      done
      for launcher in "$full" "$bare" "$plain" "$mute" "$woken" "$statused" ${wrapper pollless}; do
        for absent in HERDR_MATRIX_POLLS /polls/; do
          if grep -qF -- "$absent" "$launcher"; then echo "present in $launcher: $absent"; exit 1; fi
        done
      done
      hooks=$(jq -er '.[0].hooks' ${file hooked})
      jq -e '.[0].sandbox == ${builtins.toJSON (places // { inherit events; })}' ${file hooked}
      hooked=${wrapper hooked}
      for want in \
        "${places.reactions} ${events})" \
        "--bind ${events} ${events}" \
        "--setenv HERDR_MATRIX_EVENTS ${events}" \
        "-- claude --settings $hooks \"\$@\""
      do
        grep -qF -- "$want" "$hooked" || { echo "missing: $want"; exit 1; }
      done
      for launcher in "$full" "$bare" "$plain" "$mute"; do
        for absent in HERDR_MATRIX_EVENTS /events/ --settings; do
          if grep -qF -- "$absent" "$launcher"; then echo "present in $launcher: $absent"; exit 1; fi
        done
      done
      pi=${wrapper pi}
      for want in \
        "mkdir -p -- ${piState} ${places.files} ${places.uploads}" \
        "${places.uploads} ${places.reactions}" \
        "--bind '/w/n o' '/w/n o' --bind ${piState} ${piState} --ro-bind ${places.files} ${places.files}" \
        "--setenv HOME /home/u --setenv PI_CODING_AGENT_DIR ${piState} --setenv HERDR_AGENT pi --setenv HERDR_MATRIX_SEEN ${places.files}/seen.json --setenv HERDR_MATRIX_UPLOADS" \
        "-- pi \"\$@\""
      do
        grep -qF -- "$want" "$pi" || { echo "missing: $want"; exit 1; }
      done
      if grep -qF -- CLAUDE_CONFIG_DIR "$pi"; then exit 1; fi
      jq -e '.[0].kind == "opencode" and .[0].sandbox.state == "${ocState}"' ${file opencode}
      opencode=${wrapper opencode}
      for want in \
        "--bind ${ocState} ${ocState}" \
        "--setenv HOME /home/u --setenv XDG_CACHE_HOME ${ocState}/cache --setenv XDG_CONFIG_HOME ${ocState}/config --setenv XDG_DATA_HOME ${ocState}/data --setenv XDG_STATE_HOME ${ocState}/state --setenv HERDR_AGENT opencode" \
        "if [ ! -L ${ocState}/config/opencode/AGENTS.md ] && [ ! -s ${ocState}/config/opencode/AGENTS.md ]; then" \
        "guide=(--ro-bind ${guide} ${ocState}/config/opencode/AGENTS.md)" \
        "-- opencode \"\$@\""
      do
        grep -qF -- "$want" "$opencode" || { echo "missing: $want"; exit 1; }
      done
      for absent in CLAUDE_CONFIG_DIR PI_CODING_AGENT_DIR; do
        if grep -qF -- "$absent" "$opencode"; then echo "present: $absent"; exit 1; fi
      done
      for want in \
        "if [ ! -L ${piState}/AGENTS.md ] && [ ! -s ${piState}/AGENTS.md ] && [ ! -L ${piState}/AGENTS.MD ] && [ ! -s ${piState}/AGENTS.MD ] && [ ! -L ${piState}/CLAUDE.md ] && [ ! -s ${piState}/CLAUDE.md ] && [ ! -L ${piState}/CLAUDE.MD ] && [ ! -s ${piState}/CLAUDE.MD ]; then" \
        "guide=(--ro-bind ${guide} ${piState}/AGENTS.md)"
      do
        grep -qF -- "$want" "$pi" || { echo "missing: $want"; exit 1; }
      done
      for launcher in "$full" "$bare" "$plain" "$pi"; do
        if grep -qF -- herdr-matrix/ports "$launcher"; then echo "ports: $launcher"; exit 1; fi
      done
      ported=${wrapper ported}
      inner=$(grep -o '/nix/store/[^ ]*-herdr-matrix-agent-nora-ports' "$ported")
      for want in \
        "--bind ${piState} ${piState} --ro-bind '/s o.json' '${piState}/a b/s.json' --ro-bind /m.json ${piState}/models.json --ro-bind ${places.files} ${places.files}" \
        'ports=$XDG_RUNTIME_DIR/herdr-matrix/ports/nora' \
        "--ro-bind \"\$ports\" \"\$ports\" -- $inner \"\$ports\" pi \"\$@\""
      do
        grep -qF -- "$want" "$ported" || { echo "missing: $want"; exit 1; }
      done
      for want in \
        "TCP-LISTEN:2000,bind=127.0.0.1,fork,reuseaddr UNIX-CONNECT:\"\$dir\"/2000" \
        "TCP-LISTEN:11434,bind=127.0.0.1,fork,reuseaddr UNIX-CONNECT:\"\$dir\"/11434" \
        "${pkgs.socat}/bin/socat" \
        "unset HERDR_AGENT" \
        '</dev/null >/dev/null 2>&1 &'
      do
        grep -qF -- "$want" "$inner" || { echo "missing in $inner: $want"; exit 1; }
      done
      test "$(grep -v '^$' "$inner" | tail -n 1)" = 'exec "$@"'
      recorded=${wrapper recorded}
      grep -qF -- "--bind ${places.state} ${places.state}" "$recorded"
      for dir in ${lib.escapeShellArgs recordDirs}; do
        for flag in --bind --ro-bind --bind-try --ro-bind-try; do
          if grep -qF -- "$flag $dir " "$recorded"; then echo "bound: $flag $dir"; exit 1; fi
        done
      done
      touch $out
    '';
}
