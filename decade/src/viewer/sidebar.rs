use std::f32::consts::TAU;
use std::path::Path;

use una::{Align, Face, Flow, Layer, Length, Look, Point, Rect, Rgba, Signal, Spec, Ui, mix};

use super::agents::{self, ATTENTION, DONE, WORKING};
use super::input::Action;
use super::link::Link;
use super::pane_chrome::button;
use super::popups::{Target, menu_at};
use super::state::Chrome;
use crate::wire::{Group, ViewerMessage, Workspace};

/// The open sidebar's width, and the rail's, in cells.
const OPEN_WIDTH: u16 = 32;
const RAIL_WIDTH: u16 = 5;

/// The popover's width in cells.
const POPOVER_WIDTH: u16 = 34;

/// The pixels the popover reaches back over its tile.
const POPOVER_OVERLAP: i32 = 4;

const SLEEP_ICON: char = '\u{f04b2}';

/// How long a card takes to breathe in and out, in milliseconds.
const BREATH_MS: u64 = 1600;

/// The milliseconds between frames while a card breathes or pulses.
const BREATH_STEP_MS: u64 = 50;

/// The share of a pulse's colour in a pointed card's fill.
const POINTED_FILL: f32 = 0.3;

/// What a drag in the sidebar carries.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Dragged {
    Workspace(u32),
    Group(u32),
}

/// What the sidebar keeps from frame to frame.
#[derive(Default)]
pub struct Sidebar {
    /// The group whose name is being typed, 0 for a new group, and the text.
    editing: Option<(u32, String)>,

    /// Whether the field for `editing` has had keyboard focus.
    focused: bool,

    /// The workspace whose popover shows beside the rail, and its tile.
    popover: Option<(u32, Rect)>,
}

/// What a frame of the sidebar needs to know.
struct Frame<'a> {
    chrome: &'a Chrome,
    link: &'a Link,
    now_ms: u64,
    home: &'a Path,

    /// Whether a card breathes or pulses, so another frame is wanted soon.
    moving: bool,
}

impl Sidebar {
    /// Opens the field for the new name of `group`, or for a new group's
    /// name for 0.
    pub fn edit_group(&mut self, group: u32, chrome: &Chrome) {
        let name = (chrome.groups.iter())
            .find(|known| known.id == group)
            .map_or(String::new(), |known| known.name.clone());
        self.editing = Some((group, name));
        self.focused = false;
    }

    /// Builds the sidebar, open or closed to its rail as `chrome` says,
    /// sends the commands of what was clicked or dropped on it, and returns
    /// the actions the viewer takes itself.
    pub fn build(&mut self, ui: &mut Ui, chrome: &Chrome, link: &Link) -> Vec<Action> {
        let home = std::env::var_os("HOME").unwrap_or_default();
        let mut frame = Frame {
            chrome,
            link,
            now_ms: ui.now_ms(),
            home: Path::new(&home),
            moving: false,
        };
        let width = if chrome.sidebar {
            OPEN_WIDTH
        } else {
            RAIL_WIDTH
        };
        let spec = Spec {
            id: ui.id("##sidebar"),
            width: Length::Cells(width),
            height: Length::Fill(1),
            pad: [4, 4, 4, 4],
            click: true,
            ..Spec::default()
        };
        let mut actions = Vec::new();
        let signal = ui.scroll(spec, |ui| {
            if chrome.sidebar {
                self.open(ui, &mut frame, &mut actions);
            } else {
                self.rail(ui, &mut frame, &mut actions);
            }
        });
        if signal.right_clicked && chrome.sidebar {
            actions.push(Action::Menu(Target::Sidebar, menu_at(&signal)));
        }
        if frame.moving {
            ui.wake_at(frame.now_ms + BREATH_STEP_MS);
        }
        actions
    }

