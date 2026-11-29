//! The HID devices of the system, their input reports and the output reports of their lights,
//! through `async-hid`, whose futures are run to their end with `futures-lite` on the calling
//! thread or on a reading or writing thread of this module. No type of either leaves this
//! module. Behaviour note: `docs/behavior/hid-controllers.md`, sections *Devices* and *Lights*;
//! design: `docs/decisions/0052-hid-lights.md`.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;

use async_hid::{AsyncHidRead, AsyncHidWrite, Device, DeviceWriter, HidBackend};
use futures_lite::StreamExt;
use futures_lite::future::block_on;

/// Longest report kept, in bytes; the rest of a longer one is cut. The same bound as the
/// mappings read: `platter_control::MAX_REPORT_BYTES`.
pub const MAX_REPORT_BYTES: usize = 1024;

/// A HID device, or one interface of a device that has several, as the system lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HidDevice {
    pub name: String,
    pub vendor: u16,
    pub product: u16,
    /// What the interface is for, by the usage tables of the HID specification.
    pub usage_page: u16,
    pub usage: u16,
}

impl HidDevice {
    fn of(device: &Device) -> Self {
        Self {
            name: device.name.clone(),
            vendor: device.vendor_id,
            product: device.product_id,
            usage_page: device.usage_page,
            usage: device.usage_id,
        }
    }

    /// How it is named in errors: its name, vendor and product.
    fn label(&self) -> String {
        format!("{} ({:04x}:{:04x})", self.name, self.vendor, self.product)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HidError {
    /// The HID system of the computer cannot be used.
    System,
    /// No device is that one now.
    NoSuchDevice(String),
    /// The device exists but cannot be opened, for instance because the system keeps it.
    Busy(String),
}

impl fmt::Display for HidError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::System => f.write_str("the HID devices of the system cannot be listed"),
            Self::NoSuchDevice(name) => write!(f, "there is no HID device {name}"),
            Self::Busy(name) => write!(f, "the HID device {name} cannot be opened"),
        }
    }
}

impl std::error::Error for HidError {}

/// The HID devices of the system, in the order it gives them.
pub fn hid_devices() -> Result<Vec<HidDevice>, HidError> {
    block_on(async {
        let backend = HidBackend::default();
        let devices = backend.enumerate().await.map_err(|_| HidError::System)?;
        Ok(devices.map(|device| HidDevice::of(&device)).collect().await)
    })
}

/// The side of the queue the reading thread holds.
struct Sender {
    queue: SyncSender<Vec<u8>>,
    counts: Arc<Counts>,
}

#[derive(Debug, Default)]
struct Counts {
    /// Reports lost because the queue was full.
    dropped: AtomicU64,
    /// The device stopped sending, usually because it was unplugged.
    gone: AtomicBool,
}

impl Sender {
    /// Never waits: a report that does not fit is counted and lost. Returns whether the report
    /// is in the queue.
    fn deliver(&self, report: &[u8]) -> bool {
        if report.is_empty() {
            return false;
        }
        let report = report[..report.len().min(MAX_REPORT_BYTES)].to_vec();
        match self.queue.try_send(report) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                self.counts.dropped.fetch_add(1, Ordering::Relaxed);
                false
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }
}

/// The reports of an open device, in the order they arrived.
#[derive(Debug)]
pub struct Reports {
    queue: Receiver<Vec<u8>>,
    counts: Arc<Counts>,
}

impl Reports {
    /// The reports waiting now, without waiting for more. A device that numbers its reports
    /// puts the report ID first.
    pub fn take(&self) -> impl Iterator<Item = Vec<u8>> + '_ {
        self.queue.try_iter()
    }

    /// Reports lost because they were not taken in time.
    pub fn dropped(&self) -> u64 {
        self.counts.dropped.load(Ordering::Relaxed)
    }

    /// Whether the device stopped sending: it was unplugged or failed.
    pub fn gone(&self) -> bool {
        self.counts.gone.load(Ordering::Relaxed)
    }
}

fn queue(capacity: usize) -> (Sender, Reports) {
    let (sender, receiver) = sync_channel(capacity.max(1));
    let counts = Arc::new(Counts::default());
    (
        Sender {
            queue: sender,
            counts: Arc::clone(&counts),
        },
        Reports {
            queue: receiver,
            counts,
        },
    )
}

