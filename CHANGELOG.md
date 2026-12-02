# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Spoken answers: the option `speak.enable`. Gradium Phonon speaks on audio.cpp, in the user service `herdr-matrix-speak`, on the first Vulkan GPU, else on the CPU. `herdr-matrix-models` downloads the model and the voice, `speak.model` and `speak.voice`; the default voice is Harper, and another file of `gradium/phonon-voices` changes it. After `!speak voice`, the last message of a turn that a voice message started also comes as a voice message, after the text; by default no answer is spoken. It leaves out code blocks and bare addresses, says a colon before a space as a full stop, and stops at a sentence end after about 1500 characters. The options `speak.package` and `speak.threads` set the audio.cpp build and its CPU threads. `!speak on` speaks the last message of each turn you start from a chat, and `!speak off`, the default, none; the choice stays after a restart.
- Calls, experimental: the options `call.enable`, `call.package` and `call.serviceUrl`. The bot joins a call that the owner starts in the main chat or an own chat, starts the helper with a token of the media server, and leaves when the owner hangs up. The helper, `herdr-matrix-call` and the default of `call.package`, hears only the owner. whisper hears each utterance, and the bot acts on it as on a voice message, after the quiet notice `🗣️ <text>`; a cue plays when the agent gets the prompt. The last message of the turn comes as text, then the bot says it in the call a sentence at a time, whatever `!speak` says. Speech over the bot stops it. The bot reads out a choice: a question of the agent takes a spoken number or option, a permission prompt only an answer in the chat.
- A prompt whose answer is spoken starts with `[Matrix] [spoken]`: in a call, and in the chat after `!speak`. The agent guide says how to write that answer for the ear.
- `!transcript on` shows the text of each voice message as a quiet reply to it; `!transcript off` goes back to the default. The choice is for all chats, and stays after a restart. `!transcript` alone says the current choice.
- The option `transcribe.vocabularyFile`: a file with words that the voice messages hold, one word or phrase a line, for example names. whisper gets the words that fit in about 600 characters. The bot reads the file at each voice message; when it cannot, it logs why and transcribes without the words.
- The options `transcribe.package` and `transcribe.gpu`: whisper.cpp hears voice messages on a GPU. A run that fails on the GPU runs again on the CPU.
- Unsure words: a word of a voice message or a call that whisper is unsure of shows as `[word?]`, and the agent guide says to check it. The option `transcribe.markUnsure`, on by default, turns the marks off.
- The option `transcribe.vad`: a Silero VAD model, which `herdr-matrix-models` downloads. whisper then hears only speech: silence and noise give no invented text, and a stretch without speech is left out. While it downloads, voice messages are heard without it.
- A pause of 1 s or more in a voice message shows as `…` in the text, for the 8 longest pauses. whisper hears each stretch of speech on its own, so a word said twice across a pause stays twice.
- Tap answers: a choice with a numbered list gets the reactions 1️⃣ to 9️⃣ from the sender of its message. A tap on one picks that option. The bot removes the numbers when the choice ends, also after a key or an answer from the chat; a tap after it says `That choice is no longer open. Nothing was sent.` For a choice in several messages, a reaction on an earlier message counts as on the last.
- The message that shows a choice mentions the owner (`m.mentions`), so the client marks it.
- Silent turns: a turn whose last message is `NOOP` posts nothing, also as an away notice.
- The agent guide, `guide.md`: how the chat works, written to the agent. `herdr-matrix guide` prints it, and the read-only option `guide` is its path in the package. The option `agents.<id>.sandbox.guide`, on by default, binds it read-only as the instructions of a confined agent: `CLAUDE.md` for Claude Code, `AGENTS.md` for pi, unless `sandbox.files` or the state directory holds an instruction file of the agent's kind.
- `herdr-matrix prompt <agent> <text>`: queues a prompt that the running bot hands to the agent; the last message of its turn posts in the agent's own chat, else in the main chat.
- The option `agents.<id>`: for the agent working in `cwd`, the `displayName` (the display name of its own chat user), `prefix` and `avatar`, and `prompts.<name>`, a prompt on a systemd calendar schedule (`herdr-matrix prompt --cwd <dir> <text>`).
- The option `ownChat.prefix`: off, the user of an agent's own chat has the agent's name alone. The name follows the agent when it changes.
- `herdr-matrix send <file> [caption]...`: in an agent's pane, posts a file in the agent's own chat, else in the main chat. Pictures show inline, audio and video as players. The package is in `home.packages`.
- Videos from the owner reach the agent as files.
- The chat gate: the option `programs.herdr.matrix.gate` (`enable`, `tokenFile`, `bridges`, `bot`), run by the NixOS module `nixosModules.default`, and `herdr-matrix chats rooms|read|search|send`, with which agents read, search and send in the owner's bridged chats. Only the gate, under its own system user, reads the owner's token; it refuses every room of the bot.
- Confined agents: the option `agents.<id>.sandbox` (`enable`, `program`, `environment`, and `allow.readPaths`, `allow.network`, `allow.chats.read`, `allow.chats.send`, `allow.chats.rooms`, `allow.sendFiles`) makes the command `herdr-matrix-agent-<id>`, which runs the agent in a bubblewrap sandbox with only its folder, its own state directory and what `allow` grants. Each grant is a path of its own: a gate socket per agent with its commands and rooms, and a queue of `herdr-matrix send` that names the agent. `!new` starts a confined agent through its command.
- pi beside Claude Code: the bot takes each agent's kind from herdr and posts pi's answers from its session files, also from a confined agent. The option `agents.<id>.kind` (`"claude"` or `"pi"`) sets what `!new` starts and the default of `sandbox.program`; a confined pi agent keeps its state in `agents/<id>/pi`, as `PI_CODING_AGENT_DIR`. A confined agent gets `HERDR_AGENT=<kind>`, so herdr knows it. An agent of another kind posts its screen.
- The option `agents.<id>.sandbox.files`: files in a confined agent's state directory, for example pi's `models.json`, bound read-only at each start.
- The option `agents.<id>.sandbox.allow.ports`: for a confined agent without a network, `127.0.0.1:<port>` in the sandbox reaches a `host:port` outside, through a user socket `herdr-matrix-port-<id>-<port>` and `systemd-socket-proxyd`.
- The option `tokenFile`: the file with the appservice token, passed to the bot as a systemd credential. Set it or `environmentFile`, not both.
- The option `workspace`: the folder whose folders `!new` lists and starts agents in. The default is `~/Workspace`.
- The option `ownChat.avatar`: the picture of the user of an agent's own chat.
- The option `agents.<id>.chat`: the bot opens the agent's own chat when it starts the agent (`!new`, `autostart`). After `!leave`, the chat stays closed until `!chat`.
- The option `agents.<id>.autostart`: the bot starts the agent once when it comes up and the agent is not running, as `!new` does.
- Evaluation checks with a message that names the option and the fix: herdr's module missing or disabled, `homeserver`, `owner`, `tokenFile` and `environmentFile`, `cwd`, unit names, and the settings of a confined agent (`sandbox.files` keys, `allow.ports`, `allow.chats`). Two agents with one `cwd`, and a confined agent with no network and no `allow.ports`, give a warning.
- `!new` and a start through `autostart` follow the pane until the agent is ready. The bot says `<name> is ready.` quietly when the agent is idle, after its first choice if it starts on one, and says when the pane stops while it starts.
- With no agent attached, the bot keeps what you send, files and texts together as one bundle, for 2 minutes after the last item. It lists the agents once, answers later items quietly with `Kept with the rest; !attach an agent and I send it.`, and sends the bundle after `!attach` or when a `!new` agent is ready. When an agent started with `!new` still waits on a choice after the 2 minutes, the bot says `**<name>** still waits on a choice; your message was not sent.`
- Away is shown: the name of the main chat ends in `· away`, and `!agents` starts with `Agents (away is on):`.
- `!agents` numbers the agents, and `!attach`, `!chat` and `!leave` take the number from the last list. A number that is not in it answers `No agent 2 in the last list.` and shows the list. A reply to a message of an agent names it for these commands.
- The bot says when the attached agent ends, and detaches. A message to it meanwhile is not sent, and the bot says so.
- A turn that ends without text says `Done.`, except a turn that came from `herdr-matrix prompt`, which posts nothing. A long last answer that already went out as progress is pointed to, not posted twice.
- A choice on the screen takes typed `yes`, `no`, `one` to `nine`, `enter` and `cancel` as keys; capitals, spaces and a closing punctuation mark do not matter.
- An unknown command gets the nearest command as a hint. Slips such as `!stop.`, `! stop` and `!Stop` work.
- `!help`, the first message of the main chat and the first message of an own chat list the commands that work there.
- `herdr-matrix help` and `herdr-matrix --help` print the usage with a line on each command. After `send`, `prompt`, `react` and `guide`, only `-h` and `--help` print it; `herdr-matrix send help` posts a file named `help`. `chats --help` prints the usage of `chats`.
- A reply carries the start of the message it replies to, 5 lines and 500 characters at most, quoted as data, when the agent has that message: a message of that agent, or one of the owner's that it got. Control characters are left out. A command, a slash command, a key, an answer to a choice and a file go without it.
- Deletions: the bot drops a deleted message that it still holds, a kept message or a file that waits for more, and says so. The agent that got the message is told; after a restart, without the text.
- The state keeps which agent got each of the owner's last 200 messages (`delivered`), so that a correction or a deletion reaches only that agent, also after a restart.
- The journal shows a correction, a deletion and a reaction note as one line each (`correction`, `deletion`, `reacted`), and why a note did not reach its agent.
- `herdr-matrix react <emoji> [--to <words>]` and `herdr-matrix react --clear`: in an agent's pane, put an emoji on the owner's newest message that the agent got, or on the newest whose text holds the words, or remove it. A new emoji replaces the agent's old one. The reaction shows from the agent's contact in its own chat, else from the bot. Text such as `LGTM` is refused with exit code 1.
- The option `agents.<id>.sandbox.allow.react`, on by default: a confined agent reacts through its own queue, `$XDG_CACHE_HOME/herdr-matrix/reactions/<id>`, which names the agent.
- The owner's removal of a reaction reaches the agent that got the note. Removing a 👍 that picked an option says that the choice stays answered.
- The state keeps the room of each delivered message (`delivered_rooms`), the agents' reactions (`reactions`), the messages that showed a choice (`choices`), and its `version`. A state file of an older version loads, and an older version reads the new file. The messages that a file without `version` holds in `sent` go to `earlier`: a reaction on one gets no note, and a 👍 there picks the first numbered option of an open choice, as in version 0.1.0.
- An edit of a key or an answer to a choice says quietly `That answer to a choice is sent. The edit does not change it.` and sends no correction.
- `!help` says that an edit, a deletion or a reaction of yours on a message reaches its agent.
- A queue of `herdr-matrix prompt`, `send` or `react` with more than 1000 entries is emptied, and the journal says `queue <dir> emptied: more than 1000 entries`.
- The journal shows when the bot starts (contacts, attached agent, away), why an own chat ended (`chat ended: <reason>`), when it moved to a new pane (`chat moved to`) and when a failed step works again (`ok again`).
- Galleries: a message with several pictures or files, as Element X sends it (`m.gallery`, `dm.filament.gallery`), reaches the agent as one prompt: the caption once, then one path a line. The bot takes each item it can read, and says in one message which items it could not take, and why.

