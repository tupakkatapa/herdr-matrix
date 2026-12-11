{ self, self', pkgs, lib, home, evalWith, matrix, gate, os, echo, service, agentsFile, holds, pass, fails, ok, ... }:
let
  eval = evalWith { };
  bare = eval { programs.herdr = { enable = true; inherit matrix; }; };
  gated = args: evalWith args { programs.herdr = { enable = true; matrix = matrix // { inherit gate; }; }; };
  hears = eval {
    programs.herdr = {
      enable = true;
      matrix = matrix // {
        transcribe.enable = true;
        transcribe.model = {
          url = "https://e.org/ggml.bin";
          hash = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=";
        };
        transcribe.vocabularyFile = "/run/words";
        transcribe.gpuDevice = 0;
      };
    };
  };
  # Prints its arguments, one per line
  server = pkgs.writeShellScriptBin "audiocpp_server" ''printf '%s\n' "$@"'';
  speaking = config: eval (config // {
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
  });
  speaks = speaking { };
  agents = eval {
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
          };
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
  # the token from either file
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
    in
    pass "herdr-matrix-module-config" {
      homeserver-escaped = lib.elem "\"HERDR_MATRIX_HOMESERVER=https://m.example.org/a%%b\\\"c\""
        (service bare).Service.Environment;
      prefix-default = lib.elem "\"HERDR_MATRIX_OWN_CHAT_PREFIX=true\"" (service bare).Service.Environment;
      workspace-default = lib.elem "\"HERDR_MATRIX_WORKSPACE=/home/u/Workspace\"" (service bare).Service.Environment;
      typing-hold-default = lib.elem "\"HERDR_MATRIX_TYPING_HOLD=20\"" (service bare).Service.Environment;
      typing-hold-off = lib.elem "\"HERDR_MATRIX_TYPING_HOLD=0\"" (service (withSettings { typingHold = 0; })).Service.Environment;
      environment-file = (service bare).Service.EnvironmentFile == "/run/env";
      environment-file-no-credential = !((service bare).Service ? LoadCredential);
      token-credential = (service tokened).Service.LoadCredential == "token:/run/tok%%en";
      token-no-environment-file = !((service tokened).Service ? EnvironmentFile);
      workspace-escaped = lib.elem "\"HERDR_MATRIX_WORKSPACE=/w/%%x\"" (service tokened).Service.Environment;
      own-avatar = lib.elem "\"HERDR_MATRIX_OWN_CHAT_AVATAR=/o.png\"" (service own).Service.Environment;
      own-prefix = lib.elem "\"HERDR_MATRIX_OWN_CHAT_PREFIX=false\"" (service own).Service.Environment;
      own-no-warnings = own.warnings == [ ];
      bare-wants-nothing = (service bare).Unit.Wants == [ ];
      bare-no-models = !(bare.systemd.user.services ? herdr-matrix-models);
      bare-no-whisper = !(lib.hasInfix "whisper" (path bare));
      bare-sqlite = lib.hasInfix "sqlite" (path bare);
      hears-wants-models = (service hears).Unit.Wants == [ "herdr-matrix-models.service" ];
      hears-whisper = lib.hasInfix "whisper-cpp" (path hears);
      hears-ffmpeg = lib.hasInfix "ffmpeg" (path hears);
      hears-vocabulary = lib.elem "\"HERDR_MATRIX_WHISPER_VOCABULARY=/run/words\"" (service hears).Service.Environment;
      hears-gpu = lib.elem "\"HERDR_MATRIX_WHISPER_GPU=0\"" (service hears).Service.Environment;
      models-retry = removeAttrs hears.systemd.user.services.herdr-matrix-models.Service [ "ExecStart" ] == {
        Type = "oneshot";
        Restart = "on-failure";
        RestartSec = 30;
        RestartSteps = 5;
        RestartMaxDelaySec = "30min";
      };
      bare-no-vocabulary = !(lib.any (lib.hasPrefix "\"HERDR_MATRIX_WHISPER_VOCABULARY=") (service bare).Service.Environment);
      command-on-path = agents.home.packages == [ echo ];
      no-speak-socket = !(lib.any (lib.hasInfix "SPEAK") ((service bare).Service.Environment ++ (service hears).Service.Environment));
      bare-no-speak = !(bare.systemd.user.services ? herdr-matrix-speak);
      hears-no-speak = !(hears.systemd.user.services ? herdr-matrix-speak);
    };
  # Speech: ffmpeg on the PATH, without whisper; the socket of the voice
  # server for the bot; the voice, then the model, downloaded; the server
  # once both are there, with its config, on Vulkan, on the socket
  module-speak =
    let
      empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
      voiceName = "${empty}-v.safetensors";
      modelName = "0545ad0c500015477b4fbef004810d8d1ba6aca5ccc7cbcde1dc9c7ba9556b05-phonon-31m-en-q8_0.gguf";
      voice = "/home/u/.config/herdr/models/${voiceName}";
      model = "/home/u/.config/herdr/models/${modelName}";
      unit = speaks.systemd.user.services.herdr-matrix-speak;
      # With the models in the build directory
      local = (speaking { xdg.configHome = "c"; }).systemd.user.services.herdr-matrix-speak;
      default = (eval { programs.herdr = { enable = true; matrix = matrix // { speak.enable = true; }; }; }).programs.herdr.matrix.speak;
    in
    assert (service speaks).Unit.Wants == [ "herdr-matrix-models.service" ];
    assert lib.hasInfix "ffmpeg" (path speaks) && !(lib.hasInfix "whisper" (path speaks));
    assert !(lib.hasInfix "audiocpp" (path speaks));
    assert lib.elem "\"HERDR_MATRIX_SPEAK_SOCKET=%t/herdr-matrix/speak/speak.sock\"" (service speaks).Service.Environment;
    assert unit.Unit.After == [ "herdr-matrix-models.service" ] && unit.Unit.Wants == unit.Unit.After;
    assert unit.Service.Restart == "always" && unit.Service.RestartSec == 10;
    assert unit.Service.RestartSteps == 5 && unit.Service.RestartMaxDelaySec == "5min";
    assert unit.Service.RestartPreventExitStatus == 3 && unit.Install.WantedBy == [ "default.target" ];
    assert unit.Service.Environment == [ "GGML_VK_DISABLE_INTEGER_DOT_PRODUCT=1" ];
    # Confined: no network, the file system read-only, no home but the
    # model files and the socket's own directory, no device but the GPU
    assert removeAttrs unit.Service [ "ExecStart" "Environment" "Restart" "RestartSec" "RestartSteps" "RestartMaxDelaySec" "RestartPreventExitStatus" ] == {
      ExecStartPre = "+${pkgs.coreutils}/bin/mkdir -p -m 0700 %t/herdr-matrix %t/herdr-matrix/speak";
      PrivateUsers = true;
      PrivateNetwork = true;
      RestrictAddressFamilies = "AF_UNIX";
      NoNewPrivileges = true;
      ProtectSystem = "strict";
      ProtectHome = "tmpfs";
      PrivateTmp = true;
      PrivateDevices = true;
      DeviceAllow = "char-drm rw";
      BindPaths = [ "%t/herdr-matrix/speak" "-/dev/dri" ];
      BindReadOnlyPaths = [ "-${voice}" "-${model}" ];
    };
    assert lib.getName default.package == "audio-cpp" && default.threads == 8;
    assert lib.hasSuffix "/4SZHfMpw-p46Ywgs.safetensors" default.voice.url;
    pkgs.runCommand "herdr-matrix-module-speak" { nativeBuildInputs = [ pkgs.jq ]; } ''
      models=${speaks.systemd.user.services.herdr-matrix-models.Service.ExecStart}
      v=$(grep -nxF ${lib.escapeShellArg "${voice} https://e.org/v.safetensors ${empty}"} "$models" | cut -d: -f1)
      m=$(grep -nxF ${lib.escapeShellArg "${model} ${default.model.url} ${lib.head (lib.splitString "-" (baseNameOf model))}"} "$models" | cut -d: -f1)
      test "$v" -lt "$m"
      grep -qF -- "start --no-block herdr-matrix-speak.service" "$models"
      mkdir run
      status=0
      XDG_RUNTIME_DIR=$PWD/run ${unit.Service.ExecStart} > said || status=$?
      test "$status" = 3
      test "$(cat said)" = ${lib.escapeShellArg "${voice} is missing; herdr-matrix-models did not download it"}
      test "$(stat -c %a run/herdr-matrix/speak)" = 700
      mkdir -p c/herdr/models
      touch c/herdr/models/${voiceName}
      status=0
      XDG_RUNTIME_DIR=$PWD/run ${local.Service.ExecStart} > said || status=$?
      test "$status" = 3
      test "$(cat said)" = ${lib.escapeShellArg "c/herdr/models/${modelName} is missing; herdr-matrix-models did not download it"}
      touch c/herdr/models/${modelName}
      XDG_RUNTIME_DIR=$PWD/run ${local.Service.ExecStart} > argv
      test "$(sed 2d argv)" = "$(printf '%s\n' --config --host "unix:$PWD/run/herdr-matrix/speak/speak.sock" --no-ui --backend vulkan)"
      jq -e '. == {"threads": 8, "lazy_load": false, "models": [{"id": "phonon", "family": "gradium_phonon",
        "path": "c/herdr/models/${modelName}", "task": "tts", "mode": "offline",
        "default_request_options": {"voice_embedding_file": "c/herdr/models/${voiceName}"}},
        {"id": "phonon-stream", "family": "gradium_phonon",
        "path": "c/herdr/models/${modelName}", "task": "tts", "mode": "streaming",
        "default_request_options": {"voice_embedding_file": "c/herdr/models/${voiceName}"}}]}' \
        "$(sed -n 2p argv)"
      touch $out
    '';
  # The CPU speaks only when Vulkan fails before its socket is up; a later
  # end of the server ends the script, and systemd starts it on Vulkan again
  module-speak-fallback =
    let
      empty = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=";
      server = pkgs.writeShellScriptBin "audiocpp_server" ''
        echo "$7" >> backends
        if [ "$7" = vulkan ]; then
          case $VULKAN in
            early) exit 1 ;;
            late) touch "''${4#unix:}"; exit 134 ;;
          esac
        fi
      '';
      unit = (eval {
        xdg.configHome = "c";
        programs.herdr = {
          enable = true;
          matrix = matrix // {
            speak = {
              enable = true;
              package = server;
              voice = { url = "https://e.org/v.safetensors"; hash = empty; };
              model = { url = "https://e.org/m.gguf"; hash = empty; };
            };
          };
        };
      }).systemd.user.services.herdr-matrix-speak;
    in
    pkgs.runCommand "herdr-matrix-module-speak-fallback" { } ''
      mkdir -p run c/herdr/models
      touch c/herdr/models/e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855-{v.safetensors,m.gguf}
      speak() {
        rm -f backends
        status=0
        VULKAN=$1 XDG_RUNTIME_DIR=$PWD/run ${unit.Service.ExecStart} > said || status=$?
      }
      speak early
      test "$status" = 0
      test "$(echo $(cat backends))" = "vulkan cpu"
      grep -qxF "the Vulkan backend failed; the CPU speaks" said
      speak late
      test "$status" = 134
      test "$(cat backends)" = vulkan
      speak ok
      test "$status" = 0
      test "$(cat backends)" = vulkan
      touch $out
    '';
  # The warm whisper: by default only with calls. On, the socket for the
  # bot, and the server once the model is there, with the VAD model and the
  # GPU when set. Confined as the voice server, with the loopback of its own
  # network for socat; the GPU only with `gpuDevice`. A download starts it
  # again. An end of the server's own is no missing model, also on a GPU
  # that fails. It starts nothing in the host's network. The socket is only
  # the user's
  module-hear =
    let
      empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
      hash = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=";
      model = "c/herdr/models/${empty}-ggml.bin";
      vad = "c/herdr/models/${empty}-silero.bin";
      # Prints its arguments, one per line, and ends with `$GPU` on a GPU,
      # else with `$STATUS`
      whisper = pkgs.writeShellScriptBin "whisper-server" ''
        printf '%s\n' "$@"
        case " $* " in *" -dev "*) exit "''${GPU:-0}" ;; esac
        exit "''${STATUS:-0}"
      '';
      helper = pkgs.writeShellScriptBin "herdr-matrix-call" "";
      call = { enable = true; package = helper; livekitServiceUrl = "https://rtc.example.org/livekit/jwt"; };
      withHearing = transcribe: settings: eval {
        xdg.configHome = "c";
        programs.herdr = {
          enable = true;
          matrix = matrix // settings // {
            transcribe = {
              enable = true;
              package = whisper;
              model = { url = "https://e.org/ggml.bin"; inherit hash; };
              vad = { url = "https://e.org/silero.bin"; inherit hash; };
            } // transcribe;
          };
        };
      };
      calls = withHearing { } { inherit call; };
      cold = withHearing { keepLoaded = false; } { inherit call; };
      messages = withHearing { } { };
      gpu = withHearing { keepLoaded = true; gpuDevice = 1; vad = null; } { };
      unit = config: config.systemd.user.services.herdr-matrix-hear;
      socket = "\"HERDR_MATRIX_WHISPER_SOCKET=%t/herdr-matrix/hear/hear.sock\"";
      hears = config: config.systemd.user.services ? herdr-matrix-hear;
      fetch = config: config.systemd.user.services.herdr-matrix-models.Service.ExecStart;
      # Outside the unit's namespaces, with the directory as its argument
      pre = config: builtins.match "[+](/nix/store/[^ ]*-herdr-matrix-hear-pre) %t/herdr-matrix/hear" (unit config).Service.ExecStartPre;
      confined = {
        PrivateUsers = true;
        PrivateNetwork = true;
        RestrictAddressFamilies = "AF_UNIX AF_INET";
        NoNewPrivileges = true;
        ProtectSystem = "strict";
        ProtectHome = "tmpfs";
        PrivateTmp = true;
        PrivateDevices = true;
      };
      policy = [ "ExecStart" "Restart" "RestartSec" "RestartSteps" "RestartMaxDelaySec" "RestartPreventExitStatus" "ExecStartPre" ];
      unused = "programs.herdr.matrix.transcribe.* is set but transcribe.enable is false: transcription is off. Set programs.herdr.matrix.transcribe.enable = true.";
    in
    assert holds
      {
        calls-default = calls.programs.herdr.matrix.transcribe.keepLoaded;
        messages-default = !messages.programs.herdr.matrix.transcribe.keepLoaded;
        calls-unit = hears calls;
        calls-socket = lib.elem socket (service calls).Service.Environment;
        cold-no-unit = !(hears cold) && !(lib.elem socket (service cold).Service.Environment);
        messages-no-unit = !(hears messages) && !(lib.elem socket (service messages).Service.Environment);
        gpu-unit = hears gpu && lib.elem socket (service gpu).Service.Environment;
        unit-after-models = (unit calls).Unit.After == [ "herdr-matrix-models.service" ] && (unit calls).Unit.Wants == (unit calls).Unit.After;
        unit-pre = pre calls != null && pre gpu != null;
        unit-restarts = lib.getAttrs [ "Restart" "RestartSec" "RestartSteps" "RestartMaxDelaySec" "RestartPreventExitStatus" ] (unit calls).Service == {
          Restart = "always";
          RestartSec = 10;
          RestartSteps = 5;
          RestartMaxDelaySec = "5min";
          RestartPreventExitStatus = 3;
        };
        unit-installed = (unit calls).Install.WantedBy == [ "default.target" ];
        unit-confined = removeAttrs (unit calls).Service policy == confined // {
          BindPaths = [ "%t/herdr-matrix/hear" ];
          BindReadOnlyPaths = [ "-${model}" "-${vad}" ];
        };
        gpu-confined = removeAttrs (unit gpu).Service policy == confined // {
          DeviceAllow = "char-drm rw";
          BindPaths = [ "%t/herdr-matrix/hear" "-/dev/dri" ];
          BindReadOnlyPaths = [ "-${model}" ];
        };
        off-warns = (eval { programs.herdr = { enable = true; matrix = matrix // { transcribe.keepLoaded = true; }; }; }).warnings == [ unused ];
        calls-ok = ok calls && ok gpu;
      };
    pkgs.runCommand "herdr-matrix-module-hear" { } ''
      grep -qF -- "restart --no-block herdr-matrix-hear.service" ${fetch calls}
      if grep -qF herdr-matrix-hear ${fetch cold}; then exit 1; fi
      # The pre-start makes the directories and writes the inode of the
      # network namespace it runs in: the host's. A symlink that the server
      # left in its directory goes, and its target stays as it was
      pre=${lib.removePrefix "+" (lib.head (lib.splitString " " (unit calls).Service.ExecStartPre))}
      "$pre" "$PWD/run/herdr-matrix/hear"
      test "$(stat -c %a run/herdr-matrix run/herdr-matrix/hear)" = "$(printf '700\n700')"
      here=$(stat -Lc %i /proc/self/ns/net)
      test "$(cat run/herdr-matrix/hear/host-net)" = "$here"
      echo kept > planted
      ln -sf "$PWD/planted" run/herdr-matrix/hear/host-net
      "$pre" "$PWD/run/herdr-matrix/hear"
      test "$(cat planted)" = kept
      test ! -L run/herdr-matrix/hear/host-net
      test "$(cat run/herdr-matrix/hear/host-net)" = "$here"
      # The socat of a run is left listening; the next one takes its socket
      hear() {
        status=0
        XDG_RUNTIME_DIR=$PWD/run STATUS=$2 GPU=$3 "$1" > said || status=$?
      }
      calls=${(unit calls).Service.ExecStart}
      gpu=${(unit gpu).Service.ExecStart}
      argv() {
        printf '%s\n' -m ${model} -t "$(nproc)" --host 127.0.0.1 --port 8080 "$@"
      }
      hear "$calls" 0 0
      test "$status" = 3
      test "$(cat said)" = ${lib.escapeShellArg "${model} is missing; herdr-matrix-models did not download it"}
      mkdir -p c/herdr/models
      touch ${model}
      # This build's network is the one the pre-start saw: as a unit that
      # systemd could not give one of its own
      hear "$calls" 0 0
      test "$status" = 3
      test "$(cat said)" = "the unit shares the network of the host: systemd could not give it one of its own, so whisper-server does not start"
      rm run/herdr-matrix/hear/host-net
      hear "$calls" 0 0
      test "$status" = 3
      test "$(tail -n 1 said)" = "the network of the host is not known, so whisper-server does not start"
      # Another namespace than the one the pre-start saw
      echo 1 > run/herdr-matrix/hear/host-net
      hear "$calls" 0 0
      test "$status" = 0
      test "$(cat said)" = "$(argv -vm ${vad})"
      for _ in $(seq 50); do
        [ -S run/herdr-matrix/hear/hear.sock ] && break
        sleep 0.1
      done
      test "$(stat -c %a run/herdr-matrix/hear/hear.sock)" = 600
      hear "$calls" 3 0
      test "$status" = 1
      hear "$gpu" 0 0
      test "$status" = 0
      test "$(cat said)" = "$(argv -dev 1)"
      # A GPU start that fails restarts, never on the CPU: whisper-cli
      # hears meanwhile
      hear "$gpu" 0 3
      test "$status" = 1
      test "$(cat said)" = "$(argv -dev 1)"
      hear "$gpu" 0 134
      test "$status" = 1
      test "$(cat said)" = "$(argv -dev 1)"
      touch $out
    '';
  # VAD and unsure marks: without the VAD model and with the marks, the
  # unit is as without them; a VAD model is downloaded beside the whisper
  # model, its path for the bot
  module-transcribe =
    let
      empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
      model = { url = "https://e.org/ggml.bin"; hash = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU="; };
      withTranscribe = transcribe: eval { programs.herdr = { enable = true; matrix = matrix // { transcribe = { enable = true; inherit model; } // transcribe; }; }; };
      plain = withTranscribe { vad = null; };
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
      if grep -qF herdr-matrix-speak ${plain.systemd.user.services.herdr-matrix-models.Service.ExecStart}; then exit 1; fi
      if grep -qF restart ${plain.systemd.user.services.herdr-matrix-models.Service.ExecStart}; then exit 1; fi
      touch $out
    '';
  # Transcription only with `transcribe.enable`: off, no whisper and no
  # whisper model, and a warning when another transcribe option is set; on,
  # the pinned model and VAD; a GPU selects the Vulkan build, unless the
  # package is set
  module-transcribe-enable =
    let
      models = "/home/u/.config/herdr/models";
      modelUrl = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin";
      modelSha = "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2";
      model = "${models}/${modelSha}-ggml-large-v3-turbo-q5_0.bin";
      vadUrl = "https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin";
      vadSha = "2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987";
      vad = "${models}/${vadSha}-ggml-silero-v6.2.0.bin";
      # With speech, so that the models service is there without transcription
      withTranscribe = transcribe: eval { programs.herdr = { enable = true; matrix = matrix // { inherit transcribe; speak = { enable = true; package = server; }; }; }; };
      off = withTranscribe { model = { url = "https://e.org/ggml.bin"; hash = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU="; }; };
      on = withTranscribe { enable = true; };
      gpu = withTranscribe { enable = true; gpuDevice = 0; };
      own = pkgs.writeShellScriptBin "whisper-cli" "";
      env = config: (service config).Service.Environment;
      vulkan = pkgs.whisper-cpp.override { vulkanSupport = true; };
      unused = "programs.herdr.matrix.transcribe.* is set but transcribe.enable is false: transcription is off. Set programs.herdr.matrix.transcribe.enable = true.";
      fetch = config: config.systemd.user.services.herdr-matrix-models.Service.ExecStart;
    in
    assert holds
      {
        off-no-whisper-env = !(lib.any (lib.hasPrefix "\"HERDR_MATRIX_WHISPER_") (env off));
        off-no-whisper = !(lib.hasInfix "whisper" (path off));
        off-warns = off.warnings == [ unused ];
        off-each-warns = lib.all (t: (withTranscribe t).warnings == [ unused ]) [{ vad = null; } { vocabularyFile = "/w"; } { language = "en"; } { gpuDevice = 0; }];
        off-default-no-warnings = (withTranscribe { }).warnings == [ ];
        on-no-warnings = on.warnings == [ ] && gpu.warnings == [ ];
        on-model = lib.elem "\"HERDR_MATRIX_WHISPER_MODEL=${model}\"" (env on);
        on-vad = lib.elem "\"HERDR_MATRIX_WHISPER_VAD=${vad}\"" (env on);
        on-cpu = on.programs.herdr.matrix.transcribe.package == pkgs.whisper-cpp;
        on-no-gpu = !(lib.any (lib.hasPrefix "\"HERDR_MATRIX_WHISPER_GPU=") (env on));
        gpu-vulkan = gpu.programs.herdr.matrix.transcribe.package == vulkan;
        gpu-on-path = lib.hasInfix (builtins.unsafeDiscardStringContext "${vulkan}/bin") (path gpu);
        gpu-env = lib.elem "\"HERDR_MATRIX_WHISPER_GPU=0\"" (env gpu);
        package-kept = (withTranscribe { enable = true; gpuDevice = 0; package = own; }).programs.herdr.matrix.transcribe.package == own;
      };
    pkgs.runCommand "herdr-matrix-module-transcribe-enable" { } ''
      if grep -qF e.org/ggml.bin ${fetch off}; then exit 1; fi
      grep -qxF ${lib.escapeShellArg "${model} ${modelUrl} ${modelSha}"} ${fetch on}
      grep -qxF ${lib.escapeShellArg "${vad} ${vadUrl} ${vadSha}"} ${fetch on}
      touch $out
    '';
  # The old names of renamed options set the new ones, with a warning
  module-renamed =
    let
      url = "https://rtc.example.org/livekit/jwt";
      old = eval {
        programs.herdr = {
          enable = true;
          matrix = matrix // {
            transcribe = { enable = true; gpu = 0; };
            call = { enable = true; package = pkgs.writeShellScriptBin "herdr-matrix-call" ""; serviceUrl = url; };
            speak.enable = true;
          };
        };
      };
      env = (service old).Service.Environment;
      renamed = from: to: lib.any (w: lib.hasInfix "`programs.herdr.matrix.${from}' defined in" w && lib.hasInfix "renamed to `programs.herdr.matrix.${to}'" w) old.warnings;
    in
    pass "herdr-matrix-module-renamed" {
      gpu-set = old.programs.herdr.matrix.transcribe.gpuDevice == 0;
      gpu-env = lib.elem "\"HERDR_MATRIX_WHISPER_GPU=0\"" env;
      gpu-warns = renamed "transcribe.gpu" "transcribe.gpuDevice";
      service-set = old.programs.herdr.matrix.call.livekitServiceUrl == url;
      service-env = lib.elem "\"HERDR_MATRIX_CALL_SERVICE=${url}\"" env;
      service-warns = renamed "call.serviceUrl" "call.livekitServiceUrl";
      only-renames-warn = lib.length old.warnings == 2;
      old-ok = ok old;
    };
  # Calls: off, the unit is the same whatever else `call` sets; on, the
  # helper, the service and the silences are in its environment. A call
  # needs the service and whisper; without a voice, a warning. A silence
  # is from the helper's 0.7 s to 10 s, the unfinished one no shorter
  module-call =
    let
      model = { url = "https://e.org/ggml.bin"; hash = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU="; };
      withCall = settings: eval { programs.herdr = { enable = true; matrix = matrix // { transcribe = { enable = true; inherit model; vad = model; }; } // settings; }; };
      helper = pkgs.writeShellScriptBin "herdr-matrix-call" "";
      url = "https://rtc.example.org/livekit/jwt";
      call = { enable = true; package = helper; livekitServiceUrl = url; };
      on = withCall { inherit call; };
      plain = "http://rtc.example.org";
      off = eval { programs.herdr = { enable = true; matrix = matrix // { call = { package = helper; livekitServiceUrl = url; }; }; }; };
      speakless = "programs.herdr.matrix.speak.enable = false: the bot cannot say the answers in a call; they come as text only. Set programs.herdr.matrix.speak.enable = true.";
    in
    pass "herdr-matrix-module-call" {
      off-unit-unchanged = service off == service bare;
      off-no-warnings = off.warnings == [ ];
      on-helper = lib.any (v: builtins.match "\"HERDR_MATRIX_CALL_HELPER=/nix/store/[^/]*-herdr-matrix-call\"" v != null) (service on).Service.Environment;
      on-service = lib.elem "\"HERDR_MATRIX_CALL_SERVICE=${url}\"" (service on).Service.Environment;
      on-silence = lib.elem "\"HERDR_MATRIX_CALL_SILENCE=1.500000\"" (service on).Service.Environment;
      on-unfinished = lib.elem "\"HERDR_MATRIX_CALL_UNFINISHED_SILENCE=3\"" (service on).Service.Environment;
      on-echo-coupling = lib.elem "\"HERDR_MATRIX_CALL_ECHO_COUPLING=-15\"" (service on).Service.Environment;
      echo-coupling-set = lib.elem "\"HERDR_MATRIX_CALL_ECHO_COUPLING=-25.500000\"" (service (withCall { call = call // { echoCoupling = -25.5; }; })).Service.Environment;
      echo-coupling-max = !(builtins.tryEval (withCall { call = call // { echoCoupling = 5; }; }).programs.herdr.matrix.call.echoCoupling).success;
      echo-coupling-min = !(builtins.tryEval (withCall { call = call // { echoCoupling = -41; }; }).programs.herdr.matrix.call.echoCoupling).success;
      on-hush = lib.elem "\"HERDR_MATRIX_CALL_HUSH=0.250000\"" (service on).Service.Environment;
      hush-set = lib.elem "\"HERDR_MATRIX_CALL_HUSH=0.400000\"" (service (withCall { call = call // { hush = 0.4; }; })).Service.Environment;
      hush-max = !(builtins.tryEval (withCall { call = call // { hush = 0.7; }; }).programs.herdr.matrix.call.hush).success;
      hush-min = !(builtins.tryEval (withCall { call = call // { hush = 0.05; }; }).programs.herdr.matrix.call.hush).success;
      silence-min = !(builtins.tryEval (withCall { call = call // { silence = 0.6; }; }).programs.herdr.matrix.call.silence).success;
      silence-max = !(builtins.tryEval (withCall { call = call // { unfinishedSilence = 11; }; }).programs.herdr.matrix.call.unfinishedSilence).success;
      unfinished-not-shorter = fails "programs.herdr.matrix.call.unfinishedSilence = 1: it is shorter than programs.herdr.matrix.call.silence = 2. Set programs.herdr.matrix.call.unfinishedSilence to 2 or more."
        (withCall { call = call // { silence = 2; unfinishedSilence = 1; }; });
      on-ok = ok on;
      speakless-warns = on.warnings == [ speakless ];
      speaking-no-warnings = (withCall { inherit call; speak.enable = true; }).warnings == [ ];
      default-helper = "${(withCall { call = { enable = true; livekitServiceUrl = url; }; }).programs.herdr.matrix.call.package}" == "${self'.packages.herdr-matrix-call}";
      needs-service = fails "programs.herdr.matrix.call.livekitServiceUrl = null: the bot joins a call only through the authorization service of its media server. Set programs.herdr.matrix.call.livekitServiceUrl, or set programs.herdr.matrix.call.enable = false."
        (withCall { call = { enable = true; package = helper; }; });
      needs-whisper = fails "programs.herdr.matrix.transcribe.enable = false: the bot hears what you say in a call with whisper. Set programs.herdr.matrix.transcribe.enable = true, or set programs.herdr.matrix.call.enable = false."
        (eval { programs.herdr = { enable = true; matrix = matrix // { transcribe = { inherit model; vad = model; }; inherit call; }; }; });
      needs-vad = fails "programs.herdr.matrix.transcribe.vad = null: in a call the microphone is open all the time, and without the VAD model noise becomes invented prompts. Set programs.herdr.matrix.transcribe.vad, or set programs.herdr.matrix.call.enable = false."
        (eval { programs.herdr = { enable = true; matrix = matrix // { transcribe = { enable = true; vad = null; }; inherit call; }; }; });
      default-vad-ok = ok (eval { programs.herdr = { enable = true; matrix = matrix // { transcribe.enable = true; inherit call; }; }; });
      needs-safe-service = fails "programs.herdr.matrix.call.livekitServiceUrl = ${builtins.toJSON plain}: the bot sends an OpenID token to it, so the URL must be https://, or http:// to localhost, 127.0.0.1 or [::1]. Use the https:// URL of the service."
        (withCall { call = call // { livekitServiceUrl = plain; }; });
    };
  # Keyword mode: without a keyword, nothing changes; with one, the unit
  # names the model, the threshold and the follow-up, and the agents file
  # the keyword with its tokens, made at build time. A keyword is two to
  # four words of letters
  module-keyword =
    let
      model = { url = "https://e.org/ggml.bin"; hash = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU="; };
      call = { enable = true; package = pkgs.writeShellScriptBin "herdr-matrix-call" ""; livekitServiceUrl = "https://rtc.example.org/livekit/jwt"; };
      with' = settings: keyword: eval {
        programs.herdr = {
          enable = true;
          matrix = matrix // { transcribe = { enable = true; inherit model; vad = model; }; agents.nora = { cwd = "/w/n"; call = { inherit keyword; }; }; } // settings;
        };
      };
      none = with' { inherit call; } null;
      nora = with' { inherit call; } "Hey Nora";
      callless = with' { } "Hey Nora";
      env = config: (service config).Service.Environment;
      keyed = config: lib.any (lib.hasPrefix "\"HERDR_MATRIX_CALL_KEYWORD") (env config);
      file = config: lib.removeSuffix "\"" (lib.removePrefix "\"HERDR_MATRIX_AGENTS=" (agentsFile config));
      bad = keyword: fails "programs.herdr.matrix.agents.nora.call.keyword = ${builtins.toJSON keyword}: the keyword is two to four words of English letters, such as \"Hey Nora\". One name alone is too short for the spotter to tell from speech."
        (with' { inherit call; } keyword);
    in
    assert holds
      {
        none-unit = !keyed none;
        callless-unit = !keyed callless;
        model = lib.elem "\"HERDR_MATRIX_CALL_KEYWORD_MODEL=${self'.packages.keyword-model}\"" (env nora);
        threshold = lib.elem "\"HERDR_MATRIX_CALL_KEYWORD_THRESHOLD=0.250000\"" (env nora);
        follow-up = lib.elem "\"HERDR_MATRIX_CALL_FOLLOW_UP=8\"" (env nora);
        follow-up-set = lib.elem "\"HERDR_MATRIX_CALL_FOLLOW_UP=12\"" (env (with' { call = call // { followUp = 12; }; } "Hey Nora"));
        follow-up-max = !(builtins.tryEval (with' { call = call // { followUp = 61; }; } "Hey Nora").programs.herdr.matrix.call.followUp).success;
        nora-ok = ok nora;
        one-word = bad "Nora";
        five-words = bad "hey there my dear Nora";
        punctuation = bad "Hey, Nora";
      };
    pkgs.runCommand "herdr-matrix-module-keyword" { nativeBuildInputs = [ pkgs.jq ]; } ''
      jq -e '.[0] | has("keyword") | not' ${file none}
      jq -e '.[0] | has("keyword") | not' ${file callless}
      jq -e '.[0].keyword.text == "Hey Nora"' ${file nora}
      test "$(cat "$(jq -r '.[0].keyword.tokens' ${file nora})")" = "▁HE Y ▁NO RA"
      touch $out
    '';
  # The helper runs in bubblewrap, which binds the store, what TLS and name
  # lookups read and the directory of the calls, and nothing else. The bot
  # puts the calls under the cache home that the wrapper binds
  module-call-helper =
    let
      model = { url = "https://e.org/ggml.bin"; hash = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU="; };
      helper = pkgs.writeShellScriptBin "herdr-matrix-call" "";
      config = eval {
        xdg.cacheHome = "/c";
        programs.herdr = {
          enable = true;
          matrix = matrix // {
            transcribe = { enable = true; inherit model; vad = model; };
            call = { enable = true; package = helper; livekitServiceUrl = "https://rtc.example.org/livekit/jwt"; };
          };
        };
      };
      env = (service config).Service.Environment;
      wrapper = lib.removeSuffix "\"" (lib.removePrefix "\"HERDR_MATRIX_CALL_HELPER=" (lib.findFirst (lib.hasPrefix "\"HERDR_MATRIX_CALL_HELPER=") "" env));
      ro = path: "--ro-bind-try ${path} ${path}";
      expected = pkgs.writeText "herdr-matrix-call-wrapper" ''
        (umask 077 && ${pkgs.coreutils}/bin/mkdir -p -- /c/herdr-matrix/calls)
        exec ${pkgs.bubblewrap}/bin/bwrap --unshare-all --share-net --die-with-parent --new-session --clearenv --ro-bind /nix/store /nix/store ${ro "/etc/ssl/certs/ca-certificates.crt"} ${ro "/etc/resolv.conf"} ${ro "/etc/hosts"} ${ro "/etc/nsswitch.conf"} --proc /proc --dev /dev --tmpfs /tmp --bind /c/herdr-matrix/calls /c/herdr-matrix/calls -- ${helper}/bin/herdr-matrix-call "$@"
      '';
    in
    assert lib.elem "\"XDG_CACHE_HOME=/c\"" env;
    assert lib.hasPrefix "/nix/store/" wrapper;
    pkgs.runCommand "herdr-matrix-module-call-helper" { } ''
      tail -n +2 ${wrapper} | grep -v '^$' | diff - ${expected}
      touch $out
    '';
  # ffmpeg for the music of a call runs in bubblewrap, which binds the
  # store and the directory of the copies, and gives no network
  module-music-ffmpeg =
    let
      model = { url = "https://e.org/ggml.bin"; hash = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU="; };
      config = eval {
        xdg.cacheHome = "/c";
        programs.herdr = {
          enable = true;
          matrix = matrix // {
            transcribe = { enable = true; inherit model; vad = model; };
            call = { enable = true; livekitServiceUrl = "https://rtc.example.org/livekit/jwt"; };
          };
        };
      };
      env = (service config).Service.Environment;
      wrapper = lib.removeSuffix "\"" (lib.removePrefix "\"HERDR_MATRIX_MUSIC_FFMPEG=" (lib.findFirst (lib.hasPrefix "\"HERDR_MATRIX_MUSIC_FFMPEG=") "" env));
      expected = pkgs.writeText "herdr-matrix-music-ffmpeg-wrapper" ''
        (umask 077 && ${pkgs.coreutils}/bin/mkdir -p -- /c/herdr-matrix/play)
        exec ${pkgs.bubblewrap}/bin/bwrap --unshare-all --die-with-parent --new-session --clearenv --ro-bind /nix/store /nix/store --proc /proc --dev /dev --tmpfs /tmp --bind /c/herdr-matrix/play /c/herdr-matrix/play -- ${pkgs.ffmpeg-headless}/bin/ffmpeg "$@"
      '';
    in
    assert lib.hasPrefix "/nix/store/" wrapper;
    assert !(lib.any (lib.hasPrefix "\"HERDR_MATRIX_MUSIC_FFMPEG=") (service bare).Service.Environment);
    pkgs.runCommand "herdr-matrix-module-music-ffmpeg" { } ''
      tail -n +2 ${wrapper} | grep -v '^$' | diff - ${expected}
      touch $out
    '';
  # The record of the turns: off by default, else its directory
  # in the state home and its days
  module-record =
    let
      withRecord = record: eval { programs.herdr = { enable = true; matrix = matrix // { inherit record; }; }; };
      on = withRecord { enable = true; };
      kept = withRecord { enable = true; keepDays = 30; };
      env = config: (service config).Service.Environment;
      heard = eval { programs.herdr = lib.recursiveUpdate hears.programs.herdr { matrix.record.enable = true; }; };
      backfill = heard.systemd.user.services.herdr-matrix-backfill;
    in
    pass "herdr-matrix-module-record" {
      off-unit-unchanged = service (withRecord { }) == service bare;
      on-dir = lib.elem "\"HERDR_MATRIX_RECORD=/home/u/.local/state/herdr-matrix/record\"" (env on);
      on-keeps-all = !(lib.any (lib.hasPrefix "\"HERDR_MATRIX_RECORD_KEEP_DAYS=") (env on));
      kept-days = lib.elem "\"HERDR_MATRIX_RECORD_KEEP_DAYS=30\"" (env kept);
      kept-ok = ok kept;
      days-need-record = fails "programs.herdr.matrix.record.keepDays = 30: it sets how long the record keeps a line, and programs.herdr.matrix.record.enable is false. Set programs.herdr.matrix.record.enable = true, or remove programs.herdr.matrix.record.keepDays."
        (withRecord { keepDays = 30; });
      days-positive = !(builtins.tryEval (withRecord { enable = true; keepDays = 0; }).programs.herdr.matrix.record.keepDays).success;
      no-backfill-unheard = !(on.systemd.user.services ? herdr-matrix-backfill);
      no-backfill-unrecorded = !(hears.systemd.user.services ? herdr-matrix-backfill);
      backfill-settings = removeAttrs backfill.Service [ "Type" "ExecStart" ]
        == removeAttrs (service heard).Service [ "Restart" "RestartSec" "ExecStart" ];
      backfill-once = backfill.Service.Type == "oneshot" && lib.hasSuffix "/herdr-matrix backfill" backfill.Service.ExecStart;
      backfill-by-hand = !(backfill ? Install);
    };
  # Per-agent settings: none, no file and no prompt units; else the
  # file, and a service and timer per prompt that pass its text whole
  module-agents =
    let
      started = eval {
        programs.herdr = {
          enable = true;
          matrix = matrix // { agents.sam = { cwd = "/w/s"; displayName = "Sam"; chat = false; autostart = true; }; };
        };
      };
      hooked = eval {
        programs.herdr = {
          enable = true;
          matrix = matrix // { package = echo; agents.sam = { cwd = "/w/s"; hooks = true; }; };
        };
      };
      units = agents.systemd.user.services;
      timers = agents.systemd.user.timers;
      names = [ "herdr-matrix-prompt-kate-mail" "herdr-matrix-prompt-kate-wake" ];
      file = lib.removeSuffix "\"" (lib.removePrefix "\"HERDR_MATRIX_AGENTS=" (agentsFile agents));
      wake = pkgs.writeText "wake" "prompt\n--cwd\n/w/a b\nit's 100% $HOME \"q\"\n";
    in
    assert holds
      {
        bare-no-file = agentsFile bare == null;
        no-warnings = agents.warnings == [ ];
        bare-units = lib.attrNames bare.systemd.user.services == [ "herdr-matrix" ];
        bare-no-timers = bare.systemd.user.timers == { };
        prompt-units = lib.attrNames units == [ "herdr-matrix" ] ++ names;
        prompt-timers = lib.attrNames timers == names;
        prompt-unit = units.herdr-matrix-prompt-kate-wake.Unit == {
          Description = "herdr-matrix prompt kate-wake";
          After = [ "herdr.service" "herdr-matrix.service" ];
        };
        prompt-oneshot = units.herdr-matrix-prompt-kate-wake.Service.Type == "oneshot";
        prompt-timer = timers.herdr-matrix-prompt-kate-wake == {
          Unit.Description = "herdr-matrix prompt kate-wake";
          Timer.OnCalendar = "hourly";
          Install.WantedBy = [ "timers.target" ];
        };
        prompt-calendar = timers.herdr-matrix-prompt-kate-mail.Timer.OnCalendar == "*:0/15";
      };
    pkgs.runCommand "herdr-matrix-module-agents" { nativeBuildInputs = [ pkgs.jq ]; } ''
      ${units.herdr-matrix-prompt-kate-wake.Service.ExecStart} > wake
      diff wake ${wake}
      test "$(${units.herdr-matrix-prompt-kate-mail.Service.ExecStart})" = "$(printf '%s\n' prompt --cwd '/w/a b' mail)"
      jq -e '. == [
        {"cwd": "/w/a b", "name": "Kate", "prefix": false, "avatar": "/k.png", "chat": true, "kind": "claude"},
        {"cwd": "/w/q", "name": null, "prefix": null, "avatar": null, "chat": true, "kind": "claude"}
      ]' ${file}
      jq -e '. == [
        {"cwd": "/w/s", "name": "Sam", "prefix": null, "avatar": null, "chat": false, "autostart": true, "kind": "claude"}
      ]' ${lib.removeSuffix "\"" (lib.removePrefix "\"HERDR_MATRIX_AGENTS=" (agentsFile started))}
      hooked=${lib.removeSuffix "\"" (lib.removePrefix "\"HERDR_MATRIX_AGENTS=" (agentsFile hooked))}
      jq -e '.[0] | del(.hooks) == {"cwd": "/w/s", "name": null, "prefix": null, "avatar": null, "chat": true, "kind": "claude"}' "$hooked"
      jq -e '.hooks == ({"type": "command", "command": "${lib.getExe echo} hook", "async": true} as $hook
        | [$hook] as $hooks | {"UserPromptSubmit": [{"hooks": $hooks}], "Stop": [{"hooks": $hooks}], "StopFailure": [{"hooks": $hooks}]})' \
        "$(jq -er '.[0].hooks' "$hooked")"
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
    pass "herdr-matrix-module-assertion" {
      needs-herdr = fails "programs.herdr.enable = false: programs.herdr.matrix needs herdr. Set programs.herdr.enable = true."
        (eval { programs.herdr.matrix = matrix; });
      needs-herdr-module = fails "programs.herdr.matrix needs a module that defines programs.herdr.enable and programs.herdr.package." alone;
      bare-ok = ok bare;
      bad-homeservers = lib.all badHomeserver [ "http://m.example.org" "http://localhost.example.org" "http://127.0.0.1.example.org" "http://[::2]" "ftp://localhost" "m.example.org" "" ];
      userinfo-homeservers = lib.all badHomeserver [ "http://localhost:@evil.example/" "http://localhost@evil.example" "http://127.0.0.1:x@evil.example" "http://[::1]@evil.example" "http://[::1]:@evil.example" "https://user:pw@m.example.org" ];
      good-homeservers = lib.all (url: ok (homeserver url)) [ "https://m.example.org" "https://m.example.org/a?b@c" "http://localhost" "http://localhost:8008/x" "http://127.0.0.1:8008" "http://127.1.2.3" "http://[::1]:8008" "http://[0:0:0:0:0:0:0:1]/" ];
      bad-owners = lib.all badOwner [ "alice" "@alice" "alice:example.org" "@:example.org" ];
      relative-cwd = fails "programs.herdr.matrix.agents.nora.cwd = \"Workspace/nora\": the folder must be an absolute path, as herdr reports it. Use a path such as \"\${config.home.homeDirectory}/Workspace/nora\"."
        (withAgents { nora.cwd = "Workspace/nora"; });
      shared-cwd-warns = shared.warnings == [ "programs.herdr.matrix.agents.a.cwd = \"/w/x\": the agents a, b and c work in the same folder, and the bot applies the settings of one agent per folder. Give each agent its own cwd." ];
      shared-cwd-ok = ok shared;
      nested-cwd-ok = ok (withAgents { a.cwd = "/w/x"; b.cwd = "/w/x/y"; c.cwd = "/w/xy"; });
      nested-cwd-no-warnings = (withAgents { a.cwd = "/w/x"; b.cwd = "/w/x/y"; c.cwd = "/w/xy"; }).warnings == [ ];
      needs-token = fails "programs.herdr.matrix.tokenFile = null: the bot needs its as_token from tokenFile or environmentFile. Set programs.herdr.matrix.tokenFile."
        (eval { programs.herdr = { enable = true; matrix = removeAttrs matrix [ "environmentFile" ]; }; });
      one-token = fails "programs.herdr.matrix.tokenFile = \"/run/tok\": programs.herdr.matrix.environmentFile is set too, and the bot takes its as_token from one file. Remove one of them."
        (withSettings { tokenFile = "/run/tok"; });
      token-file-ok = ok (eval { programs.herdr = { enable = true; matrix = removeAttrs matrix [ "environmentFile" ] // { tokenFile = "/run/tok"; }; }; });
      agent-unit-name = fails "programs.herdr.matrix.agents.\"a b\": the attribute name of an agent with prompts goes into systemd unit names, so it takes only letters, digits, `-`, `_`, `.`, `:`, `@` and `\\`. Rename it, such as \"a-b\"."
        (prompted "a b");
      prompt-unit-name = fails "programs.herdr.matrix.agents.a.prompts.\"x/y\": the name of a prompt goes into systemd unit names, so it takes only letters, digits, `-`, `_`, `.`, `:`, `@` and `\\`. Rename it, such as \"x-y\"."
        (withAgents { a = { cwd = "/w/a"; prompts."x/y" = { text = "t"; onCalendar = "hourly"; }; }; });
      good-unit-names = lib.all (id: ok (prompted id)) [ "a.b" "a_b-c" "a:b" "a@b" ];
      promptless-any-name = ok (withAgents { "a b".cwd = "/w/a"; });
      hooks-ok = ok (withAgents { a = { cwd = "/w/a"; hooks = true; }; });
      hooks-need-claude = fails "programs.herdr.matrix.agents.a.hooks = true: the hooks are of Claude Code, and programs.herdr.matrix.agents.a.kind is \"pi\". Set hooks = false, or remove it."
        (withAgents { a = { cwd = "/w/a"; kind = "pi"; hooks = true; }; });
    };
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
    pass "herdr-matrix-module-gate" {
      standalone = needsOs (gated { });
      os-null = needsOs (gated { osConfig = null; });
      os-without-module = needsOs (gated { osConfig = { }; });
      os-ok = ok (gated { osConfig = os; });
      user-units-unchanged = (gated { osConfig = os; }).systemd.user == bare.systemd.user;
      needs-chat = fails "programs.herdr.matrix.enable = false: programs.herdr.matrix.gate.enable needs the chat. Set programs.herdr.matrix.enable = true."
        (evalWith { osConfig = os; } { programs.herdr.matrix.gate = gate; });
    };
}
