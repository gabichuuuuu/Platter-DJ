//! The files of the user: where they live and what the settings file holds.
//!
//! Platter keeps three files in a folder of its own inside the configuration folder of the
//! user: `settings.toml`, `keymap.toml` and `platter.log`. A settings file is untrusted
//! input like any other: a value that is missing or makes no sense falls back to its
//! default, one setting at a time, and never stops the application.

use std::io::Write;
use std::path::{Path, PathBuf};

use platter_audio_io::{BUFFER_SIZES, Routing, SAMPLE_RATES};
use platter_core::DeckId;
use platter_engine::{
    CrossfaderCurve, EffectControls, EqModel, FilterModel, InputSource, InputTarget,
    MAX_CEILING_DB, MAX_DRIVE_DB, MAX_FADE_BEATS, MAX_RELEASE_MS, MIN_CEILING_DB, MIN_FADE_BEATS,
    MIN_RELEASE_MS, MaximiserControls, MixerMode, SyncMode, TempoRange,
};
use platter_ui_egui::collection::TagWriting;
use platter_ui_egui::command::{
    DeckLayout, DeckSize, EffectUnits, ListColumn, MAX_OUTPUTS, RECORDING_SPLITS, WaveColour,
};
use platter_ui_egui::i18n::Language;
use platter_ui_egui::keys::KeyNotation;
use platter_ui_egui::layout::{
    Arrangement, BuiltIn, Layouts, MAX_NAME_CHARS as MAX_LAYOUT_NAME, MAX_PERSONAL, Personal,
};
use platter_ui_egui::played::{DEFAULT_PLAYTIME, MAX_PLAYTIME, MIN_PLAYTIME};

pub const SETTINGS_FILE: &str = "settings.toml";
pub const KEYMAP_FILE: &str = "keymap.toml";
pub const LOG_FILE: &str = "platter.log";
/// The library: collection, playlists and history (`docs/behavior/browser.md`).
pub const LIBRARY_FILE: &str = "library.sqlite";
/// The folder beside the library where its backups go.
pub const BACKUP_FOLDER: &str = "Backup";
/// The folder beside the library where captured samples are written:
/// `docs/decisions/0049-remix-sets.md`.
pub const SAMPLES_FOLDER: &str = "Samples";
/// Roots of the file selector a settings file may name.
const MAX_ROOTS: usize = 32;
/// MIDI controllers a settings file may name.
pub const MAX_CONTROLLERS: usize = 8;
/// Most music folders the settings keep.
pub const MAX_MUSIC_FOLDERS: usize = 64;
/// The ranges of the tempo faders, in percent, as `deck.tempo.range.set` takes them.
pub const TEMPO_RANGE_PERCENTS: [u32; 3] = [8, 16, 50];

/// The folder of Platter inside the configuration folder of the user, by the convention of
/// each system. `None` when the environment names no such folder.
pub fn config_dir() -> Option<PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(windows) {
        var("APPDATA").map(|base| base.join("Platter"))
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|home| {
            home.join("Library")
                .join("Application Support")
                .join("Platter")
        })
    } else {
        var("XDG_CONFIG_HOME")
            .or_else(|| var("HOME").map(|home| home.join(".config")))
            .map(|base| base.join("platter"))
    }
}

/// The layouts kept under `[layouts]`: the active one and the personal ones. A personal layout
/// that cannot be read is left out, and an active one that is gone is `Mixing`. A file from
/// before the layouts that showed two decks, in `two_decks`, gets a personal layout with them,
/// active, so the window looks as it did.
fn read_layouts(table: Option<&toml::Table>, two_decks: Option<DeckSize>) -> Layouts {
    let Some(table) = table else {
        return match two_decks {
            Some(size) => Layouts {
                personal: vec![Personal {
                    name: "Two decks".to_owned(),
                    arrangement: Arrangement {
                        decks: DeckLayout::Two,
                        size,
                        effects: true,
                        mixer: true,
                        lanes: true,
                        single: false,
                    },
                }],
                active: BuiltIn::ALL.len(),
            },
            None => Layouts::default(),
        };
    };
    let personal: Vec<Personal> = table
        .get("personal")
        .and_then(toml::Value::as_array)
        .map(|layouts| {
            layouts
                .iter()
                .filter_map(toml::Value::as_table)
                .filter_map(read_personal)
                .take(MAX_PERSONAL)
                .collect()
        })
        .unwrap_or_default();
    let mut layouts = Layouts {
        personal,
        active: 0,
    };
    let active = table
        .get("active")
        .and_then(toml::Value::as_integer)
        .and_then(|active| usize::try_from(active).ok())
        .unwrap_or(0);
    layouts.select(active);
    layouts
}

fn read_personal(table: &toml::Table) -> Option<Personal> {
    let text = |name: &str| table.get(name)?.as_str();
    let flag = |name: &str| table.get(name)?.as_bool();
    let name: String = text("name")?.trim().chars().take(MAX_LAYOUT_NAME).collect();
    if name.is_empty() {
        return None;
    }
    Some(Personal {
        name,
        arrangement: Arrangement {
            decks: DeckLayout::ALL
                .into_iter()
                .find(|layout| Some(layout.name()) == text("decks"))?,
            size: DeckSize::ALL
                .into_iter()
                .find(|size| Some(size.name()) == text("size"))?,
            effects: flag("effects")?,
            mixer: flag("mixer")?,
            lanes: flag("lanes")?,
            single: flag("single")?,
        },
    })
}

fn write_layouts(layouts: &Layouts) -> toml::Table {
    let mut table = toml::Table::new();
    table.insert(
        "active".to_owned(),
        toml::Value::Integer(i64::try_from(layouts.active).unwrap_or(0)),
    );
    let personal = layouts
        .personal
        .iter()
        .map(|layout| {
            let arrangement = layout.arrangement;
            let mut row = toml::Table::new();
            row.insert("name".to_owned(), toml::Value::String(layout.name.clone()));
            row.insert(
                "decks".to_owned(),
                toml::Value::String(arrangement.decks.name().to_owned()),
            );
            row.insert(
                "size".to_owned(),
                toml::Value::String(arrangement.size.name().to_owned()),
            );
            for (name, on) in [
                ("effects", arrangement.effects),
                ("mixer", arrangement.mixer),
                ("lanes", arrangement.lanes),
                ("single", arrangement.single),
            ] {
                row.insert(name.to_owned(), toml::Value::Boolean(on));
            }
            toml::Value::Table(row)
        })
        .collect();
    table.insert("personal".to_owned(), toml::Value::Array(personal));
    table
}

/// The longest text of a setting of the broadcast, in characters. The broadcast crate counts
/// bytes and refuses a longer one when the broadcast starts.
const MAX_BROADCAST_CHARS: usize = 256;

/// The settings of the Broadcasting page (`docs/behavior/broadcasting.md`, *The settings
/// page*). The password is not among them: it is never written
/// (`docs/decisions/0048-broadcast-password.md`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BroadcastPrefs {
    pub host: String,
    pub port: u16,
    pub mount: String,
    pub user: String,
    pub kbps: u32,
    pub name: String,
    pub description: String,
    pub genre: String,
    pub url: String,
    pub public: bool,
}

impl Default for BroadcastPrefs {
    fn default() -> Self {
        let server = platter_engine::Server::default();
        Self {
            host: server.host,
            port: server.port,
            mount: server.mount,
            user: server.user,
            kbps: platter_engine::DEFAULT_KBPS,
            name: server.info.name,
            description: server.info.description,
            genre: server.info.genre,
            url: server.info.url,
            public: server.info.public,
        }
    }
}

/// A text of the Broadcasting page as it is kept: without control characters nor the spaces
/// around it, at most 256 characters.
pub fn broadcast_text(text: &str) -> String {
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    let kept: String = clean.trim().chars().take(MAX_BROADCAST_CHARS).collect();
    kept.trim_end().to_owned()
}

