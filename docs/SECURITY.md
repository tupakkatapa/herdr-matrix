# herdr-matrix security

Who can command the bot, what the agents can reach, and what is not enforced. [REFERENCE.md](REFERENCE.md) holds the other rules of the bot.

- [Who can command the bot](#who-can-command-the-bot)
- [Calls](#calls)
- [Record of the turns](#record-of-the-turns)
- [Chats for the agents](#chats-for-the-agents)
- [Hooks of Claude Code](#hooks-of-claude-code)
- [Confined agents](#confined-agents), [What is not enforced](#what-is-not-enforced)

## Who can command the bot

- Your Matrix login, the `owner`, is the only guard. Whoever holds it has a shell as the bot's user, and so does whoever holds the appservice token. The agents run as that user and can read the token.
- The bot uses only rooms of yours and its own, joined by invite. When anyone else joins the main chat or is invited, the bot leaves and makes a new one. For an own chat, see [Own chats](REFERENCE.md#own-chats). The bot works only in rooms without encryption: it does not read encrypted rooms or files.
- `ffmpeg`, `whisper-cli` and `sqlite3` get only `PATH`, `HOME`, `LANG`, `XDG_DATA_DIRS` and the variables that start with `GGML_` or `VK_` from the bot's environment, so no token. The `herdr` command gets all of it.
- Every agent reads with `herdr-matrix owner seen` when the bot last saw you in its chat: the times of your messages and reactions, of your read receipt and of your typing, and your presence. An agent without an own chat sees these times of the main chat, also of what you sent there to another agent, but never the content. An own chat keeps an agent to its own. See [Owner seen](REFERENCE.md#owner-seen).
- herdr takes prompts as command-line arguments. On a host whose `/proc` lacks `hidepid`, other local users can read them.
- A prompt can answer a permission prompt through a race in herdr (at ee5bfb5). herdr refuses a prompt to an agent that waits on a choice, but only when it takes the request. It types the text, then sends the Enter key 300 ms later with no check. When a permission dialog opens in those 300 ms, that Enter answers it with the option under the cursor. This holds for each prompt: typed, spoken, or from the machine. A call makes it likelier, because its microphone is open all the time. The fix belongs in herdr.

## Calls

With `call.enable`, the bot joins calls ([Calls](REFERENCE.md#calls)).

- The bot never starts or rings a call. It joins only a call that your membership started, in the main chat or an own chat. It ignores the memberships of everyone else.
- The bot sends an OpenID token of its user only to `call.livekitServiceUrl`. Your call names the service, and the bot refuses a call that names another URL. `call.enable` needs `call.livekitServiceUrl`.
- The helper gets the token of the media server on its stdin ([Helper protocol](REFERENCE.md#helper-protocol)). It gets no Matrix token: the bot gives it only `PATH`, `HOME` and `LANG` of its environment.
- The media of a call is not end-to-end encrypted. It is encrypted to the media server (DTLS-SRTP) and plain on that server, as the messages of the chat are plain on the homeserver.
- The helper receives only the audio of a participant whose identity starts with your user id and `:`. The authorization service sets that identity from the OpenID token of the user. The helper does not subscribe to the audio of anyone else.
- The bot speaks only to you. The helper lets only a participant whose identity starts with your user id and `:` receive its track. While anyone else is in the room, the helper plays nothing, and the bot leaves the call and says so in the chat. A second device of yours counts too.
- An authorization service that hashes the identities makes every participant a stranger: the helper hears no one, and the bot leaves each call at once.
- What you say in a call has the standing of a typed prompt. An utterance gives no consent for an irreversible step.
- After `!transcript on`, the chat shows what you said as a notice before the bot acts on it.
- After `!transcript off`, the default, the chat shows only a key or a command that your words became, and words that the bot refused. The text of a prompt that reached the agent is then not in the chat. The answer is not in the chat either, unless the call did not say all of it.
- A choice of the agent and a permission prompt always show in the chat.
- What you say in a call never approves a permission prompt or another choice on the screen. Only "escape" or "cancel" goes to it, as `esc`. Any other answer needs a tap or a typed answer in the chat.
- A voice message "yes" does answer a permission prompt, as a typed "yes" would. A call differs because its microphone is open all the time, and speech near you can be heard as "yes".
- A spoken number or option label answers only a question of the agent that the chat shows, in a turn that the bot delivered, and only while no other tool call of the agent waits. The question of a prompt typed at the desk needs a tap or a typed answer, also while your prompt waits behind it.
- `!new` cannot be spoken, in a call or in a voice message. It starts an agent in a folder, and that agent can run the hooks of the folder without confinement. Speech near you must not start one.
- The bot drops each `!` and `/` at the start of a transcript. A command comes only from a spoken command word, and a transcript runs no slash command.
- The answer of an agent can come back through your microphone, and so can text that a confined agent chose. The bot drops an utterance of two words or more that holds only words of what it says, or said up to 1 s before. An echo of one word passes: a key such as "two", or a command word such as "stop", can come from the bot's own voice.
- The call does not say the answer of a turn that the bot did not deliver, such as a prompt typed at the desk, or a turn that a confined agent starts by itself. Only answers to your speech, your messages and the prompts that the bot delivers from the machine come into the call.
- While the call plays something of the bot, the bot refuses a spoken "attach". So an answer heard back cannot attach the chat to another agent.
- In [keyword mode](REFERENCE.md#keyword-mode), the call hears you only after the keyword of its agent:
  - While the call is asleep, the helper keeps the last 2 s of your audio in memory only, for the keyword, and overwrites it. It writes no file, whisper hears nothing, and the bot gets no line of it. When the keyword wakes it, the utterance starts at the keyword: at most the keyword itself is heard, nothing said before it. When the spotter gives no time for the keyword, the utterance starts 1 s before the end of the keyword. So nothing before the keyword is in the record, in the journal or in the chat.
  - The spotter is a small model that knows only the keyword. It does not transcribe. It is in the Nix store, and the helper reads it in its sandbox. It does not know whose voice says the keyword.
  - The helper links the C library of sherpa-onnx, and `call/src/spot.rs` writes the structs of its C API by hand. A struct that does not match the library makes the helper read or write the wrong memory. So the package pins sherpa-onnx 1.12.38, and evaluation fails with any other version, also a patch release.
  - Others near you can say the keyword, and other speech can sound like it: a false wake. Then their speech in the window can reach the agent, as in an open call.
  - Inside a window, any voice near you has the standing of yours: it can send a prompt, run a command that can be spoken, and answer a question of the agent by its number. As in an open call, no voice approves a permission prompt or another choice on the screen, and none starts an agent with `!new`.
  - One keyword opens windows for 2 minutes at most, together: the window after the keyword and those that the answers open. Then only the keyword opens it again, so speech of others cannot keep it open. The window closes after `call.followUp` of quiet.
  - The wake, two rising notes, plays when the keyword opens the window. One soft note plays when an answer opens it, and one soft low note when it closes. A note can be missed, as under other sound. `call woke` in the journal with nothing heard after it shows a false wake: raise `call.keywordThreshold`.
  - While the call plays anything, and for 0.5 s after its last sound played, the spotter hears nothing, and then starts afresh. A late echo can come after that, for example through a Bluetooth speaker. So the bot also checks the time of each wake: a wake while any call plays, or up to 1.5 s after what it played ended, puts the call back to sleep at once, and nothing of it is transcribed or sent. The helper drops the speech under way unwritten. An utterance that it wrote before the sleep came, the bot deletes unheard. Only what you stopped, by your speech or a word to the music, gets no such time. So the bot's own voice and the music cannot wake the call. The bot does not take a keyword out of what the call says: this rule and the rule on a spoken open microphone below make that needless.
  - While the call is asleep and plays, speech over it for more than 0.6 s, 10 dB louder than its echo, stops the voice and pauses the music. The helper writes nothing of that speech, and whisper hears nothing: it only stops the call, which needs no authority. Any voice near you can do it, as any voice can stop the bot in an open call.
  - The mode changes by `!listen`, or by a whole spoken utterance. While the call plays something of the bot, the bot refuses a spoken change, as it refuses "attach". The agent has no command for it: a prompt from the machine and the chat gate never run a command.
  - Any voice that says the keyword and "open microphone" in one utterance turns keyword mode off, for every call, and the state keeps it. The call then says "Open microphone. I hear all you say." aloud. Without the keyword in the same utterance, also in a window that an answer opened or after you hung up, the bot refuses it.
  - An agent cannot loosen its own gate with its voice. The bot refuses a spoken open microphone when any call played anything from 3 s before the utterance to 0.5 s after it: a sentence, a line of the bot, a cue, a tone or music, each with 1 s of echo after it. The bot's own voice always meets what the call played. The bot decides by time, not by the words, so an echo that whisper hears in other words, such as "micro-phone" as "microphone", is refused too. The wake does not count: it plays inside the utterance that the keyword starts, and the bot cannot start it.
  - When the configuration has no keyword any more, a call is open, also when the state still says keyword mode. `!listen open` always works.
  - The microphone of your phone still sends all your audio to the media server, and the helper still receives it. Keyword mode decides what the bot keeps and hears, not what leaves the phone. Mute the call to send nothing.
- The bot never approves anything by itself.
- An agent can play an audio file in the call with `herdr-matrix play` ([Music](REFERENCE.md#music)). The file plays only in the call of the agent's own chat, or of the main chat while the agent is attached there. A confined agent needs `allow.sendFiles`, as for `herdr-matrix send`.
  - ffmpeg reads a private copy of the file, 64 MiB at most, in `$XDG_CACHE_HOME/herdr-matrix/play`, for 1 minute at most. It opens only that copy (`-protocol_whitelist file,pipe`), only as an audio file (`-format_whitelist`), and decodes only audio (`-codec_whitelist`). It never opens a list that names other files, such as `concat` or `hls`, and decodes no picture. The bot stops it when it writes more than 64 KiB of errors.
  - With the module, this ffmpeg runs in a bubblewrap sandbox: no network, the Nix store read-only, `$XDG_CACHE_HOME/herdr-matrix/play` read and write, an empty `/tmp`, its own `/proc` and `/dev`, and no environment variable. `checks.module-music-ffmpeg` holds that the sandbox binds nothing else. So an agent cannot make ffmpeg read a file that the agent cannot read. Without the module, the bot runs the program that `HERDR_MATRIX_MUSIC_FFMPEG` names, else `ffmpeg` on `PATH`, with the environment above and without a sandbox.
  - The bot moves the wav into the directory of the call by a rename, so it never writes through a symlink that the helper left there.
  - The agent chooses the music, and the music comes back through your microphone: whisper can hear its words as yours. These rules keep it from acting for you:
    - While there is music, only a sound 10 dB louder than its echo, by `call.echoCoupling`, starts an utterance. The gate covers only the start: once you speak, the music under your voice is in the recording too.
    - What the microphone heard over the music, an utterance that started while it played or up to 1 s after it paused or stopped, is no key and no command: the bot refuses it, but "stop". It is judged when it was heard, not when it goes, also when it goes after you hung up.
    - A nod over the music is a filler.
    - While the agent of the call waits on a choice, the music pauses, and words heard over the music answer no choice.
    - A heard "stop" stops the agent and the music. A stop is safe.
    - The music plays only while the call talks to the agent that played it, and stops when the call talks to another agent. What was heard over the music never goes to another agent.
  - Words of the music that pass the gate can still reach the agent that plays it as a prompt, with the standing of what you say. They never reach another agent. A loud speaker, or a coupling set too low, makes that likelier. With an earbud, the echo is small.
- The audio of a call is in a private directory of the bot's user (mode `0700`). The bot removes each file after use, and the directory when the call ends. At start, it removes the audio of the calls of an earlier run, and the copies of the files to play.
- The bot reads only a regular file that the helper names in that directory, never a symlink. It copies the file to a private directory of its own, `$XDG_CACHE_HOME/herdr-matrix/hear`, and `ffmpeg` and `whisper-cli` read and write only that copy and the files beside it. It refuses a file larger than 64 MiB, and copies no more of it. It writes each answer to a new file, so it never writes through a symlink that the helper left. An answer that the voice streams, it writes through the file that it made, never again by its path.
- With the module, the helper runs in a bubblewrap sandbox, as your user. It has:
  - the network of the host;
  - the directory of the calls, `$XDG_CACHE_HOME/herdr-matrix/calls`, read and write;
  - the Nix store, `/etc/ssl/certs/ca-certificates.crt`, `/etc/resolv.conf`, `/etc/hosts` and `/etc/nsswitch.conf`, read-only;
  - an empty `/tmp`, its own `/proc` and `/dev`, and no environment variable.

  It does not see your home, `/run/user`, the token file, the record or the bot's other files. `checks.module-call-helper` holds that the sandbox binds nothing else. Without the module, the helper runs as the program that `HERDR_MATRIX_CALL_HELPER` names, without a sandbox.
- The whisper server, `herdr-matrix-hear` (`transcribe.keepLoaded`), gets the audio of your voice messages and calls, and the vocabulary. Its unit gives it its own user namespace and its own network namespace, which has only a loopback, a read-only file system and an empty `/tmp`. Of your home, it has only the model, the VAD model and `$XDG_RUNTIME_DIR/herdr-matrix/hear`, its own directory: it cannot reach the voice server's socket or those of `allow.ports`. `whisper-server` listens on TCP only, on `127.0.0.1` in that namespace. `socat` in the unit carries the socket `hear.sock` (mode `0600`, in a directory of mode `0700`) to it. When systemd cannot make the network namespace, it starts the unit in the host's network, where another user could reach the port or take it first. So before the unit's namespaces apply, its pre-start writes the inode of the host's network namespace to its directory. The unit starts nothing, and does not start again by itself, when its own network namespace is the host's, or when it cannot read either. Of the devices, it has `/dev/dri`, the GPU, only with `transcribe.gpuDevice`. The server also answers `POST /load`, which loads another model file that it can read: only your user reaches the socket. `checks.module-hear` holds the unit's settings. `checks.gate` runs the unit in a VM with a fake `whisper-server`: the socket reaches it; its network namespace is not the host's; on the host, nothing listens on `127.0.0.1:8080`; another user cannot open the socket.
- The voice server, `herdr-matrix-speak`, gets the text of the agents' answers. Its unit gives it its own user namespace, no network and only unix sockets, a read-only file system and an empty `/tmp`. Of your home, it has only the model, the voice and `$XDG_RUNTIME_DIR/herdr-matrix/speak`, its own directory, where it makes its socket: it cannot reach the whisper server's socket or those of `allow.ports`. Of the devices, it has only `/dev/dri`, the GPU. No check runs the server in its unit, so these limits are not tested. A user manager may not enforce the device limit.
- The helper pins `livekit` 0.7.34 and `webrtc-sys` 0.3.25 to the libwebrtc of nixpkgs. The pin carries known advisories: rustls 0.21 and rustls-webpki 0.101 in the TLS to the media server, rsa and crypto-bigint that the helper does not use, and zip and zstd in the build only. `checks.audit` names each one and why it stays.

## Record of the turns

With `record.enable`, off by default, the bot keeps a local record of each turn through it: what you say or write to an agent, the prompts from the machine, and the answers ([Record of the turns](REFERENCE.md#record-of-the-turns)).

- It holds your words as whisper heard them or as you wrote them, the approximate times of the spoken words, the times of your pauses between them, the key or command that they became, the captions and names of your files, the prompts from the machine, and the last message of the agent's answer. Each line names the time, the turn, the medium, the agent and its folder.
- It holds whatever you write to an agent, also a password or a token that you paste. Treat it as you treat your chat history.
- In a call, the microphone is open all the time. The record can hold words of people near you.
- It holds no audio, no content of a file, no command, no edit and no reaction.
- It is in `$XDG_STATE_HOME/herdr-matrix/record`, `~/.local/state/herdr-matrix/record` by default, one file a month. The directory has mode `0700` and each file mode `0600`. The bot opens a file without following a symlink, and only appends to it.
- Your user can read it: so can each agent without a sandbox and each program that runs as your user outside a sandbox. The call helper of the module cannot.
- A confined agent cannot read it: its sandbox binds no folder that holds it. `checks.module-sandbox` holds that. Evaluation refuses a `cwd` or an `allow.readPaths` in or above `$XDG_STATE_HOME/herdr-matrix` or `$XDG_CACHE_HOME/herdr-matrix`. A symlink to them in a folder of the agent is not refused: bubblewrap follows it.
- The bot never sends the record and never posts it. The journal shows none of its text, only a write that failed.
- `record.keepDays` sets how long a line stays. Without it, a line stays until you delete it.
- A write that fails does not stop the turn. The bot logs each failure, and says it once a run as a quiet notice.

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

## Hooks of Claude Code

With `agents.<id>.hooks`, Claude Code runs `herdr-matrix hook` at the begin and at the end of each turn. See [Hooks of Claude Code](REFERENCE.md#hooks-of-claude-code).

- The hooks only report. They give Claude Code no output, so they never allow, deny or answer anything. No hook sees or answers a permission prompt or a question of the agent.
- The bot reads each event as untrusted input from the agent. It takes only `UserPromptSubmit`, `Stop` and `StopFailure`, a prompt id of letters, digits and `-`, and an entry of 1 MiB at most. It removes each other entry and logs its file name.
- An event acts only on a turn of the chat that waits in the pane of the event, for an agent whose settings have `hooks`, and only through the prompt id of that turn. The text of the `UserPromptSubmit` must be the prompt that the bot typed. So an agent that forges events can at most mislead the bot about the begin and the end of its own turn: end it early, with a message of its own as the answer, or not at all, and the transcript ends it. It already writes its answer, so it gains nothing. A turn ends once, and its answer goes once.
- An unconfined agent writes in the shared queue `$XDG_CACHE_HOME/herdr-matrix/events` and names its pane, as for `herdr-matrix react`. It runs as your user and can do more than that.
- A confined agent writes only in its own queue. The queue names the agent, never what the agent writes in it. The bot takes its events only for the one pane that the bot started for that agent in this run, with `!new` or `autostart`: that pane runs `herdr-matrix-agent-<id>`. The folder that a pane reports does not count: the agent in the pane can change it. While there is no such pane, the bot empties the queue unread. Each event gets the time at which the bot reads it, never the time that the agent writes in it. So a confined agent cannot act on the turn of another agent, also not of an agent in its folder.
- The queue holds the prompt and the last message until the bot takes them, as the agent's transcript does. The journal holds no text of an event.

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
    wake = false; # default: false
    status = false; # default: false
    poll = false; # default: false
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

- `allow.network`, on by default, gives the agent a network of its own, which it needs to reach its model.
  - `pasta` (passt) connects the agent's network namespace to the internet through the host, as your user. It forwards no port in either direction and does not map the host's loopback.
  - The agent does not reach the host's loopback addresses or its abstract unix sockets. For a service on the host's `127.0.0.1`, use `allow.ports`.
  - Name lookups go to `169.254.1.1`, where pasta answers with the host's resolver.
  - bubblewrap holds the agent until pasta set up the network. When pasta fails, the command stops with `the network could not be set up`.
  - Off, the agent has no network, not even `127.0.0.1`, except `allow.ports`.
- `allow.ports` gives an agent a fixed set of TCP addresses: inside, `127.0.0.1:11434` reaches `10.23.0.18:11444`. Without `allow.network`, no other address exists.
  - Each port is a user socket `herdr-matrix-port-nora-11434.socket` on `$XDG_RUNTIME_DIR/herdr-matrix/ports/nora/11434`, served by `systemd-socket-proxyd`.
  - The command binds that directory read-only and starts a `socat` per port in the sandbox before the agent.
  - While the sockets are not up, the command stops with an error.
- `guide` puts the [agent guide](REFERENCE.md#agent-guide) in the state directory, read-only, as the instructions of the agent.
- `files` puts files in the state directory, read-only. The key is the path in the state directory, the value the file. Each start shows the file of the current generation. The mount point stays there as an empty file after the agent exits. The bot does not take it for a session file.
- `allow.chats.read` gives `herdr-matrix chats rooms`, `read` and `search`. `allow.chats.send` gives `rooms` and `send`.
  - They go to the socket `/run/herdr-matrix-gate/<user>.nora/socket`, whose gate refuses other commands with `not allowed for this agent`.
  - `allow.chats.rooms` limits the agent to these room ids. To the agent, other rooms do not exist.
  - They need `gate.enable`. The rules of the [chat gate](#chats-for-the-agents) apply first.
- `allow.sendFiles`, on by default, gives `herdr-matrix send` and `herdr-matrix play`. You already get every text of the agent. The file goes to the queue `$XDG_CACHE_HOME/herdr-matrix/uploads/nora`, and the bot posts it as the agent working in `cwd`. The queue names the agent, never what the agent writes in it.
- `allow.react`, on by default, gives `herdr-matrix react`. The reaction goes to the queue `$XDG_CACHE_HOME/herdr-matrix/reactions/nora`, and the bot puts it as the agent working in `cwd`, on a message that this agent got. The queue names the agent, never what the agent writes in it. The bot checks the emoji again.
- `allow.wake`, off by default, gives `herdr-matrix wake`, with `wakes.enable`. The wake goes to the queue `$XDG_CACHE_HOME/herdr-matrix/wakes/nora`, and the bot keeps it for the agent working in `cwd`. The queue names the agent, never what the agent writes in it. The bot checks the expression and the limits again. A wake prompts only this agent, as a prompt from the machine, which gives no consent. The bot writes the list of the agent's wakes, `wakes.list`, in that queue, with no wake of another agent. See [Wakes](REFERENCE.md#wakes).
- Each confined agent that the bot started reads `seen.json` in its files folder, which `HERDR_MATRIX_SEEN` names: when the bot last saw you in its chat, your read receipt, your presence and whether you type. The bot writes it; the agent cannot. See [Owner seen](REFERENCE.md#owner-seen).
- `allow.status`, off by default, gives `herdr-matrix status`, with `status.enable`. The status goes to the queue `$XDG_CACHE_HOME/herdr-matrix/status/nora`, and the bot posts it as the status of the agent working in `cwd`, as a notice in its chat with you, pinned. The bot keeps that notice by the id `nora`, so no other agent edits it. The queue names the agent, never what the agent writes in it. The bot checks the text again. The agent edits and removes only its own status message, and adds or removes only that pin. See [Status](REFERENCE.md#status).
- `allow.poll`, off by default, gives `herdr-matrix poll`, with `poll.enable`. The poll goes to the queue `$XDG_CACHE_HOME/herdr-matrix/polls/nora`, and the bot posts it for the agent working in `cwd`, in its chat with you. The bot keeps the poll by the id `nora`, so your vote goes only to this agent. The queue names the agent, never what the agent writes in it. The bot checks the question and the options again: each is one line, and none starts with `[Matrix]`, so the note of your vote has no line that the agent wrote alone. Only your vote counts: a vote of anyone else in the chat goes to no agent. Your vote is your answer to the agent's question; it reaches the agent as a note, as a reaction does. See [Polls](REFERENCE.md#polls).
- `hooks`, off by default and only for Claude Code, is not a grant of `sandbox.allow`, but it gives the agent one more queue: `$XDG_CACHE_HOME/herdr-matrix/events/nora`, for `herdr-matrix hook`. The bot takes an event only for the pane that it started for the agent. The queue names the agent, never what the agent writes in it. See [Hooks of Claude Code](#hooks-of-claude-code).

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
- An agent with `allow.network` reaches each address that the host reaches, except the host's loopback:
  - It reaches the host's addresses on other interfaces, such as a bridge of containers, and so each service of the host that listens on all addresses.
  - It reaches the local network.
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
