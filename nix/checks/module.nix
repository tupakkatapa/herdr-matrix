{ self, self', pkgs, lib, home, evalWith, matrix, gate, os, echo, service, agentsFile, pass, fails, ok, ... }:
let
  eval = evalWith { };
  bare = eval { programs.herdr = { enable = true; inherit matrix; }; };
  gated = args: evalWith args { programs.herdr = { enable = true; matrix = matrix // { inherit gate; }; }; };
  hears = eval {
    programs.herdr = {
      enable = true;
      matrix = matrix // {
        transcribe.model = {
          url = "https://e.org/ggml.bin";
          hash = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=";
        };
        transcribe.vocabularyFile = "/run/words";
        transcribe.gpu = 0;
      };
    };
  };
  server = pkgs.writeShellScriptBin "audiocpp_server" "";
  speaks = eval {
    programs.herdr = {
      enable = true;
      matrix = matrix // {
        speak = {
          enable = true;
          package = server;
          voice = {
            url = "https://e.org/v.safetensors";
            hash = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=";
          };
        };
      };
    };
  };
  agents = eval {
    programs.herdr = {
      enable = true;
      matrix = matrix // {
        package = echo;
        agents = {
          kate = {
            cwd = "/w/a b";
            name = "Kate";
            prefix = false;
            avatar = "/k.png";
            prompts.wake = { text = "it's 100% $HOME \"q\""; onCalendar = "hourly"; };
            prompts.mail = { text = "mail"; onCalendar = "*:0/15"; };
          };
          quiet.cwd = "/w/q";
        };
      };
    };
  };
  # The agents of `agents` with `displayName` for the old `name`, and
  # with both, where `displayName` wins
  renamed = name: eval {
    programs.herdr = {
      enable = true;
      matrix = matrix // {
        package = echo;
        agents = {
          kate = {
            cwd = "/w/a b";
            displayName = "Kate";
            prefix = false;
            avatar = "/k.png";
            prompts.wake = { text = "it's 100% $HOME \"q\""; onCalendar = "hourly"; };
            prompts.mail = { text = "mail"; onCalendar = "*:0/15"; };
          } // lib.optionalAttrs (name != null) { inherit name; };
          quiet.cwd = "/w/q";
        };
      };
    };
  };
  path = config: lib.findFirst (lib.hasPrefix "\"PATH=") "" (service config).Service.Environment;
