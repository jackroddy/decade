use una::{Answer, Button, Choice, Event, Face, Id, Key, Layer, Length, Look, MenuEntry, Point};
use una::{Signal, Spec, Ui};

use super::agents::{DONE, WORKING};
use super::input::Action;
use super::link::Link;
use super::state::Chrome;
use crate::wire::{self, CAPTURES, Consent, INPUT, PINNED, SCRATCH, ViewerMessage};

/// The rename field's width in cells, and the settings panel's.
const RENAME_WIDTH: u16 = 40;
const SETTINGS_WIDTH: u16 = 40;

/// The `kind` of a consent request to play input, and to resize a pane.
const INPUT_KIND: u32 = 4;
const RESIZE_KIND: u32 = 5;

/// What a right click in the viewer landed on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Pane(u32),
    Tab(u32),
    Workspace(u32),
    Group(u32),

    /// The open sidebar outside its cards and headers.
    Sidebar,
}

/// Something the rename field gives a new name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Renamed {
    Workspace(u32),
    Tab(u32),
    Pane(u32),
}

impl Renamed {
    fn title(self) -> &'static str {
        match self {
            Renamed::Workspace(_) => "Rename workspace",
            Renamed::Tab(_) => "Rename tab",
            Renamed::Pane(_) => "Rename pane",
        }
    }

    /// The name it has now.
    fn name(self, chrome: &Chrome) -> String {
        let name = match self {
            Renamed::Workspace(id) => chrome.workspaces.get(&id).map(|w| &w.name),
            Renamed::Tab(id) => chrome.tabs.get(&id).map(|tab| &tab.name),
            Renamed::Pane(id) => (chrome.tab().into_iter())
                .flat_map(|tab| &tab.panes)
                .find(|pane| pane.id == id)
                .map(|pane| &pane.name),
        };
        name.cloned().unwrap_or_default()
    }

    /// The command that gives it `name`, when the server takes that name.
    fn command(self, name: String) -> Option<ViewerMessage> {
        match self {
            Renamed::Tab(tab) => Some(ViewerMessage::RenameTab { tab, name }),
            _ if name.is_empty() => None,
            Renamed::Workspace(workspace) => {
                Some(ViewerMessage::RenameWorkspace { workspace, name })
            }
            Renamed::Pane(pane) => Some(ViewerMessage::RenamePane { pane, name }),
        }
    }
}

/// What a menu entry does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Command {
    Flag {
        pane: u32,
        flag: u32,
        on: bool,
    },
    Zoom(u32),
    Rename(Renamed),

    /// Return the workspace's agents that are done or need attention to idle.
    Clear(u32),

    /// Put the workspace in the group, or take it out of its group for 0.
    Group {
        workspace: u32,
        group: u32,
    },
    Sleep {
        workspace: u32,
        asleep: bool,
    },
    ChangeDirectory(u32),
    CloseWorkspace(u32),
    RenameGroup(u32),
    SleepGroup {
        group: u32,
        asleep: bool,
    },
    DeleteGroup(u32),
    NewGroup,
}

#[derive(Debug)]
struct Entry {
    label: String,

    /// The text a first click turns the entry into, when it needs a second.
    confirm: Option<String>,
    command: Command,
}

fn entry(label: impl Into<String>, command: Command) -> Entry {
    Entry {
        label: label.into(),
        confirm: None,
        command,
    }
}

/// The entries of the menu for `target`, with `zoomed` the zoomed pane of
/// the shown tab.
fn entries(target: Target, chrome: &Chrome, zoomed: Option<u32>) -> Vec<Entry> {
    match target {
        Target::Pane(id) => pane_entries(id, chrome, zoomed),
        Target::Tab(id) => vec![entry("Rename", Command::Rename(Renamed::Tab(id)))],
        Target::Workspace(id) => workspace_entries(id, chrome),
        Target::Group(id) => group_entries(id, chrome),
        Target::Sidebar => vec![entry("New group", Command::NewGroup)],
    }
}

