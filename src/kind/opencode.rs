//! OpenCode's database: SQLite, read by the `sqlite3` program, one query a
//! turn. A message is a text part of the turn once it ends, by the part's
//! row id.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Deserialize;

use super::{Kind, Reader};
use crate::files::open_inside;
use crate::herdr::{Agent, Turn};
use crate::process::run_timed;

/// The database in OpenCode's data directory, of the packaged version
const DATABASE: &str = "opencode/opencode-stable.db";
/// Bytes of a database that a confined agent wrote, and of its log
pub const DATABASE_MAX: u64 = 256 * 1024 * 1024;
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(2);

/// Reads the session herdr reports, else the newest one of the agent's
/// folder; a confined agent's newest one in its data directory.
pub struct OpenCode;

impl Reader for OpenCode {
    fn turn(&self, agent: &Agent, home: Option<&Path>) -> Option<Turn> {
        let session = if let Some(id) = reported(agent) {
            format!("id = {}", quote(id))
        } else {
            let cwd = agent.cwd.as_deref()?;
            let cwd = cwd
                .strip_suffix('/')
                .filter(|c| !c.is_empty())
                .unwrap_or(cwd);
            format!("directory = {}", quote(cwd))
        };
        let db = home.map_or_else(data_dir, default_data_dir).join(DATABASE);
        if !db.is_file() {
            return None;
        }
        query(&db, &session)
    }

    fn confined_turn(&self, state: &Path) -> Option<Turn> {
        let db = Kind::OpenCode.dir("XDG_DATA_HOME", state)?.join(DATABASE);
        if open_inside(state, &db).ok()?.metadata().ok()?.len() > DATABASE_MAX {
            return None;
        }
        let mut log = db.clone().into_os_string();
        log.push("-wal");
        match fs::symlink_metadata(&log) {
            Ok(meta) if !meta.is_file() || meta.len() > DATABASE_MAX => return None,
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return None,
            _ => {}
        }
        query(&db, "true")
    }

    fn by_folder(&self, agent: &Agent) -> bool {
        reported(agent).is_none()
    }
}

