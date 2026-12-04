//! Work off the service loop: a thread that runs jobs in order, and wakes
//! the loop with each result.

use std::any::Any;
use std::collections::VecDeque;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

/// Jobs that run while the bot does other work, each known by its id.
pub trait Jobs<J, R> {
    /// Queues `job`.
    fn start(&mut self, id: u64, job: J);
    /// Drops the jobs of `ids` that did not start yet.
    fn drop_jobs(&mut self, ids: &[u64]);
    /// The results that came since the last look, in the order of their
    /// jobs.
    fn done(&mut self) -> Vec<(u64, R)>;
    /// The jobs that began to give their result since the last look, and
    /// the seconds each took to begin; none for jobs that give it whole.
    /// A job begins before its result comes: a look at `done`, then at
    /// `begun`, finds the begin of each result.
    fn begun(&mut self) -> Vec<(u64, f64)> {
        Vec::new()
    }
}

enum Order<J> {
    Run(u64, J),
    Drop(Vec<u64>),
}

/// Makes, on the worker's thread, what runs each job
type Make<F> = Arc<dyn Fn() -> F + Send + Sync>;
/// The result of a job that failed with this message
type Failed<R> = Arc<dyn Fn(String) -> R + Send + Sync>;

/// A thread that runs the jobs it gets, one at a time. A job that panics
/// gives the result of `failed`; a thread that stopped starts again, and
/// its jobs that did not end fail. After `STOPS_MAX` stops in a row with
/// no result, it starts again once in `RESPAWN_EVERY` at most.
pub struct Worker<J, R> {
    orders: Sender<Order<J>>,
    results: Receiver<(u64, R)>,
    /// The jobs it got that did not end, oldest first
    running: VecDeque<u64>,
    wake: Sender<()>,
    failed: Failed<R>,
    respawn: Box<dyn Fn() -> Channels<J, R>>,
    /// The threads that stopped in a row with no result, and when the
    /// last one started
    stops: u32,
    started: Instant,
}

/// The stops in a row after which a thread starts again once in
/// `RESPAWN_EVERY` at most
const STOPS_MAX: u32 = 3;
const RESPAWN_EVERY: Duration = Duration::from_secs(1);

/// The channel of a thread's jobs, and of its results
type Channels<J, R> = (Sender<Order<J>>, Receiver<(u64, R)>);

/// What a panic says.
fn said(panic: &(dyn Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "it panicked".into())
}

impl<J: Send + 'static, R: Send + 'static> Worker<J, R> {
    /// Starts the thread, which runs each job with what `make` makes there,
    /// and sends `wake` after each result. A job that panics, or that the
    /// thread did not end, gives what `failed` makes of the cause. The
    /// thread ends once the worker is dropped.
    pub fn spawn<F: FnMut(J) -> R + 'static>(
        wake: Sender<()>,
        make: impl Fn() -> F + Send + Sync + 'static,
        failed: impl Fn(String) -> R + Send + Sync + 'static,
    ) -> Self {
        let make: Make<F> = Arc::new(make);
        let failed: Failed<R> = Arc::new(failed);
        let respawn = {
            let (wake, failed) = (wake.clone(), Arc::clone(&failed));
            move || start_thread(wake.clone(), Arc::clone(&make), Arc::clone(&failed))
        };
        let (orders, results) = respawn();
        Self {
            orders,
            results,
            running: VecDeque::new(),
            wake,
            failed,
            respawn: Box::new(respawn),
            stops: 0,
            started: Instant::now(),
        }
    }
}

/// Starts the thread of a worker; the channel of its jobs, and of its
/// results.
fn start_thread<J: Send + 'static, R: Send + 'static, F: FnMut(J) -> R + 'static>(
    wake: Sender<()>,
    make: Make<F>,
    failed: Failed<R>,
) -> Channels<J, R> {
    let (orders, queued) = mpsc::channel::<Order<J>>();
    let (out, results) = mpsc::channel();
    thread::spawn(move || {
        let mut run = make();
        let mut todo: VecDeque<(u64, J)> = VecDeque::new();
        loop {
            let first = if todo.is_empty() {
                match queued.recv() {
                    Ok(order) => Some(order),
                    Err(_) => return,
                }
            } else {
                None
            };
            for order in first.into_iter().chain(queued.try_iter()) {
                match order {
                    Order::Run(id, job) => todo.push_back((id, job)),
                    Order::Drop(ids) => todo.retain(|(id, _)| !ids.contains(id)),
                }
            }
            let Some((id, job)) = todo.pop_front() else {
                continue;
            };
            let result = panic::catch_unwind(AssertUnwindSafe(|| run(job)))
                .unwrap_or_else(|panic| failed(format!("the job panicked: {}", said(&*panic))));
            if out.send((id, result)).is_err() || wake.send(()).is_err() {
                return;
            }
        }
    });
    (orders, results)
}

impl<J, R> Jobs<J, R> for Worker<J, R> {
    fn start(&mut self, id: u64, job: J) {
        self.running.push_back(id);
        let _ = self.orders.send(Order::Run(id, job));
    }

    fn drop_jobs(&mut self, ids: &[u64]) {
        self.running.retain(|id| !ids.contains(id));
        let _ = self.orders.send(Order::Drop(ids.to_vec()));
    }