fn pane_entries(id: u32, chrome: &Chrome, zoomed: Option<u32>) -> Vec<Entry> {
    let Some(pane) = (chrome.tab().into_iter())
        .flat_map(|tab| &tab.panes)
        .find(|pane| pane.id == id)
    else {
        return Vec::new();
    };
    let on = |flag: u32| pane.flags & flag != 0;
    let choose = |flag: u32, set: &str, unset: &str| {
        let command = Command::Flag {
            pane: id,
            flag,
            on: !on(flag),
        };
        entry(if on(flag) { set } else { unset }, command)
    };
    let mut entries = vec![
        choose(PINNED, "Unpin", "Pin"),
        entry(
            if zoomed == Some(id) { "Unzoom" } else { "Zoom" },
            Command::Zoom(id),
        ),
        choose(SCRATCH, "Unmark as scratch", "Mark as scratch"),
        choose(CAPTURES, "Stop accepting captures", "Accept captures"),
    ];
    if on(SCRATCH) {
        entries.push(choose(INPUT, "Stop accepting input", "Accept input"));
    }
    entries.push(entry("Rename", Command::Rename(Renamed::Pane(id))));
    entries
}

fn workspace_entries(id: u32, chrome: &Chrome) -> Vec<Entry> {
    let Some(workspace) = chrome.workspaces.get(&id) else {
        return Vec::new();
    };
    let state = chrome.live_state(id);
    let mut entries = Vec::new();
    if state >= DONE {
        entries.push(entry("Clear", Command::Clear(id)));
    }
    entries.push(entry("Rename", Command::Rename(Renamed::Workspace(id))));
    for group in &chrome.groups {
        if group.id != workspace.group {
            let command = Command::Group {
                workspace: id,
                group: group.id,
            };
            entries.push(entry(format!("Move to {}", group.name), command));
        }
    }
    if let Some(own) = chrome.groups.iter().find(|own| own.id == workspace.group) {
        let command = Command::Group {
            workspace: id,
            group: 0,
        };
        entries.push(entry(format!("Move out of {}", own.name), command));
    }
    if workspace.asleep {
        let command = Command::Sleep {
            workspace: id,
            asleep: false,
        };
        entries.push(entry("Wake", command));
    } else {
        let command = Command::Sleep {
            workspace: id,
            asleep: true,
        };
        entries.push(Entry {
            confirm: (state == WORKING)
                .then(|| format!("Sleep {} while its agent works", workspace.name)),
            ..entry("Sleep", command)
        });
    }
    entries.push(entry("Change directory…", Command::ChangeDirectory(id)));
    entries.push(Entry {
        confirm: Some(format!("Close {} and its panes", workspace.name)),
        ..entry("Close…", Command::CloseWorkspace(id))
    });
    entries
}

fn group_entries(id: u32, chrome: &Chrome) -> Vec<Entry> {
    let Some(group) = chrome.groups.iter().find(|group| group.id == id) else {
        return Vec::new();
    };
    let members: Vec<_> = (chrome.workspaces.values())
        .filter(|workspace| workspace.group == id)
        .collect();
    let mut entries = vec![entry("Rename", Command::RenameGroup(id))];
    if members.iter().any(|workspace| !workspace.asleep) {
        let working = (members.iter()).any(|workspace| chrome.live_state(workspace.id) == WORKING);
        let command = Command::SleepGroup {
            group: id,
            asleep: true,
        };
        entries.push(Entry {
            confirm: working.then(|| format!("Sleep {} while an agent works", group.name)),
            ..entry("Sleep all", command)
        });
    }
    if members.iter().any(|workspace| workspace.asleep) {
        let command = Command::SleepGroup {
            group: id,
            asleep: false,
        };
        entries.push(entry("Wake all", command));
    }
    entries.push(entry("Delete", Command::DeleteGroup(id)));
    entries
}

/// Where a menu opened by a click on the box of `signal` goes: at the
/// pointer, or below the box when the pointer is not over it.
pub fn menu_at(signal: &Signal) -> Point {
    let rect = signal.rect;
    match signal.at {
        Some((x, y)) => Point {
            x: rect.x + x as i32,
            y: rect.y + y as i32,
        },
        None => Point {
            x: rect.x,
            y: rect.bottom(),
        },
    }
}

/// The open context menu, the rename field, the settings panel and the
/// consent dialog.
#[derive(Default)]
pub struct Popups {
    /// What the open menu is for, and where it opened.
    menu: Option<(Target, Point)>,
    rename: Option<Rename>,

    /// Whether the settings panel is open, and whether it has given its
    /// first toggle keyboard focus.
    settings: Option<bool>,

    /// The consent request this viewer answered, until the server takes
    /// it out of the state.
    answered: u32,
}

struct Rename {
    renamed: Renamed,
    text: String,

