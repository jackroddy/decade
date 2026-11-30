use std::collections::HashMap;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use smithay::backend::input::KeyState;
use smithay::input::pointer::CursorImageStatus;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, Mode as CalloopMode, PostAction, RegistrationToken};
use smithay::utils::{Physical, Size};

use super::pool::{Buffers, Pool};
use crate::wire::{
    self, CAPS_LOCK, Decoder, NUM_LOCK, Outbox, SCALE, Selection, ServerMessage, ViewerMessage,
};

use super::input::Repeat;
use super::{State, popups_over, send_frames_surface_tree};

const MAX_KEYCODE: u32 = 0xffff;
const MAX_LOGICAL: u32 = 16384;
const MAX_SCALE: u32 = SCALE * 8;
const MAX_CELL: u32 = 1024;
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
pub(super) const KEY_CAPSLOCK: u32 = 58;
pub(super) const KEY_NUMLOCK: u32 = 69;

impl State {
    /// Have the chrome state compared and its changes sent once the
    /// events at hand are handled.
    pub(super) fn chrome_changed(&mut self) {
        self.chrome_dirty = true;
    }

    /// Have pane `id`'s next frame rendered for each viewer that shows it,
    /// once the viewer is ready for it.
    pub(super) fn pane_changed(&mut self, id: u32) {
        self.next_change += 1;
        self.changed.insert(id, self.next_change);
    }

    pub(super) fn viewer_connected(&mut self, stream: UnixStream) {
        if stream.set_nonblocking(true).is_err() {
            return;
        }
        let Ok(reader) = stream.try_clone() else {
            return;
        };
        let id = self.next_viewer;
        self.next_viewer += 1;
        self.viewers.insert(
            id,
            Viewer {
                stream,
                source: None,
                outbox: Outbox::new(),
                welcomed: false,
                logical: (0, 0),
                scale: SCALE,
                cells: None,
                buffers: Buffers::default(),
                pools: HashMap::new(),
                keys: Vec::new(),
                buttons: Vec::new(),
                workspace: self.workspaces[0].id,
                focused: false,
                seen: HashMap::new(),
                resend: Vec::new(),
            },
        );
        let mut decoder = Decoder::new();
        let inserted = self.loop_handle.insert_source(
            Generic::new(reader, Interest::READ, CalloopMode::Level),
            move |_, reader, state| {
                let open = match decoder.receive(reader) {
                    Ok(open) => open,
                    Err(error) => {
                        state.viewer_failed(id, &error.to_string());
                        return Ok(PostAction::Remove);
                    }
                };
                while state.viewers.contains_key(&id) {
                    match decoder.next_viewer_message() {
                        Ok(Some(message)) => state.viewer_message(id, message),
                        Ok(None) => break,
                        Err(error) => {
                            state.viewer_failed(id, &error.to_string());
                            return Ok(PostAction::Remove);
                        }
                    }
                }
                if !open || !state.viewers.contains_key(&id) {
                    state.viewer_gone(id);
                    return Ok(PostAction::Remove);
                }
                Ok(PostAction::Continue)
            },
        );
        match inserted {
            Ok(token) => {
                if let Some(viewer) = self.viewers.get_mut(&id) {
                    viewer.source = Some(token);
                }
            }
            Err(_) => {
                self.viewers.remove(&id);
            }
        }
    }

    fn viewer_failed(&mut self, id: usize, message: &str) {
        self.send(
            id,
            ServerMessage::Error {
                message: message.to_string(),
            },
        );
        self.flush_viewers();
        self.viewer_gone(id);
    }

    fn viewer_gone(&mut self, id: usize) {
        let Some(viewer) = self.viewers.remove(&id) else {
            return;
        };
        if let Some(token) = viewer.source {
            self.loop_handle.remove(token);
        }
        let now = self.now();
        for button in viewer.buttons {
            self.forward_button(button, false, now);
        }
        for keycode in viewer.keys {
            self.keyboard(keycode, false, now);
        }
        for selection in [Selection::Clipboard, Selection::Primary] {
            if self.viewer_owns(selection, id) {
                self.clear_selection(selection);
            }
        }
        if self.active == Some(id) {
            let next = self.welcomed().next();
            self.set_active(next);
        }
    }

