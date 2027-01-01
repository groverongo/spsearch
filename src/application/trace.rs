//! Keeps the steps of the jobs that the user started, as they happen.

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;

use super::ports::Store;
use crate::domain::{ActionId, Outcome, Trace, TraceEvent, TraceStep};

/// How many steps are kept in memory before they're saved, unless a job ends
/// first. Saving blocks the window, so it isn't done for each one. If the app
/// closes meanwhile, they're lost, and the trace shows as unfinished.
const SAVE_EVERY: usize = 50;

/// How many steps are kept when they can't be saved. Past this, the oldest are
/// dropped, as a store that keeps failing, or a step it refuses, would
/// otherwise make them grow for as long as the app runs.
const MAX_UNSAVED: usize = 20 * SAVE_EVERY;

/// The traces of the jobs of this session, and of others once they're loaded.
#[derive(Default)]
pub(super) struct Tracer {
    traces: HashMap<ActionId, Trace>,
    /// The jobs that this app is still doing.
    running: HashSet<ActionId>,
    /// Steps that the store doesn't have yet, in order.
    unsaved: Vec<TraceEvent>,
    /// Why the last steps couldn't be saved. They're tried again once another
    /// [`SAVE_EVERY`] are waiting, or when a job ends.
    save_error: Option<String>,
    /// How many steps were waiting when saving them last failed. Trying again
    /// with each step would block the window each time.
    failed_at: Option<usize>,
    /// How many steps were dropped since saving last worked.
    dropped: usize,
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
        let waiting = self.unsaved.len();
        let next_try = self.failed_at.map_or(SAVE_EVERY, |at| at + SAVE_EVERY);
        if ends || waiting >= next_try {
            self.save(store);
        }
    }

    /// Saves the steps that are waiting. A failure is kept for the Audit page,
    /// rather than stopping the job.
    fn save(&mut self, store: &mut dyn Store) {
        if self.unsaved.is_empty() {
            return;
        }
        match store.add_trace_events(&self.unsaved) {
            Ok(()) => {
                self.unsaved.clear();
                self.save_error = None;
                self.failed_at = None;
                self.dropped = 0;
            }
            Err(error) => {
                let excess = self.unsaved.len().saturating_sub(MAX_UNSAVED);
                self.unsaved.drain(..excess);
                self.dropped += excess;
                self.failed_at = Some(self.unsaved.len());
                let mut message = format!("Couldn't save the steps of jobs: {error}");
                if self.dropped > 0 {
                    message.push_str(&format!(". Steps dropped so far: {}", self.dropped));
                }
                self.save_error = Some(message);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{adapters::mock::MockStore, domain::Action};

    /// A step that doesn't end its job.
    const STEP: TraceStep<'static> = TraceStep::QueryAnalyzed;

    fn saved(store: &mut MockStore, action: ActionId) -> usize {
        store.trace_events(action).unwrap().len()
    }

    fn record_steps(tracer: &mut Tracer, store: &mut MockStore, action: ActionId, count: usize) {
        for _ in 0..count {
            tracer.record(store, action, STEP);
        }
    }

    /// A store with one action, and the action.
    fn store_with_action() -> (MockStore, ActionId) {
        let mut store = MockStore::empty();
        let action = store.add_action(&Action::example()).unwrap();
        (store, action)
    }

    #[test]
    fn steps_are_saved_in_batches_and_when_the_job_ends() {
        let (mut store, action) = store_with_action();
        let mut tracer = Tracer::default();
        record_steps(&mut tracer, &mut store, action, SAVE_EVERY - 1);
        assert_eq!(saved(&mut store, action), 0);

        // Enough are waiting now, and all of them are saved together.
        tracer.record(&mut store, action, STEP);
        assert_eq!(saved(&mut store, action), SAVE_EVERY);
        assert!(tracer.unsaved.is_empty());

        // The next ones wait for another batch, or for the end.
        record_steps(&mut tracer, &mut store, action, 3);
        assert_eq!(saved(&mut store, action), SAVE_EVERY);
        tracer.record(&mut store, action, TraceStep::Cancelled);
        let all = store.trace_events(action).unwrap();
        assert_eq!(all.len(), SAVE_EVERY + 4);
        assert_eq!(all, tracer.trace(action).unwrap().events);
        assert_eq!(tracer.outcome(action), Some(Outcome::Stopped));
        assert_eq!(tracer.save_error(), None);
    }

    #[test]
    fn jobs_in_one_batch_are_each_saved_in_order() {
        let (mut store, first) = store_with_action();
        let second = store.add_action(&Action::example()).unwrap();
        let mut tracer = Tracer::default();
        for _ in 0..3 {
            tracer.record(&mut store, first, STEP);
            tracer.record(&mut store, second, STEP);
        }
        tracer.record(&mut store, second, TraceStep::Cancelled);
        // Ending one job saves the steps of the other that are waiting too.
        assert_eq!(saved(&mut store, first), 3);
        assert_eq!(saved(&mut store, second), 4);
        for action in [first, second] {
            let saved = store.trace_events(action).unwrap();
            assert_eq!(saved, tracer.trace(action).unwrap().events);
        }
    }

    #[test]
    fn steps_that_cannot_be_saved_are_tried_again_without_losing_or_repeating_any() {
        let mut store = MockStore::empty();
        // The store doesn't have this action yet, so it refuses the steps.
        let action = ActionId(1);
        let mut tracer = Tracer::default();
        tracer.record(&mut store, action, TraceStep::QueryAnalyzed);
        tracer.record(&mut store, action, TraceStep::Cancelled);
        assert_eq!(tracer.unsaved.len(), 2);
        assert!(tracer.save_error().unwrap().contains("doesn't exist"));
        // The job goes on as far as the trace is concerned.
        assert_eq!(tracer.outcome(action), Some(Outcome::Stopped));

        assert_eq!(store.add_action(&Action::example()).unwrap(), action);
        tracer.record(&mut store, action, TraceStep::Cancelled);
        assert_eq!(tracer.save_error(), None);
        assert!(tracer.unsaved.is_empty());
        let saved = store.trace_events(action).unwrap();
        assert_eq!(saved.len(), 3);
        assert_eq!(saved, tracer.trace(action).unwrap().events);
    }

    #[test]
    fn a_failed_save_is_not_tried_again_with_every_step() {
        let mut store = MockStore::empty();
        let action = ActionId(1);
        let mut tracer = Tracer::default();
        record_steps(&mut tracer, &mut store, action, SAVE_EVERY);
        assert!(tracer.save_error().is_some());

        // It would work now, but each try blocks the window, so the next one
        // waits for another batch.
        store.add_action(&Action::example()).unwrap();
        record_steps(&mut tracer, &mut store, action, SAVE_EVERY - 1);
        assert_eq!(saved(&mut store, action), 0);
        assert!(tracer.save_error().is_some());
        tracer.record(&mut store, action, STEP);
        assert_eq!(saved(&mut store, action), 2 * SAVE_EVERY);
        assert_eq!(tracer.save_error(), None);

        // Once it worked, batches are as big as before again.
        record_steps(&mut tracer, &mut store, action, SAVE_EVERY - 1);
        assert_eq!(saved(&mut store, action), 2 * SAVE_EVERY);
        tracer.record(&mut store, action, STEP);
        assert_eq!(saved(&mut store, action), 3 * SAVE_EVERY);
    }

    #[test]
    fn a_store_that_keeps_failing_only_keeps_the_latest_steps() {
        let mut store = MockStore::empty();
        let action = ActionId(1);
        let mut tracer = Tracer::default();
        let recorded = MAX_UNSAVED + 2 * SAVE_EVERY;
        record_steps(&mut tracer, &mut store, action, recorded);
        assert!(tracer.unsaved.len() <= MAX_UNSAVED + SAVE_EVERY);
        let error = tracer.save_error().unwrap();
        assert!(error.contains("Steps dropped so far"), "{error}");
        // What the Audit page shows is still all of it.
        assert_eq!(tracer.trace(action).unwrap().events.len(), recorded);

        // What is kept is the end, and it's saved once the store works.
        store.add_action(&Action::example()).unwrap();
        tracer.record(&mut store, action, TraceStep::Cancelled);
        let kept = store.trace_events(action).unwrap();
        let events = &tracer.trace(action).unwrap().events;
        assert!(kept.len() < events.len());
        assert_eq!(kept, events[events.len() - kept.len()..]);
        assert_eq!(tracer.save_error(), None);
    }
}