    /// Whether the field has had keyboard focus.
    focused: bool,
}

impl Popups {
    pub fn open_menu(&mut self, ui: &mut Ui, target: Target, at: Point) {
        self.menu = Some((target, at));
        ui.open_menu(ui.id("##context menu"), at);
    }

    /// Opens the rename field for `renamed`, holding the name it has.
    pub fn rename(&mut self, renamed: Renamed, chrome: &Chrome) {
        self.rename = Some(Rename {
            renamed,
            text: renamed.name(chrome),
            focused: false,
        });
    }

    pub fn open_settings(&mut self) {
        self.settings = Some(false);
    }

    /// Builds what is open, sends the commands of what ran in it, and
    /// returns the actions the viewer takes itself. `zoomed` is the shown
    /// tab's zoomed pane.
    pub fn build(
        &mut self,
        ui: &mut Ui,
        chrome: &Chrome,
        link: &Link,
        zoomed: Option<u32>,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        if let Some(command) = self.menu(ui, chrome, zoomed) {
            match run(command, link) {
                Some(Action::Rename(renamed)) => self.rename(renamed, chrome),
                Some(action) => actions.push(action),
                None => {}
            }
        }
        self.rename_field(ui, link);
        self.settings_panel(ui, chrome, link);
        self.consent(ui, &chrome.consent, link);
        actions
    }

    /// Builds the open menu, and returns the command of the entry that ran.
    fn menu(&mut self, ui: &mut Ui, chrome: &Chrome, zoomed: Option<u32>) -> Option<Command> {
        let (target, _) = self.menu?;
        let entries = entries(target, chrome, zoomed);
        let shown: Vec<MenuEntry> = (entries.iter())
            .map(|entry| MenuEntry {
                confirm: entry.confirm.as_deref(),
                destructive: matches!(entry.command, Command::DeleteGroup(_)),
                ..MenuEntry::new(&entry.label)
            })
            .collect();
        let signal = ui.menu(ui.id("##context menu"), &shown);
        if signal.selected.is_none() {
            self.menu = None;
        }
        signal.ran.map(|index| entries[index].command)
    }

    fn rename_field(&mut self, ui: &mut Ui, link: &Link) {
        let Some(rename) = &mut self.rename else {
            return;
        };
        let id = ui.id("##rename");
        let field = ui.id("##rename field");
        let mut signal = None;
        centred_box(ui, id, RENAME_WIDTH, |ui| {
            ui.label(rename.renamed.title());
            signal = Some(ui.field(field, &mut rename.text, "name"));
        });
        if !rename.focused {
            ui.focus(field);
            rename.focused = true;
        }
        let Some(signal) = signal else {
            return;
        };
        if signal.submitted
            && let Some(command) = rename.renamed.command(rename.text.trim().to_string())
        {
            link.send(command);
        }
        if signal.submitted || signal.cancelled || pressed_outside(ui, id) {
            self.rename = None;
        }
    }

    /// Builds the settings panel, a toggle for each of decade's settings,
    /// and sends the settings when one changed.
    fn settings_panel(&mut self, ui: &mut Ui, chrome: &Chrome, link: &Link) {
        let Some(focused) = &mut self.settings else {
            return;
        };
        let id = ui.id("##settings");
        let mut follow_pointer = chrome.follow_pointer;
        let mut side_buttons = chrome.side_buttons;
        let mut first = None;
        centred_box(ui, id, SETTINGS_WIDTH, |ui| {
            ui.label("Settings");
            first = Some(ui.toggle("Focus follows pointer", &mut follow_pointer));
            ui.toggle("Side mouse buttons reach programs", &mut side_buttons);
        });
        if !*focused && let Some(first) = first {
            ui.focus(first.id);
            *focused = true;
        }
        if (follow_pointer, side_buttons) != (chrome.follow_pointer, chrome.side_buttons) {
            link.send(ViewerMessage::Settings {
                follow_pointer,
                side_buttons,
            });
        }
        let escape = ui
            .events()
            .iter()
            .any(|event| matches!(event, Event::Key(key) if key.pressed && key.key == Key::Escape));
        if escape || pressed_outside(ui, id) {
            self.settings = None;
        }
    }

