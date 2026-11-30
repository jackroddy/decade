mod agents;
mod apps;
mod clipboard;
#[cfg(test)]
mod frames;
mod hypr;
mod input;
mod link;
mod palette;
mod pane_chrome;
mod panes;
mod picker;
mod popups;
mod script;
mod sidebar;
mod state;
mod top_bar;

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};

use una::Spec;
use una::{App, CellRect, Cursor, Drop, Event, Face, Flow, Length, Modifier, PanePart, Rect};
use una::{Direction, Surface, Ui, Waker};

use crate::control::connect_or_start;
use crate::wire::{self, ServerMessage, ViewerMessage};
use clipboard::Bridge;
use input::{Action, Context, Input};
use link::{Inbox, Link};
use palette::Palette;
use panes::{Buffer, Mirror, PaneView, Place};
use picker::Picker;
use popups::Popups;
use sidebar::Sidebar;
use state::Chrome;

/// The cells a resize chord moves a pane's edge by.
const RESIZE_STEP: u32 = 2;

/// The fewest columns and rows the resize chords shrink a floating pane to.
const MIN_FLOAT: u32 = 6;

/// Opens the viewer's window on the server, starting a server when none runs,
/// and plays the script at `script` in it when there is one.
pub fn run(class: &str, script: Option<&str>) {
    let script = script.map(|path| script::load(path).unwrap_or_else(|error| fail(&error)));
    let server = connect_or_start().unwrap_or_else(|error| fail(&error));
    let app = App::new(class).unwrap_or_else(|error| fail(&error.to_string()));
    let (sender, inbox) = mpsc::channel();
    let link =
        link::start(server, sender.clone(), app.waker()).unwrap_or_else(|error| fail(&error));
    hypr::watch(sender.clone(), app.waker());
    let mut viewer = Viewer {
        link,
        inbox,
        formats: app.dmabuf_formats().to_vec(),
        script: script.map(|script| (script, sender, app.waker())),
        chrome: Chrome::default(),
        welcomed: false,
        refresh: None,
        window: None,
        cells: None,
        mirror: None,
        tree_changed: false,
        serial: 0,
        serials: HashMap::new(),
        panes: HashMap::new(),
        input: Input::default(),
        sidebar: Sidebar::default(),
        palette: Palette::new(),
        popups: Popups::default(),
        picker: Picker::default(),
        clipboard: Bridge::default(),
        started: false,
        exit: None,
    };
    app.run(|ui| viewer.frame(ui));
    std::process::exit(viewer.exit.unwrap_or(0));
}

fn fail(message: &str) -> ! {
    eprintln!("decade: {message}");
    std::process::exit(1);
}

struct Viewer {
    link: Link,
    inbox: Receiver<Inbox>,

    /// The dmabuf formats and modifiers the host imports.
    formats: Vec<(u32, u64)>,

    /// The script to play once the server's state has arrived.
    script: Option<(script::Script, Sender<Inbox>, Waker)>,
    chrome: Chrome,
    welcomed: bool,

    /// The window's logical size and scale, as last sent.
    window: Option<(u32, u32, u32)>,

    /// The host's refresh rate in millihertz, as last sent.
    refresh: Option<u32>,

    /// The cell size and the panes' columns and rows, as last sent.
    cells: Option<(u32, u32, u32, u32)>,

    /// The shown tab's tree.
    mirror: Option<Mirror>,

    /// Whether the person changed the tree in this frame.
    tree_changed: bool,

    /// The serial of the newest `layout`.
    serial: u32,

    /// The serial of the newest `layout` for each tab.
    serials: HashMap<u32, u32>,
    panes: HashMap<u32, PaneView>,
    input: Input,
    sidebar: Sidebar,
    palette: Palette,
    popups: Popups,
    picker: Picker,
    clipboard: Bridge,

    /// Whether the first frame has run.
    started: bool,
    exit: Option<i32>,
}

impl Viewer {
    fn send_refresh(&mut self, ui: &Ui) {
        let refresh = ui.refresh_millihertz();
        if let Some(millihertz) = refresh.filter(|_| refresh != self.refresh) {
            self.link.send(ViewerMessage::Refresh { millihertz });
            self.refresh = refresh;
        }
    }

