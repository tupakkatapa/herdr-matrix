//! OpenCode's database: SQLite, read by the `sqlite3` program, one query a
//! turn. A message is a text part of the turn once it ends, by the part's
//! row id.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use super::{Cx, Read, Reader, TAIL, Unread};
use super::{Questions, Turn};
use crate::files::open_inside;
use crate::herdr::Agent;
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
/// Reasons the journal keeps saying once; then it may say one again
const SAID_MAX: usize = 64;
/// Bytes of a value in the database, such as the input of a tool call
const VALUE_MAX: usize = 16 * 1024 * 1024;
/// Texts read of a turn and the turn before, the newest
const ROWS_MAX: usize = 256;
/// Characters of the questions of a turn; more is no question
const QUESTIONS_MAX: usize = 64 * 1024;
/// Bytes of the answer of `sqlite3`: the texts and the questions in JSON,
/// each character at most 6 bytes
const OUTPUT_MAX: u64 = 8 * TAIL;

/// Reads the session herdr reports, else the newest one of the agent's
/// folder; a confined agent's newest one in its data directory.
pub struct OpenCode;

impl Reader for OpenCode {
    fn variable(&self) -> &'static str {
        "XDG_DATA_HOME"
    }

    fn turn(&self, agent: &Agent, dir: &Path, cx: &mut Cx) -> Read {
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
        let dir = dir.join(DIR);
        let named = (cx.env)("OPENCODE_DB");
        match database(&dir, named.as_deref().map(OsStr::new)) {
            Ok(db) => query(&db, &session, cx),
            Err(tried) => {
                unread(cx, &dir, &tried);
                Ok(None)
            }
        }
    }

    fn confined_turn(&self, dir: &Path, state: &Path, cx: &mut Cx) -> Read {
        let dir = dir.join(DIR);
        if let Some(db) = newest(databases(&dir).filter(|db| bounded(state, db))) {
            query(&db, "true", cx)
        } else {
            unread(cx, &dir, FOUND);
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
        .filter(|s| s.agent == agent.kind.label() && !s.id.is_empty())
        .map(|s| s.id.as_str())
}

/// `text` as an SQL string.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// What the first row holds of the last turn, or a text part of the last
/// two turns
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

/// The log of `db` in WAL mode.
fn log_of(db: &Path) -> PathBuf {
    let mut log = db.as_os_str().to_owned();
    log.push("-wal");
    log.into()
}

/// What the reads of OpenCode's databases keep: by database that took too
/// long, when it is read again and the wait before that; and the reasons
/// the journal said, by database.
#[derive(Default)]
pub struct Kept {
    waits: HashMap<PathBuf, (f64, Duration)>,
    said: HashSet<(PathBuf, String)>,
}

/// Why a database gave no turn.
enum Fail {
    TimedOut,
    Failed(String),
}

/// `read` of `db`. A database that took too long is not read again for a
/// while, which grows with each time out: the read is `Unread` until then.
fn query(db: &Path, session: &str, cx: &mut Cx) -> Read {
    guarded(db, cx, || read(db, session))
}

/// `read`, as `query` guards it.
fn guarded(db: &Path, cx: &mut Cx, read: impl FnOnce() -> Result<Option<Turn>, Fail>) -> Read {
    let waited = cx.kept.waits.get(db).copied();
    if waited.is_some_and(|(until, _)| until > (cx.now)()) {
        return Err(Unread);
    }
    let why = match read() {
        Ok(turn) => {
            cx.kept.waits.remove(db);
            return Ok(turn);
        }
        Err(Fail::Failed(why)) => why,
        Err(Fail::TimedOut) => {
            let wait = waited
                .map_or(QUERY_TIMEOUT, |(_, wait)| wait * 2)
                .min(WAIT_MAX);
            let until = (cx.now)() + wait.as_secs_f64();
            cx.kept.waits.insert(db.to_path_buf(), (until, wait));
            "timed out".to_owned()
        }
    };
    unread(cx, db, &why);
    Err(Unread)
}

/// The query of the newest main session that matches `session`, an SQL
/// condition on it, and is not archived: a first row with the id of the
/// last prompt, the questions of an open call of the question tool in its
/// turn, cut to `QUESTIONS_MAX` characters, and whether the call of
/// another tool waits for its result; then a row for each text of the
/// turn of the last prompt and of the turn before, the newest up to
/// `TAIL` bytes, each cut to `TAIL` characters.
///
/// A prompt (`p`) is a user message with a text or file of the owner, not
/// one that OpenCode writes in the owner's place, as at a compaction. An
/// answer (`a`) belongs to the prompt it answers by `parentID`, or to the
/// prompt before a message that OpenCode wrote; a summary is no answer. A
/// view or a virtual table in place of a plain table reads as no session.
fn sql(session: &str) -> String {
    format!(
        "PRAGMA trusted_schema = OFF;
         WITH s AS (
           SELECT id FROM session
           WHERE parent_id IS NULL AND time_archived IS NULL AND {session}
             AND (SELECT count(*) FROM pragma_table_list
                  WHERE schema = 'main' AND type = 'table'
                    AND name IN ('session', 'message', 'part')) = 3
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
         SELECT NULL AS id, NULL AS text, NULL AS earlier, (SELECT id FROM u) AS prompt,
           substr((SELECT questions FROM o WHERE asks LIMIT 1), 1, {QUESTIONS_MAX}) AS questions,
           EXISTS (SELECT 1 FROM o WHERE NOT asks) AS waits
         FROM s
         UNION ALL
         SELECT n.id, n.text, n.earlier, NULL, NULL, NULL
         FROM s JOIN n ON n.newer < {TAIL}
         ORDER BY id NULLS FIRST;"
    )
}

/// The turn of `sql(session)` in `db`. None when no session matches; a
/// failure when `sqlite3` fails, takes too long or answers too much. The
/// database may be the agent's own work: it is read only, without
/// extensions, without functions that its schema names, and with bounds
/// of time, of the size of a value and of the size of the answer.
fn read(db: &Path, session: &str) -> Result<Option<Turn>, Fail> {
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
            return Err(Fail::Failed(why.to_owned()));
        }
        Ok(None) => return Err(Fail::TimedOut),
        Err(err) => return Err(Fail::Failed(err.to_string())),
    };
    if ran.stdout.trim().is_empty() {
        return Ok(None);
    }
    let Ok(rows) = serde_json::from_str::<Vec<Row>>(&ran.stdout) else {
        return Err(Fail::Failed("not a list of rows".to_owned()));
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
/// database and reason.
fn unread(cx: &mut Cx, db: &Path, why: &str) {
    let said = &mut cx.kept.said;
    if said.len() >= SAID_MAX {
        said.clear();
    }
    if said.insert((db.to_path_buf(), why.to_owned())) {
        (cx.log)(&format!(
            "cannot read OpenCode's database {}: {why}",
            db.display()
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::herdr::{Session, Status};
    use crate::kind::{self, Kind};
    use crate::testutil::TempDir;
    use std::cell::{Cell, RefCell};
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::os::unix::fs::symlink;
    use std::process::{Child, ChildStdout, Command, Stdio};
    use std::time::SystemTime;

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
        let db = home.join(".local/share").join(DATABASE);
        fixture(&db);
        let agent = opencode(CWD, None);
        assert_eq!(kind::Records::at(home).turn(&agent), Ok(Some(tool_turn())));
        assert_eq!(
            kind::Records::at(home).turn(&opencode(&format!("{CWD}/"), None)),
            Ok(Some(tool_turn()))
        );
        assert_eq!(
            kind::Records::at(home).turn(&opencode("/elsewhere", Some(SESSION))),
            Ok(Some(tool_turn()))
        );
        assert_eq!(
            kind::Records::at(home).turn(&opencode(CWD, Some("ses_other"))),
            Ok(None)
        );
        assert_eq!(
            kind::Records::at(home).turn(&opencode("/elsewhere", None)),
            Ok(None)
        );
        assert_eq!(
            kind::Records::at(home).turn(&opencode("/it's", None)),
            Ok(None)
        );
        assert!(OpenCode.by_folder(&agent));
        assert!(!OpenCode.by_folder(&opencode(CWD, Some(SESSION))));
        sql(
            &db,
            &format!("UPDATE part SET data = json_remove(data, '$.time.end') WHERE id = '{LAST}'"),
        );
        assert_eq!(
            kind::Records::at(home).turn(&agent),
            Ok(Some(said(&[(FIRST, READING)], &[PLAIN])))
        );
        message(&db, "msg_9", r#"{"role":"user"}"#, &text("again"));
        assert_eq!(
            kind::Records::at(home).turn(&agent),
            Ok(Some(Turn {
                prompt: Some("msg_9".to_owned()),
                ..said(&[], &[(FIRST, READING)])
            }))
        );
        assert_eq!(
            kind::Records::at(&dir.path().join("none")).turn(&agent),
            Ok(None)
        );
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
        kind::Records::at(Path::new("/")).confined(&Kind::parse("opencode"), &state)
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
        let read = || kind::Records::at(Path::new("/")).confined(&Kind::parse("opencode"), &state);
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
        kind::Records::at(Path::new("/")).confined(&Kind::parse("opencode"), &state)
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
            kind::Records::at(Path::new("/")).confined(&Kind::parse("opencode"), &state),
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
        let opencode_dir = home.join(".local/share").join("opencode");
        let agent = opencode(CWD, None);
        let upstream = opencode_dir.join("opencode.db");
        fixture(&upstream);
        assert_eq!(kind::Records::at(home).turn(&agent), Ok(Some(tool_turn())));
        let local = opencode_dir.join("opencode-local.db");
        fixture(&local);
        sql(&local, "DELETE FROM part");
        changed(&upstream, 1_000);
        changed(&local, 2_000);
        assert_eq!(
            kind::Records::at(home)
                .turn(&agent)
                .map(|t| t.map(|t| t.messages)),
            Ok(Some(vec![]))
        );
        fs::write(log_of(&upstream), "").expect("write");
        changed(&log_of(&upstream), 3_000);
        assert_eq!(kind::Records::at(home).turn(&agent), Ok(Some(tool_turn())));
        let state = dir.path().join("state");
        fixture(&state.join("data/opencode/opencode.db"));
        assert_eq!(
            kind::Records::at(Path::new("/")).confined(&Kind::parse("opencode"), &state),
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
    fn corrupt_database_is_not_read_this_time() {
        let read = confined(|db| {
            let mut data = fs::read(db).expect("read");
            data[4096..].fill(0xA5);
            fs::write(db, data).expect("write");
        });
        assert_eq!(read, Err(Unread));
    }

    #[test]
    fn large_question_leaves_the_texts_of_the_turn() {
        let read = confined(|db| {
            sql(
                db,
                &format!(
                    "INSERT INTO message VALUES ('msg_9', '{SESSION}', 1, 1, '{}');
                     INSERT INTO part VALUES ('prt_msg_9', 'msg_9', '{SESSION}', 1, 1,
                       json_object('type', 'tool', 'tool', 'question', 'state',
                         json_object('status', 'running', 'input', json_object('questions',
                           json_array(json_object('question', printf('%.*c', 2000000, 'x'),
                             'options', json_array()))))));",
                    answer(PROMPT)
                ),
            );
        });
        assert_eq!(read, Ok(Some(tool_turn())));
    }

    #[test]
    fn journal_says_why_once_for_each_database_and_reason() {
        let lines = RefCell::new(Vec::new());
        let log = |line: &str| lines.borrow_mut().push(line.to_owned());
        let mut kept = Kept::default();
        let cx = &mut Cx {
            now: &|| 0.0,
            log: &log,
            env: &|_| None,
            kept: &mut kept,
            parsed: &mut super::super::Parsed::new(),
        };
        let (a, b) = (Path::new("/journal/a.db"), Path::new("/journal/b.db"));
        for (db, why) in [
            (a, "timed out"),
            (a, "timed out"),
            (b, "timed out"),
            (a, "database is locked"),
        ] {
            unread(cx, db, why);
        }
        let said = |db: &str, why: &str| format!("cannot read OpenCode's database {db}: {why}");
        assert_eq!(
            lines.into_inner(),
            [
                said("/journal/a.db", "timed out"),
                said("/journal/b.db", "timed out"),
                said("/journal/a.db", "database is locked"),
            ]
        );
    }

    #[test]
    fn database_that_took_too_long_waits_longer_each_time() {
        let clock = Cell::new(0.0);
        let now = || clock.get();
        let mut kept = Kept::default();
        let db = Path::new("/w/opencode.db");
        // What a read at `at` gives, and whether it ran
        let mut read = |at: f64, slow: bool| {
            clock.set(at);
            let mut ran = false;
            let cx = &mut Cx {
                now: &now,
                log: &|_| {},
                env: &|_| None,
                kept: &mut kept,
                parsed: &mut super::super::Parsed::new(),
            };
            let read = guarded(db, cx, || {
                ran = true;
                if slow { Err(Fail::TimedOut) } else { Ok(None) }
            });
            (read, ran)
        };
        assert_eq!(read(0.0, true), (Err(Unread), true));
        assert_eq!(read(1.9, false), (Err(Unread), false));
        assert_eq!(read(2.0, true), (Err(Unread), true));
        assert_eq!(read(5.9, false), (Err(Unread), false));
        assert_eq!(read(6.0, false), (Ok(None), true));
        assert_eq!(read(6.0, true), (Err(Unread), true));
        assert_eq!(read(8.0, false), (Ok(None), true));
        let mut at = 8.0;
        for _ in 0..10 {
            assert_eq!(read(at, true), (Err(Unread), true));
            at += WAIT_MAX.as_secs_f64();
        }
        assert_eq!(read(at - 0.1, false), (Err(Unread), false));
        assert_eq!(read(at, false), (Ok(None), true));
    }

    /// Makes a database from a scratch directory and the database's path
    type Make = Box<dyn Fn(&Path, &Path)>;

    /// What a confined agent reads when `make` made its database.
    fn hostile(make: &Make) -> Read {
        let dir = TempDir::new();
        let state = dir.path().join("state");
        let db = state.join("data").join(DATABASE);
        fs::create_dir_all(db.parent().expect("a directory")).expect("mkdir");
        make(dir.path(), &db);
        kind::Records::at(Path::new("/")).confined(&Kind::parse("opencode"), &state)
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
    fn generated_texts_give_a_bounded_turn() {
        let read = |bytes| {
            let dir = TempDir::new();
            let state = dir.path().join("state");
            generated(&state.join("data").join(DATABASE), bytes);
            kind::Records::at(Path::new("/")).confined(&Kind::parse("opencode"), &state)
        };
        assert_eq!(read(80_000_000), Err(Unread));
        let turn = read(900_000).expect("read").expect("a turn");
        let size: usize = turn
            .messages
            .iter()
            .chain(&turn.earlier)
            .map(|(_, text)| text.len())
            .sum();
        assert!(size > 0 && size as u64 <= TAIL, "{size} bytes");
    }

    /// The one test on the wall clock: `sqlite3` takes longer than
    /// `QUERY_TIMEOUT`. The clock of the reads stands still, so the second
    /// read comes before the wait ends.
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
        let opencode = Kind::parse("opencode");
        let mut records = kind::Records::at(Path::new("/"));
        assert_eq!(records.confined(&opencode, &state), Err(Unread));
        fixture(&db);
        assert_eq!(records.confined(&opencode, &state), Err(Unread));
        assert_eq!(
            kind::Records::at(Path::new("/")).confined(&opencode, &state),
            Ok(Some(tool_turn()))
        );
    }

    /// A query on a table without its columns does not start.
    #[test]
    fn hostile_database_of_another_schema_is_not_read() {
        let cases: [(&str, Make); 3] = [
            (
                "a zipfile table in place of a table",
                Box::new(|root, db| {
                    fixture(db);
                    let zip = root.join("owner.zip");
                    let zip = zip.display();
                    sql(
                        db,
                        &format!(
                            "DROP TABLE part; CREATE VIRTUAL TABLE part USING zipfile('{zip}')"
                        ),
                    );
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
        ];
        for (what, make) in cases {
            assert_eq!(hostile(&make), Err(Unread), "{what}");
        }
    }

    /// Each one ends at once: a read that took too long is `Unread`.
    #[test]
    fn hostile_database_gives_no_turn() {
        let endless = format!(
            "DROP TABLE part; CREATE VIEW part AS
             WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r)
             SELECT 'prt_' || n AS id, 'msg_9' AS message_id, '{SESSION}' AS session_id,
               0 AS time_created, 0 AS time_updated,
               '{{\"type\":\"text\",\"text\":\"x\",\"time\":{{\"end\":1}}}}' AS data FROM r"
        );
        let cases: [(&str, Make); 7] = [
            (
                "a view in place of a table",
                Box::new(move |_, db| {
                    fixture(db);
                    sql(db, &endless);
                }),
            ),
            (
                "a virtual table with the columns of a table",
                Box::new(|_, db| {
                    fixture(db);
                    sql(
                        db,
                        "ALTER TABLE part RENAME TO part0;
                         CREATE VIRTUAL TABLE part USING fts5(id, message_id, session_id,
                           time_created, time_updated, data);
                         INSERT INTO part SELECT * FROM part0; DROP TABLE part0;",
                    );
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
            assert_eq!(hostile(&make), Ok(None), "{what}");
        }
    }
}