/// Reads `[broadcast]`; what is missing or cannot be used falls back to its default.
fn read_broadcast(table: Option<&toml::Table>) -> BroadcastPrefs {
    let defaults = BroadcastPrefs::default();
    let text = |name: &str, default: String| {
        table
            .and_then(|table| table.get(name)?.as_str())
            .map_or(default, broadcast_text)
    };
    BroadcastPrefs {
        port: table
            .and_then(|table| table.get("port")?.as_integer())
            .and_then(|port| u16::try_from(port).ok())
            .filter(|port| *port > 0)
            .unwrap_or(defaults.port),
        kbps: table
            .and_then(|table| table.get("kbps")?.as_integer())
            .and_then(|kbps| u32::try_from(kbps).ok())
            .filter(|kbps| platter_engine::BITRATES.contains(kbps))
            .unwrap_or(defaults.kbps),
        public: table
            .and_then(|table| table.get("public")?.as_bool())
            .unwrap_or(defaults.public),
        host: text("host", defaults.host),
        mount: text("mount", defaults.mount),
        user: text("user", defaults.user),
        name: text("name", defaults.name),
        description: text("description", defaults.description),
        genre: text("genre", defaults.genre),
        url: text("url", defaults.url),
    }
}

fn write_broadcast(prefs: &BroadcastPrefs) -> toml::Table {
    let mut table = toml::Table::new();
    for (name, text) in [
        ("host", &prefs.host),
        ("mount", &prefs.mount),
        ("user", &prefs.user),
        ("name", &prefs.name),
        ("description", &prefs.description),
        ("genre", &prefs.genre),
        ("url", &prefs.url),
    ] {
        table.insert(name.to_owned(), toml::Value::String(text.clone()));
    }
    table.insert(
        "port".to_owned(),
        toml::Value::Integer(i64::from(prefs.port)),
    );
    table.insert(
        "kbps".to_owned(),
        toml::Value::Integer(i64::from(prefs.kbps)),
    );
    table.insert("public".to_owned(), toml::Value::Boolean(prefs.public));
    table
}

/// The prefix of the names of the recordings when none is set.
pub const DEFAULT_PREFIX: &str = "mix";
/// The split size of the recordings when none is set, in MiB: the largest.
const SPLIT_DEFAULT: u32 = 2048;
/// The longest prefix kept, in characters.
const MAX_PREFIX_CHARS: usize = 32;

/// The prefix of the names of the recordings made of `text`: without the characters a file
/// name cannot hold nor the spaces around it, at most 32 characters, and `mix` when nothing is
/// left (`docs/behavior/recording.md`, *Preferences*).
pub fn recording_prefix(text: &str) -> String {
    let kept: String = text
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
        .collect();
    let kept: String = kept.trim().chars().take(MAX_PREFIX_CHARS).collect();
    let kept = kept.trim_end();
    if kept.is_empty() {
        DEFAULT_PREFIX.to_owned()
    } else {
        kept.to_owned()
    }
}

/// Where the mix recorder writes (`docs/behavior/recording.md`, *Files*): a folder of its own
/// in the music folder of `home`, or in `home` when it has none, or beside the settings
/// file without a home folder.
pub fn recordings_folder(home: Option<&Path>, settings: Option<&Path>) -> Option<PathBuf> {
    match home {
        Some(home) => {
            let music = home.join("Music");
            let parent = if music.is_dir() {
                music
            } else {
                home.to_path_buf()
            };
            Some(parent.join("Platter DJ Recordings"))
        }
        None => settings.map(|folder| folder.join("Recordings")),
    }
}

/// The home folder of the user, for the file selector.
pub fn home_dir() -> Option<PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// A controller the settings file names: its input and its mapping file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Controller {
    /// Name of the MIDI input, as the system gives it, or of the HID device.
    pub input: String,
    /// The mapping file; without a folder, in the folder of the settings file.
    pub mapping: PathBuf,
    /// The HID device the controller reads instead of a MIDI input:
    /// `docs/behavior/hid-controllers.md`, *Devices*.
    pub hid: Option<platter_device_io::HidDevice>,
}

/// A HID device kept under `hid` in an entry of `[[midi]]`: its name and four numbers.
fn read_hid(entry: &toml::Table) -> Option<platter_device_io::HidDevice> {
    let table = entry.get("hid")?.as_table()?;
    let number = |key: &str| {
        table
            .get(key)
            .and_then(toml::Value::as_integer)
            .and_then(|value| u16::try_from(value).ok())
    };
    Some(platter_device_io::HidDevice {
        name: table.get("name")?.as_str()?.to_owned(),
        vendor: number("vendor")?,
        product: number("product")?,
        usage_page: number("usage_page")?,
        usage: number("usage")?,
    })
}

fn write_hid(device: &platter_device_io::HidDevice) -> toml::Value {
    let mut table = toml::Table::new();
    table.insert("name".to_owned(), toml::Value::String(device.name.clone()));
    for (key, value) in [
        ("vendor", device.vendor),
        ("product", device.product),
        ("usage_page", device.usage_page),
        ("usage", device.usage),
    ] {
        table.insert(key.to_owned(), toml::Value::Integer(i64::from(value)));
    }
    toml::Value::Table(table)
}

/// The most the MIDI clock is sent earlier or later than the audio, in milliseconds.
pub const MAX_CLOCK_OFFSET_MS: i32 = 50;

/// The MIDI clock that is sent: `docs/behavior/midi-clock.md`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClockSettings {
    /// The MIDI output the clock goes to; `None` sends nothing.
    pub output: Option<String>,
    /// Milliseconds the clock is sent later (positive) or earlier than the audio is heard.
    pub offset_ms: i32,
    /// The clock was being sent when the settings were saved.
    pub send: bool,
    /// The MIDI input whose clock the master clock can follow, and whether it follows it.
    pub input: Option<String>,
    pub external: bool,
}

impl ClockSettings {
    fn read(table: Option<&toml::Table>) -> Self {
        let Some(table) = table else {
            return Self::default();
        };
        Self {
            output: table
                .get("output")
                .and_then(toml::Value::as_str)
                .filter(|name| !name.is_empty())
                .map(str::to_owned),
            offset_ms: table
                .get("offset_ms")
                .and_then(toml::Value::as_integer)
                .and_then(|ms| i32::try_from(ms).ok())
                .filter(|ms| ms.abs() <= MAX_CLOCK_OFFSET_MS)
                .unwrap_or(0),
            send: table
                .get("send")
                .and_then(toml::Value::as_bool)
                .unwrap_or(false),
            input: table
                .get("input")
                .and_then(toml::Value::as_str)
                .filter(|name| !name.is_empty())
                .map(str::to_owned),
            external: table
                .get("external")
                .and_then(toml::Value::as_bool)
                .unwrap_or(false),
        }
    }

    fn write(&self) -> toml::Table {
        let mut table = toml::Table::new();
        if let Some(output) = &self.output {
            table.insert("output".to_owned(), toml::Value::String(output.clone()));
        }
        table.insert(
            "offset_ms".to_owned(),
            toml::Value::Integer(i64::from(self.offset_ms)),
        );
        table.insert("send".to_owned(), toml::Value::Boolean(self.send));
        if let Some(input) = &self.input {
            table.insert("input".to_owned(), toml::Value::String(input.clone()));
        }
        table.insert("external".to_owned(), toml::Value::Boolean(self.external));
        table
    }
}

/// The settings of the Input page: `docs/behavior/live-input.md`.
#[derive(Clone, Debug, PartialEq)]
pub struct InputSettings {
    /// Name of the input device; `None` opens no input.
    pub device: Option<String>,
    /// What feeds each of [InputTarget::ALL], in its order.
    pub routes: [Option<InputSource>; InputTarget::ALL.len()],
    /// The decks of the live type, by [DeckId::index](platter_core::DeckId::index).
    pub live: [bool; 4],
    /// The volume of the auxiliary input, 0 to 1.
    pub aux_level: f64,
}

