# herdr-matrix

> [!WARNING]
> 100% vibecoded. Use at your own risk.

A Matrix chat with the coding agents that [herdr](https://github.com/ogulcancelik/herdr) runs on one machine, for when you are away from the desk.

## Features

- **One chat, one agent at a time**: what you write goes to the attached agent. What it says comes back as it works.
- **Away notices**: after `!away`, every agent that stops or waits on a choice posts in the chat.
- **Choices**: questions and permission prompts come as numbered lists. Tap a number to answer.
- **Files and voice**: pictures and files go to the agent. With [`transcribe.enable`](docs/REFERENCE.md#voice-model), voice messages are transcribed and count as written. `!transcript on` shows their text, and in a call both what you say and the answer. With [`speak.enable`](docs/REFERENCE.md#spoken-answers), `!speak voice` speaks the answer to a voice message, and `!speak on` speaks every answer.
- **Calls** (experimental): call the bot in a chat, talk to the agent and hear its answer. While you are in the call, the agent's answer to a typed message or a timer is said too. The agent can play an audio file in the call, under its voice. In keyword mode, the call hears you only after "Hey <name>". A permission prompt still needs a tap or a typed answer. See [Set up calls](#set-up-calls).
- **Record**: [`record.enable`](docs/REFERENCE.md#record-of-the-turns) keeps a local record of the turns.
- **Replies, threads, edits and deletions**: a reply goes to the agent of its message. A message in a thread gets its answer in that thread. An edit or a deletion of your message reaches the agent that got it.
- **Files from the agent**: `herdr-matrix send` posts a file in the agent's chat. `herdr-matrix play` plays an audio file in your call.
- **Reactions**: in both directions. `herdr-matrix react` is the agent's side.
- **Own chats**: an agent can have a direct chat of its own, as a user named after the agent.
- **Quiet while you type**: what the agents post in a chat waits while you type there, 20 s at most, then comes in order. See [Messages and answers](docs/REFERENCE.md#messages-and-answers).
- **Silent turns**: an agent that answers `NOOP` posts nothing, so a routine check can stay quiet.
- **Prompts from the machine**: `herdr-matrix prompt` prompts an agent, for example on a schedule.
- **Wakes**: an agent sets prompts to itself for later with `herdr-matrix wake`, once or on a schedule. See [For the agent](#for-the-agent).
- **Status**: an agent keeps one pinned message in its chat that says what it does, with `herdr-matrix status`. See [Status](#status).
- **Polls**: an agent asks you a single choice as a poll with `herdr-matrix poll`, and your vote comes back to it. See [Polls](#polls).
- **Owner seen**: `herdr-matrix owner seen` tells an agent when you last wrote, read or typed in its chat, and your presence. See [Owner seen](#owner-seen).
- **Settings per agent**: the name, picture, own chat and start of the agent that works in a folder.
- **Chats for the agents**: agents read, search and send in your bridged chats, through a gate that alone holds your token. See [SECURITY.md](docs/SECURITY.md#chats-for-the-agents).
- **Confined agents**: an agent in a bubblewrap sandbox gets only what you grant. See [SECURITY.md](docs/SECURITY.md#confined-agents).
- **Agent kinds**: Claude Code, pi and OpenCode, as the table below shows. For each other agent that herdr knows, the chat shows its screen.
- **Hooks of Claude Code**: with `agents.<id>.hooks = true`, off by default, Claude Code tells the bot when a turn begins and ends, with its last message. The bot then does not wait for the transcript. Without the hooks, it reads the transcript, as before. See [Hooks of Claude Code](docs/REFERENCE.md#hooks-of-claude-code).
- **Agent guide**: `herdr-matrix guide` tells an agent how the chat works.

What works per kind. `Untested` means that no test and no real run showed it yet. See [Agent kinds](docs/REFERENCE.md#agent-kinds).

| Feature | Claude Code | pi | OpenCode |
|---|---|---|---|
| Prompts, keys, `!screen` and `!stop` | Yes | Yes | Untested |
| Progress and the last message of a turn | Yes | Yes | Yes |
| Silent `NOOP` turns | Yes | Yes | Yes |
| Questions of the agent | Yes | No | Untested |
| Permission prompts and other choices on the screen | Yes | No | Untested |
| Files, voice and reactions | Yes | Yes | Untested |
| Confined, with the guide as its instructions | Yes | Yes | Yes |

## How it works

- An agent is a coding agent, such as Claude Code, pi or OpenCode, that runs in a pane of herdr. The bot runs beside herdr as your user. It talks with one Matrix user only: you, the `owner`.
- The main chat is attached to one agent at a time. What you write goes to that agent. When no agent is attached and only one agent runs, what you write goes to that agent.
- The name of the main chat shows the agent that `!attach` or `!new` attached, as `herdr → repo`. Otherwise the name is `herdr` alone. The name follows the agent when herdr renames it. It goes back to `herdr` when the agent ends or `!exit` closes it.
- An agent with settings in `agents.<id>` gets a chat of its own when the bot starts it. `!chat <name>` gives any other agent a chat of its own, fixed to that agent. See [Own chats](docs/REFERENCE.md#own-chats).
- A reply to a message of an agent goes to that agent, without switching.
- `!away` and `!here` switch the notices of all agents. See [Away](docs/REFERENCE.md#away).
- A question of the agent comes as a numbered list. Tap a number, or write your answer.
- A permission prompt or another choice on the screen comes as a numbered list too, after the lines above it (the command and its description). Tap a number, or write `y`, `n` or `esc`. See [Choices](docs/REFERENCE.md#choices).

## Getting Started

1. **Have the parts.**
   - A Matrix homeserver that you administer: you add an application service to it.
   - Home Manager.
   - herdr with a Home Manager module that defines `programs.herdr.enable` and `programs.herdr.package`, and runs `herdr server` as the user unit `herdr.service`. This flake does not ship that module.
   - The herdr package must have `src` with `assets/logo.png`, or set `programs.herdr.matrix.avatar`.

2. **Register the application service.** Make two secrets:

   ```sh
   openssl rand -hex 32 # as_token
   openssl rand -hex 32 # hs_token
   ```

   Write the registration file, with your server in the regex:

   ```yaml
   id: herdr
   url: null
   as_token: <as_token>
   hs_token: <hs_token>
   sender_localpart: herdr
   rate_limited: false
   namespaces:
     users:
       - exclusive: true
         regex: '@herdr(_.*)?:example\.org'
   ```

   - `sender_localpart` is the bot's user, `@herdr:example.org`. Each agent's own chat user is `@herdr_<name>:example.org`. The regex must hold both.
   - The bot does not use `hs_token`: with `url: null`, the homeserver sends nothing to the bot. The file needs it all the same.
   - Synapse: list the file in `app_service_config_files` in `homeserver.yaml`, then restart Synapse. Other servers (the bot is tested on tuwunel): see your homeserver's appservice documentation.

3. **Write the secret file.** It holds the `as_token` of step 2 and nothing else:

   ```sh
   <as_token>
   ```

   Keep it out of the Nix store and readable by your user only, for example with agenix or sops-nix. As an alternative, `environmentFile` takes a file with the line `HERDR_MATRIX_TOKEN=<as_token>`. Set one of them, not both.

4. **Enable the module.**
   - Add the flake input:

     ```nix
     {
       inputs.herdr-matrix.url = "github:tupakkatapa/herdr-matrix";
     }
     ```

   - Pass `inputs` to Home Manager: `extraSpecialArgs = { inherit inputs; };`.
   - Import the Home Manager module of herdr beside this one, and set the options:

     ```nix
     # Home Manager
     { inputs, ... }:
     {
       imports = [
         inputs.herdr.homeModules.default # your module that defines programs.herdr
         inputs.herdr-matrix.homeModules.default
       ];
       programs.herdr.enable = true;
       programs.herdr.matrix = {
         enable = true;
         homeserver = "https://matrix.example.org";
         owner = "@alice:example.org"; # your own Matrix user
         tokenFile = "/run/agenix/herdr-matrix-token"; # the file of step 3
       };
     }
     ```

     See [`nix/homeModules/herdr-matrix`](nix/homeModules/herdr-matrix/default.nix) for every option.

5. **Switch, then check the service.**

   Run `home-manager switch`, or `nixos-rebuild switch` when Home Manager runs as a NixOS module. Then check the user service `herdr-matrix`:

   ```sh
   systemctl --user status herdr-matrix
   journalctl --user -u herdr-matrix -f
   ```

   When it does not start, see [Troubleshooting](docs/REFERENCE.md#troubleshooting).

6. **Accept the invite.** At its first start, the bot invites `owner` to a direct chat. Accept it, then send `!help`.

## Using the chat

`!help` lists the commands:

| Command | Action |
|---|---|
| `!agents` | List the agents |
| `!attach <name>` | Talk to that agent |
| `!new [folder]` | Start an agent there, or list folders |
| `!chat <name>` | Give it its own chat |
| `!leave <name>` | Close its own chat; it keeps running |
| `!last` | What it said last |
| `!screen [n]` | Its screen, n <= 200 lines |
| `!stop` | Interrupt what it is doing |
| `!exit` | Quit the agent and close its pane (asks first) |
| `!away [on\|off]` | Every agent posts here when it stops or asks |
| `!here` | Only answers to your messages come here |
| `!speak [on\|off\|voice]` | Speak each answer, none, or the answer to a voice message |
| `!transcript [on\|off]` | Show the text of each voice message, and in a call what you say and the answer; or only keys and commands |
| `!listen [open\|keyword]` | In a call, hear all you say, or only after the keyword of the agent |
| `!help` | This text |

[Commands](docs/REFERENCE.md#commands) gives the rules of each command.

## Set up calls

Calls are experimental. The bot joins a call that you start in Element X, hears you with whisper, and says the answer with a local voice server. Element X on Android is tested. Other clients are not.

1. **Have the MatrixRTC parts.** Element Call needs the same parts:
   - A LiveKit server, the media server. Its URL must be `wss://`, or `ws://` on the bot's host.
   - lk-jwt-service, the authorization service. It must give each participant an identity that starts with the Matrix user id and `:`. A service that hashes the identities makes the bot leave each call at once.
   - The service in `.well-known/matrix/client` of your server, so that your client finds it:

     ```json
     "org.matrix.msc4143.rtc_foci": [
       { "type": "livekit", "livekit_service_url": "https://matrix-rtc.example.org/livekit/jwt" }
     ]
     ```

   - Delayed events (MSC4140) on the homeserver are optional. Without them, the bot's membership outlasts a crash of the bot by up to 4 hours.
   - Outbound network from the bot's host to the media server. The call helper connects to it.

2. **Set the options.** `call.livekitServiceUrl` is the `livekit_service_url` of step 1. It must be `https://`, or `http://` on the bot's host. Evaluation refuses `call.enable` without `call.livekitServiceUrl` and `transcribe.enable`, and warns without `speak.enable`. The whisper model and the VAD model have pinned defaults.

   ```nix
   programs.herdr.matrix = {
     transcribe = {
       enable = true;
       gpuDevice = 0; # optional: hear on the first GPU, with the Vulkan build of whisper.cpp
       vocabularyFile = "/run/agenix/herdr-matrix-vocabulary"; # optional
       language = "en"; # optional: the default, "auto", detects the language
     };
     speak.enable = true;
     call = {
       enable = true;
       livekitServiceUrl = "https://matrix-rtc.example.org/livekit/jwt";
       silence = 1.5; # optional: the pause in seconds that does not end your turn
       unfinishedSilence = 3; # optional: the same, after words with no full stop
       echoCoupling = -15; # optional: how far below the bot its echo comes back, in dB
     };
     record = { # optional: a local record of each turn
       enable = true;
       keepDays = 30;
     };
   };
   ```

3. **Switch.** The flake builds the call helper and the voice server on your machine. The first build takes a while. Then `herdr-matrix-models` downloads the models: watch it with `journalctl --user -u herdr-matrix-models -f`. `herdr-matrix-speak` starts when its model and voice are there. `herdr-matrix-hear` keeps the whisper model loaded, so each utterance is heard sooner (`transcribe.keepLoaded`).

4. **Call the bot.** Start a call in the main chat, or in an agent's own chat. The bot does not answer a ring: it joins when your client joins the call. When it works:
   - The chat shows `Joined the call: I hear you and say each answer.`
   - The call plays two short blips and says "Hello. You talk to <agent>."
   - Talk, then pause. A cue of two soft notes plays when the agent gets what you said. The call then says the answer.

   When the bot does not join, the chat says why. When `call.livekitServiceUrl` is not the service of your call, the chat says `Could not join the call: its service <url> is not call.livekitServiceUrl`: set `call.livekitServiceUrl` to that `<url>`. See [Troubleshooting](docs/REFERENCE.md#troubleshooting).

5. **Optional: keyword mode.** For a call that stays up all day, give the agent a keyword, then type `!listen keyword`, or say "keyword mode" in the call:

   ```nix
   programs.herdr.matrix.agents.nora.call.keyword = "Hey Nora";
   ```

   The call then hears you only after "Hey Nora". Two rising notes play when it starts to hear you, and one soft low note when it stops, after 8 s of quiet. After an answer, one soft note says that you can reply without the keyword. While the call speaks, it does not hear the keyword: talk over it to stop it, then say the keyword. "Hey Nora, open microphone" in a quiet call goes back to hearing all. See [Keyword mode](docs/REFERENCE.md#keyword-mode).

[Calls](docs/REFERENCE.md#calls) gives the rules, and [SECURITY.md](docs/SECURITY.md#calls) the trust model.

## For the agent

[`docs/guide.md`](docs/guide.md) tells an agent how the chat works: what `[Matrix]` means, how to answer and to ask in the chat, the notes of the bot, and the commands `herdr-matrix send`, `play`, `react`, `status`, `poll`, `wake`, `owner seen`, `chats` and `guide`.
The marks after `[Matrix]` tell the agent two facts. `[voice]` means that the words are a transcript: the agent confirms a word that changes what it does. `[spoken]` and `[call]` mean that you hear the answer.
`herdr-matrix guide` prints it.
To give it to an agent, see [Agent guide](docs/REFERENCE.md#agent-guide).

### Wakes

An agent can ask to be woken later, for example to check on a build, or each morning:

```sh
herdr-matrix wake at "2026-12-24 09:00" Remind the owner of the call.
herdr-matrix wake every "Mon..Fri 08:00" Check the mail. Answer NOOP when nothing is new.
herdr-matrix wake list
herdr-matrix wake cancel <id>
```

The time is a systemd calendar expression. The bot keeps the wakes over a restart, and gives each as a prompt from the machine: `[Wake you set <time>] <text>`. A wake waits while its agent does not run, or the bot is down, and comes once when both run again, marked late. Each agent has 50 wakes at most. A repeating wake comes at most every 15 minutes. `agents.<id>.wakes.enable = false` turns them off. A confined agent needs `sandbox.allow.wake = true`. See [Wakes](docs/REFERENCE.md#wakes).

### Status

An agent shows what it does in one pinned message of its chat, such as today's plan, or what waits on you:

```sh
herdr-matrix status "Today: the release notes, then the CI fix. Waits on you: the date of the call."
herdr-matrix status --clear
```

The first status posts a notice and pins it, beside the pins already there. Each next status edits that notice in place, and an edit does not notify. `--clear` unpins and deletes it. The bot keeps the notice over a restart. When you delete it, the next status posts a new one. To pin in the main chat, the bot needs the power level of `m.room.pinned_events` there; without it, the notice stays unpinned and the bot says so once. `agents.<id>.status.enable = false` turns it off. A confined agent needs `sandbox.allow.status = true`. See [Status](docs/REFERENCE.md#status).

### Polls

An agent asks you to pick one of 2 to 6 options, as a poll in its chat:

```sh
herdr-matrix poll "Which release date?" "Monday" "Wednesday" "Next week"
```

You vote with one tap. Your first vote goes to the agent as a note, `Poll "<question>": <option>`, and starts its turn. The bot then ends the poll. A vote of anyone else does nothing. The bot keeps the poll over a restart, and closes it after 7 days. In the main chat, the question starts with the agent's name. The bot does not show the choices or approval prompts of an agent as polls. `agents.<id>.poll.enable = false` turns it off. A confined agent needs `sandbox.allow.poll = true`. See [Polls](docs/REFERENCE.md#polls).

### Owner seen

An agent can check whether you are around before it asks you something:

```sh
herdr-matrix owner seen
```

It prints, for the agent's own chat or else the main chat, each with a UTC time and how long ago, or `unknown`: your last message, reaction or vote, your read receipt and whether it is on or after the bot's newest message, your presence, and whether you type now. The bot takes all of it from its own sync. It keeps all but typing over a restart. Element X Android sends public read receipts and typing only while its "Share presence" setting is on. Off, it sends private receipts, which the bot never sees. It may send no presence at all. So those lines may stay `unknown` or go stale. See [Owner seen](docs/REFERENCE.md#owner-seen).

## More

- [`docs/REFERENCE.md`](docs/REFERENCE.md): the detailed rules of the chat, the settings, the command line, troubleshooting and limitations
- [`docs/SECURITY.md`](docs/SECURITY.md): who can command the bot, calls, the record of the turns, the chat gate and confined agents
- [`CHANGELOG.md`](CHANGELOG.md): the changes of each release
- [`AGENTS.md`](AGENTS.md): the checks, the layout and the conventions, for developers and coding agents
- [`nix/homeModules/herdr-matrix`](nix/homeModules/herdr-matrix/default.nix): every option

## License

GPL-3.0-or-later
