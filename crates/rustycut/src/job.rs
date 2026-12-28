//! Lets others see what long work is doing and stop it.

use crate::media::Cancel;
use serde::Serialize;
use std::sync::Arc;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Report {
    /// Something new begins, in words for the user such as "Add captions".
    Step(String),
    /// How much of the work is done, from 0 to 1.
    Progress(f64),
}

/// Copies belong to the same work.
#[derive(Clone, Default)]
pub struct Job {
    pub cancel: Cancel,
    listener: Option<Arc<dyn Fn(Report) + Send + Sync>>,
}

impl std::fmt::Debug for Job {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Job").finish_non_exhaustive()
    }
}

impl Job {
    pub fn new(listener: impl Fn(Report) + Send + Sync + 'static) -> Job {
        Job {
            cancel: Cancel::default(),
            listener: Some(Arc::new(listener)),
        }
    }

    pub fn step(&self, text: impl Into<String>) {
        if let Some(listener) = &self.listener {
            listener(Report::Step(text.into()));
        }
    }

    pub fn progress(&self, share: f64) {
        if let Some(listener) = &self.listener {
            listener(Report::Progress(share));
        }
    }

    /// Does something of which nobody knows how long it takes, and explains it if it takes long.
    pub(crate) fn explain<T>(&self, after: Duration, why: &str, work: impl FnOnce() -> T) -> T {
        std::thread::scope(|scope| {
            let (working, end) = channel::<()>();
            scope.spawn(move || {
                if end.recv_timeout(after) == Err(RecvTimeoutError::Timeout) {
                    self.step(why);
                }
            });
            // The other thread ends as soon as this is dropped, even if the work panics.
            let _working = working;
            work()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn only_slow_work_is_explained() {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let listener = heard.clone();
        let job = Job::new(move |report| listener.lock().unwrap().push(report));
        assert_eq!(job.explain(Duration::from_secs(60), "slow", || 1), 1);
        assert_eq!(*heard.lock().unwrap(), []);
        job.explain(Duration::ZERO, "slow", || {
            while heard.lock().unwrap().is_empty() {
                std::thread::yield_now();
            }
        });
        assert_eq!(*heard.lock().unwrap(), [Report::Step("slow".into())]);
    }
}
