//! Keeps the steps of the jobs that the user started, as they happen.

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;

use super::ports::Store;
use crate::domain::{ActionId, Outcome, Trace, TraceEvent, TraceStep};

/// How many steps are kept in memory before they're saved, unless a job ends
/// first. Saving blocks the window, so it isn't done for each one. If the app
/// closes meanwhile, they're lost, and the trace shows as unfinished.
const SAVE_EVERY: usize = 50;

/// The traces of the jobs of this session, and of others once they're loaded.
#[derive(Default)]
pub(super) struct Tracer {
    traces: HashMap<ActionId, Trace>,
    /// The jobs that this app is still doing.
    running: HashSet<ActionId>,
    /// Steps that the store doesn't have yet, in order.
    unsaved: Vec<TraceEvent>,
    /// Why the last steps couldn't be saved. They're tried again with the next.
    save_error: Option<String>,
}

impl Tracer {
    /// Adds `step` to the trace of the job that followed `action`, and saves it
    /// if the job ended or enough steps are waiting. How long it took is
    /// counted from the previous step, as those of a job happen one after
    /// another.
    pub fn record(&mut self, store: &mut dyn Store, action: ActionId, step: TraceStep) {
        let now = Timestamp::now();
        let trace = self.traces.entry(action).or_default();
        let previous = trace.events.last();
        let took = previous.map(|previous| now.duration_since(previous.created_at));
        let event = TraceEvent::from_step(step, action, now, took);
        let ends = event.kind.outcome().is_some();
        if ends {
            self.running.remove(&action);
        } else {
            self.running.insert(action);
        }
        trace.events.push(event.clone());
        self.unsaved.push(event);
        if ends || self.unsaved.len() >= SAVE_EVERY {
            self.save(store);
        }
    }

    /// Saves the steps that are waiting. A failure is kept for the Audit page,
    /// rather than stopping the job.
    pub fn save(&mut self, store: &mut dyn Store) {
        if self.unsaved.is_empty() {
            return;
        }
        match store.add_trace_events(&self.unsaved) {
            Ok(()) => {
                self.unsaved.clear();
                self.save_error = None;
            }
            Err(error) => {
                self.save_error = Some(format!("Couldn't save the steps of jobs: {error}"));
            }
        }
    }

    /// The trace of the job that followed `action`, if it's known.
    pub fn trace(&self, action: ActionId) -> Option<&Trace> {
        self.traces.get(&action)
    }

    /// How the job that followed `action` went, if its trace is known.
    pub fn outcome(&self, action: ActionId) -> Option<Outcome> {
        let trace = self.traces.get(&action)?;
        Some(trace.outcome(self.running.contains(&action)))
    }

    /// Loads the trace of `action` from the store, unless it's known already.
    pub fn load(&mut self, store: &mut dyn Store, action: ActionId) -> Result<(), String> {
        if self.traces.contains_key(&action) {
            return Ok(());
        }
        let events = store
            .trace_events(action)
            .map_err(|error| format!("Couldn't load the steps of this job: {error}"))?;
        self.traces.insert(action, Trace { events });
        Ok(())
    }

    pub fn save_error(&self) -> Option<&str> {
        self.save_error.as_deref()
    }
}
