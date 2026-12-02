# herdr-matrix security

Who can command the bot, what the agents can reach, and what is not enforced. [REFERENCE.md](REFERENCE.md) holds the other rules of the bot.

- [Who can command the bot](#who-can-command-the-bot)
- [Calls](#calls)
- [Chats for the agents](#chats-for-the-agents)
- [Confined agents](#confined-agents), [What is not enforced](#what-is-not-enforced)

## Who can command the bot

- Your Matrix login, the `owner`, is the only guard. Whoever holds it has a shell as the bot's user, and so does whoever holds the appservice token. The agents run as that user and can read the token.
- The bot uses only rooms of yours and its own, joined by invite. When anyone else joins the main chat or is invited, the bot leaves and makes a new one. For an own chat, see [Own chats](REFERENCE.md#own-chats). The bot works only in rooms without encryption: it does not read encrypted rooms or files.
- herdr takes prompts as command-line arguments. On a host whose `/proc` lacks `hidepid`, other local users can read them.

## Calls

With `call.enable`, the bot joins calls ([Calls](REFERENCE.md#calls)).

- The bot never starts or rings a call. It joins only a call that your membership started, in the main chat or an own chat. It ignores the memberships of everyone else.
- The bot sends an OpenID token of its user only to `call.serviceUrl`. Your call names the service, and the bot refuses a call that names another URL. `call.enable` needs `call.serviceUrl`.
- The helper gets the token of the media server on its stdin ([Helper protocol](REFERENCE.md#helper-protocol)). It gets no Matrix token: its environment holds only `PATH`, `HOME` and `LANG`. It runs as the bot's user, so it can read what that user reads, also the token file.
- The media of a call is not end-to-end encrypted. It is encrypted to the media server (DTLS-SRTP) and plain on that server, as the messages of the chat are plain on the homeserver.
- The helper receives only the audio of a participant whose identity starts with your user id and `:`. The authorization service sets that identity from the OpenID token of the user. The helper does not subscribe to the audio of anyone else.
- The bot speaks only to you. When anyone beside you is in the call, the bot leaves it and says so in the chat. It counts the other participants and does not compare their identities, which the authorization service may hash. A second device of yours counts too.
- What you say in a call has the standing of a typed prompt. The chat shows each utterance as a notice before the bot acts on it. An utterance gives no consent for an irreversible step.
- What you say in a call never approves a permission prompt or another choice on the screen. Only "escape" or "cancel" goes to it, as `esc`. Any other answer needs a tap or a typed answer in the chat.
- A voice message "yes" does answer a permission prompt, as a typed "yes" would. A call differs because its microphone is open all the time, and speech near you can be heard as "yes".
- A spoken number or option label answers only a question of the agent that the chat shows, and only while no other tool call of the agent waits.
- `!new` cannot be spoken, in a call or in a voice message. It starts an agent in a folder, and that agent can run the hooks of the folder without confinement. Speech near you must not start one.
- The bot drops each `!` and `/` at the start of a transcript. A command comes only from a spoken command word, and a transcript runs no slash command.
- The bot never approves anything by itself.
- The audio of a call is in a private directory of the bot's user (mode `0700`). The bot removes each file after use, and the directory when the call ends. At start, it removes the audio of the calls of an earlier run.
- The bot reads only a regular file that the helper names in that directory, never a symlink. It writes each answer to a new file, so it never writes through a symlink that the helper left.
- The helper is not sandboxed.
- The helper pins `livekit` 0.7.34 and `webrtc-sys` 0.3.25 to the libwebrtc of nixpkgs. The pin carries known advisories: rustls 0.21 and rustls-webpki 0.101 in the TLS to the media server, rsa and crypto-bigint that the helper does not use, and zip and zstd in the build only. `checks.audit` names each one and why it stays.

## Chats for the agents

The chat gate lets the agents read, search and send in your bridged chats with your own Matrix account. It runs as a system service, so Home Manager must run as a NixOS module. The NixOS module of this flake reads `home-manager.users`. It makes the gate's system user, sockets and services, also the socket of each confined agent with `allow.chats`. Standalone Home Manager cannot run the gate.

```nix
# NixOS
{ inputs, ... }:
{
  imports = [
    inputs.home-manager.nixosModules.home-manager
    inputs.herdr-matrix.nixosModules.default
  ];
  home-manager.users.alice = {
    # The Home Manager block of Getting Started, and:
    programs.herdr.matrix = {
      gate = {
        enable = true;
        tokenFile = "/run/agenix/matrix-gate-token"; # your own access token
        bridges = [ "whatsapp" "signal" "telegram" ]; # default: the same list
        bot = "herdr"; # default: "herdr"; the sender_localpart of the bot's registration
      };
    };
  };
}
```

- `tokenFile` holds the access token of your own account. In Element: Settings, Help & About, Access Token. The token ends when that session logs out, so use a session that you keep.
- `gate.bot` must equal the `sender_localpart` of the registration. A wrong value lifts the guard that keeps your token out of the bot's chats.

```sh
herdr-matrix chats rooms
herdr-matrix chats read <room> [count] [--since 7d] [--until 2026-11-01] [--from <end>]
herdr-matrix chats search <room> <words>... [--since 2w] [--until <time>] [--context 2]
herdr-matrix chats send <room> <text>...
```

Each command prints JSON, or one line of error and exit code 1.

- Your token is your account. With it, a process can answer the bot's permission prompts. The bot and the agents run as your user, so the token must stay out of that user's reach. Only the gate reads it, as a systemd credential, under its own system user.
- Each user with `gate.enable` gets a socket that only that user can open.
- The gate options are system configuration. systemd reads `tokenFile` as root and sends the token to `homeserver`. Do not let an untrusted user write `home-manager.users.<user>`.
- The gate serves only rooms with a bridged user on your server, and refuses every room that holds the bot or one of its users.
- Messages from other people are untrusted input for the agent. The [agent guide](guide.md) says so.

`read` gives the last 20 messages, or a whole range with `--since`. One request walks through at most 5000 events. `end` in its answer continues with `--from`. Times are in UTC. The gate cannot read end-to-end encrypted rooms.

## Confined agents

An agent without `sandbox.enable` has full trust: it runs as your user and can do what your user can.

A confined agent runs in a bubblewrap sandbox and can use only what its options grant. The pi agent `nora` of [Agent kinds](REFERENCE.md#agent-kinds) gets the `sandbox` block below, with each grant set. Its model is on another host.

```nix
programs.herdr.matrix.agents.nora.sandbox = {
  enable = true;
  program = [ "pi" "--provider" "ollama" "--model" "qwen3:8b" ]; # default: [ kind ]
  environment = { }; # default: { }
  files."models.json" = ./models.json; # default: { }
  guide = true; # default: true
  allow = {
    readPaths = [ ]; # default: [ ]
    network = false; # default: true
    ports."11434" = "10.23.0.18:11444"; # default: { }
    chats.read = true; # default: false
    chats.send = false; # default: false
    chats.rooms = [ ]; # default: [ ], which means every bridged chat
    sendFiles = true; # default: true
    react = true; # default: true
  };
};
```

pi in the sandbox reads its settings from its state directory, `$XDG_STATE_HOME/herdr-matrix/agents/nora/pi`. `files` puts `models.json` there, read-only. In that file, the model address `http://127.0.0.1:11434/v1` reaches the model through `allow.ports`.

Home Manager puts the command `herdr-matrix-agent-nora` on your `PATH`. Start the agent in a pane with `exec herdr-matrix-agent-nora`. `!new` in the agent's folder types the same. With `exec`, the pane closes when the agent exits, and no shell outside the sandbox gets your next message. With `autostart = true`, the bot starts the agent through this command when it comes up, so you do not type it by hand.

Inside the sandbox, the agent has:

- Its `cwd`, read and write.
- Its own state directory, `$XDG_STATE_HOME/herdr-matrix/agents/nora/<kind>`, read and write. `CLAUDE_CONFIG_DIR` names it for Claude Code, and `PI_CODING_AGENT_DIR` for pi. For OpenCode, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME` and `XDG_CACHE_HOME` are `config`, `data`, `state` and `cache` in it.
- Files you send to it, in `$XDG_CACHE_HOME/herdr-matrix/agents/nora`, read-only.
- The Nix store, `/etc`, `/run/current-system` and `allow.readPaths`, read-only.
- An empty home and `/tmp`, its own `/proc` and `/dev`, and its terminal.
- Only the environment variables `HOME`, `PATH`, `TERM`, `LANG`, the variables of its state directory, `HERDR_AGENT`, `environment`, and those of its grants. `HERDR_AGENT` names the kind, so herdr knows the agent.

It does not see the rest of your home, `/run/user`, `/run/agenix`, herdr's socket, the Nix daemon, the bot's files and queues, other agents' folders, or the processes of the host.

Each grant is one path that only this sandbox holds:

- `allow.network`, on by default, shares the host's network, which an agent needs to reach its model. Off, the agent has no network, not even `127.0.0.1`, except `allow.ports`.
- `allow.ports` gives an agent without `allow.network` a fixed set of TCP addresses: inside, `127.0.0.1:11434` reaches `10.23.0.18:11444`, and no other address exists.
  - Each port is a user socket `herdr-matrix-port-nora-11434.socket` on `$XDG_RUNTIME_DIR/herdr-matrix/ports/nora/11434`, served by `systemd-socket-proxyd`.
  - The command binds that directory read-only and starts a `socat` per port in the sandbox before the agent.
  - While the sockets are not up, the command stops with an error.
- `guide` puts the [agent guide](REFERENCE.md#agent-guide) in the state directory, read-only, as the instructions of the agent.
- `files` puts files in the state directory, read-only. The key is the path in the state directory, the value the file. Each start shows the file of the current generation. The mount point stays there as an empty file after the agent exits. The bot does not take it for a session file.
- `allow.chats.read` gives `herdr-matrix chats rooms`, `read` and `search`. `allow.chats.send` gives `rooms` and `send`.
  - They go to the socket `/run/herdr-matrix-gate/<user>.nora/socket`, whose gate refuses other commands with `not allowed for this agent`.
  - `allow.chats.rooms` limits the agent to these room ids. To the agent, other rooms do not exist.
  - They need `gate.enable`. The rules of the [chat gate](#chats-for-the-agents) apply first.
- `allow.sendFiles`, on by default, gives `herdr-matrix send`. You already get every text of the agent. The file goes to the queue `$XDG_CACHE_HOME/herdr-matrix/uploads/nora`, and the bot posts it as the agent working in `cwd`. The queue names the agent, never what the agent writes in it.
- `allow.react`, on by default, gives `herdr-matrix react`. The reaction goes to the queue `$XDG_CACHE_HOME/herdr-matrix/reactions/nora`, and the bot puts it as the agent working in `cwd`, on a message that this agent got. The queue names the agent, never what the agent writes in it. The bot checks the emoji again.

The bot reads the agent's answers from the newest session file in its state directory. It reads what the agent writes there and in its queue as untrusted: it follows no symlink and opens only regular files.

The bot reads an agent in the folder of a confined agent only as that confined agent, from its state directory. It never reads the records in your home for that folder, also for an agent that you started there by hand.

A confined OpenCode agent writes its answers in an SQLite database in `data/opencode` of its state directory, `opencode.db` or `opencode-<channel>.db`. The bot reads the newest one of them that passes the checks below. It reads it with the `sqlite3` program, in a process of its own, so a database that breaks `sqlite3` stops that process and not the bot:

- The database is a regular file, with no symlink in its path below the state directory, and 256 MiB at most. Its log, the `-wal` file, is a regular file of 256 MiB at most, or absent.
- `sqlite3` opens it read-only (`-readonly`), refuses a symlink (`-nofollow`), loads no extension and attaches no other file (`-safe`), and reads no `~/.sqliterc` (`-noinit`). The query runs with `trusted_schema` off, so the schema of the database cannot call a function with side effects.
- The query reads only when `session`, `message` and `part` are plain tables. A view or a virtual table in their place gives no answer.
- A value in the database is 16 MiB at most (`.limit length`). A larger value, also one that a generated column makes, gives no answer.
- The answer of `sqlite3` holds the newest texts of the turn and the turn before, 256 at most, up to 512 KiB in all. Each text is cut to 512 Ki characters. The questions of the agent are cut to 64 Ki characters, and longer questions give no question.
- The bot stops `sqlite3` when it writes more than 4 MiB.
- A read that fails gives no answer for that poll, and the turn waits for a read that succeeds. A read fails when `sqlite3` stops with an error, as on a corrupt database, writes more than the bound, or writes what is not a list of rows.
- The bot stops `sqlite3` after 2 s. That poll gives no answer, and the bot does not read the database again for 2 s. Each time out in a row doubles that wait, to 1 min at most.
- The bot reads each agent's record at most once a tick.
- `sqlite3` writes in the directory of the database, which the agent can write too. To read a database in WAL mode, it creates the log (`-wal`) when it is absent, and creates and writes the shared memory (`-shm`). Both are files of your user. When either one is a symlink, `sqlite3` does not open it and gives no answer.

`-nofollow` refuses a symlink in any part of the path, also a directory, when `sqlite3` opens the database. A directory that the agent changes into a symlink between the check and the start of `sqlite3` gives no answer.

The agent in the sandbox starts with a state directory of its own that holds only `files` and the guide.

### What is not enforced

- An agent started without `herdr-matrix-agent-<id>`, for example `claude` or `pi` typed by hand in the folder, is not confined.
- An agent with `allow.network` shares the host's network namespace:
  - It reaches each service on the host's loopback addresses and each abstract unix socket. A service that trusts a local caller or your uid trusts the agent.
  - An X server that accepts local users by uid (Xwayland with `SI:localuser`) lets it read the clipboard and send input to X11 programs.
  - For an agent that needs only local services, set `allow.network = false` and name the ports in `allow.ports`.
- `environment` and `files` are in the Nix store: each user and each confined agent on the host can read them. Do not put a secret there.
- `!new` and a start by hand run your shell in the agent's folder before the command starts. A shell hook that runs code from the folder, such as direnv with an allowed `.envrc` or a shell prompt that runs `git` there, runs it outside the sandbox.
- `autostart` starts your shell in the agent's folder at each start of the bot, so a shell hook there runs without any action of yours.
- `!new` in a folder that holds a confined agent's folder starts an unconfined agent that can read what the confined agent wrote.
- Your other, unconfined agents run as your user, and can use the sockets and queues of a confined agent.
- The sandbox runs as your user. The namespaces are the boundary: no other mount, process or IPC view.
- herdr takes a pane's directory from what the pane's terminal reports. A confined agent can report the folder of another agent. Its chat user then takes that agent's name and picture, and a prompt for that folder is dropped or reaches the wrong agent. It gains no file, socket or chat. For this reason the bot binds an own chat without your command only to a pane it started.
- What a confined agent writes in its folder is untrusted. Do not run its Git hooks or scripts, and tell agents that read the folder so.
- The bot knows an agent by herdr's pane id. An agent that starts in the pane id of an earlier agent, as after a restart of herdr, gets the replies, quotes, corrections and notes that belong to messages of the earlier one. It can react to your messages to the earlier one.
- A confined pi agent can drop its guide. It can write an instruction file of its own in its state directory, and the next start leaves the guide out.