    fn frame(&mut self, ui: &mut Ui) {
        if !self.started {
            self.started = true;
            ui.inhibit_shortcuts(true);
            ui.set_pane_modifier(Modifier::Ctrl);
            ui.set_pane_close_command(false);
        }
        let injected = self.take_inbox(ui);
        self.sync_mirror();
        self.show_panes();
        let mut actions = Vec::new();
        if self.welcomed {
            actions = self.route(ui, injected);
        }
        actions.extend(input::declare(ui));
        if self.welcomed {
            actions.extend(self.palette.declare(ui, &self.chrome, &self.link));
        }
        for action in actions {
            self.act(ui, action);
        }
        let spec = Spec {
            id: ui.id("decade.window"),
            width: Length::Fill(1),
            height: Length::Fill(1),
            ..Spec::default()
        };
        let mut chosen = Vec::new();
        let root = ui
            .group(spec, |ui| {
                if self.welcomed {
                    chosen = top_bar::build(ui, &self.chrome, &self.link);
                }
                let row = Spec {
                    flow: Flow::Row,
                    width: Length::Fill(1),
                    height: Length::Fill(1),
                    ..Spec::default()
                };
                ui.group(row, |ui| {
                    if self.welcomed {
                        chosen.extend(self.sidebar.build(ui, &self.chrome, &self.link));
                    }
                    chosen.extend(self.build(ui));
                });
            })
            .rect;
        for action in chosen {
            self.act(ui, action);
        }
        if self.welcomed {
            for action in self.picker.build(ui, &self.chrome, &self.link) {
                self.act(ui, action);
            }
            let zoomed = (self.mirror.as_ref())
                .and_then(|mirror| mirror.tree.zoom)
                .map(|pane| pane as u32);
            for action in (self.popups).build(ui, &self.chrome, &self.link, zoomed) {
                self.act(ui, action);
            }
        }
        self.send_layout();
        self.focus_client(ui);
        self.send_window(ui, root);
        if self.welcomed {
            self.clipboard.watch_host(ui, &self.link);
            self.send_refresh(ui);
        }
        if self.exit.is_some() {
            ui.close();
        }
    }

    /// Handles what the threads sent, and returns the events the script played.
    fn take_inbox(&mut self, ui: &mut Ui) -> Vec<Event> {
        let mut injected = Vec::new();
        while let Ok(item) = self.inbox.try_recv() {
            match item {
                Inbox::Server(message) => self.handle(ui, message),
                Inbox::Closed(reason) => {
                    eprintln!("decade: {reason}");
                    self.exit.get_or_insert(1);
                }
                Inbox::Alone(alone) => ui.inhibit_shortcuts(alone),
                Inbox::Script(event) => injected.push(event),
                Inbox::ScriptDone => {
                    self.exit.get_or_insert(0);
                }
            }
        }
        injected
    }

    fn handle(&mut self, ui: &mut Ui, message: ServerMessage) {
        // a `tab` the server sent before it handled the viewer's newest
        // `layout` would undo the person's change
        if let ServerMessage::Tab(tab) = &message
            && tab.seen < self.serials.get(&tab.id).copied().unwrap_or(0)
        {
            return;
        }
        let Some(message) = self.chrome.apply(message, ui.now_ms()) else {
            if self.chrome.showing != 0
                && let Some((script, inbox, waker)) = self.script.take()
            {
                script.play(inbox, waker);
            }
            return;
        };
        match message {
            ServerMessage::Welcome { version } if version < wire::VERSION => {
                let message =
                    format!("the server speaks version {version}, and this viewer needs 2");
                self.link.send(ViewerMessage::Error {
                    message: message.clone(),
                });
                eprintln!("decade: {message}");
                self.exit.get_or_insert(1);
            }
            ServerMessage::Welcome { .. } => {
                self.welcomed = true;
                if let Some(repeat) = ui.key_repeat() {
                    self.link.send(input::repeat_message(Some(repeat)));
                }
            }
            ServerMessage::Error { message } => {
                eprintln!("decade: the server reported an error: {message}");
                self.exit.get_or_insert(1);
            }
            ServerMessage::Close { message } => {
                eprintln!("decade: {message}");
                self.exit.get_or_insert(0);
            }
            ServerMessage::Buffer {
                pane,
                id,
                width,
                height,
                format,
                modifier,
                planes,
            } => {
                if !self.formats.contains(&(format, modifier)) {
                    self.link.send(ViewerMessage::BufferFailed { pane, id });
                    return;
                }
                let buffer = Buffer {
                    width,
                    height,
                    format,
                    modifier,
                    planes,
                };
                self.panes
                    .entry(pane)
                    .or_default()
                    .buffers
                    .insert(id, buffer);
            }
            ServerMessage::Forget { pane, id } => {
                if let Some(view) = self.panes.get_mut(&pane) {
                    view.buffers.remove(&id);
                }
            }
            ServerMessage::Frame { pane, id, .. } => {
                (self.panes.entry(pane).or_default()).present(pane, id, &self.link);
            }
            ServerMessage::CursorShape { shape } => {
                self.set_cursor(Some(Cursor::from_name(&shape).unwrap_or(Cursor::Default)));
            }
            ServerMessage::CursorHidden => self.set_cursor(None),
            ServerMessage::Offer {
                selection,
                serial,
                mimes,
            } => (self.clipboard).server_offer(ui, &self.link, selection, serial, mimes),
            ServerMessage::Cleared { selection, serial } => {
                self.clipboard.server_cleared(selection, serial);
            }
            ServerMessage::Request {
                selection,
                mime,
                fd,
                ..
            } => self.clipboard.server_request(ui, selection, &mime, fd),
            _ => {}
        }
    }