### Changed

- The bot shows the text of a voice message only after `!transcript on`, when the text became a key or a command, and for what you say in a call. Before, it showed the text of each voice message. The text starts with 🗣️, not 🎤, and is in italics, with each unsure word `[word?]` upright in bold. It is a reply to the voice message, also in a thread. A key or a command it became shows as code after `→`.
- The answer to a message in a thread comes in that thread, not in the main timeline: each message of the turn that it starts, and the answer to a command there. Only your first message in a thread carries the quote of the first message of the thread.
- **Breaking:** the mark before each message of the owner is `[Matrix]`, not `[Element]`: it names the chat, not a client. Migration: replace `[Element]` with `[Matrix]` in the instructions of your agents. The [agent guide](guide.md) names the new mark.
- **Breaking:** the NixOS option `services.herdr-matrix-gate` is removed; the gate is set in Home Manager. Migration: move `enable`, `tokenFile`, `bridges` and `bot` to `programs.herdr.matrix.gate` of the user that was in `users`. `homeserver` and `package` come from `programs.herdr.matrix`. Keep the import of `nixosModules.default`.
- **Breaking:** `herdr-matrix` refuses unknown arguments with the usage and exit code 2, and does not start the bot. Without arguments, it does the same when `HERDR_MATRIX_HOMESERVER` and `HERDR_MATRIX_TOKEN` are not set.
- **Breaking:** `!exit now` works only after `!exit` for the same agent, within 2 minutes. Else the bot asks again.
- **Breaking:** the bot transcribes only an audio message that the client marks as a voice message. An audio file without the voice flag is a file for the agent.
- **Breaking:** spoken `new` and `attach` take one word at most, as in "new beta"; "new tests, please" is a prompt. `auto` is not a spoken command.
- **Breaking:** an agent's own chat ends when another user joins it or is invited, as the main chat does.
- **Breaking:** evaluation fails for a relative `cwd`, a confined `cwd` with a `.` or `..` part, an `owner` that is not `@local:server`, and a `homeserver` that is not `https://` (or `http://` to the same machine).
- **Breaking:** `herdr-matrix prompt` for an agent that works or waits on a choice waits in the queue, and goes when the agent is idle and the answer to a prompt from the chat is posted, up to 10 minutes after it was queued. Prompts with the same text for one agent that wait together go as one. Migration: a prompt can come late, within 10 minutes; a timer that sends the same prompt often gets one turn for them.
- **Breaking:** a reaction of the owner on a message of an agent goes to that agent as a note, marked as feedback, and an edit as a correction. Each starts a turn of the agent. A 👍 is a note too, except on a choice. Before, the bot ignored both. Migration: react or edit only when the agent should see it. The agent guide tells an agent to answer `NOOP` when a note asks for nothing.
- **Breaking:** `agents.<id>.sandbox.guide`, on by default, binds the agent guide read-only as the instruction file of a confined agent. Migration: an existing confined agent gets a read-only `CLAUDE.md` or `AGENTS.md`, and Claude Code cannot write its user memory there. Set `sandbox.guide = false`, or keep an instruction file of your own and import the guide in it.
- **Breaking:** a 👍 answers only a choice with numbered options, and picks the first. On another choice, the bot says `That choice has no numbered options. Answer with one key: …` and sends nothing. Migration: answer such a choice with a key.
- **Breaking:** `agents.<id>.chat` is `true` by default. An agent with settings in `agents` gets its own chat when the bot starts it (`!new`, `autostart`), and a turn started there posts there. Migration: set `chat = false` to reach the agent through the main chat only.
- `!help` names the command for an agent's own chat `!chat`. `!dm` and `!spawn` still work.
- The documents are split: `README.md` is a short guide, `REFERENCE.md` holds the detailed rules, and `SECURITY.md` holds the trust model, the chat gate and the confined agents.
- The line under a choice with numbered options reads `Tap a number, or write your answer.` Another reaction on an open choice makes the bot say `Only a number or a 👍 answers a choice by reaction.`
- In a settings file of `HERDR_MATRIX_AGENTS`, an agent without `chat` gets no own chat. The module always writes `chat`.
- The name of the main chat shows the agent that `!attach` or `!new` attached, as `herdr → repo`, then `· away` while away is on. With no agent attached, it is `herdr` alone, also when only one agent runs. It follows the agent when herdr renames it. Before, the separator was `·`, and a rename did not show.
- The old names `spawnAvatar`, `spawnPrefix` and `agents.<id>.name` still work, with a warning. They are `ownChat.avatar`, `ownChat.prefix` and `agents.<id>.displayName`.
- The last message of a turn arrives within about 1 s after herdr reports the agent idle; before, up to 6 s. While a turn is under way, the bot polls herdr every 0.5 s.
- The plain text of a message, which notifications show, has no Markdown marks.
- A reaction on a choice that ended, or on a choice of an agent that no longer waits, says quietly `That choice is no longer open. Nothing was sent.` Before, a 👍 did nothing. A 👍 of any skin tone picks the first numbered option of an open choice.
- A reaction for an agent that is not running says so quietly. Before, the bot was silent.
- A correction, a reaction note and the note of a removed reaction for an agent that waits on a choice go to it when it no longer waits, in the order they came, and so do notes behind them. The bot says so quietly. A deletion note waits too, silently. A held note is dropped after 10 minutes, and a held reaction note when you remove the reaction. The bot says quietly `<name> did not get your reaction.` or `<name> did not get the removal of your reaction.`, and for a correction `<name> did not get your correction. Send it as a new message.` Held notes do not survive a restart.
- An edit changes what the agent gets. A kept message changes before the bot sends it; the agent that got the message gets a correction, and no other agent. When the message reached no agent, or that agent is not running, the bot sends nothing and says so; when it reached no agent, and for an edited command, which does not run, it says so as a normal message.
- An emote and a location of the owner go to the agent as text. Before, the bot ignored them.
- The bot says when it cannot read a message: a sticker, a poll, an encrypted message (once in 10 minutes in each chat) or another kind. Before, it was silent.
- A message or a command in a thread goes to the agent of the thread's first message. Before, after the first message of the thread, it went to the attached agent. Answers come outside the thread.
- `!screen abc` is an error, not a screen.
- The chat of an agent with settings in `agents` stays while the agent is in the configuration, also while the agent is not running. It follows the agent to a new pane when the bot starts the agent (`!new`, `autostart`); after a start by hand, `!chat <agent>` continues the same chat. It ends at the first start of the bot after you remove the settings.
- When the owner changes, the own chats of the old owner end.
- `herdr-matrix` errors start with `herdr-matrix:`. `herdr-matrix send` outside a pane says that `HERDR_PANE_ID` is not set.
- Files of the owner wait 5 s for more for the same agent. Files that come within 5 s of each other go as one prompt: the captions, then one path a line. A text or voice message hands the waiting files over first.
- The size limit of files is the homeserver's `m.upload.size`, in both directions; the limit of 25 MB is removed. Files move between the network and the disk in pieces.
- Files of the chat and the queues of `herdr-matrix prompt` and `send` move from `$XDG_RUNTIME_DIR/herdr-matrix` to `$XDG_CACHE_HOME/herdr-matrix`, else `~/.cache/herdr-matrix`, and stay 30 days, not 24 h. `$HERDR_MATRIX_STATE/files` is no longer a fallback.
- Silence at the start and at the end of a voice message is cut before whisper hears it.
- A message of the agent that is one code block has the code alone as its plain text (`body`), without the fence lines, so that a client that copies the plain text copies the code. The message shows as a code block as before.