    fn open(&mut self, ui: &mut Ui, frame: &mut Frame, actions: &mut Vec<Action>) {
        let chrome = frame.chrome;
        let ungrouped = ui.leaf(Spec {
            id: ui.id("##workspaces"),
            text: "WORKSPACES",
            width: Length::Fill(1),
            height: Length::Cells(1),
            pad: [4, 2, 4, 2],
            look: Look {
                text: Some(ui.palette().light_foreground),
                ..Look::default()
            },
            ..Spec::default()
        });
        if let Some(Dragged::Workspace(workspace)) = ui.dropped::<Dragged>(ungrouped) {
            frame.link.send(ViewerMessage::GroupWorkspace {
                workspace,
                group: 0,
            });
        }
        let order = chrome.sidebar_order();
        let in_group = |group: u32| {
            (order.iter().copied()).filter(move |id| chrome.workspaces[id].group == group)
        };
        let grouped = |id: &u32| {
            let group = chrome.workspaces[id].group;
            chrome.groups.iter().any(|known| known.id == group)
        };
        for id in order.iter().filter(|id| !grouped(id)) {
            actions.extend(card(ui, frame, &chrome.workspaces[id]));
        }
        for (index, group) in chrome.groups.iter().enumerate() {
            ui.space(Length::Px(6));
            actions.extend(self.header(ui, frame, group, index));
            if !group.folded {
                for id in in_group(group.id) {
                    actions.extend(card(ui, frame, &chrome.workspaces[&id]));
                }
            }
        }
        ui.space(Length::Px(6));
        if matches!(self.editing, Some((0, _))) {
            self.field(ui, frame, "##new group");
        }
        ui.row(|ui| {
            if ui.button("+ new workspace").clicked {
                actions.push(Action::NewWorkspace);
            }
            if ui.button("+ new group").clicked {
                self.editing = Some((0, String::new()));
                self.focused = false;
            }
        });
    }

    /// A group's header: its fold mark, its name and the counts of its
    /// workspaces' states. A click folds or unfolds it, a double click
    /// renames it, and a right click opens its menu.
    fn header(
        &mut self,
        ui: &mut Ui,
        frame: &mut Frame,
        group: &Group,
        index: usize,
    ) -> Option<Action> {
        let chrome = frame.chrome;
        if matches!(self.editing, Some((id, _)) if id == group.id) {
            ui.keyed(group.id, |ui| self.field(ui, frame, "##rename group"));
            return None;
        }
        let members: Vec<u32> = (chrome.order.iter().copied())
            .filter(|id| {
                chrome
                    .workspaces
                    .get(id)
                    .is_some_and(|w| w.group == group.id)
            })
            .collect();
        let urgent = (members.iter())
            .map(|&id| chrome.live_state(id))
            .filter(|&state| state >= DONE)
            .max();
        let palette = ui.palette().clone();
        let mut fill = palette.dark_background;
        if let (Some(state), true) = (urgent, group.folded) {
            fill = mix(
                fill,
                breath_tint(&palette, state, false),
                breath(frame.now_ms),
            );
            frame.moving = true;
        }
        let mut counts = Vec::new();
        for state in [ATTENTION, DONE, WORKING] {
            let count = (members.iter())
                .filter(|&&id| chrome.live_state(id) == state)
                .count();
            if count > 0 {
                counts.push(format!("{} {count}", agents::mark(state)));
            }
        }
        if counts.is_empty() {
            counts.push(members.len().to_string());
        }
        let counts = counts.join("  ");
        let fold = if group.folded { "▸" } else { "▾" };
        let mut signal = Signal::default();
        ui.keyed(group.id, |ui| {
            let spec = Spec {
                id: ui.id("##header"),
                flow: Flow::Row,
                width: Length::Fill(1),
                height: Length::Children,
                pad: [8, 4, 8, 4],
                radius: 6,
                look: Look {
                    fill: Some(fill),
                    ..Look::default()
                },
                hovered: Some(Look {
                    fill: Some(palette.lighter_background),
                    ..Look::default()
                }),
                click: true,
                ..Spec::default()
            };
            signal = ui.group(spec, |ui| {
                text(
                    ui,
                    fold,
                    Length::Cells(2),
                    Face::Chrome,
                    palette.light_foreground,
                );
                text(
                    ui,
                    &group.name,
                    Length::Fill(1),
                    Face::ChromeBold,
                    palette.faded_foreground,
                );
                text(
                    ui,
                    &counts,
                    Length::Text,
                    Face::Chrome,
                    palette.light_foreground,
                );
            });
        });
        if signal.double_clicked {
            self.editing = Some((group.id, group.name.clone()));
            self.focused = false;
        } else if signal.clicked {
            frame.link.send(ViewerMessage::FoldGroup {
                group: group.id,
                folded: !group.folded,
            });
        }
        ui.drag(signal, Dragged::Group(group.id));
        match ui.dropped::<Dragged>(signal) {
            Some(Dragged::Group(moved)) if moved != group.id => {
                frame.link.send(ViewerMessage::MoveGroup {
                    group: moved,
                    index: index as u32,
                });
            }
            Some(Dragged::Workspace(workspace)) => {
                frame.link.send(ViewerMessage::GroupWorkspace {
                    workspace,
                    group: group.id,
                });
            }
            _ => {}
        }
        (signal.right_clicked).then(|| Action::Menu(Target::Group(group.id), menu_at(&signal)))
    }

