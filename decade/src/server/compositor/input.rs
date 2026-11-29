use smithay::backend::input::{
    Axis as InputAxis, AxisRelativeDirection, AxisSource, ButtonState, KeyState,
};
use smithay::desktop::WindowSurfaceType;
use smithay::desktop::utils::under_from_surface_tree;
use smithay::input::keyboard::{FilterResult, Keycode, ModifiersState, keysyms};
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Physical, Point, SERIAL_COUNTER};

use crate::server::clients;
use crate::server::settings::Settings;
use crate::wire::{self, Chord, KEY_LEFTCTRL, KEY_LEFTMETA, KEY_LEFTSHIFT};

use super::viewers::hold;
use super::{State, popups_over, window_origin};

const KEY_C: u32 = 46;
const KEY_V: u32 = 47;
const KEY_X: u32 = 45;
const KEY_RIGHTMETA: u32 = 126;

impl State {
    /// Take the keyboard and pointer from every client, while the consent
    /// dialog is up or as an agent's script starts.
    pub(super) fn block_input(&mut self) {
        let keyboard = self.seat.get_keyboard().unwrap();
        keyboard.set_focus(self, None, SERIAL_COUNTER.next_serial());
        let pointer = self.seat.get_pointer().unwrap();
        let time = self.now();
        pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), time);
        pointer.motion(
            self,
            None,
            &MotionEvent {
                location: self.pointer,
                serial: SERIAL_COUNTER.next_serial(),
                time,
            },
        );
        pointer.frame(self);
    }

    /// Give the keyboard back to the focused pane and the pointer to what
    /// is under it, once the consent dialog has closed.
    pub(super) fn unblock_input(&mut self) {
        let focused = self.layout().focused;
        self.focus(focused);
        self.agent_motion(self.pointer, self.now());
    }

    /// Move the pointer to `x`, `y` in the pixels of pane `pane`'s buffer,
    /// over the pane's client.
    pub(super) fn pointer_moved(&mut self, pane: u32, x: f64, y: f64, time: u32) {
        let Some((workspace, tab, id)) = self.find_pane(pane) else {
            return;
        };
        let Some(pane) = self.workspaces[workspace].tabs[tab].layout.pane(id) else {
            return;
        };
        let (origin, _) = self.client_geometry(pane);
        let offset = Point::<f64, Physical>::from((x, y)).to_logical(self.scale);
        let location = origin.to_f64() + offset;
        if let Some(driving) = &mut self.driving {
            driving.person = location;
            return;
        }
        self.pointer = location;
        if self.asking.is_some() {
            return;
        }
        let focus = self.client_under(workspace, tab, id);
        let pointer = self.seat.get_pointer().unwrap();
        pointer.motion(
            self,
            focus,
            &MotionEvent {
                location,
                serial: SERIAL_COUNTER.next_serial(),
                time,
            },
        );
        pointer.frame(self);
    }

    /// Move the pointer to `location` for an agent's script, to the client
    /// of the pane under it.
    pub(super) fn agent_motion(&mut self, location: Point<f64, Logical>, time: u32) {
        self.pointer = location;
        let (current, tab) = (self.current(), self.tab_index());
        let focus = (self.pane_under_pointer()).and_then(|id| self.client_under(current, tab, id));
        let pointer = self.seat.get_pointer().unwrap();
        pointer.motion(
            self,
            focus,
            &MotionEvent {
                location,
                serial: SERIAL_COUNTER.next_serial(),
                time,
            },
        );
        pointer.frame(self);
    }

    /// The surface of pane `id`'s client or of a popup over it under the
    /// pointer, with where the surface's origin is.
    fn client_under(
        &self,
        workspace: usize,
        tab: usize,
        id: usize,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        let entry = &self.workspaces[workspace].tabs[tab];
        let pane = entry.layout.pane(id)?;
        let (origin, _) = self.client_geometry(pane);
        let toplevel = entry.toplevel(id)?.wl_surface();
        let popup = popups_over(toplevel).find_map(|(popup, at)| {
            let surface = popup.wl_surface();
            under_from_surface_tree(surface, self.pointer, origin + at, WindowSurfaceType::ALL)
        });
        Some(match popup {
            Some((surface, at)) => (surface, at.to_f64()),
            None => (
                toplevel.clone(),
                (origin - window_origin(toplevel)).to_f64(),
            ),
        })
    }

    /// Take pointer focus from the client that had it, as the pointer is
    /// over no pane.
    pub(super) fn pointer_left(&mut self) {
        if self.driving.is_some() {
            return;
        }
        let pointer = self.seat.get_pointer().unwrap();
        pointer.motion(
            self,
            None,
            &MotionEvent {
                location: self.pointer,
                serial: SERIAL_COUNTER.next_serial(),
                time: self.now(),
            },
        );
        pointer.frame(self);
    }

    /// Pass a button that changed over pane `pane` to the client under the
    /// pointer.
    pub(super) fn pointer_button(&mut self, pane: u32, button: u32, pressed: bool, time: u32) {
        if self.driving.is_some() {
            return;
        }
        if self.asking.is_some() {
            // smithay needs the release of a press made before
            // the dialog opened. No client has the pointer to get it
            if !pressed {
                self.forward_button(button, pressed, time);
            }
            return;
        }
        if pressed && !self.has_popup(pane) {
            self.dismiss_popups();
        }
        self.forward_button(button, pressed, time);
    }

    /// Whether the client of pane `pane` has a popup open, which closes
    /// itself on a press in the pane.
    fn has_popup(&self, pane: u32) -> bool {
        (self.find_pane(pane))
            .and_then(|(workspace, tab, id)| self.workspaces[workspace].tabs[tab].toplevel(id))
            .is_some_and(|toplevel| popups_over(toplevel.wl_surface()).next().is_some())
    }

    pub(super) fn forward_button(&mut self, button: u32, pressed: bool, time: u32) {
        hold(&mut self.forwarded, button, pressed);
        let pointer = self.seat.get_pointer().unwrap();
        let state = if pressed {
            ButtonState::Pressed
        } else {
            ButtonState::Released
        };
        pointer.button(
            self,
            &ButtonEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time,
                button,
                state,
            },
        );
        pointer.frame(self);
    }

    pub(super) fn pointer_scroll(&mut self, scroll: wire::Scroll) {
        if self.asking.is_some() || self.driving.is_some() {
            return;
        }
        let source = match scroll.source {
            1 => AxisSource::Finger,
            2 => AxisSource::Continuous,
            3 => AxisSource::WheelTilt,
            _ => AxisSource::Wheel,
        };
        let axis = if scroll.axis == 1 {
            InputAxis::Horizontal
        } else {
            InputAxis::Vertical
        };
        let mut frame = AxisFrame::new(scroll.time).source(source);
        if scroll.stop {
            frame = frame.stop(axis);
        } else {
            frame = frame.value(axis, scroll.amount / self.scale);
            if scroll.steps != 0 {
                frame = frame.v120(axis, scroll.steps);
            }
        }
        if scroll.inverted {
            frame = frame.relative_direction(axis, AxisRelativeDirection::Inverted);
        }
        let pointer = self.seat.get_pointer().unwrap();
        pointer.axis(self, frame);
        pointer.frame(self);
    }

    /// Pass a key to the focused client, or restart the focused pane's
    /// shell on a plain Enter once it has exited.
    pub(super) fn keyboard(&mut self, evdev: u32, pressed: bool, time: u32) {
        if self.driving.is_some() {
            self.driven_key(evdev, pressed);
            return;
        }
        let keyboard = self.seat.get_keyboard().unwrap();
        let state = if pressed {
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        let (current, tab) = (self.current(), self.tab_index());
        let focused = self.layout().focused;
        let restartable = self.asking.is_none()
            && self.workspaces[current].asleep.is_none()
            && self.tab().restartable(focused);
        let restart = keyboard.input::<(), _>(
            self,
            Keycode::new(evdev + 8),
            state,
            SERIAL_COUNTER.next_serial(),
            time,
            |_, modifiers, handle| {
                let sym = handle.modified_sym().raw();
                if restartable && restarts(pressed, modifiers, sym) {
                    FilterResult::Intercept(())
                } else {
                    FilterResult::Forward
                }
            },
        );
        if restart.is_some() {
            self.restart_pane(current, tab, focused);
        }
    }

    /// Type the keys of a clipboard chord from viewer `viewer` into the
    /// focused client, with the Super keys the viewer holds let go.
    pub(super) fn send_chord(&mut self, viewer: usize, chord: Chord) {
        if self.driving.is_some() || self.asking.is_some() {
            return;
        }
        let terminal = (self.tab().toplevel(self.layout().focused))
            .and_then(|toplevel| clients::app_id(toplevel.wl_surface()))
            .is_some_and(|app_id| app_id.starts_with("decade."));
        let held_super: Vec<u32> = (self.viewers.get(&viewer))
            .map(|viewer| {
                (viewer.keys.iter())
                    .copied()
                    .filter(|&key| key == KEY_LEFTMETA || key == KEY_RIGHTMETA)
                    .collect()
            })
            .unwrap_or_default();
        let time = self.now();
        for &key in &held_super {
            self.forward_key(key, KeyState::Released, time);
        }
        let keys = chord_keys(terminal, chord);
        for &key in keys {
            self.forward_key(key, KeyState::Pressed, time);
        }
        for &key in keys.iter().rev() {
            self.forward_key(key, KeyState::Released, time);
        }
        for &key in &held_super {
            self.forward_key(key, KeyState::Pressed, time);
        }
    }

    /// Pass an evdev key to the focused client.
    pub(super) fn forward_key(&mut self, evdev: u32, state: KeyState, time: u32) {
        let keyboard = self.seat.get_keyboard().unwrap();
        keyboard.input::<(), _>(
            self,
            Keycode::new(evdev + 8),
            state,
            SERIAL_COUNTER.next_serial(),
            time,
            |_, _, _| FilterResult::Forward,
        );
    }

    /// The cell of the active viewer's grid under the pointer.
    fn pointer_cell(&self) -> (u32, u32) {
        let physical = self.pointer.to_physical(self.scale);
        (
            (physical.x.max(0.0) / self.cells.width as f64) as u32,
            (physical.y.max(0.0) / self.cells.height as f64) as u32,
        )
    }

    fn pane_under_pointer(&self) -> Option<usize> {
        let (column, row) = self.pointer_cell();
        self.layout().pane_at(column, row)
    }
}

