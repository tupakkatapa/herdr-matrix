//! OpenCode's database: SQLite, read by the `sqlite3` program, one query a
//! turn. A message is a text part of the turn once it ends, by the part's
//! row id.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use serde::Deserialize;
use serde_json::Value;

use super::{Kind, Read, Reader, TAIL, Unread};
use crate::files::open_inside;
use crate::herdr::{Agent, Questions, Turn};
use crate::process::run_bounded;

/// OpenCode's own directory in the data directory
const DIR: &str = "opencode";
/// Why a data directory gives no turn when it has no database
const FOUND: &str = "no file opencode.db or opencode-*.db";
/// Bytes of a database that a confined agent wrote, and of its log
pub const DATABASE_MAX: u64 = 256 * 1024 * 1024;
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(2);
/// The longest wait before a database that took too long is read again
const WAIT_MAX: Duration = Duration::from_mins(1);
/// How long a read stands for a database that did not change: less than
/// a tick of the bot, so that a tick reads each database once
const FRESH: Duration = Duration::from_millis(400);
/// Bytes of a value in the database, such as the input of a tool call
const VALUE_MAX: usize = 16 * 1024 * 1024;
/// Texts read of a turn and the turn before, the newest
const ROWS_MAX: usize = 256;
/// Bytes of the answer of `sqlite3`: the texts in JSON, each character
/// at most 6 bytes
const OUTPUT_MAX: u64 = 8 * TAIL;

/// Reads the session herdr reports, else the newest one of the agent's
/// folder; a confined agent's newest one in its data directory.
pub struct OpenCode;

const LABEL: &str = "opencode";

impl Reader for OpenCode {
    fn label(&self) -> &'static str {
        LABEL
    }

    fn turn(&self, agent: &Agent, home: Option<&Path>) -> Read {
        let session = if let Some(id) = reported(agent) {
            format!("id = {}", quote(id))
        } else {
            let Some(cwd) = agent.cwd.as_deref() else {
                return Ok(None);
            };
            let cwd = cwd
                .strip_suffix('/')
                .filter(|c| !c.is_empty())
                .unwrap_or(cwd);
            format!("directory = {}", quote(cwd))
        };
        let dir = home.map_or_else(data_dir, default_data_dir).join(DIR);
        // `home` stands for the variables too
        let named = home
            .is_none()
            .then(|| std::env::var_os("OPENCODE_DB"))
            .flatten();
        match database(&dir, named.as_deref()) {
            Ok(db) => query(&db, &session),
            Err(tried) => {
                unread(&dir, &tried);
                Ok(None)
            }
        }
    }

    fn confined_turn(&self, state: &Path) -> Read {
        let Some(dir) = Kind::parse(LABEL).dir("XDG_DATA_HOME", state) else {
            return Ok(None);
        };
        let dir = dir.join(DIR);
        if let Some(db) = newest(databases(&dir).filter(|db| bounded(state, db))) {
            query(&db, "true")
        } else {
            unread(&dir, FOUND);
            Ok(None)
        }
    }

    fn by_folder(&self, agent: &Agent) -> bool {
        reported(agent).is_none()
    }
}

/// The database OpenCode writes in `dir`, its own data directory: the one
/// `named` names, as `OPENCODE_DB` does, else the newest of `databases`.
/// What was tried when there is none.
fn database(dir: &Path, named: Option<&OsStr>) -> Result<PathBuf, String> {
    let Some(named) = named.filter(|n| !n.is_empty()) else {
        return newest(databases(dir).filter(|db| regular(db))).ok_or_else(|| FOUND.to_owned());
    };
    let db = dir.join(named);
    if named != ":memory:" && regular(&db) {
        Ok(db)
    } else {
        Err(format!("no file {}, which OPENCODE_DB names", db.display()))
    }
}

/// The files that may be OpenCode's database in `dir`, its own data
/// directory: `opencode.db`, and `opencode-<channel>.db` of a build of a
/// release channel, such as `opencode-stable.db`.
fn databases(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(std::result::Result::ok)
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name == "opencode.db" || (name.starts_with("opencode-") && name.ends_with(".db"))
        })
        .map(|e| e.path())
}

/// The database of `dbs` that changed last, in itself or in its log.
fn newest(dbs: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    let changed = |path: &Path| fs::symlink_metadata(path).and_then(|m| m.modified()).ok();
    dbs.map(|db| (changed(&db).max(changed(&log_of(&db))), db))
        .max()
        .map(|(_, db)| db)
}