    /// The field that takes a group's new name, or a new group's name.
    fn field(&mut self, ui: &mut Ui, frame: &Frame, key: &str) {
        let Some((group, text)) = &mut self.editing else {
            return;
        };
        let id = ui.id(key);
        let signal = ui.field(id, text, "group name");
        if !self.focused {
            ui.focus(id);
            self.focused = true;
        }
        if signal.cancelled {
            self.editing = None;
        } else if signal.submitted {
            let name = text.trim().to_string();
            if !name.is_empty() {
                frame.link.send(match *group {
                    0 => ViewerMessage::NewGroup { name },
                    group => ViewerMessage::RenameGroup { group, name },
                });
            }
            self.editing = None;
        }
    }

    /// The rail of the closed sidebar: a tile per workspace, with a
    /// popover of its agents beside the tile under the pointer.
    fn rail(&mut self, ui: &mut Ui, frame: &mut Frame, actions: &mut Vec<Action>) {
        let chrome = frame.chrome;
        let mut hovered = None;
        for id in chrome.sidebar_order() {
            let workspace = &chrome.workspaces[&id];
            let mut signal = Signal::default();
            ui.keyed(id, |ui| signal = tile(ui, frame, workspace));
            if signal.clicked && id != chrome.showing {
                frame
                    .link
                    .send(ViewerMessage::ShowWorkspace { workspace: id });
            }
            if signal.right_clicked {
                actions.push(Action::Menu(Target::Workspace(id), menu_at(&signal)));
            }
            if signal.hovered {
                hovered = Some((id, signal));
            }
            ui.space(Length::Px(4));
        }
        if ui.button("+").clicked {
            actions.push(Action::NewWorkspace);
        }
        if let Some((id, signal)) = hovered {
            self.popover = Some((id, signal.rect));
        }
        let Some((id, anchor)) = self.popover else {
            return;
        };
        let Some(workspace) = chrome.workspaces.get(&id) else {
            self.popover = None;
            return;
        };
        let signal = popover(ui, frame, workspace, anchor);
        if signal.clicked && id != chrome.showing {
            frame
                .link
                .send(ViewerMessage::ShowWorkspace { workspace: id });
        }
        if hovered.is_none() && !signal.hovered {
            self.popover = None;
            ui.wake_at(frame.now_ms);
        }
    }
}

