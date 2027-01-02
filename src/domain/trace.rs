//! What happened, step by step, during a job that the user started, for the Audit
//! page: processing an item, or a search.

use std::time::Duration;

use jiff::{SignedDuration, Timestamp};

use super::{
    ActionId, FailureReason,
    notification::{counted, quote},
};

/// What a [`TraceEvent`] is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TraceKind {
    /// The user started processing an item.
    Started,
    /// The item was scanned, so it's known what is left to do.
    Scanned,
    DocumentRegistered,
    /// A registered document whose file changed was embedded again, or found to
    /// have the same text.
    DocumentUpdated,
    /// A registered document whose file was moved or renamed got its new name.
    DocumentRenamed,
    DocumentRemoved,
    /// A document couldn't be read, so it's left for the next time.
    DocumentSkipped,
    /// Processing finished, and the item is enabled.
    Finished,
    /// Processing stopped or finished incompletely.
    Failed(FailureReason),
    /// The user stopped processing.
    Interrupted,
    /// The user sent a query.
    QuerySent,
    /// The query has an embedding.
    QueryAnalyzed,
    /// The query was compared with all chunks.
    Compared,
    /// The search finished with the best documents.
    Selected,
    SearchFailed,
    /// The user cancelled the search.
    Cancelled,
}

/// How a job went, as far as its [`Trace`] tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It's still going on.
    Running,
    Succeeded,
    Failed,
    /// The user stopped or cancelled it.
    Stopped,
    /// The app closed before it ended, or the last steps couldn't be saved.
    Unfinished,
}

impl TraceKind {
    /// How the job ended, if this is the last step of one.
    pub fn outcome(self) -> Option<Outcome> {
        match self {
            Self::Finished | Self::Selected => Some(Outcome::Succeeded),
            Self::Failed(_) | Self::SearchFailed => Some(Outcome::Failed),
            Self::Interrupted | Self::Cancelled => Some(Outcome::Stopped),
            Self::Started
            | Self::Scanned
            | Self::DocumentRegistered
            | Self::DocumentUpdated
            | Self::DocumentRenamed
            | Self::DocumentRemoved
            | Self::DocumentSkipped
            | Self::QuerySent
            | Self::QueryAnalyzed
            | Self::Compared => None,
        }
    }

    /// Whether something went wrong in this step, even if the job went on.
    pub fn is_problem(self) -> bool {
        matches!(
            self,
            Self::DocumentSkipped | Self::Failed(_) | Self::SearchFailed
        )
    }
}

/// A step of a job, with what the message about it needs.
#[derive(Clone, Debug, PartialEq)]
pub enum TraceStep<'a> {
    Started {
        title: &'a str,
    },
    Scanned {
        to_register: usize,
        to_update: usize,
        to_rename: usize,
        to_remove: usize,
    },
    Registered {
        name: &'a str,
        chunks: usize,
    },
    /// `chunks` is `None` if the text of the document was the same, so it wasn't
    /// embedded again.
    Updated {
        name: &'a str,
        chunks: Option<usize>,
    },
    Renamed {
        from: &'a str,
        to: &'a str,
    },
    Removed {
        name: &'a str,
    },
    Skipped {
        name: &'a str,
        error: &'a str,
    },
    Finished {
        documents: usize,
    },
    /// `message` already says which item and what went wrong.
    Failed {
        reason: FailureReason,
        message: &'a str,
    },
    /// `done` of `total` documents were registered or removed, not counting
    /// those that were skipped. `total` is 0 if nothing was planned yet.
    Interrupted {
        done: usize,
        total: usize,
    },
    QuerySent {
        text: &'a str,
    },
    QueryAnalyzed,
    Compared,
    Selected {
        documents: usize,
    },
    SearchFailed {
        error: &'a str,
    },
    Cancelled,
}

/// A step of the job that followed `action` in the audit.
#[derive(Clone, Debug, PartialEq)]
pub struct TraceEvent {
    pub action: ActionId,
    pub kind: TraceKind,
    pub message: String,
    pub created_at: Timestamp,
}

