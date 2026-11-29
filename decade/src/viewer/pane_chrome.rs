use una::{Button, Event, Flow, Length, Spec, Ui};

use super::state::Chrome;
use crate::wire::{
    CAPTURES, INPUT, PINNED, RESTARTABLE, SCRATCH, TabPane, ViewerMessage, Workspace,
};

const PIN_ICON: char = '\u{f0403}';
const UNPINNED_ICON: char = '\u{f0931}';
const SCRATCH_ICON: char = '\u{f0093}';
const UNSCRATCHED_ICON: char = '\u{f0096}';
const CAPTURES_ICON: char = '\u{f0100}';
const NO_CAPTURES_ICON: char = '\u{f05df}';
const INPUT_ICON: char = '\u{f037d}';
const NO_INPUT_ICON: char = '\u{f037e}';
const RESTART_ICON: char = '\u{f0450}';

/// Builds the tags and buttons decade adds to the bar of `pane`, and
/// returns the commands its buttons sent.
pub fn bar(ui: &mut Ui, pane: &TabPane, zoomed: bool, chrome: &Chrome) -> Vec<ViewerMessage> {
    let now = ui.now_ms();
    let flag = |bit: u32| pane.flags & bit != 0;
    let mut tags = Vec::new();
    if let Some(note) = chrome.point_note(pane.id) {
        tags.push(note.to_string());
    }
    if let Some(elapsed) = chrome.recording(pane.id, now) {
        tags.push(format!("rec {}", clock(elapsed)));
        ui.wake_at(now + 1000 - elapsed % 1000);
    }
    if let Some(label) = chrome.driven_label(pane.id) {
        tags.push(label.to_string());
    }
    if flag(PINNED) {
        tags.push("pinned".to_string());
    }
    if zoomed {
        tags.push("zoom".to_string());
    }
    if flag(SCRATCH) {
        tags.push("scratch".to_string());
        if flag(INPUT) {
            tags.push("input".to_string());
        }
    }
    let spec = Spec {
        flow: Flow::Row,
        width: Length::Children,
        height: Length::Children,
        ..Spec::default()
    };
    let mut sent = Vec::new();
    ui.group(spec, |ui| {
        for tag in &tags {
            ui.label(tag);
            ui.space(Length::Cells(1));
        }
        if flag(RESTARTABLE) && button(ui, "##restart", RESTART_ICON, "Restart the shell") {
            sent.push(ViewerMessage::Restart { pane: pane.id });
        }
        let mut toggles = vec![(
            CAPTURES,
            "##captures",
            (CAPTURES_ICON, NO_CAPTURES_ICON),
            "Let agents capture the pane without asking",
        )];
        if flag(SCRATCH) {
            toggles.push((
                INPUT,
                "##input",
                (INPUT_ICON, NO_INPUT_ICON),
                "Let agents play input in the pane without asking",
            ));
        }
        toggles.push((
            SCRATCH,
            "##scratch",
            (SCRATCH_ICON, UNSCRATCHED_ICON),
            "Make the pane a scratch pane",
        ));
        toggles.push((
            PINNED,
            "##pin",
            (PIN_ICON, UNPINNED_ICON),
            "Keep the pane when its program exits",
        ));
        for (bit, key, (on_icon, off_icon), tip) in toggles {
            let on = flag(bit);
            if button(ui, key, if on { on_icon } else { off_icon }, tip) {
                sent.push(ViewerMessage::SetFlag {
                    pane: pane.id,
                    flag: bit,
                    on: !on,
                });
            }
        }
    });
    sent
}

/// Builds what a pane of `workspace` with no client shows in place of
/// one, and returns the command its button sent.
pub fn placeholder(ui: &mut Ui, pane: &TabPane, workspace: &Workspace) -> Option<ViewerMessage> {
    let flag = |bit: u32| pane.flags & bit != 0;
    let waiting = format!("waiting for {}", pane.waiting);
    let (lines, button): (&[&str], _) = if workspace.asleep {
        (&["asleep"], Some("wake"))
    } else if flag(RESTARTABLE) {
        (&["shell exited"], Some("restart"))
    } else if flag(SCRATCH) {
        (&["scratch", "agents show things here"], None)
    } else if flag(PINNED) && !pane.waiting.is_empty() {
        (&[&waiting], None)
    } else {
        (&["no client"], None)
    };
    let spec = Spec {
        width: Length::Fill(1),
        height: Length::Fill(1),
        ..Spec::default()
    };
    let mut clicked = false;
    ui.group(spec, |ui| {
        ui.space(Length::Fill(1));
        for line in lines {
            centred(ui, |ui| ui.label(line));
        }
        if let Some(label) = button {
            centred(ui, |ui| clicked = ui.button(label).clicked);
        }
        ui.space(Length::Fill(1));
    });
    let message = match button {
        Some("wake") => ViewerMessage::Sleep {
            workspace: workspace.id,
            asleep: false,
        },
        _ => ViewerMessage::Restart { pane: pane.id },
    };
    clicked.then_some(message)
}

fn centred(ui: &mut Ui, children: impl FnOnce(&mut Ui)) {
    ui.row(|ui| {
        ui.space(Length::Fill(1));
        children(ui);
        ui.space(Length::Fill(1));
    });
}

/// An icon button with a tooltip, and whether it was clicked.
fn button(ui: &mut Ui, key: &str, icon: char, tip: &str) -> bool {
    let signal = ui.icon_button(ui.id(key), icon);
    ui.tooltip(signal, tip);
    signal.clicked
}