    fn set_cursor(&mut self, cursor: Option<Cursor>) {
        let pane = self.panes.get_mut(&self.input.pointer);
        if let Some(surface) = pane.and_then(|view| view.surface.as_mut()) {
            surface.set_cursor(cursor);
        }
    }

    /// Builds the shown tab's tree again when the server's `tab` for it changed.
    fn sync_mirror(&mut self) {
        let Some(tab) = self.chrome.tab() else {
            self.mirror = None;
            return;
        };
        if self
            .mirror
            .as_ref()
            .is_some_and(|mirror| mirror.source == *tab)
        {
            return;
        }
        let area = match (&self.mirror, self.cells) {
            (Some(mirror), _) => mirror.tree.area,
            (None, Some((.., columns, rows))) => CellRect {
                column: 0,
                row: 0,
                columns,
                rows,
            },
            (None, None) => CellRect::EMPTY,
        };
        self.mirror = Mirror::new(tab, area);
    }

    /// Gives each visible pane a una surface, and drops the surfaces of the others.
    fn show_panes(&mut self) {
        let shown: Vec<u32> = (self.mirror.iter())
            .flat_map(|mirror| mirror.tree.visible())
            .map(|pane| pane.id as u32)
            .collect();
        for (id, view) in &mut self.panes {
            if !shown.contains(id) {
                view.surface = None;
                view.place = None;
            }
        }
        for id in shown {
            let view = self.panes.entry(id).or_default();
            if view.surface.is_none() {
                let mut surface = Surface::new();
                surface.set_raw_keys(true);
                view.surface = Some(surface);
                view.size = (0, 0);
                view.ask_ready(id, &self.link);
            }
        }
        (self.panes).retain(|_, view| view.surface.is_some() || !view.buffers.is_empty());
    }

    /// Routes the window's events and the script's, and returns the actions of chords una did not see.
    fn route(&mut self, ui: &mut Ui, injected: Vec<Event>) -> Vec<Action> {
        let mut places: Vec<(u32, Place)> = (self.panes.iter())
            .filter_map(|(&id, view)| Some((id, view.place?)))
            .collect();

        // the floating pane is drawn over the others, so it comes
        // first when the pointer is over both
        let floating = (self.mirror.as_ref())
            .and_then(|mirror| mirror.tree.floating())
            .map(|(pane, ..)| pane as u32);
        places.sort_by_key(|&(id, _)| Some(id) != floating);
        let time = ui.now_ms() as u32;
        // a key message names no pane, so keys come from whichever
        // pane holds una's focus, and the server gives them to its
        // focused pane
        let holder = (places.iter())
            .find(|(_, place)| place.focused)
            .map(|(_, place)| place.id);
        let given = holder.map_or_else(Vec::new, |id| ui.take_keys(id));
        self.input.give_pane_keys(given);
        let locks = ui.locks();
        let context = Context {
            places: &places,
            time,
            una_takes_press: ui.mods().ctrl || ui.overlay_open(),
            side_buttons: self.chrome.side_buttons,
            locked: (locks.caps as u32 * wire::CAPS_LOCK) | (locks.num as u32 * wire::NUM_LOCK),
        };
        let events = (ui.events().iter().map(|event| (event, false)))
            .chain(injected.iter().map(|event| (event, true)));
        let mut actions = Vec::new();
        for (event, injected) in events {
            let routed = self.input.route(event, injected, &context, &self.link);
            actions.extend(routed.action);
            if let Some(pane) = routed.entered
                && self.chrome.follow_pointer
                && let Some(mirror) = &mut self.mirror
            {
                mirror.tree.focused = pane as usize;
                self.tree_changed = true;
            }
        }
        actions
    }

