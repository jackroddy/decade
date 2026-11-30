use una::{Face, Flow, Length, Look, Spec, Ui};

use super::agents::{self, ATTENTION, DONE, WORKING};
use super::input::Action;
use super::link::Link;
use super::pane_chrome::button as icon;
use super::popups::{Renamed, Target, menu_at};
use super::state::Chrome;
use crate::wire::ViewerMessage;

const SIDEBAR_ICON: char = '\u{f035c}';
const PALETTE_ICON: char = '\u{f0349}';
const NEW_TAB_ICON: char = '\u{f0415}';

/// The most characters of a label a tab's pill shows.
const TAB_LABEL: usize = 16;

/// Builds the top bar, sends the commands of what was clicked on it, and
/// returns the actions the viewer takes itself.
pub fn build(ui: &mut Ui, chrome: &Chrome, link: &Link) -> Vec<Action> {
    let mut actions = Vec::new();
    let spec = Spec {
        id: ui.id("##top bar"),
        flow: Flow::Row,
        width: Length::Fill(1),
        height: Length::Children,
        pad: [4, 2, 4, 2],
        ..Spec::default()
    };
    ui.group(spec, |ui| {
        if icon(ui, "##sidebar", SIDEBAR_ICON, "Show or hide the sidebar") {
            actions.push(Action::Sidebar);
        }
        if let Some(workspace) = chrome.workspace() {
            ui.space(Length::Cells(1));
            let name = ui.leaf(Spec {
                id: ui.id("##workspace name"),
                text: &workspace.name,
                width: Length::Text,
                height: Length::Cells(1),
                face: Face::ChromeBold,
                pad: [0, 3, 0, 0],
                click: true,
                ..Spec::default()
            });
            if name.double_clicked {
                actions.push(Action::Rename(Renamed::Workspace(workspace.id)));
            } else if name.right_clicked {
                let target = Target::Workspace(workspace.id);
                actions.push(Action::Menu(target, menu_at(&name)));
            }
            ui.space(Length::Cells(2));
            actions.extend(tabs(ui, chrome, link));
        } else {
            ui.space(Length::Fill(1));
        }
        if icon(ui, "##new tab", NEW_TAB_ICON, "Open a new tab") {
            actions.push(Action::NewTab);
        }
        for state in [WORKING, DONE, ATTENTION] {
            let count = (chrome.sidebar_order().into_iter())
                .filter(|&id| chrome.live_state(id) == state)
                .count();
            if count == 0 {
                continue;
            }
            ui.space(Length::Cells(1));
            let text = format!("{} {count} {}", agents::mark(state), agents::label(state));
            let tint = agents::tint(ui.palette(), state);
            let look = Look {
                text: Some(tint),
                ..Look::default()
            };
            let mut style = una::Style::small(ui.palette());
            style.plain = look;
            let mut clicked = false;
            ui.style(style, |ui| clicked = ui.button(&text).clicked);
            if clicked && let Some(workspace) = chrome.next_in(state) {
                link.send(ViewerMessage::ShowWorkspace { workspace });
            }
        }
        ui.space(Length::Cells(1));
        if icon(ui, "##palette", PALETTE_ICON, "Open the command palette") {
            actions.push(Action::Palette);
        }
    });
    actions
}

