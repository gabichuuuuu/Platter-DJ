//! The application: it owns the engine, the audio output, the settings and the file
//! selector, builds the view of each frame and carries out the commands the interface
//! answers with.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::ViewportCommand;
use platter_audio_io::{
    AudioError, BUFFER_SIZES, DeviceInfo, DeviceKind, Input, InputRequest, Output, SAMPLE_RATES,
    Sink, Source, StreamRequest,
};
use platter_core::log::{Level, Logger};
use platter_core::{DeckId, SampleRate};
use platter_device_io::ClockMessages;
use platter_engine::command::{Args, CommandSpec, SPECS};
use platter_engine::midi_clock::{ClockFeed, ClockFollower, ClockMessage};
use platter_engine::{
    Command, DeckKind, Engine, EngineError, Event, FxUnit, InputFeed, InputTarget, PlatterAnalyser,
    Processor, Recall, RecordingNames, StemRecall, TempoRange,
};
use platter_library::{
    Library, LibraryError, RemixSet, RemixSetId, SqliteLibrary, Timestamp, back_up,
};
use platter_mcp::json::Value as McpValue;
use platter_mcp::{Host, Server};
use platter_ui_egui::collection::Collection;
use platter_ui_egui::command::{Action, AppCommand, EffectUnits, fx_panel_of};
use platter_ui_egui::files::{FileBrowser, Root};
use platter_ui_egui::i18n::Language;
use platter_ui_egui::keymap::{DEFAULT_KEYMAP, Keymap};
use platter_ui_egui::layout::{Layouts, Row as LayoutRow, Zone};
use platter_ui_egui::model::{
    AnalysisStatus, AudioProblem, AudioState, AudioView, BroadcastView, ControllerManager,
    ControllerRow, DeckNotice, DeviceView, InputState, MidiView, OutputKind, SettingsView, Shown,
    StreamView, View,
};
use platter_ui_egui::played::{MAX_PLAYTIME, MIN_PLAYTIME, PlayClock};
use platter_ui_egui::shell::{DESIGN_WIDTH, Shell};

use crate::background;
use crate::clock_sender::{self, ClockSender};
use crate::config::{
    self, BACKUP_FOLDER, Controller, InputSettings, KEYMAP_FILE, LIBRARY_FILE, LOG_FILE,
    MAX_CONTROLLERS, MAX_MUSIC_FOLDERS, SETTINGS_FILE, Settings, TEMPO_RANGE_PERCENTS,
};
use crate::keeping::{Keeping, SETTLE};
use crate::manager::{Document, Learned};
use crate::midi;
use crate::starting::{Next, Starting};

/// Messages of a received MIDI clock the queue holds: more than a second at any tempo.
const CLOCK_QUEUE: usize = 256;
/// How often the devices are looked for again while none is playing.
const DEVICE_RETRY: Duration = Duration::from_secs(3);
/// How often an idle window is drawn, for the readings that change on their own.
const IDLE_REPAINT: Duration = Duration::from_millis(100);
/// How long the MIDI indicator lights after a message (`docs/behavior/interface.md`).
const MIDI_LIGHT: Duration = Duration::from_millis(150);
/// Most mapping files the Controllers page offers to import from one folder.
const MAX_IMPORTABLE: usize = 64;

/// What the controller manager of the preferences keeps between frames.
struct Manager {
    selected: Option<usize>,
    binding: Option<usize>,
    learning: bool,
    target: DeckId,
    /// The mapping of each controller of the settings, as the page edits it.
    documents: Vec<Document>,
    /// Why each controller of the settings is not open, if it is not.
    problems: Vec<Option<String>>,
    /// Learn gave an assignment its control: the mapping is written after the messages.
    pending_write: bool,
}

impl Default for Manager {
    fn default() -> Self {
        Self {
            selected: None,
            binding: None,
            learning: false,
            target: DeckId::A,
            documents: Vec::new(),
            problems: Vec::new(),
            pending_write: false,
        }
    }
}

/// Longest wait at closing for the collection to write what the decks learned last.
const EXIT_WAIT: Duration = Duration::from_secs(2);
/// A level below this is silence for the purpose of deciding how often to draw.
const QUIET_LEVEL: f32 = 1e-4;

fn source_of(mut processor: Processor) -> Source {
    Box::new(move |output, channels| processor.process(output, channels))
}

fn sink_of(mut feed: InputFeed) -> Sink {
    Box::new(move |samples, channels| feed.push(samples, channels))
}

fn problem_of(error: &AudioError) -> AudioProblem {
    match error {
        AudioError::NoDevice => AudioProblem::NoDevice,
        AudioError::DeviceNotFound(_) => AudioProblem::DeviceMissing,
        AudioError::Unsupported(_) => AudioProblem::Unsupported,
        AudioError::Busy => AudioProblem::Busy,
        AudioError::Backend(_) => AudioProblem::Failed,
    }
}

fn rate_of(hz: u32) -> SampleRate {
    SampleRate::new(hz).unwrap_or(SampleRate::HZ_48000)
}

/// The roots of the file selector: the home folder, the folders the settings file names
/// and, where the system has one tree for everything, its root.
///
/// The drives of a Windows machine are not looked for. Finding them without a system call
/// the project cannot make means asking for every letter in turn, and a letter that stands
/// for a network share blocks for a long time when the share does not answer. A drive is
/// reached by naming it in the settings file or by dropping a file from it on a deck.
/// Reads what the collection in `file` kept for a track; it runs on the worker that loads
/// the track. A library that cannot be read keeps nothing.
fn recall_from(file: PathBuf) -> Recall {
    Arc::new(move |path: &Path| {
        SqliteLibrary::open(&file)
            .ok()?
            .memory_at(path)
            .ok()
            .flatten()
    })
}

/// Reads the stems the collection in `file` links to a track; it runs on the worker that loads
/// the track. A library that cannot be read links none: `docs/behavior/stems.md`.
fn stem_recall_from(file: PathBuf) -> StemRecall {
    Arc::new(move |path: &Path| {
        let library = SqliteLibrary::open(&file).ok()?;
        let track = library.track_at(path).ok()??;
        library.stems(track.id).ok().flatten()
    })
}

/// Names each recording in `folder` by the moment it starts, in UTC, as the backups of the
/// collection are: `mix-20261118-214105` (`docs/behavior/recording.md`, *Files*).
/// Bytes in a MiB, the unit of the split size of the Recording page.
const MIB: u64 = 1024 * 1024;

/// The names of the recordings: `prefix`, a dash and the moment the recording starts, in UTC
/// (`docs/behavior/recording.md`, *Files*).
fn recording_names(folder: PathBuf, prefix: String) -> RecordingNames {
    Arc::new(move || {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| {
                i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
            });
        let (year, month, day, hour, minute, second) = Timestamp(now).utc();
        folder.join(format!(
            "{prefix}-{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}"
        ))
    })
}

fn roots(home_name: &str, extra: &[PathBuf]) -> Vec<Root> {
    let mut roots = Vec::new();
    if let Some(home) = config::home_dir() {
        roots.push(Root {
            name: home_name.to_owned(),
            path: home,
        });
    }
    for path in extra {
        roots.push(Root {
            name: path.to_string_lossy().into_owned(),
            path: path.clone(),
        });
    }
    if !cfg!(windows) {
        roots.push(Root {
            name: "/".to_owned(),
            path: PathBuf::from("/"),
        });
    }
    roots
}

pub struct PlatterApp {
    /// The MCP server, when the application was started with `--mcp`.
    mcp: Option<(Receiver<crate::mcp::Request>, Server)>,
    /// Installing the separation model and separating tracks into stems.
    separation: crate::separation::Jobs,
    /// The folder of the files of the user; without one nothing is saved.
    folder: Option<PathBuf>,
    /// Where the mix recorder writes when the user has chosen no folder.
    default_recordings: Option<PathBuf>,
    /// The password of the broadcast, for this session only: it is never written
    /// (`docs/decisions/0048-broadcast-password.md`).
    broadcast_password: platter_engine::Password,
    logger: Option<Logger>,
    settings: Settings,
    keymap: Keymap,
    shell: Shell,
    engine: Engine,
    /// Sample rate the engine was built for.
    engine_rate: u32,
    output: Option<Output>,
    problem: Option<AudioProblem>,
    devices: Vec<DeviceInfo>,
    last_device_scan: Instant,
    /// The input the settings name, while it is open: `docs/behavior/live-input.md`.
    input: Option<Input>,
    /// What carries the input to the engine. It goes to each input in turn and comes back
    /// when that input stops; a new engine gives a new one.
    input_sink: Option<Sink>,
    input_problem: Option<AudioProblem>,
    input_devices: Vec<DeviceInfo>,
    last_input_scan: Instant,
    /// The thread that sends the MIDI clock, while its output is open:
    /// `docs/behavior/midi-clock.md`.
    clock_sender: Option<ClockSender>,
    /// What the processor gives the sender, between two outputs; a new engine gives a new one.
    clock_feed: Option<ClockFeed>,
    /// The MIDI outputs of the system, as the last look found them.
    midi_outputs: Vec<String>,
    /// The input whose clock the master clock can follow, while it is open, and what it reads
    /// of it; times are seconds since `clock_base`.
    clock_input: Option<(platter_device_io::Input, ClockMessages)>,
    follower: ClockFollower,
    clock_base: Instant,
    browser: FileBrowser,
    notices: [Option<DeckNotice>; DeckId::COUNT],
    /// The window covers the whole screen, as the window last said.
    fullscreen: bool,
    /// The unit each panel of the effect row shows, with four units shown.
    fx_panels: [FxUnit; 2],
    /// Full screen asked for by a command, sent to the window in the next frame.
    fullscreen_wanted: Option<bool>,
    /// The MIDI controllers of the settings file that could be opened.
    /// The controllers whose input is open, with their place in the settings.
    controllers: Vec<(usize, midi::Controller)>,
    /// The controller manager of the preferences.
    manager: Manager,
    /// The MIDI inputs of the system, as the last look found them.
    midi_inputs: Vec<String>,
    /// The HID devices of the system, as the last look found them.
    hid_devices: Vec<platter_device_io::HidDevice>,
    /// The mapping files in the folder the explorer shows, which the page offers to import.
    importable: Vec<PathBuf>,
    /// The context of the window, which the MIDI inputs wake.
    context: eframe::egui::Context,
    /// When the last MIDI message came, from any controller.
    last_midi: Option<Instant>,
    /// When each deck has played its track long enough for it to count as played.
    play_clock: PlayClock,
    last_play_check: Instant,
    /// Why the backup of the library made when it opened failed, if it did.
    backup_failure: std::sync::mpsc::Receiver<String>,
    /// The track each deck had at the last frame, to tell the browser which one loaded last.
    deck_tracks: [Option<PathBuf>; DeckId::COUNT],
    /// What the decks learned of their tracks, on its way to the collection.
    keeping: Keeping,
    /// The music folder the Library page shows.
    music_folder: Option<usize>,
    /// The set each deck saved or loaded last, by name, and its auto-save.
    remix_sets: crate::remix_sets::DeckSets,
    /// What the library still does at start; `None` once it is done.
    starting: Option<Starting>,
    /// What the window shares with the analysis of the collection in the background.
    background: background::Shared,
    background_reports: std::sync::mpsc::Receiver<background::Report>,
}