/// A workspace's card: its name, directory and branch, and the state,
/// message and usage of the agent it shows first. A sleeping
/// workspace's card is its name alone. Returns the opening of its menu
/// when it was right clicked.
fn card(ui: &mut Ui, frame: &mut Frame, workspace: &Workspace) -> Option<Action> {
    let chrome = frame.chrome;
    let id = workspace.id;
    let current = id == chrome.showing;
    let palette = ui.palette().clone();
    let state = chrome.live_state(id);
    let mut fill = if current {
        palette.selection
    } else {
        palette.dark_background
    };
    if state >= DONE && !workspace.asleep {
        fill = mix(
            fill,
            breath_tint(&palette, state, current),
            breath(frame.now_ms),
        );
        frame.moving = true;
    }
    let mut border = None;
    if chrome
        .points
        .get(&id)
        .is_some_and(|point| point.value.0 != 0)
        && !current
    {
        let pulse = breath(frame.now_ms);
        fill = mix(fill, palette.magenta, POINTED_FILL * pulse);
        border = Some(mix(fill, palette.magenta, pulse));
        frame.moving = true;
    }
    let mut clicked = false;
    let mut menu = None;
    ui.keyed(id, |ui| {
        let spec = Spec {
            id: ui.id("##card"),
            width: Length::Fill(1),
            height: Length::Children,
            pad: [8, 4, 8, 4],
            radius: 6,
            look: Look {
                fill: Some(fill),
                border,
                ..Look::default()
            },
            hovered: (!current).then_some(Look {
                fill: Some(palette.lighter_background),
                border,
                ..Look::default()
            }),
            click: true,
            ..Spec::default()
        };
        let signal = ui.group(spec, |ui| card_lines(ui, frame, workspace, state));
        clicked = signal.clicked;
        if signal.right_clicked {
            menu = Some(Action::Menu(Target::Workspace(id), menu_at(&signal)));
        }
        ui.drag(signal, Dragged::Workspace(id));
        if let Some(Dragged::Workspace(moved)) = ui.dropped::<Dragged>(signal)
            && moved != id
        {
            drop_on_card(frame, moved, workspace);
        }
    });
    if clicked && !current {
        frame
            .link
            .send(ViewerMessage::ShowWorkspace { workspace: id });
    }
    ui.space(Length::Px(6));
    menu
}

/// Moves the workspace `moved` to the place of `target` in the picker's
/// order, and into its group.
fn drop_on_card(frame: &Frame, moved: u32, target: &Workspace) {
    let chrome = frame.chrome;
    if chrome
        .workspaces
        .get(&moved)
        .is_some_and(|w| w.group != target.group)
    {
        frame.link.send(ViewerMessage::GroupWorkspace {
            workspace: moved,
            group: target.group,
        });
    }
    if let Some(index) = chrome.order.iter().position(|&id| id == target.id) {
        frame.link.send(ViewerMessage::MoveWorkspace {
            workspace: moved,
            index: index as u32,
        });
    }
}

fn card_lines(ui: &mut Ui, frame: &Frame, workspace: &Workspace, state: u32) {
    let chrome = frame.chrome;
    let palette = ui.palette().clone();
    let current = workspace.id == chrome.showing;
    let name_color = if current {
        palette.foreground
    } else {
        palette.faded_foreground
    };
    ui.row(|ui| {
        text(
            ui,
            &workspace.name,
            Length::Fill(1),
            Face::ChromeBold,
            name_color,
        );
        if workspace.asleep {
            if button(ui, "##wake", SLEEP_ICON, "Wake the workspace") {
                frame.link.send(ViewerMessage::Sleep {
                    workspace: workspace.id,
                    asleep: false,
                });
            }
        } else if state >= DONE {
            let mark = agents::mark(state);
            if button(ui, "##clear", mark, "Return its agents to idle") {
                frame.link.send(ViewerMessage::ClearAgents {
                    workspace: workspace.id,
                });
            }
        }
    });
    if workspace.asleep {
        return;
    }
    ui.row(|ui| {
        let path = short_path(Path::new(&workspace.cwd), frame.home);
        text(
            ui,
            &path,
            Length::Text,
            Face::Chrome,
            palette.light_foreground,
        );
        if !workspace.branch.is_empty() {
            ui.space(Length::Cells(2));
            text(
                ui,
                &workspace.branch,
                Length::Fill(1),
                Face::Chrome,
                palette.cyan,
            );
        }
    });
    let shown = chrome.agents_of(workspace.id);
    let agent = shown.first().copied();
    let age = agent.map_or(0, |agent| {
        chrome.agent_age(workspace.id, agent.age, frame.now_ms)
    });
    let others = shown.len().saturating_sub(1);
    let line = agents::state_line(agent, age, others);
    let tint = agents::tint(&palette, agent.map_or(0, agents::live_state));
    text(ui, &line, Length::Fill(1), Face::Chrome, tint);
    let Some(agent) = agent else {
        return;
    };
    for line in [agents::message_line(agent), agents::usage(agent)]
        .into_iter()
        .flatten()
    {
        text(
            ui,
            &format!("  {line}"),
            Length::Fill(1),
            Face::Chrome,
            palette.light_foreground,
        );
    }
}

