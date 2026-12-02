# herdr-matrix reference

The detailed rules of the bot. [README.md](../README.md) explains the model and the set-up. [SECURITY.md](SECURITY.md) holds the trust model, the chat gate and the confined agents.

- [Messages and answers](#messages-and-answers)
- [Agent guide](#agent-guide)
- [Choices](#choices)
- [Spoken messages](#spoken-messages), [Voice model](#voice-model), [Spoken answers](#spoken-answers)
- [Files](#files)
- [Reactions](#reactions)
- [Starting agents](#starting-agents)
- [Away](#away)
- [Own chats](#own-chats)
- [Calls](#calls)
- [Also understood](#also-understood)
- [Settings](#settings)
- [Prompts from the machine](#prompts-from-the-machine)
- [Agent kinds](#agent-kinds)
- [Command line](#command-line)
- [Troubleshooting](#troubleshooting)
- [Limitations](#limitations)

## Messages and answers

- The bot puts `[Matrix]` before each message, so that the agent answers for a phone. The [agent guide](#agent-guide) tells the agent what the prefix means. A message that starts with `/` goes without it, as a Claude Code slash command. When the last message of the answer is spoken, `[spoken]` follows the prefix.
- A slash command that gives no answer in the transcript shows the agent's screen, under the line `Keys work on this screen: write esc or enter.` While that screen is up, a message that is one key with a name goes to the agent as that key: `esc`, `enter`, `tab`, `space`, `up`, `down`, `left`, `right`, or a word for one (`escape`, `cancel`), also spoken. When the screen has numbered options, the bot shows them as a [choice](#choices): a tap or a number picks one, and `y` and `n` go as keys too. Without numbered options, a number, `y` and `n` go as prompts. After a key, the bot shows the screen again. Any other message goes to the agent as a prompt and ends the screen; so does `!stop`, which sends `esc`. The screen also ends when the agent works or waits on a choice.
- A read receipt on your message means that the agent has it. While the agent works, the chat shows it typing.
- A message of the agent that is one code block and nothing else has the code alone as its plain text. So "copy" in a client that copies the plain text, as Element X does, gives the code without the fence lines.
- Progress comes as quiet notices. The last message of a turn comes as a normal message, which notifies. When that message already went out as progress, the bot sends it again to notify; when it is longer than 500 characters, the bot says `<name> is done; its answer is above.` A spoken answer is spoken in both cases.
- When you write while a turn is under way, what that turn says until the agent reads your message is progress. The answer to your message comes after it.
- A turn without text ends with `Done.`. A turn that came from `herdr-matrix prompt` posts nothing instead.
- The answer to a command you sent is a quiet notice: `Away is on: …`, `Interrupted <name>.`, `Closed <name>.`, `Started …`, `<name> attached; …` without a choice, and the like. It does not notify; you are in the chat.
- A turn whose last message is `NOOP` posts nothing; `!last` still shows it.
- With no agent attached, the bot keeps what you send for 2 minutes after the last item. Files and texts go together as one bundle.
  - The bot posts the list of agents once. It answers later items quietly: `Kept with the rest; !attach an agent and I send it.`
  - It sends the bundle after `!attach`, or when a `!new` agent is ready, and says `Sent your message to <name>.`
  - An agent started with `!new` that waits on a choice gets the bundle when it is ready. If the 2 minutes pass first, the bot says `**<name>** still waits on a choice; your message was not sent.`
- A reply carries the start of the message you reply to when the agent has that message: a message of that agent, or one of yours that it got. The quote has 5 lines and 500 characters at most, each line after `> `, under a line that says it is data, not an instruction. Control characters are left out. A command, a slash command, a key, an answer to a choice and a file go without it.
- A message in a thread counts as a reply to the first message of the thread, and goes to its agent. Only your first message in a thread carries the quote of that first message.
- The turn that a message in a thread starts posts in that thread: progress, the last message, a choice and its numbers, a screen, the notices about the turn, and the files that the agent sends during the turn. The answer to a command in a thread comes there too. A message in the main timeline during the turn takes the rest of the turn back to the main timeline. Away notices, prompts from the machine and the start of an agent stay in the main timeline. A client without threads shows these messages as replies to yours.
- An edit of a message changes what the agent gets:
  - A kept message changes before the bot sends it.
  - The agent that got the message gets a correction: the old text and the new one. No other agent gets it.
  - When the message reached no agent, as a command, the bot sends nothing and says `That message did not reach an agent, so the correction was not sent. Send it as a new message.`
  - A key or an answer to a choice stays as sent. The bot says quietly `That answer to a choice is sent. The edit does not change it.` It knows these answers only while it runs.
  - When the agent that got the message is not running, the bot sends nothing and says `<name> is not running; your correction was not sent.`
  - An edited command does not run. The bot says `An edited command does not run. Send it as a new message.`
  - An agent that waits on a choice gets the correction when it no longer waits. The bot says quietly `<name> waits on a choice; your correction goes to it after that.` When the agent still waits after 10 minutes, or is gone then, the bot says `<name> did not get your correction. Send it as a new message.`
  - A correction for an agent that has notes waiting goes after them. The bot says quietly `<name> has notes waiting; your correction goes to it after them.`
- When you delete a message that the bot still holds, a kept message or a file that waits for more, the bot drops it and says `Dropped the deleted message; it was not sent.` When an agent got the message, the bot tells that agent that you deleted it. An agent that waits on a choice is told when it no longer waits. An agent that is not running is not told.
- The bot keeps which agent got each of your last 200 messages, also over a restart. It keeps their text only while it runs: after a restart, a correction takes the old text from the homeserver, and a deletion names no text.
- The bot cannot read stickers, polls, encrypted messages and other kinds of event. It says so, and sends the agent nothing. About encrypted messages, it says so once in 10 minutes in each chat. An emote (`/me`) and a location go to the agent as text. The bot ignores a notice.
- When the attached agent ends, the bot says so after about a minute: `<name> ended. Nothing is attached now: !attach another agent, or !new to start one.` A message to it meanwhile is not sent, and the bot says so.

## Agent guide

The [agent guide](guide.md) is short, because the agent reads it in each session: what the chat shows, how to answer and to ask there, and the commands. Your own rules for the agent, such as its tone, go in its own instructions.

- The read-only option `programs.herdr.matrix.guide` is its path in the package.
- A confined agent gets it by default: `sandbox.guide` binds it read-only in the agent's state directory, as `CLAUDE.md` for Claude Code, `AGENTS.md` for pi and `config/opencode/AGENTS.md` for OpenCode. Each kind reads that file as its own instructions.
- The command leaves the guide out when `sandbox.files` sets an instruction file of the kind (for pi: `AGENTS.md`, `AGENTS.MD`, `CLAUDE.md` or `CLAUDE.MD`), or when such a file in the state directory is not empty or is a symlink. Then put the guide in that file yourself, as for an agent without a sandbox. `/nix/store` is readable in the sandbox.
- An agent without a sandbox gets the guide from you. Claude Code imports it with one `@<path>` line in `~/.claude/CLAUDE.md`. pi has no import: the guide is its `~/.pi/agent/AGENTS.md`, or you append it to yours. For OpenCode, the guide is its `~/.config/opencode/AGENTS.md`, or you append it to yours.
- Add the import line to the `CLAUDE.md` that you keep. Its path is the value of `programs.herdr.matrix.guide`:

  ```text
  @/nix/store/<hash>-herdr-matrix-<version>/share/herdr-matrix/guide.md
  ```

- Use `home.file` only for a file that Home Manager owns: it replaces the file.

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

- A question with several parts, or with options to tick, takes one key at a time (`up`, `down`, `space`, `enter`); `!screen` shows where you are. When the agent still waits 2 s after a key or an answer, the bot shows the choice again.
- The message that shows a choice mentions you, so your client marks it. No other message of the bot mentions you.
- A choice with a numbered list gets the reactions 1️⃣ to 9️⃣, one for each option, 9 at most. They come from the sender of the message: the bot in the main chat, the agent's contact in its own chat. A question with several parts, or with options to tick, and a choice with no numbered list get none.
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

## Spoken messages

- The bot transcribes only a voice message, a recording that the client marks as one. An audio file is a file: the agent gets its path. A client that does not mark its voice messages sends files.
- After `!transcript on`, the bot posts what it heard as a quiet notice, `🗣️ <text>`, before it acts on it. The notice is a reply to the voice message, in its thread if it has one. `!transcript off` goes back to the default: no notice. The choice is for all chats, and stays after a restart of the bot. `!transcript` alone says the current choice. Without `transcribe.model`, `!transcript` answers `Voice messages are not set up: set transcribe.model.`
- The notice also comes after `!transcript off` in these cases:
  - The text became a key or a command: `🗣️ <text> → <key or command>`.
  - You said it in a call (see [Hearing](#hearing)).
- The text of the notice is in italics. An unsure word `[word?]` is upright and bold. A key or a command is code. Marks such as `*` in what you said stay as they are.
- When the bot cannot hear the voice message, it says so, also after `!transcript off`. A voice message without words, such as `(wind blowing)` or `[MUSIC]` alone, gets `Could not understand the voice message. Say it again, or write it.` and goes to no agent.
- A pause of 1 s or more shows as `…` in the text. Silence at the start and at the end is cut. A recording shows its 8 longest pauses; the shorter ones show no mark. A word said twice, before and after a pause, stays twice.
- A word that whisper is unsure of shows as `[word?]`, with the punctuation around it outside: `restart herdr on [Vladow?].` A word is unsure when whisper gives one of its parts a probability below 0.4. The agent's guide tells it to check such a word against the context. Set `transcribe.markUnsure = false` to turn the marks off.
- One word that is a key or a word for a key (see [Choices](#choices)) becomes that key, also after "number" or "option": "Number two" is `2`.
- A command word becomes the command when the rest is what the command takes: nothing for `agents`, `last`, `stop`, `here` and `help`; `on`, `off` or nothing for `away`; one word, or nothing, for `attach` and `new`; a number, or nothing, for `screen`. The other names ([Also understood](#also-understood)) work too.
- `!chat`, `!leave` and `!exit` cannot be spoken. "Exit now" goes to the agent as heard.
- Anything longer goes to the agent as heard: "Stop, wait" and "new tests, please" are prompts.

### Voice model

The bot transcribes your voice messages with whisper.cpp and handles the text as if you wrote it. Set a model to turn it on:

```nix
programs.herdr.matrix.transcribe = {
  model = {
    url = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.bin";
    hash = "sha256-G+OpsgY4Z7k35k4ux0gzZKeZF+FX+pjF2UtcH//qmHs=";
  };
  language = "en"; # default: "auto", which detects the language
  vocabularyFile = "/run/agenix/herdr-matrix-vocabulary"; # optional
  vad = { # optional
    url = "https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin";
    hash = "sha256-KqJpt4XutTqCmDogUB3ffB2cSOM6tjpBORrGyff7aYc=";
  };
};
```

- The model stays out of the Nix closure.
- Each start of the bot starts the user service `herdr-matrix-models`. It downloads a missing model to `~/.config/herdr/models` and checks its hash. After a download it restarts the bot.
- Watch the download with `journalctl --user -u herdr-matrix-models -f`.
- While the model downloads, the bot refuses voice messages with a note that says so. Without `transcribe.model`, it refuses them.
- `language` takes what `whisper-cli -l` takes.
- `vocabularyFile` names words that whisper hears badly, such as names. Put one word or phrase on a line; `#` starts a comment. The bot gives whisper the words in file order, up to about 600 characters, and logs `vocabulary: <n> words do not fit` for the rest.
- The bot reads the file at each voice message, so a change needs no restart. When it cannot read the file, it logs `vocabulary: <path>: <error>` and transcribes without the words.
- Keep the file out of the Nix store when the words are private.
- `vad` is a Silero VAD model. With it, whisper hears only speech: silence and noise give no text, such as an invented "Thank you.", and a stretch between pauses without speech is left out. It adds almost no time. `herdr-matrix-models` downloads it with the whisper model. While it downloads, the bot logs `vad: <path>: missing; voice is heard without it` and transcribes without it.
- When a run of `whisper-cli` with the VAD model fails, as with a corrupt model or a build without VAD, the bot runs it again without the model and logs `error: whisper-cli: <why>; heard again without VAD`.
- To hear on a GPU, set `package` to a build of whisper.cpp with GPU support and `gpu` to the number of the GPU, as `whisper-cli -dev` takes it. The first GPU is 0:

  ```nix
  programs.herdr.matrix.transcribe = {
    package = pkgs.whisper-cpp.override { vulkanSupport = true; };
    gpu = 0;
  };
  ```

- When a run of `whisper-cli` on the GPU fails, the bot runs it again on the CPU and logs `error: whisper-cli: <why>; the CPU hears it`. A voice message is not lost when the GPU is absent or full.
- Without `gpu`, the bot leaves the choice to `whisper-cli`.

### Spoken answers

The bot can say the last message of a turn as a voice message. Gradium Phonon makes it on this machine, on audio.cpp. Turn it on:

```nix
programs.herdr.matrix.speak.enable = true;
```

- The user service `herdr-matrix-speak` runs the audio.cpp server. The bot reaches it on the socket `$XDG_RUNTIME_DIR/herdr-matrix/speak.sock`.
- `herdr-matrix-models` downloads the model (`speak.model`) and the voice (`speak.voice`) to `~/.config/herdr/models`. Until both are there, `herdr-matrix-speak` fails and starts again every 10 s.
- The default voice is Harper. To change the voice, set the URL and hash of another file of <https://huggingface.co/gradium/phonon-voices>, for example Hadley:

  ```nix
  programs.herdr.matrix.speak.voice = {
    url = "https://huggingface.co/gradium/phonon-voices/resolve/0ee17205f254b5abc43b266c8a0f215565c352f7/voices/bXwrkHhURL1VFJdG.safetensors";
    hash = "sha256-qHmTiqmi3wqCIL2t74gTeSn3Hoh72R59sgW9X6EWYdI=";
  };
  ```

- The server runs on the first Vulkan GPU. When it cannot start there, for example without a GPU, it starts on the CPU and logs `the Vulkan backend failed; the CPU speaks`. `speak.threads`, 8 by default, sets its CPU threads.
- `speak.package` sets the audio.cpp build.
- By default, no answer is spoken: answers come as text. After `!speak voice`, a turn that your voice message started gets a voice message, for its last message only. Progress, choices, screens, notes of the bot, away notices, `NOOP` and turns of prompts from the machine get none. When you write a text while the turn is under way, the turn follows that text and gets no voice message.
- `!speak on` speaks the last message of each turn that you start from a chat, typed too. `!speak voice` speaks the answers to voice messages. `!speak off`, the default, speaks none. The choice is for all chats, and stays after a restart of the bot. `!speak` alone says the current choice. While the voice server does not run, `!speak on` and `!speak voice` add `The voice is not ready yet; it may still start or download.`
- Without `speak.enable`, `!speak` answers `Spoken answers are not set up: set speak.enable.`
- The text comes first, as always. The voice message follows it in the same chat and thread, without a mention.
- The voice message says "Code left out." in place of each run of code blocks. It says a link as its label, and leaves out bare addresses and the marks of code, bold, headings, lists and quotes. It says a colon before a space as a full stop: Phonon misspeaks the words right after a colon.
- A long message is cut at the end of a sentence after about 1500 characters. The voice message then ends with "The rest is in the text."
- A message with nothing to say, such as code alone, gets no voice message.
- When the voice server, `ffmpeg`, the upload or the send fails, the bot logs `error: <pane> voice reply: <error>`. The text is out already. While the server does not run, the error is `the voice is not ready; it may still start or download`. The first failure in a run of the bot also posts the quiet notice `Could not speak the answer: <error>`; in a call too.
- In a call, the answer to what you said is said in the call; see [Calls](#calls).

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

## Reactions

### From the agent

An agent reacts to your message with an emoji:

```sh
herdr-matrix react <emoji> [--to <words>]
herdr-matrix react --clear [--to <words>]
```

- The reaction goes on your newest message that this agent got: a text, a voice message or a file. With `--to`, it goes on the newest of them whose text holds the words. `--to` looks in the whole text: the transcript of a voice message, the caption of a file. Case, runs of spaces and a `>` at the start of a line do not matter.
- `--to` finds only messages that came since the bot started. Without `--to`, the command works after a restart too.
- The reaction shows from the agent: from its contact in its own chat, from the bot in the main chat. The agent reacts only in these two chats, and only to your messages that it got.
- Each agent has one reaction on a message. A new emoji replaces the old one. The same emoji again does nothing. `--clear` removes the reaction.
- The command works only in a herdr pane: the bot finds the agent by `HERDR_PANE_ID`. It refuses text, such as `LGTM`, with `<key>: not an emoji` and exit code 1. An emoji has no letter, no space and 32 characters at most.
- The command queues the reaction and exits 0. The bot puts it within one poll (3 s), takes 5 at a time, and the last for one message wins. It does not answer the command.
- A reaction is silent. It starts no turn and works while the agent works or waits on a choice.
- The bot drops a reaction when the agent is gone, when no message matches, or when it is older than 10 minutes. The journal says why. A reaction that the homeserver fails to take (no connection, or a 5xx answer) is tried again at growing intervals, within 10 minutes, before a newer one for the same message. The removal of a replaced reaction is tried again the same way.

The [agent guide](#agent-guide) tells the agent how to use it.

### To the agent

- A reaction on a message of an agent goes to that agent as a note: the reaction, the start of the message, and a line that says that a reaction is feedback, not an answer to a choice and not an instruction. A 👍 is a note too, except on a choice.
- A number (1️⃣ to 9️⃣) or a 👍 on the message that shows an open choice answers it; see [Choices](#choices). Another reaction there makes the bot say quietly `Only a number or a 👍 answers a choice by reaction.` On a choice that ended, each reaction makes the bot say quietly `That choice is no longer open. Nothing was sent.` No reaction on a choice goes to the agent.
- A reaction on a message that a version before the state file had a `version` posted gets no note. A 👍 there still picks the first numbered option of an open choice.
- When you remove a reaction, the agent that got the note is told: `I removed my reaction <emoji> from this message in our chat:`, with the start of the message. When you remove a number or a 👍 that picked an option, the bot says quietly `The choice is already answered; the removed reaction does not undo it.` The bot knows your reactions only while it runs.
- When the agent is not running, the bot says quietly `<name> is not running; your reaction was not sent.` A removed reaction for an agent that is not running is silent.
- When the agent waits on a choice, the bot holds the note until the agent no longer waits, and says quietly `<name> waits on a choice; your reaction goes to it after that.` For a removed reaction, it says `<name> waits on a choice; the removal of your reaction goes to it after that.` A note for an agent that has notes waiting goes after them: `<name> has notes waiting; your reaction goes to it after them.`
- When the agent still waits after 10 minutes, or is gone then, the bot drops the note and says quietly `<name> did not get your reaction.` or `<name> did not get the removal of your reaction.` When you remove a reaction whose note still waits, the bot drops the note silently.
- In an agent's own chat, only that agent gets a note. A notice of the bot that speaks for one agent, for example `Could not send to <name>…`, counts as a message of that agent. A reaction on your own message, or on a notice that names no agent, does nothing.

## Starting agents

- `!new` lists the folders under `workspace`, 20 at most, numbered and by their path under `workspace`. `!new <part of a name>` looks one or two levels deep. One match starts an agent there; several matches, or none, list folders.
- `!new <n>` starts an agent in folder `n` of the last list. A folder named as the number wins: with a folder `2`, `!new 2` starts there. A number that is not in the last list answers `No folder <n> in the last list.` and lists the folders.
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
  - The agent has no settings in `agents`, and is missing from herdr's list for three polls and a minute. The chat says `The agent ended.`, then the same goodbye. A message sent there meanwhile is not delivered; the chat says so.
  - You remove the settings of the agent. The chat ends at the first start of the bot after that, with the same goodbye.
  - `owner` changes. The bot says goodbye in each chat of the old owner.
  - Another user joins or is invited. The bot leaves without a word.
- The chat of an agent that has settings in `agents` stays while the agent is in the configuration, also while the agent is not running.
  - It follows the agent to a new pane when the bot starts the agent (`!new`, `autostart`).
  - After a start by hand, `!chat <name>` continues the same chat.
  - The bot opens the chat when it starts the agent (`!new`, `autostart`), unless the agent has `chat = false`. It opens no chat for an agent started by hand.
  - After `!leave`, the bot opens no chat for the agent again until `!chat`, also after a restart.

## Calls

Experimental. You call in a chat, talk to its agent, and hear the answer.

```nix
programs.herdr.matrix.call = {
  enable = true; # default: false
  package = callHelper; # the helper that carries the audio; default: herdr-matrix-call of this flake
  serviceUrl = "https://matrix-rtc.example.org/livekit/jwt"; # default: null
};
```

- `call.enable` needs `call.serviceUrl` and `transcribe.model`: evaluation fails without them. Without `speak.enable`, evaluation warns that the answers come as text only.

### Joining

- With `call.enable`, `!help` says `Call this chat to talk to the agent by voice.`
- You start a call in the main chat or in an agent's own chat, in Element X or Element Call. The bot joins it: in the main chat as the bot, in an own chat as the user of that chat. It joins only a call that you started, and one call a chat. A second device of yours in the call starts nothing new.
- The bot never starts or rings a call. It ignores the call memberships of everyone else, and logs the first one in each chat.
- To join, the bot gets an OpenID token of its user, asks the service of your call for a token of the media server, and starts the helper with that token. The service must equal `serviceUrl`.
- When the homeserver or the call service cannot be reached or fails, the bot tries again to join: 3 s later, then twice as long after each failure, 1 minute at most, while your membership lasts. The journal says the failure once.
- When the bot cannot join for another reason, it says once in that chat `Could not join the call: <why>`, for example `its service <url> is not call.serviceUrl`. It tries again when you start a new call.
- When the bot joins, it says what works as a quiet notice: `Joined the call: I hear you and say each answer.` Without `speak.enable`, it says `Joined the call: I hear you; answers come as text only.`
- The bot leaves when you hang up, when your membership expires, when the chat ends, when the helper exits, when it loses its membership, and when anyone beside you is in the call. In the last three cases it says so in the chat as a quiet notice, `Left the call: <why>.` A second device of yours in the call counts as someone else.
- The homeserver ends the bot's membership 30 s after the bot stops: the bot puts that end off every 10 s, and before each slow step, such as whisper or a sentence of the voice (delayed events, MSC4140). When the homeserver ended it all the same, the bot puts its membership back. A homeserver without delayed events keeps the membership of a bot that crashed, until it expires after 4 hours. The bot logs `call: the homeserver has no delayed events` once. The bot renews its membership after about 3.6 hours.
- After a restart, the bot reads the call memberships of each chat once: it joins a call that you are still in, and ends its own membership of a call that ended.
- The journal says `<room or pane> call joined` and `<room or pane> call left: <why>`, and each other line of the helper as `<room or pane> call helper: <line>`.

### Hearing

- The helper hears only you: a participant of the call whose identity starts with your user id and `:`. It does not receive the audio of the other participants.
- It finds speech by its level above the background noise. Speech starts after about 0.3 s of sound; a shorter sound, such as a click, is ignored. An utterance ends after 0.7 s of silence, or at 60 s.
- whisper hears each utterance with the settings of [Voice model](#voice-model), the vocabulary too. Without `transcribe.model`, the bot hears nothing in the call, and the journal says `<room or pane> call: no transcriber; nothing said in it is heard` once a call.
- An utterance without words, such as `[BLANK_AUDIO]` or `(silence)`, is dropped without a notice.
- The bot then acts as for a voice message (see [Spoken messages](#spoken-messages)): the quiet notice `🗣️ <text>`, also after `!transcript off`, keys and command words. The chat keeps the record of what reached the agent. The notice goes in the main timeline of the chat of the call, not in a thread, and is not a reply. In the main chat, the attached agent gets the prompt; in an own chat, its agent.
- When the agent gets the prompt, the call plays a cue: two soft notes, shorter than 0.3 s.

### Speaking

- The last message of a turn that the call started comes as text, as always. Then the bot says it in the call, with the rules of [Spoken answers](#spoken-answers): no code, and a cut after about 1500 characters. It sends no voice message.
- The bot speaks these answers in the call whatever `!speak` says. `!speak` decides only for answers in the chat.
- The bot says the answer a sentence at a time: the call plays the first sentence while the bot makes the next.
- Without `speak.enable`, the answers come as text only. The journal says `<room or pane> call: no voice; answers come as text only` once a call.
- A turn without text says "Done." in the call.
- When the call ends before the turn, the answer follows `!speak`: a voice message after `!speak on` or `!speak voice`, else text only.
- When you write in the chat while the turn is under way, the turn follows that text, and its answer is not said in the call.
- When you speak while the bot speaks, the bot stops once your speech starts, after about 0.3 s, and drops the rest of what it was to say. The bot makes no more sentences of that answer. The agent goes on: say "stop" to stop it.

### Choices in a call

- When the agent of the call waits on a choice, the bot reads it out in the call, after the chat shows it.
- A question of the agent: the bot says the question and its options by number, for example "Pick a fruit? One: Apple. Two: Pear." Say the number or the label of an option to pick it. Other words go as your written answer, as in the chat. A question with several parts, or with options to tick, ends with "Answer in the chat."
- What you say answers only the question that the chat shows. While another tool call of the agent waits, a permission prompt can be on the screen in front of the question: what you say is then refused, as for a permission prompt.
- Any other choice, such as a permission prompt (a command to run, a file to write) or the screen of a slash command: the bot says its question and "Answer in the chat." Only a tap or a typed answer in the chat answers it. While it is open, nothing that you say in the call goes to the agent, except "escape" or "cancel", which sends `esc`. The bot posts the notice of what it heard, then `Not sent: answer this choice in the chat.`, and says it in the call once a choice. Commands still work.
- A voice message is different: a voice message "yes" answers a permission prompt (see [Limitations](#limitations)). In a call, the microphone is open all the time, and speech near you can be heard as "yes".

### Files and journal

- The helper writes each utterance to a directory of the call, `calls/<id>` in the files directory (see [Troubleshooting](#troubleshooting)). The bot writes there what it says. The bot removes each file after use, and the directory when the call ends; at start, it removes `calls` whole. It refuses an utterance that is not a regular file in that directory, and logs `error: <room or pane> call: <path> is not a file in <directory>`.
- The journal says `<room or pane> call heard <length>` for each utterance, `<room or pane> call said <length>` for each answer the call heard to its end, and `<room or pane> call barge-in` when you spoke over the bot. The length is in characters; the journal never shows the text.
- Not verified: a call from Element X on a phone. The helper was tested only against a second helper on a local LiveKit server.

## Also understood

`!help` lists one name for each command. These names work too:

- `!list` for `!agents`
- `!unchat` for `!leave`
- `!afk` for `!away`
- `!back` for `!here`

An unknown command gets the nearest command name, never one of these. `!close`, `!kill`, `!auto`, `!dm` and `!spawn` are not commands: each answers with the command to use, for example `!close is not a command: !leave closes this chat, !exit ends the agent.`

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
| `package` | `pkgs.callPackage ./nix/packages/herdr-matrix { }` | The herdr-matrix package. It is in `home.packages`, so `herdr-matrix` works in an agent's pane |

### Per agent

`programs.herdr.matrix.agents.<id>` holds the settings of one agent: the agent that herdr reports in the folder `cwd`. An agent has four identifiers:

| Identifier | Example | What it names |
|---|---|---|
| Attribute name `<id>` | `assistant` | The units `herdr-matrix-prompt-<id>-<name>`; for a confined agent, its command `herdr-matrix-agent-<id>`, its directories and its socket |
| `cwd` | `~/Workspace/assistant` | Which herdr agent the settings apply to: the agent that works in this folder |
| `displayName` | `Kate` | The display name of the user of its own chat (`!chat`) |
| herdr's name | As `!agents` shows it | The agent in `!attach`, `!agents` and `herdr-matrix prompt` |

- `cwd` is an absolute path. A trailing `/` is ignored. Each agent has its own folder.
- `displayName`, `prefix` and `avatar` set the user of the agent's own chat (`!chat`). Unset, `prefix` and `avatar` are `ownChat.prefix` and `ownChat.avatar`.
- `chat`, on by default, opens the agent's own chat when the bot starts the agent; see [Own chats](#own-chats). With `chat = false`, you reach the agent through the main chat, and `!chat` opens its own chat.
- `autostart = true` starts the agent when the bot comes up and no agent works in `cwd`.
  - The bot starts it as `!new` does. The main chat stays attached as it is.
  - The bot starts the agent once in a run of the bot. It does not start it again after the agent exits, or after a start that fails.
  - When `cwd` is missing, the bot logs it and does not start the agent.
- Each `prompts.<name>` is a user service and timer `herdr-matrix-prompt-<id>-<name>`. See [Prompts from the machine](#prompts-from-the-machine).
- `kind` and `sandbox` are in [Agent kinds](#agent-kinds) and [Confined agents](SECURITY.md#confined-agents).

```nix
programs.herdr.matrix.agents.assistant = {
  cwd = "${config.home.homeDirectory}/Workspace/assistant";
  displayName = "Kate"; # default: herdr's name for the agent
  prefix = false; # default: ownChat.prefix
  avatar = ./kate.png; # default: ownChat.avatar
  chat = false; # default: true
  autostart = true; # default: false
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
- The bot hands the text to the agent as written, without `[Matrix]`. It posts the last message of the turn in the agent's own chat, else in the main chat.
- While the agent works or waits on a choice, the prompt waits in the queue. It waits too while the last message of a turn from the chat is not posted yet. The bot hands it over when the agent is idle, and drops it 10 minutes after it was queued.
- While prompts wait, the bot looks at the queue once per poll (3 s).
- Prompts with the same text for one agent that wait together go as one prompt.
- The bot drops the prompt when the name matches no agent or several.
- A prompt that waits stays in the queue over a restart of the bot.
- When herdr fails to take the prompt, it goes back to the queue. A prompt that cannot go back to the queue waits in memory; the journal says so once.
- Home Manager puts the binary on your `PATH`. A systemd unit, whose `PATH` is not yours, uses `${config.programs.herdr.matrix.package}/bin/herdr-matrix`.

## Agent kinds

The bot works with every agent that herdr knows: it sends prompts and keys, and it shows the status and the screen. It reads the answers of Claude Code and pi from their own session files, and those of OpenCode from its database. An agent of another kind posts its screen at the end of a turn.

herdr names the kind of each agent. `agents.<id>.kind` (`"claude"`, the default, `"pi"` or `"opencode"`) sets what `!new` starts in the folder, and the program and state directory of a confined agent. `src/kind/kinds.json` holds what the bot and the module know of each kind.

What carries over to pi and OpenCode. `Untested` means that no test and no real run showed it yet.

| Feature | pi | OpenCode | Note |
|---|---|---|---|
| Messages in, with `[Matrix]` | Yes | Untested | A text that starts with `/` goes bare, as for Claude; pi runs it as its own command |
| Progress and final answer | Yes | Yes | pi writes each message when it ends, so progress comes per message. OpenCode writes a text when it starts and again when it ends; the bot posts it once it ends |
| Silent `NOOP` turns | Yes | Yes | |
| Files from the owner | Yes | Untested | The path is in the prompt; pi reads it with its `read` tool |
| Files to the owner | Yes | Untested | `herdr-matrix send`, as for any pane |
| Reactions | Yes | Untested | `herdr-matrix react`, as for any pane; your reactions come as notes |
| Voice | Yes | Untested | |
| `!away`, `!here`, notices | Yes | Untested | |
| Prompts on a schedule | Yes | Untested | A prompt that starts with `!` runs as a shell command in pi; do not write one |
| `!stop`, `!screen`, `!last`, `!attach`, `!chat` | Yes | Untested | |
| Questions of the agent | No | Untested | OpenCode writes an open question in its database, as a call of its `question` tool that runs. The bot shows it as for Claude Code, and sends a number as its key. That OpenCode's screen takes the key is not tested |
| Choices and permission prompts | No | Untested | pi has none: it runs its tools without asking. A dialog of a pi extension shows on `!screen` only. OpenCode writes a permission prompt as a tool call that runs; the bot shows the screen |
| Blocked state | No | Untested | herdr learns it only from pi's herdr extension, which needs herdr's socket |
| A branch or an undo in the session | Partly | Untested | pi: the bot reads the file in order; after a jump to an older point with `/tree` it can show a message of the other branch |
| Confined, with the guide | Yes | Yes | |

The bot reads the pi session that herdr reports, else the newest one for the agent's folder in `~/.pi/agent/sessions`. It does not read sessions that `PI_CODING_AGENT_DIR` or `--session-dir` puts elsewhere.

The bot reads the OpenCode session that herdr reports, else the newest main session of the agent's folder. It reads the database in `opencode` of `$XDG_DATA_HOME`, else of `~/.local/share`:

- the file that `OPENCODE_DB` names in the environment of the bot, as OpenCode reads it: an absolute path, or a path in that directory;
- else the newest of `opencode.db` and `opencode-<channel>.db`. An OpenCode build of a release channel, such as `opencode-stable.db` of the packaged version, writes the second. A change in the log (`-wal`) counts.

It does not read a database that the agent's own `XDG_DATA_HOME` or `OPENCODE_DB` puts elsewhere. A confined agent's database is the newest of these files in `data/opencode` of its state directory; `OPENCODE_DB` does not apply.

- It runs `sqlite3` read-only and stops it after 2 s. The service of the bot has `sqlite3` on its `PATH`. A database that took too long is read again after a wait; until then, a turn of the agent does not end in the chat. [SECURITY.md](SECURITY.md#confined-agents) gives the bounds.
- A database that is busy gives no answer for that poll. The turn ends in the chat only after a read that succeeds.
- The bot knows the database of OpenCode 1.15.10. A database of another version with other tables gives no answer. The journal says why once for each database and reason, also when it finds no database: then the line names the files it looked for.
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

## Command line

```text
herdr-matrix                                run the bot, as its service does
herdr-matrix prompt <agent> <text>...       queue a prompt for an agent; it waits while the agent works or waits on a choice, and is dropped when the name matches no agent or several, or after 10 minutes
herdr-matrix prompt --cwd <dir> <text>...   the same, for the one agent working in <dir>
herdr-matrix send <file> [caption]...       post a file to the owner's chat, from a herdr pane
herdr-matrix react <emoji> [--to <words>]   react to the owner's newest message this agent got, or to the newest that holds the words; from a herdr pane
herdr-matrix react --clear [--to <words>]   remove that reaction
herdr-matrix chats rooms|read|search|send   the owner's bridged chats, through the gate
herdr-matrix guide                          print how the chat works, for an agent
herdr-matrix gate                           answer one request of the gate, on stdin and stdout
herdr-matrix help                           this text
```

- `herdr-matrix help`, `-h` and `--help` print this text and exit with code 0.
- After `send`, `prompt`, `react` and `guide`, only `-h` and `--help` print it: `herdr-matrix send help` posts a file named `help`. `chats --help` prints the usage of `chats`.
- `gate` takes no `--help`: the gate service runs it.
- Arguments that fit no line print the text on stderr and exit with code 2.
- The bot's own command without arguments does the same when `HERDR_MATRIX_HOMESERVER` and `HERDR_MATRIX_TOKEN` are not set.
- A failure is one line on stderr, `herdr-matrix: <error>`, with exit code 1.

## Troubleshooting

`journalctl --user -u herdr-matrix` shows errors as `error: <error>`, and one line per delivered prompt, voice message, file, key, answer, correction, deletion, reaction and command: the pane, the kind, and the length of a text. It never shows the text. A number or a 👍 that picks a choice has the kind `reaction`, with the key; a reaction note has the kind `reacted`, and the note of a removed reaction `unreacted`. A reaction of an agent shows as `<pane> react <emoji>` or `<pane> react cleared`; a dropped one as `reaction for "<pane>" dropped: <why>`. What you said in a call has the kind `call`. A prompt from the machine has the kind `local`; a dropped prompt or note shows why, and so does a prompt that waits or a note that is held. Data from herdr or the homeserver that the bot cannot read shows as `unexpected data`. An event of yours that the bot cannot read shows as `unread <type>`, with the msgtype of a message, after the pane in an agent's own chat: for example `unread m.room.message dm.filament.poll` or `wA:p1 unread m.sticker`. Items of a gallery that the bot cannot read show as `unread <n> gallery items`. State events, calls, answers to polls and deleted messages show nothing. In the chat, a failure reads `Could not <what>: <error>`.

| Symptom | Cause | Fix |
|---|---|---|
| The bot does not start | `tokenFile` or `environmentFile` is missing, or `homeserver` is plain `http://` to another host. The service retries every 10 s. | Make the file; use an `https://` URL. |
| The bot does not start; the journal names the state file | The state file cannot be read. | Fix the file's owner or mode. |
| Every message fails with `401` | The token in the secret file is not the `as_token` of the registration. | Correct the secret file, then `systemctl --user restart herdr-matrix`. |
| A token changed | The service reads the secret file at its start. | Update the secret file, then `systemctl --user restart herdr-matrix`. |
| The chat is lost or broken | | Invite `@herdr` to a new direct chat with only you; it becomes the chat. Or delete `control` from the state file and run `systemctl --user restart herdr-matrix`. |
| A new chat came, and `matrix-state.json.broken` exists | The state file was broken. The bot moved it, started afresh and made a new chat. | Nothing. |
| A new owner | | Set `owner`. The bot makes a new chat and invites the owner. |
| The journal shows `vocabulary: <path>: <error>` | The bot cannot read `transcribe.vocabularyFile`. It transcribes without the words. | Make the file readable by your user. |
| The journal shows `vocabulary: <n> words do not fit` | `transcribe.vocabularyFile` holds more than about 600 characters. whisper does not get the last `<n>` words. | Remove words, or put the important ones first. |
| The journal shows `vad: <path>: missing; voice is heard without it` | The model of `transcribe.vad` did not download. | Read `journalctl --user -u herdr-matrix-models`, then run `systemctl --user start herdr-matrix-models`. |
| Voice messages are refused | The model did not download. | Read `journalctl --user -u herdr-matrix-models`, then run `systemctl --user start herdr-matrix-models`. |
| The journal shows `error: <pane> voice reply: the voice is not ready; it may still start or download` | `herdr-matrix-speak` does not run: the model or the voice did not download, or the server failed. | Read `journalctl --user -u herdr-matrix-speak -u herdr-matrix-models`, then run `systemctl --user restart herdr-matrix-speak`. |
| Files and voice messages fail | The files directory is not the bot user's own, mode `0700`, or it is a symlink. | Read the journal, then fix the directory. |
| `herdr-matrix chats` says `the homeserver answered 401 M_UNKNOWN_TOKEN` | The token in `gate.tokenFile` is wrong, or its session logged out. | Put a token of a live session in the file. |
| The chat says `Some of your messages did not reach me. Send them again.` | More messages came between two syncs than the bot could read: over 1000, or the homeserver refused the read. The journal shows `error: gap in <room>: <why>`. | Send the messages again. |
| `herdr-matrix chats` fails otherwise | | Read `journalctl -u 'herdr-matrix-gate-*'`: one line per request, the command and `ok` or the error. |
| A confined agent stops with `XDG_RUNTIME_DIR is not set; allow.ports needs it` | The command of an agent with `allow.ports` runs outside a session of your user, for example through `sudo`. | Start it in a herdr pane of your session. |
| A confined agent stops with `the sockets of allow.ports are not up` | The user sockets of `allow.ports` do not run. | Run `systemctl --user start herdr-matrix-port-<id>-<port>.socket`. |
| The journal shows `queue <dir> emptied: more than 1000 entries` | A queue of `herdr-matrix prompt`, `send` or `react` held more than 1000 entries. The bot removed them all. | Find the program that floods the queue. |

Files:

- State: `~/.config/herdr/matrix-state.json` (in `$XDG_CONFIG_HOME/herdr`), mode `0600`.
- Whisper, VAD and Phonon models and Phonon voices: `~/.config/herdr/models`.
- Files of the chat and the queues of the machine: `$XDG_CACHE_HOME/herdr-matrix`, else `~/.cache/herdr-matrix`.
- The state directory of a confined agent: `$XDG_STATE_HOME/herdr-matrix/agents/<id>/<kind>`.

## Limitations

- The limits of security are in [SECURITY.md](SECURITY.md).
- The kinds of agent differ in what the chat shows: see [Agent kinds](#agent-kinds).
- A one-word voice message such as "yes" answers a choice at once, a permission prompt too, and whisper may hear such a word in noise. What you say in a call does not answer a permission prompt; see [Calls](#calls).
- In a call, the helper finds speech by its level alone: a loud noise near you can be an utterance, and soft speech in noise can be lost.
- The bot cannot see that a slash command opened a dialog: herdr reports the agent idle. A message that is not a key goes into the open dialog as typed text. `!stop` sends `esc`, which closes most dialogs. The bot keeps the screen of a slash command in memory; after a restart, keys go as prompts until the next slash command.
- Messages older than 10 minutes when they arrive, for example after downtime, are skipped.
- The bot takes the first 100 items of a gallery. It counts the rest as items that it cannot read.
- When more messages came between two syncs than the homeserver sends at once, the bot reads up to 1000 of the rest in each chat. When it cannot read them all, it says so in that chat.
- The homeserver keeps its own copy of each file. The files on this machine are readable by your user; see [Files](#files).
- The bot works on one thread. While it moves a file, it answers no chat, up to 1 minute. While it hears a voice message, it answers no chat either: up to 1 minute to fetch the recording, up to 2 minutes for each of the two runs of `ffmpeg`, and up to 2 minutes for all runs of `whisper-cli`. `whisper-cli` runs once for each stretch of speech, so each pause adds one run. While it makes a voice message, it answers no chat either: up to 1 minute for the voice server and `ffmpeg` together. The same holds in a call, for each utterance that whisper hears and each sentence that the bot says: meanwhile the bot answers no chat. Phonon makes speech about 8 times faster than real time on a desktop GPU, and about 2 times faster on an 8-core desktop CPU. The bot sees a barge-in only between two sentences. Pictures from the agent post without a thumbnail; the homeserver makes one.
- The last message of a turn comes 0.5 s to 1 s after herdr reports the agent idle. While a turn is under way, the bot polls herdr every 0.5 s; otherwise every 3 s, which is also the delay of an away notice and of a prompt from the machine. herdr's own idle detection and the homeserver add to it.
- The bot keeps the 5 s wait of files, the kept message of a chat without an agent, the corrections and notes that wait for the end of a choice, and a prompt from the machine that cannot go back to its queue in memory; a restart loses them. While the bot is down, a change of an agent's state is not reported, also with away on.
- A queue of `herdr-matrix prompt`, `send` or `react` holds 1000 entries at most. The bot empties a queue with more, and says so in the journal.
- The bot knows an agent by herdr's pane id. See [What is not enforced](SECURITY.md#what-is-not-enforced).
- An outage shows only in `journalctl --user -u herdr-matrix`.