/// The host's key repeat, as the active viewer last reported it.
#[derive(Clone, Copy)]
pub(super) struct Repeat {
    pub(super) rate: u32,
    pub(super) delay: u32,
}

impl Repeat {
    /// The rate and delay clients are told: the host's, with each value
    /// `settings` sets in its place.
    pub(super) fn for_clients(self, settings: &Settings) -> (i32, i32) {
        let rate = settings.repeat_rate.unwrap_or(self.rate).min(1000);
        let delay = settings.repeat_delay.unwrap_or(self.delay).clamp(1, 5000);
        (rate as i32, delay as i32)
    }
}

/// Whether a key with the keysym `sym` restarts a pane whose shell has
/// exited: a press of Enter with no Super, Ctrl or Alt.
fn restarts(pressed: bool, modifiers: &ModifiersState, sym: u32) -> bool {
    let plain = !modifiers.logo && !modifiers.ctrl && !modifiers.alt;
    pressed && plain && sym == keysyms::KEY_Return
}

/// The keys a clipboard chord types into a client. A terminal decade
/// started takes Ctrl+Shift+C and Ctrl+Shift+V.
fn chord_keys(terminal: bool, chord: Chord) -> &'static [u32] {
    match (terminal, chord) {
        (true, Chord::Copy | Chord::Cut) => &[KEY_LEFTCTRL, KEY_LEFTSHIFT, KEY_C],
        (true, Chord::Paste) => &[KEY_LEFTCTRL, KEY_LEFTSHIFT, KEY_V],
        (false, Chord::Copy) => &[KEY_LEFTCTRL, KEY_C],
        (false, Chord::Paste) => &[KEY_LEFTCTRL, KEY_V],
        (false, Chord::Cut) => &[KEY_LEFTCTRL, KEY_X],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clients_get_the_hosts_repeat_except_where_the_settings_set_a_value() {
        let host = Repeat {
            rate: 40,
            delay: 250,
        };
        assert_eq!(host.for_clients(&Settings::default()), (40, 250));
        let rate_only = Settings {
            repeat_rate: Some(60),
            ..Settings::default()
        };
        assert_eq!(host.for_clients(&rate_only), (60, 250));
        let both = Settings {
            repeat_rate: Some(30),
            repeat_delay: Some(400),
            ..Settings::default()
        };
        assert_eq!(host.for_clients(&both), (30, 400));
    }

    #[test]
    fn repeat_values_past_the_servers_bounds_are_held_to_them() {
        let host = Repeat {
            rate: 5000,
            delay: 0,
        };
        assert_eq!(host.for_clients(&Settings::default()), (1000, 1));
        let long = Settings {
            repeat_delay: Some(60_000),
            ..Settings::default()
        };
        assert_eq!(host.for_clients(&long), (1000, 5000));
    }

    #[test]
    fn only_a_press_of_enter_with_no_super_ctrl_or_alt_restarts() {
        let plain = ModifiersState::default();
        assert!(restarts(true, &plain, keysyms::KEY_Return));
        assert!(!restarts(false, &plain, keysyms::KEY_Return));
        assert!(!restarts(true, &plain, keysyms::KEY_space));
        let shift = ModifiersState {
            shift: true,
            ..plain
        };
        assert!(restarts(true, &shift, keysyms::KEY_Return));
        for held in [
            ModifiersState {
                logo: true,
                ..plain
            },
            ModifiersState {
                ctrl: true,
                ..plain
            },
            ModifiersState { alt: true, ..plain },
        ] {
            assert!(!restarts(true, &held, keysyms::KEY_Return));
        }
    }

    #[test]
    fn a_terminal_decade_started_gets_ctrl_shift_and_any_other_client_ctrl() {
        let terminal_copy = [KEY_LEFTCTRL, KEY_LEFTSHIFT, KEY_C];
        assert_eq!(chord_keys(true, Chord::Copy), terminal_copy);
        assert_eq!(chord_keys(true, Chord::Cut), terminal_copy);
        assert_eq!(
            chord_keys(true, Chord::Paste),
            [KEY_LEFTCTRL, KEY_LEFTSHIFT, KEY_V]
        );
        assert_eq!(chord_keys(false, Chord::Copy), [KEY_LEFTCTRL, KEY_C]);
        assert_eq!(chord_keys(false, Chord::Paste), [KEY_LEFTCTRL, KEY_V]);
        assert_eq!(chord_keys(false, Chord::Cut), [KEY_LEFTCTRL, KEY_X]);
    }
}