impl PlatterApp {
    /// `context` is the context of the window, woken by the MIDI inputs.
    pub fn new(
        shell: Shell,
        settings: Settings,
        folder: Option<PathBuf>,
        context: eframe::egui::Context,
    ) -> Self {
        let logger = folder.as_ref().and_then(|folder| {
            std::fs::create_dir_all(folder).ok()?;
            Logger::to_file(&folder.join(LOG_FILE)).ok()
        });
        let home_name = shell.texts().get("browser.home").to_owned();
        let mut browser = FileBrowser::new(roots(&home_name, &settings.roots));
        browser.set_columns(&settings.columns);
        let library = folder.as_ref().map(|folder| folder.join(LIBRARY_FILE));
        let recall = library.clone().map(recall_from);
        let stem_recall = library.clone().map(stem_recall_from);
        let background = background::Shared::default();
        background.range.set(settings.bpm_range);
        let (background_sender, background_reports) = std::sync::mpsc::channel();
        if let Some(file) = library.clone() {
            // Without a worker the collection is simply not analysed in the background.
            let _ = background::start(file, background.clone(), background_sender);
        }
        let (backup_sender, backup_failure) = std::sync::mpsc::channel();
        browser.attach(Collection::start(move || {
            let path = library
                .ok_or_else(|| LibraryError::NotAFolder(std::io::ErrorKind::NotFound.into()))?;
            // The file as the last run left it, before this run writes to it.
            if let Some(backups) = path.parent().map(|folder| folder.join(BACKUP_FOLDER)) {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |since| {
                        i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
                    });
                if let Err(error) = back_up(&path, &backups, Timestamp(now)) {
                    // The window may be gone already; then nobody is left to tell.
                    let _ = backup_sender.send(error.to_string());
                }
            }
            Ok(Box::new(SqliteLibrary::open(&path)?) as Box<dyn Library>)
        }));
        // The folder shown last is not looked at here: if it is gone, or on a drive that
        // does not answer, the worker that reads it finds out without holding the window.
        let start = settings.folder.clone().or_else(|| {
            let home = config::home_dir()?;
            let music = home.join("Music");
            Some(if music.is_dir() { music } else { home })
        });
        if let Some(start) = start {
            browser.navigate(start);
        }
        let engine_rate = settings.sample_rate;
        let (mut engine, processor) = Engine::with_analyser(
            rate_of(engine_rate),
            Arc::new(PlatterAnalyser::with_range(background.range.clone())),
        );
        if let Some(recall) = recall {
            engine.set_recall(recall);
        }
        if let Some(recall) = stem_recall {
            engine.set_stem_recall(recall);
        }
        engine.set_samples_folder(
            folder
                .as_ref()
                .map(|folder| folder.join(config::SAMPLES_FOLDER)),
        );
        let home = config::home_dir();
        let default_recordings = config::recordings_folder(home.as_deref(), folder.as_deref());
        let recordings = settings
            .recording_folder
            .clone()
            .or_else(|| default_recordings.clone());
        browser.set_recordings(recordings.clone());
        if let Some(recordings) = recordings {
            engine.set_recording_names(recording_names(
                recordings,
                settings.recording_prefix.clone(),
            ));
        }
        engine.set_recording_split(u64::from(settings.recording_split) * MIB);
        // A fresh queue has room for it, and the settings keep the decay in range.
        let _ = engine.set_loop_decay(f64::from(settings.loop_decay) / 100.0);
        // The settings keep the bitrate among those offered, so this is not refused.
        let _ = engine.set_broadcast(broadcast_settings(
            &settings.broadcast,
            &platter_engine::Password::default(),
        ));
        // Without its workers, key lock runs on the audio thread as it always could.
        let _ = engine.set_key_lock_threads(settings.key_lock_threads);
        let settings_min_playtime = settings.min_playtime;
        let separation = crate::separation::Jobs::new(folder.clone());
        let mut app = Self {
            folder,
            default_recordings,
            broadcast_password: platter_engine::Password::default(),
            logger,
            settings,
            keymap: Keymap::defaults(),
            shell,
            engine,
            engine_rate,
            output: None,
            problem: None,
            devices: Vec::new(),
            last_device_scan: Instant::now(),
            input: None,
            input_sink: None,
            input_problem: None,
            input_devices: Vec::new(),
            last_input_scan: Instant::now(),
            clock_sender: None,
            clock_feed: None,
            midi_outputs: Vec::new(),
            clock_input: None,
            follower: ClockFollower::new(),
            clock_base: Instant::now(),
            mcp: None,
            separation,
            browser,
            notices: [None; DeckId::COUNT],
            fullscreen: false,
            fx_panels: [FxUnit::ALL[0], FxUnit::ALL[1]],
            fullscreen_wanted: None,
            controllers: Vec::new(),
            manager: Manager::default(),
            midi_inputs: Vec::new(),
            hid_devices: Vec::new(),
            importable: Vec::new(),
            context: context.clone(),
            last_midi: None,
            play_clock: PlayClock::new(settings_min_playtime),
            last_play_check: Instant::now(),
            deck_tracks: Default::default(),
            keeping: Keeping::default(),
            background,
            background_reports,
            music_folder: None,
            remix_sets: Default::default(),
            starting: None,
            backup_failure,
        };
        app.log(
            Level::Info,
            &format!("Platter DJ {} started", env!("CARGO_PKG_VERSION")),
        );
        app.load_keymap();
        app.apply_tag_writing();
        app.log_key_lock_priority();
        app.fullscreen_wanted = app.settings.fullscreen_at_start.then_some(true);
        app.starting = Some(Starting::new(
            &app.settings.music_folders,
            app.settings.import_at_start,
            app.settings.check_at_start,
        ));
        app.open_audio(Some(source_of(processor)));
        app.open_clock_input();
        app.open_controllers();
        let curve = app.settings.crossfader_curve;
        app.dispatch(Command::MixerCrossfaderCurveSet { curve }.into());
        app.apply_mixer_settings();
        let effects = app.settings.effects.clone();
        if let Err(error) = app.engine.restore_effects(&effects) {
            app.log(
                Level::Warning,
                &format!("the effects of the settings file: {error}"),
            );
        }
        app
    }

    fn log(&self, level: Level, message: &str) {
        if let Some(logger) = &self.logger {
            logger.line(level, message);
        }
    }

    /// What the mix recorder reported: `docs/behavior/recording.md`.
    fn log_recording(&self, event: &Event) {
        match event {
            Event::Recorded { path, frames } => self.log(
                Level::Info,
                &format!("recording: {frames} frames in {}", path.display()),
            ),
            Event::RecordingFailed { message } => {
                self.log(Level::Warning, &format!("recording: {message}"));
            }
            _ => {}
        }
    }

    /// Applies `change` to the layouts and, when it changed them, gives the window the
    /// arrangement of the active one and keeps it: `docs/behavior/interface.md`, *Layouts*.
    fn change_layout(&mut self, change: impl FnOnce(&mut Layouts) -> bool) {
        if change(&mut self.settings.layouts) {
            let arrangement = self.settings.layouts.arrangement();
            self.settings.deck_layout = arrangement.decks;
            self.settings.deck_size = arrangement.size;
            self.save_settings();
        }
    }

    /// The name the active layout shows, in the language of the interface.
    fn layout_name(&self) -> String {
        let layouts = &self.settings.layouts;
        match layouts.rows().get(layouts.active) {
            Some(LayoutRow::BuiltIn(built_in)) => {
                self.shell.texts().get(built_in.text()).to_owned()
            }
            Some(LayoutRow::Personal(name)) => name.clone(),
            None => String::new(),
        }
    }

    /// The folder in use for the recordings: the one chosen, or the default.
    fn recordings(&self) -> Option<PathBuf> {
        self.settings
            .recording_folder
            .clone()
            .or_else(|| self.default_recordings.clone())
    }

    /// Gives the preferences of the Recording page to the engine and to the tree, for the next
    /// recording, and keeps them.
    /// Runs key lock where the settings say, for the tracks loaded from then on.
    fn apply_key_lock_threads(&mut self) {
        let on = self.settings.key_lock_threads;
        if let Err(error) = self.engine.set_key_lock_threads(on) {
            self.log(
                Level::Warning,
                &format!("key lock stays on the audio thread: {error}"),
            );
        }
        self.log_key_lock_priority();
    }

    /// Says in the log when a worker of key lock could not get the priority of audio: it may
    /// then fall behind under load.
    fn log_key_lock_priority(&mut self) {
        if let Some((raised, workers)) = self.engine.key_lock_threads()
            && raised < workers
        {
            self.log(
                Level::Warning,
                &format!(
                    "{} of {workers} key lock workers run without the priority of audio",
                    workers - raised
                ),
            );
        }
    }

    /// Hands the settings of the Broadcasting page to the engine and keeps them, except the
    /// password, in the settings file.
    fn apply_broadcast(&mut self) {
        let settings = broadcast_settings(&self.settings.broadcast, &self.broadcast_password);
        if let Err(error) = self.engine.set_broadcast(settings) {
            self.log(Level::Warning, &format!("broadcast: {error}"));
        }
    }

    fn change_broadcast(&mut self, change: impl FnOnce(&mut config::BroadcastPrefs)) {
        change(&mut self.settings.broadcast);
        self.apply_broadcast();
        self.save_settings();
    }

    /// A command of the Broadcasting page: `docs/behavior/broadcasting.md`.
    fn broadcast_command(&mut self, command: AppCommand) {
        match command {
            AppCommand::BroadcastHostSet { host } => {
                self.change_broadcast(|prefs| prefs.host = config::broadcast_text(&host));
            }
            AppCommand::BroadcastPortSet { port } => {
                if port > 0 {
                    self.change_broadcast(|prefs| prefs.port = port);
                }
            }
            AppCommand::BroadcastMountSet { mount } => {
                self.change_broadcast(|prefs| prefs.mount = config::broadcast_text(&mount));
            }
            AppCommand::BroadcastUserSet { user } => {
                self.change_broadcast(|prefs| prefs.user = config::broadcast_text(&user));
            }
            AppCommand::BroadcastPasswordSet { password } => {
                // Held, never written: the settings file does not change.
                self.broadcast_password = password;
                self.apply_broadcast();
            }
            AppCommand::BroadcastBitrateSet { kbps } => {
                if platter_engine::BITRATES.contains(&kbps) {
                    self.change_broadcast(|prefs| prefs.kbps = kbps);
                }
            }
            AppCommand::BroadcastNameSet { name } => {
                self.change_broadcast(|prefs| prefs.name = config::broadcast_text(&name));
            }
            AppCommand::BroadcastDescriptionSet { description } => {
                self.change_broadcast(|prefs| {
                    prefs.description = config::broadcast_text(&description);
                });
            }
            AppCommand::BroadcastGenreSet { genre } => {
                self.change_broadcast(|prefs| prefs.genre = config::broadcast_text(&genre));
            }
            AppCommand::BroadcastUrlSet { url } => {
                self.change_broadcast(|prefs| prefs.url = config::broadcast_text(&url));
            }
            AppCommand::BroadcastPublicToggle => {
                self.change_broadcast(|prefs| prefs.public = !prefs.public);
            }
            _ => {}
        }
    }

    fn apply_loop_decay(&mut self) {
        let decay = f64::from(self.settings.loop_decay) / 100.0;
        if let Err(error) = self.engine.set_loop_decay(decay) {
            self.log(
                Level::Warning,
                &format!("the overdub decay was not applied: {error}"),
            );
        }
    }

    fn apply_recorder(&mut self) {
        let recordings = self.recordings();
        self.browser.set_recordings(recordings.clone());
        if let Some(recordings) = recordings {
            self.engine.set_recording_names(recording_names(
                recordings,
                self.settings.recording_prefix.clone(),
            ));
        }
        self.engine
            .set_recording_split(u64::from(self.settings.recording_split) * MIB);
        self.save_settings();
    }

    fn save_settings(&self) {
        let Some(folder) = &self.folder else {
            return;
        };
        if let Err(error) = self.settings.save(&folder.join(SETTINGS_FILE)) {
            self.log(Level::Error, &format!("cannot save the settings: {error}"));
        }
    }

    /// Reads the shortcut file, writing the default one the first time. A file with a
    /// mistake is reported in the log and the default shortcuts are used.
    fn load_keymap(&mut self) {
        let Some(path) = self.folder.as_ref().map(|folder| folder.join(KEYMAP_FILE)) else {
            return;
        };
        if !path.exists()
            && let Err(error) = std::fs::write(&path, DEFAULT_KEYMAP)
        {
            self.log(
                Level::Warning,
                &format!("cannot write the shortcut file: {error}"),
            );
        }
        let Ok(source) = std::fs::read_to_string(&path) else {
            return;
        };
        match Keymap::parse(&source) {
            Ok(keymap) => self.keymap = keymap,
            Err(error) => self.log(
                Level::Warning,
                &format!("{error}; using the default shortcuts"),
            ),
        }
    }

    /// Reads the mapping of each MIDI controller of the settings and opens its input. A
    /// controller whose mapping has a mistake, or whose input cannot be opened, is written in
    /// the log and left off.
    fn open_controllers(&mut self) {
        // The old inputs close before the same ones open again.
        self.controllers.clear();
        let entries = self.settings.midi.clone();
        self.manager.documents.clear();
        self.manager.problems.clear();
        for (index, entry) in entries.iter().enumerate() {
            let path = self.mapping_path(&entry.mapping);
            self.manager
                .documents
                .push(Document::read(&path).unwrap_or_default());
            let mapping = match midi::read(&path) {
                Ok(mapping) => mapping,
                Err(problem) => {
                    self.log(
                        Level::Warning,
                        &format!("MIDI mapping {}: {problem}", entry.mapping.display()),
                    );
                    self.manager.problems.push(Some(problem.to_string()));
                    continue;
                }
            };
            let context = self.context.clone();
            match midi::Controller::open(entry, mapping, move || context.request_repaint()) {
                Ok(mut controller) => {
                    self.log(
                        Level::Info,
                        &format!("MIDI input `{}` opened", controller.name()),
                    );
                    if let Some(error) = controller.lights_refused() {
                        self.log(Level::Warning, &format!("{error}: its lights stay off"));
                    }
                    self.controllers.push((index, controller));
                    self.manager.problems.push(None);
                }
                Err(error) => {
                    self.log(Level::Warning, &error.to_string());
                    self.manager.problems.push(Some(error.to_string()));
                }
            }
        }
        self.manager.selected = self
            .manager
            .selected
            .filter(|index| *index < entries.len())
            .or((!entries.is_empty()).then_some(0));
    }

    /// What the library does when Platter starts, once it is open: the import of each music
    /// folder in turn, then the check of the collection with the maintenance open.
    fn start_library(&mut self) {
        let Some(starting) = self.starting.as_mut() else {
            return;
        };
        match starting.next(
            self.browser.library_available(),
            self.browser.collection_busy(),
        ) {
            Next::Wait => {}
            Next::Done => self.starting = None,
            Next::Send(commands) => {
                for command in commands {
                    self.dispatch_app(command);
                }
            }
        }
    }

    /// Looks for the MIDI inputs and the HID devices of the system and the mapping files of
    /// the folder the explorer shows, for the Controllers page.
    fn scan_midi(&mut self) {
        self.midi_inputs = platter_device_io::inputs().unwrap_or_default();
        self.hid_devices = platter_device_io::hid_devices().unwrap_or_default();
        self.hid_devices.truncate(midi::MAX_HID_DEVICES);
        self.importable = self
            .browser
            .current()
            .and_then(|folder| std::fs::read_dir(folder).ok())
            .map(|entries| {
                let mut files: Vec<PathBuf> = entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| {
                        path.extension()
                            .is_some_and(|extension| extension.eq_ignore_ascii_case("toml"))
                    })
                    .take(MAX_IMPORTABLE)
                    .collect();
                files.sort();
                files
            })
            .unwrap_or_default();
    }

    /// Where a mapping file named in the settings is: without a folder, in that of the
    /// settings.
    fn mapping_path(&self, mapping: &Path) -> PathBuf {
        match &self.folder {
            Some(folder) if mapping.is_relative() => folder.join(mapping),
            _ => mapping.to_path_buf(),
        }
    }

    /// Writes the mapping of the selected controller as the page left it, and opens the
    /// controllers again with it; a mapping with a mistake is not written.
    fn write_mapping(&mut self) {
        let Some(index) = self.manager.selected else {
            return;
        };
        let (Some(entry), Some(document)) = (
            self.settings.midi.get(index).cloned(),
            self.manager.documents.get(index).cloned(),
        ) else {
            return;
        };
        let path = self.mapping_path(&entry.mapping);
        if let Err(problem) = document.write(&path) {
            self.log(
                Level::Warning,
                &format!("MIDI mapping {}: {problem}", entry.mapping.display()),
            );
            if let Some(slot) = self.manager.problems.get_mut(index) {
                *slot = Some(problem);
            }
            return;
        }
        let (selected, binding) = (self.manager.selected, self.manager.binding);
        self.open_controllers();
        // What the page was editing stays, unwritten assignments included.
        if let Some(slot) = self.manager.documents.get_mut(index) {
            *slot = document;
        }
        self.manager.selected = selected;
        self.manager.binding = binding;
    }

    /// Carries out a command of the controller manager.
    fn manage(&mut self, command: AppCommand) {
        let selected = self.manager.selected;
        let document = selected.and_then(|index| self.manager.documents.get_mut(index));
        match command {
            AppCommand::MidiControllerAdd => {
                let used: Vec<&String> = self
                    .settings
                    .midi
                    .iter()
                    .map(|entry| &entry.input)
                    .collect();
                let Some(input) = self
                    .midi_inputs
                    .iter()
                    .find(|input| !used.contains(input))
                    .or_else(|| self.midi_inputs.first())
                    .cloned()
                else {
                    return;
                };
                if self.settings.midi.len() >= MAX_CONTROLLERS {
                    return;
                }
                let mapping = (1..)
                    .map(|number| PathBuf::from(format!("controller-{number}.toml")))
                    .find(|name| {
                        !self.mapping_path(name).exists()
                            && self
                                .settings
                                .midi
                                .iter()
                                .all(|entry| entry.mapping != *name)
                    })
                    .unwrap_or_else(|| PathBuf::from("controller.toml"));
                if let Err(error) = std::fs::write(self.mapping_path(&mapping), "") {
                    self.log(Level::Warning, &format!("MIDI mapping: {error}"));
                    return;
                }
                self.settings.midi.push(Controller {
                    input,
                    mapping,
                    hid: None,
                });
                self.save_settings();
                self.manager.selected = Some(self.settings.midi.len() - 1);
                self.manager.binding = None;
                self.open_controllers();
            }
            AppCommand::MidiControllerRemove { index } => {
                if index < self.settings.midi.len() {
                    self.settings.midi.remove(index);
                    self.save_settings();
                    self.manager.selected = None;
                    self.manager.binding = None;
                    self.manager.learning = false;
                    self.open_controllers();
                }
            }
            AppCommand::MidiControllerSelect { index } => {
                if index < self.settings.midi.len() {
                    self.manager.selected = Some(index);
                    self.manager.binding = None;
                    self.manager.learning = false;
                }
            }
            AppCommand::MidiInputSet { index, input } => {
                if let Some(entry) = self.settings.midi.get_mut(index) {
                    entry.input = input;
                    entry.hid = None;
                    self.save_settings();
                    self.open_controllers();
                }
            }
            AppCommand::MidiHidSet { index, device } => {
                let Some(device) = self.hid_devices.get(device).cloned() else {
                    return;
                };
                if let Some(entry) = self.settings.midi.get_mut(index) {
                    entry.input = device.name.clone();
                    entry.hid = Some(device);
                    self.save_settings();
                    self.open_controllers();
                }
            }
            AppCommand::MidiMappingImport { index, path } => self.import_mapping(index, &path),
            AppCommand::MidiMappingExport { index, folder } => self.export_mapping(index, &folder),
            AppCommand::MidiBindingSelect { index } => {
                if document.is_some_and(|document| index < document.len()) {
                    self.manager.binding = Some(index);
                }
            }
            AppCommand::MidiBindingAdd { command } => {
                let spec = SPECS.iter().find(|spec| spec.id == command);
                if let (Some(document), Some(spec)) = (document, spec)
                    && let Some(added) = document.add(spec, self.manager.target)
                {
                    // It waits for its control: Learn gives it one.
                    self.manager.binding = Some(added);
                    self.manager.learning = true;
                }
            }
            AppCommand::MidiBindingDuplicate => {
                if let (Some(document), Some(binding)) = (document, self.manager.binding)
                    && let Some(copy) = document.duplicate(binding)
                {
                    self.manager.binding = Some(copy);
                }
            }
            AppCommand::MidiBindingDelete => {
                if let (Some(document), Some(binding)) = (document, self.manager.binding)
                    && document.delete(binding)
                {
                    self.manager.binding = None;
                    self.write_mapping();
                }
            }
            AppCommand::MidiLearnToggle => self.manager.learning = !self.manager.learning,
            AppCommand::MidiTargetSet { deck } => self.manager.target = deck,
            _ => {}
        }
    }

    /// Copies the mapping file at `path` into the folder of the settings and gives it to the
    /// controller at `index`; a mapping with a mistake is refused.
    fn import_mapping(&mut self, index: usize, path: &Path) {
        if index >= self.settings.midi.len() {
            return;
        }
        let document = match Document::read(path).and_then(|document| {
            document.mapping()?;
            Ok(document)
        }) {
            Ok(document) => document,
            Err(problem) => {
                self.log(
                    Level::Warning,
                    &format!("MIDI mapping {}: {problem}", path.display()),
                );
                return;
            }
        };
        let stem = path.file_stem().map_or_else(
            || "mapping".to_owned(),
            |stem| stem.to_string_lossy().into_owned(),
        );
        // A name of its own in the folder of the settings: a file there is never replaced.
        let name = std::iter::once(format!("{stem}.toml"))
            .chain((2..).map(|number| format!("{stem}-{number}.toml")))
            .map(PathBuf::from)
            .find(|name| !self.mapping_path(name).exists())
            .unwrap_or_else(|| PathBuf::from("mapping.toml"));
        if let Err(problem) = document.write(&self.mapping_path(&name)) {
            self.log(Level::Warning, &format!("MIDI mapping: {problem}"));
            return;
        }
        if let Some(entry) = self.settings.midi.get_mut(index) {
            entry.mapping = name;
        }
        self.save_settings();
        self.open_controllers();
    }

    /// Writes the mapping of the controller at `index` into `folder`, never over a file.
    fn export_mapping(&mut self, index: usize, folder: &Path) {
        let (Some(entry), Some(document)) = (
            self.settings.midi.get(index).cloned(),
            self.manager.documents.get(index),
        ) else {
            return;
        };
        let Some(name) = entry.mapping.file_name() else {
            return;
        };
        let target = folder.join(name);
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .and_then(|mut file| {
                use std::io::Write as _;
                file.write_all(document.to_text().as_bytes())
            });
        match written {
            Ok(()) => self.log(
                Level::Info,
                &format!("MIDI mapping exported to {}", target.display()),
            ),
            Err(error) => self.log(
                Level::Warning,
                &format!("MIDI mapping {}: {error}", target.display()),
            ),
        }
    }

    /// The view of the controller manager for the Controllers page.
    fn manager_view(&self) -> ControllerManager {
        let open: Vec<usize> = self.controllers.iter().map(|(index, _)| *index).collect();
        ControllerManager {
            controllers: self
                .settings
                .midi
                .iter()
                .enumerate()
                .map(|(index, entry)| ControllerRow {
                    input: entry
                        .hid
                        .as_ref()
                        .map_or_else(|| entry.input.clone(), midi::hid_label),
                    mapping: entry
                        .mapping
                        .file_name()
                        .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
                    open: open.contains(&index),
                    problem: self.manager.problems.get(index).cloned().flatten(),
                    bindings: self
                        .manager
                        .documents
                        .get(index)
                        .map(Document::rows)
                        .unwrap_or_default(),
                })
                .collect(),
            inputs: self.midi_inputs.clone(),
            hid_devices: self.hid_devices.iter().map(midi::hid_label).collect(),
            selected: self.manager.selected,
            binding: self.manager.binding,
            learning: self.manager.learning,
            target: self.manager.target,
            importable: self.importable.clone(),
        }
    }

    /// Sends the lights of the HID controllers that changed since the last frame.
    fn show_lights(&mut self) {
        if !self.controllers.iter().any(|(_, c)| c.has_lights()) {
            return;
        }
        let snapshot = self.engine.snapshot();
        let mut failed = Vec::new();
        for (_, controller) in &mut self.controllers {
            if controller.show(|source| midi::lit(&snapshot, source)) {
                failed.push(controller.name().to_owned());
            }
        }
        for name in failed {
            self.log(
                Level::Warning,
                &format!("HID `{name}`: its lights cannot be written; they stay as they were"),
            );
        }
    }

    /// Carries out the messages the MIDI controllers sent since the last frame. Returns
    /// whether some may still be waiting.
    fn take_midi(&mut self) -> bool {
        let mut controllers = std::mem::take(&mut self.controllers);
        let mut more = false;
        for (index, controller) in &mut controllers {
            if self.manager.learning && self.manager.selected == Some(*index) {
                // While Learn is on, the messages of the controller name controls instead
                // of acting.
                if let Some(learned) = controller.take_learned() {
                    self.last_midi = Some(Instant::now());
                    let binding = self.manager.binding;
                    if let (Some(document), Some(binding)) =
                        (self.manager.documents.get_mut(*index), binding)
                        && match learned {
                            Learned::Midi(midi) => document.learn(binding, &midi),
                            Learned::Hid(change) => document.learn_hid(binding, change),
                        }
                    {
                        self.manager.pending_write = true;
                    }
                }
                continue;
            }
            controller.end_learning();
            let (actions, taken, left) = controller.take();
            more |= left;
            if taken > 0 {
                self.last_midi = Some(Instant::now());
            }
            for action in actions {
                match action {
                    Action::Engine(command) => {
                        let id = command.id();
                        if let Err(error) = self.run_engine(command)
                            && controller.first_refusal(id)
                        {
                            self.log(
                                Level::Warning,
                                &format!(
                                    "MIDI `{}`: {id}: {error}; not written again",
                                    controller.name()
                                ),
                            );
                        }
                    }
                    Action::App(command) => self.dispatch_app(command),
                }
            }
            if let Some((dropped, oversized)) = controller.losses(Instant::now()) {
                self.log(
                    Level::Warning,
                    &format!(
                        "MIDI `{}`: {dropped} messages lost so far, {oversized} too long",
                        controller.name()
                    ),
                );
            }
        }
        self.controllers = controllers;
        self.show_lights();
        if std::mem::take(&mut self.manager.pending_write) {
            self.write_mapping();
        }
        more
    }

    /// Builds an engine at the sample rate of the settings with the controls where they
    /// stand, and loads again the tracks the decks held. Returns its processor.
    fn rebuild_engine(&mut self) -> Processor {
        // The tracks come back from the collection: what changed last goes there first.
        for (path, kept) in self.keeping.flush() {
            self.browser.keep(path, kept);
        }
        // The input fed the old engine and the clock came from it; the new one gives its own.
        self.close_input();
        self.input_sink = None;
        self.close_clock();
        self.clock_feed = None;
        let snapshot = self.engine.snapshot();
        let rate = self.settings.sample_rate;
        let (engine, processor) = Engine::with_controls_of(rate_of(rate), &self.engine);
        self.engine = engine;
        self.engine_rate = rate;
        for deck in DeckId::ALL {
            let held = &snapshot.decks[deck.index()];
            if let Some(track) = &held.track {
                let path = track.path.clone();
                // A track loaded without its stems comes back without them.
                let command = if held.stem_peaks.is_some() {
                    Command::DeckLoad { deck, path }
                } else {
                    Command::DeckLoadTrack { deck, path }
                };
                self.dispatch(command.into());
            }
        }
        processor
    }

    /// Opens the audio output the settings ask for. `source` is the processor of the
    /// engine when the caller still has it; without one, or when the sample rate of the
    /// settings is not the one the engine runs at, the engine is built again. When no
    /// device can be opened the engine runs on the silent output and the interface says
    /// why.
    fn open_audio(&mut self, source: Option<Source>) {
        self.devices = platter_audio_io::devices();
        self.last_device_scan = Instant::now();
        let request = StreamRequest {
            device: self.settings.device.clone(),
            sample_rate: self.settings.sample_rate,
            buffer_frames: self.settings.buffer_frames,
            routing: self.settings.routing,
        };
        let source = match source {
            Some(source) if self.engine_rate == request.sample_rate => source,
            _ => source_of(self.rebuild_engine()),
        };
        let (output, problem) = match platter_audio_io::prepare(&request) {
            Ok(prepared) => match prepared.start(source) {
                Ok(output) => (Some(output), None),
                Err(failed) => {
                    self.log(Level::Error, &format!("audio: {}", failed.error));
                    let source = match failed.source {
                        Some(source) => source,
                        None => source_of(self.rebuild_engine()),
                    };
                    (self.silent(source), Some(problem_of(&failed.error)))
                }
            },
            Err(error) => {
                self.log(Level::Warning, &format!("audio: {error}"));
                (self.silent(source), Some(problem_of(&error)))
            }
        };
        if let Some(output) = &output {
            let info = output.info();
            self.log(
                Level::Info,
                &format!(
                    "audio: {} Hz, {} channels, {} frames per buffer, playing through a device: {}",
                    info.sample_rate,
                    info.channels,
                    info.buffer_frames,
                    output.is_audible()
                ),
            );
        }
        self.output = output;
        self.problem = problem;
        self.open_input();
        self.open_clock();
    }

    /// The latency of the output that plays: zero for the silent one.
    fn output_latency(&self) -> Duration {
        let latency_ms = self
            .output
            .as_ref()
            .filter(|output| output.is_audible())
            .map_or(0.0, |output| output.info().latency_ms());
        Duration::from_secs_f64((latency_ms / 1_000.0).max(0.0))
    }

    /// The delay of the MIDI clock sent: the latency of the output and the offset of the
    /// settings.
    fn clock_delay(&self) -> Duration {
        clock_sender::signed_delay(self.output_latency(), self.settings.clock.offset_ms)
    }

    /// Opens the MIDI output the settings name for the clock and starts its sender; one that
    /// runs only takes the delay of the output as it now is.
    fn open_clock(&mut self) {
        self.midi_outputs = platter_device_io::outputs().unwrap_or_default();
        let delay = self.clock_delay();
        if let Some(sender) = &self.clock_sender {
            sender.set_delay(delay);
            return;
        }
        let Some(name) = self.settings.clock.output.clone() else {
            return;
        };
        let Some(feed) = self
            .clock_feed
            .take()
            .or_else(|| self.engine.take_clock_feed())
        else {
            self.log(Level::Error, "MIDI clock: the engine has no clock to send");
            return;
        };
        let output = match platter_device_io::Output::open(&name) {
            Ok(output) => output,
            Err(error) => {
                self.log(Level::Warning, &format!("MIDI clock: {error}"));
                self.clock_feed = Some(feed);
                return;
            }
        };
        match ClockSender::start(feed, output, self.engine_rate, delay) {
            Ok(sender) => {
                self.log(Level::Info, &format!("MIDI clock: sending to `{name}`"));
                self.clock_sender = Some(sender);
                // Sending may have been on before the output opened: the devices that follow
                // get a Start on the next beat.
                if self.engine.snapshot().clock.midi_clock {
                    self.dispatch_engine(Command::ClockMidiRestart);
                }
            }
            // The feed went with the thread that could not start: this engine sends no clock.
            Err(error) => self.log(Level::Error, &format!("MIDI clock: {error}")),
        }
    }

    /// Opens the MIDI input the settings name for the clock to follow.
    fn open_clock_input(&mut self) {
        self.clock_input = None;
        self.follower = ClockFollower::new();
        let Some(name) = self.settings.clock.input.clone() else {
            return;
        };
        let base = self.clock_base;
        match platter_device_io::open_clock(&name, CLOCK_QUEUE, move || {
            base.elapsed().as_secs_f64()
        }) {
            Ok(input) => {
                self.log(Level::Info, &format!("MIDI clock: listening to `{name}`"));
                self.clock_input = Some(input);
            }
            Err(error) => self.log(Level::Warning, &format!("MIDI clock: {error}")),
        }
    }

    /// Reads what the clock input received and, while the source is external, brings the
    /// master clock to it: its tempo, and its beat as it will be when the block rendered
    /// next is heard.
    fn follow_clock(&mut self) {
        let Some((_, messages)) = &self.clock_input else {
            return;
        };
        for (time, byte) in messages.take() {
            if let Some(message) = ClockMessage::of(byte) {
                self.follower.take(time, message);
            }
        }
        let now = self.clock_base.elapsed().as_secs_f64();
        // The offset is for the clock sent; a received one is taken as it comes.
        let heard = now + self.output_latency().as_secs_f64();
        if let (Some(bpm), Some(phase)) = (self.follower.bpm(now), self.follower.phase_at(heard))
            && let Err(error) = self.engine.follow_clock(bpm, phase)
        {
            self.log(Level::Warning, &format!("MIDI clock: {error}"));
        }
    }

    fn close_clock(&mut self) {
        if let Some(sender) = self.clock_sender.take() {
            self.clock_feed = sender.stop();
        }
    }

    /// Opens the input device of the settings, if one is chosen, at the sample rate and the
    /// buffer size of the output: `docs/decisions/0040-audio-input.md`.
    fn open_input(&mut self) {
        self.input_devices = platter_audio_io::input_devices();
        self.last_input_scan = Instant::now();
        self.input_problem = None;
        let Some(device) = self.settings.input.device.clone() else {
            return;
        };
        let Some(sink) = self
            .input_sink
            .take()
            .or_else(|| self.engine.take_input_feed().map(sink_of))
        else {
            // The input of this engine was lost with a stream that did not stop cleanly.
            self.log(Level::Error, "input: the engine has no input to feed");
            self.input_problem = Some(AudioProblem::Failed);
            return;
        };
        let (sample_rate, output_frames) = self.output.as_ref().map_or(
            (self.settings.sample_rate, self.settings.buffer_frames),
            |output| (output.info().sample_rate, output.info().buffer_frames),
        );
        let request = InputRequest {
            device,
            sample_rate,
            buffer_frames: self.settings.buffer_frames,
        };
        let prepared = match platter_audio_io::prepare_input(&request) {
            Ok(prepared) => prepared,
            Err(error) => {
                self.log(Level::Warning, &format!("input: {error}"));
                self.input_sink = Some(sink);
                self.input_problem = Some(problem_of(&error));
                return;
            }
        };
        match prepared.start(sink) {
            Ok(input) => {
                let info = input.info();
                let frames = info.buffer_frames.saturating_add(output_frames);
                if let Err(error) = self.engine.set_input_latency(frames as usize) {
                    self.log(Level::Warning, &format!("input: {error}"));
                }
                self.log(
                    Level::Info,
                    &format!(
                        "input: {} Hz, {} channels, {} frames per buffer",
                        info.sample_rate, info.channels, info.buffer_frames
                    ),
                );
                self.input = Some(input);
            }
            Err(failed) => {
                self.log(Level::Error, &format!("input: {}", failed.error));
                self.input_sink = failed.sink;
                self.input_problem = Some(problem_of(&failed.error));
            }
        }
    }

    /// Stops the input, keeping what carries it to the engine for the next one.
    fn close_input(&mut self) {
        if let Some(input) = self.input.take() {
            self.input_sink = input.stop();
            if self.input_sink.is_none() {
                self.log(Level::Warning, "input: the stream did not stop cleanly");
            }
        }
    }

    fn reopen_input(&mut self) {
        self.close_input();
        self.open_input();
    }

    fn silent(&self, source: Source) -> Option<Output> {
        match platter_audio_io::silent(source, self.settings.sample_rate) {
            Ok(output) => Some(output),
            Err(error) => {
                self.log(Level::Error, &format!("audio: {error}"));
                None
            }
        }
    }

    /// Stops the output, keeping the processor when the audio system gives it back, and
    /// opens the output again with the current settings.
    fn reopen_audio(&mut self) {
        // The input opens again with the output, at its rate and buffer size.
        self.close_input();
        let source = self.output.take().and_then(Output::stop);
        self.open_audio(source);
    }

    /// Carries out one command. This is the only way anything in the application changes.
    pub fn dispatch(&mut self, action: Action) {
        match action {
            Action::Engine(command) => {
                let id = command.id();
                if let Err(error) = self.run_engine(command) {
                    self.log(Level::Warning, &format!("{id}: {error}"));
                }
            }
            Action::App(command) => self.dispatch_app(command),
        }
    }

    fn dispatch_engine(&mut self, command: Command) {
        let id = command.id();
        if let Err(error) = self.engine.dispatch(command) {
            self.log(Level::Warning, &format!("{id}: {error}"));
        }
    }

    /// Brings the mixer of the engine to the settings of the Mixer page.
    fn apply_mixer_settings(&mut self) {
        let mixer = self.engine.snapshot().mixer;
        let settings = &self.settings;
        let mut commands = vec![
            Command::MixerModeSet {
                mode: settings.mixer_mode,
            },
            Command::MixerCrossfaderFadeBeatsSet {
                beats: f64::from(settings.fade_beats),
            },
            Command::MixerEqModelSet {
                model: settings.eq_model,
            },
            Command::MixerFilterModelSet {
                model: settings.filter_model,
            },
            Command::GlobalSyncModeSet {
                mode: settings.sync_mode,
            },
            Command::MasterMaximiserDriveSet {
                db: settings.maximiser.drive_db,
            },
            Command::MasterMaximiserCeilingSet {
                db: settings.maximiser.ceiling_db,
            },
            Command::MasterMaximiserReleaseSet {
                ms: settings.maximiser.release_ms,
            },
        ];
        commands.extend(DeckId::ALL.map(|deck| Command::DeckTempoRangeSet {
            deck,
            percent: settings.tempo_range,
        }));
        commands.push(Command::ClockSourceSet {
            external: settings.clock.external,
        });
        let input = &settings.input;
        commands.push(Command::MixerAuxSet {
            level: input.aux_level,
        });
        commands.extend(
            InputTarget::ALL
                .into_iter()
                .zip(input.routes)
                .map(|(target, source)| Command::InputRoutingSet { target, source }),
        );
        commands.extend(DeckId::ALL.map(|deck| Command::DeckTypeSet {
            deck,
            kind: if input.live[deck.index()] {
                DeckKind::Live
            } else {
                DeckKind::Track
            },
        }));
        for (now, wanted, toggle) in [
            (
                mixer.autogain,
                settings.autogain,
                Command::MixerAutogainToggle,
            ),
            (
                mixer.external_eq_gain,
                settings.external_eq_gain,
                Command::MixerExternalEqGainToggle,
            ),
            (
                mixer.external_master_volume,
                settings.external_master_volume,
                Command::MixerExternalMasterVolumeToggle,
            ),
            (
                self.engine.snapshot().load_marker,
                settings.load_marker,
                Command::GlobalLoadMarkerToggle,
            ),
            (
                self.engine.snapshot().fade_markers,
                settings.fade_markers,
                Command::GlobalFadeMarkersToggle,
            ),
            (
                self.engine.snapshot().remix_one_shot_unquantized,
                settings.remix_one_shot_unquantized,
                Command::RemixOneShotQuantizeToggle,
            ),
            (
                self.engine.snapshot().remix_autogain,
                settings.remix_autogain,
                Command::RemixAutogainToggle,
            ),
            (
                mixer.maximiser.on,
                settings.maximiser.on,
                Command::MasterLimiterToggle,
            ),
            (
                self.engine.snapshot().clock.midi_clock,
                settings.clock.send,
                Command::ClockMidiSendToggle,
            ),
        ] {
            if now != wanted {
                commands.push(toggle);
            }
        }
        for command in commands {
            self.dispatch_engine(command);
        }
    }

    /// Keeps the settings of the Decks, Remix Decks and Mixer pages as the engine has them, whatever
    /// changed them: the page, a shortcut or a controller.
    fn keep_mixer_settings(&mut self) {
        let snapshot = self.engine.snapshot();
        let mixer = snapshot.mixer;
        let kept = Settings {
            sync_mode: snapshot.clock.sync_mode,
            mixer_mode: mixer.mode,
            eq_model: mixer.eq_model,
            filter_model: mixer.filter_model,
            autogain: mixer.autogain,
            external_eq_gain: mixer.external_eq_gain,
            external_master_volume: mixer.external_master_volume,
            // A length set by a command between whole beats is saved to the nearest one.
            fade_beats: mixer.fade_beats.round() as u32,
            maximiser: mixer.maximiser,
            load_marker: snapshot.load_marker,
            fade_markers: snapshot.fade_markers,
            remix_one_shot_unquantized: snapshot.remix_one_shot_unquantized,
            remix_autogain: snapshot.remix_autogain,
            ..self.settings.clone()
        };
        if kept != self.settings {
            self.settings = kept;
            self.save_settings();
        }
    }

    /// Keeps the input routing, the type of each deck and the level of the auxiliary input
    /// as the engine has them; `save` writes the file at once.
    fn keep_input_settings(&mut self, save: bool) {
        let snapshot = self.engine.snapshot();
        let kept = InputSettings {
            device: self.settings.input.device.clone(),
            routes: snapshot.mixer.input_routes,
            // A remix deck is not kept: its grid is not either (`docs/behavior/remix-deck.md`).
            live: DeckId::ALL
                .map(|deck| snapshot.decks[deck.index()].controls.kind == DeckKind::Live),
            aux_level: snapshot.mixer.aux_level,
        };
        if kept != self.settings.input {
            self.settings.input = kept;
            if save {
                self.save_settings();
            }
        }
    }

    /// Answers the messages of the MCP client: `docs/behavior/mcp.md`.
    pub fn serve_mcp(&mut self, requests: Receiver<crate::mcp::Request>) {
        let server = Server {
            name: "platter".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        };
        self.mcp = Some((requests, server));
    }

    fn answer_mcp(&mut self) {
        let Some((requests, server)) = self.mcp.take() else {
            return;
        };
        while let Ok(request) = requests.try_recv() {
            let answer = server.handle(&request.line, &mut McpHost(self));
            // The reader may have given up waiting; then nobody takes the answer.
            let _ = request.reply.send(answer);
        }
        self.mcp = Some((requests, server));
    }

    fn run_engine(&mut self, command: Command) -> Result<(), EngineError> {
        // A deck that stops being a remix deck has no set left to save: auto-save would keep
        // what the deck holds next over the set.
        if let Command::DeckTypeSet { deck, kind } = &command
            && *kind != DeckKind::Remix
        {
            self.remix_sets.left(*deck);
        }
        match &command {
            // The rules of loading of the Decks page: a playing deck takes no track.
            Command::DeckLoad { deck, path }
            | Command::DeckLoadTrack { deck, path }
            | Command::DeckLoadStems { deck, path, .. }
                if self.settings.load_stopped_only
                    && self.engine.snapshot().decks[deck.index()].playing =>
            {
                self.log(
                    Level::Info,
                    &format!(
                        "deck {} plays: {} is not loaded",
                        deck.letter(),
                        path.display()
                    ),
                );
                return Ok(());
            }
            Command::DeckLoad { deck, .. }
            | Command::DeckLoadTrack { deck, .. }
            | Command::DeckLoadStems { deck, .. } => self.notices[deck.index()] = None,
            Command::MixerCrossfaderCurveSet { curve }
                if self.settings.crossfader_curve != *curve =>
            {
                self.settings.crossfader_curve = *curve;
                self.save_settings();
            }
            _ => {}
        }
        let mixer_setting = matches!(
            command,
            Command::MixerModeSet { .. }
                | Command::MixerAutogainToggle
                | Command::MixerExternalEqGainToggle
                | Command::MixerExternalMasterVolumeToggle
                | Command::MixerCrossfaderFadeBeatsSet { .. }
                | Command::MixerEqModelSet { .. }
                | Command::MixerFilterModelSet { .. }
                | Command::GlobalSyncModeSet { .. }
                | Command::GlobalLoadMarkerToggle
                | Command::GlobalFadeMarkersToggle
                | Command::RemixOneShotQuantizeToggle
                | Command::RemixAutogainToggle
                | Command::MasterLimiterToggle
                | Command::MasterMaximiserDriveSet { .. }
                | Command::MasterMaximiserCeilingSet { .. }
                | Command::MasterMaximiserReleaseSet { .. }
        );
        // The level of the auxiliary input is a knob: saved at exit, like those of the effects.
        let input_setting = match command {
            Command::InputRoutingSet { .. } | Command::DeckTypeSet { .. } => Some(true),
            Command::MixerAuxSet { .. } => Some(false),
            _ => None,
        };
        let clock_setting = matches!(
            command,
            Command::ClockMidiSendToggle | Command::ClockSourceSet { .. }
        );
        let effect = crate::effects_config::saved_at_once(command.id());
        self.engine.dispatch(command)?;
        if mixer_setting {
            self.keep_mixer_settings();
        }
        if let Some(save) = input_setting {
            self.keep_input_settings(save);
        }
        if clock_setting {
            let clock = self.engine.snapshot().clock;
            if (clock.midi_clock, clock.external)
                != (self.settings.clock.send, self.settings.clock.external)
            {
                self.settings.clock.send = clock.midi_clock;
                self.settings.clock.external = clock.external;
                self.save_settings();
            }
        }
        if let Some(at_once) = effect {
            self.settings.effects = crate::effects_config::kept(&self.engine.snapshot().effects);
            if at_once {
                self.save_settings();
            }
        }
        Ok(())
    }

    fn dispatch_app(&mut self, command: AppCommand) {
        self.shell.apply(&command);
        let folder_before = self.browser.current().map(PathBuf::from);
        if let Some(follow_up) = self.browser.apply(&command) {
            self.dispatch(follow_up);
        }
        let folder = self.browser.current().map(PathBuf::from);
        if folder != folder_before {
            self.settings.folder = folder;
            self.save_settings();
        }
        match command {
            AppCommand::RemixSetSave { deck, ref name } => self.save_remix_set(deck, name),
            AppCommand::RemixSetDelete { set } => self.forget_remix_set(set),
            AppCommand::BrowserStemsGenerate => {
                if let Some((track, path, name)) = self.browser.selected_collection_track()
                    && let Err(why) = self.separation.start(track, path, name)
                {
                    self.log(Level::Warning, &format!("stems: {why}"));
                }
            }
            AppCommand::BrowserStemsCancel => self.separation.cancel(),
            AppCommand::StemsModelInstall { ref path } => match self.separation.install(path) {
                Ok(()) => self.log(Level::Info, "stems: installing the separation model"),
                Err(why) => self.log(Level::Warning, &format!("stems: {why}")),
            },
            AppCommand::SettingsOpen { .. } => {
                // The page lists the devices: look for them now, not when it was last open.
                self.devices = platter_audio_io::devices();
                self.last_device_scan = Instant::now();
                self.input_devices = platter_audio_io::input_devices();
                self.last_input_scan = Instant::now();
                self.midi_outputs = platter_device_io::outputs().unwrap_or_default();
                self.scan_midi();
                // A port of the clock that could not be opened may be there now.
                if self.clock_sender.is_none() {
                    self.open_clock();
                }
                if self.clock_input.is_none() {
                    self.open_clock_input();
                }
            }
            AppCommand::ClockMidiOutputSet { port } => {
                // Choosing again an output that could not be opened tries it again.
                if self.settings.clock.output != port || self.clock_sender.is_none() {
                    self.settings.clock.output = port;
                    self.save_settings();
                    self.close_clock();
                    self.open_clock();
                }
            }
            AppCommand::ClockMidiInputSet { port } => {
                if self.settings.clock.input != port || self.clock_input.is_none() {
                    self.settings.clock.input = port;
                    self.save_settings();
                    self.open_clock_input();
                }
            }
            AppCommand::ClockMidiOffsetSet { ms } => {
                if ms.abs() <= config::MAX_CLOCK_OFFSET_MS && ms != self.settings.clock.offset_ms {
                    self.settings.clock.offset_ms = ms;
                    self.save_settings();
                    if let Some(sender) = &self.clock_sender {
                        sender.set_delay(self.clock_delay());
                    }
                }
            }
            AppCommand::InputDeviceSet { device } => {
                if self.settings.input.device != device {
                    self.settings.input.device = device;
                    self.save_settings();
                    self.reopen_input();
                }
            }
            AppCommand::MidiControllerAdd
            | AppCommand::MidiControllerRemove { .. }
            | AppCommand::MidiControllerSelect { .. }
            | AppCommand::MidiInputSet { .. }
            | AppCommand::MidiHidSet { .. }
            | AppCommand::MidiMappingImport { .. }
            | AppCommand::MidiMappingExport { .. }
            | AppCommand::MidiBindingSelect { .. }
            | AppCommand::MidiBindingAdd { .. }
            | AppCommand::MidiBindingDuplicate
            | AppCommand::MidiBindingDelete
            | AppCommand::MidiLearnToggle
            | AppCommand::MidiTargetSet { .. } => {
                self.manage(command);
                self.scan_midi();
            }
            AppCommand::AudioDeviceSet { device } => {
                self.change_audio(|settings| settings.device = device)
            }
            AppCommand::AudioSampleRateSet { hz } => {
                if SAMPLE_RATES.contains(&hz) {
                    self.change_audio(|settings| settings.sample_rate = hz);
                }
            }
            AppCommand::AudioBufferSet { frames } => {
                if BUFFER_SIZES.contains(&frames) {
                    self.change_audio(|settings| settings.buffer_frames = frames);
                }
            }
            AppCommand::AudioRoutingSet { slot, output } => self.change_audio(|settings| {
                let routing = &mut settings.routing;
                match slot.index() {
                    0 => routing.master[0] = output,
                    1 => routing.master[1] = output,
                    2 => routing.headphones[0] = output,
                    _ => routing.headphones[1] = output,
                }
            }),
            AppCommand::AudioDropoutsReset => {
                if let Some(output) = &self.output {
                    output.stats().reset_dropouts();
                }
            }
            AppCommand::LanguageSet { language } => {
                if self.set_language(language) {
                    self.settings.language = language;
                    self.save_settings();
                }
            }
            AppCommand::SettingsRestoreDefaults => self.restore_defaults(),
            AppCommand::KeymapOpen => self.open_keymap(),
            AppCommand::FullscreenToggle => self.fullscreen_wanted = Some(!self.fullscreen),
            AppCommand::FullscreenAtStartToggle => {
                self.settings.fullscreen_at_start = !self.settings.fullscreen_at_start;
                self.save_settings();
            }
            AppCommand::DeckSizeSet { size } => {
                self.change_layout(|layouts| layouts.change(|arrangement| arrangement.size = size));
            }
            AppCommand::DeckLayoutSet { layout } => {
                self.change_layout(|layouts| {
                    layouts.change(|arrangement| arrangement.decks = layout)
                });
            }
            AppCommand::LayoutSelect { index } => {
                self.change_layout(|layouts| layouts.select(index));
            }
            AppCommand::LayoutDuplicate => {
                let base = self.layout_name();
                self.change_layout(|layouts| layouts.duplicate(&base));
            }
            AppCommand::LayoutRename { name } => {
                self.change_layout(|layouts| layouts.rename(&name));
            }
            AppCommand::LayoutDelete => self.change_layout(Layouts::delete),
            AppCommand::LayoutMoveUp => self.change_layout(|layouts| layouts.shift(true)),
            AppCommand::LayoutMoveDown => self.change_layout(|layouts| layouts.shift(false)),
            AppCommand::LayoutZoneToggle { zone } => {
                self.change_layout(|layouts| {
                    layouts.change(|arrangement| match zone {
                        Zone::Effects => arrangement.effects = !arrangement.effects,
                        Zone::Mixer => arrangement.mixer = !arrangement.mixer,
                        Zone::Lanes => arrangement.lanes = !arrangement.lanes,
                    })
                });
            }
            AppCommand::WaveColourSet { mode } => {
                self.settings.wave_colour = mode;
                self.save_settings();
            }
            AppCommand::EffectUnitsSet { units } => {
                self.settings.effect_units = units;
                self.fx_panels = [FxUnit::ALL[0], FxUnit::ALL[1]];
                self.save_settings();
            }
            AppCommand::FxPanelShow { unit } => {
                if self.settings.effect_units == EffectUnits::Four {
                    self.fx_panels[fx_panel_of(unit)] = unit;
                }
            }
            AppCommand::TempoRangeSet { percent } => {
                if TEMPO_RANGE_PERCENTS.contains(&percent) {
                    self.settings.tempo_range = percent;
                    for deck in DeckId::ALL {
                        self.dispatch(Command::DeckTempoRangeSet { deck, percent }.into());
                    }
                    self.save_settings();
                }
            }
            AppCommand::TooltipsToggle => {
                self.settings.tooltips = !self.settings.tooltips;
                self.save_settings();
            }
            AppCommand::BrowserColumnToggle { .. } => {
                self.settings.columns = self.browser.columns().to_vec();
                self.save_settings();
            }
            AppCommand::RecorderFolderSet { path } => {
                if !path.as_os_str().is_empty() {
                    self.settings.recording_folder = Some(path);
                    self.apply_recorder();
                }
            }
            AppCommand::RecorderFolderReset => {
                self.settings.recording_folder = None;
                self.apply_recorder();
            }
            AppCommand::RecorderPrefixSet { prefix } => {
                self.settings.recording_prefix = config::recording_prefix(&prefix);
                self.apply_recorder();
            }
            AppCommand::RecorderSplitSet { megabytes } => {
                self.settings.recording_split = megabytes;
                self.apply_recorder();
            }
            AppCommand::LoopDecaySet { percent } => {
                self.settings.loop_decay = percent.min(100);
                self.apply_loop_decay();
                self.save_settings();
            }
            command @ (AppCommand::BroadcastHostSet { .. }
            | AppCommand::BroadcastPortSet { .. }
            | AppCommand::BroadcastMountSet { .. }
            | AppCommand::BroadcastUserSet { .. }
            | AppCommand::BroadcastPasswordSet { .. }
            | AppCommand::BroadcastBitrateSet { .. }
            | AppCommand::BroadcastNameSet { .. }
            | AppCommand::BroadcastDescriptionSet { .. }
            | AppCommand::BroadcastGenreSet { .. }
            | AppCommand::BroadcastUrlSet { .. }
            | AppCommand::BroadcastPublicToggle) => self.broadcast_command(command),
            AppCommand::MusicFolderAdd { path } => {
                if !path.as_os_str().is_empty()
                    && !self.settings.music_folders.contains(&path)
                    && self.settings.music_folders.len() < MAX_MUSIC_FOLDERS
                {
                    self.settings.music_folders.push(path);
                    self.music_folder = Some(self.settings.music_folders.len() - 1);
                    self.save_settings();
                }
            }
            AppCommand::MusicFolderRemove { index } => {
                if index < self.settings.music_folders.len() {
                    self.settings.music_folders.remove(index);
                    self.music_folder = None;
                    self.save_settings();
                }
            }
            AppCommand::MusicFolderSelect { index } => self.music_folder = Some(index),
            AppCommand::ImportAtStartToggle => {
                self.settings.import_at_start = !self.settings.import_at_start;
                self.save_settings();
            }
            AppCommand::RemixSetAutoSaveToggle => {
                self.settings.remix_auto_save = !self.settings.remix_auto_save;
                self.save_settings();
            }
            AppCommand::CheckAtStartToggle => {
                self.settings.check_at_start = !self.settings.check_at_start;
                self.save_settings();
            }
            AppCommand::LoadStoppedOnlyToggle => {
                self.settings.load_stopped_only = !self.settings.load_stopped_only;
                self.save_settings();
            }
            AppCommand::KeyLockThreadsToggle => {
                self.settings.key_lock_threads = !self.settings.key_lock_threads;
                self.apply_key_lock_threads();
                self.save_settings();
            }
            AppCommand::AnalysisRangeSet { min, max } => {
                match TempoRange::new(f64::from(min), f64::from(max)) {
                    Ok(range) => {
                        self.settings.bpm_range = range;
                        self.background.range.set(range);
                        self.save_settings();
                    }
                    Err(error) => self.log(
                        Level::Warning,
                        &format!("range of tempos {min} to {max} refused: {error}"),
                    ),
                }
            }
            AppCommand::KeyNotationSet { notation } => {
                self.settings.key_notation = notation;
                self.save_settings();
            }
            AppCommand::TagWritingSet { mode } => {
                self.settings.tag_writing = mode;
                self.apply_tag_writing();
                self.save_settings();
            }
            AppCommand::MinPlaytimeSet { seconds } => {
                self.settings.min_playtime = seconds.clamp(MIN_PLAYTIME, MAX_PLAYTIME);
                self.play_clock.set_minimum(self.settings.min_playtime);
                self.save_settings();
            }
            AppCommand::DeckNoticeDismiss { deck } => self.notices[deck.index()] = None,
            _ => {}
        }
    }

    /// Changes the audio settings, saves them and opens the output again when they differ.
    fn change_audio(&mut self, change: impl FnOnce(&mut Settings)) {
        let before = self.settings.clone();
        change(&mut self.settings);
        if self.settings != before {
            self.save_settings();
            self.reopen_audio();
        }
    }

    /// Switches the texts of the interface, and the name of the home folder in the file
    /// selector with them. Returns whether the language could be loaded.
    fn set_language(&mut self, language: Language) -> bool {
        if let Err(error) = self.shell.set_language(language) {
            self.log(Level::Error, &error.to_string());
            return false;
        }
        if let Some(home) = config::home_dir() {
            let name = self.shell.texts().get("browser.home").to_owned();
            self.browser.rename_root(&home, &name);
        }
        true
    }

    /// Tells the collection and the analysis in the background what to write into the files.
    fn apply_tag_writing(&mut self) {
        let mode = self.settings.tag_writing;
        self.browser.set_tag_writing(mode);
        if let Ok(mut shared) = self.background.tag_writing.lock() {
            *shared = mode;
        }
    }

    fn restore_defaults(&mut self) {
        // Where the file selector stands, its roots and the MIDI controllers are not settings
        // of these pages.
        self.fx_panels = [FxUnit::ALL[0], FxUnit::ALL[1]];
        self.settings = Settings {
            folder: self.settings.folder.clone(),
            roots: self.settings.roots.clone(),
            midi: self.settings.midi.clone(),
            // The personal layouts are the user's work, not settings: they stay, and Mixing
            // becomes active.
            layouts: Layouts {
                personal: self.settings.layouts.personal.clone(),
                active: 0,
            },
            ..Settings::default()
        };
        self.save_settings();
        self.play_clock.set_minimum(self.settings.min_playtime);
        self.apply_tag_writing();
        self.set_language(self.settings.language);
        let curve = self.settings.crossfader_curve;
        self.dispatch(Command::MixerCrossfaderCurveSet { curve }.into());
        self.apply_mixer_settings();
        self.apply_recorder();
        self.broadcast_password = platter_engine::Password::default();
        self.apply_broadcast();
        self.close_clock();
        self.open_clock_input();
        self.reopen_audio();
    }

    /// Opens the shortcut file in the program the system uses for it.
    fn open_keymap(&mut self) {
        let Some(path) = self.folder.as_ref().map(|folder| folder.join(KEYMAP_FILE)) else {
            return;
        };
        let program = if cfg!(windows) {
            "explorer"
        } else if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        if let Err(error) = std::process::Command::new(program).arg(&path).spawn() {
            self.log(
                Level::Warning,
                &format!("cannot open the shortcut file: {error}"),
            );
        }
    }

    /// Gives the decks the time since the last frame and sends the tracks that have just
    /// counted as played to the library; tells the browser of a track a deck has just loaded.
    fn count_played(&mut self) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_play_check).as_secs_f64();
        self.last_play_check = now;
        let unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| {
                i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
            });
        let snapshot = self.engine.snapshot();
        let decks = DeckId::ALL.map(|deck| {
            let state = &snapshot.decks[deck.index()];
            (
                state.track.as_ref().map(|track| track.path.as_path()),
                state.playing,
            )
        });
        for played in self.play_clock.advance(decks, elapsed, unix) {
            self.browser.played(played);
        }
        for (known, deck) in self.deck_tracks.iter_mut().zip(&snapshot.decks) {
            let path = deck.track.as_ref().map(|track| &track.path);
            if known.as_ref() != path {
                *known = path.cloned();
                if let Some(path) = path {
                    self.browser.loaded(path.clone());
                }
            }
        }
        for (path, kept) in self.keeping.observe(&snapshot.decks, now) {
            self.browser.keep(path, kept);
        }
        self.browser.set_deck_tracks(
            snapshot
                .decks
                .each_ref()
                .map(|deck| deck.track.as_ref().map(|track| track.path.clone())),
        );
        // The analysis in the background leaves the decks alone while they load and analyse,
        // and leaves their tracks to them.
        let busy = snapshot
            .decks
            .iter()
            .any(|deck| deck.loading || deck.analysing);
        self.background.pause.store(busy, Ordering::Relaxed);
        if let Ok(mut held) = self.background.held.lock() {
            *held = snapshot
                .decks
                .iter()
                .filter_map(|deck| Some(deck.track.as_ref()?.path.clone()))
                .collect();
        }
    }

    /// Keeps the cells of `deck` that have a file as the remix set `name`:
    /// `docs/behavior/remix-deck.md`, *Remix sets*.
    fn save_remix_set(&mut self, deck: DeckId, name: &str) {
        let kept = crate::remix_sets::kept_cells(&self.engine.snapshot().decks[deck.index()].remix);
        if kept.without_file > 0 {
            self.log(
                Level::Warning,
                &format!(
                    "remix set {name}: {} captured samples have no file and are left out",
                    kept.without_file
                ),
            );
        }
        if kept.loading > 0 {
            self.log(
                Level::Warning,
                &format!(
                    "remix set {name}: {} cells still loading are left out",
                    kept.loading
                ),
            );
        }
        self.remix_sets.saved(deck, name, kept.cells.clone());
        self.browser.save_remix_set(name.to_owned(), kept.cells);
    }

    /// Loads a remix set read from the library into `deck`.
    fn load_remix_set(&mut self, deck: DeckId, set: &RemixSet) {
        for command in crate::remix_sets::load_commands(deck, set) {
            self.dispatch(Action::Engine(command));
        }
        self.remix_sets.loaded(deck, &set.name);
    }

    /// The decks that saved or loaded the set `set` forget it, so auto-save does not bring a
    /// deleted set back.
    fn forget_remix_set(&mut self, set: RemixSetId) {
        if let Some(row) = self
            .browser
            .view()
            .collection
            .and_then(|collection| collection.remix_sets.into_iter().find(|row| row.id == set))
        {
            self.remix_sets.deleted(&row.name);
        }
    }

    /// Saves again the set of each remix deck whose cells changed, while the preference asks
    /// for it; `closing` saves what has not settled yet too.
    fn auto_save_remix_sets(&mut self, closing: bool) {
        if !self.settings.remix_auto_save {
            return;
        }
        let now = Instant::now();
        let snapshot = self.engine.snapshot();
        for deck in DeckId::ALL {
            let state = &snapshot.decks[deck.index()];
            if state.controls.kind != DeckKind::Remix {
                continue;
            }
            let kept = crate::remix_sets::kept_cells(&state.remix);
            if let Some((name, cells)) = self.remix_sets.due(deck, &kept, now, closing) {
                self.browser.save_remix_set(name, cells);
            }
        }
    }

    /// Takes in what happened in the background since the last frame.
    fn poll(&mut self) {
        if let Some((deck, set)) = self.browser.take_loaded_set() {
            self.load_remix_set(deck, &set);
        }
        self.auto_save_remix_sets(false);
        for why in self.browser.take_unwritten() {
            self.log(Level::Warning, &format!("cannot write the tags of {why}"));
        }
        for why in self.browser.take_unattached() {
            self.log(Level::Warning, &format!("no stems attached: {why}"));
        }
        for finished in self.separation.poll() {
            match finished {
                crate::separation::Finished::Separated { track, folder } => {
                    self.log(
                        Level::Info,
                        &format!("stems written to {}", folder.display()),
                    );
                    self.browser.attach_stems_to(track, folder);
                }
                crate::separation::Finished::Failed(why) => {
                    self.log(Level::Warning, &format!("stems: {why}"));
                }
                crate::separation::Finished::Installed => {
                    self.log(Level::Info, "stems: the separation model is installed");
                }
                crate::separation::Finished::InstallFailed(why) => {
                    self.log(
                        Level::Warning,
                        &format!("stems: the model was not installed: {why}"),
                    );
                }
            }
        }
        self.browser
            .set_separation(self.separation.status(), self.separation.model_installed());
        while let Ok(report) = self.background_reports.try_recv() {
            match report {
                background::Report::Progress { done, total } => self
                    .browser
                    .set_analysis(Some(AnalysisStatus { done, total }), None),
                background::Report::Idle => self.browser.set_analysis(None, None),
                background::Report::NotWritten(why) => {
                    self.log(Level::Warning, &format!("cannot write the tags of {why}"));
                }
                background::Report::Stopped(why) => {
                    self.log(Level::Warning, &format!("the analysis stopped: {why}"));
                    self.browser.set_analysis(None, Some(why));
                }
            }
        }
        while let Ok(error) = self.backup_failure.try_recv() {
            self.log(
                Level::Warning,
                &format!("cannot back up the library: {error}"),
            );
        }
        for event in self.engine.poll() {
            match event {
                Event::Loaded { deck, .. } => self.notices[deck.index()] = None,
                Event::LoadFailed { deck, message } => {
                    self.notices[deck.index()] = Some(DeckNotice::LoadFailed);
                    self.log(
                        Level::Warning,
                        &format!("deck {}: {message}", deck.letter()),
                    );
                }
                Event::StemsFailed { deck, message } => {
                    self.notices[deck.index()] = Some(DeckNotice::StemsFailed);
                    self.log(
                        Level::Warning,
                        &format!("deck {}: stems: {message}", deck.letter()),
                    );
                }
                Event::RemixLoadFailed { deck, at, message } => {
                    self.log(
                        Level::Warning,
                        &format!(
                            "deck {}, slot {}, cell {}: {message}",
                            deck.letter(),
                            at.slot + 1,
                            at.cell + 1
                        ),
                    );
                }
                Event::PreviewFailed { message } => {
                    self.log(Level::Warning, &format!("preview: {message}"));
                }
                event @ (Event::Recorded { .. } | Event::RecordingFailed { .. }) => {
                    self.log_recording(&event);
                }
                Event::BroadcastFailed { message } => {
                    self.log(Level::Warning, &format!("broadcast: {message}"));
                }
            }
        }
        self.browser.poll();
        self.start_library();
        self.count_played();
        let lost = self
            .output
            .as_ref()
            .is_some_and(|output| output.stats().is_lost());
        // Without a device, look again now and then: one may have been plugged in.
        let retry = self.problem.is_some() && self.last_device_scan.elapsed() > DEVICE_RETRY;
        if lost {
            self.log(Level::Warning, "audio: the device went away");
            self.reopen_audio();
        } else if retry {
            self.last_device_scan = Instant::now();
            let devices = platter_audio_io::devices();
            // Try again when the devices changed, or when the one wanted was only busy.
            let worth_trying = devices != self.devices || self.problem == Some(AudioProblem::Busy);
            self.devices = devices;
            if worth_trying {
                self.reopen_audio();
            }
        }
        self.watch_input();
        self.follow_clock();
        if self.clock_sender.as_ref().is_some_and(ClockSender::is_gone) {
            self.log(Level::Warning, "MIDI clock: the output went away");
            self.close_clock();
        }
    }

    /// Opens again an input whose stream ended, and the one the settings name when the input
    /// devices change or the device was only busy.
    fn watch_input(&mut self) {
        if self
            .input
            .as_ref()
            .is_some_and(|input| input.stats().is_lost())
        {
            // As with the output, try once at once: a stream the system ended while its device
            // is still there opens again; a device that is gone waits for the list to change.
            self.log(Level::Warning, "input: the device went away");
            self.reopen_input();
            return;
        }
        let waiting = self.input.is_none() && self.settings.input.device.is_some();
        if waiting && self.last_input_scan.elapsed() > DEVICE_RETRY {
            self.last_input_scan = Instant::now();
            let devices = platter_audio_io::input_devices();
            let worth_trying =
                devices != self.input_devices || self.input_problem == Some(AudioProblem::Busy);
            self.input_devices = devices;
            if worth_trying {
                self.open_input();
            }
        }
    }

    fn audio_view(&self) -> AudioView {
        let stream = self
            .output
            .as_ref()
            .filter(|output| output.is_audible())
            .map(|output| {
                let info = output.info();
                StreamView {
                    kind: match info.kind {
                        DeviceKind::BuiltIn => OutputKind::BuiltIn,
                        DeviceKind::Usb => OutputKind::Usb,
                        DeviceKind::Bluetooth => OutputKind::Bluetooth,
                        DeviceKind::Other => OutputKind::Other,
                    },
                    sample_rate: info.sample_rate,
                    channels: info.channels,
                    buffer_frames: info.buffer_frames,
                    latency_ms: info.latency_ms(),
                    load: output.stats().load(),
                    dropouts: output.stats().dropouts(),
                    headphones: info.headphones,
                }
            });
        AudioView {
            state: match stream {
                Some(stream) => AudioState::Running(stream),
                None => AudioState::Stopped(self.problem.unwrap_or(AudioProblem::Failed)),
            },
            devices: self
                .devices
                .iter()
                .map(|device| DeviceView {
                    name: device.name.clone(),
                    outputs: device.outputs,
                    inputs: device.inputs,
                    sample_rates: device.sample_rates.clone(),
                })
                .collect(),
            sample_rates: SAMPLE_RATES.to_vec(),
            buffer_sizes: BUFFER_SIZES.to_vec(),
            inputs: self
                .input_devices
                .iter()
                .map(|device| DeviceView {
                    name: device.name.clone(),
                    outputs: device.outputs,
                    inputs: device.inputs,
                    sample_rates: device.sample_rates.clone(),
                })
                .collect(),
            input: match (&self.input, self.settings.input.device.is_some()) {
                (Some(input), _) => InputState::Running {
                    channels: input.info().channels,
                },
                (None, false) => InputState::Off,
                (None, true) => {
                    InputState::Stopped(self.input_problem.unwrap_or(AudioProblem::Failed))
                }
            },
        }
    }

    fn settings_view(&self) -> SettingsView {
        let routing = self.settings.routing;
        let arrangement = self.settings.layouts.arrangement();
        SettingsView {
            device: self.settings.device.clone(),
            input_device: self.settings.input.device.clone(),
            clock_outputs: self.midi_outputs.clone(),
            clock_output: self.settings.clock.output.clone(),
            clock_output_open: self.clock_sender.is_some(),
            clock_offset_ms: self.settings.clock.offset_ms,
            clock_inputs: self.midi_inputs.clone(),
            clock_input: self.settings.clock.input.clone(),
            clock_input_open: self.clock_input.is_some(),
            clock_received: self
                .follower
                .bpm(self.clock_base.elapsed().as_secs_f64())
                .map(|bpm| (bpm * 10.0).round() as u32),
            sample_rate: self.settings.sample_rate,
            buffer_frames: self.settings.buffer_frames,
            routing: [
                routing.master[0],
                routing.master[1],
                routing.headphones[0],
                routing.headphones[1],
            ],
            language: self.settings.language,
            fullscreen: self.fullscreen,
            tooltips: self.settings.tooltips,
            fullscreen_at_start: self.settings.fullscreen_at_start,
            tempo_range: self.settings.tempo_range,
            deck_size: arrangement.size,
            deck_layout: arrangement.decks,
            layouts: self.settings.layouts.clone(),
            shown: Shown {
                effects: arrangement.effects,
                mixer: arrangement.mixer,
                lanes: arrangement.has_lanes(),
                single: arrangement.single,
            },
            wave_colour: self.settings.wave_colour,
            effect_units: self.settings.effect_units,
            fx_panels: match self.settings.effect_units {
                EffectUnits::Two => [FxUnit::ALL[0], FxUnit::ALL[1]],
                EffectUnits::Four => self.fx_panels,
            },
            settings_file: SETTINGS_FILE.to_owned(),
            keymap_file: KEYMAP_FILE.to_owned(),
            library_file: LIBRARY_FILE.to_owned(),
            min_playtime: self.settings.min_playtime,
            key_notation: self.settings.key_notation,
            bpm_range: (
                self.settings.bpm_range.min().round() as u32,
                self.settings.bpm_range.max().round() as u32,
            ),
            load_stopped_only: self.settings.load_stopped_only,
            key_lock_threads: self.settings.key_lock_threads,
            recording_folder: self
                .recordings()
                .map(|folder| folder.display().to_string())
                .unwrap_or_default(),
            recording_folder_chosen: self.settings.recording_folder.is_some(),
            recording_prefix: self.settings.recording_prefix.clone(),
            recording_split: self.settings.recording_split,
            music_folders: self.settings.music_folders.clone(),
            music_folder: self.music_folder,
            import_at_start: self.settings.import_at_start,
            remix_auto_save: self.settings.remix_auto_save,
            check_at_start: self.settings.check_at_start,
            controllers: self.manager_view(),
            tag_writing: self.settings.tag_writing,
            broadcast: BroadcastView {
                host: self.settings.broadcast.host.clone(),
                port: self.settings.broadcast.port,
                mount: self.settings.broadcast.mount.clone(),
                user: self.settings.broadcast.user.clone(),
                password_set: self.broadcast_password != platter_engine::Password::default(),
                kbps: self.settings.broadcast.kbps,
                name: self.settings.broadcast.name.clone(),
                description: self.settings.broadcast.description.clone(),
                genre: self.settings.broadcast.genre.clone(),
                url: self.settings.broadcast.url.clone(),
                public: self.settings.broadcast.public,
            },
        }
    }
}

