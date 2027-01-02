//! Runs document processing independently of any open window, so closing the
//! window keeps active jobs going and lets the tray show progress or stop them.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use gpui::{Context, Entity, EventEmitter, Task};

use crate::application::{Catalog, Step};

/// Saving documents blocks the window, so this is how long to do that at once,
/// and how long to leave for everything else in between.
const PROCESSING_SLICE: Duration = Duration::from_millis(8);
const PROCESSING_PAUSE: Duration = Duration::from_millis(4);

/// Events emitted by [`Processor`] for any open view that wants to react. No
/// view may be open, so what they tell is also kept in the [`Processor`].
pub enum ProcessorEvent {
    /// Items that finished or were interrupted and should be scanned again.
    Rescan(Vec<String>),
}

/// Coordinates background processing jobs for a shared [`Catalog`].
pub struct Processor {
    catalog: Entity<Catalog>,
    /// Active processing tasks by item path. Dropping a task stops it at its
    /// next step, and `generation` makes sure a result that arrives later is
    /// ignored.
    tasks: HashMap<String, (u64, Task<()>)>,
    next_generation: u64,
    /// Errors the user hasn't dismissed yet, oldest first. They're kept while
    /// no window is open, so that a reopened one still shows them.
    errors: Vec<String>,
}

impl EventEmitter<ProcessorEvent> for Processor {}

impl Processor {
    pub fn new(catalog: Entity<Catalog>) -> Self {
        Self {
            catalog,
            tasks: HashMap::new(),
            next_generation: 0,
            errors: Vec::new(),
        }
    }

    pub fn errors(&self) -> &[String] {
        &self.errors
    }

    pub fn dismiss_errors(&mut self, cx: &mut Context<Self>) {
        if !self.errors.is_empty() {
            self.errors.clear();
            cx.notify();
        }
    }

    /// Removes deleted documents of the item at `path`, and embeds and registers
    /// new ones one by one. Then enables it, unless some couldn't be read.
    pub fn process(&mut self, path: String, cx: &mut Context<Self>) {
        let started = self.catalog.update(cx, |catalog, cx| {
            cx.notify();
            catalog.start_processing(&path)
        });
        if self.ok_or_record(started, cx).is_none() {
            return;
        }

        self.next_generation = self.next_generation.wrapping_add(1);
        let generation = self.next_generation;
        let scan = self
            .catalog
            .update(cx, |catalog, _| catalog.scan_job(&path));
        let scan = cx.background_executor().spawn(async move { scan() });

        let task_path = path.clone();
        let task = cx.spawn(async move |this, cx| {
            let scan = scan.await;
            let planned = this.update(cx, |this, cx| {
                if !this.is_current(&task_path, generation) {
                    return false;
                }
                let planned = this.catalog.update(cx, |catalog, cx| {
                    cx.notify();
                    catalog.plan_processing(&task_path, scan)
                });
                this.ok_or_record(planned, cx).is_some()
            });
            if !planned.unwrap_or(false) {
                this.update(cx, |this, _| {
                    if this.is_current(&task_path, generation) {
                        this.tasks.remove(&task_path);
                    }
                })
                .ok();
                return;
            }

            while let Ok(Some(step)) = this.update(cx, |this, cx| {
                this.process_slice(&task_path, generation, cx)
            }) {
                match step {
                    Step::Embed(job) => {
                        // This mostly waits for the network, so it shouldn't
                        // take up the threads that scans need.
                        let document = smol::unblock(job).await;
                        let finished = this.update(cx, |this, cx| {
                            if !this.is_current(&task_path, generation) {
                                return false;
                            }
                            let finished = this.catalog.update(cx, |catalog, cx| {
                                cx.notify();
                                catalog.finish_document(&task_path, document)
                            });
                            this.ok_or_record(finished, cx).is_some()
                        });
                        if !finished.unwrap_or(false) {
                            break;
                        }
                    }
                    Step::Continue => {}
                    Step::Done => break,
                }
                cx.background_executor().timer(PROCESSING_PAUSE).await;
            }

            // Files may have changed since the scan at the start.
            this.update(cx, |this, cx| {
                if this.is_current(&task_path, generation) {
                    this.tasks.remove(&task_path);
                    cx.emit(ProcessorEvent::Rescan(vec![task_path]));
                }
            })
            .ok();
        });

        self.tasks.insert(path, (generation, task));
    }

    /// Stops all processing jobs at their next step, unlocking their items
    /// while keeping every document already saved. A document that is being
    /// embedded right now is still sent, but its result is dropped.
    pub fn interrupt_all(&mut self, cx: &mut Context<Self>) {
        self.tasks.clear();
        let interrupted = self.catalog.update(cx, |catalog, cx| {
            let paths = catalog.interrupt_processing();
            if !paths.is_empty() {
                cx.notify();
            }
            paths
        });
        if !interrupted.is_empty() {
            cx.emit(ProcessorEvent::Rescan(interrupted));
        }
    }

    fn is_current(&self, path: &str, generation: u64) -> bool {
        self.tasks
            .get(path)
            .is_some_and(|(current, _)| *current == generation)
    }

    fn process_slice(
        &mut self,
        path: &str,
        generation: u64,
        cx: &mut Context<Self>,
    ) -> Option<Step> {
        if !self.is_current(path, generation) {
            return None;
        }
        let start = Instant::now();
        let result = self.catalog.update(cx, |catalog, cx| {
            cx.notify();
            loop {
                match catalog.process_next(path) {
                    Ok(Step::Continue) if start.elapsed() < PROCESSING_SLICE => {}
                    result => return result,
                }
            }
        });
        self.ok_or_record(result, cx)
    }

    /// Keeps the error of a failed `result` for the user, and logs it, as the
    /// window may be closed.
    fn ok_or_record<T>(&mut self, result: Result<T, String>, cx: &mut Context<Self>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                eprintln!("{error}");
                self.errors.push(error);
                cx.notify();
                None
            }
        }
    }
}