impl TraceEvent {
    /// The event about `step`, which ended at `created_at` and `took` as long,
    /// if that's known. It isn't told if `took` is negative, as the clock of the
    /// computer went back between the two steps.
    pub fn from_step(
        step: TraceStep,
        action: ActionId,
        created_at: Timestamp,
        took: Option<SignedDuration>,
    ) -> Self {
        let (kind, message) = match step {
            TraceStep::Started { title } => {
                (TraceKind::Started, format!("Started processing {title}"))
            }
            TraceStep::Scanned {
                to_register,
                to_update,
                to_rename,
                to_remove,
            } => {
                // Updates and renames are only told when there are some.
                let counts = [
                    (to_register, "register", true),
                    (to_update, "update", to_update > 0),
                    (to_rename, "rename", to_rename > 0),
                    (to_remove, "remove", true),
                ];
                let counts: Vec<_> = counts
                    .into_iter()
                    .filter(|(_, _, shown)| *shown)
                    .map(|(count, what, _)| format!("{} to {what}", counted(count, "document")))
                    .collect();
                let (last, others) = counts.split_last().expect("there are always two");
                let counts = format!("{} and {last}", others.join(", "));
                (TraceKind::Scanned, format!("Scanned: {counts}"))
            }
            TraceStep::Registered { name, chunks } => (
                TraceKind::DocumentRegistered,
                format!("Registered {name} with {}", counted(chunks, "chunk")),
            ),
            TraceStep::Updated {
                name,
                chunks: Some(chunks),
            } => (
                TraceKind::DocumentUpdated,
                format!("Updated {name} with {}", counted(chunks, "chunk")),
            ),
            TraceStep::Updated { name, chunks: None } => (
                TraceKind::DocumentUpdated,
                format!("Kept the chunks of {name}, as its text didn't change"),
            ),
            TraceStep::Renamed { from, to } => (
                TraceKind::DocumentRenamed,
                format!("Renamed {from} to {to}"),
            ),
            TraceStep::Removed { name } => (TraceKind::DocumentRemoved, format!("Removed {name}")),
            TraceStep::Skipped { name, error } => (
                TraceKind::DocumentSkipped,
                format!("Skipped {name}: {error}"),
            ),
            TraceStep::Finished { documents } => (
                TraceKind::Finished,
                format!("Finished. The item has {}", counted(documents, "document")),
            ),
            TraceStep::Failed { reason, message } => {
                (TraceKind::Failed(reason), message.to_owned())
            }
            TraceStep::Interrupted { total: 0, .. } => {
                (TraceKind::Interrupted, "Stopped by you".into())
            }
            TraceStep::Interrupted { done, total } => (
                TraceKind::Interrupted,
                format!(
                    "Stopped by you after {done} of {}",
                    counted(total, "document")
                ),
            ),
            TraceStep::QuerySent { text } => {
                (TraceKind::QuerySent, format!("Sent “{}”", quote(text)))
            }
            TraceStep::QueryAnalyzed => (TraceKind::QueryAnalyzed, "Analyzed the query".into()),
            TraceStep::Compared => (TraceKind::Compared, "Compared it with all documents".into()),
            TraceStep::Selected { documents } => (
                TraceKind::Selected,
                format!("Found {}", counted(documents, "document")),
            ),
            TraceStep::SearchFailed { error } => {
                (TraceKind::SearchFailed, format!("Failed: {error}"))
            }
            TraceStep::Cancelled => (TraceKind::Cancelled, "Cancelled by you".into()),
        };
        let took = took.and_then(|took| Duration::try_from(took).ok());
        let message = match took {
            Some(took) => format!("{message} ({})", describe_duration(took)),
            None => message,
        };
        Self {
            action,
            kind,
            message,
            created_at,
        }
    }
}

const MILLIS_PER_SECOND: u128 = 1_000;
const SECONDS_PER_MINUTE: u64 = 60;

/// Such as "250 ms", "4.2 s" or "3 min 5 s".
pub fn describe_duration(duration: Duration) -> String {
    let millis = duration.as_millis();
    if millis < MILLIS_PER_SECOND {
        return format!("{millis} ms");
    }
    let seconds = duration.as_secs();
    if seconds < SECONDS_PER_MINUTE {
        return format!("{:.1} s", duration.as_secs_f64());
    }
    let (minutes, seconds) = (seconds / SECONDS_PER_MINUTE, seconds % SECONDS_PER_MINUTE);
    format!("{minutes} min {seconds} s")
}

/// All known steps of one job, in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trace {
    pub events: Vec<TraceEvent>,
}

impl Trace {
    /// How the job went. It's `running` if this app is still doing it.
    pub fn outcome(&self, running: bool) -> Outcome {
        let last = self.events.last().and_then(|event| event.kind.outcome());
        match last {
            Some(outcome) => outcome,
            None if running => Outcome::Running,
            None => Outcome::Unfinished,
        }
    }

    /// How long it took from the first known step to the last one. It isn't
    /// known if the clock of the computer went back in between, as the times of
    /// the steps can't be trusted then.
    pub fn elapsed(&self) -> Option<Duration> {
        let first = self.events.first()?;
        let last = self.events.last()?;
        Duration::try_from(last.created_at.duration_since(first.created_at)).ok()
    }
}