### Fixed

- Italics show: `*x*` and `_x_` are italic, `***x***` bold and italic. Before, the marks showed as typed. `_` inside a word, as in `snake_case`, stays as it is.
- The last message of a turn is not lost when the owner writes during that turn. The agent starts the prompt that waited as soon as the turn ends, before the bot reads the end; the bot now posts the messages of the turn before the newest prompt too. A message that the bot held back when the new prompt came is posted, not dropped. These messages come where the newest prompt is: its thread, or the main timeline.
- A key after a slash command goes to the agent as a key, not as a prompt. A slash command such as `/fast` can open a dialog that waits for a key while herdr reports the agent idle. Before, `esc` or `enter` from the chat went into the dialog as typed text. Now the screen that the bot posts says `Keys work on this screen: write esc or enter.`, and a key with a name goes as that key until another message, `!stop`, or the agent works or waits. A screen with numbered options shows as a choice with tap numbers. `!stop` sends `esc` on that screen too.
- A message of a kind the bot cannot read is logged, and an unknown kind of event is answered, not dropped. The journal shows `unread <type>`, with the msgtype of a message. A message without `msgtype` or `body` gets the notice `The bot cannot read that kind of message.` too.
- The last message of a turn comes also when herdr still reports the agent as waiting right after your answer to a choice. Before, the bot showed the choice again at once and dropped the turn, so its last message never came. A choice that stays after an answer shows again after 2 s.
- The bot takes nothing from the queues of `herdr-matrix prompt` and `send` while herdr cannot list the agents.
- A prompt that herdr fails to take goes back to the queue, and the bot drops it after 10 minutes.
- A file that the homeserver fails to take (no connection, or a 5xx answer) is tried 3 times, one minute apart, within 10 minutes. Then one `Could not send <name>: …` notice says why.
- An unreadable entry in a queue is removed and logged once.
- A reply to a message of an agent that is gone goes nowhere, not to the attached agent. `!exit now` as a reply to another agent's message leaves the attached agent alone.
- With away on, a restart of the bot does not post the waiting choices again.
- The main chat gets the name of the attached agent again after a restart.
- A herdr failure does not slow the chat. A clock step back does not stall the polls. A herdr call whose child keeps its pipes open does not hang the bot.
- A reaction in an agent's own chat keeps the rest of the turn there. A turn started at the desk after a turn without text stays at the desk.
- A status that herdr reports that is not `working`, `blocked` or `idle` does not end a turn early.
- A second pane in the folder of an agent shows its own screen, not the other agent's text.
- `!leave` and `!help` work in an own chat while its agent is missing. `!new` finds a running agent whose folder ends in `/`.
- A failure of herdr shows herdr's own message in the chat.
- Markdown: bold inside a code span, the language of an empty code block and the depth of a nested list show right.
- The summary that Claude Code writes when it compacts a session does not start a turn.
- Two equal parts of one long message both arrive.
- The gate counts the events it walks, so a room of encrypted events is not walked to its end: 5000 at most.
- A failing profile or own chat step is tried again at growing intervals, not every 0.5 s.
- Files of the chat are removed after 30 days within the hour, not only when a new file comes.
- No message is lost when more messages come between two syncs than the homeserver sends at once. The bot reads the rest, up to 1000 per chat, 10 s at most a page, back to a message of the owner that it handled. When it cannot, it says so in that chat: `Some of your messages did not reach me. Send them again.`
- A prompt from the machine does not take the place of the last message of a turn from the chat: it waits until that message is posted.
- A number reaction on a choice, and a reaction or a removal of an agent, that the homeserver fails to take is tried again at growing intervals, not at each poll.
- A waiting prompt that cannot go back to its queue waits in memory. While prompts wait, the bot takes the queue once per poll, not every 0.5 s.
- The old reaction of an agent is removed also when the state cannot be saved.

