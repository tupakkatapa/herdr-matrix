# Changelog

All notable changes to this project are in this file. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- **pi** beside Claude Code. `agents.<id>.kind` sets what `!new` starts.
- **OpenCode** beside Claude Code and pi: `kind = "opencode"`. The bot reads its answers from OpenCode's database; see [Agent kinds](docs/REFERENCE.md#agent-kinds) for what works.
- **Agent settings** in `agents.<id>`: name, avatar, own chat (on by default), `autostart`, and scheduled `prompts`.
- **Confined agents**: `agents.<id>.sandbox` runs an agent in bubblewrap, with only its folder, its state and what `allow` grants. See [SECURITY.md](docs/SECURITY.md).
- **Chat gate**: `programs.herdr.matrix.gate` and `herdr-matrix chats`. Agents read and send in your bridged chats, and only the gate holds your token.
- **Commands for agents**:
  - `herdr-matrix send` posts a file.
  - `herdr-matrix react` puts an emoji on your message.
  - `herdr-matrix prompt` queues a prompt.
  - `herdr-matrix guide` prints the agent guide, [guide.md](docs/guide.md). A confined agent gets the guide as its instructions.
- **Choices** come as numbered lists. Tap a number, or type a key such as `yes`, `2` or `esc`.
- **Your reactions, edits and deletions** reach the agent that got the message.
- **Threads and replies**: an answer comes in the thread of your message, and a reply carries a short quote of its message.
- **Files**: galleries and several files go as one prompt, and videos go too. The size limit is the homeserver's.
- **Voice**:
  - `transcribe.vocabularyFile` for names.
  - `transcribe.gpu` for a GPU.
  - `transcribe.vad` keeps silence and noise out.
  - Pauses show as `…`, and unsure words as `[word?]`.
  - `!transcript on` shows the text.
- **Spoken answers**: `speak.enable`, Gradium Phonon on audio.cpp. `!speak voice` or `!speak on` turns them on; they are off by default.
- **Calls** (experimental): `call.enable` and `call.serviceUrl`. Call the bot, talk to the agent, and hear the answer. Evaluation fails without `call.serviceUrl` or `transcribe.model`, and warns without `speak.enable`.
- **`[Matrix] [spoken]`** starts a prompt whose answer is spoken. The guide says how to write for the ear.
- **Silent turns**: a last message of `NOOP` posts nothing.
- **Small things**:
  - `!help`, numbered `!agents`, and hints for mistyped commands.
  - `!away on` and `!away off`.
  - `!agents` and `!help` show the modes in one line. `!agents` works in an own chat.
  - `!help` lists only the commands that are set up, and says how to call when calls are.
  - `!new` numbers the folders it lists, and `!new 2` starts an agent in the second.
  - A permission prompt shows its command before its options. Spoken "number two" or "option two" picks option 2, and "escape" cancels any choice in a call.
  - `herdr-matrix help`.
  - `tokenFile` and `workspace`.
  - Away shows in the chat name.
  - Clear evaluation errors.

### Changed

- **Breaking:** the mark before your messages is `[Matrix]`, not `[Element]`. Migration: rename it in your agents' instructions.
- **Breaking:** an agent now gets your reactions (as feedback) and your edits (as corrections), and each starts a turn. Migration: an agent answers `NOOP` when a note asks for nothing. The guide says so.
- **Breaking:** a 👍 answers only a choice with numbered options, and it picks the first one.
- **Breaking:** the text of a voice message no longer shows; a key or a command it became still does. Migration: send `!transcript on`.
- **Breaking:** `!exit now` works only after `!exit` for the same agent.
- **Breaking:** only a voice message is transcribed. Other audio is a file.
- **Breaking:** spoken `new` and `attach` take one word at most, and `auto` is not a spoken command.
- **Breaking:** an own chat ends when another user joins it.
- **Breaking:** `herdr-matrix` refuses unknown arguments. Evaluation refuses an `owner` that is not `@local:server`, and a `homeserver` that is not `https://` (or `http://` on the same machine).
- A voice message reaches the agent with unsure words marked `[word?]`. `transcribe.markUnsure = false` turns this off.
- A message in a thread goes to the agent of the thread, not to the attached agent.
- The chat name shows the attached agent as `herdr → repo`.
- **Breaking:** `!dm` and `!spawn` are now `!chat`. Migration: use `!chat`.
- **Breaking:** `!close`, `!kill` and `!auto` are gone: each named the opposite of what it did. Each answers with the command to use. Migration: use `!exit`, `!leave` and `!here`.
- A hint for a mistyped command names a command, never another name of one.
- The bot speaks as "I", and says a failure as `Could not <verb>: <error>`. A failure to join a call names the option to set.
- The answer to a command is a quiet notice. `<name> is ready.` notifies when no message waits for the agent.
- A call says at the join what works, and says "Done." for a turn without text. A long answer that went out already is spoken too.
- The first failure of a spoken answer posts a quiet notice. `!speak on` says when the voice is not ready.
- **Breaking:** `spawnAvatar` and `spawnPrefix` are now `ownChat.avatar` and `ownChat.prefix`. The old names are gone. Migration: rename them.
- **Breaking:** the bot reads `HERDR_MATRIX_OWN_CHAT_AVATAR` and `HERDR_MATRIX_OWN_CHAT_PREFIX`, not `HERDR_MATRIX_SPAWN_AVATAR` and `HERDR_MATRIX_SPAWN_PREFIX`. Migration: the module sets them; without it, rename them.
- Files from the chat go to `~/.cache/herdr-matrix`, and are kept 30 days.
- The last message of a turn comes within about 1 s.
- The README is short. Details are in [REFERENCE.md](docs/REFERENCE.md), and the trust model is in [SECURITY.md](docs/SECURITY.md).

### Fixed

- The last message of a turn is not lost when you write during the turn, or right after you answer a choice.
- No message is lost when many come between two syncs.
- Keys work in slash-command dialogs such as `/fast`.
- Italics, nested lists and code spans show correctly.
- A failure of herdr or of the homeserver no longer slows or stalls the bot, and the bot retries failed steps.

### Security

- A link whose text is not its address shows its host.
- ffmpeg opens local files only.

## [0.1.0]

### Added

- A Matrix chat attached to one herdr agent at a time: prompts, pictures, files and answers to its choices go to it, and its answers come back as it works.
- Away notices: after `!away`, every agent that stops or waits on a choice posts in the chat, until `!here`.
- An agent's own chat (`!dm`), with an appservice user of its own.
- Voice messages, transcribed by whisper.cpp.
- The Home Manager module `programs.herdr.matrix`, and the user service `herdr-matrix-models` that downloads the whisper model.