/// The id of the session herdr reports for an OpenCode agent.
fn reported(agent: &Agent) -> Option<&str> {
    agent
        .session
        .as_ref()
        .filter(|s| s.agent == "opencode" && !s.id.is_empty())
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

/// A text part of the last two turns, or none in a session without one
#[derive(Deserialize)]
struct Row {
    id: Option<String>,
    text: Option<String>,
    /// 1 for a part of the turn before the last user message
    earlier: Option<u8>,
}

/// The turn of the newest main session of `db` that matches `session`, an
/// SQL condition on it: its text parts that ended after its last user
/// message, and those of the turn before. None when no session matches or
/// the database cannot be read. The database may be the agent's own work:
/// it is read only, without extensions, without functions that its schema
/// names, and with a time bound; a view in place of a table reads as no
/// session.
fn query(db: &Path, session: &str) -> Option<Turn> {
    let sql = format!(
        "PRAGMA trusted_schema = OFF;
         WITH s AS (
           SELECT id FROM session
           WHERE parent_id IS NULL AND {session}
             AND (SELECT count(*) FROM sqlite_schema
                  WHERE type = 'table' AND name IN ('session', 'message', 'part')) = 3
           ORDER BY time_updated DESC, id DESC LIMIT 1),
         u AS (
           SELECT max(m.id) AS id FROM message m JOIN s ON m.session_id = s.id
           WHERE json_extract(m.data, '$.role') = 'user'),
         v AS (
           SELECT coalesce(max(m.id), '') AS id
           FROM message m JOIN s ON m.session_id = s.id JOIN u ON m.id < u.id
           WHERE json_extract(m.data, '$.role') = 'user'),
         t AS (
           SELECT p.id, json_extract(p.data, '$.text') AS text, p.message_id < u.id AS earlier
           FROM part p JOIN s ON p.session_id = s.id JOIN u JOIN v
             ON p.message_id > v.id AND p.message_id <> u.id
           WHERE json_extract(p.data, '$.type') = 'text'
             AND json_extract(p.data, '$.time.end') IS NOT NULL)
         SELECT t.id, t.text, t.earlier FROM s LEFT JOIN t ORDER BY t.id;"
    );
    let path = db.to_str()?;
    let args = [
        "-noinit",
        "-readonly",
        "-safe",
        "-nofollow",
        "-json",
        path,
        &sql,
    ];
    let ran = match run_timed(Path::new("sqlite3"), &args, QUERY_TIMEOUT) {
        Ok(Some(ran)) if ran.code == 0 => ran,
        Ok(Some(ran)) => return unread(db, ran.stderr.lines().next().unwrap_or_default()),
        Ok(None) => return unread(db, "timed out"),
        Err(err) => return unread(db, &err.to_string()),
    };
    if ran.stdout.trim().is_empty() {
        return None;
    }
    let Ok(rows) = serde_json::from_str::<Vec<Row>>(&ran.stdout) else {
        return unread(db, "not a list of rows");
    };
    let mut turn = Turn::default();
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
    Some(turn)
}

/// No turn; the first time, a line in the journal says why.
fn unread(db: &Path, why: &str) -> Option<Turn> {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        eprintln!("cannot read OpenCode's database {}: {why}", db.display());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::herdr::{Session, Status};
    use crate::kind;
    use crate::testutil::TempDir;
    use std::os::unix::fs::symlink;
    use std::process::Command;
    use std::time::Instant;

    /// The database OpenCode 1.15.10 wrote in `/tmp/hm-opencode/work`: a
    /// plain answer, then a text, a tool call that reads a file, and a text.
    const FIXTURE: &[u8] = include_bytes!("../../tests/fixtures/opencode/opencode.db");
    const CWD: &str = "/tmp/hm-opencode/work";
    const SESSION: &str = "ses_dd0d68052ffeEMEbTS7FzRO9Ht";
    const FIRST: &str = "prt_22f2c00fe001BG5Y8dmHeAeQo8";
    const LAST: &str = "prt_22f2c7139001oHNV64KdykTD0r";
    const READING: &str = "I will read the file note.txt from the current directory.\n\n";

    fn listed(messages: &[(&str, &str)]) -> Vec<(Option<String>, String)> {
        messages
            .iter()
            .map(|(id, t)| (Some((*id).to_owned()), (*t).to_owned()))
            .collect()
    }

    fn said(messages: &[(&str, &str)], earlier: &[(&str, &str)]) -> Turn {
        Turn {
            messages: listed(messages),
            earlier: listed(earlier),
            question: None,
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
            kind: Kind::OpenCode,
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
        assert_eq!(kind::turn(&agent, Some(home)), Some(tool_turn()));
        assert_eq!(
            kind::turn(&opencode(&format!("{CWD}/"), None), Some(home)),
            Some(tool_turn())
        );
        assert_eq!(
            kind::turn(&opencode("/elsewhere", Some(SESSION)), Some(home)),
            Some(tool_turn())
        );
        assert_eq!(
            kind::turn(&opencode(CWD, Some("ses_other")), Some(home)),
            None
        );
        assert_eq!(kind::turn(&opencode("/elsewhere", None), Some(home)), None);
        assert_eq!(kind::turn(&opencode("/it's", None), Some(home)), None);
        assert!(kind::by_folder(&agent));
        assert!(!kind::by_folder(&opencode(CWD, Some(SESSION))));
        sql(
            &db,
            &format!("UPDATE part SET data = json_remove(data, '$.time.end') WHERE id = '{LAST}'"),
        );
        assert_eq!(
            kind::turn(&agent, Some(home)),
            Some(said(&[(FIRST, READING)], &[PLAIN]))
        );
        sql(
            &db,
            "INSERT INTO message SELECT 'msg_9', session_id, time_created, time_updated,
             json_set(data, '$.role', 'user') FROM message WHERE id = 'msg_22f297fe9001PyOQedRXbkhwAF'",
        );
        assert_eq!(
            kind::turn(&agent, Some(home)),
            Some(said(&[], &[(FIRST, READING)]))
        );
        assert_eq!(kind::turn(&agent, Some(&dir.path().join("none"))), None);
    }

    #[test]
    fn confined_turn_comes_from_the_data_directory() {
        let dir = TempDir::new();
        let state = dir.path().join("state");
        fixture(&state.join("data").join(DATABASE));
        assert_eq!(
            kind::confined_turn(&Kind::OpenCode, &state),
            Some(tool_turn())
        );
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
        assert_eq!(kind::confined_turn(&Kind::OpenCode, &state), None);
        started.elapsed()
    }

    fn log_of(db: &Path) -> PathBuf {
        let mut log = db.as_os_str().to_owned();
        log.push("-wal");
        log.into()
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
