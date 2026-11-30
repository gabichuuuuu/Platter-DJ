//! The broadcast on the control side: the worker that connects to the server, then empties the
//! queue the processor fills with the master, codes it and sends it.
//!
//! Behaviour note: `docs/behavior/broadcasting.md`; design:
//! `docs/decisions/0047-broadcast-connection.md`. The connection, the coding and the writes run
//! on a thread of their own, so a slow server never holds up the audio thread or the interface.
//! As with the mix recorder, one worker runs per broadcast and hands the queue back when it
//! returns. The processor sends the master only once the server has taken the stream, so the
//! wait for the server leaves nothing stale in the queue.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use platter_broadcast::{BITRATES, Broadcast, BroadcastError, Server, SourceError};
use platter_core::SampleRate;
use rtrb::{Consumer, Producer};

use crate::control::{EngineError, Event};
use crate::rt::{Recorded, RtCommand, Shared};

/// How long the connection to each address of the server, its reply and each write may take.
pub const BROADCAST_TIMEOUT: Duration = Duration::from_secs(10);
/// The bitrate of a new setting.
pub const DEFAULT_KBPS: u32 = 128;
/// How long the worker waits, after a stop, for the processor to mark the end.
const END_WAIT: Duration = Duration::from_secs(2);
/// How often the worker looks at the queue when nothing else wakes it.
const POLL: Duration = Duration::from_millis(10);
/// Frames taken from the queue and coded at once.
const BATCH: usize = 4096;

/// Where the stream goes and how it is coded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BroadcastSettings {
    pub server: Server,
    /// Kilobits per second, one of [`BITRATES`].
    pub kbps: u32,
}

impl Default for BroadcastSettings {
    fn default() -> Self {
        Self {
            server: Server::default(),
            kbps: DEFAULT_KBPS,
        }
    }
}

/// Where a broadcast stands, for the Broadcast key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BroadcastState {
    #[default]
    Off,
    /// Waiting for the server to take the stream.
    Connecting,
    /// The mix goes up to the server.
    OnAir,
}

/// What the interface shows of the broadcast. It holds nothing of the password.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BroadcastSnapshot {
    pub state: BroadcastState,
    /// Length of the broadcast on air or, after a stop, of the last one.
    pub seconds: f64,
    /// Frames of that broadcast the connection could not take in time.
    pub dropped_frames: u64,
    /// Bytes of the stream sent to the server.
    pub bytes_sent: u64,
    /// Why the last broadcast could not start or stopped by itself, until the next one starts.
    pub failure: Option<String>,
}

/// What a worker tells the control side.
enum Report {
    /// The server took the stream.
    Connected,
    Failed(String),
}

struct Worker {
    stop: Sender<()>,
    reports: Receiver<Report>,
    /// The thread gives the queue back when it ends; `None` if it never got it.
    handle: JoinHandle<Option<Consumer<Recorded>>>,
}

/// The state of the broadcast the engine keeps.
pub(crate) struct Broadcaster {
    /// The queue, while no worker holds it.
    queue: Option<Consumer<Recorded>>,
    worker: Option<Worker>,
    pub(crate) settings: Option<BroadcastSettings>,
    /// The number of the last broadcast started.
    number: u32,
    state: BroadcastState,
    /// The processor is to start sending the master; the command waits for room.
    tap_wanted: bool,
    /// A worker failed and the stop could not be sent yet.
    stop_wanted: bool,
    sent: Arc<AtomicU64>,
    failure: Option<String>,
    /// The broadcast started last has gone on air: until then the length and the drops the
    /// processor counts are those of the one before.
    aired: bool,
}

impl Broadcaster {
    pub(crate) fn new(queue: Option<Consumer<Recorded>>) -> Self {
        Self {
            queue,
            worker: None,
            settings: None,
            number: 0,
            state: BroadcastState::Off,
            tap_wanted: false,
            stop_wanted: false,
            sent: Arc::new(AtomicU64::new(0)),
            failure: None,
            aired: false,
        }
    }

    pub(crate) fn toggle(
        &mut self,
        rate: SampleRate,
        commands: &mut Producer<RtCommand>,
    ) -> Result<(), EngineError> {
        if self.state == BroadcastState::Off {
            self.start(rate)
        } else {
            self.stop(commands)
        }
    }