in
{
  # Every option's description and defaultText evaluate
  module-options =
    (pkgs.nixosOptionsDoc {
      options =
        (lib.evalModules {
          modules = [ self.homeModules.default { _module.check = false; } ];
          specialArgs = { inherit pkgs; };
        }).options.programs.herdr.matrix;
    }).optionsJSON;
  # The unit: `"`, `\\` and `%` escaped for systemd, `sqlite3` on PATH,
  # other tools and the model service only with a model; the command
  # on the user's PATH;
  # the token from either file; the old names of `ownChat` with a warning
  module-config =
    let
      withSettings = settings: eval { programs.herdr = { enable = true; matrix = matrix // settings; }; };
      tokened = eval {
        programs.herdr = {
          enable = true;
          matrix = removeAttrs matrix [ "environmentFile" ] // { tokenFile = "/run/tok%en"; workspace = "/w/%x"; };
        };
      };
      own = withSettings { ownChat = { avatar = "/o.png"; prefix = false; }; };
      spawn = withSettings { spawnAvatar = "/o.png"; spawnPrefix = false; };
      renamedTo = option: lib.any (lib.hasInfix "has been renamed to `programs.herdr.matrix.ownChat.${option}'") spawn.warnings;
    in
    pass "herdr-matrix-module-config" (
      lib.elem "\"HERDR_MATRIX_HOMESERVER=https://m.example.org/a%%b\\\"c\""
        (service bare).Service.Environment
      && lib.elem "\"HERDR_MATRIX_SPAWN_PREFIX=true\"" (service bare).Service.Environment
      && lib.elem "\"HERDR_MATRIX_WORKSPACE=/home/u/Workspace\"" (service bare).Service.Environment
      && (service bare).Service.EnvironmentFile == "/run/env"
      && !((service bare).Service ? LoadCredential)
      && (service tokened).Service.LoadCredential == "token:/run/tok%%en"
      && !((service tokened).Service ? EnvironmentFile)
      && lib.elem "\"HERDR_MATRIX_WORKSPACE=/w/%%x\"" (service tokened).Service.Environment
      && lib.elem "\"HERDR_MATRIX_SPAWN_AVATAR=/o.png\"" (service own).Service.Environment
      && lib.elem "\"HERDR_MATRIX_SPAWN_PREFIX=false\"" (service own).Service.Environment
      && own.warnings == [ ]
      && service spawn == service own
      && lib.length spawn.warnings == 2
      && renamedTo "avatar"
      && renamedTo "prefix"
      && (service bare).Unit.Wants == [ ]
      && !(bare.systemd.user.services ? herdr-matrix-models)
      && !(lib.hasInfix "whisper" (path bare))
      && lib.hasInfix "sqlite" (path bare)
      && (service hears).Unit.Wants == [ "herdr-matrix-models.service" ]
      && lib.hasInfix "whisper-cpp" (path hears)
      && lib.hasInfix "ffmpeg" (path hears)
      && lib.elem "\"HERDR_MATRIX_WHISPER_VOCABULARY=/run/words\"" (service hears).Service.Environment
      && lib.elem "\"HERDR_MATRIX_WHISPER_GPU=0\"" (service hears).Service.Environment
      && !(lib.any (lib.hasPrefix "\"HERDR_MATRIX_WHISPER_VOCABULARY=") (service bare).Service.Environment)
      && agents.home.packages == [ echo ]
      && !(lib.any (lib.hasInfix "SPEAK") ((service bare).Service.Environment ++ (service hears).Service.Environment))
      && !(bare.systemd.user.services ? herdr-matrix-speak)
      && !(hears.systemd.user.services ? herdr-matrix-speak)
    );
  # Speech: ffmpeg on the PATH, without whisper; the socket of the voice
  # server for the bot; the voice, then the model, downloaded; the server
  # with its config, on Vulkan, else on the CPU
  module-speak =
    let
      empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
      voice = "/home/u/.config/herdr/models/${empty}-v.safetensors";
      model = "/home/u/.config/herdr/models/0545ad0c500015477b4fbef004810d8d1ba6aca5ccc7cbcde1dc9c7ba9556b05-phonon-31m-en-q8_0.gguf";
      unit = speaks.systemd.user.services.herdr-matrix-speak;
      default = (eval { programs.herdr = { enable = true; matrix = matrix // { speak.enable = true; }; }; }).programs.herdr.matrix.speak;
    in
    assert (service speaks).Unit.Wants == [ "herdr-matrix-models.service" ];
    assert lib.hasInfix "ffmpeg" (path speaks) && !(lib.hasInfix "whisper" (path speaks));
    assert !(lib.hasInfix "audiocpp" (path speaks));
    assert lib.elem "\"HERDR_MATRIX_SPEAK_SOCKET=%t/herdr-matrix/speak.sock\"" (service speaks).Service.Environment;
    assert unit.Unit.After == [ "herdr-matrix-models.service" ] && unit.Unit.Wants == unit.Unit.After;
    assert unit.Service.Restart == "on-failure" && unit.Install.WantedBy == [ "default.target" ];
    assert unit.Service.Environment == [ "GGML_VK_DISABLE_INTEGER_DOT_PRODUCT=1" ];
    assert lib.getName default.package == "audio-cpp" && default.threads == 8;
    assert lib.hasSuffix "/4SZHfMpw-p46Ywgs.safetensors" default.voice.url;
    pkgs.runCommand "herdr-matrix-module-speak" { nativeBuildInputs = [ pkgs.jq ]; } ''
      models=${speaks.systemd.user.services.herdr-matrix-models.Service.ExecStart}
      v=$(grep -nxF ${lib.escapeShellArg "${voice} https://e.org/v.safetensors ${empty}"} "$models" | cut -d: -f1)
      m=$(grep -nxF ${lib.escapeShellArg "${model} ${default.model.url} ${lib.head (lib.splitString "-" (baseNameOf model))}"} "$models" | cut -d: -f1)
      test "$v" -lt "$m"
      script=${unit.Service.ExecStart}
      bash -n "$script"
      for want in \
        'sock=$XDG_RUNTIME_DIR/herdr-matrix/speak.sock' \
        ${lib.escapeShellArg "for file in ${voice} ${model}; do"} \
        '--host "unix:$sock" --no-ui --backend "$1"' \
        'if ! serve vulkan; then'
      do
        grep -qF -- "$want" "$script" || { echo "missing: $want"; exit 1; }
      done
      grep -qxF '  serve cpu' "$script"
      mkdir run
      if XDG_RUNTIME_DIR=$PWD/run "$script" > said; then exit 1; fi
      test "$(cat said)" = ${lib.escapeShellArg "${voice} is missing; it may still download"}
      test -d run/herdr-matrix
      jq -e '. == {"threads": 8, "lazy_load": false, "models": [{"id": "phonon", "family": "gradium_phonon",
        "path": "${model}", "task": "tts", "mode": "offline",
        "default_request_options": {"voice_embedding_file": "${voice}"}}]}' \
        "$(grep -o -- '--config [^ ]*' "$script" | cut -d' ' -f2)"
      touch $out
    '';
  # VAD and unsure marks: by default, the unit is as without them; a
  # VAD model is downloaded beside the whisper model, its path for the bot
  module-transcribe =
    let
      empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
      model = { url = "https://e.org/ggml.bin"; hash = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU="; };
      withTranscribe = transcribe: eval { programs.herdr = { enable = true; matrix = matrix // { transcribe = { inherit model; } // transcribe; }; }; };
      plain = withTranscribe { };
      vadded = withTranscribe {
        vad = { url = "https://e.org/silero.bin"; inherit (model) hash; };
        markUnsure = false;
      };
      vad = "/home/u/.config/herdr/models/${empty}-silero.bin";
      env = name: lib.any (lib.hasPrefix "\"HERDR_MATRIX_WHISPER_${name}=");
    in
    assert service plain == service (withTranscribe { vad = null; markUnsure = true; });
    assert !(env "VAD" (service plain).Service.Environment);
    assert !(env "MARK_UNSURE" (service plain).Service.Environment);
    assert lib.elem "\"HERDR_MATRIX_WHISPER_VAD=${vad}\"" (service vadded).Service.Environment;
    assert lib.elem "\"HERDR_MATRIX_WHISPER_MARK_UNSURE=false\"" (service vadded).Service.Environment;
    pkgs.runCommand "herdr-matrix-module-transcribe" { } ''
      grep -qxF ${lib.escapeShellArg "${vad} https://e.org/silero.bin ${empty}"} ${vadded.systemd.user.services.herdr-matrix-models.Service.ExecStart}
      if grep -qF silero ${plain.systemd.user.services.herdr-matrix-models.Service.ExecStart}; then exit 1; fi
      touch $out
    '';
  # Calls: off, the unit is the same whatever else `call` sets; on, the
  # helper and the service are in its environment
  module-call =
    let
      withCall = call: eval { programs.herdr = { enable = true; matrix = matrix // { inherit call; }; }; };
      helper = pkgs.writeShellScriptBin "herdr-matrix-call" "";
      url = "https://rtc.example.org/livekit/jwt";
      on = withCall { enable = true; package = helper; serviceUrl = url; };
      unset = withCall { enable = true; package = helper; };
      plain = "http://rtc.example.org";
    in
    pass "herdr-matrix-module-call" (
      service (withCall { package = helper; serviceUrl = url; }) == service bare
      && lib.elem "\"HERDR_MATRIX_CALL_HELPER=${helper}/bin/herdr-matrix-call\"" (service on).Service.Environment
      && lib.elem "\"HERDR_MATRIX_CALL_SERVICE=${url}\"" (service on).Service.Environment
      && ok on
      && lib.elem "\"HERDR_MATRIX_CALL_HELPER=${helper}/bin/herdr-matrix-call\"" (service unset).Service.Environment
      && !(lib.any (lib.hasPrefix "\"HERDR_MATRIX_CALL_SERVICE=") (service unset).Service.Environment)
      && lib.elem "\"HERDR_MATRIX_CALL_HELPER=${lib.getExe self'.packages.herdr-matrix-call}\"" (service (withCall { enable = true; })).Service.Environment
      && fails "programs.herdr.matrix.call.package = null: a call needs the helper that carries its audio. Set programs.herdr.matrix.call.package, or set programs.herdr.matrix.call.enable = false."
        (withCall { enable = true; package = null; })
      && fails "programs.herdr.matrix.call.serviceUrl = ${builtins.toJSON plain}: the bot sends an OpenID token to it, so the URL must be https://, or http:// to localhost, 127.0.0.1 or [::1]. Use the https:// URL of the service."
        (withCall { enable = true; package = helper; serviceUrl = plain; })
    );
  # Per-agent settings: none, no file and no prompt units; else the
  # file, and a service and timer per prompt that pass its text whole.
  # The old `name` gives the file of `displayName`, with a warning.
  module-agents =
    let
      named = renamed null;
      both = renamed "Old";
      warned = value: [ "programs.herdr.matrix.agents.kate.name = \"${value}\": the option is named displayName. Set programs.herdr.matrix.agents.kate.displayName." ];
      started = eval {
        programs.herdr = {
          enable = true;
          matrix = matrix // { agents.sam = { cwd = "/w/s"; displayName = "Sam"; chat = false; autostart = true; }; };
        };
      };
      units = agents.systemd.user.services;
      timers = agents.systemd.user.timers;
      names = [ "herdr-matrix-prompt-kate-mail" "herdr-matrix-prompt-kate-wake" ];
      file = lib.removeSuffix "\"" (lib.removePrefix "\"HERDR_MATRIX_AGENTS=" (agentsFile agents));
      wake = pkgs.writeText "wake" "prompt\n--cwd\n/w/a b\nit's 100% $HOME \"q\"\n";
    in
    assert agentsFile bare == null
      && agentsFile named == agentsFile agents
      && agentsFile both == agentsFile agents
      && named.warnings == [ ]
      && agents.warnings == warned "Kate"
      && both.warnings == warned "Old"
      && lib.attrNames bare.systemd.user.services == [ "herdr-matrix" ]
      && bare.systemd.user.timers == { }
      && lib.attrNames units == [ "herdr-matrix" ] ++ names
      && lib.attrNames timers == names
      && units.herdr-matrix-prompt-kate-wake.Unit == {
      Description = "herdr-matrix prompt kate-wake";
      After = [ "herdr.service" "herdr-matrix.service" ];
    }
      && units.herdr-matrix-prompt-kate-wake.Service.Type == "oneshot"
      && timers.herdr-matrix-prompt-kate-wake == {
      Unit.Description = "herdr-matrix prompt kate-wake";
      Timer.OnCalendar = "hourly";
      Install.WantedBy = [ "timers.target" ];
    }
      && timers.herdr-matrix-prompt-kate-mail.Timer.OnCalendar == "*:0/15";
    pkgs.runCommand "herdr-matrix-module-agents" { nativeBuildInputs = [ pkgs.jq ]; } ''
      ${units.herdr-matrix-prompt-kate-wake.Service.ExecStart} > wake
      diff wake ${wake}
      test "$(${units.herdr-matrix-prompt-kate-mail.Service.ExecStart})" = "$(printf '%s\n' prompt --cwd '/w/a b' mail)"
      jq -e '. == [
        {"cwd": "/w/a b", "name": "Kate", "prefix": false, "avatar": "/k.png", "chat": true},
        {"cwd": "/w/q", "name": null, "prefix": null, "avatar": null, "chat": true}
      ]' ${file}
      jq -e '. == [
        {"cwd": "/w/s", "name": "Sam", "prefix": null, "avatar": null, "chat": false, "autostart": true}
      ]' ${lib.removeSuffix "\"" (lib.removePrefix "\"HERDR_MATRIX_AGENTS=" (agentsFile started))}
      touch $out
    '';
  # Settings that cannot work fail evaluation with the option, its value and
  # the fix; settings the bot applies in part give a warning
  module-assertion =
    let
      withSettings = settings: eval { programs.herdr = { enable = true; matrix = matrix // settings; }; };
      withAgents = agents: withSettings { inherit agents; };
      # Without a module that defines `programs.herdr.enable`
      alone = (lib.evalModules {
        modules = [ self.homeModules.default home { programs.herdr.matrix = matrix; } ];
        specialArgs = { inherit pkgs; };
      }).config;
      homeserver = url: withSettings { homeserver = url; };
      badHomeserver = url: fails "programs.herdr.matrix.homeserver = ${builtins.toJSON url}: the bot sends its token with each request, so the URL must be https://, or http:// to localhost, 127.0.0.1 or [::1]. Use the https:// URL of the homeserver."
        (homeserver url);
      badOwner = owner: fails "programs.herdr.matrix.owner = ${builtins.toJSON owner}: a Matrix user id has the form @local:server. Use the full id, such as \"@alice:example.org\"."
        (withSettings { inherit owner; });
      prompted = id: withAgents { ${id} = { cwd = "/w/a"; prompts.wake = { text = "wake"; onCalendar = "hourly"; }; }; };
      shared = withAgents { a.cwd = "/w/x"; b.cwd = "/w/x/"; c.cwd = "/w/x"; d.cwd = "/w/x/y"; };
    in
    pass "herdr-matrix-module-assertion" (
      fails "programs.herdr.enable = false: programs.herdr.matrix needs herdr. Set programs.herdr.enable = true."
        (eval { programs.herdr.matrix = matrix; })
      && fails "programs.herdr.matrix needs a module that defines programs.herdr.enable and programs.herdr.package." alone
      && ok bare
      && lib.all badHomeserver [ "http://m.example.org" "http://localhost.example.org" "http://127.0.0.1.example.org" "http://[::2]" "ftp://localhost" "m.example.org" "" ]
      && lib.all (url: ok (homeserver url)) [ "https://m.example.org" "http://localhost" "http://localhost:8008/x" "http://127.0.0.1:8008" "http://127.1.2.3" "http://[::1]:8008" "http://[0:0:0:0:0:0:0:1]/" ]
      && lib.all badOwner [ "alice" "@alice" "alice:example.org" "@:example.org" ]
      && fails "programs.herdr.matrix.agents.nora.cwd = \"Workspace/nora\": the folder must be an absolute path, as herdr reports it. Use a path such as \"\${config.home.homeDirectory}/Workspace/nora\"."
        (withAgents { nora.cwd = "Workspace/nora"; })
      && shared.warnings == [ "programs.herdr.matrix.agents.a.cwd = \"/w/x\": the agents a, b and c work in the same folder, and the bot applies the settings of one agent per folder. Give each agent its own cwd." ]
      && ok shared
      && ok (withAgents { a.cwd = "/w/x"; b.cwd = "/w/x/y"; c.cwd = "/w/xy"; })
      && (withAgents { a.cwd = "/w/x"; b.cwd = "/w/x/y"; c.cwd = "/w/xy"; }).warnings == [ ]
      && fails "programs.herdr.matrix.tokenFile = null: the bot needs its as_token from tokenFile or environmentFile. Set programs.herdr.matrix.tokenFile."
        (eval { programs.herdr = { enable = true; matrix = removeAttrs matrix [ "environmentFile" ]; }; })
      && fails "programs.herdr.matrix.tokenFile = \"/run/tok\": programs.herdr.matrix.environmentFile is set too, and the bot takes its as_token from one file. Remove one of them."
        (withSettings { tokenFile = "/run/tok"; })
      && ok (eval { programs.herdr = { enable = true; matrix = removeAttrs matrix [ "environmentFile" ] // { tokenFile = "/run/tok"; }; }; })
      && fails "programs.herdr.matrix.agents.\"a b\": the attribute name of an agent with prompts goes into systemd unit names, so it takes only letters, digits, `-`, `_`, `.`, `:`, `@` and `\\`. Rename it, such as \"a-b\"."
        (prompted "a b")
      && fails "programs.herdr.matrix.agents.a.prompts.\"x/y\": the name of a prompt goes into systemd unit names, so it takes only letters, digits, `-`, `_`, `.`, `:`, `@` and `\\`. Rename it, such as \"x-y\"."
        (withAgents { a = { cwd = "/w/a"; prompts."x/y" = { text = "t"; onCalendar = "hourly"; }; }; })
      && lib.all (id: ok (prompted id)) [ "a.b" "a_b-c" "a:b" "a@b" ]
      && ok (withAgents { "a b".cwd = "/w/a"; })
    );
  # The guide is in the package, at the path of the read-only option
  module-guide = pkgs.runCommand "herdr-matrix-module-guide" { } ''
    test ${bare.programs.herdr.matrix.guide} = ${self'.packages.herdr-matrix}/share/herdr-matrix/guide.md
    cmp ${bare.programs.herdr.matrix.guide} ${../../docs/guide.md}
    touch $out
  '';
  # The gate needs the bot and the NixOS module, and leaves the bot's units alone
  module-gate =
    let
      needsOs = fails "programs.herdr.matrix.gate.enable = true: the gate runs as a system service, which only the NixOS module makes; standalone Home Manager cannot run it. Import herdr-matrix.nixosModules.default in the NixOS configuration, and run Home Manager as its NixOS module.";
    in
    pass "herdr-matrix-module-gate" (
      needsOs (gated { })
      && needsOs (gated { osConfig = null; })
      && needsOs (gated { osConfig = { }; })
      && ok (gated { osConfig = os; })
      && (gated { osConfig = os; }).systemd.user == bare.systemd.user
      && fails "programs.herdr.matrix.enable = false: programs.herdr.matrix.gate.enable needs the chat. Set programs.herdr.matrix.enable = true."
        (evalWith { osConfig = os; } { programs.herdr.matrix.gate = gate; })
    );
}
