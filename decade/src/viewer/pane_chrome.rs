use una::{Flow, Length, Mark, Point, Spec, Ui};

use super::input::Action;
use super::popups::{Target, menu_at};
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
const MENU_ICON: char = '\u{f01d9}';

/// Builds the tags and buttons decade adds to the bar of `pane`, returns
/// the commands its buttons sent, and pushes the opening of the pane's
/// menu to `actions`.
pub fn bar(
    ui: &mut Ui,
    pane: &TabPane,
    zoomed: bool,
    chrome: &Chrome,
    actions: &mut Vec<Action>,
) -> Vec<ViewerMessage> {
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
        id: ui.id("##decade bar"),
        flow: Flow::Row,
        width: Length::Children,
        height: Length::Children,
        click: true,
        ..Spec::default()
    };
    let mut sent = Vec::new();
    let tags_signal = ui.group(spec, |ui| {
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
        let signal = ui.icon_button(ui.id("##menu"), MENU_ICON);
        ui.tooltip(signal, "Open the pane's menu");
        if signal.clicked {
            let at = Point {
                x: signal.rect.x,
                y: signal.rect.bottom(),
            };
            actions.push(Action::Menu(Target::Pane(pane.id), at));
        }
    });
    if tags_signal.right_clicked {
        actions.push(Action::Menu(Target::Pane(pane.id), menu_at(&tags_signal)));
    }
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
pub fn button(ui: &mut Ui, key: &str, icon: char, tip: &str) -> bool {
    let signal = ui.icon_button(ui.id(key), icon);
    ui.tooltip(signal, tip);
    signal.clicked
}

/// `ms` as minutes and seconds, such as `0:07`.
fn clock(ms: u64) -> String {
    let seconds = ms / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// The mark una draws on the outline of `pane`, the most urgent one
/// when several apply: a recording, then an agent's input playing, then
/// an agent's point, then an agent needing attention.
pub fn mark(ui: &Ui, pane: u32, chrome: &Chrome) -> Option<Mark> {
    let palette = ui.palette();
    let (color, pulse) = if chrome.recording(pane, ui.now_ms()).is_some() {
        (palette.red, true)
    } else if chrome.driven_label(pane).is_some() {
        (palette.yellow, true)
    } else if chrome.pointed(pane) {
        (palette.magenta, true)
    } else if chrome.needs_attention(pane) {
        (palette.light_red, false)
    } else {
        return None;
    };
    Some(Mark { color, pulse })
}

#[cfg(test)]
mod tests {
    use una::{CellRect, Event, Modifier, Mods, PanePart, PaneTree};

    use super::super::frames::{self, Text, click, find};
    use super::*;
    use crate::wire::{Agent, Recording, ServerMessage};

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

    /// A frame with the bar of `shown` built into a one-pane tree, and
    /// the commands the bar sent.
    fn frame(
        ui: &mut Ui,
        now_ms: u64,
        events: Vec<Event>,
        shown: &TabPane,
        chrome: &Chrome,
    ) -> (Vec<Text>, Vec<ViewerMessage>) {
        let area = CellRect {
            column: 0,
            row: 0,
            columns: 80,
            rows: 20,
        };
        let mut tree = PaneTree::new(area, shown.name.clone());
        let mut sent = Vec::new();
        let texts = frames::frame(ui, now_ms, events, |ui| {
            ui.panes(&mut tree, |ui, _, part| {
                if part == PanePart::Bar {
                    sent.extend(bar(ui, shown, true, chrome, &mut Vec::new()));
                }
            });
        });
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
        ui.set_pane_modifier(Modifier::Ctrl);
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        let (texts, _) = frame(&mut ui, 0, vec![Event::Mods(ctrl)], &shown, &chrome);
        assert!(find(&texts, "scratch").is_none());
        let (texts, sent) = frame(&mut ui, 400, Vec::new(), &shown, &chrome);
        for tag in ["rec 0:07", "pinned", "zoom", "scratch", "input"] {
            assert!(find(&texts, tag).is_some(), "{tag}");
        }
        assert!(sent.is_empty());

        let (press, release) = click(find(&texts, &PIN_ICON.to_string()).unwrap());
        frame(&mut ui, 500, press, &shown, &chrome);
        let (_, sent) = frame(&mut ui, 520, release, &shown, &chrome);
        let sent: Vec<String> = sent.iter().map(|message| format!("{message:?}")).collect();
        assert_eq!(sent, ["SetFlag { pane: 1, flag: 1, on: false }"]);
    }

    #[test]
    fn a_recording_time_reads_as_minutes_and_seconds() {
        assert_eq!(clock(7_400), "0:07");
        assert_eq!(clock(125_000), "2:05");
    }

    #[test]
    fn a_pane_shows_its_most_urgent_mark_and_only_attention_holds_still() {
        let ui = Ui::new();
        let palette = ui.palette().clone();
        let mut chrome = Chrome::default();
        assert_eq!(mark(&ui, 1, &chrome), None);
        let agent = Agent {
            name: "coax".to_string(),
            pane: 1,
            state: 4,
            dim: 0,
            age: 0,
            message: String::new(),
            model: String::new(),
            context_used: 0,
            context_limit: 0,
            tokens_in: 0,
            tokens_out: 0,
            subagents: Vec::new(),
        };
        let agents = ServerMessage::Agents {
            workspace: 1,
            agents: vec![agent],
        };
        chrome.apply(agents, 0);
        let steady = |color| {
            Some(Mark {
                color,
                pulse: false,
            })
        };
        let pulsing = |color| Some(Mark { color, pulse: true });
        assert_eq!(mark(&ui, 1, &chrome), steady(palette.light_red));
        let point = ServerMessage::Point {
            workspace: 1,
            pane: 1,
            age: 0,
            note: String::new(),
        };
        chrome.apply(point, 0);
        assert_eq!(mark(&ui, 1, &chrome), pulsing(palette.magenta));
        let driven = ServerMessage::Driven {
            pane: 1,
            age: 0,
            label: "agent input".to_string(),
        };
        chrome.apply(driven, 0);
        assert_eq!(mark(&ui, 1, &chrome), pulsing(palette.yellow));
        let recordings = ServerMessage::Recordings {
            recordings: vec![Recording { pane: 1, age: 0 }],
        };
        chrome.apply(recordings, 0);
        assert_eq!(mark(&ui, 1, &chrome), pulsing(palette.red));
        assert_eq!(mark(&ui, 2, &chrome), None);
    }
}