    pub(super) fn close_viewers(&mut self) {
        for viewer in self.viewers.values_mut().filter(|viewer| viewer.welcomed) {
            let _ = viewer.outbox.push_server_message(ServerMessage::Close {
                message: "the server is shutting down".to_string(),
            });
            let deadline = Instant::now() + CLOSE_TIMEOUT;
            let _ = viewer.outbox.flush(&viewer.stream, Some(deadline));
        }
    }

    pub(super) fn send(&mut self, id: usize, message: ServerMessage) {
        if let Some(viewer) = self.viewers.get_mut(&id)
            && viewer.outbox.push_server_message(message).is_err()
        {
            eprintln!("decade: a message to a viewer could not be encoded");
        }
    }

    pub(super) fn flush_viewers(&mut self) {
        let mut failed = Vec::new();
        for (&id, viewer) in &mut self.viewers {
            if !viewer.outbox.is_empty() && viewer.outbox.send(&viewer.stream).is_err() {
                failed.push(id);
            }
        }
        for id in failed {
            self.viewer_gone(id);
        }
    }

    pub(super) fn welcomed(&self) -> impl Iterator<Item = usize> + '_ {
        self.viewers
            .iter()
            .filter(|(_, viewer)| viewer.welcomed)
            .map(|(&id, _)| id)
    }

    fn make_active(&mut self, id: usize) {
        if self.active != Some(id) {
            self.set_active(Some(id));
        }
    }

    fn set_active(&mut self, active: Option<usize>) {
        let before = self.current();
        self.active = active;
        self.apply_active_size();
        if self.current() != before {
            self.workspace_shown();
        }
    }

    /// Make the viewer show the workspace, and tell it so.
    pub(super) fn set_shown(&mut self, viewer: usize, workspace: u32) {
        if let Some(entry) = self.viewers.get_mut(&viewer) {
            entry.workspace = workspace;
        }
        self.send(viewer, ServerMessage::Showing { id: workspace });
    }

    pub(super) fn show(&mut self, viewer: usize, workspace: u32) {
        let before = self.current();
        let Some(entry) = self.viewers.get(&viewer) else {
            return;
        };
        let shown = match self.workspace_index(workspace) {
            Some(_) => workspace,
            None => entry.workspace,
        };
        self.set_shown(viewer, shown);
        if self.current() != before {
            self.workspace_shown();
        }
        self.chrome_changed();
    }

    /// Size the output and every pane from the active viewer's window and
    /// cells.
    fn apply_active_size(&mut self) {
        let Some(viewer) = self.active.and_then(|id| self.viewers.get(&id)) else {
            return;
        };
        let (width, height) = viewer.logical;
        let scale = viewer.scale;
        if width == 0 || height == 0 {
            return;
        }
        if let Some(cells) = viewer.cells {
            self.cells = cells;
        }
        let factor = scale as f64 / SCALE as f64;
        let physical = |logical: u32| (logical as f64 * factor).round() as u32;
        self.resized(physical(width), physical(height), factor);
    }

    fn viewer_message(&mut self, id: usize, message: ViewerMessage) {
        if let Some(problem) = out_of_range(&message) {
            self.viewer_failed(id, problem);
            return;
        }
        let now = self.now();
        match message {
            ViewerMessage::Hello {
                version,
                width,
                height,
                scale,
                ..
            } => self.welcome(id, version, (width, height), scale),
            ViewerMessage::Formats { formats } => {
                if let Some(viewer) = self.viewers.get_mut(&id) {
                    viewer.buffers.set_formats(&formats);
                }
            }
            ViewerMessage::Cells {
                width,
                height,
                columns,
                rows,
            } => {
                if let Some(viewer) = self.viewers.get_mut(&id) {
                    viewer.cells = Some(Cells {
                        width,
                        height,
                        columns,
                        rows,
                    });
                }
                self.set_active(Some(id));
            }
            ViewerMessage::Resize {
                width,
                height,
                scale,
            } => {
                if let Some(viewer) = self.viewers.get_mut(&id) {
                    viewer.logical = (width, height);
                    viewer.scale = scale;
                }
                self.set_active(Some(id));
            }
            ViewerMessage::BufferFailed { pane, id: buffer } => {
                if let Some(viewer) = self.viewers.get_mut(&id)
                    && let Some(pool) = viewer.pools.get_mut(&pane)
                {
                    pool.failed(buffer, &mut viewer.buffers, &mut viewer.outbox);
                    pool.ready = true;
                    pool.rendered = None;
                }
            }
            ViewerMessage::Release {
                pane, id: buffer, ..
            } => self.released(id, pane, buffer),
            ViewerMessage::Ready { pane } => self.ready(id, pane),
            ViewerMessage::Key {
                time,
                keycode,
                pressed,
            } => {
                self.make_active(id);
                if let Some(viewer) = self.viewers.get_mut(&id) {
                    hold(&mut viewer.keys, keycode, pressed);
                }
                self.keyboard(keycode, pressed, time);
            }
            ViewerMessage::Keys { locked, keycodes } => self.sync_keys(id, locked, keycodes, now),
            ViewerMessage::KeysReleased => {
                if let Some(viewer) = self.viewers.get_mut(&id) {
                    viewer.focused = false;
                }
                let keys = self
                    .viewers
                    .get_mut(&id)
                    .map(|viewer| std::mem::take(&mut viewer.keys))
                    .unwrap_or_default();
                for keycode in keys {
                    self.keyboard(keycode, false, now);
                }
            }
            ViewerMessage::Pointer { time, pane, x, y } => self.pointer_moved(pane, x, y, time),
            ViewerMessage::Button {
                time,
                pane,
                button,
                pressed,
            } => {
                self.make_active(id);
                if let Some(viewer) = self.viewers.get_mut(&id) {
                    hold(&mut viewer.buttons, button, pressed);
                }
                self.pointer_button(pane, button, pressed, time);
            }
            ViewerMessage::PointerLeft => self.pointer_left(),
            ViewerMessage::Scroll(scroll) => self.pointer_scroll(scroll),
            ViewerMessage::Offer {
                selection,
                serial,
                seen,
                mimes,
            } => self.viewer_offer(id, selection, serial, seen, mimes),
            ViewerMessage::Cleared { selection, .. } => {
                if self.viewer_owns(selection, id) {
                    self.clear_selection(selection);
                }
            }
            ViewerMessage::Request {
                selection,
                serial,
                mime,
                fd,
            } => self.viewer_request(selection, serial, mime, fd),
            ViewerMessage::List => {
                let workspaces = self.listing();
                self.send(id, ServerMessage::Listing { workspaces });
                self.flush_viewers();
                self.viewer_gone(id);
            }
            ViewerMessage::Repeat { rate, delay } => {
                self.repeat = Repeat { rate, delay };
                let (rate, delay) = self.repeat.for_clients(&self.settings);
                let keyboard = self.seat.get_keyboard().unwrap();
                keyboard.change_repeat_info(rate, delay);
            }
            ViewerMessage::Refresh { millihertz } => self.refreshed(millihertz),
            ViewerMessage::Chord { chord } => self.send_chord(id, chord),
            ViewerMessage::Error { message, .. } => {
                eprintln!("decade: a viewer reported an error: {message}");
                self.viewer_gone(id);
            }
            command => self.command(id, command),
        }
    }

    /// Every workspace, as `listing` describes it.
    fn listing(&self) -> Vec<wire::Listed> {
        (self.workspaces.iter())
            .map(|workspace| wire::Listed {
                id: workspace.id,
                name: workspace.name.clone(),
                cwd: workspace.cwd.display().to_string(),
                panes: workspace.panes().count() as u32,
            })
            .collect()
    }

    /// Answer a viewer's hello and send it what a new viewer needs.
    fn welcome(&mut self, id: usize, version: u32, logical: (u32, u32), scale: u32) {
        if version < wire::VERSION {
            self.viewer_failed(id, "decade speaks protocol version 2");
            return;
        }
        if let Some(viewer) = self.viewers.get_mut(&id) {
            viewer.welcomed = true;
            viewer.logical = logical;
            viewer.scale = scale;
        }
        let version = version.min(wire::VERSION);
        self.send(id, ServerMessage::Welcome { version });
        self.send_chrome(id);
        self.make_active(id);
        self.send_cursor(id);
        for selection in [Selection::Clipboard, Selection::Primary] {
            if self.offered[selection as usize].mimes.is_some() {
                self.tell_selection(id, selection);
            }
        }
    }

    /// Match the seat's lock state and held keys to the viewer's host,
    /// whose window has just gained keyboard focus.
    pub(super) fn sync_keys(&mut self, id: usize, locked: u32, keycodes: Vec<u32>, time: u32) {
        if let Some(viewer) = self.viewers.get_mut(&id) {
            viewer.focused = true;
        }

        // the person's keys held while an agent's script plays
        // would reach the pane the script drives, so the script
        // syncs them when it ends
        if let Some(driving) = &mut self.driving {
            driving.sync_later(id, locked, keycodes);
            return;
        }
        let modifiers = self.seat.get_keyboard().unwrap().modifier_state();
        let locks = [
            (modifiers.caps_lock, locked & CAPS_LOCK != 0, KEY_CAPSLOCK),
            (modifiers.num_lock, locked & NUM_LOCK != 0, KEY_NUMLOCK),
        ];
        for (on, wanted, keycode) in locks {
            if on != wanted {
                self.forward_key(keycode, KeyState::Pressed, time);
                self.forward_key(keycode, KeyState::Released, time);
            }
        }
        for keycode in keycodes {
            let Some(viewer) = self.viewers.get_mut(&id) else {
                return;
            };
            if viewer.keys.contains(&keycode) {
                continue;
            }
            viewer.keys.push(keycode);
            self.forward_key(keycode, KeyState::Pressed, time);
        }
    }

    /// Take back buffer `buffer` of pane `pane` from viewer `id`, and
    /// forget it when the pane has changed size or the viewer no longer
    /// shows it.
    fn released(&mut self, id: usize, pane: u32, buffer: u32) {
        let size = self.shown_size(id, pane);
        let Some(viewer) = self.viewers.get_mut(&id) else {
            return;
        };
        let Some(pool) = viewer.pools.get_mut(&pane) else {
            return;
        };
        pool.release(buffer, size, &mut viewer.outbox);
        if size.is_none() && pool.is_empty() {
            viewer.pools.remove(&pane);
        }
    }

    /// Note that viewer `id` is ready for pane `pane`'s next frame, and have
    /// the pane's client sent its frame callbacks.
    fn ready(&mut self, id: usize, pane: u32) {
        if self.shown_size(id, pane).is_none() {
            return;
        }
        let Some(viewer) = self.viewers.get_mut(&id) else {
            return;
        };
        let pool = viewer.pools.entry(pane).or_insert_with(|| Pool::new(pane));
        pool.ready = true;
        if !self.callbacks.contains(&pane) {
            self.callbacks.push(pane);
        }
    }

    /// The panes viewer `id` shows that have a client: the visible panes
    /// of the tab its workspace shows, as workspace, tab and pane indexes
    /// and socket id.
    fn shown_panes(&self, id: usize) -> Vec<(usize, usize, usize, u32)> {
        let Some(viewer) = self.viewers.get(&id) else {
            return Vec::new();
        };
        let Some(workspace) = self.workspace_index(viewer.workspace) else {
            return Vec::new();
        };
        let shown = &self.workspaces[workspace];
        let tab = &shown.tabs[shown.active_tab];
        (tab.layout.visible())
            .filter(|pane| tab.toplevel(pane.id).is_some())
            .map(|pane| (workspace, shown.active_tab, pane.id, tab.info(pane.id).id))
            .collect()
    }

    /// The size of pane `pane`'s buffers when viewer `id` shows it, or
    /// `None` when it does not.
    fn shown_size(&self, id: usize, pane: u32) -> Option<Size<i32, Physical>> {
        let (workspace, tab, local, _) =
            (self.shown_panes(id).into_iter()).find(|&(.., shown)| shown == pane)?;
        self.pane_size(workspace, tab, local)
    }

    /// Render each pane that changed for each viewer ready for it, then
    /// send frame callbacks to the clients of the panes that had `ready`.
    pub(super) fn render_viewers(&mut self) {
        let ids: Vec<usize> = self
            .viewers
            .iter()
            .filter(|(_, viewer)| {
                viewer.welcomed && viewer.cells.is_some() && viewer.buffers.has_formats()
            })
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            let shown = self.shown_panes(id);
            self.forget_hidden(id, &shown);
            for (workspace, tab, local, pane) in shown {
                self.render_to(id, (workspace, tab, local), pane);
            }
        }
        let time = self.now();
        for pane in std::mem::take(&mut self.callbacks) {
            let Some((workspace, tab, local)) = self.find_pane(pane) else {
                continue;
            };
            if let Some(toplevel) = self.workspaces[workspace].tabs[tab].toplevel(local) {
                send_frames_surface_tree(toplevel.wl_surface(), time);
                for (popup, _) in popups_over(toplevel.wl_surface()) {
                    send_frames_surface_tree(popup.wl_surface(), time);
                }
            }
        }
    }

    /// Forget the idle buffers of the panes viewer `id` no longer shows.
    fn forget_hidden(&mut self, id: usize, shown: &[(usize, usize, usize, u32)]) {
        let Some(viewer) = self.viewers.get_mut(&id) else {
            return;
        };
        let outbox = &mut viewer.outbox;
        viewer.pools.retain(|pane, pool| {
            if shown.iter().any(|&(.., shown)| shown == *pane) {
                return true;
            }
            pool.forget_stale(None, outbox);
            !pool.is_empty()
        });
    }

    /// Render pane `pane` for viewer `id`, when the viewer is ready for it
    /// and it changed since the viewer's last frame of it.
    fn render_to(&mut self, id: usize, (workspace, tab, local): (usize, usize, usize), pane: u32) {
        let changed = self.changed.get(&pane).copied().unwrap_or(0);
        let Some(size) = self.pane_size(workspace, tab, local) else {
            return;
        };
        let Some(viewer) = self.viewers.get_mut(&id) else {
            return;
        };
        let Some(pool) = viewer.pools.get_mut(&pane) else {
            return;
        };
        if !pool.ready || pool.rendered.is_some_and(|rendered| rendered >= changed) {
            return;
        }
        pool.forget_stale(Some(size), &mut viewer.outbox);
        let Some((buffer, mut dmabuf)) =
            pool.slot(size, &mut self.gpu, &mut viewer.buffers, &mut viewer.outbox)
        else {
            return;
        };
        let fence = match self.render_pane(&mut dmabuf, workspace, tab, local) {
            Ok(fence) => fence,
            Err(error) => {
                if !self.render_failing {
                    eprintln!("decade: rendering a pane failed: {error}");
                    self.render_failing = true;
                }
                return;
            }
        };
        self.render_failing = false;
        let Some(viewer) = self.viewers.get_mut(&id) else {
            return;
        };
        let Some(pool) = viewer.pools.get_mut(&pane) else {
            return;
        };
        pool.lend(buffer);
        pool.ready = false;
        pool.rendered = Some(changed);
        let frame = ServerMessage::Frame {
            pane,
            id: buffer,
            fence,
        };
        let _ = viewer.outbox.push_server_message(frame);
    }

    pub(super) fn send_cursor(&mut self, id: usize) {
        let message = match &self.cursor {
            CursorImageStatus::Hidden => ServerMessage::CursorHidden,
            CursorImageStatus::Named(icon) => ServerMessage::CursorShape {
                shape: icon.name().to_string(),
            },
            CursorImageStatus::Surface(_) => ServerMessage::CursorShape {
                shape: "default".to_string(),
            },
        };
        self.send(id, message);
    }
}

