use una::{Align, Face, Flow, Key, KeyEvent, Layer, Length, Look, Point, Signal, Spec, Ui};

use super::agents;
use super::input::Action;
use super::link::Link;
use super::popups::{Target, menu_at};
use super::state::Chrome;
use crate::wire::{Axis, Node, Tab, ViewerMessage, Workspace};

/// The pixels between tiles and around the grid.
const GAP: i32 = 12;

/// The share of a split's room in thousandths, for `Length::Fill`.
const WHOLE: f32 = 1000.0;

/// What a drag in the picker carries: the workspace being moved.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Moved(u32);

/// The workspace picker, a grid of a tile per workspace and a last tile
/// for a new workspace.
#[derive(Default)]
pub struct Picker {
    /// The selected tile while the picker is open, by its index in the
    /// grid, and whether the grid has had keyboard focus.
    open: Option<(usize, bool)>,
}

impl Picker {
    /// Opens the picker with the shown workspace selected, or closes it.
    pub fn toggle(&mut self, chrome: &Chrome) {
        if self.open.is_some() {
            self.open = None;
            return;
        }
        let ids = ids(chrome);
        let selected = ids.iter().position(|&id| id == chrome.showing);
        self.open = Some((selected.unwrap_or(0), false));
    }

    /// Builds the open picker, sends the commands of what was chosen in
    /// it, and returns the actions the viewer takes itself.
    pub fn build(&mut self, ui: &mut Ui, chrome: &Chrome, link: &Link) -> Vec<Action> {
        let mut actions = Vec::new();
        let Some((mut selected, focused)) = self.open else {
            return actions;
        };
        let ids = ids(chrome);
        let count = ids.len() + 1;
        let columns = (count as f64).sqrt().ceil() as usize;
        selected = selected.min(count - 1);
        let id = ui.id("##picker");
        let mut chosen = false;
        for key in ui.take_keys(id) {
            if !key.pressed {
                continue;
            }
            if key.key == Key::Escape {
                self.open = None;
                return actions;
            }
            if key.key == Key::Enter {
                chosen = true;
            } else if key.mods.shift && selected < ids.len() {
                let to = step(&key, selected, ids.len(), columns);
                if to != selected {
                    link.send(ViewerMessage::MoveWorkspace {
                        workspace: ids[selected],
                        index: to as u32,
                    });
                    selected = to;
                }
            } else {
                selected = step(&key, selected, count, columns);
            }
        }
        let palette = ui.palette().clone();
        let spec = Spec {
            id,
            flow: Flow::Column,
            width: Length::Fill(1),
            height: Length::Fill(1),
            pad: [GAP; 4],
            float: Some(Point { x: 0, y: 0 }),
            focus: true,
            look: Look {
                fill: Some(palette.dark_background),
                ..Look::default()
            },
            ..Spec::default()
        };
        ui.layer(Layer::Popup, |ui| {
            ui.group(spec, |ui| {
                for row in 0..count.div_ceil(columns) {
                    if row > 0 {
                        ui.space(Length::Px(GAP));
                    }
                    let spec = Spec {
                        flow: Flow::Row,
                        width: Length::Fill(1),
                        height: Length::Fill(1),
                        ..Spec::default()
                    };
                    ui.group(spec, |ui| {
                        for index in row * columns..(row + 1) * columns {
                            if index > row * columns {
                                ui.space(Length::Px(GAP));
                            }
                            if index >= count {
                                ui.space(Length::Fill(1));
                                continue;
                            }
                            let workspace = ids.get(index).and_then(|id| chrome.workspaces.get(id));
                            let signal = tile(ui, chrome, workspace, index == selected);
                            if signal.clicked || signal.double_clicked {
                                selected = index;
                            }
                            chosen |= signal.double_clicked;
                            if let Some(workspace) = workspace {
                                if signal.right_clicked {
                                    let target = Target::Workspace(workspace.id);
                                    actions.push(Action::Menu(target, menu_at(&signal)));
                                }
                                ui.drag(signal, Moved(workspace.id));
                            }
                            if let Some(Moved(moved)) = ui.dropped::<Moved>(signal) {
                                let index = index.min(ids.len() - 1);
                                link.send(ViewerMessage::MoveWorkspace {
                                    workspace: moved,
                                    index: index as u32,
                                });
                                selected = index;
                            }
                        }
                    });
                }
            });
        });
        if !focused {
            ui.focus(id);
        }
        self.open = Some((selected, true));
        if chosen {
            self.open = None;
            match ids.get(selected) {
                Some(&workspace) => link.send(ViewerMessage::ShowWorkspace { workspace }),
                None => actions.push(Action::NewWorkspace),
            }
        }
        actions
    }
}