/// True for a regular file, not a symlink, as `sqlite3 -nofollow` opens.
fn regular(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

/// True for a database a confined agent wrote in `state`, its state
/// directory, that the bot reads: a regular file inside it, within the
/// bounds, with a log within them.
fn bounded(state: &Path, db: &Path) -> bool {
    let within = |len| len <= DATABASE_MAX;
    open_inside(state, db)
        .and_then(|file| file.metadata())
        .is_ok_and(|m| within(m.len()))
        && match fs::symlink_metadata(log_of(db)) {
            Ok(meta) => meta.is_file() && within(meta.len()),
            Err(err) => err.kind() == std::io::ErrorKind::NotFound,
        }
}

/// The id of the session herdr reports for an OpenCode agent.
fn reported(agent: &Agent) -> Option<&str> {
    agent
        .session
        .as_ref()
        .filter(|s| s.agent == LABEL && !s.id.is_empty())
        .map(|s| s.id.as_str())
}

/// The directory of OpenCode's data directory: `$XDG_DATA_HOME`, else
/// `~/.local/share`.
fn data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| {
            default_data_dir(Path::new(&std::env::var_os("HOME").unwrap_or_default()))
        })
}

/// The data directory in `home` when its variable is unset.
fn default_data_dir(home: &Path) -> PathBuf {
    home.join(".local").join("share")
}

/// `text` as an SQL string.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// A text part of the last two turns, or none in a session without one,
/// with what each row holds of the last turn
#[derive(Deserialize)]
struct Row {
    id: Option<String>,
    text: Option<String>,
    /// 1 for a part of the turn before the last prompt
    earlier: Option<u8>,
    /// The id of the user message of the last prompt
    prompt: Option<String>,
    /// The JSON of the questions of an open call of the question tool
    questions: Option<String>,
    /// 1 when the call of another tool waits for its result
    waits: Option<u8>,
}

/// The size and time of change of a database and of its log
type Stamp = [Option<(u64, SystemTime)>; 2];

/// A turn read, by database and session: what it gave, when, and the
/// stamp of the database then
type Reads = HashMap<(PathBuf, String), (Stamp, Instant, Option<Turn>)>;

/// The stamp of `db`.
fn stamp(db: &Path) -> Stamp {
    let of = |path: &Path| {
        let meta = fs::metadata(path).ok()?;
        Some((meta.len(), meta.modified().ok()?))
    };
    [of(db), of(&log_of(db))]
}

/// The log of `db` in WAL mode.
fn log_of(db: &Path) -> PathBuf {
    let mut log = db.as_os_str().to_owned();
    log.push("-wal");
    log.into()
}

/// `read`, at most once in `FRESH` while the database does not change. A
/// database that took too long is not read again for a while, which grows
/// with each time out: the read is `Unread` until then.
fn query(db: &Path, session: &str) -> Read {
    static READS: LazyLock<Mutex<Reads>> = LazyLock::new(Mutex::default);
    static WAITS: LazyLock<Mutex<HashMap<PathBuf, (Instant, Duration)>>> =
        LazyLock::new(Mutex::default);
    let now = Instant::now();
    let waited = lock(&WAITS).get(db).copied();
    if waited.is_some_and(|(until, _)| until > now) {
        return Err(Unread);
    }
    let key = (db.to_path_buf(), session.to_owned());
    let stamp = stamp(db);
    {
        let mut reads = lock(&READS);
        reads.retain(|_, (_, at, _)| now.duration_since(*at) < FRESH);
        if let Some((was, _, turn)) = reads.get(&key)
            && *was == stamp
        {
            return Ok(turn.clone());
        }
    }
    let read = read(db, session);
    match &read {
        Ok(turn) => {
            lock(&WAITS).remove(db);
            lock(&READS).insert(key, (stamp, now, turn.clone()));
        }
        Err(Unread) if now.elapsed() >= QUERY_TIMEOUT => {
            let wait = waited
                .map_or(QUERY_TIMEOUT, |(_, wait)| wait * 2)
                .min(WAIT_MAX);
            lock(&WAITS).insert(db.to_path_buf(), (Instant::now() + wait, wait));
        }
        Err(Unread) => {}
    }
    read
}

