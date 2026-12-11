# A Matrix chat with the herdr agents; extends `programs.herdr`, whose
# `package` and state directory it shares
{ lib
, config
, options
, pkgs
, ...
}@args:
let
  cfg = config.programs.herdr;
  # This module defines `programs.herdr.matrix` only; herdr's own module the rest
  herdrDefined = options.programs.herdr ? enable && options.programs.herdr ? package;
  # Only Home Manager's NixOS module passes it; the module system ignores a
  # `? null` default on a module argument
  osConfig = args.osConfig or null;
  stateDir = "${config.xdg.configHome}/herdr";

  # Models stay out of the closure: the service downloads them to the state directory
  downloadOptions = {
    options = {
      url = lib.mkOption {
        type = lib.types.str;
        description = "URL of the file.";
      };
      hash = lib.mkOption {
        type = lib.types.str;
        description = "SRI sha256 of the file.";
      };
    };
  };
  download = lib.types.submodule downloadOptions;
  prompt = lib.types.submodule {
    options = {
      text = lib.mkOption {
        type = lib.types.str;
        example = "wake";
        description = "The prompt, as the agent gets it. A turn whose last message is exactly `NOOP` posts nothing. For a `pi` agent, a text that starts with `!` runs as a shell command.";
      };
      onCalendar = lib.mkOption {
        type = lib.types.str;
        example = "hourly";
        description = "When to send it, as a systemd calendar expression (`man systemd.time`).";
      };
    };
  };
  # The kinds by herdr's label, as the bot knows them: the name the chat
  # shows, the program, the variables of the state directory with a path in
  # it each (empty for the directory itself), and the files in the state
  # directory that the kind reads as its own instructions (pi reads the
  # first that exists)
  kinds = lib.importJSON ../../../src/kind/kinds.json;
  code = name: "`${name}`";
  # The kinds as the descriptions name them
  kindNames = either (lib.catAttrs "name" (lib.attrValues kinds));
  instructionsText = lib.concatStringsSep "; " (lib.mapAttrsToList
    (_: k: "${either (map code k.instructions)} for ${k.name}")
    kinds);
  variablesText = lib.concatStringsSep "; " (lib.mapAttrsToList
    (_: k: "for ${k.name}, " + sentence (lib.mapAttrsToList
      (name: path: "${code name} is " + (if path == "" then "the state directory" else "${code path} in it"))
      k.variables))
    kinds);
  sandbox = kind: lib.types.submodule {
    options = {
      enable = lib.mkEnableOption "the sandbox: the command `herdr-matrix-agent-<name>` runs {option}`programs.herdr.matrix.agents.<name>.sandbox.program` in bubblewrap";
      program = lib.mkOption {
        type = lib.types.nonEmptyListOf lib.types.str;
        default = [ kinds.${kind}.program ];
        defaultText = lib.literalMD "the program of {option}`programs.herdr.matrix.agents.<name>.kind`";
        example = [ "pi" "--provider" "ollama" "--model" "qwen3:8b" ];
        description = "The agent program and its arguments. A name is looked up in `PATH` inside the sandbox; a store path always works.";
      };
      environment = lib.mkOption {
        type = lib.types.attrsOf lib.types.str;
        default = { };
        example = { ANTHROPIC_BASE_URL = "http://127.0.0.1:11434"; };
        description = "Environment variables inside the sandbox. The agent gets only these, `HOME`, `PATH`, `TERM`, `LANG`, `HERDR_AGENT`, the variables of its state directory, and the variables of what {option}`programs.herdr.matrix.agents.<name>.sandbox.allow` grants. The values are in the Nix store: each user and each confined agent on the host can read them. Do not put a secret here.";
      };
      files = lib.mkOption {
        type = lib.types.attrsOf lib.types.path;
        default = { };
        example = lib.literalExpression ''{ "models.json" = pkgs.writeText "models.json" (builtins.toJSON { /* … */ }); }'';
        description = ''
          Files in the agent's state directory. The key is a path in the state directory; the value is the file.
          The command binds each file read-only at its path: the agent reads it and cannot change it, and each start shows the file of the current generation. A missing file stops the start.
          The mount point stays in the state directory as an empty file after the agent exits.
          The files are in the Nix store: each user and each confined agent on the host can read them. Do not put a secret here.
        '';
      };
      guide = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          Give the agent {option}`programs.herdr.matrix.guide`, how the chat works, as its instructions, in the state directory: ${sentence (lib.mapAttrsToList (_: k: "${code (lib.head k.instructions)} for ${k.name}") kinds)}. The command binds it read-only at each start.
          The command leaves it out when {option}`programs.herdr.matrix.agents.<name>.sandbox.files` sets an instruction file of the kind (${instructionsText}), and when such a file in the state directory is not empty or is a symlink. Then import or append the guide in that file.
        '';
      };
      allow = {
        readPaths = lib.mkOption {
          type = lib.types.listOf lib.types.str;
          default = [ ];
          example = [ "/run/systemd/resolve" ];
          description = "Paths the agent reads and cannot write, inside the sandbox at the same path. A missing path stops the start. A path in or above `$XDG_CACHE_HOME/herdr-matrix` or `$XDG_STATE_HOME/herdr-matrix`, where the bot keeps the audio of calls, its queues and the record, is refused.";
        };
        network = lib.mkOption {
          type = lib.types.bool;
          default = true;
          description = "Give the agent a network of its own, which it needs to reach its model. On, `pasta` (passt) connects the agent's network namespace to the internet through the host, as this user. The agent does not reach the host's loopback addresses or its abstract unix sockets: for a service on the host's `127.0.0.1`, name its port in {option}`programs.herdr.matrix.agents.<name>.sandbox.allow.ports`. It does reach each address of the host on another interface, and so each service of the host that listens on all addresses. Name lookups go to `169.254.1.1`, where pasta answers with the host's resolver. Off, the agent has no network.";
        };
        ports = lib.mkOption {
          type = lib.types.attrsOf lib.types.str;
          default = { };
          example = { "11434" = "10.23.0.18:11444"; };
          description = ''
            Give the agent fixed TCP addresses. The key is a port inside the sandbox, from 1024 to 65535; the value is the address outside, `host:port`. Inside, `127.0.0.1:<key>` reaches the value. With {option}`programs.herdr.matrix.agents.<name>.sandbox.allow.network` off, no other address exists.
            Each port is a user socket `herdr-matrix-port-<name>-<port>.socket` on `$XDG_RUNTIME_DIR/herdr-matrix/ports/<name>/<port>`, only for this user; its service, `systemd-socket-proxyd`, connects to the value.
            The command binds that directory read-only, starts a `socat` per port on `127.0.0.1` in the sandbox, then the agent. While the directory is missing, the command stops with an error.
          '';
        };
        chats = {
          read = lib.mkOption {
            type = lib.types.bool;
            default = false;
            description = ''
              `herdr-matrix chats rooms`, `read` and `search`, through a socket of the chat gate for this agent only.
              The socket is `/run/herdr-matrix-gate/<user>.<name>/socket`, served by the system units `herdr-matrix-gate-<user>.<name>.socket` and `herdr-matrix-gate-<user>.<name>@.service`. It needs {option}`programs.herdr.matrix.gate.enable`.
            '';
          };
          send = lib.mkOption {
            type = lib.types.bool;
            default = false;
            description = "`herdr-matrix chats rooms` and `send`, through the same socket. Without {option}`programs.herdr.matrix.agents.<name>.sandbox.allow.chats.read`, the agent sends and sees the names of the chats, not their messages.";
          };
          rooms = lib.mkOption {
            type = lib.types.listOf lib.types.str;
            default = [ ];
            example = [ "!abc:example.org" ];
            description = "Empty, {option}`programs.herdr.matrix.agents.<name>.sandbox.allow.chats.read` and {option}`programs.herdr.matrix.agents.<name>.sandbox.allow.chats.send` reach every bridged chat. Else, they reach only the bridged chats with these room ids.";
          };
        };
        sendFiles = lib.mkOption {
          type = lib.types.bool;
          default = true;
          description = "`herdr-matrix send` and `herdr-matrix play`: the agent posts files in its chat with the owner, who already gets every text of the agent, and plays audio files in the owner's call. The bot takes the agent from the directory of the queue, `$XDG_CACHE_HOME/herdr-matrix/uploads/<name>`.";
        };
        react = lib.mkOption {
          type = lib.types.bool;
          default = true;
          description = "`herdr-matrix react`: the agent puts an emoji on a message of the owner that it got, in its chat with the owner. The bot takes the agent from the directory of the queue, `$XDG_CACHE_HOME/herdr-matrix/reactions/<name>`.";
        };
        wake = lib.mkOption {
          type = lib.types.bool;
          default = false;
          description = "`herdr-matrix wake`, with {option}`programs.herdr.matrix.agents.<name>.wakes.enable`: the agent sets prompts to itself for later. The bot takes the agent from the directory of the queue, `$XDG_CACHE_HOME/herdr-matrix/wakes/<name>`.";
        };
        status = lib.mkOption {
          type = lib.types.bool;
          default = false;
          description = "`herdr-matrix status`, with {option}`programs.herdr.matrix.agents.<name>.status.enable`: the agent keeps one pinned message in its chat with the owner that says what it does. The bot takes the agent from the directory of the queue, `$XDG_CACHE_HOME/herdr-matrix/status/<name>`.";
        };
        poll = lib.mkOption {
          type = lib.types.bool;
          default = false;
          description = "`herdr-matrix poll`, with {option}`programs.herdr.matrix.agents.<name>.poll.enable`: the agent asks the owner a single choice as a poll in its chat, and gets the owner's vote as a note. The bot takes the agent from the directory of the queue, `$XDG_CACHE_HOME/herdr-matrix/polls/<name>`.";
        };
      };
    };
  };
  agent = lib.types.submodule ({ config, ... }: {
    options = {
      cwd = lib.mkOption {
        type = lib.types.str;
        example = "/home/alice/Workspace/assistant";
        description = ''
          Absolute path of the folder the agent works in. It must equal the working directory herdr reports for the agent. A trailing `/` is ignored.
          Each agent has its own folder. It takes no systemd specifier such as `%h`.
          The folder of a confined agent must not be in or above `$XDG_CACHE_HOME/herdr-matrix` or `$XDG_STATE_HOME/herdr-matrix`, where the bot keeps the audio of calls, its queues and the record.
        '';
      };
      kind = lib.mkOption {
        type = lib.types.enum (lib.attrNames kinds);
        default = "claude";
        description = "The agent program: ${kindNames}. `!new` starts it in {option}`programs.herdr.matrix.agents.<name>.cwd`. It sets the default of {option}`programs.herdr.matrix.agents.<name>.sandbox.program` and the state directory in the sandbox. For an agent without a sandbox, the bot takes the kind from herdr.";
      };
      displayName = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        example = "Kate";
        description = "The display name of the user of this agent's own chat (`!chat`). Unset, it is herdr's name for the agent. The agent's name in `!attach`, `!agents` and `herdr-matrix prompt` stays herdr's.";
      };
      prefix = lib.mkOption {
        type = lib.types.nullOr lib.types.bool;
        default = null;
        description = "Put the bot's {option}`programs.herdr.matrix.displayName` before the name of the user of this agent's own chat (`!chat`). Unset, {option}`programs.herdr.matrix.ownChat.prefix` decides.";
      };
      avatar = lib.mkOption {
        type = lib.types.nullOr lib.types.path;
        default = null;
        description = "The picture of the user of this agent's own chat (`!chat`), a PNG. Unset, it is {option}`programs.herdr.matrix.ownChat.avatar`.";
      };
      chat = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          The bot opens the agent's own chat when it starts the agent (`!new`, {option}`programs.herdr.matrix.agents.<name>.autostart`). Off, the agent is reached through the main chat, and `!chat` opens its own chat.
          A pane reports its own folder, so the bot opens a chat without a command only for an agent it started.
          The chat stays while the agent is in the configuration, also while the agent is not running. It follows the agent to a new pane when the bot starts the agent. After a start by hand, `!chat <agent>` continues the same chat.
          After `!leave`, the bot opens no chat for the agent until `!chat`, also after a restart.
        '';
      };
      autostart = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = ''
          The bot starts the agent once when it comes up and the agent is not running. It starts it as `!new` does: a new herdr workspace in {option}`programs.herdr.matrix.agents.<name>.cwd`, with the command `herdr-matrix-agent-<name>` for a confined agent, else the program of {option}`programs.herdr.matrix.agents.<name>.kind`. The main chat stays as it is. With {option}`programs.herdr.matrix.agents.<name>.chat`, the bot opens the agent's own chat.
          The bot does not start the agent again in the same run: not after the agent exits, and not after a start that fails. When herdr fails and lists again, the bot starts the agents that it did not start yet. When {option}`programs.herdr.matrix.agents.<name>.cwd` is missing, the bot logs it and does not start the agent.
        '';
      };
      hooks = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = ''
          Claude Code tells the bot when a turn begins and ends, with its last message, through the hooks `UserPromptSubmit`, `Stop` and `StopFailure`. Each runs `herdr-matrix hook`, in the background, and decides nothing. The bot then ends a turn as soon as herdr reports the agent idle, without the wait for the transcript. Without an event, the bot ends the turn from the transcript, as without hooks. Only for {option}`programs.herdr.matrix.agents.<name>.kind` `"claude"`.
          The command `herdr-matrix-agent-<name>` of a confined agent, `!new` and {option}`programs.herdr.matrix.agents.<name>.autostart` start Claude Code with `--settings` and the file of the hooks. A confined agent gets its own queue of events, `$XDG_CACHE_HOME/herdr-matrix/events/<name>`. The bot takes these events only when it started the agent itself in its current run, with `!new` or {option}`programs.herdr.matrix.agents.<name>.autostart`; else the turns end from the transcript. An agent that you start by hand needs the same hooks in its settings.
        '';
      };
      prompts = lib.mkOption {
        type = lib.types.attrsOf prompt;
        default = { };
        example = { wake = { text = "wake"; onCalendar = "hourly"; }; };
        description = ''
          Prompts the agent gets on a schedule. Each one is a user service and timer `herdr-matrix-prompt-<agent>-<prompt>`, where `<agent>` and `<prompt>` are the attribute names of the agent and the prompt.
          The bot drops a prompt when no agent or more than one works in {option}`programs.herdr.matrix.agents.<name>.cwd`, when the agent works or waits on a choice, or when the bot is down for 10 minutes; `journalctl --user -u herdr-matrix` says why.
        '';
      };
      wakes.enable = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          `herdr-matrix wake`: the agent sets prompts to itself for later, at the times of a systemd calendar expression, and lists and cancels them. The bot keeps them over a restart and gives each as a prompt from the machine. A confined agent needs {option}`programs.herdr.matrix.agents.<name>.sandbox.allow.wake` too.
          An agent that is not in the configuration has it too.
        '';
      };
      status.enable = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          `herdr-matrix status`: the agent keeps one pinned message in its chat that says what it does. Each next status edits that message; `--clear` removes it. A confined agent needs {option}`programs.herdr.matrix.agents.<name>.sandbox.allow.status` too.
          An agent that is not in the configuration has it too.
        '';
      };
      poll.enable = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          `herdr-matrix poll`: the agent asks the owner a single choice of 2 to 6 options as a poll in its chat. The owner's first vote ends the poll and comes to the agent as a note. A confined agent needs {option}`programs.herdr.matrix.agents.<name>.sandbox.allow.poll` too.
          An agent that is not in the configuration has it too.
        '';
      };
      call.keyword = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        example = "Hey Nora";
        description = ''
          What the owner says first in a call with this agent in keyword mode (`!listen keyword`): two to four words of English letters. "Hey" and a name works well; a name with a common spelling is heard best.
          The build turns it into the tokens of the keyword model. Unset, keyword mode hears nothing in a call with this agent, and the chat says so.
        '';
      };
      sandbox = lib.mkOption {
        type = sandbox config.kind;
        default = { };
        description = ''
          The confinement of the agent. Without {option}`programs.herdr.matrix.agents.<name>.sandbox.enable`, the agent has full trust: it runs as this user and can do what this user can.
          With it, the command `herdr-matrix-agent-<name>` runs {option}`programs.herdr.matrix.agents.<name>.sandbox.program` in bubblewrap, and `!new` starts it for {option}`programs.herdr.matrix.agents.<name>.cwd`. Start it in a pane with `exec herdr-matrix-agent-<name>`, or let {option}`programs.herdr.matrix.agents.<name>.autostart` start it. An agent started without the command is not confined.
          Inside, the agent has {option}`programs.herdr.matrix.agents.<name>.cwd` and its own state directory, read and write; the Nix store, `/etc`, `/run/current-system` and {option}`programs.herdr.matrix.agents.<name>.sandbox.allow.readPaths`, read-only; an empty `/tmp` and home; no other process of the host; and only what {option}`programs.herdr.matrix.agents.<name>.sandbox.allow` grants.
          Its state directory is `$XDG_STATE_HOME/herdr-matrix/agents/<name>/<kind>`. Variables of the kind name it or directories in it: ${variablesText}. Files from the owner are in `$XDG_CACHE_HOME/herdr-matrix/agents/<name>`, read-only.
          `HERDR_AGENT` names the kind, so herdr knows the agent.
          `!new` and a start by hand run this user's shell in {option}`programs.herdr.matrix.agents.<name>.cwd` before the command starts. A shell hook that runs code from the folder, such as direnv with an allowed `.envrc`, runs it outside the sandbox.
        '';
      };
    };
  });
  sandboxed = lib.filterAttrs (_: a: a.sandbox.enable) cfg.matrix.agents;
  # Paths of a confined agent, the same inside the sandbox and outside
  confined = id: kind: {
    state = "${config.xdg.stateHome}/herdr-matrix/agents/${id}/${kind}";
    uploads = "${config.xdg.cacheHome}/herdr-matrix/uploads/${id}";
    reactions = "${config.xdg.cacheHome}/herdr-matrix/reactions/${id}";
    wakes = "${config.xdg.cacheHome}/herdr-matrix/wakes/${id}";
    status = "${config.xdg.cacheHome}/herdr-matrix/status/${id}";
    poll = "${config.xdg.cacheHome}/herdr-matrix/polls/${id}";
    events = "${config.xdg.cacheHome}/herdr-matrix/events/${id}";
    files = "${config.xdg.cacheHome}/herdr-matrix/agents/${id}";
    gate = "/run/herdr-matrix-gate/${config.home.username}.${id}";
  };
  # The ports of the confined agents: a user socket and service each
  ports = lib.concatLists (lib.mapAttrsToList
    (id: a: lib.mapAttrsToList
      (port: address: {
        name = "herdr-matrix-port-${id}-${port}";
        description = "herdr-matrix port ${port} of ${id}";
        inherit id port address;
      })
      a.sandbox.allow.ports)
    sandboxed);
  # Starts the listeners of `s.allow.ports`, in the directory of its first
  # argument, then the agent. herdr takes the agent from the processes of the
  # pane's foreground group: the listeners leave it, without `HERDR_AGENT`.
  listeners = id: s: pkgs.writeShellScript "herdr-matrix-agent-${id}-ports" (''
    dir=$1
    shift
  '' + lib.concatMapStrings
    (port: ''
      (unset HERDR_AGENT; exec ${lib.getExe' pkgs.util-linux "setsid"} ${lib.getExe pkgs.socat} TCP-LISTEN:${port},bind=127.0.0.1,fork,reuseaddr UNIX-CONNECT:"$dir"/${port}) </dev/null >/dev/null 2>&1 &
    '')
    (lib.attrNames s.allow.ports) + ''
    exec "$@"
  '');
  # Set apart from the defaults, so a sandbox option without `enable` is refused
  chats = s: s.allow.chats.read || s.allow.chats.send;
  customised = a:
    let s = a.sandbox; in
    lib.optional (s.program != [ kinds.${a.kind}.program ]) "sandbox.program"
    ++ lib.optional (s.environment != { }) "sandbox.environment"
    ++ lib.optional (s.files != { }) "sandbox.files"
    ++ lib.optional (!s.guide) "sandbox.guide"
    ++ lib.optional (s.allow.readPaths != [ ]) "sandbox.allow.readPaths"
    ++ lib.optional (!s.allow.network) "sandbox.allow.network"
    ++ lib.optional (s.allow.ports != { }) "sandbox.allow.ports"
    ++ lib.optional s.allow.chats.read "sandbox.allow.chats.read"
    ++ lib.optional s.allow.chats.send "sandbox.allow.chats.send"
    ++ lib.optional (s.allow.chats.rooms != [ ]) "sandbox.allow.chats.rooms"
    ++ lib.optional (!s.allow.sendFiles) "sandbox.allow.sendFiles"
    ++ lib.optional (!s.allow.react) "sandbox.allow.react"
    ++ lib.optional s.allow.wake "sandbox.allow.wake"
    ++ lib.optional s.allow.status "sandbox.allow.status"
    ++ lib.optional s.allow.poll "sandbox.allow.poll";
  # A confined agent that may set wakes
  wakeable = a: a.wakes.enable && a.sandbox.allow.wake;
  # A confined agent that may set a status
  statusable = a: a.status.enable && a.sandbox.allow.status;
  # A confined agent that may post polls
  pollable = a: a.poll.enable && a.sandbox.allow.poll;
  # Where the bot keeps the audio of calls, its queues and the record: no
  # folder that a confined agent reads or writes is in or above one
  ownDirs = [ "${config.xdg.cacheHome}/herdr-matrix" "${config.xdg.stateHome}/herdr-matrix" ];
  parts = path: lib.filter (part: part != "") (lib.splitString "/" path);
  ownDir = path: lib.findFirst
    (dir: lib.lists.hasPrefix (parts dir) (parts path) || lib.lists.hasPrefix (parts path) (parts dir))
    null
    ownDirs;
  ownText = dir: "${show dir}, where the bot keeps the audio of calls, its queues and the record";
  # For the messages of the assertions
  show = lib.generators.toPretty { multiline = false; };
  agentOption = id: "programs.herdr.matrix.agents.${lib.strings.escapeNixIdentifier id}";
  sentence = xs: if lib.length xs < 2 then lib.concatStrings xs else "${lib.concatStringsSep ", " (lib.init xs)} and ${lib.last xs}";
  either = xs: if lib.length xs < 2 then lib.concatStrings xs else "${lib.concatStringsSep ", " (lib.init xs)} or ${lib.last xs}";
  # A name with each character outside `[A-Za-z0-9_-]` replaced by `-`
  rename = name: lib.concatMapStrings (c: if builtins.match "[A-Za-z0-9_-]" c != null then c else "-") (lib.stringToCharacters name);
  # As the bot's `safe_url`: the token goes in clear text over plain HTTP.
  # No `@` before the path: what reads as the host may be a user.
  safeUrl = url: builtins.match "https://[^/?#@]*([/?#].*)?" url != null
    || builtins.match "http://(localhost|127(\\.[0-9]+){3}|\\[[0:.]*1])(:[0-9]*)?(/.*)?" url != null;
  # The characters of a systemd unit name
  unitName = name: builtins.match "[A-Za-z0-9:_.\\\\@-]*" name != null;
  unitChars = "letters, digits, `-`, `_`, `.`, `:`, `@` and `\\`";
  # No `--new-session`: herdr finds the agent in the pane's foreground
  # process group. bwrap applies `--clearenv` and `--setenv` in order.
  wrapper = id: a:
    let
      s = a.sandbox;
      p = confined id a.kind;
      ported = s.allow.ports != { };
      k = kinds.${a.kind};
      instructions = map (name: "${p.state}/${name}") k.instructions;
      guided = s.guide && !lib.any (name: s.files ? ${name}) k.instructions;
      home = config.home.homeDirectory;
      bind = flag: path: [ flag path path ];
      setenv = name: value: [ "--setenv" name value ];
      args = [ "--unshare-all" ]
        ++ lib.optionals s.allow.network [ "--unshare-user" "--info-fd" "3" "--userns-block-fd" "4" "--block-fd" "4" ]
        ++ [ "--die-with-parent" "--clearenv" ]
        ++ lib.concatMap (bind "--ro-bind") [ "/nix/store" "/etc" "/run/current-system" ]
        ++ [ "--proc" "/proc" "--dev" "/dev" "--tmpfs" "/tmp" "--tmpfs" home ]
        ++ bind "--bind" a.cwd
        ++ bind "--bind" p.state
        ++ lib.concatLists (lib.mapAttrsToList (key: file: [ "--ro-bind" "${file}" "${p.state}/${key}" ]) s.files)
        ++ bind "--ro-bind" p.files
        ++ lib.optionals s.allow.sendFiles (bind "--bind" p.uploads)
        ++ lib.optionals s.allow.react (bind "--bind" p.reactions)
        ++ lib.optionals (wakeable a) (bind "--bind" p.wakes)
        ++ lib.optionals (statusable a) (bind "--bind" p.status)
        ++ lib.optionals (pollable a) (bind "--bind" p.poll)
        ++ lib.optionals a.hooks (bind "--bind" p.events)
        ++ lib.optionals (chats s) (bind "--bind" p.gate)
        ++ lib.concatMap (bind "--ro-bind") s.allow.readPaths
        ++ [ "--chdir" a.cwd ]
        ++ setenv "HOME" home
        ++ lib.concatLists (lib.mapAttrsToList (name: path: setenv name (if path == "" then p.state else "${p.state}/${path}")) k.variables)
        ++ setenv "HERDR_AGENT" a.kind
        ++ setenv "HERDR_MATRIX_SEEN" "${p.files}/seen.json"
        ++ lib.optionals (chats s) (setenv "HERDR_MATRIX_GATE_SOCKET" "${p.gate}/socket")
        ++ lib.optionals s.allow.sendFiles (setenv "HERDR_MATRIX_UPLOADS" p.uploads)
        ++ lib.optionals s.allow.react (setenv "HERDR_MATRIX_REACTIONS" p.reactions)
        ++ lib.optionals (wakeable a) (setenv "HERDR_MATRIX_WAKES" p.wakes)
        ++ lib.optionals (statusable a) (setenv "HERDR_MATRIX_STATUS" p.status)
        ++ lib.optionals (pollable a) (setenv "HERDR_MATRIX_POLLS" p.poll)
        ++ lib.optionals a.hooks (setenv "HERDR_MATRIX_EVENTS" p.events);
      program = s.program ++ lib.optionals a.hooks [ "--settings" "${hooksFile}" ];
      run = lib.optionalString ported ''--ro-bind "$ports" "$ports" ''
        + lib.escapeShellArgs (lib.concatLists (lib.mapAttrsToList setenv s.environment) ++ [ "--" ] ++ lib.optional ported "${listeners id s}")
        + lib.optionalString ported " \"$ports\""
        + " ${lib.escapeShellArgs program}";
    in
    pkgs.writeShellScriptBin "herdr-matrix-agent-${id}" (''
      (umask 077 && mkdir -p -- ${lib.escapeShellArgs ([ p.state p.files ] ++ lib.optional s.allow.sendFiles p.uploads ++ lib.optional s.allow.react p.reactions ++ lib.optional (wakeable a) p.wakes ++ lib.optional (statusable a) p.status ++ lib.optional (pollable a) p.poll ++ lib.optional a.hooks p.events)})
    '' + lib.optionalString ported ''
      if [ -z "''${XDG_RUNTIME_DIR-}" ]; then
        echo "herdr-matrix-agent-${id}: XDG_RUNTIME_DIR is not set; allow.ports needs it" >&2
        exit 1
      fi
      ports=$XDG_RUNTIME_DIR/herdr-matrix/ports/${id}
      if [ ! -d "$ports" ]; then
        echo "herdr-matrix-agent-${id}: the sockets of allow.ports are not up: no $ports" >&2
        exit 1
      fi
    '' + lib.optionalString guided ''
      # An empty file is the mount point of an earlier start; another file
      # there is the owner's or the agent's own, and stays. So does a
      # symlink, which the agent can make: a bind onto it stops the start.
      guide=()
      if ${lib.concatMapStringsSep " && " (path: "[ ! -L ${lib.escapeShellArg path} ] && [ ! -s ${lib.escapeShellArg path} ]") instructions}; then
        guide=(--ro-bind ${lib.escapeShellArgs [ "${cfg.matrix.guide}" (lib.head instructions) ]})
      fi
    '' + lib.optionalString s.allow.network ''
      # bwrap reads fd 4 twice. Its parent waits there for the uid map: a map
      # from outside keeps bwrap from a nested user namespace, from which pasta
      # cannot join the network. Its child waits there for pasta, which must
      # come after bwrap brought up lo.
      # bwrap and the helper each hold one end of each FIFO, so the end of
      # one is an end of file to the other. At an end of file of fd 4 bwrap
      # goes on, so the helper kills bwrap's child before it gives up; bwrap
      # stops with its child. The opens of both ends go through a read-write
      # fd, which keeps them from blocking.
      fifos=$(${coreutils}/mktemp -d)
      ${coreutils}/mkfifo "$fifos/info" "$fifos/block"
      exec 5<>"$fifos/info" 6<>"$fifos/block" 3>"$fifos/info" 4<"$fifos/block" 7<"$fifos/info" 8>"$fifos/block" 5<&- 6<&-
      ${coreutils}/rm -r -- "$fifos"
      uid=$(${coreutils}/id -u) gid=$(${coreutils}/id -g)
      (
        pid= net=
        # The namespace guards against a reused PID
        stop() {
          [ -z "$net" ] || [ "$(${coreutils}/readlink "/proc/$pid/ns/net")" != "$net" ] || kill -KILL "$pid"
          exit 1
        }
        # bwrap's child is the first process of its PID namespace, so it
        # ignores the hangup of a closed pane
        trap stop HUP TERM
        fail() {
          echo "herdr-matrix-agent-${id}: the network could not be set up" >&2
          stop
        }
        # bwrap runs as this shell's PID: when it ends, the helper gets
        # another parent
        alive() {
          local stat
          read -r stat < "/proc/$BASHPID/stat" || return
          stat=''${stat##*) } stat=''${stat#* }
          [ "''${stat%% *}" = $$ ]
        }
        while [ -z "$pid" ] && IFS= read -r line; do
          case $line in *'"child-pid"'*) pid=''${line##*: } pid=''${pid%,} ;; esac
        done
        # Without a child, bwrap stopped and said why
        [ -n "$pid" ] || exit 1
        net=$(${coreutils}/readlink "/proc/$pid/ns/net") || fail
        { echo deny > "/proc/$pid/setgroups" && echo "$uid $uid 1" > "/proc/$pid/uid_map" && echo "$gid $gid 1" > "/proc/$pid/gid_map"; } || fail
        alive || stop
        echo >&4
        for _ in {1..500}; do
          alive || stop
          ! ${grep} -qs 127.0.0.1 "/proc/$pid/net/fib_trie" || break
          ${coreutils}/sleep 0.01
        done
        ${grep} -qs 127.0.0.1 "/proc/$pid/net/fib_trie" || fail
        # A pasta that hangs must not hang the pane
        ${coreutils}/timeout 10 ${lib.getExe' pkgs.passt "pasta"} --config-net --quiet -T none -U none -t none -u none --no-map-gw --dns-forward 169.254.1.1 "$pid" || fail
        alive || stop
        echo >&4
        # bwrap's child sets --die-with-parent a moment after it reads fd 4
        ${coreutils}/sleep 0.1
        alive || stop
      ) <&7 4>&8 3>&- 7<&- 8>&- &
      exec 7<&- 8>&-
    '' + ''
      exec ${lib.getExe' pkgs.bubblewrap "bwrap"} \
        ${lib.escapeShellArgs args} ${lib.optionalString guided "\"\${guide[@]}\" "}\
        ${lib.optionalString s.allow.network "--ro-bind ${resolvConf} \"$(${coreutils}/readlink -m /etc/resolv.conf)\" "}--setenv PATH ${lib.escapeShellArg "${lib.getBin cfg.matrix.package}/bin"}:"$PATH" \
        --setenv TERM "''${TERM:-dumb}" \
        --setenv LANG "''${LANG:-C.UTF-8}" \
        ${run} "$@"
    '');
  # pasta answers name lookups at this address with the host's resolver
  # It goes on the target of `/etc/resolv.conf`, also a missing one, such
  # as the stub of a systemd-resolved that does not run: bwrap creates it
  coreutils = "${pkgs.coreutils}/bin";
  grep = lib.getExe pkgs.gnugrep;
  resolvConf = pkgs.writeText "herdr-matrix-resolv.conf" "nameserver 169.254.1.1\n";
  # Two to four words of letters, as the keyword model spells them
  keywordText = text: builtins.match "[A-Za-z]+( [A-Za-z]+){1,3}" text != null;
  # The model is in the closure only while an agent has a keyword: the build
  # makes the tokens of each keyword from it
  keywordModel = pkgs.callPackage ../../packages/keyword-model { };
  keywords = cfg.matrix.call.enable && lib.any (a: a.call.keyword != null) (lib.attrValues cfg.matrix.agents);
  # The settings of Claude Code with the hooks of `agents.<name>.hooks`. In
  # the background: a hook never holds up the turn
  hooksFile = pkgs.writeText "herdr-matrix-hooks.json" (builtins.toJSON {
    hooks = lib.genAttrs [ "UserPromptSubmit" "Stop" "StopFailure" ] (_: [{
      hooks = [{ type = "command"; command = "${lib.getExe cfg.matrix.package} hook"; async = true; }];
    }]);
  });
  agentsFile = pkgs.writeText "herdr-matrix-agents.json" (builtins.toJSON (lib.mapAttrsToList
    (id: a: {
      inherit (a) cwd prefix chat kind;
      name = a.displayName;
      avatar = if a.avatar == null then null else "${a.avatar}";
    } // lib.optionalAttrs (keywords && a.call.keyword != null && keywordText a.call.keyword) {
      keyword = { text = a.call.keyword; tokens = "${keywordModel.tokens a.call.keyword}"; };
    } // lib.optionalAttrs a.autostart {
      inherit (a) autostart;
    } // lib.optionalAttrs a.hooks {
      hooks = "${hooksFile}";
    } // lib.optionalAttrs (!a.wakes.enable && !a.sandbox.enable) {
      wakes = false;
    } // lib.optionalAttrs (!a.status.enable && !a.sandbox.enable) {
      status = false;
    } // lib.optionalAttrs (!a.poll.enable && !a.sandbox.enable) {
      poll = false;
    } // lib.optionalAttrs a.sandbox.enable {
      sandbox = { inherit id; inherit (confined id a.kind) state uploads files; }
        // lib.optionalAttrs a.sandbox.allow.react { inherit (confined id a.kind) reactions; }
        // lib.optionalAttrs (wakeable a) { inherit (confined id a.kind) wakes; }
        // lib.optionalAttrs (statusable a) { inherit (confined id a.kind) status; }
        // lib.optionalAttrs (pollable a) { inherit (confined id a.kind) poll; }
        // lib.optionalAttrs a.hooks { inherit (confined id a.kind) events; };
    })
    cfg.matrix.agents));
  prompts = lib.concatLists (lib.mapAttrsToList
    (id: a: lib.mapAttrsToList
      (name: p: {
        name = "herdr-matrix-prompt-${id}-${name}";
        description = "herdr-matrix prompt ${id}-${name}";
        args = [ (lib.getExe cfg.matrix.package) "prompt" "--cwd" a.cwd p.text ];
        inherit (p) onCalendar;
      })
      a.prompts)
    cfg.matrix.agents);
  models = "${stateDir}/models";
  transcribes = cfg.matrix.transcribe.enable;
  speaks = cfg.matrix.speak.enable;
  # One `Environment=` entry, quoted, with `%` kept from specifier expansion
  env = name: value: "\"${name}=${lib.replaceStrings [ "\\" "\"" "%" ] [ "\\\\" "\\\"" "%%" ] value}\"";
  sha256 = hash: builtins.convertHash { inherit hash; toHashFormat = "base16"; hashAlgo = "sha256"; };
  modelPath = file: "${models}/${sha256 file.hash}-${baseNameOf file.url}";
  # The voice comes before the model: the voice server starts once the model is there
  modelFiles = map (file: file // { path = modelPath file; }) (
    lib.optional transcribes cfg.matrix.transcribe.model
    ++ lib.optional (transcribes && cfg.matrix.transcribe.vad != null) cfg.matrix.transcribe.vad
    ++ lib.optionals speaks [ cfg.matrix.speak.voice cfg.matrix.speak.model ]
  );
  # A server of the bot, confined: no network, the file system read-only,
  # no home but the `models` files and `%t/herdr-matrix/<dir>`, where it
  # makes its socket, no device but the GPU with `gpu`. A user unit gets
  # these from its own user namespace. Each server has a directory of its
  # own: it cannot touch another's socket, or the sockets of `allow.ports`.
  serverUnit = { description, dir, script, models, gpu, families ? "AF_UNIX", environment ? [ ], pre ? null }: {
    Unit = {
      Description = description;
      Wants = [ "herdr-matrix-models.service" ];
      After = [ "herdr-matrix-models.service" ];
    };
    Service = {
      ExecStart = "${script}";
      Restart = "always";
      RestartSec = 10;
      RestartSteps = 5;
      RestartMaxDelaySec = "5min";
      # A missing model: each restart would start the failed download again
      RestartPreventExitStatus = 3;
      # Made outside the namespace, which binds it
      ExecStartPre = if pre != null then pre else "+${lib.getExe' pkgs.coreutils "mkdir"} -p -m 0700 %t/herdr-matrix %t/herdr-matrix/${dir}";
      PrivateUsers = true;
      PrivateNetwork = true;
      RestrictAddressFamilies = families;
      NoNewPrivileges = true;
      ProtectSystem = "strict";
      ProtectHome = "tmpfs";
      PrivateTmp = true;
      PrivateDevices = true;
      BindPaths = [ "%t/herdr-matrix/${dir}" ] ++ lib.optional gpu "-/dev/dri";
      # A missing file is left to the script, which exits 3
      BindReadOnlyPaths = map (file: "-${modelPath file}") models;
    } // lib.optionalAttrs (environment != [ ]) {
      Environment = environment;
    } // lib.optionalAttrs gpu {
      # Vulkan; a user manager may not enforce it
      DeviceAllow = "char-drm rw";
    };
    Install.WantedBy = [ "default.target" ];
  };
  keepsLoaded = transcribes && cfg.matrix.transcribe.keepLoaded;
  hearDir = "herdr-matrix/hear";
  hearSocket = "${hearDir}/hear.sock";
  # Outside the unit's namespaces: its directories, and the inode of the
  # host's network namespace in its directory, $1. The server can write
  # there: what it left at that name goes, so no symlink is followed
  hearPre = pkgs.writeShellScript "herdr-matrix-hear-pre" ''
    set -eu
    ${lib.getExe' pkgs.coreutils "mkdir"} -p -m 0700 "''${1%/*}" "$1"
    ${lib.getExe' pkgs.coreutils "rm"} -f "$1/host-net"
    ${lib.getExe' pkgs.coreutils "stat"} -Lc %i /proc/self/ns/net > "$1/host-net"
  '';
  # whisper-server listens on TCP only: in the unit's own network
  # namespace, nothing else reaches its port, and socat carries the socket
  hearPort = "8080";
  hearServer = pkgs.writeShellScript "herdr-matrix-hear" ''
    set -u
    model=${lib.escapeShellArg (modelPath cfg.matrix.transcribe.model)}
    if [ ! -e "$model" ]; then
      echo "$model is missing; herdr-matrix-models did not download it"
      exit 3
    fi
    # systemd starts the unit in the host's network when it cannot make
    # one of its own; then the port would be on the host's loopback. The
    # pre-start wrote the host's network namespace
    if ! host=$(< "$XDG_RUNTIME_DIR/${hearDir}/host-net") || [ -z "$host" ] \
      || ! own=$(${lib.getExe' pkgs.coreutils "stat"} -Lc %i /proc/self/ns/net); then
      echo "the network of the host is not known, so whisper-server does not start"
      exit 3
    fi
    if [ "$host" = "$own" ]; then
      echo "the unit shares the network of the host: systemd could not give it one of its own, so whisper-server does not start"
      exit 3
    fi
    ${lib.getExe pkgs.socat} UNIX-LISTEN:"$XDG_RUNTIME_DIR/${hearSocket}",fork,unlink-early,mode=600 TCP:127.0.0.1:${hearPort} &
    # No CPU after a GPU that fails: the bot gives the server all of a
    # recording's time, as whisper-cli on the GPU would need. whisper-cli
    # hears while the unit starts again
    ${lib.getExe' cfg.matrix.transcribe.package "whisper-server"} -m "$model" -t "$(${lib.getExe' pkgs.coreutils "nproc"})" --host 127.0.0.1 --port ${hearPort} ${lib.escapeShellArgs (
      lib.optionals (cfg.matrix.transcribe.vad != null) [ "-vm" (modelPath cfg.matrix.transcribe.vad) ]
      ++ lib.optionals (cfg.matrix.transcribe.gpuDevice != null) [ "-dev" (toString cfg.matrix.transcribe.gpuDevice) ]
    )} &
    # The end of either ends the unit. whisper-server's own 3, as for a GPU
    # it cannot load the model on, must not stop the restarts
    wait -n || exit 1
  '';
  speakSocket = "herdr-matrix/speak/speak.sock";
  speakConfig = pkgs.writeText "herdr-matrix-speak.json" (builtins.toJSON {
    inherit (cfg.matrix.speak) threads;
    # The model loads as the server starts, so a backend that cannot run it fails there
    lazy_load = false;
    # One model per mode, of one file: a call streams its first sentence,
    # and the rest comes whole, as fast as offline makes it
    models =
      let
        phonon = {
          family = "gradium_phonon";
          path = modelPath cfg.matrix.speak.model;
          task = "tts";
          default_request_options.voice_embedding_file = modelPath cfg.matrix.speak.voice;
        };
      in
      [
        (phonon // { id = "phonon"; mode = "offline"; })
        (phonon // { id = "phonon-stream"; mode = "streaming"; })
      ];
  });
  speakServer = pkgs.writeShellScript "herdr-matrix-speak" ''
    set -u
    sock=$XDG_RUNTIME_DIR/${speakSocket}
    mkdir -p -m 0700 "$(dirname "$sock")"
    for file in ${lib.escapeShellArgs [ (modelPath cfg.matrix.speak.voice) (modelPath cfg.matrix.speak.model) ]}; do
      if [ ! -e "$file" ]; then
        echo "$file is missing; herdr-matrix-models did not download it"
        exit 3
      fi
    done
    serve() {
      rm -f "$sock"
      ${lib.getExe cfg.matrix.speak.package} --config ${speakConfig} --host "unix:$sock" --no-ui --backend "$1"
    }
    serve vulkan
    status=$?
    # The server makes its socket after it loads the model
    if [ "$status" = 0 ] || [ -e "$sock" ]; then
      exit "$status"
    fi
    echo "the Vulkan backend failed; the CPU speaks"
    serve cpu
  '';
  # The bot gives each call a directory in it, which the helper writes
  calls = "${config.xdg.cacheHome}/herdr-matrix/calls";
  # The helper in bubblewrap: the network, the store, what TLS and name
  # lookups read, and the calls; no home, no /run/user and no credentials.
  # stdin and stdout pass through.
  callHelper = pkgs.writeShellScript "herdr-matrix-call" ''
    (umask 077 && ${lib.getExe' pkgs.coreutils "mkdir"} -p -- ${lib.escapeShellArg calls})
    exec ${lib.getExe' pkgs.bubblewrap "bwrap"} ${lib.escapeShellArgs (
      [ "--unshare-all" "--share-net" "--die-with-parent" "--new-session" "--clearenv" "--ro-bind" "/nix/store" "/nix/store" ]
      ++ lib.concatMap (file: [ "--ro-bind-try" file file ]) [ "/etc/ssl/certs/ca-certificates.crt" "/etc/resolv.conf" "/etc/hosts" "/etc/nsswitch.conf" ]
      ++ [ "--proc" "/proc" "--dev" "/dev" "--tmpfs" "/tmp" "--bind" calls calls "--" (lib.getExe cfg.matrix.call.package) ]
    )} "$@"
  '';
  # Where the bot puts the copy of a file that an agent plays in a call
  plays = "${config.xdg.cacheHome}/herdr-matrix/play";
  # ffmpeg that makes music of such a copy, in bubblewrap: the store and
  # the copies; no network, no home and no environment
  musicFfmpeg = pkgs.writeShellScript "herdr-matrix-music-ffmpeg" ''
    (umask 077 && ${lib.getExe' pkgs.coreutils "mkdir"} -p -- ${lib.escapeShellArg plays})
    exec ${lib.getExe' pkgs.bubblewrap "bwrap"} ${lib.escapeShellArgs [
      "--unshare-all" "--die-with-parent" "--new-session" "--clearenv" "--ro-bind" "/nix/store" "/nix/store"
      "--proc" "/proc" "--dev" "/dev" "--tmpfs" "/tmp" "--bind" plays plays "--" (lib.getExe' pkgs.ffmpeg-headless "ffmpeg")
    ]} "$@"
  '';
  fetchModels = pkgs.callPackage ./models.nix {
    dir = models;
    speak = speaks;
    hear = keepsLoaded;
    files = map (file: { inherit (file) path url; sha256 = sha256 file.hash; }) modelFiles;
  };
in
{
  imports = [
    (lib.mkRenamedOptionModule [ "programs" "herdr" "matrix" "transcribe" "gpu" ] [ "programs" "herdr" "matrix" "transcribe" "gpuDevice" ])
    (lib.mkRenamedOptionModule [ "programs" "herdr" "matrix" "call" "serviceUrl" ] [ "programs" "herdr" "matrix" "call" "livekitServiceUrl" ])
  ];

  options.programs.herdr = {
    matrix = {
      enable = lib.mkEnableOption "a Matrix chat with the herdr agents, the user service `herdr-matrix`";
      package = lib.mkOption {
        type = lib.types.package;
        default = pkgs.callPackage ../../packages/herdr-matrix { };
        defaultText = lib.literalExpression "pkgs.callPackage ./nix/packages/herdr-matrix { }";
        description = "The herdr-matrix package. It is in `home.packages`, so `herdr-matrix` works in an agent's pane.";
      };
      homeserver = lib.mkOption {
        type = lib.types.str;
        example = "https://matrix.example.org";
        description = "Client-server API base URL: `https://`, or `http://` to `localhost`, `127.0.0.1` or `[::1]`. The bot sends its token with each request.";
      };
      owner = lib.mkOption {
        type = lib.types.str;
        example = "@alice:example.org";
        description = ''
          The only Matrix user the bot listens to and invites. The bot takes the owner's prompts, files, voice messages, answers, replies, edits, deletions and reactions. While away is on (`!away`), it posts each agent that stops or waits.
          To replace a lost chat, invite the bot to a new direct chat with only this user.
        '';
      };
      tokenFile = lib.mkOption {
        type = lib.types.nullOr lib.types.externalPath;
        default = null;
        example = "/run/agenix/herdr-matrix-token";
        description = ''
          File with the `as_token` of the appservice registration and nothing else, outside the Nix store. Whitespace around it is ignored. Set this or {option}`programs.herdr.matrix.environmentFile`.
          systemd passes it to the bot as the credential `token`. The user manager reads it, so this user must be able to read it.
          While it is missing, the service fails and retries every 10 s. After a change, restart `herdr-matrix`.
        '';
      };
      environmentFile = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        example = "/run/agenix/herdr-matrix-env";
        description = "File with the line `HERDR_MATRIX_TOKEN=<as_token>`, where `<as_token>` is the `as_token` of the appservice registration. Set this or {option}`programs.herdr.matrix.tokenFile`. While it is missing, the service fails and retries every 10 s. After a change, restart `herdr-matrix`.";
      };
      workspace = lib.mkOption {
        type = lib.types.str;
        default = "${config.home.homeDirectory}/Workspace";
        defaultText = lib.literalExpression ''"''${config.home.homeDirectory}/Workspace"'';
        example = "/srv/code";
        description = "The folder of the projects. `!new` lists its folders; `!new <part of a name>` looks one or two levels deep. It starts an agent in the folder the owner picks.";
      };
      typingHold = lib.mkOption {
        type = lib.types.ints.unsigned;
        default = 20;
        description = ''
          How long, in seconds, the agents' messages in a chat wait at most while the owner types there: answers, progress, away notices, the answers to wakes, and the files that agents send.
          They go, in order, once he stops typing or this long after the first of them. `0` holds none.
          A reply to a command, a choice and what the bot posts in a call do not wait.
          Element X sends typing only with "Share presence" on; a voice recording sends none.
        '';
      };
      displayName = lib.mkOption {
        type = lib.types.str;
        default = "herdr";
        description = "The bot's display name.";
      };
      avatar = lib.mkOption {
        type = lib.types.path;
        default = "${cfg.package.src}/assets/logo.png";
        defaultText = lib.literalExpression ''"''${config.programs.herdr.package.src}/assets/logo.png"'';
        description = "The bot's picture, a PNG. The default is the herdr logo from the source of {option}`programs.herdr.package`.";
      };
      ownChat.avatar = lib.mkOption {
        type = lib.types.path;
        default = cfg.matrix.avatar;
        defaultText = lib.literalExpression "config.programs.herdr.matrix.avatar";
        description = "The picture of the user of an agent's own chat (`!chat`), a PNG. An agent's {option}`programs.herdr.matrix.agents.<name>.avatar` replaces it.";
      };
      ownChat.prefix = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = "Put {option}`programs.herdr.matrix.displayName` before the agent's name in the name of the user of an agent's own chat (`!chat`), as `herdr · repo`. Off, the name is the agent's alone. The name follows the agent when it changes. An agent's {option}`programs.herdr.matrix.agents.<name>.prefix` replaces it.";
      };
      transcribe.enable = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = ''
          Transcribe the owner's voice messages and what he says in a call, with whisper.cpp.
          Off, voice messages are refused, and the other `transcribe` options do nothing.
        '';
      };
      transcribe.model = lib.mkOption {
        type = download;
        default = {
          url = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin";
          hash = "sha256-OUIhcJzVrR9AxG5gMcphvOiJMebgiMGIKUxtWlX/p+I=";
        };
        example = {
          url = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.bin";
          hash = "sha256-G+OpsgY4Z7k35k4ux0gzZKeZF+FX+pjF2UtcH//qmHs=";
        };
        description = ''
          The whisper.cpp ggml model, downloaded by the `herdr-matrix-models` service.
          The default is large-v3-turbo, quantized to q5_0. It has 4 decoder layers, so a CPU runs it too, and it hears speech in a second language well.
          While it downloads, voice messages are refused with a note saying so, and a call cannot hear the owner yet.
        '';
      };
      transcribe.language = lib.mkOption {
        type = lib.types.str;
        default = "auto";
        example = "en";
        description = "The language of the voice messages and the calls, as `whisper-cli -l` takes it; `auto` detects it.";
      };
      transcribe.vocabularyFile = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        example = "/run/agenix/herdr-matrix-vocabulary";
        description = ''
          A text file with words that the owner says, such as names, one word or phrase a line; `#` starts a comment.
          The bot reads it each time it hears a voice message or an utterance of a call. Keep it out of the Nix store when the words are private.
        '';
      };
      transcribe.vad = lib.mkOption {
        type = lib.types.nullOr download;
        default = {
          url = "https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin";
          hash = "sha256-KqJpt4XutTqCmDogUB3ffB2cSOM6tjpBORrGyff7aYc=";
        };
        description = ''
          A Silero VAD model for whisper.cpp, downloaded by the `herdr-matrix-models` service.
          With one, whisper.cpp hears only speech: silence and noise give no invented text, and a stretch without speech is left out.
          While it downloads, voice messages and calls are heard without it. `null` turns it off.
          {option}`programs.herdr.matrix.call.enable` needs it: in a call the microphone is open all the time.
        '';
      };
      transcribe.markUnsure = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = "Mark each word that whisper.cpp is unsure of as `[word?]`, so that the agent can check it against the context.";
      };
      transcribe.package = lib.mkOption {
        type = lib.types.package;
        default = if cfg.matrix.transcribe.gpuDevice != null then pkgs.whisper-cpp.override { vulkanSupport = true; } else pkgs.whisper-cpp;
        defaultText = lib.literalExpression "if config.programs.herdr.matrix.transcribe.gpuDevice != null then pkgs.whisper-cpp.override { vulkanSupport = true; } else pkgs.whisper-cpp";
        description = "The whisper.cpp build. The default is the Vulkan build when {option}`programs.herdr.matrix.transcribe.gpuDevice` is set, else the CPU build. A package set here is used as it is.";
      };
      transcribe.gpuDevice = lib.mkOption {
        type = lib.types.nullOr lib.types.ints.unsigned;
        default = null;
        example = 0;
        description = ''
          The GPU that whisper.cpp uses, by its number as `whisper-cli -dev` takes it; the first one is 0. Set, it selects the Vulkan build of {option}`programs.herdr.matrix.transcribe.package`.
          A voice message or an utterance of a call that the GPU cannot hear is heard on the CPU.
          With `null`, the bot leaves the choice to `whisper-cli`, and the default build runs on the CPU.
        '';
      };
      transcribe.keepLoaded = lib.mkOption {
        type = lib.types.bool;
        default = cfg.matrix.call.enable;
        defaultText = lib.literalExpression "config.programs.herdr.matrix.call.enable";
        description = ''
          Keep the whisper.cpp model loaded in the user service `herdr-matrix-hear`, so that each utterance of a call and each voice message is heard without loading the model and the GPU first.
          The server holds the memory of the model all the time, on the GPU with {option}`programs.herdr.matrix.transcribe.gpuDevice`. The bot reaches it on the socket `$XDG_RUNTIME_DIR/herdr-matrix/hear/hear.sock`.
          While the server does not run or fails, `whisper-cli` hears, as without this option.
        '';
      };
      speak.enable = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = ''
          Spoken answers and speech in calls. Gradium Phonon speaks on audio.cpp, in the user service `herdr-matrix-speak`.
          `!speak` in the chat turns spoken answers on: the last message of a turn also comes as a voice message, without code blocks and addresses. A call speaks its answers.
          Until the server runs, the answer comes as text only.
        '';
      };
      speak.model = lib.mkOption {
        type = download;
        default = {
          url = "https://huggingface.co/gradium/phonon-31m-en-audiocpp/resolve/2431a0781d54814ea1ddb067849a8c6f24f4aaae/phonon-31m-en-q8_0.gguf";
          hash = "sha256-BUWtDFAAFUd7T77wBIENjRumrKXMx8vN4dyce6lVawU=";
        };
        description = "The Phonon model, a GGUF file for audio.cpp, downloaded by the `herdr-matrix-models` service.";
      };
      speak.voice = lib.mkOption {
        type = download;
        default = {
          url = "https://huggingface.co/gradium/phonon-voices/resolve/0ee17205f254b5abc43b266c8a0f215565c352f7/voices/4SZHfMpw-p46Ywgs.safetensors";
          hash = "sha256-az2m4teWogxRr4ksSCvWUJ+4gmeiIa/4PIcIQ97ioSM=";
        };
        example = {
          url = "https://huggingface.co/gradium/phonon-voices/resolve/0ee17205f254b5abc43b266c8a0f215565c352f7/voices/bXwrkHhURL1VFJdG.safetensors";
          hash = "sha256-qHmTiqmi3wqCIL2t74gTeSn3Hoh72R59sgW9X6EWYdI=";
        };
        description = ''
          The voice, a `.safetensors` file of <https://huggingface.co/gradium/phonon-voices>, downloaded by the `herdr-matrix-models` service. The default is Harper; the example is Hadley.
          To change the voice, set the URL and hash of another file of that repository.
        '';
      };
      speak.threads = lib.mkOption {
        type = lib.types.ints.positive;
        default = 8;
        description = "The CPU threads of the voice server.";
      };
      speak.package = lib.mkOption {
        type = lib.types.package;
        default = pkgs.callPackage ../../packages/audio-cpp { };
        defaultText = lib.literalExpression "pkgs.callPackage ./nix/packages/audio-cpp { }";
        description = ''
          The audio.cpp server, with Gradium Phonon. It runs on the first Vulkan GPU, else on the CPU.
          A GPU that has no working Vulkan device makes it start again on the CPU, as the journal of `herdr-matrix-speak` says.
        '';
      };
      call = {
        enable = lib.mkEnableOption "joining the calls that the owner starts in the main chat or an agent's own chat: the bot hears the owner, and says the answer to each prompt to the agent of that chat while it is in the call. `!transcript` decides whether the chat shows what the owner says and the answer to it. Experimental";
        package = lib.mkOption {
          type = lib.types.package;
          default = pkgs.callPackage ../../packages/herdr-matrix-call { };
          defaultText = lib.literalExpression "pkgs.callPackage ./nix/packages/herdr-matrix-call { }";
          description = "The helper that carries the audio of a call. The bot starts it for each call and gives it the URL of the media server, a token, the start of the owner's identity in the call and a directory for its audio files on its stdin. The helper gets no Matrix token.";
        };
        livekitServiceUrl = lib.mkOption {
          type = lib.types.nullOr lib.types.str;
          default = null;
          example = "https://matrix-rtc.example.org/livekit/jwt";
          description = ''
            The authorization service of the media server (lk-jwt-service), as the owner's call names it in `livekit_service_url`. The bot sends an OpenID token of its user to this URL only.
            It must be `https://`, or `http://` to `localhost`, `127.0.0.1` or `[::1]`.
            {option}`programs.herdr.matrix.call.enable` needs it.
          '';
        };
        silence = lib.mkOption {
          type = lib.types.numbers.between 0.7 10;
          default = 1.5;
          description = ''
            The pause, in seconds, that does not end a turn in a call: what the owner says after a shorter pause joins what the bot keeps, as one prompt.
            After a longer silence, what he said goes to the agent. A sound of his that rises in the pause holds it, until the sound fizzles out or is heard.
            The helper ends an utterance after 0.7 s of silence, so a shorter pause cannot be set.
          '';
        };
        unfinishedSilence = lib.mkOption {
          type = lib.types.numbers.between 0.7 10;
          default = 3;
          description = ''
            The pause, in seconds, that does not end a turn in a call when what the owner said ends with no full stop, question mark or exclamation mark, or with an ellipsis.
            It is at least {option}`programs.herdr.matrix.call.silence`.
          '';
        };
        echoCoupling = lib.mkOption {
          type = lib.types.numbers.between (-40) 0;
          default = -15;
          description = ''
            How far below what the bot plays in a call its echo can come back in the owner's audio, in dB.
            Speech over the bot stops it only when it is 10 dB louder than that echo.
            Lower it when the bot does not stop as you speak over it; raise it when it stops on its own voice.
            The journal line `call hushed` shows the `gate` and the `level` of each stop, to tune it.
            Set too low, the bot stops on its own voice: watch `margin=` in the journal.
          '';
        };
        hush = lib.mkOption {
          type = lib.types.numbers.between 0.1 0.6;
          default = 0.25;
          description = ''
            How long, in seconds, the owner's speech 10 dB or more over the echo gate of `echoCoupling` takes to stop the bot in a call.
            Speech just over the gate takes 0.6 s, and speech between the two a time on a straight line between them.
            The journal line `call hushed` shows the `margin` of each stop.
            With `echoCoupling` set too low, the bot stops on its own voice: watch `margin=` in the journal.
          '';
        };
        followUp = lib.mkOption {
          type = lib.types.numbers.between 2 60;
          default = 8;
          description = ''
            In keyword mode, the quiet in seconds after which the call stops hearing the owner until the keyword: no speech of his and nothing that the call plays.
            After the call says the answer to what he said in the window, it hears him for this long again without the keyword.
          '';
        };
        keywordThreshold = lib.mkOption {
          type = lib.types.numbers.between 0 1;
          default = 0.25;
          description = ''
            The score from 0 to 1 at which the call hears the keyword. Raise it when the call wakes on other speech (`call woke` in the journal with nothing heard after it); lower it when it misses the keyword.
          '';
        };
      };
      record = {
        enable = lib.mkOption {
          type = lib.types.bool;
          default = false;
          description = ''
            A local record of each turn through the bot: what the owner says in a call or a voice message, what he writes, the names of the files he sends, the prompts from the machine, and the answers to them. Edits and reactions are not in it, and no audio is.
            The bot appends a JSON line for each to `$XDG_STATE_HOME/herdr-matrix/record/YYYY-MM.jsonl`, a file of mode 0600 in a directory of mode 0700.
            It never sends the record, and the journal does not show its text. The sandbox of a confined agent does not hold it.
            It holds the owner's words, and in a call, words of people near him.
          '';
        };
        keepDays = lib.mkOption {
          type = lib.types.nullOr lib.types.ints.positive;
          default = null;
          example = 30;
          description = ''
            The days the record keeps a line. Each hour, the bot removes the older lines, and a month file that then holds none.
            With `null`, a line stays until you delete it.
          '';
        };
      };
      guide = lib.mkOption {
        type = lib.types.path;
        readOnly = true;
        default = "${cfg.matrix.package}/share/herdr-matrix/guide.md";
        defaultText = lib.literalExpression ''"''${config.programs.herdr.matrix.package}/share/herdr-matrix/guide.md"'';
        description = ''
          How the chat works, written to the agent: what `[Matrix]` means, how answers and choices show, the notes of the bot and the commands `herdr-matrix send`, `react`, `status`, `poll`, `wake`, `chats` and `guide`. `herdr-matrix guide` prints the same text.
          A confined agent gets it by {option}`programs.herdr.matrix.agents.<name>.sandbox.guide`. For another agent, import it in the agent's instructions.
        '';
      };
      agents = lib.mkOption {
        type = lib.types.attrsOf agent;
        default = { };
        example = lib.literalExpression ''
          {
            assistant = {
              cwd = "''${config.home.homeDirectory}/Workspace/assistant";
              displayName = "Kate";
              prefix = false;
              chat = true;
              avatar = ./kate.png;
              prompts.wake = { text = "wake"; onCalendar = "hourly"; };
            };
          }
        '';
        description = "Settings per agent, each for the agent working in its {option}`programs.herdr.matrix.agents.<name>.cwd`. The attribute name is used in unit names and, for a confined agent, in the names of its command, directories and socket. `<name>` in the descriptions of these options is this attribute name.";
      };
      gate = {
        enable = lib.mkEnableOption "the chat gate: this user's agents read, search and send in the owner's bridged chats with `herdr-matrix chats`";
        tokenFile = lib.mkOption {
          type = lib.types.externalPath;
          example = "/run/agenix/matrix-gate-token";
          description = ''
            File with the owner's access token, outside the Nix store. systemd passes it to the gate as a credential, so it may stay `root:root`, mode `0400`, out of this user's reach.
            The gate needs {option}`programs.herdr.matrix.enable` and the NixOS module `herdr-matrix.nixosModules.default`, which runs it; standalone Home Manager cannot.
            The user gets the socket `/run/herdr-matrix-gate/<user>`, which only that user can open, and the system units `herdr-matrix-gate-<user>.socket` and `herdr-matrix-gate-<user>@.service`.
            The gate runs as the system user `herdr-matrix-gate`, one process per request, and refuses every room that holds the bot or one of its users.
            The gate options are system configuration: systemd reads this file as root and sends the token to {option}`programs.herdr.matrix.homeserver`. Do not let an untrusted user write this Home Manager configuration.
            `journalctl -u 'herdr-matrix-gate-*'` shows one line per request: the command and the outcome, never the token, a message or a room name.
          '';
        };
        bridges = lib.mkOption {
          type = lib.types.listOf lib.types.str;
          default = [ "whatsapp" "signal" "telegram" ];
          description = "Localpart prefixes of bridged users: a room is a bridged chat when a user `@<prefix>_…` on the owner's server joined it.";
        };
        bot = lib.mkOption {
          type = lib.types.str;
          default = "herdr";
          description = "Localpart of the bot, the `sender_localpart` of its appservice registration: a room with `@<bot>` or `@<bot>_…` on any server, joined, invited or knocking, is refused. A wrong value lifts that guard, and the owner's token reaches the bot's chats.";
        };
      };
    };
  };

  config = lib.mkMerge [
    (lib.mkIf cfg.matrix.gate.enable {
      assertions = [
        {
          assertion = cfg.matrix.enable;
          message = "programs.herdr.matrix.enable = false: programs.herdr.matrix.gate.enable needs the chat. Set programs.herdr.matrix.enable = true.";
        }
        {
          assertion = osConfig != null && (osConfig.herdr-matrix.gate.present or false);
          message = "programs.herdr.matrix.gate.enable = true: the gate runs as a system service, which only the NixOS module makes; standalone Home Manager cannot run it. Import herdr-matrix.nixosModules.default in the NixOS configuration, and run Home Manager as its NixOS module.";
        }
      ];
    })
    (lib.mkIf cfg.matrix.enable (lib.mkMerge [{
      assertions = [
        {
          assertion = herdrDefined;
          message = "programs.herdr.matrix needs a module that defines programs.herdr.enable and programs.herdr.package.";
        }
        {
          assertion = !herdrDefined || cfg.enable;
          message = "programs.herdr.enable = false: programs.herdr.matrix needs herdr. Set programs.herdr.enable = true.";
        }
        {
          assertion = safeUrl cfg.matrix.homeserver;
          message = "programs.herdr.matrix.homeserver = ${show cfg.matrix.homeserver}: the bot sends its token with each request, so the URL must be https://, or http:// to localhost, 127.0.0.1 or [::1]. Use the https:// URL of the homeserver.";
        }
        {
          assertion = builtins.match "@[^:]+:.+" cfg.matrix.owner != null;
          message = "programs.herdr.matrix.owner = ${show cfg.matrix.owner}: a Matrix user id has the form @local:server. Use the full id, such as \"@alice:example.org\".";
        }
        {
          assertion = cfg.matrix.tokenFile != null || cfg.matrix.environmentFile != null;
          message = "programs.herdr.matrix.tokenFile = null: the bot needs its as_token from tokenFile or environmentFile. Set programs.herdr.matrix.tokenFile.";
        }
        {
          assertion = !cfg.matrix.call.enable || cfg.matrix.call.livekitServiceUrl != null;
          message = "programs.herdr.matrix.call.livekitServiceUrl = null: the bot joins a call only through the authorization service of its media server. Set programs.herdr.matrix.call.livekitServiceUrl, or set programs.herdr.matrix.call.enable = false.";
        }
        {
          assertion = !cfg.matrix.call.enable || transcribes;
          message = "programs.herdr.matrix.transcribe.enable = false: the bot hears what you say in a call with whisper. Set programs.herdr.matrix.transcribe.enable = true, or set programs.herdr.matrix.call.enable = false.";
        }
        {
          assertion = !cfg.matrix.call.enable || cfg.matrix.transcribe.vad != null;
          message = "programs.herdr.matrix.transcribe.vad = null: in a call the microphone is open all the time, and without the VAD model noise becomes invented prompts. Set programs.herdr.matrix.transcribe.vad, or set programs.herdr.matrix.call.enable = false.";
        }
        {
          assertion = cfg.matrix.call.unfinishedSilence >= cfg.matrix.call.silence;
          message = "programs.herdr.matrix.call.unfinishedSilence = ${show cfg.matrix.call.unfinishedSilence}: it is shorter than programs.herdr.matrix.call.silence = ${show cfg.matrix.call.silence}. Set programs.herdr.matrix.call.unfinishedSilence to ${show cfg.matrix.call.silence} or more.";
        }
        {
          assertion = cfg.matrix.call.livekitServiceUrl == null || safeUrl cfg.matrix.call.livekitServiceUrl;
          message = "programs.herdr.matrix.call.livekitServiceUrl = ${show cfg.matrix.call.livekitServiceUrl}: the bot sends an OpenID token to it, so the URL must be https://, or http:// to localhost, 127.0.0.1 or [::1]. Use the https:// URL of the service.";
        }
        {
          assertion = cfg.matrix.record.enable || cfg.matrix.record.keepDays == null;
          message = "programs.herdr.matrix.record.keepDays = ${show cfg.matrix.record.keepDays}: it sets how long the record keeps a line, and programs.herdr.matrix.record.enable is false. Set programs.herdr.matrix.record.enable = true, or remove programs.herdr.matrix.record.keepDays.";
        }
        {
          assertion = cfg.matrix.tokenFile == null || cfg.matrix.environmentFile == null;
          message = "programs.herdr.matrix.tokenFile = ${show cfg.matrix.tokenFile}: programs.herdr.matrix.environmentFile is set too, and the bot takes its as_token from one file. Remove one of them.";
        }
      ]
      ++ lib.concatLists (lib.mapAttrsToList
        (id: a:
          let
            s = a.sandbox;
            on = s.enable;
            agent = agentOption id;
            cwd = "${agent}.cwd = ${show a.cwd}";
            cwdParts = lib.filter (part: part != "") (lib.splitString "/" a.cwd);
            set = customised a;
          in
          [
            {
              assertion = lib.hasPrefix "/" a.cwd;
              message = "${cwd}: the folder must be an absolute path, as herdr reports it. Use a path such as \"\${config.home.homeDirectory}/Workspace/${id}\".";
            }
            {
              assertion = !a.hooks || a.kind == "claude";
              message = "${agent}.hooks = true: the hooks are of Claude Code, and ${agent}.kind is ${show a.kind}. Set hooks = false, or remove it.";
            }
            {
              assertion = a.call.keyword == null || keywordText a.call.keyword;
              message = "${agent}.call.keyword = ${show a.call.keyword}: the keyword is two to four words of English letters, such as \"Hey Nora\". One name alone is too short for the spotter to tell from speech.";
            }
            {
              assertion = a.prompts == { } || unitName id;
              message = "${agent}: the attribute name of an agent with prompts goes into systemd unit names, so it takes only ${unitChars}. Rename it, such as ${show (rename id)}.";
            }
            {
              assertion = on || set == [ ];
              message = "${agent}: ${sentence set} ${if lib.length set > 1 then "are" else "is"} set, but sandbox.enable is false. Set sandbox.enable = true, or remove ${if lib.length set > 1 then "them" else "it"}.";
            }
            {
              assertion = !on || builtins.match "[A-Za-z0-9_-]+" id != null;
              message = "${agent}: the attribute name of a confined agent names its command, directories and socket, so it takes only letters, digits, `_` and `-`. Rename it, such as ${show (rename id)}.";
            }
            {
              assertion = !on || !lib.any (part: lib.elem part [ "." ".." ]) cwdParts;
              message = "${cwd}: the folder of a confined agent must not hold a `.` or `..` part. Write the path without them.";
            }
            {
              assertion = !on || !(lib.hasPrefix "/${lib.concatMapStrings (part: "${part}/") cwdParts}" "${config.home.homeDirectory}/");
              message = "${cwd}: the folder of a confined agent must not hold the home directory. Use a folder inside it, such as ${show "${config.home.homeDirectory}/Workspace/${id}"}.";
            }
            {
              assertion = !on || ownDir a.cwd == null;
              message = "${cwd}: the folder of a confined agent must not be in or above ${ownText (ownDir a.cwd)}. Use a folder outside it.";
            }
            {
              assertion = !on || !chats s || cfg.matrix.gate.enable;
              message = "${agent}.sandbox.allow.chats.${if s.allow.chats.read then "read" else "send"} = true: the agent's chats go through the chat gate. Set programs.herdr.matrix.gate.enable = true.";
            }
            {
              assertion = !on || s.allow.chats.rooms == [ ] || chats s;
              message = "${agent}.sandbox.allow.chats.rooms = ${show s.allow.chats.rooms}: the rooms limit sandbox.allow.chats.read and send, and neither is on. Set sandbox.allow.chats.read or sandbox.allow.chats.send to true, or remove the rooms.";
            }
          ]
          ++ map
            (name: {
              assertion = unitName name;
              message = "${agent}.prompts.${lib.strings.escapeNixIdentifier name}: the name of a prompt goes into systemd unit names, so it takes only ${unitChars}. Rename it, such as ${show (rename name)}.";
            })
            (lib.attrNames a.prompts)
          ++ lib.concatMap
            (path: [
              {
                assertion = !on || !lib.any (part: lib.elem part [ "." ".." ]) (parts path);
                message = "${agent}.sandbox.allow.readPaths = ${show s.allow.readPaths}: ${show path} holds a `.` or `..` part. Write the path without them.";
              }
              {
                assertion = !on || ownDir path == null;
                message = "${agent}.sandbox.allow.readPaths = ${show s.allow.readPaths}: ${show path} is in or above ${ownText (ownDir path)}. Remove it, or name a folder outside it.";
              }
            ])
            s.allow.readPaths
          ++ map
            (key: {
              assertion = !on || lib.all (part: !lib.elem part [ "" "." ".." ]) (lib.splitString "/" key);
              message = "${agent}.sandbox.files.${lib.strings.escapeNixIdentifier key}: the key must be a path in the state directory, without an empty, `.` or `..` part. Use a relative path, such as \"models.json\".";
            })
            (lib.attrNames s.files)
          ++ lib.concatLists (lib.mapAttrsToList
            (port: address: [
              {
                assertion = !on || builtins.match "[1-9][0-9]{3,4}" port != null && lib.toInt port >= 1024 && lib.toInt port <= 65535;
                message = "${agent}.sandbox.allow.ports.${lib.strings.escapeNixIdentifier port}: the key is the port inside the sandbox, a number from 1024 to 65535. Use a port in that range.";
              }
              {
                assertion = !on || builtins.match "([A-Za-z0-9.-]+|\\[[0-9A-Fa-f:.]+]):[0-9]{1,5}" address != null;
                message = "${agent}.sandbox.allow.ports.${lib.strings.escapeNixIdentifier port} = ${show address}: the address outside must be `host:port`. Write it as host:port, such as \"10.23.0.18:11444\" or \"[::1]:80\".";
              }
            ])
            s.allow.ports))
        cfg.matrix.agents);
      warnings = lib.concatLists
        (lib.mapAttrsToList
          (_: ids: lib.optional (lib.length ids > 1)
            "${agentOption (lib.head ids)}.cwd = ${show cfg.matrix.agents.${lib.head ids}.cwd}: the agents ${sentence ids} work in the same folder, and the bot applies the settings of one agent per folder. Give each agent its own cwd.")
          (lib.groupBy (id: lib.removeSuffix "/" cfg.matrix.agents.${id}.cwd) (lib.attrNames cfg.matrix.agents)))
      ++ lib.optional (!transcribes && lib.any (name: options.programs.herdr.matrix.transcribe.${name}.highestPrio < (lib.mkOptionDefault { }).priority) [ "model" "vad" "vocabularyFile" "language" "gpuDevice" "keepLoaded" ])
        "programs.herdr.matrix.transcribe.* is set but transcribe.enable is false: transcription is off. Set programs.herdr.matrix.transcribe.enable = true."
      ++ lib.optional (cfg.matrix.call.enable && !speaks)
        "programs.herdr.matrix.speak.enable = false: the bot cannot say the answers in a call; they come as text only. Set programs.herdr.matrix.speak.enable = true."
      ++ lib.concatLists (lib.mapAttrsToList
        (id: a: lib.optional (a.sandbox.enable && !a.sandbox.allow.network && a.sandbox.allow.ports == { })
          "${agentOption id}.sandbox.allow.network = false: the agent has no network and no sandbox.allow.ports, so it cannot reach a model. Name the model's address in sandbox.allow.ports, or set sandbox.allow.network = true.")
        cfg.matrix.agents);
      home.packages = [ cfg.matrix.package ] ++ lib.mapAttrsToList wrapper sandboxed;
      systemd.user.sockets = lib.listToAttrs (map
        (p: lib.nameValuePair p.name {
          Unit.Description = p.description;
          Socket = {
            ListenStream = "%t/herdr-matrix/ports/${p.id}/${p.port}";
            SocketMode = "0600";
            DirectoryMode = "0700";
          };
          Install.WantedBy = [ "sockets.target" ];
        })
        ports);
      systemd.user.services.herdr-matrix = {
        Unit = {
          Description = "herdr Matrix bot";
          After = [ "herdr.service" ];
          Wants = lib.optional (modelFiles != [ ]) "herdr-matrix-models.service";
        };
        Service = {
          ExecStart = lib.getExe cfg.matrix.package;
          # `%t` is systemd's, the runtime directory
          Environment = lib.optional speaks "\"HERDR_MATRIX_SPEAK_SOCKET=%t/${speakSocket}\""
            ++ lib.optional keepsLoaded "\"HERDR_MATRIX_WHISPER_SOCKET=%t/${hearSocket}\""
            ++ lib.mapAttrsToList env ({
            PATH = lib.makeBinPath ([ cfg.package pkgs.sqlite ]
              ++ lib.optional (transcribes || speaks) pkgs.ffmpeg-headless
              ++ lib.optional transcribes cfg.matrix.transcribe.package);
            HERDR_MATRIX_STATE = stateDir;
            HERDR_MATRIX_HOMESERVER = cfg.matrix.homeserver;
            HERDR_MATRIX_OWNER = cfg.matrix.owner;
            HERDR_MATRIX_NAME = cfg.matrix.displayName;
            HERDR_MATRIX_AVATAR = "${cfg.matrix.avatar}";
            HERDR_MATRIX_OWN_CHAT_AVATAR = "${cfg.matrix.ownChat.avatar}";
            HERDR_MATRIX_OWN_CHAT_PREFIX = lib.boolToString cfg.matrix.ownChat.prefix;
            HERDR_MATRIX_WORKSPACE = cfg.matrix.workspace;
            HERDR_MATRIX_TYPING_HOLD = toString cfg.matrix.typingHold;
          }
          // lib.optionalAttrs transcribes {
            HERDR_MATRIX_WHISPER_MODEL = modelPath cfg.matrix.transcribe.model;
            HERDR_MATRIX_WHISPER_LANGUAGE = cfg.matrix.transcribe.language;
          }
          // lib.optionalAttrs (transcribes && cfg.matrix.transcribe.vocabularyFile != null) {
            HERDR_MATRIX_WHISPER_VOCABULARY = cfg.matrix.transcribe.vocabularyFile;
          }
          // lib.optionalAttrs (transcribes && cfg.matrix.transcribe.gpuDevice != null) {
            HERDR_MATRIX_WHISPER_GPU = toString cfg.matrix.transcribe.gpuDevice;
          }
          // lib.optionalAttrs (transcribes && cfg.matrix.transcribe.vad != null) {
            HERDR_MATRIX_WHISPER_VAD = modelPath cfg.matrix.transcribe.vad;
          }
          // lib.optionalAttrs (transcribes && !cfg.matrix.transcribe.markUnsure) {
            HERDR_MATRIX_WHISPER_MARK_UNSURE = "false";
          }
          // lib.optionalAttrs (cfg.matrix.agents != { }) {
            HERDR_MATRIX_AGENTS = "${agentsFile}";
          }
          // lib.optionalAttrs cfg.matrix.call.enable {
            # Where the bot puts its files, the calls among them
            XDG_CACHE_HOME = config.xdg.cacheHome;
            HERDR_MATRIX_CALL_HELPER = "${callHelper}";
            HERDR_MATRIX_MUSIC_FFMPEG = "${musicFfmpeg}";
            HERDR_MATRIX_CALL_SILENCE = toString cfg.matrix.call.silence;
            HERDR_MATRIX_CALL_UNFINISHED_SILENCE = toString cfg.matrix.call.unfinishedSilence;
            HERDR_MATRIX_CALL_ECHO_COUPLING = toString cfg.matrix.call.echoCoupling;
            HERDR_MATRIX_CALL_HUSH = toString cfg.matrix.call.hush;
          }
          // lib.optionalAttrs (cfg.matrix.call.enable && cfg.matrix.call.livekitServiceUrl != null) {
            HERDR_MATRIX_CALL_SERVICE = cfg.matrix.call.livekitServiceUrl;
          }
          // lib.optionalAttrs keywords {
            HERDR_MATRIX_CALL_KEYWORD_MODEL = "${keywordModel}";
            HERDR_MATRIX_CALL_KEYWORD_THRESHOLD = toString cfg.matrix.call.keywordThreshold;
            HERDR_MATRIX_CALL_FOLLOW_UP = toString cfg.matrix.call.followUp;
          }
          // lib.optionalAttrs cfg.matrix.record.enable {
            HERDR_MATRIX_RECORD = "${config.xdg.stateHome}/herdr-matrix/record";
          }
          // lib.optionalAttrs (cfg.matrix.record.enable && cfg.matrix.record.keepDays != null) {
            HERDR_MATRIX_RECORD_KEEP_DAYS = toString cfg.matrix.record.keepDays;
          });
          Restart = "on-failure";
          RestartSec = 10;
        }
        // lib.optionalAttrs (cfg.matrix.environmentFile != null) {
          EnvironmentFile = cfg.matrix.environmentFile;
        }
        // lib.optionalAttrs (cfg.matrix.tokenFile != null) {
          LoadCredential = "token:${lib.replaceStrings [ "%" ] [ "%%" ] cfg.matrix.tokenFile}";
        };
        Install.WantedBy = [ "default.target" ];
      };
      # Started by hand: the settings of the bot, run once
      systemd.user.services.herdr-matrix-backfill = lib.mkIf (cfg.matrix.record.enable && transcribes) {
        Unit.Description = "herdr Matrix bot: record the voice messages that the record lacks";
        Service = removeAttrs config.systemd.user.services.herdr-matrix.Service [ "Restart" "RestartSec" ] // {
          Type = "oneshot";
          ExecStart = "${lib.getExe cfg.matrix.package} backfill";
        };
      };
      # The server takes the agents' text
      systemd.user.services.herdr-matrix-speak = lib.mkIf speaks (serverUnit {
        description = "herdr Matrix bot voice";
        dir = "speak";
        script = speakServer;
        models = [ cfg.matrix.speak.voice cfg.matrix.speak.model ];
        gpu = true;
        # The integer dot product of ggml's Vulkan backend failed in audio.cpp on an RDNA2 GPU
        environment = [ "GGML_VK_DISABLE_INTEGER_DOT_PRODUCT=1" ];
      });
      # The server takes what the owner says
      systemd.user.services.herdr-matrix-hear = lib.mkIf keepsLoaded (serverUnit {
        description = "herdr Matrix bot hearing";
        dir = "hear";
        pre = "+${hearPre} %t/${hearDir}";
        script = hearServer;
        models = [ cfg.matrix.transcribe.model ] ++ lib.optional (cfg.matrix.transcribe.vad != null) cfg.matrix.transcribe.vad;
        gpu = cfg.matrix.transcribe.gpuDevice != null;
        families = "AF_UNIX AF_INET";
      });
      # Not ordered before the bot, which starts without the models it lacks
      systemd.user.services.herdr-matrix-models = lib.mkIf (modelFiles != [ ]) {
        Unit.Description = "herdr Matrix bot models";
        Service = {
          Type = "oneshot";
          ExecStart = lib.getExe fetchModels;
          Restart = "on-failure";
          RestartSec = 30;
          RestartSteps = 5;
          RestartMaxDelaySec = "30min";
        };
      };
    }
      {
        systemd.user.services = lib.listToAttrs (map
          (p: lib.nameValuePair p.name {
            Unit = {
              Description = p.description;
              After = [ "herdr.service" "herdr-matrix.service" ];
            };
            Service = {
              Type = "oneshot";
              ExecStart = "${pkgs.writeShellScript p.name "exec ${lib.escapeShellArgs p.args}"}";
            };
          })
          prompts
        ++ map
          (p: lib.nameValuePair p.name {
            Unit = {
              Description = p.description;
              Requires = [ "${p.name}.socket" ];
              After = [ "${p.name}.socket" ];
            };
            Service.ExecStart = "${pkgs.systemd}/lib/systemd/systemd-socket-proxyd --exit-idle-time=5min ${p.address}";
          })
          ports);
        systemd.user.timers = lib.listToAttrs (map
          (p: lib.nameValuePair p.name {
            Unit.Description = p.description;
            Timer.OnCalendar = p.onCalendar;
            Install.WantedBy = [ "timers.target" ];
          })
          prompts);
      }]))
  ];
}
