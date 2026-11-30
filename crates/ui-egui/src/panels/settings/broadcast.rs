//! The Broadcasting page of the preferences: the server the mix goes to, what listeners see of
//! the stream, and the key that starts and stops the broadcast.
//!
//! It follows the form pattern of the Audio page, as the design system asks for pages it does
//! not draw. Behaviour note: `docs/behavior/broadcasting.md`.

use egui::{Id, Rect};
use platter_engine::{BITRATES, BroadcastState, Command, Password};

use super::{Switch, help, section, setting, switch};
use crate::command::AppCommand;
use crate::cx::{Cx, id};
use crate::format;
use crate::model::View;
use crate::widgets::choice::{self, Choice, SelectSpec};
use crate::widgets::field;
use crate::widgets::key::{self, KeySpec, Press};

/// The height of the content of the page, which scrolls.
pub(super) const PAGE_HEIGHT: f32 = 760.0;
/// The widths of the fields: an address or a text, a short word, a number.
const WIDE: f32 = 280.0;
const SHORT: f32 = 160.0;
const NUMBER: f32 = 88.0;
/// From a row with a line of help under it to the next row, and from one without.
const STEP_HELPED: f32 = 50.0;
const STEP: f32 = 40.0;

pub(super) fn broadcast_page(cx: &mut Cx<'_>, page: Rect, view: &View<'_>) {
    let texts = cx.texts;
    let tokens = &cx.theme.tokens;
    let settings = &view.settings.broadcast;

    let mut top = section(cx, page, 20.0, "settings.broadcast_server");
    let rect = row(cx, page, top, "settings.broadcast_host", WIDE);
    if let Some(host) = text_field(
        cx,
        rect,
        ("settings-broadcast-host", "settings.broadcast_host"),
        &settings.host,
        "broadcast.host.set",
    ) {
        cx.out.emit(AppCommand::BroadcastHostSet { host });
    }
    help(
        cx,
        wide(page, rect),
        texts.get("settings.broadcast_host_help"),
    );
    top += STEP_HELPED;

    let rect = row(cx, page, top, "settings.broadcast_port", NUMBER);
    let port = settings.port.to_string();
    if let Some(typed) = text_field(
        cx,
        rect,
        ("settings-broadcast-port", "settings.broadcast_port"),
        &port,
        "broadcast.port.set",
    ) {
        // A port that is not a number from 1 to 65535 leaves the one set.
        if let Some(port) = typed.trim().parse::<u16>().ok().filter(|port| *port > 0) {
            cx.out.emit(AppCommand::BroadcastPortSet { port });
        }
    }
    help(
        cx,
        wide(page, rect),
        texts.get("settings.broadcast_port_help"),
    );
    top += STEP_HELPED;

    let rect = row(cx, page, top, "settings.broadcast_mount", WIDE);
    if let Some(mount) = text_field(
        cx,
        rect,
        ("settings-broadcast-mount", "settings.broadcast_mount"),
        &settings.mount,
        "broadcast.mount.set",
    ) {
        cx.out.emit(AppCommand::BroadcastMountSet { mount });
    }
    help(
        cx,
        wide(page, rect),
        texts.get("settings.broadcast_mount_help"),
    );
    top += STEP_HELPED;

    let rect = row(cx, page, top, "settings.broadcast_user", SHORT);
    if let Some(user) = text_field(
        cx,
        rect,
        ("settings-broadcast-user", "settings.broadcast_user"),
        &settings.user,
        "broadcast.user.set",
    ) {
        cx.out.emit(AppCommand::BroadcastUserSet { user });
    }
    top += STEP;

    let rect = row(cx, page, top, "settings.broadcast_password", SHORT);
    if let Some(password) = password_field(cx, rect, settings.password_set) {
        cx.out.emit(AppCommand::BroadcastPasswordSet {
            password: Password::new(password),
        });
    }
    help(
        cx,
        wide(page, rect),
        texts.get("settings.broadcast_password_help"),
    );
    top += STEP_HELPED + 10.0;

    let mut top = section(cx, page, top, "settings.broadcast_stream");
    let rect = row(cx, page, top, "settings.broadcast_bitrate", SHORT);
    let labels: Vec<String> = BITRATES
        .iter()
        .map(|kbps| texts.format("settings.broadcast_kbps", &[("kbps", &kbps.to_string())]))
        .collect();
    let choices: Vec<Choice<'_>> = labels
        .iter()
        .map(|label| Choice {
            label,
            enabled: true,
        })
        .collect();
    choice::select(
        cx,
        rect,
        id("settings-broadcast-bitrate"),
        SelectSpec {
            name: texts.get("settings.broadcast_bitrate"),
            choices: &choices,
            current: BITRATES.iter().position(|kbps| *kbps == settings.kbps),
            enabled: true,
        },
        |index| {
            AppCommand::BroadcastBitrateSet {
                kbps: BITRATES.get(index).copied().unwrap_or(BITRATES[0]),
            }
            .into()
        },
    );
    help(
        cx,
        wide(page, rect),
        texts.get("settings.broadcast_bitrate_help"),
    );
    top += STEP_HELPED;

    let texts_of_stream: [(&str, &str, &str, &str, f32); 4] = [
        (
            "settings.broadcast_name",
            "settings-broadcast-name",
            &settings.name,
            "broadcast.name.set",
            WIDE,
        ),
        (
            "settings.broadcast_description",
            "settings-broadcast-description",
            &settings.description,
            "broadcast.description.set",
            WIDE,
        ),
        (
            "settings.broadcast_genre",
            "settings-broadcast-genre",
            &settings.genre,
            "broadcast.genre.set",
            SHORT,
        ),
        (
            "settings.broadcast_url",
            "settings-broadcast-url",
            &settings.url,
            "broadcast.url.set",
            WIDE,
        ),
    ];
    for (name, key, current, command, width) in texts_of_stream {
        let rect = row(cx, page, top, name, width);
        if let Some(text) = text_field(cx, rect, (key, name), current, command) {
            cx.out.emit(match command {
                "broadcast.name.set" => AppCommand::BroadcastNameSet { name: text },
                "broadcast.description.set" => {
                    AppCommand::BroadcastDescriptionSet { description: text }
                }
                "broadcast.genre.set" => AppCommand::BroadcastGenreSet { genre: text },
                _ => AppCommand::BroadcastUrlSet { url: text },
            });
        }
        top += STEP;
    }

    switch(
        cx,
        page,
        top,
        Switch {
            name: "settings.broadcast_public",
            help: "settings.broadcast_public_help",
            on: settings.public,
            action: AppCommand::BroadcastPublicToggle.into(),
        },
    );
    top += STEP_HELPED + 10.0;

    // The broadcast itself: the key, and where it stands.
    let top = section(cx, page, top, "settings.broadcast_on_air");
    let control = setting(cx, page, top, "settings.broadcast_key");
    let broadcast = &view.engine.broadcast;
    let label = texts.get(match broadcast.state {
        BroadcastState::Off => "settings.broadcast_start",
        BroadcastState::Connecting | BroadcastState::OnAir => "settings.broadcast_stop",
    });
    let width = key::width_for(cx, label, 72.0);
    let rect = Rect::from_min_size(control.min, egui::vec2(width, tokens.size.button_h));
    let mut spec = KeySpec::text(label);
    spec.name = texts.get("settings.broadcast_key");
    spec.lit = (broadcast.state == BroadcastState::OnAir).then_some(tokens.color.status_error);
    key::key(
        cx,
        rect,
        id("settings-broadcast-key"),
        spec,
        Press::Click(Command::BroadcastToggle.into()),
    );
    let status = match (broadcast.state, &broadcast.failure) {
        (BroadcastState::Connecting, _) => texts.get("settings.broadcast_connecting").to_owned(),
        (BroadcastState::OnAir, _) => texts.format(
            "settings.broadcast_status",
            &[
                ("time", &format::duration(broadcast.seconds)),
                ("sent", &megabytes(broadcast.bytes_sent)),
                ("dropped", &broadcast.dropped_frames.to_string()),
            ],
        ),
        (BroadcastState::Off, Some(reason)) => {
            texts.format("settings.broadcast_failed", &[("reason", reason)])
        }
        (BroadcastState::Off, None) => texts.get("settings.broadcast_off").to_owned(),
    };
    help(cx, wide(page, rect), &status);
}

