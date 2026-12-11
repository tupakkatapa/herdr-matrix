//! The long polls of the sync, each on a thread of its own, so the bot
//! does not wait on the homeserver.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use super::{Api as _, As, Http, Matrix, Sync};
use crate::worker::{Jobs as _, Worker};
use crate::{Error, Result};

/// A sync of the bot, or of a user of its appservice, from `since`,
/// waiting up to `wait` for new events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncJob {
    pub user: Option<String>,
    pub since: Option<String>,
    pub wait: Duration,
}

/// What came of a sync.
pub type Synced = (SyncJob, Result<Sync>);

/// Syncs that run while the bot does other work, one at a time for each
/// user.
pub trait Syncs {
    /// Starts `job`, unless a sync of its user runs or came and was not
    /// taken.
    fn start(&mut self, job: SyncJob);
    /// What came of the sync of `user`, none for the bot, if it came.
    fn take(&mut self, user: Option<&str>) -> Option<Synced>;
    /// True when a sync came that was not taken, and failed or names a
    /// room; with `empty_after`, also one that names no room and ran that
    /// long at least.
    fn came(&mut self, empty_after: Option<Duration>) -> bool;
    /// Drops the syncs of the users not in `users`, none for the bot.
    fn keep_only(&mut self, users: &[Option<String>]);
}

/// True for a sync that failed, names a room or brings presence, as
/// `Syncs::came` counts.
#[must_use]
pub fn eventful((_, synced): &Synced) -> bool {
    synced.as_ref().map_or(true, |sync| !sync.is_empty())
}

/// A user's syncs: its thread, the job it runs and since when, and what
/// came and how long it ran.
struct Poller {
    worker: Worker<SyncJob, Result<Sync>>,
    running: Option<(SyncJob, Instant)>,
    came: Option<(Synced, Duration)>,
}

impl Poller {
    fn look(&mut self) {
        if let Some((_, synced)) = self.worker.done().pop()
            && let Some((job, started)) = self.running.take()
        {
            self.came = Some(((job, synced), started.elapsed()));
        }
    }
}

/// A connection to the homeserver for a thread
pub type Connect = Arc<dyn Fn() -> Box<dyn Matrix + Send> + Send + std::marker::Sync>;

/// A thread for each user, with its own connection to the homeserver.
pub struct SyncThreads {
    connect: Connect,
    wake: Sender<()>,
    pollers: HashMap<Option<String>, Poller>,
}

impl SyncThreads {
    /// Syncs on connections that `connect` makes; each sync that comes
    /// sends `wake`.
    #[must_use]
    pub fn new(connect: Connect, wake: Sender<()>) -> Self {
        Self {
            connect,
            wake,
            pollers: HashMap::new(),
        }
    }

    /// Syncs with the homeserver as the bot's token.
    #[must_use]
    pub fn http(homeserver: &str, token: &str, wake: Sender<()>) -> Self {
        let (homeserver, token) = (homeserver.to_owned(), token.to_owned());
        Self::new(
            Arc::new(move || Box::new(Http::new(&homeserver, &token))),
            wake,
        )
    }
}

impl Syncs for SyncThreads {
    fn start(&mut self, job: SyncJob) {
        let poller = self.pollers.entry(job.user.clone()).or_insert_with(|| {
            let connect = Arc::clone(&self.connect);
            Poller {
                worker: Worker::spawn(
                    self.wake.clone(),
                    move || {
                        let mut matrix = connect();
                        move |job: SyncJob| {
                            let by = job.user.as_deref().map_or(As::Bot, As::User);
                            matrix.sync(job.since.as_deref(), by, job.wait)
                        }
                    },
                    |why| Err(Error::Tool(format!("sync: {why}"))),
                ),
                running: None,
                came: None,
            }
        });
        poller.look();
        if poller.running.is_some() || poller.came.is_some() {
            return;
        }
        poller.running = Some((job.clone(), Instant::now()));
        poller.worker.start(0, job);
    }

    fn take(&mut self, user: Option<&str>) -> Option<Synced> {
        let poller = self.pollers.get_mut(&user.map(str::to_owned))?;
        poller.look();
        poller.came.take().map(|(came, _)| came)
    }

