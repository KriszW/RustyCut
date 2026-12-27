//! Lets others see what long work is doing and stop it.

use crate::media::Cancel;
use serde::Serialize;
use std::sync::Arc;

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
}