pub(super) struct Viewer {
    pub(super) stream: UnixStream,
    pub(super) source: Option<RegistrationToken>,
    pub(super) outbox: Outbox,
    pub(super) welcomed: bool,
    pub(super) logical: (u32, u32),
    pub(super) scale: u32,

    /// The viewer's cell size and pane area, once `cells` has arrived.
    pub(super) cells: Option<Cells>,
    pub(super) buffers: Buffers,

    /// The buffers of each pane the viewer shows or still holds, by the
    /// pane's socket id.
    pub(super) pools: HashMap<u32, Pool>,
    pub(super) keys: Vec<u32>,
    pub(super) buttons: Vec<u32>,
    pub(super) workspace: u32,

    /// Whether the viewer's window has keyboard focus on its host.
    pub(super) focused: bool,

    /// The newest `layout` serial the server has handled for each tab.
    pub(super) seen: HashMap<u32, u32>,

    /// The tabs to send the viewer at the next sync whether or not they
    /// changed.
    pub(super) resend: Vec<u32>,
}

/// The size of a cell of the viewer's grid and of the area the panes
/// share, as `cells` carries them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Cells {
    /// One cell, in physical pixels.
    pub(super) width: u32,
    pub(super) height: u32,

    /// The pane area, in cells.
    pub(super) columns: u32,
    pub(super) rows: u32,
}