impl Default for InputSettings {
    fn default() -> Self {
        Self {
            device: None,
            routes: [None; InputTarget::ALL.len()],
            live: [false; 4],
            aux_level: 0.0,
        }
    }
}

impl InputSettings {
    fn read(table: Option<&toml::Table>) -> Self {
        let defaults = Self::default();
        let Some(table) = table else {
            return defaults;
        };
        let text =
            |table: Option<&toml::Table>, name: &str| table?.get(name)?.as_str().map(str::to_owned);
        let routing = table.get("routing").and_then(toml::Value::as_table);
        let decks = table.get("live").and_then(toml::Value::as_array);
        Self {
            device: text(Some(table), "device").filter(|name| !name.is_empty()),
            routes: InputTarget::ALL.map(|target| {
                text(routing, target.name()).and_then(|name| InputSource::parse(&name))
            }),
            live: DeckId::ALL.map(|deck| {
                let wanted = InputTarget::Deck(deck).name();
                decks.is_some_and(|decks| decks.iter().any(|name| name.as_str() == Some(wanted)))
            }),
            aux_level: table
                .get("aux_level")
                .and_then(|value| {
                    value
                        .as_float()
                        .or_else(|| value.as_integer().map(|whole| whole as f64))
                })
                .filter(|level| (0.0..=1.0).contains(level))
                .unwrap_or(defaults.aux_level),
        }
    }

    fn write(&self) -> toml::Table {
        let mut table = toml::Table::new();
        if let Some(device) = &self.device {
            table.insert("device".to_owned(), toml::Value::String(device.clone()));
        }
        table.insert("aux_level".to_owned(), toml::Value::Float(self.aux_level));
        let mut routing = toml::Table::new();
        for (target, source) in InputTarget::ALL.iter().zip(self.routes) {
            if let Some(source) = source {
                routing.insert(
                    target.name().to_owned(),
                    toml::Value::String(source.name().to_owned()),
                );
            }
        }
        table.insert("routing".to_owned(), toml::Value::Table(routing));
        let live = DeckId::ALL
            .into_iter()
            .filter(|deck| self.live[deck.index()])
            .map(|deck| toml::Value::String(InputTarget::Deck(deck).name().to_owned()))
            .collect();
        table.insert("live".to_owned(), toml::Value::Array(live));
        table
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub language: Language,
    /// Name of the audio device; `None` is the default device of the system.
    pub device: Option<String>,
    pub sample_rate: u32,
    pub buffer_frames: u32,
    pub routing: Routing,
    pub crossfader_curve: CrossfaderCurve,
    /// The model of the equaliser of every channel.
    pub eq_model: EqModel,
    /// The model of the filter of every channel.
    pub filter_model: FilterModel,
    /// The keys show their tooltips.
    pub tooltips: bool,
    /// The window goes to the whole screen as Platter starts.
    pub fullscreen_at_start: bool,
    /// The range every tempo fader gets, in percent: 8, 16 or 50.
    pub tempo_range: u32,
    /// The size of decks A and B.
    pub deck_size: DeckSize,
    /// Two decks or four.
    pub deck_layout: DeckLayout,
    /// The layouts of the window: `docs/behavior/interface.md`, *Layouts*.
    pub layouts: Layouts,
    /// The colours of the waveforms, from the Decks page.
    pub wave_colour: WaveColour,
    /// Two effect units or four: `docs/behavior/effects.md`.
    pub effect_units: EffectUnits,
    /// The settings of the Mixer page: `docs/behavior/settings.md`.
    pub mixer_mode: MixerMode,
    /// The sync mode of the Decks page.
    pub sync_mode: SyncMode,
    /// How the browser writes keys, from the Decks page.
    pub key_notation: KeyNotation,
    /// The tempos the analysis looks in, from the Decks page.
    pub bpm_range: TempoRange,
    /// The rules of loading of the Decks page: a track with a load cue starts at it, and a
    /// playing deck takes no track.
    pub load_marker: bool,
    pub load_stopped_only: bool,
    /// The Remix Decks page: a one-shot starts at once, and a sample loaded into a cell gets
    /// the gain of autogain.
    pub remix_one_shot_unquantized: bool,
    pub remix_autogain: bool,
    /// The set a remix deck saved or loaded last is saved again on each change.
    pub remix_auto_save: bool,
    /// Key lock runs on worker threads, from the Audio page.
    pub key_lock_threads: bool,
    /// The music folders of the Library page, whose music is imported at start while
    /// `import_at_start` says so; the collection is checked at start while `check_at_start`
    /// says so.
    pub music_folders: Vec<PathBuf>,
    pub import_at_start: bool,
    /// The preferences of the mix recorder, from the Recording page
    /// (`docs/behavior/recording.md`, *Preferences*): the folder the user chose, if any, the
    /// prefix of the names and the split size in MiB.
    pub recording_folder: Option<PathBuf>,
    pub recording_prefix: String,
    pub recording_split: u32,
    /// The overdub decay of the loop recorder, in percent.
    pub loop_decay: u32,
    /// The columns the list of the browser shows besides the title.
    pub columns: Vec<ListColumn>,
    pub check_at_start: bool,
    /// What Platter writes into the files, from the Library page.
    pub tag_writing: TagWriting,
    /// The Broadcasting page, without the password.
    pub broadcast: BroadcastPrefs,
    pub autogain: bool,
    /// A deck crossing a fade-out cue starts its partner, from the Mixer page.
    pub fade_markers: bool,
    pub external_eq_gain: bool,
    pub external_master_volume: bool,
    /// Beats of an automatic fade across the whole travel of the crossfader.
    pub fade_beats: u32,
    /// The Limiter key and the settings of the maximiser: `docs/behavior/master.md`.
    pub maximiser: MaximiserControls,
    /// The effect units and the mixer effects, with every effect off:
    /// `docs/behavior/effects.md`.
    pub effects: EffectControls,
    /// The folder the file selector showed last.
    pub folder: Option<PathBuf>,
    /// Folders shown as roots of the file selector beside the home folder, such as a
    /// drive with music. The user writes them in the settings file.
    pub roots: Vec<PathBuf>,
    /// Seconds a deck plays a track before it counts as played
    /// (`docs/behavior/browser.md`, *Played state*).
    pub min_playtime: u32,
    /// MIDI controllers, until the controller manager lets the user choose them
    /// (`docs/behavior/controllers.md`, section *In the application*).
    pub midi: Vec<Controller>,
    /// The input device, the input routing and the type of each deck.
    pub input: InputSettings,
    /// The MIDI clock that is sent.
    pub clock: ClockSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::English,
            device: None,
            sample_rate: 48_000,
            buffer_frames: 256,
            routing: Routing::default(),
            crossfader_curve: CrossfaderCurve::default(),
            eq_model: EqModel::default(),
            filter_model: FilterModel::default(),
            tooltips: true,
            fullscreen_at_start: false,
            tempo_range: 8,
            deck_size: DeckSize::Full,
            deck_layout: DeckLayout::Four,
            layouts: Layouts::default(),
            wave_colour: WaveColour::Deck,
            effect_units: EffectUnits::Two,
            mixer_mode: MixerMode::Internal,
            sync_mode: SyncMode::Beat,
            key_notation: KeyNotation::default(),
            bpm_range: TempoRange::default(),
            load_marker: true,
            load_stopped_only: false,
            remix_one_shot_unquantized: false,
            remix_autogain: false,
            remix_auto_save: false,
            key_lock_threads: true,
            music_folders: Vec::new(),
            import_at_start: true,
            recording_folder: None,
            recording_prefix: DEFAULT_PREFIX.to_owned(),
            recording_split: SPLIT_DEFAULT,
            loop_decay: 0,
            columns: ListColumn::SHOWN_AT_FIRST.to_vec(),
            check_at_start: false,
            tag_writing: TagWriting::default(),
            broadcast: BroadcastPrefs::default(),
            autogain: true,
            fade_markers: false,
            external_eq_gain: false,
            external_master_volume: false,
            fade_beats: 8,
            maximiser: MaximiserControls::default(),
            effects: EffectControls::default(),
            folder: None,
            roots: Vec::new(),
            min_playtime: DEFAULT_PLAYTIME,
            midi: Vec::new(),
            input: InputSettings::default(),
            clock: ClockSettings::default(),
        }
    }
}