/// A workspace's tile on the rail: the first letters of its name, or the
/// sleep mark while it sleeps.
fn tile(ui: &mut Ui, frame: &mut Frame, workspace: &Workspace) -> Signal {
    let chrome = frame.chrome;
    let palette = ui.palette().clone();
    let current = workspace.id == chrome.showing;
    let state = chrome.live_state(workspace.id);
    let mut fill = if current {
        palette.selection
    } else {
        palette.lighter_background
    };
    if state >= DONE && !workspace.asleep {
        fill = mix(
            fill,
            breath_tint(&palette, state, current),
            breath(frame.now_ms),
        );
        frame.moving = true;
    }
    let initials: String = workspace.name.chars().take(2).collect();
    let mut buffer = [0; 4];
    let (shown, face) = if workspace.asleep {
        (&*SLEEP_ICON.encode_utf8(&mut buffer), Face::Icon)
    } else {
        (initials.as_str(), Face::ChromeBold)
    };
    ui.leaf(Spec {
        id: ui.id("##tile"),
        text: shown,
        width: Length::Fill(1),
        height: Length::Cells(1),
        pad: [0, 6, 0, 6],
        align: Align::Center,
        face,
        radius: 6,
        look: Look {
            fill: Some(fill),
            text: Some(match state {
                0 => palette.foreground,
                state => agents::tint(&palette, state),
            }),
            ..Look::default()
        },
        click: true,
        ..Spec::default()
    })
}

/// The card shown beside the rail for the workspace whose tile is at
/// `anchor`: its name and directory, and each agent's state, message and
/// sub-agents.
fn popover(ui: &mut Ui, frame: &Frame, workspace: &Workspace, anchor: Rect) -> Signal {
    let chrome = frame.chrome;
    let palette = ui.palette().clone();
    let mut signal = Signal::default();
    ui.layer(Layer::Popup, |ui| {
        let spec = Spec {
            id: ui.id("##popover"),
            width: Length::Cells(POPOVER_WIDTH),
            height: Length::Children,
            pad: [10, 6, 10, 6],
            radius: 8,
            // over the tile's edge, so the pointer keeps the popover
            // as it crosses from the tile
            float: Some(Point {
                x: anchor.right() - POPOVER_OVERLAP,
                y: anchor.y,
            }),
            look: Look {
                fill: Some(palette.raised_background),
                border: Some(palette.border),
                ..Look::default()
            },
            click: true,
            ..Spec::default()
        };
        signal = ui.group(spec, |ui| {
            text(
                ui,
                &workspace.name,
                Length::Fill(1),
                Face::ChromeBold,
                palette.foreground,
            );
            let path = short_path(Path::new(&workspace.cwd), frame.home);
            text(
                ui,
                &path,
                Length::Fill(1),
                Face::Chrome,
                palette.light_foreground,
            );
            let shown = chrome.agents_of(workspace.id);
            if shown.is_empty() {
                text(
                    ui,
                    "· no agent",
                    Length::Fill(1),
                    Face::Chrome,
                    palette.muted,
                );
            }
            for agent in shown {
                let age = chrome.agent_age(workspace.id, agent.age, frame.now_ms);
                let line = agents::state_line(Some(agent), age, 0);
                let tint = agents::tint(&palette, agents::live_state(agent));
                text(ui, &line, Length::Fill(1), Face::Chrome, tint);
                let lines =
                    (agents::message_line(agent).into_iter()).chain(agents::subagent_lines(agent));
                for line in lines {
                    text(
                        ui,
                        &format!("  {line}"),
                        Length::Fill(1),
                        Face::Chrome,
                        palette.light_foreground,
                    );
                }
            }
            text(
                ui,
                "click to show",
                Length::Fill(1),
                Face::Chrome,
                palette.muted,
            );
        });
    });
    signal
}

