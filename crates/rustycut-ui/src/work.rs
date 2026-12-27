//! Something slow that is running: what it does, how long it takes and how to stop it.

use leptos::prelude::*;

/// Error of work that was stopped on purpose, on this computer and on a server.
pub const CANCELLED: &str = "cancelled";

/// It can outlive the screen that shows it, so nothing here relies on its signals still existing.
#[derive(Clone, Copy)]
pub struct Work {
    /// What the user started. Without it nothing is running.
    name: RwSignal<Option<&'static str>>,
    /// What happens at the moment.
    step: RwSignal<Option<String>>,
    /// 0 while it is not known.
    percent: RwSignal<u32>,
    started: StoredValue<f64>,
    elapsed_ms: RwSignal<i64>,
    stopping: RwSignal<bool>,
}

impl Work {
    pub fn new() -> Self {
        Work {
            name: RwSignal::new(None),
            step: RwSignal::new(None),
            percent: RwSignal::new(0),
            started: StoredValue::new(0.0),
            elapsed_ms: RwSignal::new(0),
            stopping: RwSignal::new(false),
        }
    }

    pub fn begin(self, name: &'static str) {
        self.started.set_value(js_sys::Date::now());
        self.stopping.set(false);
        self.elapsed_ms.set(0);
        self.report(None, 0);
        self.name.set(Some(name));
    }

    pub fn end(self) {
        self.name.try_set(None);
    }

    pub fn is_running(self) -> bool {
        self.name.get().is_some()
    }

    pub fn running(self) -> Option<&'static str> {
        self.name.try_get_untracked().flatten()
    }

    pub fn report(self, step: Option<String>, percent: u32) {
        let now = js_sys::Date::now();
        let elapsed = self.started.try_with_value(|s| now - s);
        self.elapsed_ms.try_set(elapsed.unwrap_or_default() as i64);
        self.percent.try_set(percent);
        self.step.try_update(|old| {
            if *old != step {
                *old = step;
            }
        });
    }

    pub fn stop(self) {
        self.stopping.set(true);
    }

    pub fn is_stopping(self) -> bool {
        self.stopping.try_get_untracked() == Some(true)
    }
}

/// Shows work while it is running.
#[component]
pub fn Running(work: Work) -> impl IntoView {
    let text = move || {
        if work.stopping.get() {
            return "Stopping…".into();
        }
        let name = || work.name.get().unwrap_or_default().to_string();
        work.step.get().unwrap_or_else(name)
    };
    let known = move || Some(work.percent.get()).filter(|p| *p > 0);
    let numbers = move || {
        let seconds = work.elapsed_ms.get() / 1000;
        let time = format!("{}:{:02}", seconds / 60, seconds % 60);
        known().map_or(time.clone(), |p| format!("{p} % · {time}"))
    };
    view! {
        <Show when=move || work.is_running()>
            <div class="running">
                <span class="running-step" role="status" title=text>
                    {text}
                </span>
                <span class="running-numbers">{numbers}</span>
                <button
                    type="button"
                    class="button small"
                    disabled=work.stopping
                    on:click=move |_| work.stop()
                >
                    "Cancel"
                </button>
                <progress
                    max="100"
                    value=move || known().map(|p| p.to_string())
                    aria-label="Progress"
                ></progress>
            </div>
        </Show>
    }
}