#[cfg(test)]
impl TraceEvent {
    /// For tests where it doesn't matter what happened.
    pub fn example(action: ActionId) -> Self {
        Self::from_step(
            TraceStep::QueryAnalyzed,
            action,
            Timestamp::UNIX_EPOCH,
            None,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACTION: ActionId = ActionId(3);

    fn event(step: TraceStep, seconds: i64) -> TraceEvent {
        let at = Timestamp::from_second(seconds).unwrap();
        TraceEvent::from_step(step, ACTION, at, None)
    }

    #[test]
    fn messages_tell_what_happened_and_how_long_it_took() {
        let registered = TraceEvent::from_step(
            TraceStep::Registered {
                name: "notes.md",
                chunks: 1,
            },
            ACTION,
            Timestamp::UNIX_EPOCH,
            Some(SignedDuration::from_millis(1_250)),
        );
        assert_eq!(registered.kind, TraceKind::DocumentRegistered);
        assert_eq!(registered.action, ACTION);
        assert_eq!(
            registered.message,
            "Registered notes.md with 1 chunk (1.2 s)"
        );

        let scanned = |to_update, to_rename| {
            let step = TraceStep::Scanned {
                to_register: 2,
                to_update,
                to_rename,
                to_remove: 1,
            };
            event(step, 0).message
        };
        assert_eq!(
            scanned(0, 0),
            "Scanned: 2 documents to register and 1 document to remove"
        );
        assert_eq!(
            scanned(3, 1),
            "Scanned: 2 documents to register, 3 documents to update, \
             1 document to rename and 1 document to remove"
        );

        let updated = |chunks| {
            let step = TraceStep::Updated {
                name: "a.md",
                chunks,
            };
            event(step, 0)
        };
        assert_eq!(updated(Some(2)).message, "Updated a.md with 2 chunks");
        assert_eq!(updated(Some(2)).kind, TraceKind::DocumentUpdated);
        assert_eq!(
            updated(None).message,
            "Kept the chunks of a.md, as its text didn't change"
        );
        let renamed = event(TraceStep::Renamed { from: "a", to: "b" }, 0);
        assert_eq!(
            (renamed.kind, renamed.message.as_str()),
            (TraceKind::DocumentRenamed, "Renamed a to b")
        );

        let sent = event(TraceStep::QuerySent { text: "a\n b" }, 0);
        assert_eq!(sent.message, "Sent “a b”");
    }

    #[test]
    fn failures_keep_their_reason_and_message() {
        let failed = event(
            TraceStep::Failed {
                reason: FailureReason::Embedder,
                message: "Couldn't embed notes.md",
            },
            0,
        );
        assert_eq!(failed.kind, TraceKind::Failed(FailureReason::Embedder));
        assert_eq!(failed.message, "Couldn't embed notes.md");
        assert!(failed.kind.is_problem());
    }

    #[test]
    fn a_clock_that_went_back_gives_no_durations() {
        let step = |took| {
            let at = Timestamp::UNIX_EPOCH;
            TraceEvent::from_step(TraceStep::Compared, ACTION, at, Some(took))
        };
        let back = SignedDuration::from_millis(-4_200);
        assert_eq!(step(back).message, "Compared it with all documents");
        // The same step going forward tells how long it took.
        let forward = SignedDuration::from_millis(4_200);
        assert_eq!(
            step(forward).message,
            "Compared it with all documents (4.2 s)"
        );
        // A step that took no time is not a step that went back.
        let none = SignedDuration::ZERO;
        assert_eq!(step(none).message, "Compared it with all documents (0 ms)");

        let trace = Trace {
            events: vec![
                event(TraceStep::Started { title: "Notes" }, 10),
                event(TraceStep::Cancelled, 4),
            ],
        };
        assert_eq!(trace.elapsed(), None);
    }

    #[test]
    fn durations_are_short() {
        let describe = |millis| describe_duration(Duration::from_millis(millis));
        assert_eq!(describe(250), "250 ms");
        assert_eq!(describe(4_249), "4.2 s");
        assert_eq!(describe(185_000), "3 min 5 s");
    }

    #[test]
    fn the_last_step_tells_how_the_job_went() {
        let started = event(TraceStep::Started { title: "Notes" }, 0);
        let running = Trace {
            events: vec![started.clone()],
        };
        assert_eq!(running.outcome(true), Outcome::Running);
        assert_eq!(running.outcome(false), Outcome::Unfinished);

        let ends = [
            (TraceStep::Finished { documents: 2 }, Outcome::Succeeded),
            (TraceStep::Selected { documents: 0 }, Outcome::Succeeded),
            (
                TraceStep::Failed {
                    reason: FailureReason::Store,
                    message: "",
                },
                Outcome::Failed,
            ),
            (TraceStep::SearchFailed { error: "" }, Outcome::Failed),
            (
                TraceStep::Interrupted { done: 1, total: 2 },
                Outcome::Stopped,
            ),
            (TraceStep::Cancelled, Outcome::Stopped),
        ];
        for (step, outcome) in ends {
            let trace = Trace {
                events: vec![started.clone(), event(step, 5)],
            };
            assert_eq!(trace.outcome(true), outcome);
            assert_eq!(trace.elapsed(), Some(Duration::from_secs(5)));
        }
    }

    #[test]
    fn empty_traces_have_no_duration() {
        assert_eq!(Trace::default().elapsed(), None);
        assert_eq!(Trace::default().outcome(false), Outcome::Unfinished);
    }
}