/// A box of one line of text in `face` and `color`.
fn text(ui: &mut Ui, text: &str, width: Length, face: Face, color: Rgba) {
    ui.leaf(Spec {
        text,
        width,
        height: Length::Cells(1),
        face,
        look: Look {
            text: Some(color),
            ..Look::default()
        },
        ..Spec::default()
    });
}

/// How far a breathing card is toward its state's tint at `now_ms`, from 0 to 1.
fn breath(now_ms: u64) -> f32 {
    let phase = (now_ms % BREATH_MS) as f32 / BREATH_MS as f32;
    (1.0 - (phase * TAU).cos()) / 2.0
}

/// The fill a breathing card fades toward.
fn breath_tint(palette: &una::Palette, state: u32, current: bool) -> Rgba {
    match (state, current) {
        (ATTENTION, false) => palette.dark_red,
        (ATTENTION, true) => palette.mid_red,
        (_, false) => palette.dark_green,
        (_, true) => palette.mid_green,
    }
}

/// `cwd` with `home` as `~` and every directory but the last cut to its
/// first letter, or its first two when the first is a dot.
fn short_path(cwd: &Path, home: &Path) -> String {
    let (head, rest) = match cwd.strip_prefix(home) {
        Ok(rest) if !home.as_os_str().is_empty() => ("~", rest),
        _ => ("", cwd.strip_prefix("/").unwrap_or(cwd)),
    };
    let names: Vec<_> = rest
        .iter()
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    let mut parts = vec![head.to_string()];
    for (i, name) in names.iter().enumerate() {
        if i + 1 == names.len() {
            parts.push(name.clone());
        } else {
            let letters = if name.starts_with('.') { 2 } else { 1 };
            parts.push(name.chars().take(letters).collect());
        }
    }
    let path = parts.join("/");
    if path.is_empty() {
        "/".to_string()
    } else {
        path
    }
}

#[cfg(test)]
mod tests {
    use una::{Event, Key, KeyEvent, Mods};

    use super::super::frames::{Text, click, find, frame};
    use super::*;
    use crate::wire::ServerMessage;

    fn workspace(id: u32, name: &str, group: u32, asleep: bool) -> ServerMessage {
        ServerMessage::Workspace(Workspace {
            id,
            name: name.to_string(),
            cwd: "/srv/projects/decade".to_string(),
            branch: String::new(),
            group,
            asleep,
            tab: 0,
            tabs: Vec::new(),
        })
    }

    fn group(id: u32, name: &str, folded: bool) -> Group {
        Group {
            id,
            name: name.to_string(),
            folded,
        }
    }

    /// The sidebar of "jack", ungrouped and shown, "nail", asleep in
    /// "work", and "foam" in "home", which is folded.
    fn chrome() -> Chrome {
        let mut chrome = Chrome::default();
        let groups = vec![group(7, "work", false), group(9, "home", true)];
        for message in [
            ServerMessage::Groups { groups },
            workspace(1, "jack", 0, false),
            workspace(2, "nail", 7, true),
            workspace(3, "foam", 9, false),
            ServerMessage::Order { ids: vec![1, 2, 3] },
            ServerMessage::Sidebar { open: true },
            ServerMessage::Showing { id: 1 },
        ] {
            chrome.apply(message, 0);
        }
        chrome
    }

    /// Builds the sidebar in a frame at `now_ms`, and returns what it drew
    /// and the commands it sent.
    fn build(
        ui: &mut Ui,
        sidebar: &mut Sidebar,
        chrome: &Chrome,
        now_ms: u64,
        events: Vec<Event>,
    ) -> (Vec<Text>, Vec<String>) {
        let (link, sent) = Link::pair();
        let texts = frame(ui, now_ms, events, |ui| {
            sidebar.build(ui, chrome, &link);
        });
        let sent = sent
            .try_iter()
            .map(|message| format!("{message:?}"))
            .collect();
        (texts, sent)
    }