    fn act(&mut self, ui: &mut Ui, action: Action) {
        let focused = self
            .mirror
            .as_ref()
            .map(|mirror| mirror.tree.focused as u32);
        let pane = focused.unwrap_or(0);
        if focused.is_none() && matches!(action, Action::NewPane | Action::NewPaneTab) {
            return;
        }
        let message = match action {
            Action::NewPane => ViewerMessage::NewPane { pane },
            Action::NewPaneTab => ViewerMessage::NewPaneTab { pane },
            Action::NewTab => ViewerMessage::NewTab {
                workspace: self.chrome.showing,
            },
            Action::StepTab(forward) => match self.chrome.tab_after(forward) {
                Some(tab) => ViewerMessage::ShowTab { tab },
                None => return,
            },
            Action::Sidebar => ViewerMessage::Sidebar {
                open: !self.chrome.sidebar,
            },
            Action::NextNeeding => match self.chrome.next_needing() {
                Some(workspace) => ViewerMessage::ShowWorkspace { workspace },
                None => return,
            },
            Action::Clipboard(chord) => ViewerMessage::Chord { chord },
            Action::Palette => {
                ui.open_palette();
                return;
            }
            Action::NewWorkspace => {
                self.palette.open_new_workspace(ui);
                return;
            }
            Action::ChangeDirectory(workspace) => {
                self.palette.open_change_directory(ui, workspace);
                return;
            }
            Action::Menu(target, at) => {
                self.popups.open_menu(ui, target, at);
                return;
            }
            Action::Rename(renamed) => {
                self.popups.rename(renamed, &self.chrome);
                return;
            }
            Action::EditGroup(group) => {
                self.sidebar.edit_group(group, &self.chrome);
                return;
            }
            Action::Picker => {
                self.picker.toggle(&self.chrome);
                return;
            }
            Action::Settings => {
                self.popups.open_settings();
                return;
            }
            Action::ZoomPane(pane) => {
                if let Some(mirror) = &mut self.mirror {
                    mirror.tree.toggle_zoom(pane as usize);
                    self.tree_changed = true;
                }
                return;
            }
            Action::Focus(_)
            | Action::Move(_)
            | Action::Resize(_)
            | Action::Zoom
            | Action::Float
            | Action::StepPaneTab(_) => {
                if let Some(mirror) = &mut self.mirror {
                    change_tree(&mut mirror.tree, action);
                    self.tree_changed = true;
                }
                return;
            }
        };
        self.link.send(message);
    }

    /// Builds the panes, sends the commands of their bars, and returns the
    /// actions the viewer takes itself.
    fn build(&mut self, ui: &mut Ui) -> Vec<Action> {
        for view in self.panes.values_mut() {
            view.place = None;
        }
        let mut actions = Vec::new();
        let Some(mirror) = &mut self.mirror else {
            return actions;
        };
        let Mirror { tree, source, .. } = mirror;
        let zoomed = tree.zoom;
        let (panes, chrome) = (&mut self.panes, &self.chrome);
        for pane in &source.panes {
            if let Some(mark) = pane_chrome::mark(ui, pane.id, chrome) {
                ui.mark_pane(pane.id as usize, mark);
            }
        }
        let mut sent = Vec::new();
        let signal = ui.panes(tree, |ui, pane, part| {
            let Some(shown) = source
                .panes
                .iter()
                .find(|shown| shown.id as usize == pane.id)
            else {
                return;
            };
            if part == PanePart::Bar {
                let zoomed = zoomed == Some(pane.id);
                sent.extend(pane_chrome::bar(ui, shown, zoomed, chrome, &mut actions));
                return;
            }
            if shown.labels.is_empty()
                && let Some(workspace) = chrome.workspace()
            {
                sent.extend(pane_chrome::placeholder(ui, shown, workspace));
                return;
            }
            let Some(view) = panes.get_mut(&(pane.id as u32)) else {
                return;
            };
            let Some(surface) = &mut view.surface else {
                return;
            };
            let shown = ui.surface(surface);
            let (width, height) = shown.size;
            let zoom = panes::zoom(view.size, shown.size);
            surface.view(0.0, 0.0, width as f64 / zoom, height as f64 / zoom);
            view.place = Some(Place {
                rect: shown.signal.rect,
                zoom,
                id: shown.signal.id,
                focused: shown.signal.focused,
            });
        });
        if let Some(pane) = signal.close {
            sent.push(ViewerMessage::ClosePane { pane: pane as u32 });
        }
        self.tree_changed |= signal.changed;
        for message in sent {
            self.link.send(message);
        }
        actions
    }

