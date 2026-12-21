# Changelog

All notable changes to this project are in this file. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `herdr-matrix poll <question> <option>...`: an agent asks you a single choice of 2 to 6 options, as a poll in its chat. Your first vote goes to the agent as a note, `Poll "<question>": <option>`, and ends the poll; a vote of anyone else does nothing. The bot keeps the poll over a restart, and closes it after 7 days. The question has 300 characters at most, each option 100; an agent has 5 open polls at most. `agents.<id>.poll.enable`, on by default, turns it off; a confined agent needs `sandbox.allow.poll`, off by default. See [Polls](docs/REFERENCE.md#polls).
- `herdr-matrix status <text>...` and `status --clear`: an agent keeps one pinned notice in its chat that says what it does. The first status posts and pins it, beside the pins there; each next one edits it in place, which does not notify; `--clear` unpins and deletes it. The bot keeps it in its state over a restart, and posts a new one when you deleted it. Without the power level to pin, the notice stays unpinned and the chat says so once. 2000 characters at most. `agents.<id>.status.enable`, on by default, turns it off; a confined agent needs `sandbox.allow.status`, off by default. See [Status](docs/REFERENCE.md#status).
- `typingHold`, 20 s by default: while you type in a chat, what the agents post there waits, and comes in order when you stop or after `typingHold` from the first. A reply to a command, a choice and the messages in a call do not wait. The bot keeps what waits over a restart, and posts it then. Element X sends typing only with "Share presence" on; a voice recording sends none. `0` turns it off. See [Messages and answers](docs/REFERENCE.md#messages-and-answers).
- `herdr-matrix owner seen`: an agent reads when the bot last saw you in its chat, its own or else the main chat: your last message or reaction, your public read receipt and whether it is on or after the bot's newest message, your presence, and whether you type. Each line has a UTC time and how long ago, or `unknown`. The bot takes it from its own sync, keeps all but typing in its state, and writes a file per agent; a confined agent gets `HERDR_MATRIX_SEEN`. Element X Android sends public receipts and typing only with "Share presence" on, and may send no presence. See [Owner seen](docs/REFERENCE.md#owner-seen).
- `herdr-matrix wake at|every <when> <text>...`, `wake list` and `wake cancel <id>`: an agent sets prompts to itself for later, at the times of a systemd calendar expression. The bot keeps them in its state over a restart, and gives each as a prompt from the machine, `[Wake you set <time>] <text>`. A wake waits while its agent does not run, or the bot is down, and comes once when both run again, marked late; after 24 hours it comes all the same. Each agent has 50 wakes at most, a repeating one at most every 15 minutes, with 2000 characters at most. `agents.<id>.wakes.enable`, on by default, turns them off; a confined agent needs `sandbox.allow.wake`, off by default. The package runs its own `systemd-analyze`. See [Wakes](docs/REFERENCE.md#wakes).
- `herdr-matrix backfill`, and with the module the unit `herdr-matrix-backfill`, records again the voice messages of the main chat and the open own chats that the record lacks. It hears them with whisper again and writes `heard` lines at the time you sent them. It sends nothing. A second run writes nothing twice. See [Record of the turns](docs/REFERENCE.md#record-of-the-turns).
- A `heard` line of a voice message holds the id of its Matrix event as `message`.
- `agents.<id>.hooks`, off by default, gives a Claude Code agent the hooks `UserPromptSubmit`, `Stop` and `StopFailure` through `--settings`, at `!new`, `autostart` and in `herdr-matrix-agent-<id>`. Each runs `herdr-matrix hook`, which queues the begin or the end of the turn, with the last message, for the bot. It says nothing and exits 0, also when it fails. A confined agent gets its own queue of events, which the bot takes only for the pane that it started for the agent in this run. The `Stop` of the prompt that the bot typed ends a turn of the chat as soon as herdr reports the agent idle, with its `last_assistant_message` as the answer, without the wait for the transcript. Its `UserPromptSubmit` begins the turn of a prompt to an idle agent before the transcript shows the prompt. A turn without events begins and ends from the transcript, as before. See [Hooks of Claude Code](docs/REFERENCE.md#hooks-of-claude-code).
- Keyword mode: `!listen keyword` makes a call hear you only after the keyword of its agent, such as "Hey Nora", set by `agents.<id>.call.keyword`. Before the keyword, the call helper keeps 2 s of audio in memory and writes and sends nothing. While the call plays, the spotter hears nothing, and a wake up to 1.5 s after it sleeps again at once: talk over the call to stop it and pause the music, unheard, then say the keyword. A wake and a sleep tone mark the window, which closes after `call.followUp` (8 s) of quiet, or on "that's all". After an answer, the window opens again with a soft note; the windows after one keyword last 2 minutes together. A spoken "open microphone" needs the keyword in the same utterance, and is refused with the failure tone when the call played anything from 3 s before it to 0.5 s after, so the agent's voice cannot open it. `!listen open`, the default, hears all, as before. The spotter is sherpa-onnx with an Apache-2.0 English model, fetched at build time only while an agent has a keyword. The call helper links sherpa-onnx 1.12.38: with `call.enable`, evaluation fails on a nixpkgs with another version, also without a keyword. See [Keyword mode](docs/REFERENCE.md#keyword-mode).
- `herdr-matrix play <file> [caption]...` plays an audio file in your call, under the voice of the bot. Say "pause the music", "resume the music" and "stop the music" to control it; "stop" alone stops the agent and the music. A confined agent needs `allow.sendFiles`. With the module, the ffmpeg that converts the file runs in a sandbox without network. See [Music](docs/REFERENCE.md#music).

### Changed

- **Breaking:** a prompt from the machine, of `herdr-matrix prompt`, `prompts.<id>` or a wake, starts with a line of `[chat]` outside a call, as it starts with `[call]` in one. The guide tells the agent that you read its answer and questions in the chat, so the rules of the chat hold: one question with one choice at a time. A slash command has no first line. Migration: where a script or your own agent instructions read the text of such a prompt, read the lines after the first. A rule in your own instructions for unmarked prompts that reach the chat can go.
- The screen text above a choice stays in its code block, also when it holds backticks.
- **Breaking:** a confined agent with `allow.network` gets a network of its own through `pasta` (passt), not the host's. It no longer reaches the host's loopback addresses or abstract unix sockets, such as an X server. Name lookups go to pasta at `169.254.1.1`. `allow.ports` now works with `allow.network` too. Migration: for a service on the host's `127.0.0.1`, name its port in `allow.ports`, such as `ports."11434" = "127.0.0.1:11434"`.
- Each run of whisper on a voice message or an utterance of a call, a retry too, takes at most 20 s and twice the length of the audio, and all runs together never more than 2 minutes. A whisper server that does not answer fails a short recording in about 20 s, not after 2 minutes.
- The last message of a turn comes once, as a normal message that notifies. The bot no longer sends it again after it went out as progress, and no longer says `<name> is done; its answer is above.`. The newest message waits until the next message, the end of the turn, or a tool call after it, instead of 20 s. A pi agent's message shows when the next one comes. A turn that ends on a tool call after its last message ends with `Done.`; when the chat did not show that message, it comes as the answer.
- A call plays the first sentence of each answer as the voice makes it, about 250 ms sooner. The voice server has a second model of the same file, `phonon-stream`, which streams. The helper plays a wav that the bot still writes. A voice server without that model gives whole wavs, as before. In the `call turn` line, `voice=` shows the time to the first audio of a first sentence that streams.
- When the media server rates the connection of each of your devices in a call as lost, the call helper says so (`not_listening`, then `listening`). The call goes on, and the answers go to the chat too, as messages that notify. Once a call, the chat says `I may have lost you in the call. My answers come here too. Open the call screen, or check your connection.`
- The journal shows each change of the connection quality of your devices in a call: `call helper: {"event":"quality","participant":"<identity>","quality":"poor"}`.
- `transcribe.keepLoaded` keeps the whisper model loaded in the confined user service `herdr-matrix-hear`, so a call utterance or a voice message is heard without loading the model and the GPU first. It is on by default with `call.enable`. When the server is down, busy with another recording or answers with an error, `whisper-cli` hears, as before. When it times out, the recording fails. The `call turn` line shows no `load` for a run of the server.
- The voice server's socket is `$XDG_RUNTIME_DIR/herdr-matrix/speak/speak.sock`, in a directory of its own. The voice server no longer sees the sockets of `allow.ports`. The module sets the new path for the bot.

- **Breaking:** the prefix of a prompt, `[Matrix]` and its marks, or `[call]` for a prompt from the machine, is the whole first line. Your text starts on the next line, so it cannot add a mark of the bot. Migration: where your own agent instructions or scripts read the text after `[Matrix] `, read the lines after the first.
- After your words over the call dropped an answer of an agent, your next prompt to that agent tells it where: `[cut: heard up to "<sentence>"]`, or `[cut: heard nothing]`. The guide tells the agent to answer from the part that you heard.
- `call.echoCoupling` (−15 dB by default) sets how loud the call helper takes the echo of the bot to be. Tune it from the `call hushed` journal line.
- Speech well over the echo stops the bot faster: after `call.hush` (0.25 s by default, at most 0.6 s) at 10 dB over the echo gate, after 0.6 s just over it. Once the bot plays lowered, the gate of what it plays now counts. The `call hushed` line shows it as `now`, and the `margin`.
- When you speak over the bot in a call for more than 0.6 s, the call helper stops the answer at once: it does not wait for the bot or whisper. Your words no longer decide; shorter speech only lowers the volume until it ends. The echo of the bot through your speaker does not count. A short key or command, such as "stop", stops the answer too. When what you said has no words, only shows that you listen, or is the bot's own voice, the bot says the answer again from where it stopped. Else the rest of the answer, and of its turn, goes to the chat quietly. The helper protocol has a `hushed` line, and no Resume line.
- **Breaking:** `[voice]` marks a prompt whose words are a transcript: a voice message, `[Matrix] [voice]`, or what you say in a call, `[Matrix] [voice] [call]`. `[spoken]` and `[call]` say how the answer goes, so a typed message in a call stays `[Matrix] [call]`. Migration: where your own agent instructions treat transcribed words, name `[voice]`. A voice message with `!speak on` or `!speak voice` was `[Matrix] [spoken] <text>`, and is now `[Matrix] [voice] [spoken]` with the text on the next line: where a rule matches the start `[Matrix] [spoken]`, match `[spoken]` anywhere on the first line.
- **Breaking:** a prompt that a call answers starts with `[Matrix] [call]`, or `[call]` from the machine, not `[spoken]`. `[spoken]` marks only an answer that comes as a voice message. Migration: where your own agent instructions name `[spoken]` for calls, name `[call]`.
- An agent session started before the upgrade keeps the old guide until it restarts: it does not know `[call]`.
- **Breaking:** the mark before your messages is `[Matrix]`, not `[Element]`. Migration: rename it in your agents' instructions.
- **Breaking:** an agent gets your reactions (as feedback) and your edits (as corrections), and each starts a turn. Migration: an agent answers `NOOP` when a note asks for nothing. The guide says so.
- **Breaking:** a message in a thread goes to the agent of the thread, not to the attached agent. Migration: write in the main timeline to reach the attached agent.
- **Breaking:** a 👍 answers only a choice with numbered options, and it picks the first one. Migration: tap a number, or write the key.
- **Breaking:** the text of a voice message shows only after `!transcript on`. A key or a command that it became still shows. Migration: send `!transcript on`.
- **Breaking:** only a voice message is transcribed. Other audio is a file. Migration: send speech as a voice message.
- **Breaking:** `new` and `auto` are not spoken commands, and spoken `attach` takes one word at most. Migration: write `!new`.
- **Breaking:** `!exit now` works only after `!exit` for the same agent. Migration: send `!exit`, then `!exit now` within 2 minutes.
- **Breaking:** an own chat ends when another user joins it. Migration: `!chat <name>` opens a new own chat.
- **Breaking:** `herdr-matrix` refuses unknown arguments. Migration: run it with the arguments of `herdr-matrix help`.
- **Breaking:** evaluation refuses an `owner` that is not `@local:server`. It refuses a `homeserver` that is not `https://` (or `http://` on the same machine), or that holds a user. Migration: set the full user id and the `https://` URL of the homeserver.
- **Breaking:** `spawnAvatar` and `spawnPrefix` are now `ownChat.avatar` and `ownChat.prefix`. Migration: rename them.
- **Breaking:** the bot reads `HERDR_MATRIX_OWN_CHAT_AVATAR` and `HERDR_MATRIX_OWN_CHAT_PREFIX`, not `HERDR_MATRIX_SPAWN_AVATAR` and `HERDR_MATRIX_SPAWN_PREFIX`. Migration: the module sets them. Without the module, rename them.
- **Breaking:** `agents.<id>.name` is now `agents.<id>.displayName`. Migration: rename it.
- **Breaking:** evaluation refuses a confined agent's `cwd` or `allow.readPaths` in or above `~/.cache/herdr-matrix` or `~/.local/state/herdr-matrix`. Migration: move the folder out of them.
- **Breaking:** the record holds every turn, typed and from the machine too, in `~/.local/state/herdr-matrix/record`, not `spoken`. Migration: `mv ~/.local/state/herdr-matrix/spoken ~/.local/state/herdr-matrix/record`.
- **Breaking:** `transcribe.enable` turns transcription on, not `transcribe.model`. Migration: add `transcribe.enable = true`; drop `transcribe.model`, `transcribe.vad` and a `transcribe.package` that only adds Vulkan, when they match the defaults.
- `transcribe.model` is whisper large-v3-turbo (q5_0) by default, and `transcribe.vad` is Silero v6.2.0 by default.
- `transcribe.gpuDevice` selects the Vulkan build of whisper.cpp, unless you set `transcribe.package`.
- `transcribe.gpu` is now `transcribe.gpuDevice`. The old name still works, with a warning.
- `call.serviceUrl` is now `call.livekitServiceUrl`, the name of the field in Matrix. The old name still works, with a warning.
- The bot speaks as "I", and says a failure as `Could not <verb>: <error>`.
- The answer to a command is a quiet notice, also a list to pick from and an error. `<name> is ready.` notifies when no message waits for the agent.
- Files from the chat go to `~/.cache/herdr-matrix`, and are kept 30 days.
- A model download does not restart the bot: the bot looks for a model each time it uses one.

### Removed

- **Breaking:** `!dm` and `!spawn`. Each answers with the command to use. Migration: use `!chat`.
- **Breaking:** `!close`, `!kill` and `!auto`: each named the opposite of what it did. Each answers with the command to use. Migration: use `!exit`, `!leave` and `!here`.

### Added

- A pause of more than 3 s in what you say shows its length to the agent, as `[… 12 s]`. The guide tells the agent that what follows can be a new thought. Square brackets in what whisper hears become round brackets, such as `(MUSIC)`, so only the marks of the bot use square brackets.
- The `heard` line of the record of a call or a voice message holds the times of the words, as `words`, and the pauses of more than 0.5 s between them, as `pauses`.
- The join notice of a call that the bot speaks in says to check the audio output when you hear nothing.
- The `call turn:` line shows whisper's load time of each run, as `load`.
- The `call turn:` line times what you hear: `sound` to the first sentence of the turn sent to the helper, `answer` to the first of the answer, and `total` from your last word to `sound`. The journal fields `hear`, `progress` and `play` are replaced by `sound`, `answer` and `total`.
- The journal logs the stages of a tick that has a stage of more than 500 ms, as `slow tick:`.
- The guide asks an agent in a call to start the turn with one short sentence that names its first step.
- A call says the first progress message of a turn that you start there, as soon as a tool call follows it.
- **pi** beside Claude Code. `agents.<id>.kind` sets what `!new` starts.
- **OpenCode** beside Claude Code and pi: `kind = "opencode"`. The bot reads its answers from OpenCode's database. See [Agent kinds](docs/REFERENCE.md#agent-kinds) for what works.
- **Agent settings** in `agents.<id>`: display name, avatar, own chat (on by default), `autostart`, and scheduled `prompts`.
- **Confined agents**: `agents.<id>.sandbox` runs an agent in bubblewrap, with only its folder, its state and what `allow` grants. See [SECURITY.md](docs/SECURITY.md).
- **Chat gate**: `programs.herdr.matrix.gate` and `herdr-matrix chats`. Agents read and send in your bridged chats, and only the gate holds your token.
- **Commands for agents**:
  - `herdr-matrix send` posts a file.
  - `herdr-matrix react` puts an emoji on your message.
  - `herdr-matrix prompt` queues a prompt.
  - `herdr-matrix guide` prints the agent guide, [guide.md](docs/guide.md). A confined agent gets the guide as its instructions.
- **Choices** come as numbered lists. Tap a number, or write a key such as `yes`, `2` or `esc`.
- **Your reactions, edits and deletions** reach the agent that got the message.
- **Threads and replies**: an answer comes in the thread of your message, and a reply carries a short quote of its message.
- **Files**: galleries and several files go as one prompt, and videos go too. The size limit is the homeserver's.
- **Voice**:
  - `transcribe.vocabularyFile` for names.
  - `transcribe.gpuDevice` for a GPU.
  - `transcribe.vad` keeps silence and noise out.
  - Pauses show as `…`, and unsure words as `[word?]`. `transcribe.markUnsure = false` turns the marks off.
  - `!transcript on` shows the text.
- **Spoken answers**: `speak.enable`, Gradium Phonon on audio.cpp. `!speak voice` or `!speak on` turns them on. They are off by default. The first failure posts a quiet notice. A voice server that does not answer is left alone for a while, and holds up no answer.
- **Calls** (experimental): `call.enable` and `call.livekitServiceUrl`. Call the bot in the main chat or an own chat, talk to the agent, and hear the answer. See [Set up calls](README.md#set-up-calls) and [Calls](docs/REFERENCE.md#calls).
  - Your turn ends after a pause: `call.silence` (1.5 s), or `call.unfinishedSilence` (3 s) when what you said ends with no full stop. A key alone goes at once while a choice is open.
  - The call says the answer to each prompt to the agent of its chat: spoken, typed, a voice message, or from the machine at a quiet moment. A turn or a choice under way at the join is said too.
  - The bot greets you with the name of the agent. A cue marks a prompt that reached the agent, a tone each line of the bot, and a failure tone a failure.
  - Speech over an answer lowers it. More than two words, a key or a command drop it. Fillers such as "mm-hm" go to no agent.
  - A choice is read out. A permission prompt needs a tap or a typed answer in the chat; "cancel" works.
  - `!transcript` decides what the chat shows of a spoken turn. The chat shows an answer that the call did not say whole.
  - The bot tries a failed join again, starts a new helper once, and says in the chat why it leaves. It hangs up its calls when it stops, and after a restart it joins your call again.
  - The journal times each stage of a call turn.
  - Evaluation fails without `call.livekitServiceUrl`, `transcribe.enable` or `transcribe.vad`, and warns without `speak.enable`.
- **Record of the turns** (`record.enable`, off by default): JSON lines of each turn through the bot, typed, spoken or from the machine, and of its answer, in `~/.local/state/herdr-matrix/record`. `record.keepDays` removes old lines. No confined agent can read it. See [SECURITY.md](docs/SECURITY.md#record-of-the-turns).
- **`[Matrix] [spoken]`** starts a prompt whose answer is spoken, and `[spoken]` a prompt from the machine during a call. The guide says how to write for the ear.
- **Silent turns**: a last message of `NOOP` posts nothing.
- **Small things**:
  - `!help`, numbered `!agents`, and hints for mistyped commands. A hint names only a command that works in that chat and is set up.
  - `!away on` and `!away off`.
  - `!agents` and `!help` show the modes in one line. `!agents` works in an own chat.
  - `!help` lists only the commands that are set up, and says how to call when calls are.
  - `!new` numbers the folders it lists, and `!new 2` starts an agent in the second.
  - A permission prompt shows its command before its options. Spoken "number two" or "option two" picks option 2, and "escape" cancels any choice in a call.
  - `herdr-matrix help`.
  - `tokenFile` and `workspace`.
  - The chat name shows the attached agent, as `herdr → repo`, and away.
  - Clear evaluation errors.

### Fixed

- In a call, the bot acts on what the call helper writes within about 100 ms, whatever the sync wait of the homeserver. The syncs run on threads of their own, one for the bot and one for each own chat. Before, a homeserver that holds each sync for 5 s, such as tuwunel, held up the call by 10 s.
- In a call, the voice makes the sentences of an answer on a thread of its own. The bot acts on what you say while the voice works, and gives each sentence to the call as soon as it is made.
- In a call, whisper hears your utterances on a thread of its own, one at a time and in order. The bot acts on the call while whisper works.
- The check that the voice server is ready asks `GET /health`, so the server no longer logs `failed to send error response`.
- In a call, the answer of a turn comes up to 0.4 s sooner: while the call waits for it, the bot polls herdr every 0.1 s, not every 0.5 s.
- The `sure` time of the `call turn` line starts at a stop after the agent took the prompt. Before, herdr's status right after the prompt made `sure` as long as `end`.
- A prompt that Claude Code takes in while it works starts a turn of its own: a call says its answer.
- A call does not say the answer of a turn that the bot did not deliver, such as a prompt typed at the desk: it goes to the chat as without a call.
- The last message of a turn is not lost when you write during the turn, or right after you answer a choice.
- The answer to a message that you write during a turn is not lost when that turn then waits on a choice.
- A restart right after the last message of a turn does not post or speak it again.
- The bot reads the answers of a Claude Code agent from `CLAUDE_CONFIG_DIR` when the bot's environment sets it.
- No message is lost when many come between two syncs.
- Keys work in slash-command dialogs such as `/fast`.
- Italics, nested lists and code spans show correctly.
- A failure of herdr or of the homeserver does not slow or stall the bot, and the bot retries failed steps, also after a rate limit (429).
- A failed model download is tried again, also after a failure of DNS or of the connection.

### Security

- A link whose text is not its address shows its host.
- ffmpeg opens local files only.
- A transcript that starts with `!` or `/` runs no command and no slash command. Commands come only from the spoken words.
- The module runs the call helper in a bubblewrap sandbox: the network, the Nix store, what TLS reads, and the directory of the calls.
- ffmpeg and whisper-cli hear a private copy of each recording, so a symlink in the call directory leads them nowhere.
- ffmpeg, whisper-cli and sqlite3 get no token from the bot's environment.
- The voice server runs without network, home or devices other than the GPU, on a read-only file system.
- The bot sends an OpenID token only to `call.livekitServiceUrl`, and follows no redirect. The token of the media server goes only over `wss://`, or to this host.
- In a call, the helper hears only you, and only you can receive the audio of the bot.
- The bot drops its own voice heard back in a call, and refuses a spoken `attach` while the call plays.
- The bot copies a recording of 64 MiB at most.

## [0.1.0]

### Added

- A Matrix chat attached to one herdr agent at a time: prompts, pictures, files and answers to its choices go to it, and its answers come back as it works.
- Away notices: after `!away`, every agent that stops or waits on a choice posts in the chat, until `!here`.
- An agent's own chat (`!dm`), with an appservice user of its own.
- Voice messages, transcribed by whisper.cpp.
- The Home Manager module `programs.herdr.matrix`, and the user service `herdr-matrix-models` that downloads the whisper model.