/// The name of a setting at `top` and the rect of its field, `width` wide.
fn row(cx: &Cx<'_>, page: Rect, top: f32, name: &str, width: f32) -> Rect {
    let control = setting(cx, page, top, name);
    Rect::from_min_size(
        control.min,
        egui::vec2(width.min(control.width()), cx.theme.tokens.size.button_h),
    )
}

/// The line of help of a field runs to the right end of the page.
fn wide(page: Rect, rect: Rect) -> Rect {
    Rect::from_min_max(
        rect.min,
        egui::pos2(page.right() - super::LABEL_X, rect.bottom()),
    )
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.0)
}

/// A field of the page named by the text `name`, which edits a draft of `current` while it has
/// the keyboard and gives the draft when Enter or a press elsewhere ends the edit, if it
/// changed.
fn text_field(
    cx: &mut Cx<'_>,
    rect: Rect,
    (key, name): (&str, &str),
    current: &str,
    command: &'static str,
) -> Option<String> {
    let field_id = id(key);
    let was_focused = cx.ui.memory(|memory| memory.has_focus(field_id));
    let stored = cx.ui.data(|data| data.get_temp::<String>(field_id));
    // Escape, Shift+Tab and the arrows take the keyboard away before or after the field is
    // drawn: a stored draft says the edit has not ended yet.
    let editing = was_focused || stored.is_some();
    let mut draft = stored.unwrap_or_else(|| current.to_owned());
    field::text(cx, rect, field_id, &mut draft, cx.texts.get(name), command);
    let changed = draft != current;
    finish(cx, (field_id, editing), draft, changed, true)
}