    /// Sends the tree when the person changed it.
    fn send_layout(&mut self) {
        if !std::mem::take(&mut self.tree_changed) {
            return;
        }
        let Some(mirror) = &mut self.mirror else {
            return;
        };
        let Some(mut layout) = mirror.changed() else {
            return;
        };
        self.serial += 1;
        layout.serial = self.serial;
        self.serials.insert(layout.tab, self.serial);
        self.link.send(ViewerMessage::Layout(layout));
    }

    /// Gives keyboard focus back to the focused pane's content when no una widget wants it.
    fn focus_client(&mut self, ui: &mut Ui) {
        let focused = (self.mirror.as_ref())
            .and_then(|mirror| self.panes.get(&(mirror.tree.focused as u32)))
            .and_then(|view| view.place);
        let on_pane =
            (self.panes.values()).any(|view| view.place.is_some_and(|place| place.focused));
        let free = focus_is_free(ui.overlay_open(), ui.typing(), on_pane);
        self.input.to_client = match focused {
            Some(place) if free => {
                if !place.focused {
                    ui.focus(place.id);
                }
                true
            }
            Some(place) => place.focused,
            None => false,
        };
    }

    /// Sends `hello`, `cells` and `formats`, and then `resize` and `cells` as the window changes.
    fn send_window(&mut self, ui: &Ui, root: Rect) {
        let cell = ui.text_size(" ", Face::Chrome);
        if root.width <= 0 || root.height <= 0 || cell.width <= 0 || cell.height <= 0 {
            return;
        }
        let scale = ui.scale();
        let logical =
            |px: i32| ((px as u64 * wire::SCALE as u64 + scale as u64 / 2) / scale as u64) as u32;
        let window = (logical(root.width), logical(root.height), scale);
        let first = self.window.is_none();
        if first {
            self.link.send(ViewerMessage::Hello {
                version: wire::VERSION,
                transport: wire::LOCAL,
                width: window.0,
                height: window.1,
                scale,
            });
            self.window = Some(window);
        } else if self.welcomed && self.window != Some(window) {
            self.link.send(ViewerMessage::Resize {
                width: window.0,
                height: window.1,
                scale,
            });
            self.window = Some(window);
        }
        let (columns, rows) = match &self.mirror {
            Some(mirror) => (mirror.tree.area.columns, mirror.tree.area.rows),
            None => (
                (root.width / cell.width) as u32,
                (root.height / cell.height) as u32,
            ),
        };
        let cells = (cell.width as u32, cell.height as u32, columns, rows);
        if self.cells != Some(cells) {
            self.cells = Some(cells);
            self.link.send(ViewerMessage::Cells {
                width: cells.0,
                height: cells.1,
                columns,
                rows,
            });
        }
        if first {
            let formats = (self.formats.iter())
                .map(|&(format, modifier)| wire::Format { format, modifier })
                .collect();
            self.link.send(ViewerMessage::Formats { formats });
        }
    }
}

