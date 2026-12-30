//! Background worker: engine checks, format lookup, serial queue and shutdown.
//!
//! The frame loop only sends [`Command`]s and reads [`Event`]s. Verification and
//! lookup run on short-lived threads, the queue is ticked here so publishing a
//! finished file never blocks a frame, and shutdown waits for the engine to
//! exit before the window is allowed to close.

use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, Ordering},
    sync::{
        Arc,
        mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

use twitch_dlp_ui::{
    AudioPolicy, Downloader, Engine, Format, Job, JobId, JobState, Link, LinkKind, Problem,
    ProblemKind, Progress, Queue, Request, Transfer,
};

use super::controller::Transport;

/// How often the queue is advanced while a download is running.
const ACTIVE_TICK: Duration = Duration::from_millis(25);
/// How often it is advanced while it only holds waiting or finished work.
const IDLE_TICK: Duration = Duration::from_millis(150);
/// How long a confirmed close waits for the engine to stop on its own.
const STOP_GRACE: Duration = Duration::from_secs(10);

/// Everything the window asks the worker to do.
pub enum Command {
    Verify {
        engine: Engine,
        startup_fallback: bool,
    },
    /// The window verified a different engine; the queue adopts it for new jobs.
    Adopt {
        engine: Engine,
    },
    Lookup {
        generation: u64,
        link: Link,
        engine: Engine,
    },
    LookupLiveQualities {
        generation: u64,
        link: Link,
        engine: Engine,
    },
    CancelLiveQualities,
    Enqueue {
        request: Request,
    },
    ResumeRequest {
        request: Request,
        staging: String,
    },
    Pause(JobId),
    Resume(JobId),
    Cancel(JobId),
    Retry(JobId),
    Repair(JobId),
    Discard(JobId),
    /// Forget terminal records without touching their files.
    ClearTerminal,
    Shutdown,
}

/// Startup-only result of attempting to recover from a mise shim mismatch.
pub enum Recovery {
    Recovered { engine: Engine, node: String },
    Blocked,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Metadata {
    pub title: Option<String>,
    pub streamer: Option<String>,
    pub date: Option<String>,
    pub duration: Option<u32>,
}

impl Metadata {
    fn lookup(engine: &Engine, link: &Link, stop: &AtomicBool) -> Option<Self> {
        let [title, streamer, date, duration] = engine.metadata_fields_until_cancelled(link, stop)?;
        let metadata = Self {
            title: (!title.is_empty()).then_some(title),
            streamer: (!streamer.is_empty()).then_some(streamer),
            date: (!date.is_empty()).then_some(date),
            duration: duration.parse().ok().filter(|seconds| *seconds > 0),
        };
        (metadata != Self::default()).then_some(metadata)
    }
}

/// Everything the worker reports back to the window.
pub enum Event {
    /// Acknowledges one accepted enqueue; snapshots are not acknowledgments.
    Enqueued,
    Resumed,
    Verified {
        version: Result<String, Problem>,
        vod: Result<(), Problem>,
        recovery: Option<Recovery>,
    },
    Metadata {
        generation: u64,
        metadata: Metadata,
    },
    Formats {
        generation: u64,
        result: Result<Vec<Format>, Problem>,
    },
    LiveQualities {
        generation: u64,
        result: Result<Vec<String>, Problem>,
    },
    Jobs {
        jobs: Vec<JobView>,
        active: Option<JobId>,
    },
    Transfer {
        id: JobId,
        transfer: Transfer,
    },
    EnqueueRejected {
        problem: Problem,
    },
    CommandFailed {
        problem: Problem,
    },
    Closed,
}

/// One queue row as the window needs to draw it.
#[derive(Clone, Debug)]
pub struct JobView {
    pub id: JobId,
    pub link: String,
    pub destination: String,
    pub rate: Option<u32>,
    pub live_minutes: Option<u32>,
    pub downloader: Downloader,
    pub audio_policy: AudioPolicy,
    pub keep_fragments: bool,
    pub staging_name: Option<String>,
    pub filename: Option<String>,
    pub wait_minutes: Option<u32>,
    pub retrying: bool,
    pub kind: LinkKind,
    pub format: Option<String>,
    pub section: Option<(u32, u32)>,
    pub state: JobState,
    pub progress: Progress,
    pub resumable: bool,
    pub can_retry: bool,
}

impl JobView {
    pub fn of(job: &Job) -> Self {
        let request = job.request();
        Self {
            id: job.id(),
            link: request.link().as_str().to_owned(),
            destination: request.destination().to_string_lossy().into_owned(),
            rate: request.rate_limit(),
            live_minutes: request.live_from_now(),
            downloader: request.downloader(),
            audio_policy: request.audio_policy(),
            keep_fragments: request.keep_fragments(),
            staging_name: job.staging().and_then(|p| p.file_name()).and_then(|name| name.to_str()).map(str::to_owned),
            filename: request.filename().map(str::to_owned),
            wait_minutes: request.wait_minutes(),
            retrying: job.retrying(),
            kind: request.link().kind(),
            format: request.format().map(str::to_owned),
            section: request
                .section()
                .map(|section| (section.start_seconds(), section.end_seconds())),
            state: job.state().clone(),
            progress: job.progress(),
            resumable: job.resumable(),
            can_retry: job.can_retry(),
        }
    }
}

/// Channel-backed worker. Dropping it asks the worker to stop and waits for it.
pub struct Service {
    commands: Sender<Command>,
    events: Receiver<Event>,
    worker: Option<thread::JoinHandle<()>>,
    closed: bool,
}

impl Service {
    /// Starts the worker. `wake` is called whenever an event is queued, so the
    /// window repaints instead of polling on a timer.
    pub fn spawn(engine: Engine, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let wake = Arc::new(wake);
        let worker = thread::Builder::new()
            .name("twitch-dlp-ui".to_owned())
            .spawn(move || run(engine, command_rx, event_tx, wake))
            .ok();
        Self {
            commands: command_tx,
            events: event_rx,
            worker,
            closed: false,
        }
    }
}

impl Transport for Service {
    fn send(&mut self, command: Command) {
        let _ = self.commands.send(command);
    }

    fn drain(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        loop {
            match self.events.try_recv() {
                Ok(event) => {
                    if matches!(event, Event::Closed) {
                        self.closed = true;
                    }
                    events.push(event);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // A worker that ended without reporting back must not leave
                    // a window that can never be closed.
                    if !self.closed {
                        self.closed = true;
                        events.push(Event::Closed);
                    }
                    break;
                }
            }
        }
        events
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if !self.closed {
            let _ = self.commands.send(Command::Shutdown);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct LiveQualityLookup {
    generation: u64,
    link: Link,
    engine: Engine,
}

struct LiveQualityProbe {
    stop: Arc<AtomicBool>,
    task: thread::JoinHandle<()>,
}

struct Worker {
    engine: Engine,
    queue: Option<Queue>,
    events: Sender<Event>,
    wake: Arc<dyn Fn() + Send + Sync>,
    /// Last published `(job count, rough state)`, so a snapshot only travels
    /// when something actually changed.
    published: (usize, u64),
    transfers: HashMap<JobId, Transfer>,
    stop_probes: Arc<AtomicBool>,
    live_quality_probe: Option<LiveQualityProbe>,
    pending_live_quality: Option<LiveQualityLookup>,
    probes: Vec<thread::JoinHandle<()>>,
}

fn run(
    engine: Engine,
    commands: Receiver<Command>,
    events: Sender<Event>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let mut worker = Worker {
        engine,
        queue: None,
        events,
        wake,
        published: (0, 0),
        transfers: HashMap::new(),
        stop_probes: Arc::new(AtomicBool::new(false)),
        live_quality_probe: None,
        pending_live_quality: None,
        probes: Vec::new(),
    };
    loop {
        worker.probes.retain(|probe| !probe.is_finished());
        worker.advance_live_quality_lookup();
        let wait = if worker.running() || worker.pending_live_quality.is_some() {
            ACTIVE_TICK
        } else {
            IDLE_TICK
        };
        match commands.recv_timeout(wait) {
            Ok(Command::Verify {
                engine,
                startup_fallback,
            }) => {
                worker.verify(engine, startup_fallback);
            }
            Ok(Command::Adopt { engine }) => worker.adopt(engine),
            Ok(Command::Lookup {
                generation,
                link,
                engine,
            }) => worker.lookup(generation, link, engine),
            Ok(Command::LookupLiveQualities { generation, link, engine }) => {
                worker.cancel_live_qualities();
                worker.pending_live_quality = Some(LiveQualityLookup { generation, link, engine });
            }
            Ok(Command::CancelLiveQualities) => worker.cancel_live_qualities(),
            Ok(Command::Enqueue { request }) => worker.enqueue(request),
            Ok(Command::ResumeRequest { request, staging }) => worker.resume(request, staging),
            Ok(Command::Pause(id)) => worker.set_paused(id, true),
            Ok(Command::Resume(id)) => worker.set_paused(id, false),
            Ok(Command::Cancel(id)) => worker.cancel(id),
            Ok(Command::Retry(id)) => worker.retry(id),
            Ok(Command::Repair(id)) => worker.repair(id),
            Ok(Command::Discard(id)) => worker.discard(id),
            Ok(Command::ClearTerminal) => worker.clear_terminal(),
            Ok(Command::Shutdown) => {
                worker.shutdown();
                return;
            }
            Err(RecvTimeoutError::Timeout) => worker.tick(),
            Err(RecvTimeoutError::Disconnected) => {
                worker.shutdown();
                return;
            }
        }
    }
}

impl Worker {
    fn running(&self) -> bool {
        self.queue
            .as_ref()
            .is_some_and(|queue| queue.active().is_some())
    }

    fn send(&self, event: Event) {
        if self.events.send(event).is_ok() {
            (self.wake)();
        }
    }

    /// The executable is checked on its own thread, so the queue keeps ticking.
    fn verify(&mut self, mut engine: Engine, startup_fallback: bool) {
        let events = self.events.clone();
        let wake = Arc::clone(&self.wake);
        let stop = Arc::clone(&self.stop_probes);
        self.probes.push(thread::spawn(move || {
            let (version, recovery) = if startup_fallback {
                match engine.verify_startup_until_cancelled(&stop) {
                    Ok((version, node)) => (
                        Ok(version),
                        node.map(|node| Recovery::Recovered {
                            engine: engine.clone(),
                            node,
                        }),
                    ),
                    Err((problem, blocked)) => (Err(problem), blocked.then_some(Recovery::Blocked)),
                }
            } else {
                (engine.verify_until_cancelled(&stop), None)
            };
            let vod = match version {
                Ok(_) => engine.verify_vod_support_until_cancelled(&stop),
                Err(_) => Ok(()),
            };
            if !stop.load(Ordering::Acquire)
                && events
                    .send(Event::Verified {
                        version,
                        vod,
                        recovery,
                    })
                    .is_ok()
            {
                wake();
            }
        }));
    }

    /// A link is listed on its own thread; the window stays responsive and the
    /// generation tells it whether the answer still belongs to the field.
    fn lookup(&mut self, generation: u64, link: Link, engine: Engine) {
        // Test services use fake executables and must never contact Twitch.
        if !cfg!(test) {
            self.lookup_metadata(generation, link.clone(), engine.clone());
        }
        let events = self.events.clone();
        let wake = Arc::clone(&self.wake);
        let stop = Arc::clone(&self.stop_probes);
        self.probes.push(thread::spawn(move || {
            let result = engine.formats_until_cancelled(&link, &stop);
            if !stop.load(Ordering::Acquire)
                && events.send(Event::Formats { generation, result }).is_ok()
            {
                wake();
            }
        }));
    }

    fn advance_live_quality_lookup(&mut self) {
        if let Some(probe) = &self.live_quality_probe {
            // Cancellation only requests a stop. Keep the slot occupied until
            // the probe has reaped Streamlink and finished, without joining here.
            if !probe.task.is_finished() {
                return;
            }
            self.live_quality_probe = None;
        }
        let Some(LiveQualityLookup { generation, link, engine }) = self.pending_live_quality.take() else {
            return;
        };
        let events = self.events.clone();
        let wake = Arc::clone(&self.wake);
        let stop = Arc::new(AtomicBool::new(false));
        let task_stop = Arc::clone(&stop);
        let task = thread::spawn(move || {
            let result = twitch_dlp_ui::streamlink_qualities(&engine, &link, &task_stop);
            if !task_stop.load(Ordering::Acquire)
                && events.send(Event::LiveQualities { generation, result }).is_ok()
            {
                wake();
            }
        });
        self.live_quality_probe = Some(LiveQualityProbe { stop, task });
    }

    fn cancel_live_qualities(&mut self) {
        self.pending_live_quality = None;
        if let Some(probe) = &self.live_quality_probe {
            probe.stop.store(true, Ordering::Release);
        }
    }

    fn lookup_metadata(&mut self, generation: u64, link: Link, engine: Engine) {
        let events = self.events.clone();
        let wake = Arc::clone(&self.wake);
        let stop = Arc::clone(&self.stop_probes);
        if let Ok(probe) = thread::Builder::new().spawn(move || {
            if let Some(metadata) = Metadata::lookup(&engine, &link, &stop)
                && !stop.load(Ordering::Acquire)
                && events.send(Event::Metadata { generation, metadata }).is_ok()
            {
                wake();
            }
        }) {
            self.probes.push(probe);
        }
    }

    /// Adopts a verified engine for future downloads. Work already queued or
    /// running keeps the engine it started with.
    fn adopt(&mut self, engine: Engine) {
        self.engine = engine.clone();
        if let Some(queue) = self.queue.as_mut() {
            queue.set_engine(engine);
        }
    }

    fn enqueue(&mut self, request: Request) {
        let engine = self.engine.clone();
        let outcome = self
            .queue
            .get_or_insert_with(|| Queue::new(engine))
            .enqueue(request);
        match outcome {
            Ok(_) => {
                self.publish();
                self.send(Event::Enqueued);
            }
            Err(problem) => self.send(Event::EnqueueRejected { problem }),
        }
    }

    fn resume(&mut self, request: Request, staging: String) {
        let engine = self.engine.clone();
        let queue = self.queue.get_or_insert_with(|| Queue::new(engine));
        match queue.enqueue_resuming(request.clone(), &staging) {
            Ok(_) => {
                self.publish();
                self.send(Event::Resumed);
            }
            Err(_) => self.enqueue(request),
        }
    }

    fn set_paused(&mut self, id: JobId, paused: bool) {
        let Some(queue) = self.queue.as_mut() else {
            return;
        };
        let changed = if paused { queue.pause(id) } else { queue.resume(id) };
        if changed {
            self.publish();
        } else if queue.active() == Some(id) {
            self.send(Event::CommandFailed {
                problem: Problem {
                    kind: ProblemKind::Download,
                    detail: "Could not change the pause state of the download.".to_owned(),
                },
            });
        }
    }

    fn cancel(&mut self, id: JobId) {
        let changed = self.queue.as_mut().is_some_and(|queue| queue.cancel(id));
        if changed {
            self.publish();
        }
    }

    fn retry(&mut self, id: JobId) {
        let changed = self.queue.as_mut().is_some_and(|queue| queue.retry(id));
        if changed {
            self.publish();
        }
    }

    fn repair(&mut self, id: JobId) {
        let changed = self.queue.as_mut().is_some_and(|queue| queue.repair(id));
        if changed {
            self.publish();
        } else {
            self.send(Event::CommandFailed { problem: twitch_dlp_ui::Problem { kind: twitch_dlp_ui::ProblemKind::Download, detail: "No verified fragments are available to repair.".into() } });
        }
    }

    fn discard(&mut self, id: JobId) {
        let Some(queue) = self.queue.as_mut() else {
            return;
        };
        let outcome = queue.discard(id);
        match outcome {
            Ok(()) => self.publish(),
            Err(error) => self.send(Event::CommandFailed {
                problem: Problem {
                    kind: ProblemKind::Download,
                    detail: format!("Could not discard partial files: {error}"),
                },
            }),
        }
    }

    fn clear_terminal(&mut self) {
        if let Some(queue) = self.queue.as_mut() {
            queue.clear_terminal();
            self.transfers.retain(|id, _| queue.job(*id).is_some());
            self.publish();
        }
    }

    fn tick(&mut self) {
        let Some(queue) = self.queue.as_mut() else {
            return;
        };
        queue.tick();
        self.publish();
    }

    fn signature(&self) -> (usize, u64) {
        let Some(queue) = &self.queue else {
            return (0, 0);
        };
        let mut state = 0u64;
        for job in queue.jobs() {
            let label = match job.state() {
                JobState::Queued => 1,
                JobState::Running => 2,
                JobState::Finished { .. } => 3,
                JobState::Failed { .. } => 4,
                JobState::Cancelled => 5,
                JobState::Discarded => 6,
                JobState::Paused => 7,
            };
            let percent = job.progress().percent().map_or(255, u64::from);
            state = state.wrapping_mul(31).wrapping_add(label * 1000 + percent);
        }
        (queue.len(), state)
    }

    fn publish(&mut self) {
        let signature = self.signature();
        let Some(queue) = &self.queue else {
            return;
        };
        if signature != self.published {
            self.published = signature;
            let jobs = queue.jobs().map(JobView::of).collect();
            let active = queue.active();
            self.send(Event::Jobs { jobs, active });
        }
        // Byte counts may change while the whole percentage stays unchanged.
        for job in queue.jobs() {
            let id = job.id();
            let transfer = job.transfer();
            let previous = self.transfers.entry(id).or_default();
            if *previous != transfer {
                *previous = transfer;
                self.send(Event::Transfer { id, transfer });
            }
        }
    }

    /// Stops the active engine and waits for it, so no child outlives the
    /// window. Partial files stay; pending work is forgotten.
    fn stop_and_join_probes(&mut self) {
        self.cancel_live_qualities();
        self.stop_probes.store(true, Ordering::Release);
        if let Some(probe) = self.live_quality_probe.take() {
            let _ = probe.task.join();
        }
        for probe in self.probes.drain(..) {
            let _ = probe.join();
        }
    }

    fn shutdown(&mut self) {
        self.stop_and_join_probes();
        if let Some(queue) = self.queue.as_mut() {
            queue.shutdown();
            let deadline = Instant::now() + STOP_GRACE;
            while queue.active().is_some() && Instant::now() < deadline {
                queue.tick();
                if queue.active().is_some() {
                    thread::sleep(Duration::from_millis(20));
                }
            }
        }
        self.publish();
        // Dropping the queue signals anything still alive as a last resort.
        self.queue = None;
        self.send(Event::Closed);
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop_and_join_probes();
    }
}