    /// Builds una's dialog for the waiting consent request, and sends the
    /// person's answer.
    fn consent(&mut self, ui: &mut Ui, consent: &Consent, link: &Link) {
        let request = consent.request;
        if request == 0 || request == self.answered {
            return;
        }
        let (labels, answers): (&[&str], &[wire::Answer]) = match consent.kind {
            INPUT_KIND => (
                &["Allow once", "Allow and accept input", "Deny"],
                &[wire::Answer::Once, wire::Answer::Accept, wire::Answer::Deny],
            ),
            RESIZE_KIND => (
                &["Allow", "Deny"],
                &[wire::Answer::Once, wire::Answer::Deny],
            ),
            _ => (
                &["Allow once", "Allow and accept captures", "Deny"],
                &[wire::Answer::Once, wire::Answer::Accept, wire::Answer::Deny],
            ),
        };
        let choices: Vec<Choice> = (labels.iter())
            .map(|&label| Choice {
                label,
                destructive: label == "Deny",
            })
            .collect();
        let detail = match consent.path.as_str() {
            "" => consent.detail.clone(),
            path => format!("{} {path}", consent.detail),
        };
        let mut answer = None;
        ui.keyed(("consent", request), |ui| {
            let id = ui.id("##consent");
            answer = ui.dialog(id, &consent.question, &detail, &choices);
        });
        let answer = match answer {
            Some(Answer::Choice(index)) => answers[index],
            Some(Answer::Dismissed) => wire::Answer::Deny,
            None => return,
        };
        link.send(ViewerMessage::Answer { request, answer });
        self.answered = request;
    }
}

/// Builds a box `width` cells wide with `children` in it, on the popup
/// layer, centred across the window a quarter of the way down.
fn centred_box(ui: &mut Ui, id: Id, width: u16, children: impl FnOnce(&mut Ui)) {
    let cell = ui.text_size(" ", Face::Chrome);
    let window = ui.rect(ui.id("decade.window")).unwrap_or_default();
    let width = width as i32 * cell.width;
    let at = Point {
        x: ((window.width - width) / 2).max(0),
        y: window.height / 4,
    };
    let palette = ui.palette().clone();
    ui.layer(Layer::Popup, |ui| {
        let spec = Spec {
            id,
            width: Length::Px(width),
            height: Length::Children,
            pad: [10, 6, 10, 10],
            radius: 8,
            float: Some(at),
            look: Look {
                fill: Some(palette.raised_background),
                border: Some(palette.border),
                ..Look::default()
            },
            ..Spec::default()
        };
        ui.group(spec, children);
    });
}

/// Whether the left button went down outside the box `id` in this build.
fn pressed_outside(ui: &Ui, id: Id) -> bool {
    let Some(rect) = ui.rect(id) else {
        return false;
    };
    ui.events().iter().any(|event| match event {
        Event::PointerButton {
            button: Button::Left,
            pressed: true,
            at,
            ..
        } => !rect.contains(at.0, at.1),
        _ => false,
    })
}

/// Sends the command of `command` when it has one, or returns the action
/// the viewer takes for it.
fn run(command: Command, link: &Link) -> Option<Action> {
    let message = match command {
        Command::Flag { pane, flag, on } => ViewerMessage::SetFlag { pane, flag, on },
        Command::Zoom(pane) => return Some(Action::ZoomPane(pane)),
        Command::Rename(renamed) => return Some(Action::Rename(renamed)),
        Command::Clear(workspace) => ViewerMessage::ClearAgents { workspace },
        Command::Group { workspace, group } => ViewerMessage::GroupWorkspace { workspace, group },
        Command::Sleep { workspace, asleep } => ViewerMessage::Sleep { workspace, asleep },
        Command::ChangeDirectory(workspace) => return Some(Action::ChangeDirectory(workspace)),
        Command::CloseWorkspace(workspace) => ViewerMessage::CloseWorkspace { workspace },
        Command::RenameGroup(group) => return Some(Action::EditGroup(group)),
        Command::SleepGroup { group, asleep } => ViewerMessage::SleepGroup { group, asleep },
        Command::DeleteGroup(group) => ViewerMessage::DeleteGroup { group },
        Command::NewGroup => return Some(Action::EditGroup(0)),
    };
    link.send(message);
    None
}

#[cfg(test)]
mod tests {
    use una::{KeyEvent, Mods};

    use super::super::frames::{Text, click, find, frame};
    use super::*;
    use crate::wire::{Group, ServerMessage, Tab, TabPane, Workspace};