/// The workspaces in the picker's order.
fn ids(chrome: &Chrome) -> Vec<u32> {
    (chrome.order.iter().copied())
        .filter(|id| chrome.workspaces.contains_key(id))
        .collect()
}

/// The tile an arrow key moves the selection to from `selected`, among
/// `count` tiles in rows of `columns`.
fn step(key: &KeyEvent, selected: usize, count: usize, columns: usize) -> usize {
    let last = count.saturating_sub(1);
    match key.key {
        Key::Left => selected.saturating_sub(1),
        Key::Right => (selected + 1).min(last),
        Key::Up if selected >= columns => selected - columns,
        Key::Down if selected + columns <= last => selected + columns,
        _ => selected,
    }
}

/// A workspace's tile: its name and state over its shown tab's split,
/// or the tile for a new workspace when `workspace` is `None`.
fn tile(ui: &mut Ui, chrome: &Chrome, workspace: Option<&Workspace>, selected: bool) -> Signal {
    let palette = ui.palette().clone();
    let border = if selected {
        palette.accent
    } else {
        palette.border
    };
    let mut spec = Spec {
        width: Length::Fill(1),
        height: Length::Fill(1),
        pad: [8, 6, 8, 8],
        radius: 8,
        clip: true,
        look: Look {
            fill: Some(palette.lighter_background),
            border: Some(border),
            ..Look::default()
        },
        click: true,
        ..Spec::default()
    };
    let Some(workspace) = workspace else {
        spec.id = ui.id("##new workspace tile");
        return ui.group(spec, |ui| {
            ui.space(Length::Fill(1));
            ui.leaf(Spec {
                text: "+ new workspace",
                width: Length::Fill(1),
                height: Length::Text,
                align: Align::Center,
                face: Face::Chrome,
                ..Spec::default()
            });
            ui.space(Length::Fill(1));
        });
    };
    let mut signal = Signal::default();
    ui.keyed(workspace.id, |ui| {
        spec.id = ui.id("##tile");
        signal = ui.group(spec, |ui| {
            let state = chrome.live_state(workspace.id);
            ui.row(|ui| {
                ui.leaf(Spec {
                    text: &workspace.name,
                    width: Length::Fill(1),
                    height: Length::Text,
                    face: Face::ChromeBold,
                    ..Spec::default()
                });
                if state != 0 {
                    let mut buffer = [0; 4];
                    ui.leaf(Spec {
                        text: agents::mark(state).encode_utf8(&mut buffer),
                        width: Length::Text,
                        height: Length::Text,
                        look: Look {
                            text: Some(agents::tint(&palette, state)),
                            ..Look::default()
                        },
                        ..Spec::default()
                    });
                }
            });
            ui.space(Length::Px(6));
            match chrome.tabs.get(&workspace.tab) {
                Some(tab) if !workspace.asleep => {
                    split(ui, tab, &tab.nodes, Length::Fill(1), Length::Fill(1));
                }
                _ => {
                    ui.leaf(Spec {
                        text: if workspace.asleep { "asleep" } else { "" },
                        width: Length::Fill(1),
                        height: Length::Fill(1),
                        look: Look {
                            text: Some(palette.light_foreground),
                            ..Look::default()
                        },
                        ..Spec::default()
                    });
                }
            }
        });
    });
    signal
}