impl Settings {
    /// Reads settings from the text of a settings file. What cannot be used is replaced by
    /// its default.
    pub fn parse(source: &str) -> Self {
        let defaults = Self::default();
        let Ok(root) = source.parse::<toml::Table>() else {
            return defaults;
        };
        let table = |name: &str| root.get(name).and_then(toml::Value::as_table);
        let text =
            |table: Option<&toml::Table>, name: &str| table?.get(name)?.as_str().map(str::to_owned);
        let number = |table: Option<&toml::Table>, name: &str| {
            u32::try_from(table?.get(name)?.as_integer()?).ok()
        };
        let flag = |table: Option<&toml::Table>, name: &str| table?.get(name)?.as_bool();
        // A whole number is a number too: `release_ms = 250` is as good as `250.0`.
        let decimal = |table: Option<&toml::Table>, name: &str, min: f64, max: f64| {
            let value = table?.get(name)?;
            let value = value
                .as_float()
                .or_else(|| value.as_integer().map(|whole| whole as f64))?;
            (min..=max).contains(&value).then_some(value)
        };
        let mixer = table("mixer");
        let maximiser = MaximiserControls {
            on: flag(mixer, "limiter").unwrap_or(defaults.maximiser.on),
            drive_db: decimal(mixer, "maximiser_drive_db", 0.0, MAX_DRIVE_DB)
                .unwrap_or(defaults.maximiser.drive_db),
            ceiling_db: decimal(
                mixer,
                "maximiser_ceiling_db",
                MIN_CEILING_DB,
                MAX_CEILING_DB,
            )
            .unwrap_or(defaults.maximiser.ceiling_db),
            release_ms: decimal(
                mixer,
                "maximiser_release_ms",
                MIN_RELEASE_MS,
                MAX_RELEASE_MS,
            )
            .unwrap_or(defaults.maximiser.release_ms),
        };
        let audio = table("audio");
        let routing = audio
            .and_then(|audio| audio.get("routing"))
            .and_then(toml::Value::as_table);
        let output = |name: &str, default: u16| {
            number(routing, name)
                .and_then(|output| u16::try_from(output).ok())
                .filter(|output| *output < MAX_OUTPUTS)
                .unwrap_or(default)
        };
        Self {
            language: text(Some(&root), "language")
                .and_then(|code| Language::from_code(&code))
                .unwrap_or(defaults.language),
            tooltips: flag(Some(&root), "tooltips").unwrap_or(defaults.tooltips),
            fullscreen_at_start: flag(Some(&root), "fullscreen_at_start")
                .unwrap_or(defaults.fullscreen_at_start),
            tempo_range: number(table("decks"), "tempo_range")
                .filter(|percent| TEMPO_RANGE_PERCENTS.contains(percent))
                .unwrap_or(defaults.tempo_range),
            deck_size: text(table("decks"), "size")
                .and_then(|name| DeckSize::ALL.into_iter().find(|size| size.name() == name))
                .unwrap_or(defaults.deck_size),
            deck_layout: text(table("decks"), "layout")
                .and_then(|name| {
                    DeckLayout::ALL
                        .into_iter()
                        .find(|layout| layout.name() == name)
                })
                .unwrap_or(defaults.deck_layout),
            effect_units: text(table("effects"), "shown")
                .and_then(|name| {
                    EffectUnits::ALL
                        .into_iter()
                        .find(|units| units.name() == name)
                })
                .unwrap_or(defaults.effect_units),
            device: text(audio, "device").filter(|name| !name.is_empty()),
            sample_rate: number(audio, "sample_rate")
                .filter(|rate| SAMPLE_RATES.contains(rate))
                .unwrap_or(defaults.sample_rate),
            buffer_frames: number(audio, "buffer_frames")
                .filter(|frames| BUFFER_SIZES.contains(frames))
                .unwrap_or(defaults.buffer_frames),
            routing: Routing {
                master: [
                    output("master_left", defaults.routing.master[0]),
                    output("master_right", defaults.routing.master[1]),
                ],
                headphones: [
                    output("headphones_left", defaults.routing.headphones[0]),
                    output("headphones_right", defaults.routing.headphones[1]),
                ],
            },
            crossfader_curve: text(table("mixer"), "crossfader_curve")
                .and_then(|name| CrossfaderCurve::parse(&name).ok())
                .unwrap_or(defaults.crossfader_curve),
            eq_model: text(table("mixer"), "eq_model")
                .and_then(|name| EqModel::parse(&name).ok())
                .unwrap_or(defaults.eq_model),
            filter_model: text(table("mixer"), "filter_model")
                .and_then(|name| FilterModel::parse(&name).ok())
                .unwrap_or(defaults.filter_model),
            mixer_mode: text(table("mixer"), "mode")
                .and_then(|name| MixerMode::ALL.into_iter().find(|mode| mode.name() == name))
                .unwrap_or(defaults.mixer_mode),
            sync_mode: text(table("decks"), "sync_mode")
                .and_then(|name| SyncMode::ALL.into_iter().find(|mode| mode.name() == name))
                .unwrap_or(defaults.sync_mode),
            layouts: read_layouts(
                table("layouts"),
                (text(table("decks"), "layout").as_deref() == Some("two")).then(|| {
                    text(table("decks"), "size")
                        .and_then(|name| DeckSize::ALL.into_iter().find(|size| size.name() == name))
                        .unwrap_or(DeckSize::Full)
                }),
            ),
            wave_colour: text(table("decks"), "wave_colour")
                .and_then(|name| WaveColour::ALL.into_iter().find(|mode| mode.name() == name))
                .unwrap_or(defaults.wave_colour),
            key_notation: text(table("decks"), "key_notation")
                .and_then(|name| {
                    KeyNotation::ALL
                        .into_iter()
                        .find(|notation| notation.name() == name)
                })
                .unwrap_or(defaults.key_notation),
            bpm_range: number(table("decks"), "bpm_min")
                .zip(number(table("decks"), "bpm_max"))
                .and_then(|(min, max)| TempoRange::new(f64::from(min), f64::from(max)).ok())
                .unwrap_or(defaults.bpm_range),
            load_marker: flag(table("decks"), "load_marker").unwrap_or(defaults.load_marker),
            load_stopped_only: flag(table("decks"), "stopped_only")
                .unwrap_or(defaults.load_stopped_only),
            remix_one_shot_unquantized: flag(table("remix"), "one_shots_unquantized")
                .unwrap_or(defaults.remix_one_shot_unquantized),
            remix_autogain: flag(table("remix"), "autogain").unwrap_or(defaults.remix_autogain),
            remix_auto_save: flag(table("remix"), "auto_save").unwrap_or(defaults.remix_auto_save),
            key_lock_threads: flag(audio, "key_lock_threads").unwrap_or(defaults.key_lock_threads),
            columns: table("browser")
                .and_then(|table| table.get("columns"))
                .and_then(toml::Value::as_array)
                .map_or_else(
                    || defaults.columns.clone(),
                    |names| {
                        ListColumn::ALL
                            .into_iter()
                            .filter(|column| {
                                names
                                    .iter()
                                    .any(|name| name.as_str() == Some(column.name()))
                            })
                            .collect()
                    },
                ),
            music_folders: table("browser")
                .and_then(|table| table.get("music_folders"))
                .and_then(toml::Value::as_array)
                .map(|folders| {
                    folders
                        .iter()
                        .filter_map(toml::Value::as_str)
                        .filter(|folder| !folder.is_empty())
                        .map(PathBuf::from)
                        .take(MAX_MUSIC_FOLDERS)
                        .collect()
                })
                .unwrap_or_default(),
            recording_folder: text(table("recorder"), "folder")
                .filter(|folder| !folder.is_empty())
                .map(PathBuf::from),
            recording_prefix: recording_prefix(
                &text(table("recorder"), "prefix").unwrap_or_default(),
            ),
            recording_split: number(table("recorder"), "split_mb")
                .filter(|megabytes| RECORDING_SPLITS.contains(megabytes))
                .unwrap_or(defaults.recording_split),
            loop_decay: number(table("recorder"), "loop_decay")
                .filter(|percent| *percent <= 100)
                .unwrap_or(defaults.loop_decay),
            import_at_start: flag(table("browser"), "import_at_start")
                .unwrap_or(defaults.import_at_start),
            check_at_start: flag(table("browser"), "check_at_start")
                .unwrap_or(defaults.check_at_start),
            broadcast: read_broadcast(table("broadcast")),
            tag_writing: text(table("browser"), "tag_writing")
                .and_then(|name| TagWriting::ALL.into_iter().find(|mode| mode.name() == name))
                .unwrap_or(defaults.tag_writing),
            autogain: flag(table("mixer"), "autogain").unwrap_or(defaults.autogain),
            fade_markers: flag(table("mixer"), "fade_markers").unwrap_or(defaults.fade_markers),
            external_eq_gain: flag(table("mixer"), "external_eq_gain")
                .unwrap_or(defaults.external_eq_gain),
            external_master_volume: flag(table("mixer"), "external_master_volume")
                .unwrap_or(defaults.external_master_volume),
            fade_beats: number(table("mixer"), "fade_beats")
                .filter(|beats| (MIN_FADE_BEATS..=MAX_FADE_BEATS).contains(&f64::from(*beats)))
                .unwrap_or(defaults.fade_beats),
            maximiser,
            min_playtime: number(table("browser"), "min_playtime")
                .filter(|seconds| (MIN_PLAYTIME..=MAX_PLAYTIME).contains(seconds))
                .unwrap_or(defaults.min_playtime),
            effects: crate::effects_config::read(table("effects")),
            folder: text(table("browser"), "folder")
                .filter(|folder| !folder.is_empty())
                .map(PathBuf::from),
            roots: table("browser")
                .and_then(|browser| browser.get("roots"))
                .and_then(toml::Value::as_array)
                .map(|roots| {
                    roots
                        .iter()
                        .filter_map(toml::Value::as_str)
                        .filter(|root| !root.is_empty())
                        .take(MAX_ROOTS)
                        .map(PathBuf::from)
                        .collect()
                })
                .unwrap_or_default(),
            midi: root
                .get("midi")
                .and_then(toml::Value::as_array)
                .map(|entries| {
                    entries
                        .iter()
                        .filter_map(toml::Value::as_table)
                        .filter_map(|entry| {
                            let input = text(Some(entry), "input")?;
                            let mapping = text(Some(entry), "mapping")?;
                            (!input.is_empty() && !mapping.is_empty()).then(|| Controller {
                                input,
                                mapping: PathBuf::from(mapping),
                                hid: read_hid(entry),
                            })
                        })
                        .take(MAX_CONTROLLERS)
                        .collect()
                })
                .unwrap_or_default(),
            input: InputSettings::read(table("input")),
            clock: ClockSettings::read(table("midi_clock")),
        }
    }