    #[test]
    fn a_sleeping_card_is_one_row_and_a_folded_group_hides_its_cards() {
        let (mut ui, mut sidebar, chrome) = (Ui::new(), Sidebar::default(), chrome());
        let (texts, _) = build(&mut ui, &mut sidebar, &chrome, 0, Vec::new());
        let paths = texts
            .iter()
            .filter(|(text, _)| text == "/s/p/decade")
            .count();
        assert_eq!(paths, 1, "only jack's card shows its directory");
        assert!(find(&texts, "nail").is_some());
        assert!(find(&texts, "foam").is_none());
        assert!(find(&texts, "▸").is_some());
    }

    #[test]
    fn a_click_on_a_header_folds_its_group_and_a_card_dropped_on_it_joins_it() {
        let (mut ui, mut sidebar, chrome) = (Ui::new(), Sidebar::default(), chrome());
        let (texts, _) = build(&mut ui, &mut sidebar, &chrome, 0, Vec::new());
        let (press, release) = click(find(&texts, "work").unwrap());
        build(&mut ui, &mut sidebar, &chrome, 10, press);
        let (_, sent) = build(&mut ui, &mut sidebar, &chrome, 20, release);
        assert_eq!(sent, ["FoldGroup { group: 7, folded: true }"]);

        let jack = find(&texts, "jack").unwrap();
        let home = find(&texts, "home").unwrap();
        let (press, _) = click(jack);
        let (_, release) = click(home);
        build(&mut ui, &mut sidebar, &chrome, 1000, press);
        for step in 1..=4 {
            let at = (
                jack.0 + 4.0,
                jack.1 + (home.1 - jack.1) * step as f64 / 4.0 + 4.0,
            );
            let moved = vec![Event::PointerMoved { at }];
            build(&mut ui, &mut sidebar, &chrome, 1000 + step * 10, moved);
        }
        let (_, sent) = build(&mut ui, &mut sidebar, &chrome, 1100, release);
        assert_eq!(sent, ["GroupWorkspace { workspace: 1, group: 9 }"]);
    }

    #[test]
    fn a_double_click_on_a_header_renames_its_group() {
        let (mut ui, mut sidebar, chrome) = (Ui::new(), Sidebar::default(), chrome());
        let (texts, _) = build(&mut ui, &mut sidebar, &chrome, 0, Vec::new());
        let (press, release) = click(find(&texts, "work").unwrap());
        build(&mut ui, &mut sidebar, &chrome, 10, press.clone());
        build(&mut ui, &mut sidebar, &chrome, 20, release.clone());
        build(&mut ui, &mut sidebar, &chrome, 30, press);
        build(&mut ui, &mut sidebar, &chrome, 40, release);
        let key = |key| {
            Event::Key(KeyEvent {
                key,
                code: 0,
                text: None,
                mods: Mods::default(),
                pressed: true,
                repeat: false,
            })
        };
        build(&mut ui, &mut sidebar, &chrome, 50, vec![key(Key::End)]);
        let typed = vec![Event::Text("s".to_string())];
        build(&mut ui, &mut sidebar, &chrome, 60, typed);
        let (_, sent) = build(&mut ui, &mut sidebar, &chrome, 70, vec![key(Key::Enter)]);
        assert_eq!(sent, ["RenameGroup { group: 7, name: \"works\" }"]);
    }

    #[test]
    fn a_path_keeps_its_last_directory_whole_and_cuts_the_rest() {
        let home = Path::new("/home/someone");
        let short = |cwd: &str| short_path(Path::new(cwd), home);
        assert_eq!(short("/home/someone/projects/decade"), "~/p/decade");
        assert_eq!(short("/home/someone/.config/hypr"), "~/.c/hypr");
        assert_eq!(short("/home/someone"), "~");
        assert_eq!(short("/etc/systemd/system"), "/e/s/system");
        assert_eq!(short("/"), "/");
    }
}