/// Builds the subtree that starts at `nodes[0]`, `width` by `height`,
/// and returns the nodes after it.
fn split<'a>(
    ui: &mut Ui,
    tab: &Tab,
    nodes: &'a [Node],
    width: Length,
    height: Length,
) -> &'a [Node] {
    let Some((node, rest)) = nodes.split_first() else {
        return nodes;
    };
    let palette = ui.palette().clone();
    match *node {
        Node::Pane(id) => {
            let name = (tab.panes.iter())
                .find(|pane| pane.id == id)
                .map_or("", |pane| pane.name.as_str());
            let focused = id == tab.focused;
            ui.leaf(Spec {
                text: name,
                width,
                height,
                pad: [6, 4, 6, 4],
                radius: 4,
                face: if focused {
                    Face::ChromeBold
                } else {
                    Face::Chrome
                },
                clip: true,
                look: Look {
                    fill: Some(palette.background),
                    border: Some(palette.border),
                    text: Some(if focused {
                        palette.foreground
                    } else {
                        palette.light_foreground
                    }),
                },
                ..Spec::default()
            });
            rest
        }
        Node::Split { axis, ratio } => {
            let first = (ratio * WHOLE).round().clamp(1.0, WHOLE - 1.0) as u16;
            let second = WHOLE as u16 - first;
            let flow = match axis {
                Axis::Horizontal => Flow::Row,
                Axis::Vertical => Flow::Column,
            };
            let spec = Spec {
                flow,
                width,
                height,
                ..Spec::default()
            };
            let mut rest = rest;
            ui.group(spec, |ui| {
                for share in [first, second] {
                    let (width, height) = match axis {
                        Axis::Horizontal => (Length::Fill(share), Length::Fill(1)),
                        Axis::Vertical => (Length::Fill(1), Length::Fill(share)),
                    };
                    rest = split(ui, tab, rest, width, height);
                }
            });
            rest
        }
    }
}

#[cfg(test)]
mod tests {
    use una::{Button, Event, Mods};

    use super::super::frames::{Text, click, find, frame};
    use super::*;
    use crate::wire::{ServerMessage, TabPane};

    fn chrome() -> Chrome {
        let mut chrome = Chrome::default();
        for id in 1..=3 {
            let workspace = Workspace {
                id,
                name: format!("w{id}"),
                cwd: String::new(),
                branch: String::new(),
                group: 0,
                asleep: false,
                tab: id * 10,
                tabs: vec![id * 10],
            };
            chrome.apply(ServerMessage::Workspace(workspace), 0);
        }
        let pane = |id, name: &str| TabPane {
            id,
            name: name.to_string(),
            flags: 0,
            waiting: String::new(),
            shown: 0,
            labels: vec!["sh".to_string()],
        };
        let tab = Tab {
            id: 10,
            workspace: 1,
            seen: 0,
            name: String::new(),
            focused: 1,
            zoom: 0,
            float: crate::wire::Float::default(),
            nodes: vec![
                Node::Split {
                    axis: Axis::Horizontal,
                    ratio: 0.5,
                },
                Node::Pane(1),
                Node::Pane(2),
            ],
            panes: vec![pane(1, "code"), pane(2, "shell")],
        };
        for message in [
            ServerMessage::Tab(tab),
            ServerMessage::Order { ids: vec![1, 2, 3] },
            ServerMessage::Showing { id: 2 },
        ] {
            chrome.apply(message, 0);
        }
        chrome
    }

    fn key(key: Key, shift: bool) -> Event {
        Event::Key(KeyEvent {
            key,
            code: 0,
            text: None,
            mods: Mods {
                shift,
                ..Mods::default()
            },
            pressed: true,
            repeat: false,
        })
    }

    fn sent(receiver: &std::sync::mpsc::Receiver<ViewerMessage>) -> Vec<String> {
        (receiver.try_iter())
            .map(|message| format!("{message:?}"))
            .collect()
    }

    #[test]
    fn a_tile_shows_its_workspaces_split_with_the_pane_names() {
        let chrome = chrome();
        let (link, _) = Link::pair();
        let mut picker = Picker::default();
        picker.toggle(&chrome);
        let mut ui = Ui::new();
        let texts = frame(&mut ui, 0, Vec::new(), |ui| {
            picker.build(ui, &chrome, &link);
        });
        let code = find(&texts, "code").unwrap();
        let shell = find(&texts, "shell").unwrap();
        assert_eq!(code.1, shell.1);
        assert!(code.0 < shell.0);
        assert!(find(&texts, "+ new workspace").is_some());
    }