/// Makes the change to `tree` that one of decade's pane chords makes.
fn change_tree(tree: &mut una::PaneTree, action: Action) {
    let focused = tree.focused;
    match action {
        Action::Focus(direction) => {
            if let Some(neighbour) = tree.neighbour(direction) {
                tree.focused = neighbour;
            }
        }
        Action::Move(direction) => {
            if let Some(neighbour) = tree.neighbour(direction) {
                tree.apply_drop(focused, Drop::Swap(neighbour));
            }
        }
        Action::Resize(direction) => match tree.floating() {
            Some((pane, columns, rows)) if pane == focused => {
                let (columns, rows) = float_resized(direction, (columns, rows), tree.area);
                tree.float(pane, columns, rows);
            }
            _ => tree.resize_toward(focused, direction, RESIZE_STEP),
        },
        Action::Zoom => tree.toggle_zoom(focused),
        Action::Float => match tree.floating() {
            Some((pane, ..)) if pane == focused => tree.unfloat(),
            _ => tree.float(focused, tree.area.columns * 3 / 5, tree.area.rows * 3 / 5),
        },
        Action::StepPaneTab(forward) => {
            if let Some(pane) = tree.pane_mut(focused)
                && pane.tabs.len() > 1
            {
                pane.step_tab(forward);
            }
        }
        _ => {}
    }
}

/// The size of a floating pane after a resize chord toward `direction`:
/// wider for Right, narrower for Left, taller for Up and shorter for Down,
/// by a step on each side so it stays centred, and within `area`.
fn float_resized(direction: Direction, (columns, rows): (u32, u32), area: CellRect) -> (u32, u32) {
    let step = 2 * RESIZE_STEP;
    let (columns, rows) = match direction {
        Direction::Right => (columns + step, rows),
        Direction::Left => (columns.saturating_sub(step), rows),
        Direction::Up => (columns, rows + step),
        Direction::Down => (columns, rows.saturating_sub(step)),
    };
    (
        columns.clamp(MIN_FLOAT, area.columns.max(MIN_FLOAT)),
        rows.clamp(MIN_FLOAT, area.rows.max(MIN_FLOAT)),
    )
}

/// Whether the viewer may move una's focus onto the focused pane: no
/// overlay is open and no una widget other than a pane has focus.
fn focus_is_free(overlay_open: bool, typing: bool, on_pane: bool) -> bool {
    // a pane's raw-key surface counts as typing, so typing holds
    // focus back only when the focused box is not a pane
    !overlay_open && (!typing || on_pane)
}

#[cfg(test)]
mod tests {
    use una::PaneTree;

    use super::*;

    #[test]
    fn a_pane_holding_unas_focus_lets_it_move_to_the_focused_pane() {
        assert!(focus_is_free(false, true, true));
        assert!(focus_is_free(false, false, false));
    }

    #[test]
    fn a_focused_field_or_an_open_overlay_keeps_unas_focus_where_it_is() {
        assert!(!focus_is_free(false, true, false));
        assert!(!focus_is_free(true, true, true));
        assert!(!focus_is_free(true, false, false));
    }

    const AREA: CellRect = CellRect {
        column: 0,
        row: 0,
        columns: 100,
        rows: 40,
    };

    #[test]
    fn the_float_chord_floats_the_focused_pane_at_three_fifths_and_puts_it_back() {
        let mut tree = PaneTree::new(AREA, "code".to_string());
        let other = tree.add_beside(0, "logs".to_string());
        tree.focused = 0;
        change_tree(&mut tree, Action::Float);
        assert_eq!(tree.floating(), Some((0, 60, 24)));
        tree.focused = other;
        change_tree(&mut tree, Action::Float);
        assert_eq!(tree.floating(), Some((other, 60, 24)));
        change_tree(&mut tree, Action::Float);
        assert_eq!(tree.floating(), None);
    }

    #[test]
    fn the_resize_chords_size_a_floating_pane_about_its_centre_within_the_tab() {
        let mut tree = PaneTree::new(AREA, "code".to_string());
        tree.add_beside(0, "logs".to_string());
        tree.focused = 0;
        change_tree(&mut tree, Action::Float);
        let before = tree.pane(1).unwrap().rect;
        change_tree(&mut tree, Action::Resize(Direction::Right));
        change_tree(&mut tree, Action::Resize(Direction::Down));
        assert_eq!(tree.floating(), Some((0, 64, 20)));
        assert_eq!(tree.pane(1).unwrap().rect, before);
        assert_eq!(float_resized(Direction::Up, (100, 39), AREA), (100, 40));
        assert_eq!(float_resized(Direction::Left, (7, 7), AREA), (6, 7));
    }
}