    fn done(&mut self) -> Vec<(u64, R)> {
        let mut done = Vec::new();
        loop {
            match self.results.try_recv() {
                Ok((id, result)) => {
                    self.running.retain(|running| *running != id);
                    self.stops = 0;
                    done.push((id, result));
                }
                Err(TryRecvError::Empty) => return done,
                Err(TryRecvError::Disconnected) => {
                    let stopped = "the thread stopped; it starts again".to_owned();
                    for id in std::mem::take(&mut self.running) {
                        done.push((id, (self.failed)(stopped.clone())));
                    }
                    if self.stops >= STOPS_MAX && self.started.elapsed() < RESPAWN_EVERY {
                        return done;
                    }
                    self.stops += 1;
                    if self.stops == STOPS_MAX {
                        eprintln!(
                            "worker: the thread stopped {STOPS_MAX} times in a row; it starts \
                             again once a second at most"
                        );
                    }
                    (self.orders, self.results) = (self.respawn)();
                    self.started = Instant::now();
                    if !done.is_empty() {
                        let _ = self.wake.send(());
                    }
                    return done;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    /// A worker of `run`, whose failures are `u64::MAX`.
    fn worker<F: FnMut(u64) -> u64 + 'static>(
        wake: Sender<()>,
        make: impl Fn() -> F + Send + Sync + 'static,
    ) -> Worker<u64, u64> {
        Worker::spawn(wake, make, |_| u64::MAX)
    }

    /// The results of `worker` once there are `n`, within 5 s.
    fn results(worker: &mut Worker<u64, u64>, n: usize) -> Vec<(u64, u64)> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut got = Vec::new();
        while got.len() < n && Instant::now() < deadline {
            got.extend(worker.done());
            thread::sleep(Duration::from_millis(5));
        }
        got
    }

    #[test]
    fn jobs_run_in_order_and_each_result_wakes_the_loop() {
        let (wake, woken) = mpsc::channel();
        let mut worker = worker(wake, || |n: u64| n * 10);
        for id in 1..=3 {
            worker.start(id, id);
        }
        assert_eq!(results(&mut worker, 3), [(1, 10), (2, 20), (3, 30)]);
        for n in 1..=3 {
            woken
                .recv_timeout(Duration::from_secs(5))
                .unwrap_or_else(|_| panic!("wake {n}"));
        }
    }

    #[test]
    fn dropped_jobs_that_did_not_start_do_not_run() {
        let (wake, _woken) = mpsc::channel();
        let (started, running) = mpsc::channel::<()>();
        let (gate, held) = mpsc::channel::<()>();
        let (started, held) = (
            Arc::new(std::sync::Mutex::new(started)),
            Arc::new(std::sync::Mutex::new(held)),
        );
        let mut worker = worker(wake, move || {
            let (started, held) = (Arc::clone(&started), Arc::clone(&held));
            move |n: u64| {
                if n == 1 {
                    let _ = started.lock().expect("lock").send(());
                    let _ = held.lock().expect("lock").recv();
                }
                n
            }
        });
        worker.start(1, 1);
        running.recv().expect("the first job runs");
        for id in 2..=4 {
            worker.start(id, id);
        }
        worker.drop_jobs(&[1, 3]);
        gate.send(()).expect("the worker waits");
        assert_eq!(results(&mut worker, 3), [(1, 1), (2, 2), (4, 4)]);
    }

    #[test]
    fn job_that_panics_fails_and_the_next_one_runs() {
        let (wake, _woken) = mpsc::channel();
        let mut worker = worker(wake, || {
            |n: u64| {
                assert!(n != 1, "boom");
                n
            }
        });
        worker.start(1, 1);
        worker.start(2, 2);
        assert_eq!(results(&mut worker, 2), [(1, u64::MAX), (2, 2)]);
    }

    #[test]
    fn thread_that_cannot_start_starts_again_once_a_second_and_wakes_only_with_results() {
        let (wake, woken) = mpsc::channel();
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = Arc::clone(&starts);
        let mut worker = worker(wake, move || -> fn(u64) -> u64 {
            counted.fetch_add(1, Ordering::SeqCst);
            panic!("cannot start");
        });
        worker.start(1, 1);
        assert_eq!(results(&mut worker, 1), [(1, u64::MAX)]);
        let until = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < until {
            assert!(worker.done().is_empty());
            thread::sleep(Duration::from_millis(2));
        }
        let starts = starts.load(Ordering::SeqCst);
        assert!(starts <= 6, "{starts}");
        assert_eq!(woken.try_iter().count(), 1);
    }

    #[test]
    fn thread_that_stopped_starts_again_and_its_jobs_fail() {
        let (wake, _woken) = mpsc::channel();
        let first = Arc::new(AtomicBool::new(true));
        let mut worker = worker(wake, move || {
            assert!(!first.swap(false, Ordering::SeqCst), "cannot start");
            |n: u64| n
        });
        worker.start(1, 1);
        assert_eq!(results(&mut worker, 1), [(1, u64::MAX)]);
        worker.start(2, 2);
        assert_eq!(results(&mut worker, 1), [(2, 2)]);
    }
}