    #[test]
    fn arrows_move_the_selection_shift_moves_the_workspace_and_enter_shows_it() {
        let chrome = chrome();
        let (link, receiver) = Link::pair();
        let mut picker = Picker::default();
        picker.toggle(&chrome);
        let mut ui = Ui::new();
        let mut step = |ui: &mut Ui, now_ms, events| {
            frame(ui, now_ms, events, |ui| {
                picker.build(ui, &chrome, &link);
            });
        };
        step(&mut ui, 0, Vec::new());
        step(&mut ui, 10, vec![key(Key::Left, true)]);
        assert_eq!(
            sent(&receiver),
            ["MoveWorkspace { workspace: 2, index: 0 }"]
        );
        step(&mut ui, 20, vec![key(Key::Down, false)]);
        step(&mut ui, 30, vec![key(Key::Enter, false)]);
        assert_eq!(sent(&receiver), ["ShowWorkspace { workspace: 3 }"]);
        assert!(picker.open.is_none());
    }

    #[test]
    fn enter_on_the_last_tile_asks_for_a_new_workspace() {
        let chrome = chrome();
        let (link, _) = Link::pair();
        let mut picker = Picker::default();
        picker.toggle(&chrome);
        let mut ui = Ui::new();
        let mut actions = Vec::new();
        for (now_ms, events) in [
            (0, Vec::new()),
            (10, vec![key(Key::Down, false), key(Key::Right, false)]),
            (20, vec![key(Key::Enter, false)]),
        ] {
            frame(&mut ui, now_ms, events, |ui| {
                actions.extend(picker.build(ui, &chrome, &link));
            });
        }
        assert_eq!(actions, [Action::NewWorkspace]);
    }

    #[test]
    fn a_click_selects_a_tile_a_double_click_shows_it_and_a_drag_moves_it() {
        let chrome = chrome();
        let (link, receiver) = Link::pair();
        let mut picker = Picker::default();
        picker.toggle(&chrome);
        let mut ui = Ui::new();
        let step = |picker: &mut Picker, ui: &mut Ui, now_ms, events| -> Vec<Text> {
            frame(ui, now_ms, events, |ui| {
                picker.build(ui, &chrome, &link);
            })
        };
        let texts = step(&mut picker, &mut ui, 0, Vec::new());
        let w1 = find(&texts, "w1").unwrap();
        let w3 = find(&texts, "w3").unwrap();
        let (press, release) = click(w3);
        step(&mut picker, &mut ui, 10, press.clone());
        step(&mut picker, &mut ui, 20, release.clone());
        assert_eq!(picker.open.map(|(selected, _)| selected), Some(2));
        assert!(sent(&receiver).is_empty());

        let at = |at: (f64, f64)| (at.0 + 4.0, at.1 + 4.0);
        let button = |pressed, at| Event::PointerButton {
            button: Button::Left,
            pressed,
            at,
            time_ms: 0,
        };
        step(
            &mut picker,
            &mut ui,
            1000,
            vec![Event::PointerMoved { at: at(w3) }, button(true, at(w3))],
        );
        step(
            &mut picker,
            &mut ui,
            1010,
            vec![Event::PointerMoved {
                at: at((w3.0, w3.1 + 60.0)),
            }],
        );
        step(
            &mut picker,
            &mut ui,
            1020,
            vec![Event::PointerMoved { at: at(w1) }],
        );
        step(&mut picker, &mut ui, 1030, vec![button(false, at(w1))]);
        assert_eq!(
            sent(&receiver),
            ["MoveWorkspace { workspace: 3, index: 0 }"]
        );

        step(&mut picker, &mut ui, 2000, press.clone());
        step(&mut picker, &mut ui, 2010, release.clone());
        step(&mut picker, &mut ui, 2020, press);
        step(&mut picker, &mut ui, 2030, release);
        assert_eq!(sent(&receiver), ["ShowWorkspace { workspace: 3 }"]);
    }
}