/// What `mutex` guards, also after a panic of another holder.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The query of the newest main session that matches `session`, an SQL
/// condition on it, and is not archived: a row for each text of the turn
/// of the last prompt and of the turn before, the newest up to `TAIL`
/// bytes, each cut to `TAIL` characters; one row with no text when there
/// is none. Each row holds the id of the last prompt, the questions of an
/// open call of the question tool in its turn, and whether the call of
/// another tool waits for its result.
///
/// A prompt (`p`) is a user message with a text or file of the owner, not
/// one that OpenCode writes in the owner's place, as at a compaction. An
/// answer (`a`) belongs to the prompt it answers by `parentID`, or to the
/// prompt before a message that OpenCode wrote; a summary is no answer. A
/// view in place of a table reads as no session.
fn sql(session: &str) -> String {
    format!(
        "PRAGMA trusted_schema = OFF;
         WITH s AS (
           SELECT id FROM session
           WHERE parent_id IS NULL AND time_archived IS NULL AND {session}
             AND (SELECT count(*) FROM sqlite_schema
                  WHERE type = 'table' AND name IN ('session', 'message', 'part')) = 3
           ORDER BY time_updated DESC, id DESC LIMIT 1),
         p AS (
           SELECT m.id FROM message m JOIN s ON m.session_id = s.id
           WHERE json_extract(m.data, '$.role') = 'user'
             AND EXISTS (SELECT 1 FROM part x WHERE x.message_id = m.id
               AND json_extract(x.data, '$.type') IN ('text', 'file')
               AND json_type(x.data, '$.synthetic') IS NOT 'true')),
         u AS (SELECT max(id) AS id FROM p),
         v AS (SELECT max(p.id) AS id FROM p JOIN u ON p.id < u.id),
         a AS (
           SELECT m.id, (SELECT max(p.id) FROM p
                         WHERE p.id <= json_extract(m.data, '$.parentID')) AS prompt
           FROM message m JOIN s ON m.session_id = s.id
           WHERE json_extract(m.data, '$.role') = 'assistant'
             AND json_type(m.data, '$.summary') IS NOT 'true'),
         r AS (
           SELECT x.id, x.data, a.prompt <> u.id AS earlier
           FROM part x JOIN a ON x.message_id = a.id JOIN u JOIN v
             ON a.prompt IN (u.id, v.id)),
         t AS (
           SELECT id, substr(json_extract(data, '$.text'), 1, {TAIL}) AS text, earlier FROM r
           WHERE json_extract(data, '$.type') = 'text'
             AND json_extract(data, '$.text') <> ''
             AND json_type(data, '$.synthetic') IS NOT 'true'
             AND json_extract(data, '$.time.end') IS NOT NULL
           ORDER BY id DESC LIMIT {ROWS_MAX}),
         n AS (
           SELECT t.*, coalesce(sum(octet_length(text)) OVER (ORDER BY id DESC
             ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING), 0) AS newer FROM t),
         o AS (
           SELECT json_extract(data, '$.tool') = 'question' AS asks,
             json_extract(data, '$.state.input.questions') AS questions
           FROM r WHERE NOT earlier AND json_extract(data, '$.type') = 'tool'
             AND json_extract(data, '$.state.status') IN ('pending', 'running'))
         SELECT n.id, n.text, n.earlier, (SELECT id FROM u) AS prompt,
           (SELECT questions FROM o WHERE asks LIMIT 1) AS questions,
           EXISTS (SELECT 1 FROM o WHERE NOT asks) AS waits
         FROM s LEFT JOIN n ON n.newer < {TAIL} ORDER BY n.id;"
    )
}

