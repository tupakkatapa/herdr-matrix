# Development

## Setup

Run `nix develop`, or `direnv allow`. The shell has the Rust toolchain and installs the pre-commit hooks.

## Checks

| Check | Command |
|---|---|
| Tests | `cargo test` |
| Lints | `cargo clippy --all-targets -- -D clippy::pedantic -D clippy::cognitive_complexity` |
| Format | `nix fmt` |
| Flake | `nix flake check`: formatting, the module checks, the advisory audit, the call helper's clippy and the gate VM test |

There is no CI. The pre-commit hooks are the gate: they run the formatter, clippy and the tests when Rust files or what the tests read change (about 25 s), and `nix flake check` when Nix files or the package's inputs change (seconds when cached, about 2 min with the VM test). The package build does not run the tests: the hook does. Never skip them.

## The call helper

`call/` is a crate of its own, with its own lock file. Build it with `nix build .#herdr-matrix-call`: it needs libwebrtc, which the shell does not have.

Do not run `cargo update` in `call/`. `livekit` and `webrtc-sys` are pinned to the libwebrtc release of nixpkgs' `livekit-libwebrtc` (see `call/Cargo.toml`). A newer version needs a newer libwebrtc.

## Latency

`examples/latency.rs` measures the bot's side of a turn's end: from a pi agent going idle with its answer to the `PUT /send` of that answer. herdr and the homeserver are fakes. Run `cargo run --example latency -- [turns]` (10 turns by default). It prints each turn and the min, mean and max.

## Layout

- `flake.nix`: the outputs, the shell, the formatter and the hooks.
- `nix/packages/`: `herdr-matrix` (the bot), `herdr-matrix-call` (the call helper), `audio-cpp` (the voice server).
- `nix/homeModules/herdr-matrix/`: the Home Manager module (every option) and the model download.
- `nix/nixosModules/herdr-matrix-gate.nix`: the NixOS module of the chat gate.
- `nix/checks/`: the flake checks, with the gate VM test.
- `call/`: the call helper, which carries a call's audio.
- `src/`:
  - `main.rs`: the command line. `app.rs`: settings from the environment, and the service loop: ticks, and the steps of the calls between them.
  - `bot/`: the chat with the owner. `bot/inbound/` takes what the owner sends.
  - `matrix/`: the client-server API, the HTTP transport and the sync. `matrix/syncs.rs` runs the sync of each user on a thread of its own.
  - `worker.rs`: a thread that runs jobs in order and wakes the service loop with each result.
  - `gate/` is the chat gate; `chats.rs` is its client.
  - `herdr.rs`: herdr's CLI. `kind/`: the agent kinds (Claude Code, pi, OpenCode); `kind/kinds.json` holds their facts for the bot and the module.
  - `voice.rs`: whisper.cpp and the voice server. `helper.rs`: the bot's side of the call helper.
  - `wake.rs`: the wakes that the agents set, and systemd-analyze, which reads their calendar expressions. `bot/wakes.rs` keeps them and gives each as a prompt from the machine.
  - `bot/status.rs`: the status of each agent, a pinned notice in its chat that each next status edits.
  - `bot/polls.rs`: the polls of the agents. `bot/inbound/votes.rs` takes the owner's vote to the agent.
  - `seen.rs`: what the bot saw of the owner, and the file of each agent that `owner seen` prints. `bot/seen.rs` takes it from the syncs and writes the files. `bot/outbox.rs` holds the agents' messages while the owner types.
  - `commands.rs`: what the owner may type or say. `render.rs`: text as the chat shows it.
  - `state.rs`, `inbox.rs`, `files.rs`, `media.rs`, `process.rs`, `json.rs`, `error.rs`: state, queues, files and helpers.
- `tests/`: `bot/` runs the bot against fakes, `matrix_http/` the client against a local server, `tools.rs` the programs the bot runs and the command line.
- `docs/`: `REFERENCE.md` (the rules), `SECURITY.md` (the trust model), `guide.md` (the agent guide, which the binary and the package carry). `docs/local/` holds local notes and is not in git.

## Errors

- The library uses `crate::Error` from `src/error.rs`, a `thiserror` enum by where it fails. `Setting` is a missing or wrong setting, `Refused` a request that cannot be done, `Malformed` data the bot cannot read (a bug). The chat shows `Could not <verb>: <error>`. `app::serve` logs a failed tick and backs off; it never stops the bot.
- The gate uses the same type. `gate::serve` sends each error to the caller as `{"error": "..."}`, and fails only when it cannot write.
- `src/main.rs` and the call helper use `anyhow`. The binary prints `herdr-matrix: <error>` and exits 1; a usage error exits 2.

## Conventions

- A bug fix starts with a test that fails for the reason of the bug.
- Breaking changes are fine: the owner is the only user. Mark each one in `CHANGELOG.md` with a one-line migration.
- No lint suppressions. Fix the cause.
- A comment describes the code, never the edit.
- Docs use Simplified Technical English: short sentences, active voice, one word for one meaning.
- `README.md` is the guide, `docs/REFERENCE.md` the rules, `docs/SECURITY.md` the trust model. `CHANGELOG.md` is minimal and cumulative.
