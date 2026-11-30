//! The Broadcasting page of the preferences, drawn without a window.
//!
//! Behaviour note: `docs/behavior/broadcasting.md`, *The settings page*.

#![allow(clippy::unwrap_used)]

use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect};
use platter_engine::Command;
use platter_ui_egui::command::{Action, AppCommand, SettingsPage};
use platter_ui_egui::cx::Control;
use platter_ui_egui::i18n::Language;
use platter_ui_egui::sample::{self, Scene};
use platter_ui_egui::shell::{DESIGN_HEIGHT, DESIGN_WIDTH, Shell};

/// The commands of the controls of the page.
const PAGE: [&str; 12] = [
    "broadcast.host.set",
    "broadcast.port.set",
    "broadcast.mount.set",
    "broadcast.user.set",
    "broadcast.password.set",
    "broadcast.bitrate.set",
    "broadcast.name.set",
    "broadcast.description.set",
    "broadcast.genre.set",
    "broadcast.url.set",
    "broadcast.public.toggle",
    "broadcast.toggle",
];

struct Stage {
    ctx: egui::Context,
    shell: Shell,
    scene: Scene,
    time: f64,
}

impl Stage {
    fn new(scene: Scene, language: Language) -> Self {
        let mut shell = Shell::new(language).unwrap();
        shell.state.settings_page = Some(SettingsPage::Broadcasting);
        let ctx = egui::Context::default();
        shell.install(&ctx);
        let mut stage = Self {
            ctx,
            shell,
            scene,
            time: 0.0,
        };
        stage.frame(Vec::new());
        stage.frame(Vec::new());
        stage
    }

    fn frame(&mut self, events: Vec<Event>) -> Vec<Action> {
        self.time += 1.0 / 60.0;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(DESIGN_WIDTH, DESIGN_HEIGHT),
            )),
            time: Some(self.time),
            events,
            focused: true,
            ..RawInput::default()
        };
        let mut actions = Vec::new();
        let view = self.scene.view();
        let shell = &mut self.shell;
        let mut output = self.ctx.run_ui(input, |ui| {
            actions = shell.show(ui, &view);
        });
        output.textures_delta.clear();
        actions
    }

    fn click(&mut self, pos: Pos2) -> Vec<Action> {
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut actions = self.frame(vec![Event::PointerMoved(pos)]);
        actions.extend(self.frame(vec![Event::PointerMoved(pos), button(true)]));
        actions.extend(self.frame(vec![button(false)]));
        actions.extend(self.frame(Vec::new()));
        actions
    }

    fn type_and_enter(&mut self, text: &str) -> Vec<Action> {
        let mut actions = self.frame(vec![Event::Text(text.to_owned())]);
        actions.extend(self.frame(vec![Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]));
        actions.extend(self.frame(Vec::new()));
        actions
    }

    fn scroll_to(&mut self, scroll: f32) {
        self.shell.state.settings.broadcast_scroll = scroll;
        self.frame(Vec::new());
        self.frame(Vec::new());
    }

    /// The controls of `command` at the top of the page, or at its end if it shows none
    /// there; the page is left scrolled to where it shows them.
    fn controls_anywhere(&mut self, command: &str) -> Vec<Control> {
        for scroll in [0.0, f32::MAX] {
            self.scroll_to(scroll);
            let found = self.controls(command);
            if !found.is_empty() {
                return found;
            }
        }
        Vec::new()
    }

    fn controls(&self, command: &str) -> Vec<Control> {
        self.shell
            .controls()
            .iter()
            .filter(|control| control.command == command)
            .cloned()
            .collect()
    }
}

fn app(actions: Vec<Action>) -> Vec<AppCommand> {
    actions
        .into_iter()
        .filter_map(|action| match action {
            Action::App(command) => Some(command),
            Action::Engine(_) => None,
        })
        .collect()
}