    /// The text of the settings file for these settings.
    pub fn to_toml(&self) -> String {
        let integer = |value: u32| toml::Value::Integer(i64::from(value));
        let mut routing = toml::Table::new();
        for (name, output) in [
            ("master_left", self.routing.master[0]),
            ("master_right", self.routing.master[1]),
            ("headphones_left", self.routing.headphones[0]),
            ("headphones_right", self.routing.headphones[1]),
        ] {
            routing.insert(name.to_owned(), integer(u32::from(output)));
        }
        let mut audio = toml::Table::new();
        if let Some(device) = &self.device {
            audio.insert("device".to_owned(), toml::Value::String(device.clone()));
        }
        audio.insert("sample_rate".to_owned(), integer(self.sample_rate));
        audio.insert("buffer_frames".to_owned(), integer(self.buffer_frames));
        audio.insert("routing".to_owned(), toml::Value::Table(routing));
        audio.insert(
            "key_lock_threads".to_owned(),
            toml::Value::Boolean(self.key_lock_threads),
        );
        let mut mixer = toml::Table::new();
        mixer.insert(
            "crossfader_curve".to_owned(),
            toml::Value::String(self.crossfader_curve.name().to_owned()),
        );
        mixer.insert(
            "eq_model".to_owned(),
            toml::Value::String(self.eq_model.name().to_owned()),
        );
        mixer.insert(
            "filter_model".to_owned(),
            toml::Value::String(self.filter_model.name().to_owned()),
        );
        mixer.insert(
            "mode".to_owned(),
            toml::Value::String(self.mixer_mode.name().to_owned()),
        );
        for (name, on) in [
            ("autogain", self.autogain),
            ("fade_markers", self.fade_markers),
            ("external_eq_gain", self.external_eq_gain),
            ("external_master_volume", self.external_master_volume),
        ] {
            mixer.insert(name.to_owned(), toml::Value::Boolean(on));
        }
        mixer.insert("fade_beats".to_owned(), integer(self.fade_beats));
        mixer.insert(
            "limiter".to_owned(),
            toml::Value::Boolean(self.maximiser.on),
        );
        for (name, value) in [
            ("maximiser_drive_db", self.maximiser.drive_db),
            ("maximiser_ceiling_db", self.maximiser.ceiling_db),
            ("maximiser_release_ms", self.maximiser.release_ms),
        ] {
            mixer.insert(name.to_owned(), toml::Value::Float(value));
        }
        let mut decks = toml::Table::new();
        decks.insert(
            "sync_mode".to_owned(),
            toml::Value::String(self.sync_mode.name().to_owned()),
        );
        decks.insert(
            "wave_colour".to_owned(),
            toml::Value::String(self.wave_colour.name().to_owned()),
        );
        decks.insert(
            "key_notation".to_owned(),
            toml::Value::String(self.key_notation.name().to_owned()),
        );
        decks.insert("tempo_range".to_owned(), integer(self.tempo_range));
        decks.insert(
            "size".to_owned(),
            toml::Value::String(self.deck_size.name().to_owned()),
        );
        decks.insert(
            "layout".to_owned(),
            toml::Value::String(self.deck_layout.name().to_owned()),
        );
        // The ranges offered are whole tempos.
        decks.insert(
            "bpm_min".to_owned(),
            toml::Value::Integer(self.bpm_range.min().round() as i64),
        );
        decks.insert(
            "bpm_max".to_owned(),
            toml::Value::Integer(self.bpm_range.max().round() as i64),
        );
        decks.insert(
            "load_marker".to_owned(),
            toml::Value::Boolean(self.load_marker),
        );
        decks.insert(
            "stopped_only".to_owned(),
            toml::Value::Boolean(self.load_stopped_only),
        );
        let mut root = toml::Table::new();
        root.insert(
            "language".to_owned(),
            toml::Value::String(self.language.code().to_owned()),
        );
        root.insert("tooltips".to_owned(), toml::Value::Boolean(self.tooltips));
        root.insert(
            "fullscreen_at_start".to_owned(),
            toml::Value::Boolean(self.fullscreen_at_start),
        );
        root.insert("audio".to_owned(), toml::Value::Table(audio));
        root.insert("mixer".to_owned(), toml::Value::Table(mixer));
        root.insert("decks".to_owned(), toml::Value::Table(decks));
        let mut remix = toml::Table::new();
        remix.insert(
            "one_shots_unquantized".to_owned(),
            toml::Value::Boolean(self.remix_one_shot_unquantized),
        );
        remix.insert(
            "autogain".to_owned(),
            toml::Value::Boolean(self.remix_autogain),
        );
        remix.insert(
            "auto_save".to_owned(),
            toml::Value::Boolean(self.remix_auto_save),
        );
        root.insert("remix".to_owned(), toml::Value::Table(remix));
        let mut browser = toml::Table::new();
        if let Some(folder) = self.folder.as_ref().and_then(|folder| folder.to_str()) {
            browser.insert("folder".to_owned(), toml::Value::String(folder.to_owned()));
        }
        let roots: Vec<toml::Value> = self
            .roots
            .iter()
            .filter_map(|root| root.to_str())
            .map(|root| toml::Value::String(root.to_owned()))
            .collect();
        if !roots.is_empty() {
            browser.insert("roots".to_owned(), toml::Value::Array(roots));
        }
        browser.insert("min_playtime".to_owned(), integer(self.min_playtime));
        browser.insert(
            "columns".to_owned(),
            toml::Value::Array(
                self.columns
                    .iter()
                    .map(|column| toml::Value::String(column.name().to_owned()))
                    .collect(),
            ),
        );
        browser.insert(
            "music_folders".to_owned(),
            toml::Value::Array(
                self.music_folders
                    .iter()
                    .filter_map(|folder| folder.to_str())
                    .map(|folder| toml::Value::String(folder.to_owned()))
                    .collect(),
            ),
        );
        browser.insert(
            "import_at_start".to_owned(),
            toml::Value::Boolean(self.import_at_start),
        );
        browser.insert(
            "check_at_start".to_owned(),
            toml::Value::Boolean(self.check_at_start),
        );
        browser.insert(
            "tag_writing".to_owned(),
            toml::Value::String(self.tag_writing.name().to_owned()),
        );
        root.insert("browser".to_owned(), toml::Value::Table(browser));
        root.insert(
            "layouts".to_owned(),
            toml::Value::Table(write_layouts(&self.layouts)),
        );
        let mut recorder = toml::Table::new();
        if let Some(folder) = self.recording_folder.as_deref().and_then(Path::to_str) {
            recorder.insert("folder".to_owned(), toml::Value::String(folder.to_owned()));
        }
        recorder.insert(
            "prefix".to_owned(),
            toml::Value::String(self.recording_prefix.clone()),
        );
        recorder.insert("split_mb".to_owned(), integer(self.recording_split));
        recorder.insert("loop_decay".to_owned(), integer(self.loop_decay));
        root.insert("recorder".to_owned(), toml::Value::Table(recorder));
        root.insert(
            "broadcast".to_owned(),
            toml::Value::Table(write_broadcast(&self.broadcast)),
        );
        let mut effects = crate::effects_config::write(&self.effects);
        effects.insert(
            "shown".to_owned(),
            toml::Value::String(self.effect_units.name().to_owned()),
        );
        root.insert("effects".to_owned(), toml::Value::Table(effects));
        let midi: Vec<toml::Value> = self
            .midi
            .iter()
            .filter_map(|controller| {
                let mut entry = toml::Table::new();
                entry.insert(
                    "input".to_owned(),
                    toml::Value::String(controller.input.clone()),
                );
                entry.insert(
                    "mapping".to_owned(),
                    toml::Value::String(controller.mapping.to_str()?.to_owned()),
                );
                if let Some(device) = &controller.hid {
                    entry.insert("hid".to_owned(), write_hid(device));
                }
                Some(toml::Value::Table(entry))
            })
            .collect();
        if !midi.is_empty() {
            root.insert("midi".to_owned(), toml::Value::Array(midi));
        }
        root.insert("input".to_owned(), toml::Value::Table(self.input.write()));
        root.insert(
            "midi_clock".to_owned(),
            toml::Value::Table(self.clock.write()),
        );
        root.to_string()
    }