/// One pill per tab of the shown workspace, numbered from 1, with the
/// mark of the most urgent state of its agents. A double click on a pill
/// renames its tab, and a right click opens its menu.
fn tabs(ui: &mut Ui, chrome: &Chrome, link: &Link) -> Option<Action> {
    let workspace = chrome.workspace()?;
    let labels: Vec<String> = (workspace.tabs.iter().enumerate())
        .map(|(index, &tab)| {
            let label: String = chrome.tab_label(tab).chars().take(TAB_LABEL).collect();
            match chrome.tab_state(tab) {
                0 => format!("{} {label}", index + 1),
                state => format!("{} {label} {}", index + 1, agents::mark(state)),
            }
        })
        .collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let before = (workspace.tabs.iter()).position(|&tab| tab == workspace.tab);
    let mut shown = before.unwrap_or(0);
    let signal = ui.tabs(ui.id("##tabs"), &labels, &mut shown, false);
    if Some(shown) != before
        && let Some(&tab) = workspace.tabs.get(shown)
    {
        link.send(ViewerMessage::ShowTab { tab });
    }
    let (index, pill) = signal.hovered?;
    let &tab = workspace.tabs.get(index)?;
    if pill.double_clicked {
        Some(Action::Rename(Renamed::Tab(tab)))
    } else if pill.right_clicked {
        Some(Action::Menu(Target::Tab(tab), menu_at(&pill)))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use una::Event;

    use super::super::frames::{click, find, frame};
    use super::*;
    use crate::wire::{Agent, ServerMessage, Tab, TabPane, Workspace};

    fn tab(id: u32, label: &str) -> ServerMessage {
        ServerMessage::Tab(Tab {
            id,
            workspace: 1,
            seen: 0,
            name: String::new(),
            focused: id * 10,
            zoom: 0,
            float: crate::wire::Float::default(),
            nodes: Vec::new(),
            panes: vec![TabPane {
                id: id * 10,
                name: String::new(),
                flags: 0,
                waiting: String::new(),
                shown: 0,
                labels: vec![label.to_string()],
            }],
        })
    }

    fn workspace(id: u32, name: &str) -> ServerMessage {
        ServerMessage::Workspace(Workspace {
            id,
            name: name.to_string(),
            cwd: String::new(),
            branch: String::new(),
            group: 0,
            asleep: false,
            tab: 1,
            tabs: vec![1, 2],
        })
    }

    fn agent(pane: u32, state: u32) -> Agent {
        Agent {
            name: "coax".to_string(),
            pane,
            state,
            dim: 0,
            age: 0,
            message: String::new(),
            model: String::new(),
            context_used: 0,
            context_limit: 0,
            tokens_in: 0,
            tokens_out: 0,
            subagents: Vec::new(),
        }
    }

    #[test]
    fn a_click_on_a_tab_or_a_state_pill_shows_it() {
        let mut chrome = Chrome::default();
        for message in [
            workspace(1, "jack"),
            workspace(2, "foam"),
            tab(1, "coax"),
            tab(2, "cargo"),
            ServerMessage::Order { ids: vec![1, 2] },
            ServerMessage::Agents {
                workspace: 1,
                agents: vec![agent(10, 2)],
            },
            ServerMessage::Agents {
                workspace: 2,
                agents: vec![agent(0, 4)],
            },
            ServerMessage::Showing { id: 1 },
        ] {
            chrome.apply(message, 0);
        }
        let mut ui = Ui::new();
        let (link, sent) = Link::pair();
        let step = |ui: &mut Ui, now_ms, events| {
            frame(ui, now_ms, events, |ui| {
                build(ui, &chrome, &link);
            })
        };
        let texts = step(&mut ui, 0, Vec::new());
        assert!(find(&texts, "1 coax ●").is_some());
        let (press, release) = click(find(&texts, "2 cargo").unwrap());
        step(&mut ui, 10, press);
        step(&mut ui, 20, release);
        let (press, release) = click(find(&texts, "! 1 needs you").unwrap());
        step(&mut ui, 30, press);
        step(&mut ui, 40, release);
        let sent: Vec<String> = sent
            .try_iter()
            .map(|message| format!("{message:?}"))
            .collect();
        assert_eq!(
            sent,
            ["ShowTab { tab: 2 }", "ShowWorkspace { workspace: 2 }"]
        );
    }

    #[test]
    fn a_right_click_on_a_tab_opens_its_menu_and_a_double_click_renames_it() {
        let mut chrome = Chrome::default();
        for message in [
            workspace(1, "jack"),
            tab(1, "coax"),
            tab(2, "cargo"),
            ServerMessage::Showing { id: 1 },
        ] {
            chrome.apply(message, 0);
        }
        let mut ui = Ui::new();
        let (link, _sent) = Link::pair();
        let mut actions = Vec::new();
        let mut step = |ui: &mut Ui, now_ms, events| {
            frame(ui, now_ms, events, |ui| {
                actions.extend(build(ui, &chrome, &link));
            })
        };
        let texts = step(&mut ui, 0, Vec::new());
        let at = find(&texts, "2 cargo").unwrap();
        let (press, release) = click(at);
        let right = |pressed| Event::PointerButton {
            button: una::Button::Right,
            pressed,
            at: (at.0 + 4.0, at.1 + 4.0),
            time_ms: 0,
        };
        step(&mut ui, 10, vec![press[0].clone(), right(true)]);
        step(&mut ui, 20, vec![right(false)]);
        step(&mut ui, 1000, press.clone());
        step(&mut ui, 1010, release.clone());
        step(&mut ui, 1020, press);
        step(&mut ui, 1030, release);
        let actions: Vec<String> = actions.iter().map(|action| format!("{action:?}")).collect();
        assert_eq!(actions.len(), 2, "{actions:?}");
        assert!(actions[0].starts_with("Menu(Tab(2)"), "{actions:?}");
        assert_eq!(actions[1], "Rename(Tab(2))");
    }
}