/// The turn of `sql(session)` in `db`. None when no session matches or the
/// database cannot be read; `Unread` when it is busy or `sqlite3` takes
/// too long. The database may be the agent's own work: it is read only,
/// without extensions, without functions that its schema names, and with
/// bounds of time, of the size of a value and of the size of the answer.
fn read(db: &Path, session: &str) -> Read {
    let sql = sql(session);
    let Some(path) = db.to_str() else {
        return Ok(None);
    };
    let limit = format!(".limit length {VALUE_MAX}");
    let args = [
        "-noinit",
        "-readonly",
        "-safe",
        "-nofollow",
        "-json",
        "-cmd",
        &limit,
        path,
        &sql,
    ];
    let ran = match run_bounded(Path::new("sqlite3"), &args, QUERY_TIMEOUT, OUTPUT_MAX) {
        Ok(Some(ran)) if ran.code == 0 => ran,
        Ok(Some(ran)) => {
            let why = ran.stderr.lines().next().unwrap_or_default();
            unread(db, why);
            return if why.contains("database is locked") {
                Err(Unread)
            } else {
                Ok(None)
            };
        }
        Ok(None) => {
            unread(db, "timed out");
            return Err(Unread);
        }
        Err(err) => {
            unread(db, &err.to_string());
            return Ok(None);
        }
    };
    if ran.stdout.trim().is_empty() {
        return Ok(None);
    }
    let Ok(rows) = serde_json::from_str::<Vec<Row>>(&ran.stdout) else {
        unread(db, "not a list of rows");
        return Ok(None);
    };
    let mut turn = Turn::default();
    if let Some(first) = rows.first() {
        turn.prompt.clone_from(&first.prompt);
        turn.question = first
            .questions
            .as_deref()
            .and_then(|q| serde_json::from_str::<Value>(q).ok())
            .filter(|q| q.as_array().is_some_and(|list| !list.is_empty()))
            .map(Questions::from);
        turn.tool_waits = first.waits == Some(1);
    }
    for row in rows {
        let (Some(id), Some(text)) = (row.id, row.text) else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        let into = if row.earlier == Some(1) {
            &mut turn.earlier
        } else {
            &mut turn.messages
        };
        into.push((Some(id), text));
    }
    Ok(Some(turn))
}