/// `ms` as minutes and seconds, such as `0:07`.
fn clock(ms: u64) -> String {
    let seconds = ms / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// Whether a `PanesSignal::close` in a build with `events` came from the x on a pane's bar.
pub fn close_clicked(events: &[Event]) -> bool {
    // una reports a click on the x and the `pane.close` command
    // alike. a click on the x comes with a left-button release in
    // the same build, and the command runs on a key or in the
    // build after a palette click
    // TODO: drop this once una lets decade leave `pane.close`
    //       out (una-a39472)
    events.iter().any(|event| {
        matches!(
            event,
            Event::PointerButton {
                button: Button::Left,
                pressed: false,
                ..
            }
        )
    })
}

#[cfg(test)]
mod tests {
    use una::{CellRect, FrameInput, Metrics, Modifier, Mods, PanePart, PaneTree, Shape, Size};

    use super::*;
    use crate::wire::{Recording, ServerMessage};

    /// A text a frame drew, and where.
    type Text = (String, (f64, f64));

    fn pane(flags: u32) -> TabPane {
        TabPane {
            id: 1,
            name: "code".to_string(),
            flags,
            waiting: String::new(),
            shown: 0,
            labels: vec!["sh".to_string()],
        }
    }

    /// The text of every shape a frame at `now_ms` drew, with the bar of
    /// `shown` built into a one-pane tree, and the commands the bar sent.
    fn frame(
        ui: &mut Ui,
        now_ms: u64,
        events: Vec<Event>,
        shown: &TabPane,
        chrome: &Chrome,
    ) -> (Vec<Text>, Vec<ViewerMessage>) {
        let cell = Size {
            width: 10,
            height: 20,
        };
        let input = FrameInput {
            window: Size {
                width: 800,
                height: 400,
            },
            scale: 120,
            metrics: Metrics {
                cell,
                large_cell: cell,
            },
            now_ms,
            events,
            clipboard: None,
            clipboard_types: Vec::new(),
            primary: None,
            primary_types: Vec::new(),
        };
        let area = CellRect {
            column: 0,
            row: 0,
            columns: 80,
            rows: 20,
        };
        let mut tree = PaneTree::new(area, shown.name.clone());
        let mut sent = Vec::new();
        let scene = ui.frame(input, |ui| {
            ui.panes(&mut tree, |ui, _, part| {
                if part == PanePart::Bar {
                    sent.extend(bar(ui, shown, true, chrome));
                }
            });
        });
        let texts = (scene.shapes.into_iter())
            .filter_map(|shape| match shape {
                Shape::Text { text, at, .. } => Some((text, (at.x as f64, at.y as f64))),
                _ => None,
            })
            .collect();
        (texts, sent)
    }

    #[test]
    fn the_bar_shows_the_panes_tags_while_the_pane_modifier_is_held() {
        let mut chrome = Chrome::default();
        let recordings = ServerMessage::Recordings {
            recordings: vec![Recording {
                pane: 1,
                age: 7_000,
            }],
        };
        chrome.apply(recordings, 0);
        let shown = pane(PINNED | SCRATCH | INPUT);
        let mut ui = Ui::new();
        ui.set_pane_modifier(Modifier::Logo);
        let logo = Mods {
            logo: true,
            ..Mods::default()
        };
        let shows = |texts: &[Text], text: &str| {
            (texts.iter())
                .find(|(shown, _)| shown == text)
                .map(|&(_, at)| at)
        };
        let (texts, _) = frame(&mut ui, 0, vec![Event::Mods(logo)], &shown, &chrome);
        assert!(shows(&texts, "scratch").is_none());
        let (texts, sent) = frame(&mut ui, 400, Vec::new(), &shown, &chrome);
        for tag in ["rec 0:07", "pinned", "zoom", "scratch", "input"] {
            assert!(shows(&texts, tag).is_some(), "{tag}");
        }
        assert!(sent.is_empty());

        let (x, y) = shows(&texts, &PIN_ICON.to_string()).unwrap();
        let press = |pressed| Event::PointerButton {
            button: Button::Left,
            pressed,
            at: (x + 4.0, y + 4.0),
            time_ms: 0,
        };
        let moved = Event::PointerMoved {
            at: (x + 4.0, y + 4.0),
        };
        frame(&mut ui, 500, vec![moved, press(true)], &shown, &chrome);
        let (_, sent) = frame(&mut ui, 520, vec![press(false)], &shown, &chrome);
        let sent: Vec<String> = sent.iter().map(|message| format!("{message:?}")).collect();
        assert_eq!(sent, ["SetFlag { pane: 1, flag: 1, on: false }"]);
    }

    #[test]
    fn a_recording_time_reads_as_minutes_and_seconds() {
        assert_eq!(clock(7_400), "0:07");
        assert_eq!(clock(125_000), "2:05");
    }

    #[test]
    fn only_a_left_release_counts_as_a_click_on_the_x() {
        let release = |button, pressed| Event::PointerButton {
            button,
            pressed,
            at: (0.0, 0.0),
            time_ms: 0,
        };
        assert!(close_clicked(&[release(Button::Left, false)]));
        assert!(!close_clicked(&[release(Button::Left, true)]));
        assert!(!close_clicked(&[release(Button::Right, false)]));
        assert!(!close_clicked(&[]));
    }
}