/// The password field: it shows a dot for each character typed or, while a password is set
/// and nothing is typed, a row of dots. It gives what was typed, which may be empty to remove
/// the password; a press in it and out again changes nothing.
fn password_field(cx: &mut Cx<'_>, rect: Rect, set: bool) -> Option<String> {
    let field_id = id("settings-broadcast-password");
    let was_focused = cx.ui.memory(|memory| memory.has_focus(field_id));
    let edited = cx.ui.data(|data| data.get_temp::<String>(field_id));
    let editing = was_focused || edited.is_some();
    // Backspace over the dots of a password set starts an empty one.
    let erased = set && was_focused && cx.ui.input(|input| input.key_pressed(egui::Key::Backspace));
    let mut draft = edited.clone().unwrap_or_default();
    let before = draft.clone();
    field::secret(
        cx,
        rect,
        field_id,
        (&mut draft, set && edited.is_none()),
        cx.texts.get("settings.broadcast_password"),
        "broadcast.password.set",
    );
    let typed = edited.is_some() || draft != before || erased;
    finish(cx, (field_id, editing), draft, typed, typed)
}

/// Ends the edit of a field on Enter or once it has lost the keyboard, giving the draft if it
/// `changed`; while the field has the keyboard, keeps the draft from frame to frame if `keep`.
/// `editing`: the field had the keyboard in the frame before, or a draft of it is stored.
fn finish(
    cx: &mut Cx<'_>,
    (field_id, editing): (Id, bool),
    draft: String,
    changed: bool,
    keep: bool,
) -> Option<String> {
    let focused = cx.ui.memory(|memory| memory.has_focus(field_id));
    let enter = focused && cx.ui.input(|input| input.key_pressed(egui::Key::Enter));
    if enter || (editing && !focused) {
        cx.ui.data_mut(|data| data.remove::<String>(field_id));
        if enter {
            cx.ui.memory_mut(|memory| memory.surrender_focus(field_id));
        }
        changed.then_some(draft)
    } else {
        if focused && keep {
            cx.ui.data_mut(|data| data.insert_temp(field_id, draft));
        }
        None
    }
}