/// A line in the journal says why `db` gives no turn, once for each
/// database and reason. True when it does.
fn unread(db: &Path, why: &str) -> bool {
    /// Pairs kept; then the journal may say one again
    const KEPT: usize = 64;
    static SAID: LazyLock<Mutex<HashSet<(PathBuf, String)>>> = LazyLock::new(Mutex::default);
    let mut said = lock(&SAID);
    if said.len() >= KEPT {
        said.clear();
    }
    let first = said.insert((db.to_path_buf(), why.to_owned()));
    if first {
        eprintln!("cannot read OpenCode's database {}: {why}", db.display());
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::herdr::{Session, Status};
    use crate::kind;
    use crate::testutil::TempDir;
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use std::process::{Child, ChildStdout, Command, Stdio};
    use std::time::Instant;

    /// The database of the packaged version in the data directory
    const DATABASE: &str = "opencode/opencode-stable.db";
    /// The database OpenCode 1.15.10 wrote in `/tmp/hm-opencode/work`: a
    /// plain answer, then a text, a tool call that reads a file, and a text.
    const FIXTURE: &[u8] = include_bytes!("../../tests/fixtures/opencode/opencode.db");
    const CWD: &str = "/tmp/hm-opencode/work";
    const SESSION: &str = "ses_dd0d68052ffeEMEbTS7FzRO9Ht";
    const FIRST: &str = "prt_22f2c00fe001BG5Y8dmHeAeQo8";
    const LAST: &str = "prt_22f2c7139001oHNV64KdykTD0r";
    /// The last user message of the fixture
    const PROMPT: &str = "msg_22f2b0093001LCaJGTk2H7T4oD";
    const READING: &str = "I will read the file note.txt from the current directory.\n\n";

    fn listed(messages: &[(&str, &str)]) -> Vec<(Option<String>, String)> {
        messages
            .iter()
            .map(|(id, t)| (Some((*id).to_owned()), (*t).to_owned()))
            .collect()
    }

    fn said(messages: &[(&str, &str)], earlier: &[(&str, &str)]) -> Turn {
        Turn {
            prompt: Some(PROMPT.to_owned()),
            messages: listed(messages),
            earlier: listed(earlier),
            question: None,
            tool_waits: false,
        }
    }

    /// The plain answer, the turn before the tool turn
    const PLAIN: (&str, &str) = ("prt_22f2ae0d0001tbDE6BKREcALXA", "fixture one");

    fn tool_turn() -> Turn {
        said(&[(FIRST, READING), (LAST, "hello fixture")], &[PLAIN])
    }

    fn opencode(cwd: &str, session: Option<&str>) -> Agent {
        Agent {
            pane_id: "w:p".into(),
            status: Status::Idle,
            name: "w".into(),
            kind: Kind::parse("opencode"),
            cwd: Some(cwd.into()),
            session: session.map(|id| Session {
                agent: "opencode".into(),
                id: id.into(),
            }),
        }
    }

    fn fixture(path: &Path) {
        fs::create_dir_all(path.parent().expect("a directory")).expect("mkdir");
        fs::write(path, FIXTURE).expect("write");
    }

    fn sql(db: &Path, sql: &str) {
        let ran = Command::new("sqlite3")
            .arg(db)
            .arg(sql)
            .output()
            .expect("sqlite3");
        assert!(ran.status.success(), "{ran:?}");
    }

    #[test]
    fn turn_holds_the_texts_that_ended() {
        let dir = TempDir::new();
        let home = dir.path();
        let db = default_data_dir(home).join(DATABASE);
        fixture(&db);
        let agent = opencode(CWD, None);
        assert_eq!(kind::turn(&agent, Some(home)), Ok(Some(tool_turn())));
        assert_eq!(
            kind::turn(&opencode(&format!("{CWD}/"), None), Some(home)),
            Ok(Some(tool_turn()))
        );
        assert_eq!(
            kind::turn(&opencode("/elsewhere", Some(SESSION)), Some(home)),
            Ok(Some(tool_turn()))
        );
        assert_eq!(
            kind::turn(&opencode(CWD, Some("ses_other")), Some(home)),
            Ok(None)
        );
        assert_eq!(
            kind::turn(&opencode("/elsewhere", None), Some(home)),
            Ok(None)
        );
        assert_eq!(kind::turn(&opencode("/it's", None), Some(home)), Ok(None));
        assert!(kind::by_folder(&agent));
        assert!(!kind::by_folder(&opencode(CWD, Some(SESSION))));
        sql(
            &db,
            &format!("UPDATE part SET data = json_remove(data, '$.time.end') WHERE id = '{LAST}'"),
        );
        assert_eq!(
            kind::turn(&agent, Some(home)),
            Ok(Some(said(&[(FIRST, READING)], &[PLAIN])))
        );
        message(&db, "msg_9", r#"{"role":"user"}"#, &text("again"));
        assert_eq!(
            kind::turn(&agent, Some(home)),
            Ok(Some(Turn {
                prompt: Some("msg_9".to_owned()),
                ..said(&[], &[(FIRST, READING)])
            }))
        );
        assert_eq!(kind::turn(&agent, Some(&dir.path().join("none"))), Ok(None));
    }

    /// Adds the message `id` to the session of the fixture, with `data`,
    /// and its part `part`, the JSON of the part's data.
    fn message(db: &Path, id: &str, data: &str, part: &str) {
        sql(
            db,
            &format!(
                "INSERT INTO message VALUES ('{id}', '{SESSION}', 1, 1, '{data}');
                 INSERT INTO part VALUES ('prt_{id}', '{id}', '{SESSION}', 1, 1, '{part}');"
            ),
        );
    }

    /// The data of an answer to `parent`, and of a text part that ended
    fn answer(parent: &str) -> String {
        format!(r#"{{"role":"assistant","parentID":"{parent}"}}"#)
    }
    fn text(text: &str) -> String {
        format!(r#"{{"type":"text","text":"{text}","time":{{"start":1,"end":2}}}}"#)
    }

    /// A confined agent's turn from `db`, made by `make` from the fixture.
    fn confined(make: impl Fn(&Path)) -> Read {
        let dir = TempDir::new();
        let state = dir.path().join("state");
        let db = state.join("data").join(DATABASE);
        fixture(&db);
        make(&db);
        kind::confined_turn(&Kind::parse(LABEL), &state)
    }

    /// A `sqlite3` that holds a database open in WAL mode and never
    /// checkpoints it, as OpenCode holds its own while it runs.
    struct Writer(Child, BufReader<ChildStdout>);

    impl Writer {
        fn open(db: &Path) -> Self {
            let mut child = Command::new("sqlite3")
                .arg(db)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("sqlite3");
            let out = BufReader::new(child.stdout.take().expect("stdout"));
            let mut writer = Self(child, out);
            writer.run("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;");
            writer
        }

        /// Runs `sql`, and waits until it ran.
        fn run(&mut self, sql: &str) {
            let stdin = self.0.stdin.as_mut().expect("stdin");
            writeln!(stdin, "{sql}\n.print ran").expect("write");
            let mut line = String::new();
            while line.trim() != "ran" {
                line.clear();
                assert!(
                    self.1.read_line(&mut line).expect("read") > 0,
                    "sqlite3 ended"
                );
            }
        }
    }

    impl Drop for Writer {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn database_in_wal_mode_gives_what_is_committed() {
        let dir = TempDir::new();
        let state = dir.path().join("state");
        let db = state.join("data/opencode/opencode.db");
        fixture(&db);
        let read = || kind::confined_turn(&Kind::parse(LABEL), &state);
        let last = |text: &str| Ok(Some(said(&[(FIRST, READING), (LAST, text)], &[PLAIN])));
        let mut writer = Writer::open(&db);
        let set = |text: &str| {
            format!(
                "UPDATE part SET data = json_set(data, '$.text', '{text}') WHERE id = '{LAST}';"
            )
        };
        writer.run(&set("in the log"));
        assert!(fs::metadata(log_of(&db)).expect("a log").len() > 0);
        assert_eq!(read(), last("in the log"));
        writer.run(&format!("BEGIN; {}", set("not yet")));
        std::thread::sleep(FRESH);
        assert_eq!(read(), last("in the log"));
        writer.run("COMMIT;");
        assert_eq!(read(), last("not yet"));
    }

    #[test]
    fn turn_is_a_prompt_and_the_answers_to_it() {
        let user = r#"{"role":"user"}"#;
        // A prompt sent while the agent answers the one before
        let queued = "msg_22f2c04da0010";
        assert_eq!(
            confined(|db| message(db, queued, user, &text("next"))),
            Ok(Some(Turn {
                prompt: Some(queued.to_owned()),
                ..said(&[], &[(FIRST, READING), (LAST, "hello fixture")])
            }))
        );
        // A summary, and messages OpenCode writes in the owner's place
        let compacted = confined(|db| {
            message(db, "msg_9a", user, r#"{"type":"compaction","auto":true}"#);
            let summary = r#"{"role":"assistant","parentID":"msg_9a","summary":true}"#;
            message(db, "msg_9b", summary, &text("summary"));
            let synthetic = r#"{"type":"text","text":"Continue","synthetic":true}"#;
            message(db, "msg_9c", user, synthetic);
            message(db, "msg_9d", &answer("msg_9c"), &text("after"));
        });
        assert_eq!(
            compacted,
            Ok(Some(said(
                &[
                    (FIRST, READING),
                    (LAST, "hello fixture"),
                    ("prt_msg_9d", "after")
                ],
                &[PLAIN]
            )))
        );
        let archived = confined(|db| sql(db, "UPDATE session SET time_archived = 1"));
        assert_eq!(archived, Ok(None));
    }

    /// A turn of the database the packaged OpenCode wrote in a real run, in
    /// `/tmp/hm-oc-q/work`.
    fn real(fixture: &[u8]) -> Read {
        let dir = TempDir::new();
        let state = dir.path().join("state");
        let db = state.join("data").join(DATABASE);
        fs::create_dir_all(db.parent().expect("a directory")).expect("mkdir");
        fs::write(&db, fixture).expect("write");
        kind::confined_turn(&Kind::parse(LABEL), &state)
    }

    #[test]
    fn open_question_is_the_question_of_the_turn() {
        let read = real(include_bytes!("../../tests/fixtures/opencode/question.db"));
        let options: Vec<_> = ["red", "green", "blue"]
            .iter()
            .map(|o| serde_json::json!({"description": o, "label": o}))
            .collect();
        let questions = serde_json::json!([{"header": "Color preference", "multiple": false,
            "options": options, "question": "Which color do you like best?"}]);
        assert_eq!(
            read,
            Ok(Some(Turn {
                prompt: Some("msg_23430e499001GT6C0AbffOq9Yl".to_owned()),
                question: Some(questions.into()),
                ..Turn::default()
            }))
        );
    }

    #[test]
    fn permission_prompt_is_a_tool_call_that_waits() {
        let read = real(include_bytes!(
            "../../tests/fixtures/opencode/permission.db"
        ));
        assert_eq!(
            read,
            Ok(Some(Turn {
                prompt: Some("msg_23434ac3b001lJy6BeVHCL6bKH".to_owned()),
                earlier: listed(&[("prt_2343434c1001fxVDFIP2AtCylz", "blue")]),
                tool_waits: true,
                ..Turn::default()
            }))
        );
    }

    #[test]
    fn confined_turn_comes_from_the_data_directory() {
        let dir = TempDir::new();
        let state = dir.path().join("state");
        fixture(&state.join("data").join(DATABASE));
        assert_eq!(
            kind::confined_turn(&Kind::parse("opencode"), &state),
            Ok(Some(tool_turn()))
        );
    }

    /// Sets the time `path` changed to `secs` after the epoch.
    fn changed(path: &Path, secs: u64) {
        fs::File::options()
            .append(true)
            .open(path)
            .expect("open")
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
            .expect("touch");
    }

    #[test]
    fn database_is_the_newest_of_each_release_channel() {
        let dir = TempDir::new();
        let home = dir.path();
        let opencode_dir = default_data_dir(home).join("opencode");
        let agent = opencode(CWD, None);
        let upstream = opencode_dir.join("opencode.db");
        fixture(&upstream);
        assert_eq!(kind::turn(&agent, Some(home)), Ok(Some(tool_turn())));
        let local = opencode_dir.join("opencode-local.db");
        fixture(&local);
        sql(&local, "DELETE FROM part");
        changed(&upstream, 1_000);
        changed(&local, 2_000);
        assert_eq!(
            kind::turn(&agent, Some(home)).map(|t| t.map(|t| t.messages)),
            Ok(Some(vec![]))
        );
        fs::write(log_of(&upstream), "").expect("write");
        changed(&log_of(&upstream), 3_000);
        assert_eq!(kind::turn(&agent, Some(home)), Ok(Some(tool_turn())));
        let state = dir.path().join("state");
        fixture(&state.join("data/opencode/opencode.db"));
        assert_eq!(
            kind::confined_turn(&Kind::parse(LABEL), &state),
            Ok(Some(tool_turn()))
        );
    }

    #[test]
    fn database_named_by_its_variable_comes_first() {
        let dir = TempDir::new();
        let own = dir.path().join("opencode");
        fixture(&own.join("opencode.db"));
        fixture(&own.join("mine.db"));
        fixture(&dir.path().join("elsewhere.db"));
        symlink(own.join("mine.db"), own.join("linked.db")).expect("symlink");
        let named = |name: &str| database(&own, Some(OsStr::new(name)));
        assert_eq!(named("mine.db"), Ok(own.join("mine.db")));
        let elsewhere = dir.path().join("elsewhere.db");
        assert_eq!(named(&elsewhere.to_string_lossy()), Ok(elsewhere));
        assert!(named(":memory:").is_err());
        assert!(named("none.db").is_err());
        assert!(named("linked.db").is_err());
        assert_eq!(named(""), Ok(own.join("opencode.db")));
        assert_eq!(database(&own, None), Ok(own.join("opencode.db")));
        assert_eq!(database(&dir.path().join("none"), None), Err(FOUND.into()));
    }

    #[test]
    fn journal_says_why_once_for_each_database_and_reason() {
        let (a, b) = (Path::new("/journal/a.db"), Path::new("/journal/b.db"));
        assert!(unread(a, "timed out"));
        assert!(!unread(a, "timed out"));
        assert!(unread(b, "timed out"));
        assert!(unread(a, "database is locked"));
    }

    /// Makes a database from a scratch directory and the database's path
    type Make = Box<dyn Fn(&Path, &Path)>;

    /// How long a confined agent takes to give no turn when `make` made its
    /// database.
    fn hostile(make: &Make) -> Duration {
        let dir = TempDir::new();
        let state = dir.path().join("state");
        let db = state.join("data").join(DATABASE);
        fs::create_dir_all(db.parent().expect("a directory")).expect("mkdir");
        make(dir.path(), &db);
        let started = Instant::now();
        assert_eq!(
            kind::confined_turn(&Kind::parse("opencode"), &state),
            Ok(None)
        );
        started.elapsed()
    }

    /// The fixture with each text part made as it is read, `bytes` long.
    fn generated(db: &Path, bytes: usize) {
        fixture(db);
        sql(
            db,
            &format!(
                "ALTER TABLE part RENAME TO part0;
                 CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT NOT NULL,
                   session_id TEXT NOT NULL, time_created INTEGER, time_updated INTEGER,
                   data TEXT AS (json_object('type', 'text', 'text', printf('%.*c', {bytes}, 'x'),
                     'time', json_object('end', 1))));
                 INSERT INTO part (id, message_id, session_id, time_created, time_updated)
                   SELECT id, message_id, session_id, time_created, time_updated FROM part0
                   WHERE json_extract(data, '$.type') = 'text';
                 DROP TABLE part0;"
            ),
        );
    }

    #[test]
    fn generated_texts_give_a_bounded_turn_in_time() {
        for bytes in [80_000_000, 900_000] {
            let dir = TempDir::new();
            let state = dir.path().join("state");
            generated(&state.join("data").join(DATABASE), bytes);
            let started = Instant::now();
            let read = kind::confined_turn(&Kind::parse(LABEL), &state);
            let took = started.elapsed();
            let size: usize = read
                .iter()
                .flatten()
                .flat_map(|t| t.messages.iter().chain(&t.earlier))
                .map(|(_, text)| text.len())
                .sum();
            assert!(
                took < QUERY_TIMEOUT && size as u64 <= TAIL,
                "{bytes}: {took:?}, {size} bytes"
            );
        }
    }

    #[test]
    fn slow_database_is_not_read_again_at_once() {
        let dir = TempDir::new();
        let state = dir.path().join("state");
        let db = state.join("data").join(DATABASE);
        generated(&db, 15_000_000);
        sql(
            &db,
            "INSERT INTO part (id, message_id, session_id, time_created, time_updated)
             SELECT p.id || n, message_id, session_id, time_created, time_updated FROM part p,
               (WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 100)
                SELECT n FROM r)",
        );
        let opencode = Kind::parse(LABEL);
        assert_eq!(kind::confined_turn(&opencode, &state), Err(Unread));
        let started = Instant::now();
        assert_eq!(kind::confined_turn(&opencode, &state), Err(Unread));
        assert!(
            started.elapsed() < QUERY_TIMEOUT / 4,
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn database_that_did_not_change_is_read_once_a_tick() {
        let dir = TempDir::new();
        let home = dir.path();
        let db = default_data_dir(home).join(DATABASE);
        fixture(&db);
        let agent = opencode(CWD, None);
        assert_eq!(kind::turn(&agent, Some(home)), Ok(Some(tool_turn())));
        let readable = fs::metadata(&db).expect("stat").permissions();
        fs::set_permissions(&db, fs::Permissions::from_mode(0o000)).expect("chmod");
        assert_eq!(kind::turn(&agent, Some(home)), Ok(Some(tool_turn())));
        std::thread::sleep(FRESH);
        assert_eq!(kind::turn(&agent, Some(home)), Ok(None));
        fs::set_permissions(&db, readable).expect("chmod");
    }

    #[test]
    fn hostile_database_gives_no_turn_and_no_hang() {
        let endless = format!(
            "DROP TABLE part; CREATE VIEW part AS
             WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r)
             SELECT 'prt_' || n AS id, 'msg_9' AS message_id, '{SESSION}' AS session_id,
               0 AS time_created, 0 AS time_updated,
               '{{\"type\":\"text\",\"text\":\"x\",\"time\":{{\"end\":1}}}}' AS data FROM r"
        );
        let cases: [(&str, Make); 8] = [
            (
                "a view in place of a table",
                Box::new(move |_, db| {
                    fixture(db);
                    sql(db, &endless);
                }),
            ),
            (
                "an empty file",
                Box::new(|_, db| fs::write(db, "").expect("write")),
            ),
            (
                "another schema",
                Box::new(|_, db| {
                    fixture(db);
                    sql(db, "ALTER TABLE part DROP COLUMN data");
                }),
            ),
            (
                "a symlink",
                Box::new(|root, db| {
                    fixture(&root.join("outside.db"));
                    symlink(root.join("outside.db"), db).expect("symlink");
                }),
            ),
            (
                "a symlink above it",
                Box::new(|root, db| {
                    let data = db.parent().and_then(Path::parent).expect("data");
                    fixture(&root.join("outside").join(DATABASE));
                    fs::remove_dir_all(data).expect("rm");
                    symlink(root.join("outside"), data).expect("symlink");
                }),
            ),
            (
                "a file over the bound",
                Box::new(|_, db| {
                    fixture(db);
                    fs::File::options()
                        .write(true)
                        .open(db)
                        .expect("open")
                        .set_len(DATABASE_MAX + 1)
                        .expect("grow");
                }),
            ),
            (
                "a log over the bound",
                Box::new(|_, db| {
                    fixture(db);
                    fs::File::create(log_of(db))
                        .expect("create")
                        .set_len(DATABASE_MAX + 1)
                        .expect("grow");
                }),
            ),
            (
                "a log that is not a file",
                Box::new(|_, db| {
                    fixture(db);
                    symlink("/dev/zero", log_of(db)).expect("symlink");
                }),
            ),
        ];
        for (what, make) in cases {
            let took = hostile(&make);
            assert!(took < QUERY_TIMEOUT, "{what}: {took:?}");
        }
    }
}