### Security

- `!new` cannot start an agent without the sandbox in the folder of a confined agent, or in a folder below it, or behind a symlink that the agent made.
- A named pipe in a directory that an agent writes cannot hang the bot.
- The upload queue of a confined agent takes five files at a time, and cuts a file name at 255 bytes.
- The gate checks its room list before it asks the homeserver about a room.
- A confined agent's `cwd` with a `.` or `..` part is refused.
- The bot does not read the sessions of a confined agent behind a symlink.
- A 👍 does not answer a choice that the bot cannot read: such choices look the same to it, so a 👍 on an old message could answer a later, different one.
- A key or an answer from the chat ends the choice for reactions, so a tap after it types no second key.
- A symlink at the instruction file of a confined agent does not stop its start: the command leaves the guide out.
- A Markdown link whose text is not its address shows the host after it: `label (host)`.
- `ffmpeg` opens local files only, so a recording cannot make it open an address.
- `allow.network = true` shares the host's network namespace: a confined agent reaches loopback services and an X server that trusts local users. Use `allow.network = false` with `allow.ports` for local services.

## [0.1.0]

### Added

- A Matrix chat attached to one herdr agent at a time: prompts, pictures, files and answers to its choices go to it, and its answers come back as it works.
- Away notices: after `!away`, every agent that stops or waits on a choice posts in the chat, until `!here`.
- An agent's own chat (`!dm`), with an appservice user of its own.
- Voice messages, transcribed by whisper.cpp.
- The Home Manager module `programs.herdr.matrix`, and the user service `herdr-matrix-models` that downloads the whisper model.