    fn chrome() -> Chrome {
        let mut chrome = Chrome::default();
        let workspace = Workspace {
            id: 1,
            name: "jack".to_string(),
            cwd: String::new(),
            branch: String::new(),
            group: 7,
            asleep: false,
            tab: 3,
            tabs: vec![3],
        };
        let tab = Tab {
            id: 3,
            workspace: 1,
            seen: 0,
            name: String::new(),
            focused: 4,
            zoom: 0,
            float: crate::wire::Float::default(),
            nodes: vec![wire::Node::Pane(4)],
            panes: vec![TabPane {
                id: 4,
                name: "code".to_string(),
                flags: SCRATCH | PINNED,
                waiting: String::new(),
                shown: 0,
                labels: vec!["sh".to_string()],
            }],
        };
        let groups = vec![
            Group {
                id: 7,
                name: "work".to_string(),
                folded: false,
            },
            Group {
                id: 9,
                name: "home".to_string(),
                folded: false,
            },
        ];
        for message in [
            ServerMessage::Workspace(workspace),
            ServerMessage::Tab(tab),
            ServerMessage::Groups { groups },
            ServerMessage::Showing { id: 1 },
        ] {
            chrome.apply(message, 0);
        }
        chrome
    }

    fn labels(target: Target, chrome: &Chrome, zoomed: Option<u32>) -> Vec<String> {
        (entries(target, chrome, zoomed).into_iter())
            .map(|entry| entry.label)
            .collect()
    }