    fn start(&mut self, rate: SampleRate) -> Result<(), EngineError> {
        let settings = self
            .settings
            .clone()
            .ok_or(EngineError::NoBroadcastServer)?;
        // Until the worker of the last broadcast gives the queue back, it may still send.
        if self.queue.is_none() {
            return Err(EngineError::Busy);
        }
        let number = self.number.wrapping_add(1);
        let (stop, stop_in) = channel();
        let (reports_out, reports) = channel();
        let (give, given) = channel::<Consumer<Recorded>>();
        let sent = Arc::new(AtomicU64::new(0));
        let job = Job {
            settings,
            rate: rate.hz(),
            number,
            stop: stop_in,
            reports: reports_out,
            sent: Arc::clone(&sent),
        };
        let handle = std::thread::Builder::new()
            .name("platter-broadcast".to_owned())
            .spawn(move || given.recv().ok().map(|queue| run(queue, job)))
            .map_err(EngineError::Worker)?;
        if let Some(queue) = self.queue.take() {
            // The thread waits for it, so the channel is open.
            let _ = give.send(queue);
        }
        self.worker = Some(Worker {
            stop,
            reports,
            handle,
        });
        self.number = number;
        self.state = BroadcastState::Connecting;
        self.tap_wanted = false;
        self.stop_wanted = false;
        self.sent = sent;
        self.failure = None;
        self.aired = false;
        Ok(())
    }

    fn stop(&mut self, commands: &mut Producer<RtCommand>) -> Result<(), EngineError> {
        // The end mark tells the worker that nothing more comes, sent or not.
        commands
            .push(RtCommand::Broadcast {
                on: false,
                number: self.number,
            })
            .map_err(|_| EngineError::Busy)?;
        self.state = BroadcastState::Off;
        self.tap_wanted = false;
        self.stop_wanted = false;
        if let Some(worker) = &self.worker {
            // A worker that has ended needs no order.
            let _ = worker.stop.send(());
        }
        Ok(())
    }

    /// Takes in what the worker reported, starts the processor sending once the server took
    /// the stream, stops a broadcast that failed and takes the queue back from a worker that
    /// ended.
    pub(crate) fn poll(&mut self, commands: &mut Producer<RtCommand>, events: &mut Vec<Event>) {
        let reports: Vec<Report> = self
            .worker
            .as_ref()
            .map(|worker| worker.reports.try_iter().collect())
            .unwrap_or_default();
        for report in reports {
            self.take(report, events);
        }
        if self.tap_wanted
            && commands
                .push(RtCommand::Broadcast {
                    on: true,
                    number: self.number,
                })
                .is_ok()
        {
            self.tap_wanted = false;
            self.aired = true;
        }
        if self.stop_wanted && self.state != BroadcastState::Off {
            let _ = self.stop(commands);
        }
        let ended = self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.handle.is_finished());
        if !ended {
            return;
        }
        let Some(worker) = self.worker.take() else {
            return;
        };
        let reports: Vec<Report> = worker.reports.try_iter().collect();
        for report in reports {
            self.take(report, events);
        }
        match worker.handle.join() {
            Ok(Some(queue)) => self.queue = Some(queue),
            // Without its queue the engine cannot broadcast again.
            _ => self.failed("the broadcast stopped".to_owned(), events),
        }
        if self.state != BroadcastState::Off {
            let _ = self.stop(commands);
        }
    }

    fn take(&mut self, report: Report, events: &mut Vec<Event>) {
        match report {
            Report::Connected => {
                // A stop pressed while the server answered wins.
                if self.state == BroadcastState::Connecting {
                    self.state = BroadcastState::OnAir;
                    self.tap_wanted = true;
                }
            }
            Report::Failed(message) => {
                self.failed(message, events);
                self.stop_wanted = self.state != BroadcastState::Off;
            }
        }
    }

    fn failed(&mut self, message: String, events: &mut Vec<Event>) {
        self.failure = Some(message.clone());
        events.push(Event::BroadcastFailed { message });
    }

    pub(crate) fn snapshot(&self, shared: &Shared, rate: SampleRate) -> BroadcastSnapshot {
        let (frames, dropped) = if self.aired {
            (
                shared.broadcast_frames.get(),
                shared.broadcast_dropped.get(),
            )
        } else {
            (0, 0)
        };
        BroadcastSnapshot {
            state: self.state,
            seconds: frames as f64 / rate.as_f64(),
            dropped_frames: dropped,
            bytes_sent: self.sent.load(Ordering::Relaxed),
            failure: self.failure.clone(),
        }
    }
}

