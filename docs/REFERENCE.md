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
- [Settings](#settings)
- [Prompts from the machine](#prompts-from-the-machine)
- [Agent kinds](#agent-kinds)
- [Command line](#command-line)
- [Troubleshooting](#troubleshooting)
- [Limitations](#limitations)

## Messages and answers

- The bot puts `[Matrix]` before each message, so that the agent answers for a phone. The [agent guide](#agent-guide) tells the agent what the prefix means. A message that starts with `/` goes without it, as a Claude Code slash command.
- With `speak.enable`, the prefix is `[Matrix] [spoken]` when the answer is to be spoken: in a call, after `!speak on`, and for a voice message after `!speak voice`. When a call ends before the turn does, `!speak` decides. See [Spoken answers](#spoken-answers).
- A slash command that gives no answer in the transcript shows the agent's screen, under the line `Keys work on this screen: write esc or enter.`
  - While that screen is up, a message that is one key with a name goes to the agent as that key. The keys are `esc`, `enter`, `tab`, `space`, `up`, `down`, `left` and `right`. A word for a key (`escape`, `cancel`) works too, also spoken.
  - When the screen has numbered options, the bot shows them as a [choice](#choices). A tap or a number picks one, and `y` and `n` go as keys too. Without numbered options, a number, `y` and `n` go as prompts.
  - After a key, the bot shows the screen again.
  - Any other message goes to the agent as a prompt and ends the screen. `!stop` ends it too: it sends `esc`. The screen also ends when the agent works or waits on a choice.
- A read receipt on your message means that the agent has it. While the agent works, the chat shows it typing.
- A message of the agent that is one code block and nothing else has the code alone as its plain text. So "copy" in a client that copies the plain text, as Element X does, gives the code without the fence lines.
- Progress comes as quiet notices. The last message of a turn comes as a normal message, which notifies. When that message already went out as progress, the bot sends it again to notify. When that message is longer than 500 characters, the bot says `<name> is done; its answer is above.` in its place. A spoken answer is spoken in both cases.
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
- The bot cannot read stickers, polls, encrypted messages and other kinds of event. It says so, and sends the agent nothing. About encrypted messages, it says so once in 10 minutes in each chat. An emote (`/me`) and a location go to the agent as text. The bot ignores a notice.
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
- `!transcript` works, and `!help` lists it, once [`transcribe.model`](#voice-model) is set. `!transcript` alone says whether the text shows.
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
- `!transcript off` goes back to the default: no notice. The choice is for all chats, and stays after a restart of the bot. `!transcript` alone says the current choice. Without `transcribe.model`, `!transcript` answers `Voice messages are not set up: set transcribe.model.`
- The notice also comes after `!transcript off` in these cases:
  - The text became a key or a command: `🗣️ <text> → <key or command>`.
  - You said it in a call (see [Hearing](#hearing)).
- The text of the notice is in italics. An unsure word `[word?]` is upright and bold. A key or a command is code. Marks such as `*` in what you said stay as they are.
- When the bot cannot hear the voice message, it says so, also after `!transcript off`. A voice message without words, such as `(wind blowing)` or `[MUSIC]` alone, gets `Could not understand the voice message. Say it again, or write it.` and goes to no agent.
- A pause of 1 s or more shows as `…` in the text. Silence at the start and at the end is cut. A recording shows its 8 longest pauses. The shorter ones show no mark. A word said twice, before and after a pause, stays twice.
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
- `curl` tries a download 6 times, 10 s apart, on any error. When a download still fails, `herdr-matrix-models` starts again: after 30 s, and after up to 30 min when it fails again and again.
- Watch the download with `journalctl --user -u herdr-matrix-models -f`.
- While the model downloads, the bot refuses voice messages with a note that says so. Without `transcribe.model`, it refuses them.
- `language` takes what `whisper-cli -l` takes.
- The bot takes at most 2 minutes to hear a voice message: all runs of `ffmpeg` and `whisper-cli` for it share that time.
- `vocabularyFile` names words that whisper hears badly, such as names. Put one word or phrase on a line. `#` starts a comment. The bot gives whisper the words in file order, up to about 600 characters, and logs `vocabulary: <n> words do not fit` for the rest.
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
- The voice message says "Code left out." in place of each run of code blocks. It says a link as its label, and leaves out bare addresses and the marks of code, bold, headings, lists and quotes. It says a colon before a space as a full stop: Phonon misspeaks the words right after a colon.
- A long message is cut at the end of a sentence after about 1500 characters. The voice message then ends with "The rest is in the text."
- A message with nothing to say, such as code alone, gets no voice message.
- When the voice server, `ffmpeg`, the upload or the send fails, the bot logs `error: <pane> voice reply: <error>`. The text is out already.
  - While the server does not run, the error is `the voice is not ready; it may still start or download`.
  - When the server does not answer within 1 minute, the bot leaves it alone for 1 minute and speaks no answer. The error is then `the voice server did not answer in time; the bot tries it again in <n> s`. Each next time-out in a row doubles that time, up to 30 minutes.
  - The first failure in a run of the bot also posts the quiet notice `Could not speak the answer: <error>`, also in a call.
- In a call, the answer to what you said is said in the call. See [Calls](#calls).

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
- When the homeserver or the call service cannot be reached or fails, the bot tries again to join: 3 s later, then twice as long after each failure, 1 minute at most, while your membership lasts. The journal says the failure once. At the first failure, the chat says `Could not join the call yet: <why>. I try again while you are in the call.`
- When the bot cannot join for another reason, it says once in that chat `Could not join the call: <why>`, for example `its service <url> is not call.serviceUrl`. It tries again when you start a new call.
- When the bot joins, it says what works as a quiet notice: `Joined the call: I hear you and say each answer.` Without `speak.enable`, it says `Joined the call: I hear you; answers come as text only.` Without `transcribe.model`, it says `Joined the call, but I cannot hear you: set transcribe.model.`
- The bot leaves the call in these cases:
  - You hang up, or your membership expires.
  - The chat ends.
  - The helper exits.
  - The bot loses its membership.
  - Anyone beside you is in the call.
  - No one else is in the call for 2 minutes.
- In the last four cases, the bot says why in the call, if the helper still runs and the bot has a voice. Then it leaves and says why in the chat:
  - `I left the call: my audio connection ended. Hang up and call again.`
  - `I left the call: the homeserver ended my membership of it. Hang up and call again.`
  - `I left the call: another participant joined (a second device of yours counts). Hang up and call again.`
  - `I left the call: you were not in it for 2 minutes. Call again to talk.`
- After it left in one of these cases, the bot does not join that call again. It joins when you hang up and call again.
- The homeserver ends the bot's membership 30 s after the bot stops (delayed events, MSC4140):
  - The bot puts that end off every 10 s, and before each slow step, such as whisper or a sentence of the voice.
  - While the bot is in a call, it waits 10 s at most after a failure before it tries again.
  - When its membership ends all the same, for example by the delayed leave of the run before a restart, the bot puts it back.
  - A homeserver without delayed events keeps the membership of a bot that crashed, until it expires after 4 hours. The bot logs `call: the homeserver has no delayed events; the bot's membership outlasts a crash` once.
- The bot renews its membership every 3.6 hours or so. As matrix-js-sdk does, it keeps the `created_ts` of its join and raises `expires` to 4 hours after the renewal.
- After a restart, the bot reads the call memberships of each chat once. It joins a call that you are still in, and ends its own membership of a call that ended.
- The journal says `<room or pane> call joined` and `<room or pane> call left: <why>`. For the lines of the helper, see [Helper protocol](#helper-protocol).

### Hearing

- The helper hears only you: a participant of the call whose identity starts with your user id and `:`. It does not receive the audio of the other participants.
- It finds speech by its level above the background noise. Speech starts after about 0.3 s of sound. A shorter sound, such as a click, is ignored. An utterance ends after 0.7 s of silence, or at 60 s.
- whisper hears each utterance with the settings of [Voice model](#voice-model), the vocabulary too. Without `transcribe.model`, the bot hears nothing in the call, and the journal says `<room or pane> call: no transcriber; nothing said in it is heard` once a call.
- An utterance without words, such as `[BLANK_AUDIO]` or `(silence)`, is dropped without a notice.
- The bot then acts as for a voice message (see [Voice messages](#voice-messages)). It posts the quiet notice `🗣️ <text>`, also after `!transcript off`, and turns keys and command words into keys and commands. The chat keeps the record of what reached the agent.
- The notice goes in the main timeline of the chat of the call, not in a thread, and is not a reply.
- In the main chat, the attached agent gets the prompt. In an own chat, the agent of that chat gets it.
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
- What you say answers only the question that the chat shows. While another tool call of the agent waits, a permission prompt can be on the screen in front of the question. The bot then refuses what you say, as for a permission prompt.
- Any other choice is a permission prompt (a command to run, a file to write) or the screen of a slash command. For such a choice, the bot says its question and "Answer in the chat." Only a tap or a typed answer in the chat answers it.
  - While it is open, nothing that you say in the call goes to the agent, except "escape" or "cancel", which sends `esc`.
  - The bot posts the notice of what it heard, then `Not sent: answer this choice in the chat.` It says this in the call once a choice.
  - Commands still work.
- A voice message is different: a voice message "yes" answers a permission prompt (see [Limitations](#limitations)). In a call, the microphone is open all the time, and speech near you can be heard as "yes".

### Files and journal

- The helper writes each utterance to a directory of the call, `calls/<id>` in the files directory (see [Troubleshooting](#troubleshooting)). The bot writes there what it says.
- The bot removes each file after use, and the directory when the call ends. At start, it removes `calls` whole.
- The bot refuses an utterance that is not a regular file in that directory, and logs `error: <room or pane> call: <path> is not a file in <directory>`.
- The journal says these lines, with the length in characters. It never shows the text.
  - `<room or pane> call heard <length>` for each utterance
  - `<room or pane> call said <length>` for each answer that the call played to its end
  - `<room or pane> call barge-in` when you spoke over the bot
- Not verified: a call from Element X on a phone. The helper was tested only against a second helper on a local LiveKit server.

### Helper protocol

The bot and the helper exchange JSON lines: the bot writes to the helper's stdin, the helper writes to its stdout. Each line is one object.

| Line | Direction | Fields | What follows |
|---|---|---|---|
| Join | Bot to helper, the first line | `url`: the media server. `token`: the token of the media server. `owner`: the start of the owner's identity, `<user id>:`. `dir`: the directory of the call's audio | The helper joins the room and hears only the owner |
| Say | Bot to helper | `say`: the path of a wav in `dir` | The helper plays the files in order |
| Cue | Bot to helper | `cue`: `"working"` | The helper plays the cue |
| Quit | Bot to helper | `quit`: `true` | The helper stops what it plays, leaves the room and exits. A closed stdin does the same |
| `joined` | Helper to bot | `event`, `room`, `identity`: the helper's own identity | The bot logs it |
| `participants` | Helper to bot | `event`, `count`: the participants beside the helper, the owner too | At the join, and when a participant comes or goes. Above 1, the bot leaves the call, and drops the `heard` lines that came with it. At 0 for 2 minutes, the bot leaves the call |
| `participant` | Helper to bot | `event`, `identity` | The helper receives the audio of this participant, the owner. The bot logs it |
| `heard` | Helper to bot | `event`, `path`: the wav of one utterance in `dir`, `ms`: its length | whisper hears it. See [Hearing](#hearing) |
| `barge_in` | Helper to bot | `event` | The owner spoke while the helper played. The helper dropped its queue. The bot removes the files and makes no more sentences |
| `said` | Helper to bot | `event`, `path`: a wav of a Say line | The wav played to its end. The bot removes it |
| `error` | Helper to bot | `event`, `message` | The bot logs it. After a failure that ends the helper, the bot leaves the call |
| `left` | Helper to bot | `event` | The helper left the room. The bot leaves the call |

- The helper ignores a line that is not JSON, or that is none of Say, Cue and Quit, such as `{"cue": "other"}` or `{"quit": false}`. A Say line whose wav the helper cannot read gives an `error` line.
- A join line that the helper cannot read, or one with an empty `owner`, gives an `error` line, and the helper exits with code 1.
- The bot logs each line of the helper that it does not act on as `<room or pane> call helper: <line>`: `joined`, `participant`, `error`, `left`, `participants` of 1 or less, an unknown event, and a line that is not JSON.
- The bot ignores a `said` line whose path it did not give the helper. It refuses a `heard` path that is not a regular file in `dir`. See [Files and journal](#files-and-journal).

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

### Voice and calls

These options of `programs.herdr.matrix` set voice messages, spoken answers and calls. Each option links to its section.

| Option | Default | What it sets |
|---|---|---|
| [`transcribe.model`](#voice-model) | `null`: voice messages are refused | The whisper.cpp model that hears voice messages and calls |
| [`transcribe.language`](#voice-model) | `"auto"`: whisper detects the language | The language, as `whisper-cli -l` takes it |
| [`transcribe.vocabularyFile`](#voice-model) | `null` | A file of words that whisper hears badly, such as names |
| [`transcribe.vad`](#voice-model) | `null` | A Silero VAD model, so whisper hears only speech |
| [`transcribe.markUnsure`](#voice-messages) | `true` | Marks an unsure word as `[word?]` |
| [`transcribe.package`](#voice-model) | `pkgs.whisper-cpp` | The whisper.cpp build |
| [`transcribe.gpu`](#voice-model) | `null`: `whisper-cli` chooses | The GPU that whisper uses, by its number |
| [`speak.enable`](#spoken-answers) | `false` | Spoken answers, and answers said in a call |
| [`speak.model`](#spoken-answers) | `phonon-31m-en-q8_0.gguf` | The Phonon model, a GGUF file |
| [`speak.voice`](#spoken-answers) | Harper | The voice, a file of Phonon's voices |
| [`speak.threads`](#spoken-answers) | `8` | The CPU threads of the voice server |
| [`speak.package`](#spoken-answers) | `pkgs.callPackage ./nix/packages/audio-cpp { }` | The audio.cpp build |
| [`call.enable`](#calls) | `false` | Joins the calls that you start. Needs `call.serviceUrl` and `transcribe.model` |
| [`call.package`](#helper-protocol) | `pkgs.callPackage ./nix/packages/herdr-matrix-call { }` | The helper that carries the audio of a call |
| [`call.serviceUrl`](#joining) | `null` | The authorization service of the media server, as your call names it. The bot sends an OpenID token there only |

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
- When herdr fails to take the prompt, it goes back to the queue. A prompt that cannot go back to the queue waits in memory. The journal says so once.
- Home Manager puts the binary on your `PATH`. A systemd unit, whose `PATH` is not yours, uses `${config.programs.herdr.matrix.package}/bin/herdr-matrix`.

## Agent kinds

The bot works with every agent that herdr knows: it sends prompts and keys, and it shows the status and the screen. It reads the answers of Claude Code and pi from their own session files, and those of OpenCode from its database. An agent of another kind posts its screen at the end of a turn.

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

`journalctl --user -u herdr-matrix` shows errors as `error: <error>`. In the chat, a failure reads `Could not <what>: <error>`.

- Each delivered prompt, voice message, file, key, answer, correction, deletion, reaction and command has one line: the pane, the kind, and the length of a text. The journal never shows the text.
- A number or a 👍 that picks a choice has the kind `reaction`, with the key. A reaction note has the kind `reacted`, and the note of a removed reaction `unreacted`. What you said in a call has the kind `call`. A prompt from the machine has the kind `local`.
- A reaction of an agent shows as `<pane> react <emoji>` or `<pane> react cleared`. A dropped one shows as `reaction for "<pane>" dropped: <why>`.
- A dropped prompt or note shows why, and so does a prompt that waits or a note that is held.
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
| Files and voice messages fail | The files directory is not the bot user's own, mode `0700`, or it is a symlink. | Read the journal, then fix the directory. |
| `herdr-matrix chats` says `the homeserver answered 401 M_UNKNOWN_TOKEN` | The token in `gate.tokenFile` is wrong, or its session logged out. | Put a token of a live session in the file. |
| The chat says `Some of your messages did not reach me. Send them again.` | More messages came between two syncs than the bot could read: over 1000, or the homeserver refused the read. The journal shows `error: gap in <room>: <why>`. | Send the messages again. |
| `herdr-matrix chats` fails otherwise | The gate refused the request, or the homeserver failed. | Read `journalctl -u 'herdr-matrix-gate-*'`: one line per request, the command and `ok` or the error. |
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
- A one-word voice message such as "yes" answers a choice at once, a permission prompt too, and whisper may hear such a word in noise. What you say in a call does not answer a permission prompt. See [Calls](#calls).
- In a call, the helper finds speech by its level alone: a loud noise near you can be an utterance, and soft speech in noise can be lost.
- The bot cannot see that a slash command opened a dialog: herdr reports the agent idle. A message that is not a key goes into the open dialog as typed text. `!stop` sends `esc`, which closes most dialogs. The bot keeps the screen of a slash command in memory. After a restart, keys go as prompts until the next slash command.
- Messages older than 10 minutes when they arrive, for example after downtime, are skipped.
- The bot takes the first 100 items of a gallery. It counts the rest as items that it cannot read.
- When more messages came between two syncs than the homeserver sends at once, the bot reads up to 1000 of the rest in each chat. When it cannot read them all, it says so in that chat.
- The homeserver keeps its own copy of each file. The files on this machine are readable by your user. See [Files](#files).
- The bot works on one thread. It answers no chat while it does one of these:
  - It moves a file: up to 1 minute.
  - It hears a voice message: up to 1 minute to fetch the recording, and up to 2 minutes for all runs of `ffmpeg` and `whisper-cli` together. `whisper-cli` runs once for each stretch of speech.
  - It makes a voice message: up to 1 minute for the voice server and `ffmpeg` together.
  - In a call, it hears an utterance or makes a sentence. Phonon makes speech about 8 times faster than real time on a desktop GPU, and about 2 times faster on an 8-core desktop CPU. The bot sees a barge-in only between two sentences.
- Pictures from the agent post without a thumbnail. The homeserver makes one.
- The last message of a turn comes 0.5 s to 1 s after herdr reports the agent idle. herdr's own idle detection and the homeserver add to it.
- While a turn is under way, the bot polls herdr every 0.5 s. Otherwise it polls every 3 s, which is also the delay of an away notice and of a prompt from the machine.
- The bot keeps these in memory, and a restart loses them:
  - the 5 s wait of files
  - the kept message of a chat without an agent
  - the corrections and notes that wait for the end of a choice
  - a prompt from the machine that cannot go back to its queue
- While the bot is down, a change of an agent's state is not reported, also with away on.
- A queue of `herdr-matrix prompt`, `send` or `react` holds 1000 entries at most. The bot empties a queue with more, and says so in the journal.
- The bot knows an agent by herdr's pane id. See [What is not enforced](SECURITY.md#what-is-not-enforced).
- An outage shows only in `journalctl --user -u herdr-matrix`.
