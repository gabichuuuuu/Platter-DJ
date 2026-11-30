//! The lights of a HID mapping and the output reports they make:
//! `docs/behavior/hid-controllers.md`, *Lights*. Every report is synthesised.

#![allow(clippy::unwrap_used, clippy::panic)]

use platter_control::{LightProblem, LightSource, LightState, Mapping, MappingError};

const REPORTS: &str = r#"
[[hid_report]]
report = 128
length = 4

[[hid_report]]
report = 0
length = 2
"#;

fn mapping(lights: &str) -> Mapping {
    Mapping::parse(&format!("{REPORTS}{lights}")).unwrap()
}

fn light_problem(lights: &str) -> (usize, LightProblem) {
    match Mapping::parse(&format!("{REPORTS}{lights}")) {
        Err(MappingError::Light { number, problem }) => (number, problem),
        other => panic!("{other:?}"),
    }
}

const PLAY_AND_SYNC: &str = r#"
[[light]]
hid = "bit 128 0 0"
state = "deck.playing"
deck = "a"

[[light]]
hid = "bit 128 0 3"
state = "deck.sync"
deck = "b"

[[light]]
hid = "byte 128 2"
state = "deck.hotcue"
deck = "a"
slot = 3
on = 127
off = 8

[[light]]
hid = "byte 0 1"
state = "clock.quantize"
"#;

#[test]
fn each_declared_report_is_its_id_and_its_bytes_with_the_lights_that_hold_set() {
    let mapping = mapping(PLAY_AND_SYNC);
    assert_eq!(mapping.lights().len(), 4);
    let none = mapping.hid_output(|_| false);
    assert_eq!(none, vec![vec![128, 0, 0, 8, 0], vec![0, 0, 0]]);
    let all = mapping.hid_output(|_| true);
    assert_eq!(all, vec![vec![128, 0b1001, 0, 127, 0], vec![0, 0, 255]]);
    let playing_a = mapping.hid_output(|source| {
        *source
            == LightSource {
                state: LightState::Playing,
                deck: Some(0),
            }
    });
    assert_eq!(playing_a[0], vec![128, 1, 0, 8, 0]);
    let hotcue = mapping.hid_output(|source| source.state == LightState::Hotcue(3));
    assert_eq!(hotcue[0][3], 127);
}

#[test]
fn a_report_without_lights_is_all_zeros_and_a_mapping_without_reports_sends_none() {
    assert_eq!(
        mapping("").hid_output(|_| true),
        vec![vec![128, 0, 0, 0, 0], vec![0, 0, 0]]
    );
    let bare = Mapping::parse("").unwrap();
    assert!(bare.hid_output(|_| true).is_empty());
    assert!(bare.lights().is_empty());
}

#[test]
fn a_light_that_cannot_be_placed_is_refused_with_its_number() {
    let light = |body: &str| {
        format!(
            "[[light]]\nhid = \"bit 128 0 0\"\nstate = \"deck.playing\"\ndeck = \"a\"\n[[light]]\n{body}\n"
        )
    };
    let cases: [(&str, LightProblem); 12] = [
        (
            "hid = \"word 128 0\"\nstate = \"clock.snap\"",
            LightProblem::BadHid("word 128 0".into()),
        ),
        (
            "state = \"clock.snap\"",
            LightProblem::BadHid(String::new()),
        ),
        (
            "hid = \"bit 7 0 0\"\nstate = \"clock.snap\"",
            LightProblem::Undeclared(7),
        ),
        (
            "hid = \"byte 128 4\"\nstate = \"clock.snap\"",
            LightProblem::OutsideReport,
        ),
        (
            "hid = \"bit 128 0 0\"\nstate = \"clock.snap\"",
            LightProblem::SamePlace,
        ),
        (
            "hid = \"byte 128 0\"\nstate = \"clock.snap\"",
            LightProblem::SamePlace,
        ),
        (
            "hid = \"bit 128 1 0\"\nstate = \"deck.sparkle\"\ndeck = \"a\"",
            LightProblem::BadState("deck.sparkle".into()),
        ),
        (
            "hid = \"bit 128 1 0\"\nstate = \"deck.sync\"",
            LightProblem::BadDeck,
        ),
        (
            "hid = \"bit 128 1 0\"\nstate = \"clock.snap\"\ndeck = \"a\"",
            LightProblem::BadDeck,
        ),
        (
            "hid = \"bit 128 1 0\"\nstate = \"deck.hotcue\"\ndeck = \"a\"\nslot = 9",
            LightProblem::BadValue("slot".into()),
        ),
        (
            "hid = \"bit 128 1 0\"\nstate = \"deck.sync\"\ndeck = \"a\"\non = 3",
            LightProblem::Unknown("on".into()),
        ),
        (
            "hid = \"byte 128 1\"\nstate = \"clock.snap\"\ncommand = \"deck.play_pause\"",
            LightProblem::Unknown("command".into()),
        ),
    ];
    for (body, expected) in cases {
        assert_eq!(light_problem(&light(body)), (2, expected), "{body}");
    }
    assert_eq!(
        light_problem(
            "[[light]]\nhid = \"bit 128 1 0\"\nstate = \"deck.hotcue\"\ndeck = \"e\"\nslot = 1"
        ),
        (1, LightProblem::BadDeck)
    );
    assert_eq!(
        light_problem("[[light]]\nhid = \"bit 128 1 0\"\nstate = \"deck.hotcue\"\ndeck = \"a\""),
        (1, LightProblem::BadSlot)
    );
    assert_eq!(
        light_problem(
            "[[light]]\nhid = \"bit 128 1 0\"\nstate = \"deck.sync\"\ndeck = \"a\"\nslot = 1"
        ),
        (1, LightProblem::BadSlot)
    );
}

#[test]
fn a_report_declared_twice_too_long_or_without_length_is_refused() {
    let problem = |source: &str| match Mapping::parse(source) {
        Err(MappingError::HidReport { number, problem }) => (number, problem),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        problem("[[hid_report]]\nreport = 1\nlength = 2\n[[hid_report]]\nreport = 1\nlength = 3\n"),
        (2, LightProblem::Twice(1))
    );
    assert_eq!(
        problem("[[hid_report]]\nreport = 1\nlength = 1024\n"),
        (1, LightProblem::BadValue("length".into()))
    );
    assert_eq!(
        problem("[[hid_report]]\nreport = 1\nlength = 0\n"),
        (1, LightProblem::BadValue("length".into()))
    );
    assert_eq!(
        problem("[[hid_report]]\nreport = 256\nlength = 2\n"),
        (1, LightProblem::BadValue("report".into()))
    );
    assert_eq!(
        problem("[[hid_report]]\nreport = 1\n"),
        (1, LightProblem::BadValue("length".into()))
    );
    assert_eq!(problem("hid_report = 3\n"), (1, LightProblem::BadList));
    let many: String = (0..17)
        .map(|report| format!("[[hid_report]]\nreport = {report}\nlength = 1\n"))
        .collect();
    assert_eq!(problem(&many), (1, LightProblem::BadList));
}

#[test]
fn lights_and_bindings_live_in_one_file() {
    let mapping = mapping(&format!(
        "{PLAY_AND_SYNC}[[binding]]\nhid = \"bit 1 0 3\"\ncommand = \"deck.play_pause\"\ndeck = \"a\"\n"
    ));
    assert_eq!(mapping.len(), 1);
    assert_eq!(mapping.lights().len(), 4);
}
