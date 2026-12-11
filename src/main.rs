use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use herdr_matrix::app::{
    Target, WakeCommand, from_env, nap, owner_seen, queue_file, queue_hook, queue_play, queue_poll,
    queue_prompt, queue_reaction, queue_status, serve, wake,
};
use herdr_matrix::wake::Schedule;
use herdr_matrix::{chats, gate};

const USAGE: &str = "usage: herdr-matrix                                run the bot, as its service does
       herdr-matrix prompt <agent> <text>...       queue a prompt for an agent; it waits while the agent works or waits on a choice, and is dropped when the name matches no agent or several, or after 10 minutes
       herdr-matrix prompt --cwd <dir> <text>...   the same, for the one agent working in <dir>
       herdr-matrix send <file> [caption]...       post a file to the owner's chat, from a herdr pane
       herdr-matrix play <file> [caption]...       play an audio file in the owner's call, from a herdr pane
       herdr-matrix react <emoji> [--to <words>]   react to the owner's newest message this agent got, or to the newest that holds the words; from a herdr pane
       herdr-matrix react --clear [--to <words>]   remove that reaction
       herdr-matrix status <text>...               set this agent's status: one message in its chat, pinned, that each next status edits; from a herdr pane
       herdr-matrix status --clear                 unpin and remove that message
       herdr-matrix poll <question> <option>...    ask the owner a single choice of 2 to 6 options, as a poll in this agent's chat; the first vote comes back as a prompt; from a herdr pane
       herdr-matrix wake at <when> <text>...       prompt this agent once, at the next time of a systemd calendar expression, such as \"2026-12-24 09:00\"; from a herdr pane
       herdr-matrix wake every <when> <text>...    the same at each time of the expression, 15 minutes apart at least, such as \"Mon..Fri 08:00\"
       herdr-matrix wake list                      this agent's wakes, with their ids
       herdr-matrix wake cancel <id>               cancel a wake of this agent
       herdr-matrix owner seen                     when the bot last saw the owner in this agent's chat: message, read receipt, presence and typing
       herdr-matrix chats rooms|read|search|send   the owner's bridged chats, through the gate
       herdr-matrix guide                          print how the chat works, for an agent
       herdr-matrix backfill                       hear the owner's voice messages in the chats again, and record those the record lacks; sends nothing
       herdr-matrix hook                           report a turn to the bot, as a hook of Claude Code: its JSON on stdin; says nothing and exits 0
       herdr-matrix gate                           answer one request of the gate, on stdin and stdout
       herdr-matrix help                           this text";

const GUIDE: &str = include_str!("../docs/guide.md");

/// The commands after which `-h` and `--help` print the usage
const HELPED: [&str; 11] = [
    "send", "play", "prompt", "react", "status", "poll", "wake", "owner", "guide", "hook",
    "backfill",
];

/// Set by SIGTERM and SIGINT: the bot hangs up its calls and stops
static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

/// SIGTERM and SIGINT set `STOP`.
fn stop_on_signals() {
    let handler = stop as extern "C" fn(libc::c_int);
    for signal in [libc::SIGTERM, libc::SIGINT] {
        // SAFETY: the handler only stores to an atomic, which a signal
        // handler may do
        unsafe {
            libc::signal(signal, handler as libc::sighandler_t);
        }
    }
}

/// True for an argument after a command that asks for the usage; alone,
/// `help` asks too.
fn help(arg: &str) -> bool {
    matches!(arg, "-h" | "--help")
}

/// Queues the event of the hook on stdin. A hook that fails would show in
/// the agent's turn: it says nothing and exits 0, and the bot ends the turn
/// as it does without hooks.
fn hook(env: &dyn Fn(&str) -> Option<String>) -> ExitCode {
    let _ = queue_hook(env, &mut std::io::stdin().lock());
    ExitCode::SUCCESS
}

