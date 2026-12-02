# herdr-matrix

> [!WARNING]
> 100% vibecoded. Use at your own risk.

A Matrix chat with the coding agents that [herdr](https://github.com/ogulcancelik/herdr) runs on one machine, for when you are away from the desk.

## Features

- **One chat, one agent at a time**: what you write goes to the attached agent, and what it says comes back as it works
- **Away notices**: after `!away`, every agent that stops or waits on a choice posts in the chat
- **Choices**: questions and permission prompts come as numbered lists; tap a number to answer
- **Files and voice**: pictures and files go to the agent; voice messages are transcribed and count as written, once you set [`transcribe.model`](docs/REFERENCE.md#voice-model), and `!transcript on` shows their text; pauses show as `…`, words that whisper is unsure of as `[word?]`, a [vocabulary file](docs/REFERENCE.md#voice-model) helps with names, and a [VAD model](docs/REFERENCE.md#voice-model) keeps silence and noise from becoming text; with [`speak.enable`](docs/REFERENCE.md#spoken-answers), `!speak voice` makes the answer to a voice message come as a voice message too, and `!speak on` every answer
- **Calls** (experimental): call the bot in a chat, talk to the agent and hear its answer; a permission prompt still needs a tap or a typed answer; see [Calls](docs/REFERENCE.md#calls)
- **Replies, threads, edits and deletions**: a reply goes to the agent of its message; a message in a thread gets its answer in that thread; an edit or a deletion of your message reaches the agent that got it
- **Files from the agent**: `herdr-matrix send` posts a file in the agent's chat
- **Reactions**: in both directions; `herdr-matrix react` is the agent's side
- **Own chats**: an agent can have a direct chat of its own, as a user named after the agent
- **Silent turns**: an agent that answers `NOOP` posts nothing, so a routine check can stay quiet
- **Prompts from the machine**: `herdr-matrix prompt` prompts an agent, for example on a schedule
- **Settings per agent**: the name, picture, own chat and start of the agent that works in a folder
- **Chats for the agents**: agents read, search and send in your bridged chats, through a gate that alone holds your token; see [SECURITY.md](docs/SECURITY.md#chats-for-the-agents)
- **Confined agents**: an agent in a bubblewrap sandbox gets only what you grant; see [SECURITY.md](docs/SECURITY.md#confined-agents)
- **Agent kinds**: Claude Code, pi and OpenCode, as the table below shows; the screen of each other agent that herdr knows
- **Agent guide**: `herdr-matrix guide` tells an agent how the chat works

What works per kind. `Untested` means that no test and no real run showed it yet; see [Agent kinds](docs/REFERENCE.md#agent-kinds).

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

- An agent is a coding agent, such as Claude Code, pi or OpenCode, that runs in a pane of herdr. The bot runs beside herdr as your user, and talks with one Matrix user only: you, the `owner`.
- The main chat is attached to one agent at a time. What you write goes to that agent. When only one agent runs, it counts as attached.
- The name of the main chat shows the agent that `!attach` or `!new` attached, as `herdr → repo`. With no agent attached, it is `herdr` alone, also when only one agent runs. The name follows the agent when herdr renames it, and goes back to `herdr` when the agent ends or `!exit` closes it.
- An agent with settings in `agents.<id>` gets a chat of its own when the bot starts it. `!chat <name>` gives any other agent a chat of its own, fixed to that agent. See [Own chats](docs/REFERENCE.md#own-chats).
- A reply to a message of an agent goes to that agent, without switching.
- `!away` and `!here` switch the notices of all agents; see [Away](docs/REFERENCE.md#away).
- A question of the agent comes as a numbered list. Tap a number, or write your answer. A permission prompt or another choice on the screen comes as a numbered list too, after the lines above it (the command and its description). Tap a number, or write `y`, `n` or `esc`. See [Choices](docs/REFERENCE.md#choices).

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

4. **Enable the module.** Add the flake input. Pass `inputs` to Home Manager (`extraSpecialArgs = { inherit inputs; };`). Import the Home Manager module of herdr beside this one.

   ```nix
   {
     inputs.herdr-matrix.url = "github:tupakkatapa/herdr-matrix";
   }
   ```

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
| `!transcript [on\|off]` | Show the text of each voice message, or only of keys and commands |
| `!help` | This text |

- `!exit` asks first. `!exit now` works for that agent for 2 minutes. For another agent, or later, it asks again.
- `!last`, `!screen`, `!stop` and `!exit` act on the agent of the message you reply to, else on the attached one.
- `!attach`, `!chat` and `!leave` take a name (part of it is enough), a number from the last list the bot showed, or the message you reply to. With none of these, the bot lists the agents.
- A number that is not in the last list, as in `!attach 2`, answers `No agent 2 in the last list.` and shows the list.
- `!agents` numbers the agents, marks the attached one with `>` and an agent with its own chat with `(own chat)`.
- `!agents` and `!help` show the modes in one line, such as `Away off · speak voice · transcript off`.
- `!screen` shows 20 lines unless you give `n`. `!stop` works while the agent works.
- `!speak` works, and `!help` lists it, once [`speak.enable`](docs/REFERENCE.md#spoken-answers) is set. `!speak` alone says which answers are spoken.
- `!transcript` works, and `!help` lists it, once [`transcribe.model`](docs/REFERENCE.md#voice-model) is set. `!transcript` alone says whether the text shows.
- Small slips are understood: `!stop.`, `! stop` and `!Stop` all work. For an unknown command, the bot names the nearest one.
- Other names of the commands work too; see [Also understood](docs/REFERENCE.md#also-understood).

## For the agent

[`docs/guide.md`](docs/guide.md) tells an agent how the chat works: what `[Matrix]` means, how to answer and to ask in the chat, the notes of the bot, and the commands `herdr-matrix send`, `react`, `chats` and `guide`.
`herdr-matrix guide` prints it.
To give it to an agent, see [Agent guide](docs/REFERENCE.md#agent-guide).

## More

- [`docs/REFERENCE.md`](docs/REFERENCE.md): the detailed rules of the chat, the settings, the command line, troubleshooting and limitations
- [`docs/SECURITY.md`](docs/SECURITY.md): who can command the bot, the chat gate and confined agents
- [`docs/guide.md`](docs/guide.md): the agent guide
- [`CHANGELOG.md`](CHANGELOG.md): the changes of each release
- [`AGENTS.md`](AGENTS.md): the checks, the layout and the conventions, for developers and coding agents
- [`nix/homeModules/herdr-matrix`](nix/homeModules/herdr-matrix/default.nix): every option

## License

GPL-3.0-or-later
