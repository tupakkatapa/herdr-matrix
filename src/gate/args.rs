//! The arguments of `herdr-matrix chats`.

use super::time::moment;
use super::{Range, Request};
use crate::{Error, Result};

/// Messages around each hit of `search` without `--context`
const CONTEXT: usize = 2;

pub const USAGE: &str = "usage: herdr-matrix chats rooms | read <room> [count] [--since T] [--until T] [--from END] | search <room> <words>... [--since T] [--until T] [--context N] | send <room> <text>...; T is <n>h, <n>d, <n>w, YYYY-MM-DD or YYYY-MM-DDTHH:MM[:SS][Z], in UTC";

/// The arguments after the room of `read` and `search`.
#[derive(Default)]
struct Args {
    words: Vec<String>,
    range: Range,
    from: Option<String>,
    context: Option<usize>,
}

impl Args {
    /// `rest`, with `--since`, `--until` and the flag `extra` anywhere in
    /// it.
    fn parse(rest: &[String], now: i64, extra: &str) -> Result<Self, &'static str> {
        let mut args = Self::default();
        let mut rest = rest.iter();
        while let Some(arg) = rest.next() {
            if !arg.starts_with("--") {
                args.words.push(arg.clone());
                continue;
            }
            if !["--since", "--until", extra].contains(&arg.as_str()) {
                return Err("unknown flag");
            }
            let value = rest.next().ok_or("a flag without its value")?;
            args.set(arg, value, now)?;
        }
        Ok(args)
    }

    fn set(&mut self, flag: &str, value: &str, now: i64) -> Result<(), &'static str> {
        match flag {
            "--since" => self.range.since = Some(moment(value, now)?),
            "--until" => self.range.until = Some(moment(value, now)?),
            "--from" => self.from = Some(value.to_owned()),
            _ => self.context = Some(value.parse().map_err(|_| "--context is not a number")?),
        }
        Ok(())
    }
}

fn read(room: String, args: Args) -> Result<Request, &'static str> {
    let count = match args.words.as_slice() {
        [] => None,
        [count] => Some(
            count
                .parse::<usize>()
                .ok()
                .filter(|&n| n > 0)
                .ok_or("the count is not a positive number")?,
        ),
        _ => return Err("too many arguments"),
    };
    Ok(Request::Read {
        room,
        count,
        from: args.from,
        range: args.range,
    })
}

fn search(room: String, args: Args) -> Result<Request, &'static str> {
    if args.words.is_empty() {
        return Err("no words");
    }
    Ok(Request::Search {
        room,
        words: args.words,
        context: args.context.unwrap_or(CONTEXT),
        range: args.range,
    })
}

fn request(argv: &[String], now: i64) -> Result<Request, &'static str> {
    let Some((op, rest)) = argv.split_first() else {
        return Err("no command");
    };
    let room = || {
        rest.first()
            .filter(|room| !room.is_empty() && !room.starts_with("--"))
            .cloned()
            .ok_or("no room")
    };
    match op.as_str() {
        "rooms" if rest.is_empty() => Ok(Request::Rooms),
        "rooms" => Err("rooms takes no arguments"),
        "read" => read(room()?, Args::parse(&rest[1..], now, "--from")?),
        "search" => search(room()?, Args::parse(&rest[1..], now, "--context")?),
        "send" => {
            let room = room()?;
            let text = rest[1..].join(" ");
            if text.is_empty() {
                return Err("no text");
            }
            Ok(Request::Send { room, text })
        }
        _ => Err("unknown command"),
    }
}

/// The request of the arguments of `herdr-matrix chats`; `now` is in
/// milliseconds since the epoch.
///
/// # Errors
/// When the arguments do not fit the usage: one line that holds it.
pub fn parse(argv: &[String], now: i64) -> Result<Request> {
    request(argv, now).map_err(|why| Error::Refused(format!("{why}; {USAGE}")))
}