/// An open HID device. When it is dropped its thread stops reading at the next report or
/// error: a read that waits for the device cannot be cut short.
#[derive(Debug)]
pub struct HidInput {
    device: HidDevice,
    stop: Arc<AtomicBool>,
}

impl HidInput {
    pub fn device(&self) -> &HidDevice {
        &self.device
    }
}

impl Drop for HidInput {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The output reports waiting for the writing thread: the last one of each ID, so a light that
/// changes faster than the device takes reports sends where it stands, not every step.
#[derive(Debug, Default)]
struct Pending {
    reports: Mutex<BTreeMap<u8, Vec<u8>>>,
    ready: Condvar,
    stop: AtomicBool,
    gone: AtomicBool,
}

impl Pending {
    fn put(&self, report: &[u8]) {
        let Some(&id) = report.first() else {
            return;
        };
        let report = report[..report.len().min(MAX_REPORT_BYTES)].to_vec();
        self.reports
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, report);
        self.ready.notify_one();
    }

    /// Waits for reports and takes them all, in the order of their IDs; empty once stopped.
    fn wait(&self) -> Vec<Vec<u8>> {
        let mut reports = self.reports.lock().unwrap_or_else(PoisonError::into_inner);
        while reports.is_empty() && !self.stop.load(Ordering::Relaxed) {
            reports = self
                .ready
                .wait(reports)
                .unwrap_or_else(PoisonError::into_inner);
        }
        if self.stop.load(Ordering::Relaxed) {
            return Vec::new();
        }
        std::mem::take(&mut *reports).into_values().collect()
    }

    fn halt(&self) {
        // Stored under the lock, so a thread about to wait sees it.
        let guard = self.reports.lock().unwrap_or_else(PoisonError::into_inner);
        self.stop.store(true, Ordering::Relaxed);
        drop(guard);
        self.ready.notify_one();
    }
}

/// The output of an open device: its writing thread sends each report given to it or, when
/// several of one ID wait, the last. It stops when dropped.
#[derive(Debug)]
pub struct HidOutput {
    pending: Arc<Pending>,
}

impl HidOutput {
    /// Sends `report`, its ID first and then its bytes (0 first for a device that numbers no
    /// report), cut at [`MAX_REPORT_BYTES`]. Never waits.
    pub fn send(&self, report: &[u8]) {
        self.pending.put(report);
    }

    /// Whether a write failed: the device was unplugged or refused it. Nothing more is sent.
    pub fn gone(&self) -> bool {
        self.pending.gone.load(Ordering::Relaxed)
    }
}

impl Drop for HidOutput {
    fn drop(&mut self) {
        self.pending.halt();
    }
}

/// An open device: its input, its reports and, when it was asked for, its output or why the
/// device could not be opened for writing; it is read all the same.
#[derive(Debug)]
pub struct HidOpen {
    pub input: HidInput,
    pub reports: Reports,
    pub output: Option<Result<HidOutput, HidError>>,
}

fn find(wanted: &HidDevice) -> Result<Device, HidError> {
    block_on(async {
        let backend = HidBackend::default();
        let mut devices = backend.enumerate().await.map_err(|_| HidError::System)?;
        while let Some(device) = devices.next().await {
            if HidDevice::of(&device) == *wanted {
                return Ok(device);
            }
        }
        Err(HidError::NoSuchDevice(wanted.label()))
    })
}

fn spawn_writer(writer: DeviceWriter) -> Result<HidOutput, HidError> {
    let pending = Arc::new(Pending::default());
    let shared = Arc::clone(&pending);
    thread::Builder::new()
        .name("platter-hid-out".to_owned())
        .spawn(move || {
            let mut writer = writer;
            loop {
                let reports = shared.wait();
                if reports.is_empty() {
                    break;
                }
                for report in reports {
                    if block_on(writer.write_output_report(&report)).is_err() {
                        shared.gone.store(true, Ordering::Relaxed);
                        return;
                    }
                }
            }
        })
        .map_err(|_| HidError::System)?;
    Ok(HidOutput { pending })
}