    /// Reads the settings file; a file that is missing or cannot be read gives the
    /// defaults.
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .map_or_else(|_| Self::default(), |source| Self::parse(&source))
    }

    /// Writes the settings file: to a temporary file first, then renamed over the old one,
    /// so a crash in between leaves the old file whole.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let temporary = path.with_extension("toml.tmp");
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(self.to_toml().as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use platter_audio_io::Routing;
    use platter_engine::{
        CrossfaderCurve, EqModel, FilterModel, InputSource, MixerMode, SyncMode, TempoRange,
    };
    use platter_ui_egui::collection::TagWriting;
    use platter_ui_egui::command::{DeckLayout, DeckSize, EffectUnits, ListColumn, WaveColour};
    use platter_ui_egui::i18n::Language;
    use platter_ui_egui::keys::KeyNotation;

    use super::{Controller, MAX_CONTROLLERS, Settings};

    #[test]
    fn settings_survive_a_round_trip_through_their_file() {
        let settings = Settings {
            language: Language::Spanish,
            device: Some("Interface with \"quotes\" and ñ".to_owned()),
            sample_rate: 44_100,
            buffer_frames: 512,
            routing: Routing {
                master: [2, 3],
                headphones: [0, 1],
            },
            crossfader_curve: CrossfaderCurve::Sharp,
            eq_model: EqModel::Steep,
            filter_model: FilterModel::Ladder,
            tooltips: false,
            fullscreen_at_start: true,
            tempo_range: 16,
            deck_size: DeckSize::Compact,
            deck_layout: DeckLayout::Four,
            layouts: platter_ui_egui::layout::Layouts {
                personal: Vec::new(),
                active: 2,
            },
            wave_colour: WaveColour::Bass,
            recording_folder: Some(PathBuf::from("Sets")),
            recording_prefix: "night".to_owned(),
            recording_split: 1024,
            loop_decay: 35,
            effect_units: EffectUnits::Four,
            mixer_mode: MixerMode::External,
            sync_mode: SyncMode::Tempo,
            key_notation: KeyNotation::Sharps,
            bpm_range: TempoRange::new(90.0, 180.0).unwrap(),
            load_marker: false,
            load_stopped_only: true,
            remix_one_shot_unquantized: true,
            remix_autogain: true,
            remix_auto_save: true,
            key_lock_threads: false,
            music_folders: vec![PathBuf::from("Music"), PathBuf::from("Sets with ñ")],
            import_at_start: false,
            columns: vec![ListColumn::Genre, ListColumn::Comment],
            check_at_start: true,
            tag_writing: TagWriting::PlatterOnly,
            autogain: false,
            fade_markers: true,
            external_eq_gain: true,
            external_master_volume: true,
            fade_beats: 32,
            maximiser: platter_engine::MaximiserControls {
                on: true,
                drive_db: 4.5,
                ceiling_db: -0.3,
                release_ms: 250.0,
            },
            effects: platter_engine::EffectControls::default(),
            min_playtime: 45,
            folder: Some(PathBuf::from("music").join("sets")),
            roots: vec![PathBuf::from("records"), PathBuf::from("more records")],
            midi: vec![
                Controller {
                    input: "Example Controller".to_owned(),
                    mapping: PathBuf::from("example.toml"),
                    hid: None,
                },
                Controller {
                    input: "Second \"Pad\" 2".to_owned(),
                    mapping: PathBuf::from("mappings").join("pad.toml"),
                    hid: Some(platter_device_io::HidDevice {
                        name: "Second \"Pad\" 2".to_owned(),
                        vendor: 0x1234,
                        product: 0xabcd,
                        usage_page: 0xff00,
                        usage: 1,
                    }),
                },
            ],
            input: super::InputSettings {
                device: Some("Line in".to_owned()),
                aux_level: 0.25,
                ..super::InputSettings::default()
            },
            broadcast: super::BroadcastPrefs {
                host: "stream.example.org".to_owned(),
                port: 8010,
                mount: "/night.opus".to_owned(),
                user: "dj".to_owned(),
                kbps: 192,
                name: "Night ñ".to_owned(),
                description: "Live".to_owned(),
                genre: "Techno".to_owned(),
                url: "https://example.org".to_owned(),
                public: true,
            },
            clock: super::ClockSettings {
                output: Some("Clock out".to_owned()),
                offset_ms: 7,
                send: false,
                input: None,
                external: false,
            },
        };
        assert_eq!(Settings::parse(&settings.to_toml()), settings);
        assert_eq!(
            Settings::parse(&Settings::default().to_toml()),
            Settings::default()
        );
    }

    #[test]
    fn the_broadcast_is_kept_without_its_password_and_cleaned() {
        let read = Settings::parse(
            "[broadcast]\nhost = \"  radio.example.org \"\nport = 0\nkbps = 100\n\
             mount = \"/a\\u0007b\"\npublic = true\npassword = \"hunter2\"\n",
        );
        assert_eq!(read.broadcast.host, "radio.example.org");
        assert_eq!(read.broadcast.port, 8000);
        assert_eq!(read.broadcast.kbps, 128);
        assert_eq!(read.broadcast.mount, "/ab");
        assert!(read.broadcast.public);
        assert_eq!(read.broadcast.user, "source");
        // A password found in the file is not read, and none is written.
        let written = read.to_toml();
        assert!(!written.contains("hunter2"), "{written}");
        assert!(!written.contains("password"), "{written}");
        assert_eq!(super::broadcast_text(&"x".repeat(300)).len(), 256);
        // What is kept reads back the same.
        for text in ["\u{7} radio".to_owned(), format!("{} y", "x".repeat(255))] {
            let kept = super::broadcast_text(&text);
            assert_eq!(super::broadcast_text(&kept), kept);
            assert_eq!(kept.trim(), kept);
        }
    }

    #[test]
    fn what_cannot_be_used_falls_back_to_its_default_one_setting_at_a_time() {
        let source = "language = \"fr\"\n[audio]\ndevice = \"\"\nsample_rate = 12345\n\
                      buffer_frames = 512\n[audio.routing]\nmaster_left = 900\nmaster_right = 5\n\
                      [mixer]\ncrossfader_curve = 7\nmode = \"hardware\"\nautogain = \"no\"\n\
                      external_eq_gain = true\nfade_beats = 65\neq_model = \"loud\"\n\
                      filter_model = 3\n";
        let settings = Settings::parse(source);
        let defaults = Settings::default();
        assert_eq!(settings.language, defaults.language);
        assert_eq!(settings.device, None);
        assert_eq!(settings.sample_rate, defaults.sample_rate);
        // The values that make sense are kept.
        assert_eq!(settings.buffer_frames, 512);
        assert_eq!(settings.routing.master, [0, 5]);
        assert_eq!(settings.routing.headphones, [2, 3]);
        assert_eq!(settings.crossfader_curve, defaults.crossfader_curve);
        assert_eq!(settings.eq_model, defaults.eq_model);
        assert_eq!(settings.filter_model, defaults.filter_model);
        assert_eq!(settings.mixer_mode, defaults.mixer_mode);
        assert_eq!(settings.autogain, defaults.autogain);
        assert!(settings.external_eq_gain);
        assert_eq!(settings.fade_beats, defaults.fade_beats);
    }

    /// `docs/behavior/master.md`: the maximiser is kept under `[mixer]`; a value out of its
    /// range, or of another kind, is its default, and the others are kept.
    #[test]
    fn the_maximiser_is_kept_and_a_value_it_cannot_take_is_its_default() {
        let written = Settings::default().to_toml();
        assert!(written.contains("limiter = false"), "{written}");
        assert!(written.contains("maximiser_ceiling_db = -1.0"), "{written}");
        let defaults = platter_engine::MaximiserControls::default();
        let read = Settings::parse(
            "[mixer]\nlimiter = true\nmaximiser_drive_db = 13.0\n\
             maximiser_ceiling_db = \"-3\"\nmaximiser_release_ms = 250\n",
        )
        .maximiser;
        assert_eq!(
            read,
            platter_engine::MaximiserControls {
                on: true,
                drive_db: defaults.drive_db,
                ceiling_db: defaults.ceiling_db,
                release_ms: 250.0,
            }
        );
        let read = Settings::parse(
            "[mixer]\nlimiter = 1\nmaximiser_drive_db = -1\nmaximiser_ceiling_db = 0.5\n\
             maximiser_release_ms = nan\n",
        )
        .maximiser;
        assert_eq!(read, defaults);
    }

    #[test]
    fn the_minimum_play_time_stays_between_five_seconds_and_ten_minutes() {
        for (written, read) in [
            ("4", 30),
            ("5", 5),
            ("600", 600),
            ("601", 30),
            ("\"60\"", 30),
        ] {
            let source = format!(
                "[browser]
min_playtime = {written}
"
            );
            assert_eq!(Settings::parse(&source).min_playtime, read, "{written}");
        }
    }

    #[test]
    fn the_sync_mode_is_kept_under_decks_and_an_unknown_one_is_the_default() {
        let tempo = Settings {
            sync_mode: SyncMode::Tempo,
            ..Settings::default()
        };
        let written = tempo.to_toml();
        assert!(written.contains("[decks]"), "{written}");
        assert_eq!(Settings::parse(&written).sync_mode, SyncMode::Tempo);
        let unknown = Settings::parse("[decks]\nsync_mode = \"phase\"\n");
        assert_eq!(unknown.sync_mode, SyncMode::Beat);
        let open_key = Settings {
            key_notation: KeyNotation::OpenKey,
            ..Settings::default()
        };
        assert_eq!(
            Settings::parse(&open_key.to_toml()).key_notation,
            KeyNotation::OpenKey
        );
        let unknown = Settings::parse("[decks]\nkey_notation = \"camelot\"\n");
        assert_eq!(unknown.key_notation, KeyNotation::Flats);
        // `docs/behavior/waveform.md`, *Colour modes*: kept, and an unknown one is the default.
        let mono = Settings {
            wave_colour: WaveColour::Mono,
            ..Settings::default()
        };
        assert_eq!(
            Settings::parse(&mono.to_toml()).wave_colour,
            WaveColour::Mono
        );
        let unknown = Settings::parse("[decks]\nwave_colour = \"neon\"\n");
        assert_eq!(unknown.wave_colour, WaveColour::Deck);
    }

    /// `docs/behavior/interface.md`, *Layouts*: kept, and a file from before them keeps its
    /// two decks.
    #[test]
    fn the_layouts_are_kept_and_an_older_file_keeps_two_decks() {
        use platter_ui_egui::layout::{BuiltIn, Layouts};
        let mut layouts = Layouts::default();
        layouts.select(1);
        layouts.duplicate("Parallel");
        layouts.change(|arrangement| arrangement.mixer = false);
        layouts.rename("Warm-up, ñ");
        let chosen = Settings {
            layouts: layouts.clone(),
            ..Settings::default()
        };
        assert_eq!(Settings::parse(&chosen.to_toml()).layouts, layouts);

        let older = Settings::parse("[decks]\nlayout = \"two\"\nsize = \"compact\"\n");
        assert_eq!(older.layouts.active, BuiltIn::ALL.len());
        let arrangement = older.layouts.arrangement();
        assert_eq!(arrangement.decks, DeckLayout::Two);
        assert_eq!(arrangement.size, DeckSize::Compact);
        assert!(arrangement.lanes && arrangement.mixer);
        let four = Settings::parse("[decks]\nlayout = \"four\"\n");
        assert_eq!(four.layouts, Layouts::default());

        // A personal layout that cannot be read is left out; a lost active one is Mixing.
        let damaged = Settings::parse(
            "[layouts]\nactive = 9\n[[layouts.personal]]\nname = \"Half\"\ndecks = \"three\"\n",
        );
        assert!(damaged.layouts.personal.is_empty());
        assert_eq!(damaged.layouts.active, 0);
    }

    /// `docs/behavior/recording.md`, *Preferences*, and its edge cases.
    /// `docs/behavior/live-input.md`: the input device, the routing and the type of each deck
    /// are kept; what the file cannot give is no input.
    #[test]
    fn the_input_settings_are_kept_and_a_value_they_cannot_take_is_left_out() {
        let chosen = Settings {
            input: super::InputSettings {
                device: Some("Interface ñ".to_owned()),
                routes: [
                    InputSource::parse("1-2"),
                    None,
                    InputSource::parse("8"),
                    None,
                    InputSource::parse("3"),
                    InputSource::parse("5-6"),
                    InputSource::parse("7-8"),
                ],
                live: [true, false, true, false],
                aux_level: 0.5,
            },
            ..Settings::default()
        };
        assert_eq!(Settings::parse(&chosen.to_toml()).input, chosen.input);
        let read = Settings::parse(
            "[input]\ndevice = \"\"\naux_level = 1.5\nlive = [\"deck_b\", \"aux\", 3]\n\
             [input.routing]\ndeck_a = \"2-3\"\naux = \"9\"\ndeck_c = \"5-6\"\n",
        );
        assert_eq!(read.input.device, None);
        assert_eq!(read.input.aux_level, 0.0);
        assert_eq!(read.input.live, [false, true, false, false]);
        assert_eq!(
            read.input.routes,
            [
                None,
                None,
                InputSource::parse("5-6"),
                None,
                None,
                None,
                None
            ]
        );
    }

    /// `docs/behavior/midi-clock.md`: the output, the offset and whether the clock was sent.
    #[test]
    fn the_midi_clock_is_kept_and_an_offset_out_of_range_is_zero() {
        let chosen = Settings {
            clock: super::ClockSettings {
                output: Some("Clock out".to_owned()),
                offset_ms: -12,
                send: true,
                input: Some("Clock in".to_owned()),
                external: true,
            },
            ..Settings::default()
        };
        assert_eq!(Settings::parse(&chosen.to_toml()).clock, chosen.clock);
        let read = Settings::parse("[midi_clock]\noutput = \"\"\noffset_ms = 51\nsend = 1\n");
        assert_eq!(read.clock, super::ClockSettings::default());
    }

    #[test]
    fn the_preferences_of_the_recorder_are_kept_and_cleaned() {
        let chosen = Settings {
            recording_folder: Some(PathBuf::from("Sets/Recordings ñ")),
            recording_prefix: "friday".to_owned(),
            recording_split: 512,
            loop_decay: 100,
            ..Settings::default()
        };
        let read = Settings::parse(&chosen.to_toml());
        assert_eq!(read.recording_folder, chosen.recording_folder);
        assert_eq!(read.recording_prefix, "friday");
        assert_eq!(read.recording_split, 512);
        assert_eq!(read.loop_decay, 100);
        let defaults =
            Settings::parse("[recorder]\nfolder = \"\"\nsplit_mb = 700\nloop_decay = 101\n");
        assert_eq!(defaults.recording_folder, None);
        assert_eq!(defaults.recording_prefix, "mix");
        assert_eq!(defaults.recording_split, 2048);
        assert_eq!(defaults.loop_decay, 0, "a decay above 100 percent");
        assert_eq!(super::recording_prefix("  live: <set>  "), "live set");
        assert_eq!(super::recording_prefix("a/b\\c?"), "abc");
        assert_eq!(super::recording_prefix(" \t* "), "mix");
        assert_eq!(super::recording_prefix(&"x".repeat(40)).len(), 32);
        // A range the analysis cannot use, or half a range, is the default.
        for written in [
            "[decks]\nbpm_min = 100\nbpm_max = 120\n",
            "[decks]\nbpm_min = 10\nbpm_max = 180\n",
            "[decks]\nbpm_min = 80\n",
        ] {
            assert_eq!(Settings::parse(written).bpm_range, TempoRange::default());
        }
        // Unknown names are left out; an empty list hides every column but the title.
        let columns = Settings::parse("[browser]\ncolumns = [\"rating\", \"stars\", \"artist\"]\n");
        assert_eq!(columns.columns, [ListColumn::Artist, ListColumn::Rating]);
        assert!(
            Settings::parse("[browser]\ncolumns = []\n")
                .columns
                .is_empty()
        );
        assert_eq!(Settings::default().columns, ListColumn::SHOWN_AT_FIRST);
        let unknown = Settings::parse("[decks]\nlayout = \"six\"\n");
        assert_eq!(unknown.deck_layout, DeckLayout::Four);
        let unknown = Settings::parse("[decks]\ntempo_range = 10\n");
        assert_eq!(unknown.tempo_range, 8);
        let written = Settings::parse("[decks]\nbpm_min = 85\nbpm_max = 175\n");
        assert_eq!(written.bpm_range, TempoRange::new(85.0, 175.0).unwrap());
        let nothing = Settings {
            tag_writing: TagWriting::Nothing,
            ..Settings::default()
        };
        assert_eq!(
            Settings::parse(&nothing.to_toml()).tag_writing,
            TagWriting::Nothing
        );
        assert_eq!(Settings::default().tag_writing, TagWriting::Everything);
    }

    #[test]
    fn controllers_without_an_input_or_a_mapping_are_left_out_and_the_rest_bounded() {
        let mut source = String::from(
            "midi = [{ input = \"\", mapping = \"a.toml\" }, { input = \"Pad\" }, 7,              { input = \"Pad\", mapping = 3 }]
",
        );
        assert!(Settings::parse(&source).midi.is_empty());
        source = (0..MAX_CONTROLLERS + 3)
            .map(|index| {
                format!(
                    "[[midi]]
input = \"Pad {index}\"
mapping = \"pad.toml\"
"
                )
            })
            .collect();
        let midi = Settings::parse(&source).midi;
        assert_eq!(midi.len(), MAX_CONTROLLERS);
        assert_eq!(midi[0].input, "Pad 0");
        // A file whose `midi` is not a list keeps the other settings.
        let settings = Settings::parse(
            "language = \"es\"
midi = \"Pad\"
",
        );
        assert_eq!(settings.language, Language::Spanish);
        assert!(settings.midi.is_empty());
    }

    #[test]
    fn a_file_that_is_not_toml_or_is_missing_gives_the_defaults() {
        assert_eq!(Settings::parse("[[[ not toml"), Settings::default());
        assert_eq!(Settings::parse(""), Settings::default());
        let missing = PathBuf::from("no-such-settings.toml");
        assert_eq!(Settings::load(&missing), Settings::default());
    }

    #[test]
    fn saving_writes_the_file_and_leaves_no_temporary_one() {
        let folder =
            std::env::temp_dir().join(format!("platter-settings-test-{}", std::process::id()));
        let path = folder.join("nested").join("settings.toml");
        let settings = Settings {
            buffer_frames: 128,
            ..Settings::default()
        };
        settings.save(&path).unwrap();
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path), settings);
        assert!(!path.with_extension("toml.tmp").exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// `docs/behavior/recording.md`, *Files*.
    #[test]
    fn recordings_go_to_the_music_folder_then_the_home_folder_then_beside_the_settings() {
        let home =
            std::env::temp_dir().join(format!("platter-recordings-test-{}", std::process::id()));
        let settings = home.join("settings");
        std::fs::create_dir_all(&home).unwrap();
        let named = "Platter DJ Recordings";
        assert_eq!(
            super::recordings_folder(Some(&home), Some(&settings)),
            Some(home.join(named))
        );
        std::fs::create_dir_all(home.join("Music")).unwrap();
        assert_eq!(
            super::recordings_folder(Some(&home), None),
            Some(home.join("Music").join(named))
        );
        assert_eq!(
            super::recordings_folder(None, Some(&settings)),
            Some(settings.join("Recordings"))
        );
        assert_eq!(super::recordings_folder(None, None), None);
        std::fs::remove_dir_all(&home).unwrap();
    }
}