#[test]
fn the_page_has_a_control_for_each_broadcast_setting() {
    let mut stage = Stage::new(sample::playing(), Language::English);
    for command in PAGE {
        assert_eq!(stage.controls_anywhere(command).len(), 1, "{command}");
    }
}

#[test]
fn a_field_sends_its_text_when_enter_ends_the_edit() {
    let mut stage = Stage::new(sample::playing(), Language::English);
    let genre = stage.controls("broadcast.genre.set")[0].rect.center();
    stage.click(genre);
    let sent = app(stage.type_and_enter(" deep"));
    assert_eq!(
        sent,
        [AppCommand::BroadcastGenreSet {
            genre: "House deep".to_owned()
        }]
    );
}

#[test]
fn a_press_in_the_password_field_and_out_again_changes_nothing() {
    let mut stage = Stage::new(sample::playing(), Language::English);
    let password = stage.controls("broadcast.password.set")[0].rect.center();
    let host = stage.controls("broadcast.host.set")[0].rect.center();
    let mut sent = app(stage.click(password));
    sent.extend(app(stage.click(host)));
    assert!(
        sent.iter()
            .all(|command| !matches!(command, AppCommand::BroadcastPasswordSet { .. })),
        "{sent:?}"
    );
    // Typed and confirmed, it replaces the password set.
    stage.click(password);
    let sent = app(stage.type_and_enter("secret"));
    assert_eq!(
        sent,
        [AppCommand::BroadcastPasswordSet {
            password: platter_engine::Password::new("secret"),
        }]
    );
}

#[test]
fn a_password_left_with_escape_is_kept_and_does_not_come_back() {
    let mut stage = Stage::new(sample::playing(), Language::English);
    let password = stage.controls("broadcast.password.set")[0].rect.center();
    stage.click(password);
    let mut sent = app(stage.frame(vec![Event::Text("typed".to_owned())]));
    sent.extend(app(stage.frame(vec![Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }])));
    sent.extend(app(stage.frame(Vec::new())));
    let typed = AppCommand::BroadcastPasswordSet {
        password: platter_engine::Password::new("typed"),
    };
    assert!(sent.contains(&typed), "{sent:?}");
    // Back on the page, a press in the field and out again sends nothing more.
    stage.shell.state.settings_page = Some(SettingsPage::Broadcasting);
    stage.frame(Vec::new());
    let host = stage.controls("broadcast.host.set")[0].rect.center();
    let mut again = app(stage.click(password));
    again.extend(app(stage.click(host)));
    assert!(
        again
            .iter()
            .all(|command| !matches!(command, AppCommand::BroadcastPasswordSet { .. })),
        "{again:?}"
    );
}

#[test]
fn the_key_starts_and_stops_the_broadcast() {
    let mut stage = Stage::new(sample::playing(), Language::English);
    let key = stage.controls_anywhere("broadcast.toggle")[0].rect.center();
    let engine: Vec<Command> = stage
        .click(key)
        .into_iter()
        .filter_map(|action| match action {
            Action::Engine(command) => Some(command),
            Action::App(_) => None,
        })
        .collect();
    assert_eq!(engine, [Command::BroadcastToggle]);
}

#[test]
fn the_controls_of_the_page_do_not_overlap_in_either_language() {
    for language in [Language::English, Language::Spanish] {
        let mut stage = Stage::new(sample::playing(), language);
        // The page scrolls: its controls are compared where they show, at its top and at its
        // end.
        for scroll in [0.0, f32::MAX] {
            stage.scroll_to(scroll);
            let controls: Vec<Control> = PAGE
                .iter()
                .flat_map(|command| stage.controls(command))
                .collect();
            assert!(!controls.is_empty());
            for (index, one) in controls.iter().enumerate() {
                for other in &controls[index + 1..] {
                    let shared = one.rect.intersect(other.rect);
                    assert!(
                        shared.width() <= 0.0 || shared.height() <= 0.0,
                        "{} and {} overlap in {language:?}",
                        one.command,
                        other.command
                    );
                }
            }
        }
    }
}