    fn key(key: Key) -> Event {
        Event::Key(KeyEvent {
            key,
            code: 0,
            text: None,
            mods: Mods::default(),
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
    fn a_pane_menu_is_labelled_for_what_a_click_does() {
        let chrome = chrome();
        assert_eq!(
            labels(Target::Pane(4), &chrome, Some(4)),
            [
                "Unpin",
                "Unzoom",
                "Unmark as scratch",
                "Accept captures",
                "Accept input",
                "Rename"
            ]
        );
        assert!(labels(Target::Pane(5), &chrome, None).is_empty());
    }

    #[test]
    fn a_workspace_menu_moves_it_to_every_other_group_or_out_of_its_own() {
        let chrome = chrome();
        assert_eq!(
            labels(Target::Workspace(1), &chrome, None),
            [
                "Rename",
                "Move to home",
                "Move out of work",
                "Sleep",
                "Change directory…",
                "Close…"
            ]
        );
        assert_eq!(
            labels(Target::Group(7), &chrome, None),
            ["Rename", "Sleep all", "Delete"]
        );
    }

    #[test]
    fn closing_a_workspace_from_its_menu_takes_a_second_click() {
        let chrome = chrome();
        let (link, receiver) = Link::pair();
        let mut popups = Popups::default();
        let mut ui = Ui::new();
        let mut step = |ui: &mut Ui, now_ms, events, open: bool| -> Vec<Text> {
            frame(ui, now_ms, events, |ui| {
                if open {
                    let at = Point { x: 100, y: 50 };
                    popups.open_menu(ui, Target::Workspace(1), at);
                }
                popups.build(ui, &chrome, &link, None);
            })
        };
        let texts = step(&mut ui, 0, Vec::new(), true);
        let (press, release) = click(find(&texts, "Close…").unwrap());
        step(&mut ui, 10, press, false);
        let texts = step(&mut ui, 20, release, false);
        assert!(sent(&receiver).is_empty());
        let (press, release) = click(find(&texts, "Close jack and its panes").unwrap());
        step(&mut ui, 30, press, false);
        step(&mut ui, 40, release, false);
        assert_eq!(sent(&receiver), ["CloseWorkspace { workspace: 1 }"]);
        let texts = step(&mut ui, 50, Vec::new(), false);
        assert!(find(&texts, "Rename").is_none());
    }

    #[test]
    fn rename_in_a_menu_opens_the_field_and_enter_sends_the_name() {
        let chrome = chrome();
        let (link, receiver) = Link::pair();
        let mut popups = Popups::default();
        let mut ui = Ui::new();
        let mut step = |ui: &mut Ui, now_ms, events, open: bool| -> Vec<Text> {
            frame(ui, now_ms, events, |ui| {
                if open {
                    popups.open_menu(ui, Target::Tab(3), Point { x: 10, y: 10 });
                }
                popups.build(ui, &chrome, &link, None);
            })
        };
        let texts = step(&mut ui, 0, Vec::new(), true);
        let (press, release) = click(find(&texts, "Rename").unwrap());
        step(&mut ui, 10, press, false);
        step(&mut ui, 20, release, false);
        let texts = step(&mut ui, 30, Vec::new(), false);
        assert!(find(&texts, "Rename tab").is_some());
        step(&mut ui, 40, vec![Event::Text("build".to_string())], false);
        step(&mut ui, 50, vec![key(Key::Enter)], false);
        assert_eq!(sent(&receiver), [r#"RenameTab { tab: 3, name: "build" }"#]);
        let texts = step(&mut ui, 60, Vec::new(), false);
        assert!(find(&texts, "Rename tab").is_none());
    }

    #[test]
    fn a_consent_dialog_takes_no_answer_for_half_a_second_and_then_sends_one() {
        let mut chrome = chrome();
        let consent = Consent {
            request: 12,
            kind: 2,
            pane: 4,
            question: "coax asks to save a screenshot".to_string(),
            detail: "of pane code to".to_string(),
            path: "/tmp/shot.png".to_string(),
        };
        chrome.apply(ServerMessage::Consent(consent), 0);
        let (link, receiver) = Link::pair();
        let mut popups = Popups::default();
        let mut ui = Ui::new();
        let mut step = |ui: &mut Ui, now_ms, events| -> Vec<Text> {
            frame(ui, now_ms, events, |ui| {
                popups.build(ui, &chrome, &link, None);
            })
        };
        let texts = step(&mut ui, 0, Vec::new());
        assert!(find(&texts, "of pane code to /tmp/shot.png").is_some());
        let accept = find(&texts, "Allow and accept captures").unwrap();
        let (press, release) = click(accept);
        step(&mut ui, 100, press);
        step(&mut ui, 200, release);
        assert!(sent(&receiver).is_empty());
        let (press, release) = click(accept);
        step(&mut ui, 550, Vec::new());
        step(&mut ui, 600, press);
        step(&mut ui, 700, release);
        assert_eq!(sent(&receiver), ["Answer { request: 12, answer: Accept }"]);
        let texts = step(&mut ui, 800, Vec::new());
        assert!(find(&texts, "Deny").is_none());
    }

    #[test]
    fn escape_denies_a_resize() {
        let mut chrome = chrome();
        let consent = Consent {
            request: 5,
            kind: RESIZE_KIND,
            pane: 4,
            question: "coax asks to resize pane code".to_string(),
            detail: "from 800x600 to 400x300 pixels".to_string(),
            path: String::new(),
        };
        chrome.apply(ServerMessage::Consent(consent), 0);
        let (link, receiver) = Link::pair();
        let mut popups = Popups::default();
        let mut ui = Ui::new();
        let texts = frame(&mut ui, 0, Vec::new(), |ui| {
            popups.build(ui, &chrome, &link, None);
        });
        assert!(find(&texts, "Allow").is_some());
        assert!(find(&texts, "Allow once").is_none());
        frame(&mut ui, 10, vec![key(Key::Escape)], |ui| {
            popups.build(ui, &chrome, &link, None);
        });
        assert_eq!(sent(&receiver), ["Answer { request: 5, answer: Deny }"]);
    }

    #[test]
    fn a_toggle_in_the_settings_panel_sends_both_settings_and_escape_closes_it() {
        let mut chrome = chrome();
        let settings = ServerMessage::Settings {
            follow_pointer: true,
            side_buttons: false,
        };
        chrome.apply(settings, 0);
        let (link, receiver) = Link::pair();
        let mut popups = Popups::default();
        popups.open_settings();
        let mut ui = Ui::new();
        let mut step = |ui: &mut Ui, now_ms, events| -> Vec<Text> {
            frame(ui, now_ms, events, |ui| {
                popups.build(ui, &chrome, &link, None);
            })
        };
        let texts = step(&mut ui, 0, Vec::new());
        let (press, release) = click(find(&texts, "Side mouse buttons reach programs").unwrap());
        step(&mut ui, 10, press);
        step(&mut ui, 20, release);
        assert_eq!(
            sent(&receiver),
            ["Settings { follow_pointer: true, side_buttons: true }"]
        );
        step(&mut ui, 30, vec![key(Key::Escape)]);
        let texts = step(&mut ui, 40, Vec::new());
        assert!(find(&texts, "Settings").is_none());
    }
}