/// The application as the MCP server sees it: its commands, run as the keyboard runs them, and
/// its state.
struct McpHost<'a>(&'a mut PlatterApp);

impl Host for McpHost<'_> {
    fn commands(&self) -> Vec<&'static CommandSpec> {
        Action::specs().collect()
    }

    fn run(&mut self, id: &str, args: &Args) -> Result<String, String> {
        let action = Action::from_args(id, args).map_err(|error| error.to_string())?;
        match action {
            Action::Engine(command) => self
                .0
                .run_engine(command)
                .map_err(|error| error.to_string())?,
            Action::App(command) => self.0.dispatch_app(command),
        }
        Ok(format!("{id}: done"))
    }

    fn state(&mut self) -> McpValue {
        crate::mcp::state_of(&self.0.engine.snapshot())
    }
}

impl eframe::App for PlatterApp {
    fn on_exit(&mut self) {
        // The output still runs, so the processor marks the end and the file is finished.
        for event in self.engine.finish_recording(EXIT_WAIT) {
            self.log_recording(&event);
        }
        self.background.stop.store(true, Ordering::Relaxed);
        // The knobs of the effects are saved here, not at every step of a drag.
        self.save_settings();
        self.auto_save_remix_sets(true);
        for (path, kept) in self.keeping.flush() {
            self.browser.keep(path, kept);
        }
        // The worker of the collection is not waited for at the end of the process: give it
        // a moment to write what was just sent.
        let deadline = Instant::now() + EXIT_WAIT;
        while self.browser.collection_busy() && Instant::now() < deadline {
            self.browser.poll();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn ui(&mut self, ui: &mut eframe::egui::Ui, _frame: &mut eframe::Frame) {
        let midi_waiting = self.take_midi();
        self.poll();
        self.answer_mcp();
        let ctx = ui.ctx().clone();
        // A window narrower than the layout is designed for shows the whole interface
        // smaller; the layout itself has no narrow form yet.
        let zoom = ctx.zoom_factor();
        let fit = (ui.max_rect().width() * zoom / DESIGN_WIDTH).min(1.0);
        if fit > 0.1 && (fit - zoom).abs() > 0.005 {
            ctx.set_zoom_factor(fit);
        }

        let engine = self.engine.snapshot();
        let audio = self.audio_view();
        let settings = self.settings_view();
        let browser = self.browser.view();
        let view = View {
            engine: &engine,
            audio: &audio,
            settings: &settings,
            browser: &browser,
            keymap: &self.keymap,
            clock: None,
            notices: self.notices,
            midi: MidiView {
                named: self.settings.midi.len(),
                open: self.controllers.len(),
                active: self
                    .last_midi
                    .is_some_and(|last| last.elapsed() < MIDI_LIGHT),
            },
        };
        let midi_lit = view.midi.active;
        let actions = self.shell.show(ui, &view);
        for action in actions {
            self.dispatch(action);
        }
        // The window manager may leave full screen by itself; the window says what it is.
        if let Some(fullscreen) = self.fullscreen_wanted.take() {
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(fullscreen));
        }
        if let Some(fullscreen) = ctx.input(|input| input.viewport().fullscreen) {
            self.fullscreen = fullscreen;
        }

        let busy = engine.decks.iter().any(|deck| deck.playing || deck.loading)
            || engine
                .master_levels
                .iter()
                .any(|level| *level > QUIET_LEVEL)
            || browser.reading
            || self.browser.collection_busy()
            || midi_waiting;
        if busy {
            ctx.request_repaint();
        } else if self.keeping.waiting() {
            // A change of the grid or the cues is kept once it settles.
            ctx.request_repaint_after(SETTLE);
        } else if midi_lit {
            // The light of the MIDI indicator goes out without another message to wake it.
            ctx.request_repaint_after(MIDI_LIGHT);
        } else {
            ctx.request_repaint_after(IDLE_REPAINT);
        }
    }
}

/// What the engine takes for the broadcast: the settings of the page and the password.
fn broadcast_settings(
    prefs: &config::BroadcastPrefs,
    password: &platter_engine::Password,
) -> platter_engine::BroadcastSettings {
    platter_engine::BroadcastSettings {
        server: platter_engine::Server {
            host: prefs.host.clone(),
            port: prefs.port,
            mount: prefs.mount.clone(),
            user: prefs.user.clone(),
            password: password.clone(),
            info: platter_engine::StreamInfo {
                name: prefs.name.clone(),
                description: prefs.description.clone(),
                genre: prefs.genre.clone(),
                url: prefs.url.clone(),
                public: prefs.public,
            },
        },
        kbps: prefs.kbps,
    }
}