/// Opens the first device that is `wanted` and reads its input reports on a thread of its own
/// into a queue of `capacity` reports; those that arrive while it is full are counted and lost.
/// `wake` is called, on that thread, after each report that enters the queue; it must return at
/// once. With `output` the device is opened for writing too, and its output reports are written
/// by another thread; a device that cannot be written is opened for reading alone.
pub fn open_hid(
    wanted: &HidDevice,
    capacity: usize,
    output: bool,
    wake: impl Fn() + Send + 'static,
) -> Result<HidOpen, HidError> {
    let device = find(wanted)?;
    let busy = || HidError::Busy(wanted.label());
    let (reader, writer) = match output.then(|| block_on(device.open())) {
        Some(Ok((reader, writer))) => (reader, Some(Ok(writer))),
        refused => (
            block_on(device.open_readable()).map_err(|_| busy())?,
            refused.map(|_| Err(busy())),
        ),
    };
    let output = writer.map(|writer| writer.and_then(spawn_writer));
    let (sender, reports) = queue(capacity);
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = Arc::clone(&stop);
    thread::Builder::new()
        .name("platter-hid".to_owned())
        .spawn(move || {
            let mut reader = reader;
            let mut buffer = vec![0; MAX_REPORT_BYTES];
            while !stopped.load(Ordering::Relaxed) {
                match block_on(reader.read_input_report(&mut buffer)) {
                    Ok(length) => {
                        if sender.deliver(&buffer[..length.min(buffer.len())]) {
                            wake();
                        }
                    }
                    Err(_) => {
                        sender.counts.gone.store(true, Ordering::Relaxed);
                        wake();
                        break;
                    }
                }
            }
        })
        .map_err(|_| HidError::System)?;
    Ok(HidOpen {
        input: HidInput {
            device: wanted.clone(),
            stop,
        },
        reports,
        output,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn taken(reports: &Reports) -> Vec<Vec<u8>> {
        reports.take().collect()
    }

    #[test]
    fn reports_arrive_in_order_and_a_full_queue_counts_what_it_loses() {
        let (sender, reports) = queue(2);
        let queued: Vec<bool> = (0..4).map(|byte| sender.deliver(&[1, byte])).collect();
        assert_eq!(queued, [true, true, false, false]);
        assert_eq!(reports.dropped(), 2);
        assert_eq!(taken(&reports), [vec![1, 0], vec![1, 1]]);
        assert!(!reports.gone());
    }

    #[test]
    fn a_long_report_is_cut_and_an_empty_one_left_out() {
        let (sender, reports) = queue(4);
        assert!(!sender.deliver(&[]));
        assert!(sender.deliver(&vec![7; MAX_REPORT_BYTES + 5]));
        let taken = taken(&reports);
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].len(), MAX_REPORT_BYTES);
    }

    #[test]
    fn the_last_output_report_of_each_id_waits_and_the_others_are_replaced() {
        let pending = Pending::default();
        pending.put(&[2, 1]);
        pending.put(&[1, 5]);
        pending.put(&[2, 9]);
        pending.put(&[]);
        pending.put(&vec![3; MAX_REPORT_BYTES + 5]);
        let taken = pending.wait();
        assert_eq!(taken.len(), 3);
        assert_eq!(taken[0], [1, 5]);
        assert_eq!(taken[1], [2, 9]);
        assert_eq!(taken[2].len(), MAX_REPORT_BYTES);
    }

    #[test]
    fn a_halted_output_wakes_its_thread_with_nothing_to_send() {
        let pending = Arc::new(Pending::default());
        let shared = Arc::clone(&pending);
        let waiting = thread::spawn(move || shared.wait());
        pending.put(&[1, 1]);
        pending.halt();
        let taken = waiting.join().unwrap();
        // Either it took the report before the halt or it found the halt first.
        assert!(taken.is_empty() || taken == [vec![1, 1]]);
        assert!(pending.wait().is_empty());
    }

    #[test]
    fn a_closed_queue_is_not_an_error_for_the_reading_thread() {
        let (sender, reports) = queue(1);
        drop(reports);
        assert!(!sender.deliver(&[1, 2]));
    }
}