/// Records the voice messages that the record lacks; each one it could
/// not hear, and each room it could not read, goes to stderr and makes the
/// exit 1.
fn backfill(env: &dyn Fn(&str) -> Option<String>) -> anyhow::Result<ExitCode> {
    let (wake, _woken) = std::sync::mpsc::channel();
    let done = from_env(env, &wake)?.backfill()?;
    for (id, err) in &done.failed {
        eprintln!("herdr-matrix: {id}: {err}");
    }
    println!("Recorded {} voice messages.", done.written);
    Ok(if done.failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Does what `herdr-matrix wake` asks with `args`, and prints what it says;
/// other arguments print the usage.
fn wake_command(env: &dyn Fn(&str) -> Option<String>, args: &[String]) -> anyhow::Result<ExitCode> {
    let text = args.get(2..).map(|text| text.join(" ")).unwrap_or_default();
    let command = match args {
        [how, when, rest @ ..] if how == "at" && !rest.is_empty() => {
            WakeCommand::Set(Schedule::At, when, &text)
        }
        [how, when, rest @ ..] if how == "every" && !rest.is_empty() => {
            WakeCommand::Set(Schedule::Every, when, &text)
        }
        [what] if what == "list" => WakeCommand::List,
        [what, id] if what == "cancel" => WakeCommand::Cancel(id),
        _ => {
            eprintln!("{USAGE}");
            return Ok(ExitCode::from(2));
        }
    };
    println!("{}", wake(env, command)?);
    Ok(ExitCode::SUCCESS)
}

/// Queues what `herdr-matrix status` asks with `args`; other arguments
/// print the usage.
fn status_command(
    env: &dyn Fn(&str) -> Option<String>,
    args: &[String],
) -> anyhow::Result<ExitCode> {
    let text = match args {
        [flag] if flag == "--clear" => None,
        [first, ..] if first != "--clear" => Some(args.join(" ")),
        _ => {
            eprintln!("{USAGE}");
            return Ok(ExitCode::from(2));
        }
    };
    queue_status(env, text.as_deref())?;
    Ok(ExitCode::SUCCESS)
}

/// Queues what `herdr-matrix poll` asks with `args`; no arguments print
/// the usage.
fn poll_command(env: &dyn Fn(&str) -> Option<String>, args: &[String]) -> anyhow::Result<ExitCode> {
    let [question, options @ ..] = args else {
        eprintln!("{USAGE}");
        return Ok(ExitCode::from(2));
    };
    queue_poll(env, question, options)?;
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("herdr-matrix: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> anyhow::Result<ExitCode> {
    let env = |name: &str| std::env::var(name).ok();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] if env("HERDR_MATRIX_HOMESERVER").is_none() && env("HERDR_MATRIX_TOKEN").is_none() => {
            eprintln!("{USAGE}");
            return Ok(ExitCode::from(2));
        }
        [] => {}
        [arg] if help(arg) || arg == "help" => {
            println!("{USAGE}");
            return Ok(ExitCode::SUCCESS);
        }
        [command, arg] if help(arg) && HELPED.contains(&command.as_str()) => {
            println!("{USAGE}");
            return Ok(ExitCode::SUCCESS);
        }
        [command, arg] if (help(arg) || arg == "help") && command == "chats" => {
            println!("{}", gate::USAGE);
            return Ok(ExitCode::SUCCESS);
        }
        [command] if command == "guide" => {
            print!("{GUIDE}");
            return Ok(ExitCode::SUCCESS);
        }
        [command] if command == "hook" => return Ok(hook(&env)),
        [command] if command == "backfill" => return backfill(&env),
        [command, flag, dir, text @ ..]
            if command == "prompt" && flag == "--cwd" && !text.is_empty() =>
        {
            queue_prompt(&env, Target::Cwd(dir), &text.join(" "))?;
            return Ok(ExitCode::SUCCESS);
        }
        [command, agent, text @ ..]
            if command == "prompt" && agent != "--cwd" && !text.is_empty() =>
        {
            queue_prompt(&env, Target::Agent(agent), &text.join(" "))?;
            return Ok(ExitCode::SUCCESS);
        }
        [command, file, caption @ ..] if command == "send" => {
            queue_file(&env, Path::new(file), &caption.join(" "))?;
            return Ok(ExitCode::SUCCESS);
        }
        [command, file, caption @ ..] if command == "play" => {
            queue_play(&env, Path::new(file), &caption.join(" "))?;
            return Ok(ExitCode::SUCCESS);
        }
        [command, what, rest @ ..] if command == "react" => {
            let to = match rest {
                [] => None,
                [flag, words @ ..] if flag == "--to" && !words.is_empty() => Some(words.join(" ")),
                _ => {
                    eprintln!("{USAGE}");
                    return Ok(ExitCode::from(2));
                }
            };
            let key = Some(what.as_str()).filter(|key| *key != "--clear");
            queue_reaction(&env, key, to.as_deref())?;
            return Ok(ExitCode::SUCCESS);
        }
        [command, rest @ ..] if command == "status" => return status_command(&env, rest),
        [command, rest @ ..] if command == "poll" => return poll_command(&env, rest),
        [command, rest @ ..] if command == "wake" => return wake_command(&env, rest),
        [command, what] if command == "owner" && what == "seen" => {
            println!("{}", owner_seen(&env)?);
            return Ok(ExitCode::SUCCESS);
        }
        [command, request @ ..] if command == "chats" => {
            let answer = chats::ask(&env, request)?;
            println!("{}", serde_json::to_string_pretty(&answer)?);
            return Ok(ExitCode::SUCCESS);
        }
        [command] if command == "gate" => {
            gate::serve(
                &env,
                &mut std::io::stdin().lock(),
                &mut std::io::stdout().lock(),
                &|line| eprintln!("{line}"),
            )?;
            return Ok(ExitCode::SUCCESS);
        }
        _ => {
            eprintln!("{USAGE}");
            return Ok(ExitCode::from(2));
        }
    }
    let (wake, woken) = std::sync::mpsc::channel();
    let bot = std::cell::RefCell::new(from_env(&env, &wake)?);
    bot.borrow().log_start();
    stop_on_signals();
    let started = std::time::Instant::now();
    serve(
        &mut || bot.borrow_mut().tick(),
        &mut || bot.borrow_mut().call_step(),
        &mut || bot.borrow_mut().pace(),
        &|line| eprintln!("{line}"),
        &mut |wait| nap(wait, &STOP, &woken),
        &|| started.elapsed(),
    );
    bot.borrow_mut().shutdown();
    Ok(ExitCode::SUCCESS)
}