/// Whether `kbps` is one of the bitrates offered.
pub(crate) fn offered(kbps: u32) -> bool {
    BITRATES.contains(&kbps)
}

/// Everything a worker needs besides the queue.
struct Job {
    settings: BroadcastSettings,
    rate: u32,
    number: u32,
    stop: Receiver<()>,
    reports: Sender<Report>,
    sent: Arc<AtomicU64>,
}

/// The body of a worker: it connects, then codes and sends the frames of broadcast
/// `job.number` until their end comes, the control side is gone, a stop has waited
/// [`END_WAIT`] or the connection fails. Returns the queue.
fn run(mut queue: Consumer<Recorded>, job: Job) -> Consumer<Recorded> {
    let server = &job.settings.server;
    let cancelled = || {
        matches!(
            job.stop.try_recv(),
            Ok(()) | Err(TryRecvError::Disconnected)
        )
    };
    let started = Broadcast::start(
        server,
        job.rate,
        job.settings.kbps,
        BROADCAST_TIMEOUT,
        &cancelled,
    );
    let mut broadcast = match started {
        Ok(broadcast) => broadcast,
        // The stop that ended the attempt is no failure: the broadcast is already off.
        Err(BroadcastError::Source(SourceError::Cancelled)) => return queue,
        Err(error) => {
            let _ = job.reports.send(Report::Failed(error.to_string()));
            return queue;
        }
    };
    let _ = job.reports.send(Report::Connected);
    let mut started = false;
    let mut stop_by: Option<Instant> = None;
    let mut batch = Vec::with_capacity(2 * BATCH);
    loop {
        let ended = drain(&mut queue, job.number, &mut started, &mut batch);
        if !batch.is_empty() {
            let pushed = broadcast.push(&batch);
            batch.clear();
            if let Err(error) = pushed {
                let _ = job.reports.send(Report::Failed(error.to_string()));
                return queue;
            }
            job.sent.store(broadcast.sent(), Ordering::Relaxed);
        }
        if ended {
            break;
        }
        match job.stop.recv_timeout(POLL) {
            Ok(()) => stop_by = stop_by.or(Some(Instant::now() + END_WAIT)),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                stop_by = stop_by.or(Some(Instant::now()));
            }
        }
        let late = stop_by.is_some_and(|by| Instant::now() >= by);
        if late || (queue.is_abandoned() && queue.is_empty()) {
            break;
        }
    }
    match broadcast.finish() {
        Ok(total) => job.sent.store(total, Ordering::Relaxed),
        Err(error) => {
            let _ = job.reports.send(Report::Failed(error.to_string()));
        }
    }
    queue
}

/// Takes what the queue holds, up to [`BATCH`] frames, into `batch` as interleaved stereo.
/// Returns true once the end of broadcast `number` came; what follows it stays in the queue.
fn drain(
    queue: &mut Consumer<Recorded>,
    number: u32,
    started: &mut bool,
    batch: &mut Vec<f32>,
) -> bool {
    let take = queue.slots().min(BATCH);
    let Ok(chunk) = queue.read_chunk(take) else {
        return false;
    };
    let mut ended = false;
    let mut used = 0;
    for item in chunk.as_slices().0.iter().chain(chunk.as_slices().1) {
        used += 1;
        match item {
            Recorded::Start(of) if *of == number => *started = true,
            Recorded::End(of) if *of == number => {
                ended = true;
                break;
            }
            Recorded::Frame(frame) if *started => batch.extend_from_slice(frame),
            // Frames and marks another broadcast left behind.
            _ => {}
        }
    }
    chunk.commit(used);
    ended
}