    fn came(&mut self, empty_after: Option<Duration>) -> bool {
        self.pollers.values_mut().any(|poller| {
            poller.look();
            poller.came.as_ref().is_some_and(|(came, ran)| {
                eventful(came) || empty_after.is_some_and(|min| *ran >= min)
            })
        })
    }

    fn keep_only(&mut self, users: &[Option<String>]) {
        self.pollers.retain(|user, _| users.contains(user));
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver};

    use serde_json::{Value, json};

    use super::*;
    use crate::matrix::Source;

    /// A homeserver that holds each sync of the bot until the test lets it
    /// go, and answers each other request at once; the transport panics
    /// once while the flag is set.
    struct Held(Arc<Mutex<Receiver<()>>>, Arc<AtomicBool>);

    impl Matrix for Held {
        fn call(
            &mut self,
            _: &str,
            _: &str,
            _: Option<&Value>,
            query: &[(&str, &str)],
            _: Duration,
        ) -> Result<Value> {
            assert!(!self.1.swap(false, Ordering::SeqCst), "the transport broke");
            if !query.iter().any(|(k, _)| *k == "user_id") {
                let _ = self.0.lock().expect("lock").recv();
            }
            Ok(json!({"next_batch": "n"}))
        }

        fn upload(&mut self, _: &mut dyn Source, _: u64, _: &str) -> Result<String> {
            Ok(String::new())
        }

        fn download(&mut self, _: &str, _: &mut dyn io::Write) -> Result<()> {
            Ok(())
        }

        fn upload_limit(&mut self) -> Result<Option<u64>> {
            Ok(None)
        }

        fn next_txn(&mut self) -> String {
            String::new()
        }
    }

    /// Sync threads on `Held`; what lets the bot's sync go, and the flag
    /// of a panic.
    fn held() -> (SyncThreads, Sender<()>, Receiver<()>, Arc<AtomicBool>) {
        let (release, held) = mpsc::channel();
        let held = Arc::new(Mutex::new(held));
        let panics = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&panics);
        let (wake, woken) = mpsc::channel();
        let connect: Connect =
            Arc::new(move || Box::new(Held(Arc::clone(&held), Arc::clone(&flag))));
        (SyncThreads::new(connect, wake), release, woken, panics)
    }

    /// A sync of `user`, none for the bot.
    fn job(user: Option<&str>) -> SyncJob {
        SyncJob {
            user: user.map(str::to_owned),
            since: Some("s".into()),
            wait: Duration::from_secs(3),
        }
    }

    #[test]
    fn sync_that_panics_fails_and_the_next_one_syncs() {
        let (mut syncs, _release, woken, panics) = held();
        panics.store(true, Ordering::SeqCst);
        let user = Some("@c:e.org");
        syncs.start(job(user));
        let within = Duration::from_secs(5);
        woken.recv_timeout(within).expect("woken");
        let (ran, synced) = syncs.take(user).expect("it came");
        assert_eq!(ran, job(user));
        let err = synced.err().expect("a failure").to_string();
        assert!(err.contains("panicked: the transport broke"), "{err}");
        syncs.start(job(user));
        woken.recv_timeout(within).expect("woken");
        let synced = syncs.take(user).expect("it came").1;
        assert_eq!(synced.expect("a sync").next_batch, "n");
    }

    #[test]
    fn sync_of_a_user_comes_while_the_bot_sync_is_held() {
        let (mut syncs, release, woken, _) = held();
        syncs.start(job(None));
        syncs.start(job(Some("@c:e.org")));
        let within = Duration::from_secs(5);
        woken.recv_timeout(within).expect("woken");
        assert!(syncs.take(Some("@c:e.org")).is_some());
        assert!(syncs.take(None).is_none());
        release.send(()).expect("the bot's sync waits");
        woken.recv_timeout(within).expect("woken");
        assert_eq!(syncs.take(None).map(|(job, _)| job), Some(job(None)));
        syncs.start(job(Some("@c:e.org")));
        woken.recv_timeout(within).expect("woken");
        syncs.keep_only(&[None]);
        assert!(!syncs.came(Some(Duration::ZERO)));
        assert!(syncs.take(Some("@c:e.org")).is_none());
    }
}
