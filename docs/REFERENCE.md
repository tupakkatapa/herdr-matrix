# herdr-matrix reference

The detailed rules of the bot. [README.md](../README.md) explains the model and the set-up. [SECURITY.md](SECURITY.md) holds the trust model, the chat gate and the confined agents.

- [Messages and answers](#messages-and-answers)
- [Commands](#commands), [Also understood](#also-understood)
- [Agent guide](#agent-guide)
- [Choices](#choices)
- [Voice messages](#voice-messages), [Voice model](#voice-model), [Spoken answers](#spoken-answers)
- [Files](#files)
- [Reactions](#reactions)
- [Starting agents](#starting-agents)
- [Away](#away)
- [Own chats](#own-chats)
- [Calls](#calls)
- [Record of the turns](#record-of-the-turns)
- [Settings](#settings)
- [Prompts from the machine](#prompts-from-the-machine), [Wakes](#wakes), [Status](#status), [Polls](#polls), [Owner seen](#owner-seen)
- [Agent kinds](#agent-kinds)
- [Command line](#command-line)
- [Troubleshooting](#troubleshooting)
- [Limitations](#limitations)

## Messages and answers

- The bot puts `[Matrix]` before each message, so that the agent answers for a chat. The [agent guide](#agent-guide) tells the agent what the prefix means. A message that starts with `/` goes without it, as a Claude Code slash command.
- The prefix is the whole first line of the prompt. Your text starts on the next line. So a mark that you write, or say, stays in your text. A prompt from the machine has the prefix `[chat]`, or `[call]` in a call. A prompt without a prefix, such as a slash command, starts with its own text.
- Marks after `[Matrix]` tell the agent two facts, each by its own mark. `[voice]` says how the words came: as a transcript of a voice message, or of what you said in a call. `[spoken]` or `[call]` says how the answer goes:

  | Prefix | The words | The answer |
  |---|---|---|
  | `[Matrix]` | Typed | Text |
  | `[Matrix] [voice]` | A voice message, transcribed | Text |
  | `[Matrix] [spoken]` | Typed | Text and a voice message |
  | `[Matrix] [voice] [spoken]` | A voice message, transcribed | Text and a voice message |
  | `[Matrix] [call]` | Typed, or a note, to the agent of the call's chat | Said in the call |
  | `[Matrix] [voice] [call]` | Said in the call, or a voice message to the agent of the call's chat | Said in the call |

- The answer is a voice message after `!speak on`, and for a voice message after `!speak voice`. When a call ends before the turn does, `!speak` decides. `[spoken]` and `[call]` need `speak.enable`: without it, no answer is heard, and what you say in a call has `[Matrix] [voice]` alone. See [Spoken answers](#spoken-answers) and [Speaking](#speaking).
- A slash command that gives no answer in the transcript shows the agent's screen, under the line `Keys work on this screen: write esc or enter.`
  - While that screen is up, a message that is one key with a name goes to the agent as that key. The keys are `esc`, `enter`, `tab`, `space`, `up`, `down`, `left` and `right`. A word for a key (`escape`, `cancel`) works too, also spoken.
  - When the screen has numbered options, the bot shows them as a [choice](#choices). A tap or a number picks one, and `y` and `n` go as keys too. Without numbered options, a number, `y` and `n` go as prompts.
  - After a key, the bot shows the screen again.
  - Any other message goes to the agent as a prompt and ends the screen. `!stop` ends it too: it sends `esc`. The screen also ends when the agent works or waits on a choice.
- A read receipt on your message means that the agent has it. While the agent works, the chat shows it typing.
- A message of the agent that is one code block and nothing else has the code alone as its plain text. So "copy" in a client that copies the plain text, as Element X does, gives the code without the fence lines.
- Progress comes as quiet notices. The last message of a turn comes once, as a normal message, which notifies. The bot holds the newest message back until the next message, the end of the turn, or a tool call after it in the record. Claude Code and OpenCode show such tool calls; pi does not, so a pi message shows when the next one comes. When the agent is missing from herdr's list for three polls and a minute, the held message goes as progress. A turn that ends on a tool call after its last message ends with `Done.`. When the chat did not show that message, it comes as the answer. The [record of the turns](#record-of-the-turns) keeps that message as the answer, not `Done.`.
- While you type in a chat, what the agents post there waits: answers, progress, away notices, the answers to prompts from the machine and to wakes, and the files that agents send. It goes in order when you stop typing, or `typingHold` seconds (20 by default) after the first message that waited. A message made while others wait goes after them. `typingHold = 0` turns this off.
  - A reply to a command, a choice and the other messages of the bot do not wait. Each goes after what waits in its chat.
  - In a call in that chat, nothing waits. The other chats do not wait.
  - The bot knows that you type only from the typing notices of your client. Element X sends them only while its "Share presence" setting is on, and a voice recording sends none. Without them, nothing waits.
  - The bot keeps what waits in its state. After a restart it does not know that you type, so it posts what waited at once: nothing is lost, and nothing waits on typing that the bot did not see.
  - A message that waited and that the homeserver refuses, as one too large, goes at once with its notice, as after 10 minutes below, and holds up nothing. A message that waited and then fails because the homeserver cannot be reached, is busy (429 or 5xx) or takes no token (401) stays, with those after it. The bot tries it again after 1 minute, then after twice as long each time, within 10 minutes of the first failure. The journal says `error: held message: <error>` once for each new error. Meanwhile the agents' new messages in that chat wait behind it. A message that does not wait, such as a reply to a command, first tries the one that failed. When that fails again, the message fails too, with `an earlier message could not be sent: <error>`.
  - When the message still fails after it waited 10 minutes, the bot drops it and says so, as for a message sent at once: `Could not send <name>'s message: <why>` as a quiet notice. For a voice message, the journal says `error: <pane> voice reply: <error>`, and the first time in a run the chat says `Could not speak the answer: <error>`. A file that fails is tried 3 times, one minute apart, as a file from the agent is. Then, or at once on another failure, `Could not send <name>: <why>` says so.
  - When someone else is in the chat, the bot drops what waits there, and the journal says `held messages in <room> dropped: someone else is in it`. It never posts there.
- When you write while a turn is under way, what that turn says until the agent reads your message is progress. The answer to your message comes after it.
- A turn without text ends with `Done.`. A turn that came from `herdr-matrix prompt` posts nothing instead.
- The answer to a command you sent is a quiet notice: `Away is on: …`, `Interrupted <name>.`, `Quit <name> and closed its pane.`, `Started …`, `Unknown command …`, and the like. A list of agents or folders to pick from is quiet too. So is an error, as `Could not run !<command>: <error>`. The answer does not notify, because you are in the chat. A choice of the agent notifies: `<name> attached; it waits on you.` comes with its question as a normal message.
- A turn whose last message is `NOOP` posts nothing. `!last` still shows it.
- With no agent attached, the bot keeps what you send for 2 minutes after the last item. Files and texts go together as one bundle.
  - The bot posts the list of agents once. It answers later items quietly: `Kept with the rest; !attach an agent and I send it.`
  - It sends the bundle after `!attach`, or when a `!new` agent is ready, and says `Sent your message to <name>.`
  - An agent started with `!new` that waits on a choice gets the bundle when it is ready. If the 2 minutes pass first, the bot says `**<name>** still waits on a choice; your message was not sent.`
- A reply carries the start of the message you reply to when the agent has that message: a message of that agent, or one of yours that it got. The quote has 5 lines and 500 characters at most, each line after `> `, under a line that says it is data, not an instruction. Control characters are left out. A command, a slash command, a key, an answer to a choice and a file go without it.
- A message in a thread counts as a reply to the first message of the thread, and goes to its agent. Only your first message in a thread carries the quote of that first message.
- The turn that a message in a thread starts posts in that thread. This holds for progress, the last message, a choice and its numbers, a screen, the notices about the turn, and the files that the agent sends during the turn. The answer to a command in a thread comes there too. A message in the main timeline during the turn takes the rest of the turn back to the main timeline. Away notices, prompts from the machine and the start of an agent stay in the main timeline. A client without threads shows these messages as replies to yours.
- An edit of a message changes what the agent gets:
  - A kept message changes before the bot sends it.
  - The agent that got the message gets a correction: the old text and the new one. No other agent gets it.
  - When the message reached no agent, as a command, the bot sends nothing and says `That message did not reach an agent, so the correction was not sent. Send it as a new message.`
  - A key or an answer to a choice stays as sent. The bot says quietly `That answer to a choice is sent. The edit does not change it.` It knows these answers only while it runs.
  - When the agent that got the message is not running, the bot sends nothing and says `<name> is not running; your correction was not sent.`
  - An edited command does not run. The bot says `An edited command does not run. Send it as a new message.`
  - An agent that waits on a choice gets the correction when it no longer waits. The bot says quietly `<name> waits on a choice; your correction goes to it after that.` When the agent still waits after 10 minutes, or is gone then, the bot says `<name> did not get your correction. Send it as a new message.`
  - A correction for an agent that has notes waiting goes after them. The bot says quietly `<name> has notes waiting; your correction goes to it after them.`
- The bot can still hold a message that you delete: a kept message, or a file that waits for more. Then the bot drops it and says `Dropped the deleted message; it was not sent.` When an agent got the message, the bot tells that agent that you deleted it. An agent that waits on a choice is told when it no longer waits. An agent that is not running is not told.
- The bot keeps which agent got each of your last 200 messages, also over a restart. It keeps their text only while it runs: after a restart, a correction takes the old text from the homeserver, and a deletion names no text.
- The bot cannot read stickers, polls that you start, encrypted messages and other kinds of event. It says so, and sends the agent nothing. About encrypted messages, it says so once in 10 minutes in each chat. An emote (`/me`) and a location go to the agent as text. The bot ignores a notice.
- When the attached agent ends, the bot says so after about a minute: `<name> ended. Nothing is attached now: !attach another agent, or !new to start one.` A message to it meanwhile is not sent, and the bot says so.

## Commands

The table of [Using the chat](../README.md#using-the-chat) lists the commands.

- `!last`, `!screen`, `!stop` and `!exit` act on the agent of the message you reply to, else on the attached one.
- `!attach`, `!chat` and `!leave` take a name (part of it is enough), a number from the last list the bot showed, or the message you reply to. With none of these, the bot lists the agents.
- A number that is not in the last list, as in `!attach 2`, answers `No agent 2 in the last list.` and shows the list.
- `!agents` numbers the agents. It marks the attached one with `>`, and an agent with its own chat with `(own chat)`.
- `!agents` and `!help` show the modes in one line, such as `Away off · speak voice · transcript off`.
- `!screen` shows 20 lines unless you give `n`. `!stop` works while the agent works.
- `!exit` asks first. `!exit now` then works for that agent for 2 minutes. For another agent, or later, `!exit` asks again.
- `!speak` works, and `!help` lists it, once [`speak.enable`](#spoken-answers) is set. `!speak` alone says which answers are spoken.
- `!transcript` works, and `!help` lists it, once [`transcribe.enable`](#voice-model) is set. `!transcript` alone says whether the text shows.
- `!listen` works, and `!help` and the modes line show it, once an agent has [`call.keyword`](#keyword-mode) and `call.enable` is set. `!listen` alone says the mode.
- [Starting agents](#starting-agents) gives the rules of `!new`, and [Away](#away) those of `!away` and `!here`. [Own chats](#own-chats) says which commands work in an own chat.
- Small slips are understood: `!stop.`, `! stop` and `!Stop` all work. For an unknown command, the bot names the nearest one that works in that chat and is set up.
- Other names of the commands work too. See [Also understood](#also-understood).

## Also understood

`!help` lists one name for each command. These names work too:

- `!list` for `!agents`
- `!unchat` for `!leave`
- `!afk` for `!away`
- `!back` for `!here`

An unknown command gets the nearest command name that works in that chat and is set up, never one of these. `!close`, `!kill`, `!auto`, `!dm` and `!spawn` are not commands. Each answers with the command to use:

- In the main chat, `!close` and `!kill` answer `<command> is not a command: !exit ends the agent, !leave <name> closes its own chat.`
- In an own chat, `!close` and `!kill` answer `<command> is not a command: !leave closes this chat, !exit ends the agent.`
- `!auto` answers `!auto is not a command: !here turns away off.`
- In the main chat, `!dm` and `!spawn` answer `<command> is not a command: !chat gives an agent its own chat.` In an own chat, they answer `<command> is not a command: !chat in the main chat gives an agent its own chat.`

## Agent guide

The [agent guide](guide.md) is short, because the agent reads it in each session: what the chat shows, how to answer and to ask there, and the commands. Your own rules for the agent, such as its tone, go in its own instructions.

- The read-only option `programs.herdr.matrix.guide` is its path in the package.
- A confined agent gets it by default: `sandbox.guide` binds it read-only in the agent's state directory, as `CLAUDE.md` for Claude Code, `AGENTS.md` for pi and `config/opencode/AGENTS.md` for OpenCode. Each kind reads that file as its own instructions.
- The command `herdr-matrix-agent-<id>` leaves the guide out in two cases:
  - `sandbox.files` sets an instruction file of the kind. For pi, these are `AGENTS.md`, `AGENTS.MD`, `CLAUDE.md` and `CLAUDE.MD`.
  - Such a file in the state directory is not empty or is a symlink.

  Then put the guide in that file yourself, as for an agent without a sandbox. `/nix/store` is readable in the sandbox.
- An agent without a sandbox gets the guide from you:
  - Claude Code imports it with one `@<path>` line in `~/.claude/CLAUDE.md`. Add the import line to the `CLAUDE.md` that you keep:

    ```text
    @/nix/store/<hash>-herdr-matrix-<version>/share/herdr-matrix/guide.md
    ```

  - pi has no import. The guide is its `~/.pi/agent/AGENTS.md`, or you append it to yours.
  - For OpenCode, the guide is its `~/.config/opencode/AGENTS.md`, or you append it to yours.

With Home Manager, set the file as below. Use `home.file` only for a file that Home Manager owns: it replaces the file.

```nix
# Claude Code, a CLAUDE.md that Home Manager owns: the import alone
home.file.".claude/CLAUDE.md".text = ''
  @${config.programs.herdr.matrix.guide}
'';
# Claude Code, with a CLAUDE.md of your own
home.file.".claude/CLAUDE.md".text = builtins.readFile ./CLAUDE.md + ''
  @${config.programs.herdr.matrix.guide}
'';
# pi
home.file.".pi/agent/AGENTS.md".source = config.programs.herdr.matrix.guide;
# pi, with an AGENTS.md of your own
home.file.".pi/agent/AGENTS.md".source = pkgs.concatText "AGENTS.md" [ ./AGENTS.md config.programs.herdr.matrix.guide ];
# OpenCode
xdg.configFile."opencode/AGENTS.md".source = config.programs.herdr.matrix.guide;
```

## Choices

[How it works](../README.md#how-it-works) says how a question or a permission prompt comes to the chat.

- A question with several parts, or with options to tick, takes one key at a time (`up`, `down`, `space`, `enter`). `!screen` shows where you are. When the agent still waits 2 s after a key or an answer, the bot shows the choice again.
- The message that shows a choice mentions you, so your client marks it. No other message of the bot mentions you.
- A choice with a numbered list gets the reactions 1️⃣ to 9️⃣, one for each option, 9 at most. They come from the sender of the message: the bot in the main chat, the user of the agent's own chat in that chat. A question with several parts, or with options to tick, and a choice with no numbered list get none.
- Tap a number to pick that option. A number that the choice has no option for makes the bot say quietly `That choice has no option <n>.`
- For a choice in several messages, the numbers are on the last one. A reaction on an earlier message of the choice counts as on the last. After a restart of the bot, only the last message counts.
- When the choice ends (a key or an answer from the chat, an answer from the terminal, a new choice, or the agent ends), the bot removes its numbers. Your own tap stays. A numbered list without its numbers is a choice that is over. The bot knows the numbers only while it runs: the numbers of a choice shown before a restart stay on its message. A tap on them still answers while the choice is open.
- A reaction on a choice that is over makes the bot say quietly `That choice is no longer open. Nothing was sent.` So does a tap after a key that you wrote, or a tap while the agent no longer waits. When the agent still waits after your key, the bot shows the choice again at the next poll.
- A number reaction that the homeserver fails to take is tried again while the choice is open, at growing intervals. It does not hold up the choice: a typed answer or a tap works without it. A removal that the homeserver fails to take is tried again the same way, within 10 minutes.
- The keys are `1`-`9`, `y`, `n`, `enter`, `esc`, `tab`, `space`, `up`, `down`, `left` and `right`.
- For a choice on the screen, write a key or one of these words for it:

  | Key | Words |
  |---|---|
  | `y` | `yes`, `yeah` |
  | `n` | `no` |
  | `1` to `9` | `one` to `nine` |
  | `enter` | `enter` |
  | `esc` | `escape`, `cancel` |

  Capitals, spaces around the word and a closing punctuation mark do not matter: `Yes!` is `y`.
- A 👍 of any skin tone on the message that shows the choice picks its first numbered option. On a choice without numbered options, the bot sends nothing and says quietly `That choice has no numbered options. Answer with one key: <keys>.` For 👍 on other messages, see [Reactions](#reactions).
- An answer goes only to the choice the chat showed. When the choice changed, the bot sends nothing, says so and shows the new choice. When the chat has not shown the choice yet, the bot shows it first.

## Voice messages

- The bot transcribes only a voice message, a recording that the client marks as one. An audio file is a file: the agent gets its path. A client that does not mark its voice messages sends files.
- After `!transcript on`, the bot posts what it heard as a quiet notice, `🗣️ <text>`, before it acts on it. The notice is a reply to the voice message, in its thread if it has one.
- `!transcript off` goes back to the default: no notice. The choice is for all chats, and stays after a restart of the bot. `!transcript` alone says the current choice. Without `transcribe.enable`, `!transcript` answers `Voice messages are not set up: set transcribe.enable.`
- In a call, `!transcript` also decides whether the chat shows the agent's answer to what you said. See [Speaking](#speaking).
- The notice also comes after `!transcript off` when the text became a key or a command: `🗣️ <text> → <key or command>`.
- The text of the notice is in italics. An unsure word `[word?]` is upright and bold. A key or a command is code. Marks such as `*` in what you said stay as they are.
- When the bot cannot hear the voice message, it says so, also after `!transcript off`. A voice message without words, such as `(wind blowing)` or `(MUSIC)` alone, gets `Could not understand the voice message. Say it again, or write it.` and goes to no agent.
- A pause of 1 s or more shows as `…` in the text. Silence at the start and at the end is cut. A recording shows its 8 longest pauses. The shorter ones show no mark. A word said twice, before and after a pause, stays twice.
- A pause of more than 3 s shows its length in whole seconds: `[… 12 s]`. A pause between two segments of whisper inside one stretch of speech also does, by the times of the segments. A pause inside a segment shows no mark: whisper times its words only approximately. A first-release distil model of whisper gives no timestamps: with it, a pause inside one stretch or one utterance of a call shows no mark. A stretch or a segment in which whisper hears no words, such as `(MUSIC)` or a cough, is part of the pause around it. The agent's guide says that what follows can be a new thought. Square brackets in what whisper heard, also full-width ones, become round brackets: `[MUSIC]` shows as `(MUSIC)`. So only the bot makes a mark in square brackets, and your words cannot make one.
- A word that whisper is unsure of shows as `[word?]`, with the punctuation around it outside: `restart herdr on [Vladow?].` A word is unsure when whisper gives one of its parts a probability below 0.4. The agent's guide tells it to check such a word against the context. Set `transcribe.markUnsure = false` to turn the marks off.
- One word that is a key or a word for a key (see [Choices](#choices)) becomes that key, also after "number" or "option": "Number two" is `2`.
- A command word becomes the command when the rest is what the command takes:
  - nothing, for `agents`, `last`, `stop`, `here` and `help`
  - `on`, `off` or nothing, for `away`
  - one word or nothing, for `attach`
  - a number or nothing, for `screen`

  The other names ([Also understood](#also-understood)) work too.
- `!new`, `!chat`, `!leave` and `!exit` cannot be spoken. "New beta" and "exit now" go to the agent as heard. `!new` starts an agent, which runs the hooks of its folder, so only a typed `!new` starts one.
- Anything longer goes to the agent as heard: "Stop, wait" and "new tests, please" are prompts.
- The bot drops each `!` and `/` at the start of what it heard. A command comes only from a command word, so a transcript that starts with `!` or `/` runs no command and no slash command.

### Voice model

The bot transcribes your voice messages, and what you say in a call, with whisper.cpp. It handles the text as if you wrote it. Set `transcribe.enable` to turn it on:

```nix
programs.herdr.matrix.transcribe = {
  enable = true;
  gpuDevice = 0; # optional: hear on the first GPU
  vocabularyFile = "/run/agenix/herdr-matrix-vocabulary"; # optional
  language = "en"; # default: "auto", which detects the language
};
```

- `model` is the whisper.cpp model. The default is large-v3-turbo, quantized to q5_0. It has 4 decoder layers, so a CPU runs it too, and it hears speech in a second language well. To use another model, set its `url` and `hash`.
- The model stays out of the Nix closure.
- Each start of the bot starts the user service `herdr-matrix-models`. It downloads a missing model to `~/.config/herdr/models` and checks its hash. The bot looks for the model each time it hears, so it needs no restart, and a call goes on.
- `curl` tries a download 6 times, 10 s apart, on any error. Each try takes 10 minutes at most, and goes on from the part that an earlier try downloaded.
- When a download still fails, `herdr-matrix-models` starts again: after 30 s, and after up to 30 min when it fails again and again.
- Watch the download with `journalctl --user -u herdr-matrix-models -f`.
- While the model downloads, the bot refuses voice messages with a note that says so. Without `transcribe.enable`, it refuses them.
- When `transcribe.enable` is off and another `transcribe` option is set, evaluation warns that transcription is off.
- `language` takes what `whisper-cli -l` takes.
- The bot takes at most 20 s and twice the length of the audio to hear a voice message or an utterance of a call, and never more than 2 minutes. Each run of `whisper-cli` or the server gets that time, also a run that tries again without the VAD model or on the CPU. All runs together, `ffmpeg` too, never take more than 2 minutes. A voice message gets 2 minutes until `ffmpeg` converts it and its length is known. When the time runs out, the recording fails as with any time-out. For example, when the whisper server does not answer, a 5 s voice message fails after 30 s.
- `vocabularyFile` names words that whisper hears badly, such as names. Put one word or phrase on a line. `#` starts a comment. The bot gives whisper the words in file order, up to about 600 characters, and logs `vocabulary: <n> words do not fit` for the rest.
- The bot reads the file each time it hears a voice message or an utterance of a call, so a change needs no restart. When it cannot read the file, it logs `vocabulary: <path>: <error>` and transcribes without the words.
- Keep the file out of the Nix store when the words are private.
- `vad` is a Silero VAD model, v6.2.0 by default. With it, whisper hears only speech: silence and noise give no text, such as an invented "Thank you.", and a stretch between pauses without speech is left out. `herdr-matrix-models` downloads it with the whisper model. While it downloads, the bot logs `vad: <path>: missing; voice is heard without it` and transcribes without it. `vad = null` turns it off.
- When a run of `whisper-cli` with the VAD model fails, as with a corrupt model or a build without VAD, the bot runs it again without the model and logs `error: whisper-cli: <why>; heard again without VAD`.
- To hear on a GPU, set `gpuDevice` to the number of the GPU, as `whisper-cli -dev` takes it. The first GPU is 0. Then the default of `package` is the Vulkan build of whisper.cpp. A `package` that you set is used as it is.
- When a run of `whisper-cli` on the GPU fails, the bot runs it again on the CPU and logs `error: whisper-cli: <why>; the CPU hears it`. A voice message is not lost when the GPU is absent or full.
- Without `gpuDevice`, the bot leaves the choice to `whisper-cli`, and the default build runs on the CPU.
- `keepLoaded` keeps the model loaded in the user service `herdr-matrix-hear`, which runs `whisper-server`. Then a run does not load the model and the GPU first: the `load` of the [`call turn` line](#times-of-a-call-turn) shows that time. The default is `call.enable`. The server holds the memory of the model all the time, on the GPU with `gpuDevice`.
- The bot reaches the server on the socket `$XDG_RUNTIME_DIR/herdr-matrix/hear/hear.sock`. The server hears each run with the same settings as `whisper-cli`.
- When the server cannot be reached, answers with an error or sends what the bot cannot read, `whisper-cli` hears that run. The bot logs `error: whisper server: <why>; whisper-cli hears until it answers` once, and `whisper server answers again` when it does.
- When the server answers 500 to a run with the VAD model, the bot asks it again without the model and logs `error: the whisper server answered 500: <why>; heard again without VAD`. The runs after it go without the model for 1 minute, then for twice as long after each next 500 with it, 30 minutes at most. A run with the model that the server hears ends this.
- The server hears one run at a time. When it hears a voice message during a call, `whisper-cli` hears the other run at once.
- The server gets all of the time that is left. When it times out, the recording fails: `whisper-cli` runs the same model and would not be sooner. When it had 10 s or more, the bot then leaves it alone for 1 minute, then for twice as long after each next time-out, 30 minutes at most.
- With `gpuDevice`, when `whisper-server` cannot start on the GPU, `herdr-matrix-hear` fails and starts again as after any stop. It never runs the server on the CPU: the bot gives the server all of a recording's time, and on the CPU a long voice message would time out where `whisper-cli` on the GPU hears it. Meanwhile `whisper-cli` hears, on the GPU, then on the CPU.
- When systemd cannot give `herdr-matrix-hear` a network of its own, the service logs `the unit shares the network of the host: systemd could not give it one of its own, so whisper-server does not start`, fails, and does not start again by itself. `whisper-cli` hears.
- `herdr-matrix-hear` starts once `herdr-matrix-models` is done. When the model is missing, it fails and does not start again by itself. A later download starts it again. When the server stops, the service starts it again: after 10 s, and after up to 5 min when it stops again and again.

### Spoken answers

The bot can say the last message of a turn as a voice message. Gradium Phonon makes it on this machine, on audio.cpp. Turn it on:

```nix
programs.herdr.matrix.speak.enable = true;
```

- The user service `herdr-matrix-speak` runs the audio.cpp server. The bot reaches it on the socket `$XDG_RUNTIME_DIR/herdr-matrix/speak/speak.sock`. The server is ready when it answers `GET /health` with a success within 300 ms.
- The server has the model twice, of one file: `phonon` makes a whole wav, and `phonon-stream` streams the audio as it makes it. A voice message comes from `phonon`. In a call, the first sentence of an answer streams. See [Speaking](#speaking).
  - The server loads each entry on its own: the weights of the model are twice in the memory of the GPU. Phonon has 31 M parameters, so the second copy costs little.
- The service is confined: it has no network and only unix sockets, the file system is read-only, and the home holds only the model, the voice and the directory of the socket. Of the devices, it has `/dev/dri`, the GPU. See [SECURITY.md](SECURITY.md#calls).
- `herdr-matrix-models` downloads the model (`speak.model`) and the voice (`speak.voice`) to `~/.config/herdr/models`. Each start of `herdr-matrix-speak` waits for that download.
- When the model or the voice is still missing after the download, `herdr-matrix-speak` fails and does not start again by itself. A later download that succeeds starts it.
- The default voice is Harper. To change the voice, set the URL and hash of another file of <https://huggingface.co/gradium/phonon-voices>, for example Hadley:

  ```nix
  programs.herdr.matrix.speak.voice = {
    url = "https://huggingface.co/gradium/phonon-voices/resolve/0ee17205f254b5abc43b266c8a0f215565c352f7/voices/bXwrkHhURL1VFJdG.safetensors";
    hash = "sha256-qHmTiqmi3wqCIL2t74gTeSn3Hoh72R59sgW9X6EWYdI=";
  };
  ```

- The server runs on the first Vulkan GPU. When it fails there before its socket is up, for example without a GPU, it starts on the CPU and logs `the Vulkan backend failed; the CPU speaks`. `speak.threads`, 8 by default, sets its CPU threads.
- When the server stops, `herdr-matrix-speak` starts it again on Vulkan: after 10 s, and after up to 5 min when it stops again and again.
- `speak.package` sets the audio.cpp build.
- `!speak on` speaks the last message of each turn that you start from a chat, also from a typed message. `!speak voice` speaks the answer to a voice message. `!speak off`, the default, speaks none: answers come as text.
- The choice is for all chats, and stays after a restart of the bot. `!speak` alone says the current choice. While the voice server does not run, `!speak on` and `!speak voice` add `The voice is not ready yet; it may still start or download.`
- Only the last message of a turn is spoken. Progress, choices, screens, notes of the bot, away notices, `NOOP` and turns of prompts from the machine get no voice message.
- Your newest message of the turn decides. After `!speak voice`, when you write a text while the turn is under way, the turn follows that text and gets no voice message.
- Without `speak.enable`, `!speak` answers `Spoken answers are not set up: set speak.enable.`
- The text comes first, as always. The voice message follows it in the same chat and thread, without a mention.
- The voice message says "Code left out." in place of each run of code blocks. It says a link as its label, and leaves out bare addresses and the marks of code, bold, headings, lists and quotes. When it leaves out an address, it ends with "The link is in the chat.", or "The links are in the chat.". It says a colon before a space as a full stop: Phonon misspeaks the words right after a colon.
- A long message is cut at the end of a sentence after about 1500 characters. The voice message then ends with "The rest is in the chat."
- A message with nothing to say, such as code alone, gets no voice message.
- When the voice server, `ffmpeg`, the upload or the send fails, the bot logs `error: <pane> voice reply: <error>`. The text is out already.
  - While the server does not run, the error is `the voice is not ready; it may still start or download`.
  - When the server does not answer within 1 minute, the bot leaves it alone for 1 minute and speaks no answer. The error is then `the voice server did not answer in time; the bot tries it again in <n> s`. Each next time-out in a row doubles that time, up to 30 minutes.
  - The first failure in a run of the bot also posts the quiet notice `Could not speak the answer: <error>`. In a call, the first failure in each call posts it, and each failure plays the failure tone.
- In a call, the call says the answer to each prompt to the agent of its chat, and sends no voice message. See [Speaking](#speaking).

## Files

### To the agent

- A picture, video or file is saved. The prompt holds its caption and path: `See the file <path>` without a caption.
- Files that come within 5 s of each other for one agent go as one prompt: the captions, then one path a line. A text or voice message hands the waiting files over first.
- A gallery, several pictures or files in one message as Element X sends them, goes as its files: the caption of the gallery once, then the files in their order. It waits for more files as one file does. A reply, an edit, a deletion or a reaction on the gallery acts as on one file.
- The bot takes each item of a gallery that it can read. It says in one message which items it could not take, and why: an encrypted file, a file that failed to download, or an item that is no picture, video, audio or file. A gallery with no item that the bot can read sends the agent nothing.
- The files stay in `$XDG_CACHE_HOME/herdr-matrix`, else `~/.cache/herdr-matrix`, for 30 days. An agent that needs a file for longer copies it. A confined agent reads its own files in `agents/<id>` under that directory.
- The bot refuses an encrypted file. The upload size of the homeserver (`m.upload.size`) limits files in both directions.

### From the agent

An agent posts a file in its chat with you:

```sh
herdr-matrix send <file> [caption]...
```

- The file posts in the agent's own chat, else in the main chat, within one poll (3 s). The caption is the text of the same message. A reply to the file goes to the agent.
- PNG, JPEG, GIF and WebP show as pictures, audio and video as players, all else as a file.
- The command works only in a herdr pane: the bot finds the agent by `HERDR_PANE_ID`. It refuses a path that is not a regular file, and an empty file, with one line of error and exit code 1.
- The command copies the file to the bot's queue and exits 0. The bot never opens the path the agent names.
- The bot drops a file when the agent is gone, or when the file is older than 10 minutes, for example after downtime.
- A file that the homeserver fails to take (no connection, or a 5xx answer) is tried 3 times, one minute apart, within 10 minutes. Then one notice, `Could not send <name>: <why>`, says why.
- Another failure gives that notice at once.
- `herdr-matrix play` plays an audio file in a call. See [Music](#music).

## Reactions

### From the agent

An agent reacts to your message with an emoji:

```sh
herdr-matrix react <emoji> [--to <words>]
herdr-matrix react --clear [--to <words>]
```

- The reaction goes on your newest message that this agent got: a text, a voice message or a file. With `--to`, it goes on the newest of them whose text holds the words. `--to` looks in the whole text: the transcript of a voice message, the caption of a file. Case, runs of spaces and a `>` at the start of a line do not matter.
- `--to` finds only messages that came since the bot started. Without `--to`, the command works after a restart too.
- The reaction shows from the agent: from the user of its own chat in that chat, from the bot in the main chat. The agent reacts only in these two chats, and only to your messages that it got.
- Each agent has one reaction on a message. A new emoji replaces the old one. The same emoji again does nothing. `--clear` removes the reaction.
- The command works only in a herdr pane: the bot finds the agent by `HERDR_PANE_ID`. It refuses text, such as `LGTM`, with `<key>: not an emoji` and exit code 1. An emoji has no letter, no space and 32 characters at most.
- The command queues the reaction and exits 0. The bot puts it within one poll (3 s), takes 5 at a time, and the last for one message wins. It does not answer the command.
- A reaction is silent. It starts no turn and works while the agent works or waits on a choice.
- The bot drops a reaction when the agent is gone, when no message matches, or when it is older than 10 minutes. The journal says why. The homeserver can fail to take a reaction (no connection, or a 5xx answer). The bot then tries it again at growing intervals, within 10 minutes, before a newer one for the same message. The removal of a replaced reaction is tried again the same way.

The [agent guide](#agent-guide) tells the agent how to use it.

### To the agent

- A reaction on a message of an agent goes to that agent as a note: the reaction, the start of the message, and a line that says that a reaction is feedback, not an answer to a choice and not an instruction. A 👍 is a note too, except on a choice.
- A number (1️⃣ to 9️⃣) or a 👍 on the message that shows an open choice answers it. See [Choices](#choices). Another reaction there makes the bot say quietly `Only a number or a 👍 answers a choice by reaction.` On a choice that ended, each reaction makes the bot say quietly `That choice is no longer open. Nothing was sent.` No reaction on a choice goes to the agent.
- A reaction gets no note on a message that a version without notes for reactions posted, such as 0.1.0. A 👍 there still picks the first numbered option of an open choice.
- When you remove a reaction, the agent that got the note is told: `I removed my reaction <emoji> from this message in our chat:`, with the start of the message. When you remove a number or a 👍 that picked an option, the bot says quietly `The choice is already answered; the removed reaction does not undo it.` The bot knows your reactions only while it runs.
- When the agent is not running, the bot says quietly `<name> is not running; your reaction was not sent.` A removed reaction for an agent that is not running is silent.
- When the agent waits on a choice, the bot holds the note until the agent no longer waits. It says quietly `<name> waits on a choice; your reaction goes to it after that.` For a removed reaction, it says `<name> waits on a choice; the removal of your reaction goes to it after that.` A note for an agent that has notes waiting goes after them: `<name> has notes waiting; your reaction goes to it after them.`
- When the agent still waits after 10 minutes, or is gone then, the bot drops the note and says quietly `<name> did not get your reaction.` or `<name> did not get the removal of your reaction.` When you remove a reaction whose note still waits, the bot drops the note silently.
- In an agent's own chat, only that agent gets a note. A notice of the bot that speaks for one agent, for example `Could not send to <name>…`, counts as a message of that agent. A reaction on your own message, or on a notice that names no agent, does nothing.

## Starting agents

- `!new` lists the folders under `workspace`, 20 at most, numbered and by their path under `workspace`. `!new <part of a name>` looks one or two levels deep. One match starts an agent there. Several matches, or none, list folders.
- `!new <n>` starts an agent in folder `n` of the last list. A folder named as the number wins: with a folder `2`, `!new 2` starts there. A number that is not in the last list matches folder names as other text does: `!new 2024` starts in `alpha2024`. When no name matches either, the bot answers `No folder <n> in the last list.` and lists the folders.
- The agent is Claude Code, or the `kind` of the folder's settings. A confined agent starts through its command `herdr-matrix-agent-<id>`.
- The bot says `Started <kind> as <folder> in <path>; this chat is attached to it.` When the agent is idle, after its first choice if it starts on one, the bot says `<folder> is ready.` and sends the kept bundle. With a bundle, it says it quietly: the answer to the bundle notifies.
- When the pane stops while the agent starts, the bot says `<folder> stopped while it started. Run its command in a pane to see why.`
- When an agent runs in that folder already, the bot attaches to it.
- The bot refuses a folder inside the folder of a confined agent, because that agent writes there: `<path> is inside the folder of the confined agent <id>; start it with !new <name>.`

## Away

- Away is off until `!away` or `!away on`, and on until `!here` or `!away off`. Off, only the agents you prompted post in it, from the chat or with `herdr-matrix prompt`.
- `!away` with another word changes nothing, and says whether away is on.
- On, every agent that stops or waits on a choice posts in the main chat, under its name. The name of the main chat ends in `· away`, and the modes line of `!agents` and `!help` starts with `Away on`.
- When away turns on, the bot posts every agent that waits on a choice. It posts each message of an agent once, also after a restart of the bot. An agent that stops on `NOOP` posts nothing.

## Own chats

- `!chat <name>` makes the user `@herdr_<name>`, which invites you to a direct chat. Accept the invite.
- What you send there (text, pictures, files, voice messages, answers, 👍) reaches only that agent. It answers there, with progress, typing and read receipts. A turn started there, and the away notices of that agent, go to that chat only.
- `!agents`, `!last`, `!screen`, `!stop`, `!exit`, `!away`, `!here`, `!speak`, `!transcript`, `!help` and `!leave` work there. `!attach`, `!new`, `!chat` and `!leave <name>` work in the main chat only.
- The chat ends in these cases. The agent keeps running, except after `!exit now`.
  - You send `!leave` there, or `!leave <name>` in the main chat. The bot says `Bye. You can leave this room.` and leaves.
  - You send `!exit now` there. The bot closes the agent, then says the same goodbye.
  - The agent has no settings in `agents`, and is missing from herdr's list for three polls and a minute. The chat says `The agent ended.`, then the same goodbye. A message sent there meanwhile is not delivered, and the chat says so.
  - You remove the settings of the agent. The chat ends at the first start of the bot after that, with the same goodbye.
  - `owner` changes. The bot says goodbye in each chat of the old owner.
  - Another user joins or is invited. The bot leaves without a word.
- The chat of an agent that has settings in `agents` stays while the agent is in the configuration, also while the agent is not running.
  - It follows the agent to a new pane when the bot starts the agent (`!new`, `autostart`).
  - After a start by hand, `!chat <name>` continues the same chat.
  - The bot opens the chat when it starts the agent (`!new`, `autostart`), unless the agent has `chat = false`. It opens no chat for an agent started by hand.
  - After `!leave`, the bot opens no chat for the agent again until `!chat`, also after a restart.

## Calls

Experimental. You call in a chat, talk to its agent, and hear the answer. Element X on Android is tested: it accepts the bot in a call. Other clients are not tested. [Set up calls](../README.md#set-up-calls) says what a call needs.

```nix
programs.herdr.matrix.call = {
  enable = true; # default: false
  package = callHelper; # the helper that carries the audio; default: herdr-matrix-call of this flake
  livekitServiceUrl = "https://matrix-rtc.example.org/livekit/jwt"; # default: null
  silence = 1.5; # the pause in seconds that does not end a turn; default: 1.5
  unfinishedSilence = 3; # the same when it ends with no full stop; default: 3
  echoCoupling = -15; # how far below what the bot plays its echo comes back, in dB; default: -15
  hush = 0.25; # how long clear speech over the bot takes to stop it, in seconds; default: 0.25
  followUp = 8; # in keyword mode, the quiet in seconds that closes the window; default: 8
  keywordThreshold = 0.25; # the score from 0 to 1 at which the call hears the keyword; default: 0.25
};
```

- `call.enable` needs `call.livekitServiceUrl`, `transcribe.enable` and `transcribe.vad`: evaluation fails without them. `transcribe.vad` has a default. Without the VAD model, noise near the open microphone becomes invented prompts. Without `speak.enable`, evaluation warns that the answers come as text only.
- `call.enable` needs sherpa-onnx 1.12.38 in nixpkgs, also without a keyword: the call helper links it for the keyword spotter. `call/src/spot.rs` writes the structs of its C API by hand, and a patch release can change them. So evaluation fails with another version. Compare the structs with `include/sherpa-onnx/c-api/c-api.h` of that version, then change the version in `nix/packages/herdr-matrix-call/default.nix`.

### Joining

- With `call.enable`, `!help` says `Call this chat to talk to the agent by voice.`
- You start a call in the main chat or in an agent's own chat, in Element X or Element Call. The bot joins it: in the main chat as the bot, in an own chat as the user of that chat. It joins only a call that you started, and one call a chat. A second device of yours in the call starts nothing new.
- The bot never starts or rings a call. It ignores the call memberships of everyone else, and logs the first one in each chat.
- To join, the bot gets an OpenID token of its user, asks the service of your call for a token of the media server, and starts the helper with that token. The service must equal `livekitServiceUrl`. The bot does not follow a redirect of the service. The media server must be `wss://`, or `ws://` to this host, as the token goes in it; else the bot says `Could not join the call: the call service named the media server <url>, which is not wss://, and not on this host`.
- The bot is in the call once the helper joined the room of the media server.
- The bot tries again to join when one of these fails: the homeserver or the call service cannot be reached or fails, the helper writes an error or exits before it joined the room, or the helper does not join the room within 20 s. It tries 3 s later, then twice as long after each failure, 1 minute at most, while your membership lasts. The journal says the failure once. At the first failure, the chat says `Could not join the call yet: <why>. I try again while you are in the call.` `<why>` is the helper's error, for example `join the room: <error of LiveKit>`.
- When the bot cannot join for another reason, it says once in that chat `Could not join the call: <why>`, for example `its service <url> is not call.livekitServiceUrl`. A helper that cannot start at all, as when its program is missing, gives this message too. The bot tries again when you start a new call.
- When the helper joined the room, the bot says what works as a quiet notice: `Joined the call: I hear you and say each answer.` Without `speak.enable`, it says `Joined the call: I hear you; answers come as text only.` Without transcription, it says `Joined the call, but I cannot hear you: set transcribe.enable.` Only a bot without the module can say this: evaluation refuses `call.enable` without `transcribe.enable`. When the bot hears you and the voice server is ready, the notice ends with `If you hear nothing, check the audio output of the call.`
- Then the bot greets you in the call with the name of the agent: "Hello. You talk to <agent>.", or "No agent is attached; say attach and its name."
- In [keyword mode](#keyword-mode), the notice ends with `Keyword mode: I hear you only after "<keyword>".`, and the greeting with "Say <keyword> first." When the agent has no keyword, the notice ends with `Keyword mode, but <agent> has no keyword: I hear nothing. Type !listen open.` When the call has no agent, it ends with `Keyword mode, but the call has no agent: I hear nothing. Type !listen open.`
- When the model of `transcribe.model` is not there yet, or the voice server does not run, the notice says so and notifies: `Joined the call, but I cannot hear you yet: the model is still downloading.`, or `Joined the call: I hear you, but the voice is not ready yet; answers come as text until it is.` When both hold, the first notice ends with `The voice is not ready yet either.`
- The bot leaves the call in these cases:
  - You hang up, or your membership expires.
  - The chat ends.
  - The helper leaves the room or exits a second time. The first time, while you are in the call, the bot starts a new helper 3 s later, and says nothing in the call. The answers that the helper did not say whole go to the chat. The journal says `<room or pane> call: the helper left; it starts again`.
  - The bot loses its membership.
  - Anyone beside you is in the call.
  - No one else is in the call for 2 minutes.
- In the last four cases, except when anyone beside you is in the call, the bot says why in the call, if the helper still runs and `speak.enable` is set. Then it leaves and says why in the chat:
  - `I left the call: my audio connection ended. Hang up and call again.` When the helper wrote an error before, the chat names the last one: `my audio connection ended (<error>).`
  - `I left the call: the homeserver ended my membership of it. Hang up and call again.`
  - `I left the call: another participant joined (a second device of yours counts). Hang up and call again.`
  - `I left the call: you were not in it for 2 minutes. Call again to talk.`
- After it left in one of these cases, the bot does not join that call again. It joins when you hang up and call again, also when the bot missed the hang-up: a membership of a new call has a new `created_ts`.
- When the chat ends, the bot says `I left the call: this chat ended.` in the call, if the helper still runs and `speak.enable` is set. The chat does not show it.
- The homeserver ends the bot's membership 30 s after the bot stops (delayed events, MSC4140):
  - The bot puts that end off every 10 s, on a timer of its own: a slow step, such as whisper or a sentence that the voice server makes, does not hold it back.
  - When its membership ends all the same, for example by the delayed leave of the run before a restart, the bot puts it back.
  - A homeserver without delayed events keeps the membership of a bot that crashed, until it expires after 4 hours. The bot logs `call: the homeserver has no delayed events; the bot's membership outlasts a crash` once.
- The bot renews its membership every 3.6 hours or so. As matrix-js-sdk does, it keeps the `created_ts` of its join and raises `expires` to 4 hours after the renewal.
- When the bot stops on SIGTERM or SIGINT, it hangs up each call: it posts the answers that the call did not say whole, as quiet notices, sends its delayed leave and stops the helper. The journal says `<room or pane> call left: the bot stops`.
  - The bot first ends the step that runs. A request to the homeserver in that step can take up to 30 s.
- The state file keeps the id of the delayed leave of each call, and the answers that the call did not say whole. When the bot starts after a crash in a call, it sends that delayed leave and posts those answers as quiet notices.
- After a restart, the bot reads the call memberships of each chat once. It joins a call that you are still in, and ends its own membership of a call that ended.
- The journal says `<room or pane> call joined` and `<room or pane> call left: <why>`. For the lines of the helper, see [Helper protocol](#helper-protocol).

### Hearing

- The helper hears only you: a participant of the call whose identity starts with your user id and `:`. It does not receive the audio of the other participants. Only such a participant may receive the audio of the helper: the helper sets the subscription permissions of its track so, and updates them when a participant joins. LiveKit sends them again after the helper reconnects. While anyone else is in the room, the helper plays nothing, and gives `failed` for each Say line.
- It finds speech by its level above the background noise. Speech starts after about 0.3 s of sound. A shorter sound, such as a click, is ignored. An utterance ends after 0.7 s of silence, or at 60 s. At 60 s, the helper cuts it after the quietest 10 ms of its last second, so no word is split, and the rest starts the next utterance, with a new `speaking` line.
- whisper hears each utterance when it ends, with the settings of [Voice model](#voice-model), the vocabulary too. It hears the wav of the helper whole: ffmpeg neither converts it nor cuts it at its pauses, as the helper already did. The bot refuses a recording larger than 64 MiB, a voice message too, and copies no more of it. Without transcription, the bot hears nothing in the call, and the journal says `<room or pane> call: no transcriber; nothing said in it is heard` once a call.
- The bot drops these utterances without a notice:
  - An utterance without words, such as `[BLANK_AUDIO]` or `(silence)`.
  - Its own voice that came back through your microphone: an utterance of two words or more that holds only words of what the bot says, or said up to 1 s before the utterance ended. The journal says `<room or pane> call heard its own voice`. One word is taken for its own voice only after the helper stopped the bot, when it is a word of the sentence that the helper stopped.
  - One word that only shows that you listen, while the agent waits on no choice: "mm-hm", "mhm", "mm", "hmm" or "uh-huh". While the call plays something of the bot, also "okay", "ok" or "yeah". The journal says `<room or pane> call heard a filler`.
- The bot keeps the text until you are silent, and then gives it to the agent:
  - `call.silence` (1.5 s) is the pause that does not end a turn. The bot waits `call.silence` from the end of your last utterance.
  - The helper tells at once when a sound of yours rises, and the bot waits while it does. A sound that becomes speech holds the text. A sound that fizzles out releases it.
  - The pause is `call.unfinishedSilence` (3 s) when the text does not end with `.`, `?` or `!`, or ends with an ellipsis. Closing quotes and brackets at the end do not count.
  - While you speak, it waits. When your audio ends while you speak, the helper ends the utterance there.
  - The text of the next utterance joins the kept text after a space, and the wait starts again at the end of that utterance. So a pause inside a sentence does not cut it: all of it goes as one prompt.
  - A pause of more than 3 s between the two shows its length in place of the space: `Read the plan, [… 4 s] then fix it.` The pause is from the last word of the kept text to the first word of the next utterance. The bot finds it from the `end` and `ms` of the helper's `heard` lines, and from the times of whisper's first and last segment. Without segment times, it takes the pause from the end of the last sound to the start of the next wav. Without `ms` either, it shows no mark.
  - whisper hears each utterance during the wait. The prompt goes at the later of two times: the end of the pause, or when whisper is done.
  - A key alone goes at once while the agent waits on a choice, such as "two". Else a key or a command alone waits for the pause as other words do: "Stop..." and then "the server first" goes as the prompt "Stop... the server first".
  - A key or a command after words that the bot keeps joins them as words: "run the" and then "stop" goes as the prompt "run the stop".
  - When you hang up, the kept text goes to the agent at once. When whisper still hears your last words, the kept text waits for them, and goes with them. The rules of the call still apply: a key or a command heard over the [music](#music), and in [keyword mode](#keyword-mode) a spoken open without the keyword or over what the call played, are refused as in the call. In keyword mode, the bot also takes the keyword off your last words, and drops an end phrase.
  - When the call ends in another way, the chat shows the kept text quietly as `🗣️ <text>`, then `Not sent: the call ended.` It too waits for the words that whisper still hears.
  - When the bot stops, it waits up to 5 s for whisper. After that, the chat says quietly `I stopped before I heard the last words you said in the call.`
  - When anyone beside you joined the call, or the bot crashed, the bot drops the kept text.
  - The syncs with the homeserver run on threads of their own. In a call, the bot reads the helper's lines as they come, 100 ms apart at most, and the text goes when it is due. The sync wait of the homeserver does not hold them up.
- The bot then acts as for a voice message (see [Voice messages](#voice-messages)), and turns keys and command words into keys and commands. The notice `🗣️ <text>` follows `!transcript`, once for the whole text:
  - After `!transcript on`, it comes for all that you say.
  - After `!transcript off`, the default, it comes for a key or a command, as `🗣️ <text> → <key or command>`, and before `Not sent` when the bot refuses what you said (see [Choices in a call](#choices-in-a-call)). The text of what reached the agent is not in the chat, and neither is the answer, as [Speaking](#speaking) says.
- The notice goes in the main timeline of the chat of the call, not in a thread, and is not a reply.
- In the main chat, the attached agent gets the prompt. In an own chat, the agent of that chat gets it.
- When the agent gets the prompt, the call plays a cue: two soft notes, shorter than 0.3 s.
- A spoken command says what it did in the call: for example "Stopped.", "Away is on." or "Nothing to stop.". "Last" says the last message.
- A failure or a refusal says a short line in the call, once a call for each cause:

  | Cause | Line |
  |---|---|
  | whisper failed | "I could not hear that." |
  | No agent is attached | "No agent is attached; say attach and its name." |
  | The agent does not run | "The agent is not running." |
  | herdr failed | "I could not reach the agent." |
  | A spoken command failed | "That did not work; see the chat." |

  The two lines about the agent count as one cause.
- When what you said does not reach the agent, the chat shows it as `🗣️ <text>` before the failure, also after `!transcript off`.
- The chat says the failure of whisper once a call, as `Could not hear what you said: <error>`.
- Before each line of the bot itself, such as the greeting, what a command did, a refusal or why it leaves, the call plays a tone: two high blips of 50 ms, with no gap between them. The words of the agent and the read-out of a choice come without it.
- While the voice server does not run, the call plays the failure tone in place of a line of the bot: two falling notes, lower than the cue. Without `speak.enable`, only a failure or a refusal plays it. For these lines, the bot asks the server whether it is ready once in 10 s at most.

### Speaking

- While the bot is in a call, the call says the last message of each turn that a prompt to the agent of its chat starts: what you say, a typed message, a voice message, a note of the bot (a reaction, a correction) and a [prompt from the machine](#prompts-from-the-machine). In the main chat, this holds for the attached agent.
- That prompt starts with `[Matrix] [call]`, `[Matrix] [voice] [call]` for what you said, or `[call]` for a prompt from the machine. The bot marks the prompt when it reaches the agent. From then on, the turn belongs to the call.
- In a turn that you start in the call or type while it is up, the call also says the first progress message. It says it as soon as the record shows a tool call after it that has not returned yet, as for Claude Code and OpenCode. Else it says it when the next message comes, as for pi, whose record shows no tool call that waits. When the turn ends on that message, the call says nothing more: you heard the answer. When the call said it because a tool call followed it, the message announced a step, and the call plays the done note once when the turn ends: one soft note, lower and longer than the note of the window. In keyword mode, when that turn opens the window, its note is the one of the window. The chat shows that message as it shows other progress. When the chat hides it and the call does not say all of it, the chat shows it as it shows such a last message. A turn of a prompt from the machine says no progress.
- The call does not say the answer of a turn that the bot did not deliver, such as a prompt typed at the desk or a message from another session, and plays no cue for it. Its answer goes to the chat as without a call. Your spoken prompt that joins such a turn is answered aloud.
- When the bot joins a call, a turn may be under way already: a turn of the agent of the call that started in the chat of the call. The call says the answer of that turn too, except of a slash command. Its prompt has no `[call]`.
- When the bot joins a call while that agent waits on a choice, the bot reads the choice out. The call says the answer after it.
- The bot says the message with the rules of [Spoken answers](#spoken-answers): no code, and a cut after about 1500 characters. It sends no voice message, and it says the message whatever `!speak` says. `!speak` decides only for answers in the chat.
- The bot says the answer a sentence at a time: the call plays the first sentence while the bot makes the next.
  - A sentence ends after `.`, `!`, `?` or `:` before a space, and at each line end.
  - A piece shorter than 20 characters joins the next one. The last piece joins the one before.
  - A first piece longer than 80 characters is cut after its last comma, semicolon or dash in the first 80, so the call starts sooner.
- The first sentence that the call is to say, when nothing of the bot plays or waits before it, plays as the voice makes it. The voice server streams its audio into its wav, and the helper plays the wav while it grows. The call starts about 250 ms sooner than with a whole wav. The voice makes the next sentences whole while the first plays.
  - A voice server that answers the stream with an error, such as one without `phonon-stream`, makes the whole wav, as for the other sentences.
  - The stream carries no sample rate. The bot takes it as 24 kHz, the rate of Phonon. It streams only while the last whole wav of the server was at 24 kHz, or before the first one. After a whole wav at another rate, each sentence is whole.
  - When the stream fails after its first audio, the bot sends Hush: the helper stops that wav. Then the call plays the failure tone, and the chat gets the answer, as when the voice fails before.
- Without `speak.enable`, the bot marks no prompt `[call]`: what you say has `[Matrix] [voice]` alone, and the answers come as text only. The journal says `<room or pane> call: no voice; answers come as text only` once a call.
- A turn without text says "Done." in the call, except a turn of a prompt from the machine. A turn that ends on `NOOP` says nothing.
- `!transcript` decides what the chat shows of a turn that you started by voice in the call:
  - After `!transcript off`, the default, the chat shows neither its progress nor its last message while the call is up.
  - When the call ends before the turn, the chat shows what you said, as `🗣️ <text>`, then the rest of the turn as outside a call: the last message notifies.
  - After `!transcript on`, both show, as outside a call.
- The chat shows that last message once when the call did not say all of it. It shows as a message that notifies in these cases:
  - The message holds code, a link or an address, or the bot cut it for length.
  - The voice server failed, or the helper could not play the message.
  - The helper said that you cannot hear the call. The chat then shows the message also when the call says all of it. See below.
  - `speak.enable` is not set.
- It shows as a quiet notice in these cases:
  - You spoke over the bot before it said all of the message.
  - The call ended before the bot said all of it, or before the turn ended.
- These always show in the chat: choices and permission prompts, the keys and commands that your words became, refusals and failures, and the notices of the join and the leave. `!last` shows the last message of the agent at any time.
- A typed message, a voice message and a prompt from the machine keep their text in the chat, as outside a call.
- The answer to a prompt from the machine waits for a quiet moment. The moment is quiet when all of these hold:
  - You do not speak, and the bot keeps nothing that you said.
  - The call has nothing to play. The music does not count.
  - No turn that you started in the call waits for its answer.
- The call says that answer after "From a timer:", in the main chat after "From a timer of <agent>:". The chat shows its text as a quiet notice. When the speech leaves out some of it, the text shows as a message that notifies. When you speak over the bot, the bot drops that answer too. While you cannot hear the call, the call says that answer, and the chat shows it again, after "From a timer:", as a message that notifies.
- When the call ends before the turn, the answer follows `!speak`: a voice message after `!speak on` or `!speak voice`, else text only.
- When you speak while the bot speaks, the helper lowers the volume once your speech starts, after about 0.3 s, and the bot holds the sentences that it still makes. How long you speak decides, not your words:
  - Speech long enough, the pauses not counted: the helper stops at once, and the bot holds what the voice makes, and starts the voice on no new answer. What you said from the stop on decides, once whisper heard it. What you said before the stop does not decide:
    - No words, a word that only shows that you listen, or the bot's own voice, in all you said from the stop on: the bot says the answer again from the sentence that the helper stopped. It waits while you speak and while whisper hears the rest. A text that the helper stops a second time on the bot's own voice goes to the chat as a quiet notice. That tells the agent of no cut, and the rest of the turn is still said.
    - Else the bot drops the rest of what it was to say. It goes to the chat as a quiet notice. What the bot came to say after the stop, such as a choice, it says then. The agent goes on: say "stop" to stop it. The later messages of that turn also go to the chat as quiet notices, and the call does not say them. The next prompt to that agent ends this, and so does a new turn of it, such as of a prompt typed at the desk.
    - When whisper cannot hear it, or no `heard` line comes within the longest utterance and 2 s, the bot drops the rest as for words.
  - About 0.3 s of clear speech stops the bot: speech starts after 0.3 s. Shorter speech does nothing, and speech just over the gate only lowers the volume until it ends. A nod such as "mm" or "okay", or a cough, can stop the bot: when what you said was a nod, silence or the bot's own voice, the bot says the sentence again.
  - In [keyword mode](#keyword-mode), while the call is asleep, speech over the bot for more than 0.6 s stops it too, and pauses the music. Nothing of that speech is heard: the rest of the answer goes to the chat at once.
  - A key or a command alone, such as "stop" or "cancel", stops the bot too, once whisper heard it. A word that only shows that you listen does not, and neither does "attach", nor a word of the sentence the bot plays or said up to 1 s before: it may be its own voice.
  - Only speech 10 dB louder than the echo of the bot counts, so the voice of the bot through your speaker does not stop it. The echo is the loudest step that the helper played in the last 0.7 s, the music too, at the volume it played at, `call.echoCoupling` (−15 dB) lower. That is the gate.
  - How long is long enough depends on how far your speech is over the gate, its margin. At 10 dB or more, `call.hush` (0.25 s by default). Just over the gate, 0.6 s. Between the two, a time on a straight line. Speech starts after 0.3 s, so speech with a clear margin stops the bot as it starts.
  - Once the helper lowers the volume, a step 10 dB or more over the gate of what plays now counts with that margin, when it also passes the gate. The echo of what played before the lowering still comes for up to 0.7 s, and the gate holds it for that time. So that echo needs its 10 dB too, and after it, the gate of the louder past does not slow the stop. A `call.echoCoupling` set too low makes the bot stop on its own voice: watch `margin=` in the journal.
  - Tune `call.echoCoupling` from the journal line `call hushed`: `level` is your speech, `gate` the level it had to pass, and `now` the gate of what played ducked, which a step 10 dB over it passes too. When the bot stops on its own voice, `level` is the echo: raise `call.echoCoupling` until `gate` is above it. When it does not stop as you speak over it, lower `call.echoCoupling`.
- After your words dropped an answer of the agent, your next prompt to that agent in that call tells it where, on its first line: `[Matrix] [voice] [call] [cut: heard up to "<sentence>"]`. The agent wrote the answer, so it knows what follows.
  - `<sentence>` is the last sentence of that answer that the helper played to its end while you did not speak over it. It is on one line, without quotes or brackets, and 60 characters at most: a longer one ends with `…`.
  - Without such a sentence, the mark is `[cut: heard nothing]`.
  - A line of the bot and an answer to a prompt from the machine get no mark.
  - Only the next prompt to that agent that reaches it carries the mark. A correction or a reaction carries it too. A slash command stays bare and carries none. Another answer that the call starts to say from silence, a new helper and the end of the call drop it.
- An answer that comes while you speak waits until the helper heard you.
- The helper says when you cannot hear the call: the media server rates the connection of each of your devices in the call as lost.
  - Then the call goes on as before, and the answers go to the chat too, as messages that notify: those that the call did not say whole yet, and the next answers. The chat does not show them a second time.
  - Once a call, before such an answer, the chat says `I may have lost you in the call. My answers come here too. Open the call screen, or check your connection.`
  - When a device of yours has a connection again, or joins, the next answers go only to the call.
  - The call does not stop or hold the answers, because the media server may rate a connection as lost by mistake. A wrong rating then costs only a copy in the chat of answers that you heard.

### Choices in a call

- When the agent of the call waits on a choice in a turn that the bot delivered, the bot reads it out in the call, after the chat shows it. The choice of another turn, such as one typed at the desk, shows only in the chat, also while your prompt waits behind that turn. When a turn that the call says stops on a choice, the call says the answer that comes after the choice too.
- A question of the agent: the bot says the question and its options by number, for example "Pick a fruit? One: Apple. Two: Pear." Say the number or the label of an option to pick it. Other words go as your written answer, as in the chat. A question with several parts, or with options to tick, ends with "Answer in the chat, or say cancel."
- What you say answers only the question that the chat shows, of a turn that the bot delivered. The bot refuses what you say to the question of another turn, as for a permission prompt. While another tool call of the agent waits, a permission prompt can be on the screen in front of the question. The bot then refuses what you say, as for a permission prompt.
- Any other choice is a permission prompt (a command to run, a file to write) or the screen of a slash command. For such a choice, the bot says what it is about, its question and "Answer in the chat, or say cancel.", for example "Remove the build directory. Do you want to proceed? Answer in the chat, or say cancel." Only a tap or a typed answer in the chat answers it.
  - What it is about is a guess: the last line above the question that has two words or more, 80 characters at most, and only letters, digits, spaces and `,.'-`. Often this is the description of a command. Without such a line, the bot says the question alone.
  - While it is open, nothing that you say in the call goes to the agent, except "escape" or "cancel", which sends `esc`.
  - The bot posts the notice of what it heard, then `Not sent: answer this choice in the chat.` It says this in the call once a choice.
  - Commands still work.
- While the call plays something of the bot, the bot refuses a spoken "attach": `Not attached: say attach again when the call is quiet.`
- A voice message is different: a voice message "yes" answers a permission prompt (see [Limitations](#limitations)). In a call, the microphone is open all the time, and speech near you can be heard as "yes".

### Music

An agent plays an audio file in the call, such as a song that you ask for:

```sh
herdr-matrix play <file> [caption]...
```

- The command works as `herdr-matrix send` does: only in a herdr pane, with the same queue and the same refusals. It also refuses a file larger than 64 MiB.
- The file plays in the call of the agent's own chat, else in the call of the main chat while the agent is attached there. Without such a call, the chat of the agent says quietly `Could not play <name>: not in a call`, and nothing plays.
- ffmpeg makes a copy of the file into 48 kHz mono at about −23 LUFS, beside the loop of the bot, in 1 minute at most. It takes the first audio stream of an mp3, Ogg (Vorbis or Opus), FLAC, wav, AAC, MP4 or M4A (AAC or ALAC), Matroska or WebM file, decodes no picture, and opens no other file. With the module, it runs in a sandbox: see [SECURITY.md](SECURITY.md#calls). When ffmpeg cannot make music of the file, the chat says quietly `Could not play <name>: not an audio file that can be played`. The journal says why, with `<file>` in place of the path of the copy.
- The call plays the first 10 minutes. The chat says quietly `▶️ <caption or name> (m:ss) in the call`, or `(the first 10:00)` for a longer file. The call says nothing.
- The music plays under the voice. The voice of the bot, its tones and your speech make it play at a quarter of its volume.
- When you speak over the bot, the voice stops as [Speaking](#speaking) says. The music plays on. The music is not the bot's speech: speech over the music alone stops nothing.
- While there is music, only a sound 10 dB louder than the echo of what the call plays starts an utterance: the gate of `call.echoCoupling`. So music that comes back through your microphone does not become a prompt. With an earbud, the echo is small.
- The music counts as something that the call plays: "okay", "ok" and "yeah" are fillers. See [Hearing](#hearing).
- What you said is heard over the music when it started while the music played, or up to 1 s after it paused or stopped. Such words are no key and no command, except "stop", which always stops the agent: the chat shows them quietly, then `Not sent: I heard it over the music. Say it again when the call is quiet.` As words, they go to the agent that plays the music, as a prompt.
- While the agent of the call waits on a choice, the music pauses. It plays on once the choice ended, unless you paused it. "resume the music" then says quietly `The music waits for your answer.` Words heard over the music answer no choice: the chat shows them, then the same notice.
- One file plays at a time. A new file replaces the music, and a file that ffmpeg still makes for the same call.
- While there is music, say "pause the music" to pause it, "resume the music" or "play the music" to play it on from there, and "stop the music" or "music off" to stop it. Each phrase goes alone, after the pause that ends what you say. The call plays the tone of a line of the bot, and the chat shows the phrase quietly: `🗣️ <what you said> → pause the music`, `resume the music` or `stop the music`.
- "stop" alone stops the agent, as always, and also stops the music. "pause", "resume" and "play" alone go to the agent as words.
- The music plays only while the call talks to the agent that played it. When the call talks to another agent, or to none, as after `!attach` or when the agent is gone, the music stops, and the chat says quietly `The music stopped: the call talks to another agent.` Words heard over the music then go to no agent: the chat shows them, then the same notice.
- The music ends when the call ends, or when the helper starts again: the chat then says quietly `The music stopped: my audio connection started again.` While someone beside you is in the call, nothing plays: the chat says quietly `Could not play <name>: someone else is in the call`.
- When the helper cannot play the music, the chat says quietly `Could not play <name>: the call could not play it`.
- The journal says `<room or pane> call music <ms>` when the music starts, and `<room or pane> call music paused`, `resumed`, `stopped`, `ended` or `failed`. It never shows the name.
- The record gets no line for the music, or for a word to it.

### Keyword mode

In keyword mode, a call hears you only after the keyword of its agent, such as "Hey Nora". Use it for a call that stays up all day, with one earbud in, among other people.

```nix
programs.herdr.matrix.agents.nora.call.keyword = "Hey Nora"; # default: null
```

- `call.keyword` is two to four words of English letters. Evaluation fails with one word, with more than four, or with other characters. "Hey" and a name works well. A name with a common spelling is heard best.
- `!listen keyword` sets keyword mode, `!listen open` sets the open microphone, the default. The mode is for all calls, and stays after a restart of the bot. `!listen` alone says the mode. The modes line of `!agents` and `!help` shows `listen open` or `listen keyword`.
- `!listen keyword` works once `call.enable` is set and an agent has `call.keyword`. `!listen open` works whenever `call.enable` is set. Without a keyword in the configuration, a call hears all you say, also when the state of the bot still says keyword mode.
- A call in an own chat hears the keyword of that agent. A call in the main chat hears the keyword of the agent it talks to: the attached one, or the only one when none is attached. When that agent changes, by `!attach`, `!new`, an agent that ends or one that starts, the call gets the keyword of the new one. An agent ends for this once it is missing from herdr's list for three looks and a minute. `!attach` changes the keyword at once.
- `!listen keyword` is refused while the agent of a call has no keyword: `Not changed: <agent> has no keyword. Set its call.keyword.` When the call then talks to such an agent, it hears nothing. The chat says `Keyword mode, but <agent> has no keyword: I hear nothing. Type !listen open.`, and the call says "Keyword mode, but <agent> has no keyword. I hear nothing now." When the call has no agent, the chat says `Keyword mode, but the call has no agent: I hear nothing. Type !listen open.`, and the call says "Keyword mode, but the call has no agent. I hear nothing now."
- Until you say the keyword, the call is asleep. The helper hears only the keyword. It keeps the last 2 s of your audio in memory, for the keyword. It writes no file, and the bot gets no line of it.
- When you say the keyword, the helper plays the wake, two rising notes, at once. The window opens. What you say from the start of the keyword on goes to the agent, as in an open call. "Hey Nora, run the tests" in one breath works. The bot takes the keyword off the start of what whisper heard, so the agent and the record do not get it. In the first utterance after the wake, the name alone is enough: "Hi Nora, stop" gives "stop".
- The window closes after `call.followUp` seconds (8 s by default) in which you do not speak and the call plays no sentence or cue. The music does not keep it open. It also closes when you say "that's all", "thanks, that's all", "go to sleep" or "stop listening" alone. The helper then plays the sleep, one soft low note.
- After the call said the answer to what you said in the window, the window opens again for `call.followUp`, with one soft note, so you can reply without the keyword. An answer to a typed prompt, to a timer or to a prompt from outside the call opens no window, and neither does an answer that the call did not say whole.
- The windows after one keyword share 2 minutes. The time asleep while the agent works does not count. When the 2 minutes are over, the window closes, and only the keyword opens it again.
- While the call is asleep and plays anything, a sentence, a cue, a tone or music that is not paused, the spotter hears nothing. It hears nothing for 0.5 s after the last of it played, which is up to 0.1 s after the helper gave it to the call: the echo of the call. Then it starts afresh. So the bot's own voice and the music cannot wake the call. The call says an answer as the agent wrote it, also a keyword in it.
- The bot also checks each wake against what every call played. A wake while a call plays, or up to 1.5 s after a sentence, cue or music played to its end, or after the bot paused or stopped the music, such as for a choice, can be the late echo of the call, for example through a Bluetooth speaker. The bot puts the call back to sleep at once: you hear the wake, then the sleep. Nothing of it is heard, sent or recorded. The helper drops the speech under way unwritten. An utterance that it wrote before the sleep came, the bot deletes unheard. So the bot ignores a keyword that ends within 1.5 s after the call stopped by itself: say it again. After the answer to what you said in a window, the window opens without the keyword anyway. What you stopped, by your speech or a word to the music, and the sleep, get no such time: only the helper's 0.6 s below.
- To speak while the call is asleep and plays, talk over it first, then say the keyword:
  - Speech over the call for more than 0.6 s, the pauses not counted, stops the voice, drops what waits to play, and pauses the music. Only speech 10 dB louder than the echo of the call counts, the gate of `call.echoCoupling`, as in [Speaking](#speaking).
  - The helper writes nothing of that speech, and whisper hears nothing. So it is no command and no prompt: it only stops the call.
  - The rest of the answer goes to the chat at once as a quiet notice, and so do the later messages of that turn. Your next prompt to the agent has no cut mark. Say "resume the music" to play the music on.
  - 0.6 s after the call stopped, the spotter hears again: say the keyword.
- You change the mode by voice too, with the whole utterance only:
  - To keyword mode: "listen keyword", "keyword mode", "keyword on", "keyword only", "you need a keyword", "change the settings so that you need a keyword".
  - To the open microphone: "listen open", "open mic", "open microphone", "keyword off", "no keyword", "you don't need a keyword", "listen to everything". In keyword mode, the same utterance must start with the keyword: "Hey Nora, open microphone". Without it, also in a window after an answer, the bot refuses: `Not changed: say <keyword> first to open the microphone.` The call says "Say <keyword> first."
  - The call answers "Keyword mode. Say <keyword> first." or "Open microphone. I hear all you say." A sentence about the keyword, such as "explain how the keyword works", goes to the agent.
  - While the call plays a sentence of the bot or music, the bot refuses a spoken change: `Mode not changed: say it again when the call is quiet.` The voice of the agent could say the words. The agent has no command for the mode.
  - The bot also refuses a spoken open microphone, with the same notice, when any call played anything from 3 s before the utterance to 0.5 s after it. Every call counts, as the mode is for all calls. That is a sentence, a line of the bot, a cue, the failure tone, the sleep, the follow-up note or music, each up to 1 s after it ended. The utterance is its wav: from 0.2 s before your first sound to 0.2 s after your last. The wake does not count: it plays inside the utterance that your keyword starts. This holds also when whisper hears it after the call is quiet again, and after you hung up. In the call, the bot then plays the failure tone, which also counts as output. So after any sound of the call, wait 5 s before you say "Hey Nora, open microphone". The keyword does not change it: the bot's own voice can say the keyword, and whisper can hear "micro-phone" as "microphone".
- `call.keywordThreshold` (0.25 by default) is the score at which the call hears the keyword. Raise it when the journal shows `call woke` with nothing heard after it. Lower it when the call misses the keyword.
- The spotter is the open-vocabulary English keyword spotter of sherpa-onnx, `sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01` (Apache-2.0). The build fetches it and makes the tokens of each keyword. It uses about 2 % of one CPU core while the call is asleep.
- The journal says `<room or pane> call woke`, `<room or pane> call woke on its own output`, `<room or pane> call slept <quiet, limit or bot>`, and `<room or pane> call heard the end` for an end phrase. It never shows the text. A mode in the state of the bot that is not `open` or `keyword` is open, and the journal says `state: listen <value> is not open or keyword; it is open`.

### Files and journal

- The helper writes each utterance to a directory of the call, `calls/<id>` in the files directory, one for each join (see [Troubleshooting](#troubleshooting)). The bot writes there what it says, and the music.
- The bot removes each file after use, and the directory when the call ends. At start, it removes `calls` whole, and `play`, where it keeps the copies of the files to play. A copy goes once ffmpeg made music of it, or when a newer file takes its place.
- The module runs the helper in a bubblewrap sandbox: it writes only in `calls`, and reads the Nix store and what TLS needs. The module sets the bot's `XDG_CACHE_HOME` to `xdg.cacheHome`, so `calls` is where the sandbox has it. See [SECURITY.md](SECURITY.md#calls).
- The bot refuses an utterance that is not a regular file in that directory, and logs `error: <room or pane> call: <path> is not a file in <directory>`.
- The journal says these lines, with the length in characters. It never shows the text.
  - `<room or pane> call heard <length>` for each utterance
  - `<room or pane> call said <length>` for each answer that the call played to its end
  - `<room or pane> call barge-in` when you spoke over the bot
  - `<room or pane> call hushed <ms> coupling=<dB> gate=<dB> now=<dB> level=<dB> margin=<dB>` when the helper stopped the bot: `<ms>` is your voiced time since you started to speak over it, the echo of the bot too; `coupling` is how far below what it played the helper takes its echo to be, `gate` the level that your speech passed, `now` the gate of what played ducked, or `-` when it did not, `level` the level of your steps that passed it, and `margin` their mean margin over the gate that each used
  - `<room or pane> call quieted <ms> coupling=<dB> gate=<dB> level=<dB>` when the helper stopped the bot and paused the music while the call was asleep in [keyword mode](#keyword-mode): `<ms>` is your loud time over it, and the rest as for `call hushed`
  - `<room or pane> call hushed on its own voice twice` when the helper stopped the same text twice on the bot's own voice: the bot drops it to the chat
  - `<room or pane> call turn: <stages>` once for each turn that the call started. See [Times of a call turn](#times-of-a-call-turn).

### Times of a call turn

The journal line of a turn is:

```text
<room or pane> call turn: detect=<ms> pickup=<ms> convert=<ms> cut=<ms> whisper=<ms>+<ms> load=<ms>+<ms> wait=<ms> deliver=<ms> first=<ms> end=<ms> sure=<ms> voice=<ms>/<ms> sound=<ms> answer=<ms> total=<ms>
```

- The bot logs it once the voice made the sentences of the answer and the first of them went to the helper, also when it waited while you spoke. It logs it at the end of a turn that the call does not say, and when the answer was dropped before it went.
- `-` marks a stage that did not come: no sound when the call said nothing of the turn, and no answer when the answer was the progress already said, or was dropped.
- `detect` and `pickup` are of the last utterance of the prompt. `convert` and `cut` add up its utterances; `whisper` and `load` list them. Only the last run of whisper is in `wait`.

| Stage | What it measures |
|---|---|
| `detect` | From the end of your speech to the `heard` line of the helper: 0.7 s of silence and the write of the wav |
| `pickup` | From the `heard` line to the bot's read of it |
| `convert`, `cut` | The runs of ffmpeg: 0 in a call |
| `whisper` | Each run of whisper, by the whisper server or whisper-cli, joined by `+`. `!` marks a run that failed and ran again: on the whisper server, with a VAD model that failed, or on a GPU that failed |
| `load` | The load time that each run of whisper-cli that worked printed, joined by `+`: the model, and the GPU. A run of the whisper server has none: `-` when the server heard all runs |
| `wait` | From the end of your speech to the prompt to herdr |
| `deliver` | From the prompt to herdr to the cue |
| `first` | From the cue to the first message of the turn that the bot read |
| `end` | From the cue to the end of the turn |
| `sure` | From the poll that last saw the agent stop after it took the prompt to the end of the turn |
| `voice` | The time of the voice server for the first sentence, and for all. For a first sentence that streams, the time to its first audio |
| `sound` | From the cue to the first sentence of the turn sent to the helper: of the progress message that the call says, or of the answer. A sentence that streams goes once its wav holds its first audio. You hear the turn from here |
| `answer` | From the cue to the first sentence of the answer sent to the helper. `-` when the answer is the progress message that the call said already |
| `total` | From the end of your speech to the first sentence of the turn sent to the helper: `wait`, `deliver` and `sound` |

herdr may show the agent idle for a moment after the prompt. A stop counts only once the record shows that the agent took the prompt, or the [hooks](#hooks-of-claude-code) report the end of the turn.

herdr may tell the end of a turn before the agent wrote its last message. When the poll that sees the end finds no new message, the bot reads the record again 150 ms later in that poll, and the turn ends then. `sure` shows that wait. A turn whose hooks report its end, with the last message, ends at the first poll that sees the stop, without that wait.

### Helper protocol

The bot and the helper exchange JSON lines: the bot writes to the helper's stdin, the helper writes to its stdout. Each line is one object.

| Line | Direction | Fields | What follows |
|---|---|---|---|
| Join | Bot to helper, the first line | `url`: the media server. `token`: the token of the media server. `owner`: the start of the owner's identity, `<user id>:`. `dir`: the directory of the call's audio. `echo_coupling`: `call.echoCoupling`, from −40 to 0; −15 without it. `listen`: `"open"` or `"keyword"`; open without it. `keyword`: the tokens of the keyword of the call's agent, or `null`. `keyword_model`: the directory of the keyword model, or `null`. `keyword_threshold`: `call.keywordThreshold`, from 0 to 1; 0.25 without it. `follow_ms`: `call.followUp` in ms, from 2000 to 60000; 8000 without it. `hush_ms`: `call.hush` in ms, from 100 to 600; 250 without it | The helper joins the room and hears only the owner. In keyword mode it starts asleep; without a keyword or a model that loads, it hears nothing |
| Say | Bot to helper | `say`: the path of a wav in `dir` | The helper plays the files in order. A wav whose data size is `0xFFFFFFFF` still grows: the bot writes it as the voice makes it, 16-bit mono with a header of 44 bytes. The helper plays what is there, and silence while more is to come. The wav ends once the bot set its sizes |
| Cue | Bot to helper | `cue`: `"working"`, `"failed"`, `"notice"` or `"done"` | The helper plays the cue, the failure tone, the tone of a line of the bot, or the done note of a step: one soft note, lower and longer than the note of the follow-up |
| Music | Bot to helper | `music`: the path of a wav in `dir` | The helper plays the wav as the music, under the Say wavs and the cues, in place of the music before. See [Music](#music) |
| Music control | Bot to helper | `music`: `"pause"`, `"resume"` or `"stop"` | The helper pauses the music and keeps its place, plays it on from there, or drops it |
| Hush | Bot to helper | `hush`: `true` | The helper stops the Say wav or the cue that plays and drops its queue. It writes no `said` for those wavs. The music plays on |
| Listen | Bot to helper | `listen`: `"open"` or `"keyword"`, `keyword`: tokens or `null` | The helper hears all, or goes asleep until the keyword. In keyword mode it ends the utterance under way first. In keyword mode again, it takes the new keyword and keeps the window as it is |
| Sleep | Bot to helper | `sleep`: `true` | The helper drops the utterance under way unwritten and writes `lost`, or `fizzled` for a sound that was not speech yet. It closes the window with the sleep, and writes `slept` with `bot`. Asleep, it does nothing |
| Follow | Bot to helper | `follow`: `true` | The bot said the answer to a prompt of the window. The window opens with one soft note, or stays open, for `follow_ms`. The windows since the keyword share 2 minutes: once they are over, the window stays closed. Without a keyword, nothing |
| Quit | Bot to helper | `quit`: `true` | The helper stops what it plays, leaves the room and exits. A closed stdin does the same |
| `joined` | Helper to bot | `event`, `room`, `identity`: the helper's own identity, `end_ms`: the silence that ends an utterance, `max_ms`: the longest utterance | The bot is in the call, logs the line and says so in the chat. A `heard` line without `end` ended `end_ms` before the bot read it |
| `participants` | Helper to bot | `event`, `count`: the participants beside the helper, the owner too, `strangers`: those of them whose identity does not start with `owner` | At the join, and when a participant comes or goes. With `count` above 1 or any `strangers`, the bot leaves the call, drops the `heard` lines that came with it, sends Hush and makes no more sentences. At 0 for 2 minutes, the bot leaves the call |
| `participant` | Helper to bot | `event`, `identity` | The helper receives the audio of this participant, the owner. The bot logs it |
| `rising` | Helper to bot | `event` | A sound of the owner rose above the noise, at its first 10 ms. A `speaking` or a `fizzled` line follows. Until then, the bot gives the agent nothing of what it keeps |
| `fizzled` | Helper to bot | `event` | The sound fell back before it became speech. The bot gives the agent what it keeps, once it is due |
| `speaking` | Helper to bot | `event` | The owner started to speak, after about 0.3 s of sound. A `heard` line of that utterance follows. Until then, the bot gives the agent nothing of what it keeps, and holds the Say lines of an answer. See [Hearing](#hearing) |
| `heard` | Helper to bot | `event`, `path`: the wav of one utterance in `dir`, `ms`: its length, `end`: the time of its last sound, `at`: the time of the line, both in ms since 1970 | whisper hears it. The wait for the owner's silence starts at `end`; without `end`, `end_ms` before the bot read the line. `end` and `ms` give the pause before an utterance that joins the kept text. See [Hearing](#hearing) |
| `lost` | Helper to bot | `event` | The utterance under way is lost: its wav could not be written. No `heard` line follows. The bot logs it, and waits no more for it. It does the same after an `error` line, and when no `heard` line comes within `max_ms` and 2 s of `speaking` |
| `barge_in` | Helper to bot | `event` | The owner spoke while the helper played a wav of a Say line, or a Say line came while he spoke. It follows the `speaking` line. The helper plays on at a quarter of the volume until the utterance ends, then at full volume. The bot holds its next sentences until the `heard` line of that speech. Speech over the cue alone stops the cue and gives no `barge_in`, and so does speech over the music alone |
| `hushed` | Helper to bot | `event`, `voiced`: his voiced ms since he started to speak over them, the echo too; `coupling`: how far below what it played it takes the echo to be, in dB; `gate`: the level his speech passed, and `level`: the level of his steps that passed it, in dB of full scale; `margin`: their mean margin over the gate, in dB; `now`: while ducked, the gate of what it played then, in dB; `at`: the time it stopped them, in ms since 1970 | The owner spoke over the wavs of Say lines long enough, the pauses not counted: `hush_ms` at a margin of 10 dB or more, 0.6 s at none, a straight line between. A step counts only when it is 10 dB louder than the echo of what the helper played. See [Speaking](#speaking). It follows the `barge_in` line. The helper stopped the Say wav that played and dropped its queue, as for Hush. The bot keeps the wavs until the `heard` line of that speech, then gives them again or drops the rest of the answer. See [Speaking](#speaking) |
| `quieted` | Helper to bot | `event`, `voiced`: his ms 10 dB louder than the echo since he started to speak over it, `coupling`, `gate`, `level` and `at` as for `hushed` | In keyword mode, while asleep, the owner spoke over what the helper plays for more than 0.6 s, the pauses not counted. The helper stopped the Say wav or cue that played, dropped its queue and paused the music. It wrote nothing of that speech, and no `heard` line follows. The bot drops the rest of the answer to the chat at once, with no cut mark, and marks the music paused. What played ends at `at` for the check of a wake; without `at`, or with an `at` later than its read, at the read. So it is for `hushed`. See [Keyword mode](#keyword-mode) |
| `said` | Helper to bot | `event`, `path`: a wav of a Say line | The wav played to its end. The bot removes it |
| `failed` | Helper to bot | `event`, `path`: a wav of a Say line | The helper cannot read or play the wav. The bot removes it, and posts the answer it is of as a message that notifies |
| `music_ended` | Helper to bot | `event`, `path`: the wav of a Music line | The music played to its end. The bot removes the wav |
| `music_failed` | Helper to bot | `event`, `path`: the wav of a Music line, `reason`: `"stranger"` when someone beside the owner is in the room | The helper cannot read the wav, or it dropped the music because someone beside the owner is in the room. The bot removes the wav and says why in the chat |
| `error` | Helper to bot | `event`, `message` | The bot logs it. Before `joined`, the join failed, and the bot tries again. After a failure that ends the helper, the bot leaves the call |
| `reconnecting`, `reconnected` | Helper to bot | `event` | The media server lost the helper, and the helper joins again on its own. The bot logs it |
| `not_listening` | Helper to bot | `event` | The media server rates the connection of each participant of the owner as lost, so he may not hear the helper. The bot logs it, and posts the answers to the chat too. See [Speaking](#speaking) |
| `listening` | Helper to bot | `event` | After `not_listening`: a participant of the owner has a connection that is not lost, or a new one joined. The bot logs it, and posts the next answers only when the call does not say them whole |
| `quality` | Helper to bot | `event`, `participant`: the identity of a participant of the owner, `quality`: `excellent`, `good`, `poor` or `lost` | The media server rated the connection of that participant anew. The helper writes the line only when that rating changed, or for the first rating after the participant joined. The bot logs it |
| `woke` | Helper to bot | `event`, `at`: the time the helper heard the keyword, in ms since 1970 | In keyword mode, the owner said the keyword, and the window opened with the wake. The lines of his speech from the keyword on follow. The bot logs `call woke`. When `at` is in a span of what a call played, or 1.5 s after it, the bot sends Sleep, drops each `heard` until `slept`, and logs `call woke on its own output`. So it does for a `woke` without `at`, or with an `at` later than its read |
| `slept` | Helper to bot | `event`, `why`: `quiet` after `follow_ms` of quiet, `limit` once the windows since the keyword lasted 2 minutes, `bot` after a Sleep line | The window closed with the sleep. An utterance under way at the limit comes before it as `heard`. The bot logs `call slept <why>` |
| `spotter_failed` | Helper to bot | `event`, `message` | In keyword mode, the spotter cannot load: the keyword model is missing or unreadable, or the keyword has a token that the model does not know. The helper hears nothing. The bot logs the line, and once a call the chat says `Keyword mode, but the call cannot hear the keyword: I hear nothing. Type !listen open.`, and the call says "Keyword mode, but I cannot hear the keyword. I hear nothing now." |
| `left` | Helper to bot | `event` | The helper left the room. The bot starts a new helper once, else leaves the call. See [Joining](#joining) |

- The helper ignores a line that is not JSON, or that is none of Say, Cue, Music, Hush, Listen, Sleep, Follow and Quit, such as `{"cue": "other"}`, `{"music": "music-1.wav"}`, `{"listen": "other"}` or `{"quit": false}`.
- A join line whose `follow_ms` or `keyword_threshold` is out of its bounds gives an `error` line, and the helper exits with code 1. A spotter that cannot load gives a `spotter_failed` line, and the helper hears nothing in keyword mode. A Say line whose wav the helper cannot read or play gives an `error` line and a `failed` line. A Music line whose wav it cannot read gives an `error` line and a `music_failed` line.
- A join line that the helper cannot read, one with an empty `owner`, or one whose `url` is not `wss://` and not `ws://` to this host, gives an `error` line, and the helper exits with code 1.
- The bot logs each line of the helper that it does not act on as `<room or pane> call helper: <line>`: `joined`, `participant`, `error`, `reconnecting`, `reconnected`, `quality`, `left`, `participants` of 1 or less, an unknown event, an event without a field it needs, and a line that is not JSON.
- The bot ignores a `said` line whose path it did not give the helper. It refuses a `heard` path that is not a regular file in `dir`. See [Files and journal](#files-and-journal).

## Record of the turns

The bot can keep a local record of each turn through it: what you say or write to an agent, the prompts from the machine, and the answers:

```nix
programs.herdr.matrix.record = {
  enable = true; # default: false
  keepDays = 30; # default: null, which keeps each line until you delete it
};
```

- The record is in `$XDG_STATE_HOME/herdr-matrix/record`, `~/.local/state/herdr-matrix/record` by default. Each month has a file, `YYYY-MM.jsonl`, by the time in UTC.
- It holds what you say in a call or a voice message, what you write, the captions and names of the files you send, and the prompts from the machine. A command, an edit, a deletion and a reaction get no line. The record holds no audio and no content of a file.
- Each line is one JSON object:

  | Key | Value |
  |---|---|
  | `at` | The time in UTC, as RFC 3339: `2026-12-02T10:30:15Z` |
  | `turn` | The id of the turn: what you said and its answer have the same id |
  | `medium` | `call`, `voice`, `text` (written, or files), or `machine` (a prompt from the machine) |
  | `agent` | The name of the agent, as herdr last listed it; `null` when no agent is attached |
  | `cwd` | The folder of the agent; `null` when herdr names none |
  | `event` | `heard` for what you said or wrote, or the prompt from the machine; `answered` for the answer |
  | `text` | What whisper heard, what you wrote, or the prompt; or the last message of the answer |
  | `became` | On a `heard` line, when the words became a key or a command: that key or command |
  | `words` | On a `heard` line of a call or a voice message, when whisper gave times: each word as whisper heard it, with `start` and `end` when whisper gave them, in ms from the start of the recording, or of the first utterance of the prompt that has a time. Inside a segment of whisper, the times are approximate |
  | `message` | On a `heard` line of a voice message: the id of its Matrix event |
  | `pauses` | With `words`: each pause of more than 0.5 s between two segments of whisper, two stretches of a voice message or two utterances of a call, as `after`, the index of the word in `words` before it, from 0, and `ms`, its length. A pause inside a segment is not in it |

- The `at` of a `heard` line is when the bot acted on what you said: in a call, after your silence.
- A prompt that joins utterances of a call has one `heard` line. Its `words` have one time line, from the start of the first utterance that has a time. `words` and `pauses` go only to the record: not to the agent and not to the journal.
- The answer of a turn without text is `Done.`. A turn that ends on `NOOP` or with the screen gets no `answered` line.
- A turn that the call says and that ends on a choice gets the read-out of the choice as an `answered` line. The answer after the choice gets one more `answered` line with the same turn.
- What you say starts a turn of its own in the record, also a key. The answer after a spoken key has the turn of that key.
- With `keepDays`, the bot removes the lines older than that many days, at its start and then each hour. A file that then holds no line goes too.
- When the bot cannot write the record, the turn goes on. The journal says `error: record: <why>`, and the chat says once a run, quietly, `Could not record what you said: <why>`.
- A line that the bot cannot write whole, as on a full disk, leaves no part in the file. The removal of old lines writes the new file to disk before it replaces the old one, and removes what an earlier removal that stopped left.
- `herdr-matrix backfill` records again the voice messages that the record lacks. It reads the history of the main chat and of the own chats that are open, as far back as the homeserver keeps it, downloads each of your voice messages, and hears it with whisper again. Each gets a `heard` line at the time you sent it, with its `message`, `words` and `pauses`. `agent` and `cwd` are those of the own chat, or `null` in the main chat. It sends nothing to the chat and changes no state of the bot.
  - It skips a voice message whose event a line holds. It also skips one sent at or after the first line without a `message`: the record holds the voice messages from then on. So a second run writes nothing twice.
  - It skips a voice message when a line without a `message` has the same text and was written up to 5 minutes after it was sent: the bot heard it then.
  - With `keepDays`, it skips a voice message older than that many days.
  - It adds the new lines of each chat at the end of their month files, in the order of their times, once it has read that chat. It skips a line whose voice message the bot recorded meanwhile.
  - It uses the whisper server of the bot. While it runs, an utterance of a call or a voice message may wait for the server and time out: run it outside a call.
  - The bot, a backfill and the removal of old lines take turns on the file `lock` in the folder of the record, so that none loses a line of another.
  - With the module, run `systemctl --user start herdr-matrix-backfill`; the unit has the settings of the bot. `journalctl --user -u herdr-matrix-backfill` shows how many it recorded, and each one it could not hear. It needs `record.enable` and `transcribe.enable`.
- The journal never shows the text of the record. [SECURITY.md](SECURITY.md#record-of-the-turns) says who can read it.

## Settings

### Bot and own chats

These options of `programs.herdr.matrix` set the bot and the own chats:

| Option | Default | What it sets |
|---|---|---|
| `displayName` | `"herdr"` | The display name of the bot |
| `avatar` | The herdr logo, `assets/logo.png` in the source of `programs.herdr.package` | The picture of the bot, a PNG |
| `ownChat.prefix` | `true` | Puts `displayName` before the agent's name in the name of the user of an own chat, as `herdr · repo`. An agent's `prefix` replaces it |
| `ownChat.avatar` | `avatar` | The picture of the user of an own chat, a PNG. An agent's `avatar` replaces it |
| `workspace` | `~/Workspace` | The folder whose folders `!new` lists and starts agents in |
| `typingHold` | `20` | How long, in seconds, the agents' messages in a chat wait at most while you type there. `0` holds none. See [Messages and answers](#messages-and-answers) |
| `package` | `pkgs.callPackage ./nix/packages/herdr-matrix { }` | The herdr-matrix package. It is in `home.packages`, so `herdr-matrix` works in an agent's pane |

### Voice and calls

These options of `programs.herdr.matrix` set voice messages, spoken answers, calls and the record of the turns. Each option links to its section.

| Option | Default | What it sets |
|---|---|---|
| [`transcribe.enable`](#voice-model) | `false`: voice messages are refused | Transcribes voice messages and calls |
| [`transcribe.model`](#voice-model) | `ggml-large-v3-turbo-q5_0.bin` | The whisper.cpp model |
| [`transcribe.language`](#voice-model) | `"auto"`: whisper detects the language | The language, as `whisper-cli -l` takes it |
| [`transcribe.vocabularyFile`](#voice-model) | `null` | A file of words that whisper hears badly, such as names |
| [`transcribe.vad`](#voice-model) | `ggml-silero-v6.2.0.bin` | A Silero VAD model, so whisper hears only speech. Calls need it |
| [`transcribe.markUnsure`](#voice-messages) | `true` | Marks an unsure word as `[word?]` |
| [`transcribe.package`](#voice-model) | `pkgs.whisper-cpp`, the Vulkan build with `transcribe.gpuDevice` | The whisper.cpp build |
| [`transcribe.gpuDevice`](#voice-model) | `null`: `whisper-cli` chooses | The GPU that whisper uses, by its number. Selects the Vulkan build |
| [`transcribe.keepLoaded`](#voice-model) | `call.enable` | Keeps the model loaded in `herdr-matrix-hear` |
| [`speak.enable`](#spoken-answers) | `false` | Spoken answers, and answers said in a call |
| [`speak.model`](#spoken-answers) | `phonon-31m-en-q8_0.gguf` | The Phonon model, a GGUF file |
| [`speak.voice`](#spoken-answers) | Harper | The voice, a file of Phonon's voices |
| [`speak.threads`](#spoken-answers) | `8` | The CPU threads of the voice server |
| [`speak.package`](#spoken-answers) | `pkgs.callPackage ./nix/packages/audio-cpp { }` | The audio.cpp build |
| [`call.enable`](#calls) | `false` | Joins the calls that you start. Needs `call.livekitServiceUrl`, `transcribe.enable` and `transcribe.vad` |
| [`call.package`](#helper-protocol) | `pkgs.callPackage ./nix/packages/herdr-matrix-call { }` | The helper that carries the audio of a call |
| [`call.livekitServiceUrl`](#joining) | `null` | The authorization service of the media server, as your call names it: `https://`, or `http://` on this host. The bot sends an OpenID token there only |
| [`call.silence`](#hearing) | `1.5` | The pause in seconds that does not end a turn in a call: 0.7 to 10 |
| [`call.unfinishedSilence`](#hearing) | `3` | The same when the text ends with no full stop: 0.7 to 10, and not less than `call.silence` |
| [`call.echoCoupling`](#speaking) | `-15` | How far below what the bot plays its echo comes back in your audio, in dB: −40 to 0 |
| [`call.hush`](#speaking) | `0.25` | How long speech 10 dB or more over the echo takes to stop the bot, in seconds: 0.1 to 0.6 |
| [`call.followUp`](#keyword-mode) | `8` | In keyword mode, the quiet in seconds that closes the window: 2 to 60 |
| [`call.keywordThreshold`](#keyword-mode) | `0.25` | The score at which the call hears the keyword: 0 to 1 |
| [`record.enable`](#record-of-the-turns) | `false` | A local record of each turn: what you say or write, the prompts from the machine, and the answers |
| [`record.keepDays`](#record-of-the-turns) | `null`: a line stays until you delete it | The days the record keeps a line. Needs `record.enable` |

### Per agent

`programs.herdr.matrix.agents.<id>` holds the settings of one agent: the agent that herdr reports in the folder `cwd`. An agent has four identifiers:

| Identifier | Example | What it names |
|---|---|---|
| Attribute name `<id>` | `assistant` | The units `herdr-matrix-prompt-<id>-<name>`. For a confined agent, also its command `herdr-matrix-agent-<id>`, its directories and its socket |
| `cwd` | `~/Workspace/assistant` | Which herdr agent the settings apply to: the agent that works in this folder |
| `displayName` | `Kate` | The display name of the user of its own chat (`!chat`) |
| herdr's name | As `!agents` shows it | The agent in `!attach`, `!agents` and `herdr-matrix prompt` |

- `cwd` is an absolute path. A trailing `/` is ignored. Each agent has its own folder.
- `displayName`, `prefix` and `avatar` set the user of the agent's own chat (`!chat`). Unset, `prefix` and `avatar` are `ownChat.prefix` and `ownChat.avatar`.
- `chat`, on by default, opens the agent's own chat when the bot starts the agent. See [Own chats](#own-chats). With `chat = false`, you reach the agent through the main chat, and `!chat` opens its own chat.
- `autostart = true` starts the agent when the bot comes up and no agent works in `cwd`.
  - The bot starts it as `!new` does. The main chat stays attached as it is.
  - The bot starts the agent once in a run of the bot. It does not start it again after the agent exits, or after a start that fails.
  - When `cwd` is missing, the bot logs it and does not start the agent.
- Each `prompts.<name>` is a user service and timer `herdr-matrix-prompt-<id>-<name>`. See [Prompts from the machine](#prompts-from-the-machine).
- `wakes.enable`, on by default, lets the agent set prompts to itself with `herdr-matrix wake`. A confined agent needs `sandbox.allow.wake` too. See [Wakes](#wakes).
- `status.enable`, on by default, lets the agent keep a pinned status message with `herdr-matrix status`. A confined agent needs `sandbox.allow.status` too. See [Status](#status).
- `poll.enable`, on by default, lets the agent ask you a single choice as a poll with `herdr-matrix poll`. A confined agent needs `sandbox.allow.poll` too. See [Polls](#polls).
- `call.keyword` is what you say first in a call with the agent in keyword mode. See [Keyword mode](#keyword-mode).
- `hooks = true`, off by default, makes Claude Code report the begin and the end of each turn to the bot. Only for `kind = "claude"`. See [Hooks of Claude Code](#hooks-of-claude-code).
- `kind` and `sandbox` are in [Agent kinds](#agent-kinds) and [Confined agents](SECURITY.md#confined-agents).

```nix
programs.herdr.matrix.agents.assistant = {
  cwd = "${config.home.homeDirectory}/Workspace/assistant";
  displayName = "Kate"; # default: herdr's name for the agent
  prefix = false; # default: ownChat.prefix
  avatar = ./kate.png; # default: ownChat.avatar
  chat = false; # default: true
  autostart = true; # default: false
  call.keyword = "Hey Kate"; # default: null
  hooks = true; # default: false
  wakes.enable = false; # default: true
  status.enable = false; # default: true
  poll.enable = false; # default: true
  prompts.wake = {
    text = "Check the mail. When nothing is new, answer NOOP only.";
    onCalendar = "hourly";
  };
};
```

## Prompts from the machine

A program on the same machine, such as a systemd timer, prompts an agent through the running bot:

```sh
herdr-matrix prompt <agent> <text>...
herdr-matrix prompt --cwd <dir> <text>...
```

- The command queues the prompt and exits. It names the agent like `!attach`, or by its working directory.
- The bot hands the text to the agent as written, without `[Matrix]`, after a first line of `[chat]`: the agent's guide tells it that you read the answer and its questions in the chat. A slash command has no first line. The bot posts the last message of the turn in the agent's own chat, else in the main chat.
- While the bot is in a call in that chat, the first line is `[call]`, and the call says the last message at a quiet moment. See [Speaking](#speaking).
- While the agent works or waits on a choice, the prompt waits in the queue. It waits too while the last message of a turn from the chat is not posted yet. The bot hands it over when the agent is idle, and drops it 10 minutes after it was queued.
- While prompts wait, the bot looks at the queue once per poll (3 s).
- Prompts with the same text for one agent that wait together go as one prompt.
- The bot drops the prompt when the name matches no agent or several.
- A prompt that waits stays in the queue over a restart of the bot.
- When herdr fails to take the prompt, it goes back to the queue. A prompt that cannot go back to the queue waits in memory. The journal says so once.
- Home Manager puts the binary on your `PATH`. A systemd unit, whose `PATH` is not yours, uses `${config.programs.herdr.matrix.package}/bin/herdr-matrix`.

## Wakes

An agent sets prompts to itself for later. The bot keeps them, and gives each as a [prompt from the machine](#prompts-from-the-machine):

```sh
herdr-matrix wake at <when> <text>...
herdr-matrix wake every <when> <text>...
herdr-matrix wake list
herdr-matrix wake cancel <id>
```

- `<when>` is a systemd calendar expression (`man systemd.time`), as for `prompts.<name>.onCalendar`, in the time of the machine. Examples: `"2026-12-24 09:00"`, `"Mon..Fri 08:00"`, `hourly`. Quote it when it has a space.
- `at` comes once, at the next time of the expression. `every` comes at each time. A repeating wake comes at most every 15 minutes: it skips each time closer than that to the time before. When the wake is set, the bot refuses an expression whose next two times are closer, and one that comes only once.
- The command works only in a herdr pane: the bot finds the agent by `HERDR_PANE_ID`, as for `herdr-matrix react`. A confined agent uses its own queue. See [Confined agents](SECURITY.md#confined-agents).
- `at` and `every` check the expression and the text at once, with `systemd-analyze calendar`. A refused one is one line on stderr with exit code 1. Then the command queues the wake with a new id, prints the id and exits 0. `cancel` queues the cancel and exits 0.
- The bot takes the queue within one poll (3 s), 5 entries at a time. It checks each entry again. After each change, it writes the list of the queue, `wakes.list`. `wake list` prints that list: each wake with its id, its expression, its next time and its text, and the entries refused since the bot started. In a pane, it shows the wakes of the folder that holds the working directory. When no wake has such a folder, it prints `No wakes for this folder.`, then the wakes of the other agents with their folders, under `Wakes of other agents:`.
- The bot refuses an entry when the agent has 50 wakes, the text is empty or longer than 2000 characters, a line of the text starts with `[Matrix]`, the expression is longer than 256 characters, is not valid or never comes, or the id is not valid or taken. A cancel of an id that is not a wake of the agent does nothing. The journal and the list say why.
- The bot keeps the wakes in its state. They outlive a restart of the bot and a reboot.
- When a wake comes, the bot queues its prompt as `herdr-matrix prompt --cwd` does, for the agent working in the folder of the agent that set it. While no agent or more than one works in that folder, as after a reboot before the autostart, the wake waits. After 24 hours, it comes all the same, and the bot drops its prompt; the journal says so. All rules of prompts from the machine apply: `NOOP` posts nothing, the prompt waits while the agent works or waits on a choice, and is dropped after 10 minutes.
- The prompt is `[Wake you set <time>] <text>`, with the time of the machine. A wake that comes more than a minute late, as after a stop of the bot or a wait for its agent, is `[Wake you set <time>, due <time>, late] <text>`. It comes once, also when it missed several times. A wake at a time then goes. A repeating wake comes next at its first time after now.
- The prompt gives no consent. The agent can only prompt itself.
- The text loses its control characters but line breaks and tabs, and the controls of text direction, so the agent's terminal gets plain text.
- `wakes.enable = false` stops the wakes of an agent. The bot refuses new ones, and drops each one when it comes.

## Status

An agent shows what it does in one pinned message of its chat:

```sh
herdr-matrix status <text>...
herdr-matrix status --clear
```

- The first status posts a notice, `<name> status: <text>`, in the agent's own chat, else in the main chat, and pins it. The pins already there stay.
- Each next status edits that notice in place. The default push rules of Matrix do not notify on an edit (`.m.rule.suppress_edits`). Whether Element X keeps an edit silent is not verified yet.
- `--clear` unpins the notice, then deletes it. The next status posts a new one. When the unpin or the deletion fails, the bot keeps the notice, and the next `--clear` tries again. It deletes no notice that it failed to unpin.
- The command works only in a herdr pane: the bot finds the agent by `HERDR_PANE_ID`, as for `herdr-matrix react`. A confined agent uses its own queue. See [Confined agents](SECURITY.md#confined-agents).
- The command checks the text at once. It refuses a text that is empty or longer than 2000 characters, or that has a line that starts with `[Matrix]`: one line on stderr with exit code 1. Else it queues the status and exits 0. It prints nothing.
- The bot takes the queue within one poll (3 s), 5 entries at a time, in order. Of the entries of one agent that it takes together, only the newest counts: the others make no edit. It checks each text again. The text loses its control characters but line breaks and tabs, and the controls of text direction. It shows as Markdown, as an answer does.
- The notice is a notice: clients do not push it. A new notice waits while you type in the chat, or while messages wait there for your typing. It stays in the queue, and comes at a later poll, after them. An edit or a clear goes at once, and lets nothing go.
- The bot keeps the notice of each agent in its state, by the id of its sandbox, else by its folder, not by its name: herdr numbers the names of agents in one workspace, and the numbers shift when one exits. So a status after a restart, or after the name changed, edits the same notice. Two agents in the main chat have a notice each. Two agents in one folder share one.
- When the agent's chat changes, as when it gets its own chat, the next status unpins and deletes the notice in the old chat, then posts one in the new chat. When an own chat ends, the bot unpins and deletes the notice there before it leaves, and forgets it also when that fails.
- When no agent of that sandbox or folder runs for 3 polls and a minute, the bot unpins and deletes its notice, as it ends an own chat. The journal says `status of "<owner>" cleared: <why>`. A notice that the bot cannot delete for good, as in a chat that it left, it forgets all the same, and the journal says why.
- When you delete the notice, the next status posts a new one and pins it in place of the deleted one. When you only unpin it, the next status edits it and leaves it unpinned.
- When a pin fails otherwise, as when the homeserver does not answer, the bot says nothing, and the next status tries the pin again. A pin that the bot made and you removed stays removed.
- To pin, the user who speaks in the chat needs the power level of `m.room.pinned_events`: the bot in the main chat, the user of the agent's own chat there. The bot creates the own chats, so it has that level there. In a room of version 12 or later, a creator that the power levels do not list may pin. In an older room, such a user has `users_default`. In a main chat that you created, give the bot the level, or the notice stays unpinned. When the level is too low, or the homeserver refuses the pin, the bot says so once in a run in that chat, quietly: `Could not pin the status: <why>. It shows unpinned.` The journal says `status not pinned in <room>: <why>`.
- The journal shows `<pane> status posted`, `edited` or `cleared`. A dropped entry shows as `status for "<pane>" dropped: <why>`, and a status that fails as `error: <pane> status: <error>`.
- `status.enable = false` stops the status of an agent. The bot drops its entries.

## Polls

An agent asks you a single choice as a poll in its chat:

```sh
herdr-matrix poll <question> <option>...
```

- The poll has 2 to 6 options, and you pick one. It goes to the agent's own chat, else to the main chat, where the question starts with the agent's name: `<name>: <question>`.
- The bot sends the event type `org.matrix.msc3381.poll.start`, which Element X sends and reads. Room versions without extensible events permit only the unstable types of MSC3381. The content holds the unstable block, the stable `m.poll` block, and the question with numbered options as text, for clients without polls. The id of each option is its number. The poll is disclosed: you see the votes while it is open.
- Your first vote goes to the agent as a note, as a reaction does: `[Matrix]` on the first line, then `Poll "<question>": <option>`. It starts a turn, and its answer comes to the chat. Once the note reached the agent, the bot ends the poll (`org.matrix.msc3381.poll.end`), with the text `The poll is closed. Answer: <option>`.
- While the agent waits on a choice, the note waits too, as other notes do, and the poll takes no other vote. The bot keeps the vote in its state. When the note does not reach the agent, the poll takes a vote again: herdr fails to send it, the note waits longer than 10 minutes, or the bot restarts, which loses the notes that wait. The bot does not send a vote that old by itself, as the choice may no longer hold: the chat says quietly `<name> did not get your vote. Vote again in the poll.`, except after a failure of herdr, which the chat says already.
- The bot reads votes in both forms, `m.poll.response` and `org.matrix.msc3381.poll.response`. It counts only a vote of yours, in the chat of the poll, for an option of the poll. It ignores a vote of anyone else, a vote after the end, a vote while one waits to reach the agent, and a vote with no option. You cannot change your vote: the first ends the poll. A vote that you delete does nothing: a deleted vote that comes does not count, and the deletion of a vote that counted does not reach the agent.
- A poll needs a chat without encryption. In an encrypted room, your vote comes as `m.room.encrypted`, which the bot cannot read: the chat says so, as for any encrypted message.
- A vote counts as your last activity in the chat for [Owner seen](#owner-seen).
- Your vote goes to the agent in the pane of the own chat, else in the pane that posted the poll. When that pane is gone, it goes to the one agent of the same sandbox, else of the same folder. When no such agent runs, the chat says quietly `<name> is not running; your vote was not sent. Vote again when it runs.` When several run, it says `<n> agents could take your vote in the poll of <name>; it was not sent.` The poll stays open in both cases, and the journal says `poll of "<owner>": vote not sent`.
- When herdr cannot list the agents at your vote, the chat says `Could not take the vote: <error>`, and the poll stays open for your next vote.
- The bot keeps each open poll in its state, with its pane and its agent, by the id of its sandbox, else by its folder, as for a status. So a vote after a restart still reaches the agent. A poll open for 7 days is closed: the bot ends it with the text `The poll is closed.`, and the journal says `poll of "<owner>" closed: it is old`. When an own chat ends, the bot ends its polls the same way before it leaves: `closed: its chat ended`.
- The command works only in a herdr pane: the bot finds the agent by `HERDR_PANE_ID`, as for `herdr-matrix react`. A confined agent uses its own queue. See [Confined agents](SECURITY.md#confined-agents).
- The command checks the poll at once. Each text loses its control characters, and its spaces and line breaks become one space. It refuses fewer than 2 or more than 6 options, an empty question or option, a question longer than 300 characters, an option longer than 100, a question or option that starts with `[Matrix]`, and two options that are the same but for case: one line on stderr with exit code 1. Else it queues the poll and exits 0. It prints nothing.
- The bot takes the queue within one poll (3 s), 5 entries at a time, in order, and checks each poll again. An agent has 5 open polls at most: the bot drops a poll over that, and the journal says `error: <pane> poll: the agent has 5 open polls`. It ends no older poll for the agent. A poll waits while you type in the chat, or while messages wait there for your typing, as a new status does. It stays in the queue with the polls after it, and comes at a later poll. So does a poll that the homeserver fails to take for a while, until it is 10 minutes old; the bot then drops it.
- The bot shows no choice of an agent as a poll by itself: the numbered choices of an agent, and its approval prompts, show as text. See [Choices](#choices).
- The journal shows `<pane> poll posted`, and `poll of "<owner>" closed: <why>` for a poll that ends without a note. A dropped entry shows as `poll for "<pane>" dropped: <why>`, a poll that fails as `error: <pane> poll: <error>`, and an end that fails as `error: end of poll <event>: <error>`. An end that fails for a while is tried again at each poll, until it is 10 minutes old; the poll takes no vote meanwhile. While the state cannot be saved, the bot keeps a poll that it ended.
- `poll.enable = false` stops the polls of an agent. The bot drops its entries.

## Owner seen

An agent reads what the bot saw of you in its chat:

```sh
herdr-matrix owner seen
```

- The chat is the agent's own chat when it has one, else the main chat. The first line says which.
- Each line has a UTC time and how long ago, or `unknown` when the bot did not see it:
  - `Last message or reaction`: your newest message, edit, deletion, reaction or vote in a poll there.
  - `Read receipt`: your public read receipt (`m.read`) of the main timeline there: its event, its time, and whether it is on the bot's newest message there or on an event after it, such as your own reply. That is `unknown` while the bot saw no message of its own there. A receipt in a thread does not count. The bot keeps 200 events after its newest message at most: a receipt on a later one reads `no`.
  - `Presence`: `online`, `unavailable` or `offline`, the time you were last active, whether you are active now, and when the bot got it.
  - `Typing`: `yes` or `no`, since the bot saw that.
- The bot takes all of it from its own sync: it asks the homeserver nothing more. It keeps only yours, and only of the chats of the agents.
- The bot keeps the message, the receipt and the presence in its state, over a restart. It does not keep typing: after a restart, typing is `unknown` until it changes.
- The bot writes a file for each agent within one poll (3 s) after a change: `$XDG_CACHE_HOME/herdr-matrix/seen/<pane>.json`, or `seen.json` in the read-only files folder of a confined agent, which `HERDR_MATRIX_SEEN` names. It writes the file whole, and replaces a symlink in its place. It writes a file that went again at the next poll.
- A confined agent gets its `seen.json` only in the one pane that the bot started for it in this run, with `!new` or the autostart, as for the hooks. An agent that you started by hand, or after a restart of the bot, sees `unknown` until the bot starts it. Each other pane in its folder gets the file of its pane.
- The file of a pane goes once herdr no longer lists the pane for 3 polls and a minute.
- The command only reads that file. It works only in a herdr pane, as `herdr-matrix react`. It prompts nothing: a change of what the bot saw does not start a turn.
- A private read receipt (`m.read.private`) never reaches the bot. Element X Android sends public read receipts and typing only while its "Share presence" setting is on. Off, it sends private receipts. It may send no presence at all. So those lines may stay `unknown`, or go stale. A homeserver with presence off sends none either.

## Agent kinds

The bot works with every agent that herdr knows: it sends prompts and keys, and it shows the status and the screen. It reads the answers of Claude Code and pi from their own session files, and those of OpenCode from its database. With `agents.<id>.hooks`, the last message of a Claude Code turn comes from its hooks. See [Hooks of Claude Code](#hooks-of-claude-code). An agent of another kind posts its screen at the end of a turn.

herdr names the kind of each agent. `agents.<id>.kind` (`"claude"`, the default, `"pi"` or `"opencode"`) sets what `!new` starts in the folder, and the program and state directory of a confined agent. `src/kind/kinds.json` holds what the bot and the module know of each kind.

What carries over to pi and OpenCode. `Untested` means that no test and no real run showed it yet.

| Feature | pi | OpenCode | Note |
|---|---|---|---|
| Messages in, with `[Matrix]` | Yes | Untested | A text that starts with `/` goes bare, as for Claude. pi runs it as its own command |
| Progress and final answer | Yes | Yes | pi writes each message when it ends, so progress comes per message. OpenCode writes a text when it starts and again when it ends. The bot posts the text once it ends |
| Silent `NOOP` turns | Yes | Yes | |
| Files from the owner | Yes | Untested | The path is in the prompt. pi reads it with its `read` tool |
| Files to the owner | Yes | Untested | `herdr-matrix send`, as for any pane |
| Reactions | Yes | Untested | `herdr-matrix react`, as for any pane. Your reactions come as notes |
| Voice | Yes | Untested | |
| `!away`, `!here`, notices | Yes | Untested | |
| Prompts on a schedule | Yes | Untested | A prompt that starts with `!` runs as a shell command in pi. Do not write one |
| `!stop`, `!screen`, `!last`, `!attach`, `!chat` | Yes | Untested | |
| Questions of the agent | No | Untested | OpenCode writes an open question in its database, as a call of its `question` tool that runs. The bot shows it as for Claude Code, and sends a number as its key. That OpenCode's screen takes the key is not tested |
| Choices and permission prompts | No | Untested | pi has none: it runs its tools without asking. A dialog of a pi extension shows on `!screen` only. OpenCode writes a permission prompt as a tool call that runs. The bot shows the screen |
| Blocked state | No | Untested | herdr learns it only from pi's herdr extension, which needs herdr's socket |
| A branch or an undo in the session | Partly | Untested | The bot reads a pi session file in order. After a jump to an older point with `/tree`, it can show a message of the other branch |
| Confined, with the guide | Yes | Yes | |

The bot finds the records of an agent without a sandbox through the variables of its own environment, as the agent finds them through its own. A leading `~` in a variable is your home. A variable that is not an absolute path counts as unset. The module does not set these variables for the bot: set them for your systemd user services when your agents use them.

The bot reads the Claude Code transcript of the session that herdr reports, in `projects` of `$CLAUDE_CONFIG_DIR`, else of `~/.claude`.

The bot reads the pi session that herdr reports, else the newest one for the agent's folder, in `sessions` of `$PI_CODING_AGENT_DIR`, else of `~/.pi/agent`. It does not read sessions that `--session-dir` puts elsewhere.

The bot reads the OpenCode session that herdr reports, else the newest main session of the agent's folder. It reads the database in `opencode` of `$XDG_DATA_HOME`, else of `~/.local/share`:

- The file that `OPENCODE_DB` names in the environment of the bot, as OpenCode reads it: an absolute path, or a path in that directory.
- Else the newest of `opencode.db` and `opencode-<channel>.db`. An OpenCode build of a release channel, such as `opencode-stable.db` of the packaged version, writes the second. A change in the log (`-wal`) counts.

It does not read a database that the agent's own `XDG_DATA_HOME` or `OPENCODE_DB` puts elsewhere. A confined agent's database is the newest of these files in `data/opencode` of its state directory. `OPENCODE_DB` does not apply to it.

- It runs `sqlite3` read-only and stops it after 2 s. The service of the bot has `sqlite3` on its `PATH`. [SECURITY.md](SECURITY.md#confined-agents) gives the bounds.
- A read that fails gives no answer for that poll: a database that is busy or broken, a `sqlite3` that fails or that writes more than the bounds allow. The turn ends in the chat only after a read that succeeds.
- A database that took too long is read again only after a wait. Until then, a turn of the agent does not end in the chat.
- The questions of the agent are read up to 64 Ki characters. Longer questions give no question.
- The bot knows the database of OpenCode 1.15.10. A database of another version with other tables gives no answer. The journal says why once for each database and reason. It also says so when it finds no database: then the line names the files it looked for.
- The answer of a turn is each text of OpenCode's answers to your last prompt, once the text ends. A message that OpenCode writes in your place, such as one that continues after a compaction, starts no turn. The bot does not post OpenCode's thinking, its tool calls or the summary of a compaction. It does not read an archived session.

A pi agent:

```nix
programs.herdr.matrix.agents.nora = {
  cwd = "${config.home.homeDirectory}/Workspace/nora";
  kind = "pi"; # default: "claude"
};
```

A confined OpenCode agent keeps its configuration in `config/opencode` of its state directory. `sandbox.files` puts its `opencode.json` there:

```nix
programs.herdr.matrix.agents.olga = {
  cwd = "${config.home.homeDirectory}/Workspace/olga";
  kind = "opencode";
  sandbox = {
    enable = true;
    files."config/opencode/opencode.json" = ./opencode.json;
  };
};
```

### Hooks of Claude Code

`herdr-matrix hook` is a command hook of Claude Code. Claude Code runs it with the JSON of the hook on stdin.

`agents.<id>.hooks = true`, off by default, installs the hooks for one Claude Code agent:

- The module writes a settings file with the hooks `UserPromptSubmit`, `Stop` and `StopFailure`. Each runs `herdr-matrix hook` in the background (`async`), so it never holds up the turn.
- `!new` and `autostart` start the agent as `claude --settings <file>`. The command `herdr-matrix-agent-<id>` of a confined agent passes the same, and binds the agent's own queue of events, `$XDG_CACHE_HOME/herdr-matrix/events/<id>`, with `HERDR_MATRIX_EVENTS`.
- Off, the bot starts the agent as before, no hook runs, and the bot takes no event for the agent.
- An agent that you start by hand, outside `!new`, needs the same hooks in its own settings, such as `~/.claude/settings.json`:

  ```json
  {
    "hooks": {
      "UserPromptSubmit": [{ "hooks": [{ "type": "command", "command": "herdr-matrix hook", "async": true }] }],
      "Stop": [{ "hooks": [{ "type": "command", "command": "herdr-matrix hook", "async": true }] }],
      "StopFailure": [{ "hooks": [{ "type": "command", "command": "herdr-matrix hook", "async": true }] }]
    }
  }
  ```

  In user settings, the hooks run for each Claude Code session. Outside a herdr pane, `HERDR_PANE_ID` is not set, and the command queues nothing.

The command:

- It takes three hooks: `UserPromptSubmit`, `Stop` and `StopFailure`. It ignores the others.
- It keeps the name of the hook, `prompt_id`, and the text: the prompt of `UserPromptSubmit`, the `last_assistant_message` of `Stop` and `StopFailure`. A `StopFailure` without a message gets `API Error: <error>`.
- It queues one event in `$XDG_CACHE_HOME/herdr-matrix/events`, for the pane that `HERDR_PANE_ID` names. In a confined agent's sandbox, the queue is the agent's own, and the queue names the agent.
- It says nothing and exits 0, also when it fails: when the input is not JSON or is longer than 512 KiB, or when `HERDR_PANE_ID` is not set. It reads the input to its end, also an input that is too long. A hook that fails cannot stop the turn of the agent.
- It never decides: it gives Claude Code no output.

The bot:

- It takes the events at each poll (3 s), and at each step of a call while the call waits for an answer. It keeps the events of a turn of the chat under way in the pane of the event, from the moment the bot typed its prompt, when the settings of the agent in that pane have `hooks`. It drops the others. It takes the events in the queue of a confined agent only for the one pane that it started for that agent in this run, with `!new` or `autostart`, and that herdr lists, at the time it reads them. A pane that herdr no longer lists does not count, so an agent started again gets its events at once. While there is no such pane, as for an agent that you started by hand or that ran before the bot restarted, the bot empties the queue unread, and the turns of the agent end from the transcript.
- A turn begins when a `UserPromptSubmit` holds the prompt that the bot typed. Whitespace and the lines that mark pasted text do not count. A prompt that you type at the desk does not match. A slash command and a key take no events. The journal has the line `<pane> hook begin`: the Enter landed.
- That `UserPromptSubmit` tells the bot that the agent took the prompt, as the transcript does when it shows the prompt. A stop of herdr counts from then, and each message after it is of the turn. This holds for a prompt that went to an idle agent. A prompt that went while the agent worked or waited may wait for the turn under way: its turn begins when the transcript shows it.
- The `Stop` or `StopFailure` with the `prompt_id` of that `UserPromptSubmit` ends the turn. The turn ends when herdr reports the agent idle, at that poll: the bot does not wait for the transcript. A held message that is not the last message goes first, as progress. A last message that the transcript shows too goes once.
- A stop hook of your own can make the turn go on after a `Stop`. Then the newest `Stop` of the prompt counts, and each counts once. When the transcript of the turn shows its message, the transcript decides: its newest message is the answer.
- The answer is the `last_assistant_message`. `NOOP` posts nothing. A `Stop` without a message does not end the turn: the transcript ends it, as without hooks. A `StopFailure` posts its error, such as `API Error: Rate limit reached`.
- A turn keeps its events over a choice: after your answer, its `Stop` ends it.
- When the transcript later shows the last message that the hooks gave, the bot does not post it again.
- Each turn without these events ends from the transcript and herdr, as without hooks: an agent without the hooks, a session started before them, a hook that failed, and `!stop`, after which Claude Code runs no `Stop`.
- The journal has the line `<pane> hook end` when the hooks end a turn. It holds no text of an event.
- Each turn without a matching `UserPromptSubmit` begins when the transcript shows its prompt, as without hooks.

## Command line

```text
herdr-matrix                                run the bot, as its service does
herdr-matrix prompt <agent> <text>...       queue a prompt for an agent; it waits while the agent works or waits on a choice, and is dropped when the name matches no agent or several, or after 10 minutes
herdr-matrix prompt --cwd <dir> <text>...   the same, for the one agent working in <dir>
herdr-matrix send <file> [caption]...       post a file to the owner's chat, from a herdr pane
herdr-matrix play <file> [caption]...       play an audio file in the owner's call, from a herdr pane
herdr-matrix react <emoji> [--to <words>]   react to the owner's newest message this agent got, or to the newest that holds the words; from a herdr pane
herdr-matrix react --clear [--to <words>]   remove that reaction
herdr-matrix status <text>...               set this agent's status: one message in its chat, pinned, that each next status edits; from a herdr pane
herdr-matrix status --clear                 unpin and remove that message
herdr-matrix poll <question> <option>...    ask the owner a single choice of 2 to 6 options, as a poll in this agent's chat; the first vote comes back as a prompt; from a herdr pane
herdr-matrix wake at <when> <text>...       prompt this agent once, at the next time of a systemd calendar expression, such as "2026-12-24 09:00"; from a herdr pane
herdr-matrix wake every <when> <text>...    the same at each time of the expression, 15 minutes apart at least, such as "Mon..Fri 08:00"
herdr-matrix wake list                      this agent's wakes, with their ids
herdr-matrix wake cancel <id>               cancel a wake of this agent
herdr-matrix owner seen                     when the bot last saw the owner in this agent's chat: message, read receipt, presence and typing
herdr-matrix chats rooms|read|search|send   the owner's bridged chats, through the gate
herdr-matrix guide                          print how the chat works, for an agent
herdr-matrix backfill                       hear the owner's voice messages in the chats again, and record those the record lacks; sends nothing
herdr-matrix hook                           report a turn to the bot, as a hook of Claude Code: its JSON on stdin; says nothing and exits 0
herdr-matrix gate                           answer one request of the gate, on stdin and stdout
herdr-matrix help                           this text
```

- `herdr-matrix help`, `-h` and `--help` print this text and exit with code 0.
- After `send`, `play`, `prompt`, `react`, `status`, `poll`, `wake`, `owner`, `guide` and `hook`, only `-h` and `--help` print it: `herdr-matrix send help` posts a file named `help`. `chats --help` prints the usage of `chats`.
- `gate` takes no `--help`: the gate service runs it.
- Arguments that fit no line print the text on stderr and exit with code 2.
- The bot's own command without arguments does the same when `HERDR_MATRIX_HOMESERVER` and `HERDR_MATRIX_TOKEN` are not set.
- A failure is one line on stderr, `herdr-matrix: <error>`, with exit code 1. `hook` is the exception: it says nothing and exits 0 also when it fails. See [Hooks of Claude Code](#hooks-of-claude-code).

## Troubleshooting

`journalctl --user -u herdr-matrix` shows errors as `error: <error>`. In the chat, a failure reads `Could not <what>: <error>`.

- Each delivered prompt, voice message, file, key, answer, correction, deletion, reaction and command has one line: the pane, the kind, and the length of a text. The journal never shows the text.
- A number or a 👍 that picks a choice has the kind `reaction`, with the key. A reaction note has the kind `reacted`, and the note of a removed reaction `unreacted`. What you said in a call has the kind `call`. A prompt from the machine has the kind `local`.
- A reaction of an agent shows as `<pane> react <emoji>` or `<pane> react cleared`. A dropped one shows as `reaction for "<pane>" dropped: <why>`.
- A dropped prompt or note shows why, and so does a prompt that waits or a note that is held.
- A tick of the service loop with a stage that takes more than 500 ms shows as `slow tick: calls=<ms> onboard=<ms> sync=<ms> inbound=<ms> call=<ms> files=<ms> local=<ms> poll=<ms> purge=<ms>`. `sync` takes what the syncs brought: they wait for new events on threads of their own, not in the tick. `call` is the work of the calls: the lines of the helper, hearing and speech. `poll` is the poll of the agents, with the answers that it posts and says. The line comes once a minute at most. `skipped=<n>` at its end counts the slow ticks since the last line that it left out.
- Data from herdr or the homeserver that the bot cannot read shows as `unexpected data`.
- An event of yours that the bot cannot read shows as `unread <type>`, with the msgtype of a message, after the pane in an agent's own chat: for example `unread m.room.message dm.filament.poll` or `wA:p1 unread m.sticker`. Items of a gallery that the bot cannot read show as `unread <n> gallery items`.
- State events, answers to polls and deleted messages show nothing. So do calls without `call.enable`. With it, a call has its own lines (see [Calls](#calls)).

| Symptom | Cause | Fix |
|---|---|---|
| The bot does not start | `tokenFile` or `environmentFile` is missing, or `homeserver` is plain `http://` to another host. The service retries every 10 s. | Make the file. Use an `https://` URL. |
| The bot does not start, and the journal names the state file | The state file cannot be read. | Fix the file's owner or mode. |
| Every message fails with `401` | The token in the secret file is not the `as_token` of the registration. | Correct the secret file, then `systemctl --user restart herdr-matrix`. |
| A token changed | The service reads the secret file at its start. | Update the secret file, then `systemctl --user restart herdr-matrix`. |
| The chat is lost or broken | You left or deleted the chat, or removed the bot from it. | Invite `@herdr` to a new direct chat with only you. It becomes the chat. Or delete `control` from the state file and run `systemctl --user restart herdr-matrix`. |
| A new chat came, and `matrix-state.json.broken` exists | The state file was broken. The bot moved it, started afresh and made a new chat. | Nothing. |
| A new owner | Another Matrix user is to command the bot. | Set `owner`. The bot makes a new chat and invites the owner. |
| The journal shows `vocabulary: <path>: <error>` | The bot cannot read `transcribe.vocabularyFile`. It transcribes without the words. | Make the file readable by your user. |
| The journal shows `vocabulary: <n> words do not fit` | `transcribe.vocabularyFile` holds more than about 600 characters. whisper does not get the last `<n>` words. | Remove words, or put the important ones first. |
| The journal shows `vad: <path>: missing; voice is heard without it` | The model of `transcribe.vad` did not download. | Read `journalctl --user -u herdr-matrix-models`, then run `systemctl --user start herdr-matrix-models`. |
| Voice messages are refused | The model did not download. | Read `journalctl --user -u herdr-matrix-models`, then run `systemctl --user start herdr-matrix-models`. |
| The journal shows `error: <pane> voice reply: the voice is not ready; it may still start or download` | `herdr-matrix-speak` does not run: the model or the voice did not download, or the server failed. | Read `journalctl --user -u herdr-matrix-speak -u herdr-matrix-models`, then run `systemctl --user restart herdr-matrix-speak`. |
| The bot does not join a call, and the chat says nothing | `call.enable` is off, or the call is not in the main chat or an own chat, or someone else started it. | Set `call.enable`. Start the call yourself in the main chat or an own chat. |
| The chat says `Could not join the call: its service <url> is not call.livekitServiceUrl` | Your call names another authorization service than `call.livekitServiceUrl`. | Set `call.livekitServiceUrl` to `<url>`, then call again. |
| The chat says `Could not join the call: the call names no LiveKit service` | Your client found no LiveKit service. | Put `org.matrix.msc4143.rtc_foci` in `.well-known/matrix/client`. See [Set up calls](../README.md#set-up-calls). |
| The chat says `Could not join the call: the call service named the media server <url>, which is not wss://, and not on this host` | The authorization service names the media server by a plain `ws://` URL on another host. | Give LiveKit a `wss://` URL in the settings of lk-jwt-service. |
| The chat says `Could not join the call yet: cannot reach <url>/sfu/get: <why>` or `<url>/sfu/get answered <status>` | The authorization service is down or fails. The bot tries again while you are in the call. | Read the journal of lk-jwt-service. |
| The chat says `Could not join the call yet: join the room: <error>` | The helper cannot reach the media server: LiveKit is down, or the network blocks it. The bot tries again while you are in the call. | Check that LiveKit runs, and that this host reaches its URL and its media ports. |
| The chat says `Could not join the call: <error>` right after the call starts, and no helper runs | The helper cannot start. Without the module, `HERDR_MATRIX_CALL_HELPER` names a program that is missing. | Use the module, or fix the path. |
| The chat says `Joined the call, but I cannot hear you yet: the model is still downloading.`, or `Could not hear what you said: the model is still downloading; …` | `herdr-matrix-models` has not downloaded the whisper model yet. | Watch `journalctl --user -u herdr-matrix-models -f`. The bot hears you once the model is there: no restart. |
| The chat says `Joined the call: I hear you, but the voice is not ready yet; answers come as text until it is.`, or `Could not speak the answer: <error>` in a call | `herdr-matrix-speak` does not run or fails. The call plays the failure tone, and the answers come as text. | Read `journalctl --user -u herdr-matrix-speak -u herdr-matrix-models`, then run `systemctl --user restart herdr-matrix-speak`. |
| The chat says `I left the call: my audio connection ended (<error>). Hang up and call again.` | The helper left the room of the media server, or exited, and a new helper could not take its place. `<error>` is the last error of the helper. | Read the `call helper:` lines of the journal. Hang up and call again. |
| The chat says `I left the call: another participant joined …`, and you are alone in the call | A second device of yours is in the call, or the authorization service hashes the identities, so the helper sees a stranger. | Leave the call on the other device. Use a service that gives identities that start with your user id. |
| The chat says `I left the call: you were not in it for 2 minutes.` while you were | Your client lost the media server, for example after a change of network, and your membership stayed. | Hang up and call again. |
| The chat says `I left the call: the homeserver ended my membership of it.` | The bot could not put back its membership. | Hang up and call again. Read the `call` lines of the journal. |
| The journal shows `call: the homeserver has no delayed events; the bot's membership outlasts a crash` | The homeserver has no delayed events (MSC4140). | Nothing, or turn delayed events on. After a crash, the bot ends its old membership at its next start. |
| Files and voice messages fail | The files directory is not the bot user's own, mode `0700`, or it is a symlink. | Read the journal, then fix the directory. |
| `herdr-matrix chats` says `the homeserver answered 401 M_UNKNOWN_TOKEN` | The token in `gate.tokenFile` is wrong, or its session logged out. | Put a token of a live session in the file. |
| The chat says `Some of your messages did not reach me. Send them again.` | More messages came between two syncs than the bot could read: over 1000, or the homeserver refused the read. The journal shows `error: gap in <room>: <why>`. | Send the messages again. |
| `herdr-matrix chats` fails otherwise | The gate refused the request, or the homeserver failed. | Read `journalctl -u 'herdr-matrix-gate-*'`: one line per request, the command and `ok` or the error. |
| A confined agent stops with `XDG_RUNTIME_DIR is not set; allow.ports needs it` | The command of an agent with `allow.ports` runs outside a session of your user, for example through `sudo`. | Start it in a herdr pane of your session. |
| A confined agent stops with `the network could not be set up` | `pasta` could not join the agent's network namespace, or the uid map failed. pasta writes the cause above the line. | Check that your user may create user namespaces. Or set `allow.network = false` and name the model's port in `allow.ports`. |
| A confined agent stops with `the sockets of allow.ports are not up` | The user sockets of `allow.ports` do not run. | Run `systemctl --user start herdr-matrix-port-<id>-<port>.socket`. |
| The journal shows `queue <dir> emptied: more than 1000 entries` | A queue of `herdr-matrix prompt`, `send` or `react` held more than 1000 entries. The bot removed them all. | Find the program that floods the queue. |

Files:

- State: `~/.config/herdr/matrix-state.json` (in `$XDG_CONFIG_HOME/herdr`), mode `0600`.
- Whisper, VAD and Phonon models and Phonon voices: `~/.config/herdr/models`.
- Files of the chat and the queues of the machine: `$XDG_CACHE_HOME/herdr-matrix`, else `~/.cache/herdr-matrix`.
- Audio of the calls: `calls` in that directory, and the private copies of what whisper hears: `hear`.
- The record of the turns: `$XDG_STATE_HOME/herdr-matrix/record`.
- The state directory of a confined agent: `$XDG_STATE_HOME/herdr-matrix/agents/<id>/<kind>`.

## Limitations

- The limits of security are in [SECURITY.md](SECURITY.md).
- The kinds of agent differ in what the chat shows: see [Agent kinds](#agent-kinds).
- A one-word voice message such as "yes" answers a choice at once, a permission prompt too, and whisper may hear such a word in noise. What you say in a call does not answer a permission prompt. See [Calls](#calls).
- In a call, the helper finds speech by its level alone: a loud noise near you can be an utterance, and soft speech in noise can be lost.
- In a call, the bot sees only that your connection to the media server is lost. When your call app stays connected but stops its audio output, or sends it to another device, the bot cannot see it, and the call plays to no one. Element X may do this when the call screen leaves the foreground. The join notice says to check the audio output. LiveKit tells the helper of no device that stops receiving its track.
- In a call, the helper adds the music to the voice and cuts what passes full scale: a loud part of the music under a loud sentence can clip. The music plays at a quarter of its volume under the voice, at about −23 LUFS, so this is rare.
- Without `speak.enable`, after `!transcript off`, the chat shows no progress of a turn that you start in a call: only its last message.
- Speech leaves out a bare address and keeps the words around it: "See <https://example.org>." is said as "See .", then "The link is in the chat."
- The leave notice of a call shows the last error of the helper as the helper wrote it, in the words of LiveKit.
- The bot cannot see that a slash command opened a dialog: herdr reports the agent idle. A message that is not a key goes into the open dialog as typed text. `!stop` sends `esc`, which closes most dialogs. The bot keeps the screen of a slash command in memory. After a restart, keys go as prompts until the next slash command.
- Messages older than 10 minutes when they arrive, for example after downtime, are skipped.
- The bot takes the first 100 items of a gallery. It counts the rest as items that it cannot read.
- When more messages came between two syncs than the homeserver sends at once, the bot reads up to 1000 of the rest in each chat. When it cannot read them all, it says so in that chat.
- The homeserver keeps its own copy of each file. The files on this machine are readable by your user. See [Files](#files).
- The bot works on one thread. These run on threads of their own: the syncs with the homeserver, one for the bot and one for each own chat; the read of the call helper's lines; the voice of a call, which makes one sentence at a time; and whisper in a call, which hears one utterance at a time. The bot answers no chat while it does one of these:
  - It moves a file: up to 1 minute.
  - It hears a voice message: up to 1 minute to fetch the recording, and up to 2 minutes for all runs of `ffmpeg` and whisper together. whisper runs once for each stretch of speech.
  - It makes a voice message: up to 1 minute for the voice server and `ffmpeg` together.
  - The sync of the bot failed: it asks the homeserver for its versions, up to 2 s, once in each wait after a failure. When the homeserver answers, the bot drops the failure as old, the journal says `sync: dropped an old failure: <error>`, and the next sync starts on its thread at once. When that sync fails too, the wait grows, as in an outage.
- A voice message during a call is heard and spoken beside the call: two runs of `whisper-cli`, or two requests to the voice server, can run at the same time and share the GPU. When the voice server timed out for one, the other leaves it alone too. The whisper server hears one run at a time: `whisper-cli` hears the other run at once.
- Pictures from the agent post without a thumbnail. The homeserver makes one.
- The last message of a turn comes 0.5 s to 1 s after herdr reports the agent idle. herdr's own idle detection and the homeserver add to it.
- While a turn is under way, the bot polls herdr every 0.5 s. While a call waits for the answer of a turn, it also polls every 0.1 s for that turn alone. Otherwise it polls every 3 s, which is also the delay of an away notice and of a prompt from the machine.
- The bot keeps these in memory, and a restart loses them:
  - the 5 s wait of files
  - the kept message of a chat without an agent
  - the corrections and notes that wait for the end of a choice
  - a prompt from the machine that cannot go back to its queue
  - that a choice stopped a turn of a call: after a restart, the call does not say the answer after the choice, and the record may hold no line of that answer
- While the bot is down, a change of an agent's state is not reported, also with away on.
- A queue of `herdr-matrix prompt`, `send` or `react` holds 1000 entries at most. The bot empties a queue with more, and says so in the journal.
- The bot knows an agent by herdr's pane id. See [What is not enforced](SECURITY.md#what-is-not-enforced).
- An outage shows only in `journalctl --user -u herdr-matrix`.