impl Cells {
    /// Whether every size is one the socket accepts.
    pub(super) fn fits(&self) -> bool {
        (1..=MAX_CELL).contains(&self.width)
            && (1..=MAX_CELL).contains(&self.height)
            && (1..=MAX_LOGICAL).contains(&self.columns)
            && (1..=MAX_LOGICAL).contains(&self.rows)
    }
}

/// Record a key or button as held or let go.
pub(super) fn hold(held: &mut Vec<u32>, code: u32, pressed: bool) {
    held.retain(|&other| other != code);
    if pressed {
        held.push(code);
    }
}

fn out_of_range(message: &ViewerMessage) -> Option<&'static str> {
    let size_fits = |width: u32, height: u32, scale: u32| {
        (1..=MAX_LOGICAL).contains(&width)
            && (1..=MAX_LOGICAL).contains(&height)
            && (1..=MAX_SCALE).contains(&scale)
    };
    let fits = match message {
        ViewerMessage::Hello {
            width,
            height,
            scale,
            ..
        }
        | ViewerMessage::Resize {
            width,
            height,
            scale,
        } => size_fits(*width, *height, *scale),
        ViewerMessage::Cells {
            width,
            height,
            columns,
            rows,
        } => Cells {
            width: *width,
            height: *height,
            columns: *columns,
            rows: *rows,
        }
        .fits(),
        ViewerMessage::Key { keycode, .. } => *keycode <= MAX_KEYCODE,
        ViewerMessage::Keys { keycodes, .. } => {
            keycodes.iter().all(|&keycode| keycode <= MAX_KEYCODE)
        }
        _ => true,
    };
    (!fits).then_some("a size, scale, cell or keycode is out of range")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_scales_cells_and_keycodes_past_their_limits_are_out_of_range() {
        let resize = |width, height, scale| ViewerMessage::Resize {
            width,
            height,
            scale,
        };
        assert!(out_of_range(&resize(1280, 800, 120)).is_none());
        assert!(out_of_range(&resize(MAX_LOGICAL, MAX_LOGICAL, MAX_SCALE)).is_none());
        assert!(out_of_range(&resize(0, 800, 120)).is_some());
        assert!(out_of_range(&resize(1280, MAX_LOGICAL + 1, 120)).is_some());
        assert!(out_of_range(&resize(1280, 800, 0)).is_some());
        assert!(out_of_range(&resize(1280, 800, MAX_SCALE + 1)).is_some());
        let key = |keycode| ViewerMessage::Key {
            time: 0,
            keycode,
            pressed: true,
        };
        assert!(out_of_range(&key(30)).is_none());
        assert!(out_of_range(&key(u32::MAX)).is_some());
        let keys = ViewerMessage::Keys {
            locked: 0,
            keycodes: vec![30, u32::MAX],
        };
        assert!(out_of_range(&keys).is_some());
        let cells = |width, height, columns, rows| ViewerMessage::Cells {
            width,
            height,
            columns,
            rows,
        };
        assert!(out_of_range(&cells(9, 18, 200, 58)).is_none());
        assert!(out_of_range(&cells(MAX_CELL, MAX_CELL, MAX_LOGICAL, MAX_LOGICAL)).is_none());
        assert!(out_of_range(&cells(0, 18, 200, 58)).is_some());
        assert!(out_of_range(&cells(9, MAX_CELL + 1, 200, 58)).is_some());
        assert!(out_of_range(&cells(9, 18, 0, 58)).is_some());
        assert!(out_of_range(&cells(9, 18, 200, MAX_LOGICAL + 1)).is_some());
    }
}
