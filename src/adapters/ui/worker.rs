//! Runs document processing independently of any open window, so closing the
//! window keeps active jobs going and lets the tray show progress or stop them.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use gpui::{App, Context, Entity, EventEmitter, Task};

use crate::application::{Catalog, Step};

/// Saving documents blocks the window, so this is how long to do that at once,
/// and how long to leave for everything else in between.
const PROCESSING_SLICE: Duration = Duration::from_millis(8);
const PROCESSING_PAUSE: Duration = Duration::from_millis(4);

/// Events emitted by [`Processor`] for any open view that wants to react.
pub enum ProcessorEvent {
    Error(String),
    /// Items that finished or were interrupted and should be scanned again.
    Rescan(Vec<String>),
}

/// Coordinates background processing jobs for a shared [`Catalog`].
pub struct Processor {
    catalog: Entity<Catalog>,
    /// Active processing tasks by item path. Dropping a task stops it between
    /// steps, and `generation` ensures any in-flight embedding result is ignored.
    tasks: HashMap<String, (u64, Task<()>)>,
    next_generation: u64,
    /// Last processing error, kept so a reopened window can still display it.
    last_error: Option<String>,
}

impl EventEmitter<ProcessorEvent> for Processor {}

impl Processor {
    pub fn new(catalog: Entity<Catalog>) -> Self {
        Self {
            catalog,
            tasks: HashMap::new(),
            next_generation: 0,
            last_error: None,
        }
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn clear_error(&mut self) {
        self.last_error = None;
    }

    /// Removes deleted documents of the item at `path`, and embeds and registers
    /// new ones one by one. Then enables it, unless some couldn't be read.
    pub fn process(&mut self, path: String, cx: &mut Context<Self>) {
        let started = self.catalog.update(cx, |catalog, cx| {
            cx.notify();
            catalog.start_processing(&path)
        });
        if let Err(error) = started {
            self.record_error(error, cx);
            return;
        }
        self.last_error = None;

        self.next_generation = self.next_generation.wrapping_add(1);
        let generation = self.next_generation;
        let scan_path = path.clone();
        let scan = self.catalog.read(cx).scan_job(&scan_path);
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
                match planned {
                    Ok(()) => true,
                    Err(error) => {
                        this.record_error(error, cx);
                        false
                    }
                }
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
                            match finished {
                                Ok(()) => true,
                                Err(error) => {
                                    this.record_error(error, cx);
                                    false
                                }
                            }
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

    /// Stops all active processing jobs immediately, unlocking their items
    /// while keeping every document already saved.
    pub fn interrupt_all(&mut self, cx: &mut Context<Self>) {
        // Dropping the tasks cancels them at their next await point.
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
        match result {
            Ok(step) => Some(step),
            Err(error) => {
                self.record_error(error, cx);
                None
            }
        }
    }

    fn record_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.last_error = Some(error.clone());
        cx.emit(ProcessorEvent::Error(error));
    }
}

/// Convenience helper for calling [`Processor::interrupt_all`] from outside a view.
pub fn interrupt_all(processor: &Entity<Processor>, cx: &mut App) {
    processor.update(cx, Processor::interrupt_all);
}
