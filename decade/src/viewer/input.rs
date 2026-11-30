use std::collections::VecDeque;

use una::{Button, Chord, Direction, Event, KeyEvent, KeyRepeat, Point, ScrollSource, Ui};

use super::link::Link;
use super::panes::Place;
use super::popups::{Renamed, Target};
use crate::wire::{self, BTN_LEFT, BTN_RIGHT, Scroll, ViewerMessage};

const BTN_MIDDLE: u32 = 0x112;
const BTN_SIDE: u32 = 0x113;
const BTN_BACK: u32 = 0x116;

/// What one of decade's chords does.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Focus(Direction),
    Move(Direction),
    Resize(Direction),
    Zoom,
    Float,
    NewPane,
    NewTab,
    NewPaneTab,
    StepTab(bool),
    StepPaneTab(bool),
    Palette,
    Sidebar,
    NextNeeding,
    Clipboard(wire::Chord),

    /// Opens the palette at the directory browser for a new workspace.
    NewWorkspace,

    /// Opens the context menu for what a right click landed on, at a point.
    Menu(Target, Point),
    Rename(Renamed),
    ZoomPane(u32),

    /// Opens the palette at the directory browser for a workspace's directory.
    ChangeDirectory(u32),

    /// Opens the sidebar's field for a group's new name, or for a new
    /// group's name for 0.
    EditGroup(u32),
    Settings,

    /// Opens the workspace picker, or closes it.
    Picker,
}

/// decade's commands, with the chord each has unless una's settings give it another.
const COMMANDS: [(&str, &str, &str, Action); 28] = [
    (
        "decade.focus_left",
        "Focus the pane to the left",
        "super+h",
        Action::Focus(Direction::Left),
    ),
    (
        "decade.focus_down",
        "Focus the pane below",
        "super+j",
        Action::Focus(Direction::Down),
    ),
    (
        "decade.focus_up",
        "Focus the pane above",
        "super+k",
        Action::Focus(Direction::Up),
    ),
    (
        "decade.focus_right",
        "Focus the pane to the right",
        "super+l",
        Action::Focus(Direction::Right),
    ),
    (
        "decade.move_left",
        "Move the pane left",
        "super+shift+h",
        Action::Move(Direction::Left),
    ),
    (
        "decade.move_down",
        "Move the pane down",
        "super+shift+j",
        Action::Move(Direction::Down),
    ),
    (
        "decade.move_up",
        "Move the pane up",
        "super+shift+k",
        Action::Move(Direction::Up),
    ),
    (
        "decade.move_right",
        "Move the pane right",
        "super+shift+l",
        Action::Move(Direction::Right),
    ),
    (
        "decade.grow_left",
        "Move the pane's edge left",
        "super+left",
        Action::Resize(Direction::Left),
    ),
    (
        "decade.grow_down",
        "Move the pane's edge down",
        "super+down",
        Action::Resize(Direction::Down),
    ),
    (
        "decade.grow_up",
        "Move the pane's edge up",
        "super+up",
        Action::Resize(Direction::Up),
    ),
    (
        "decade.grow_right",
        "Move the pane's edge right",
        "super+right",
        Action::Resize(Direction::Right),
    ),
    ("decade.zoom", "Zoom the pane", "super+m", Action::Zoom),
    // una matches a key by its unshifted symbol with Shift among the
    // modifiers, so Super+~ is written as Super+Shift+`
    (
        "decade.float",
        "Float the pane in the centre of the tab",
        "super+shift+`",
        Action::Float,
    ),
    (
        "decade.new_pane",
        "Open a new pane",
        "super+shift+enter",
        Action::NewPane,
    ),
    (
        "decade.new_tab",
        "Open a new tab",
        "super+t",
        Action::NewTab,
    ),
    (
        "decade.new_pane_tab",
        "Open a shell in a new pane tab",
        "super+shift+t",
        Action::NewPaneTab,
    ),
    (
        "decade.previous_tab",
        "Show the previous tab",
        "super+[",
        Action::StepTab(false),
    ),
    (
        "decade.next_tab",
        "Show the next tab",
        "super+]",
        Action::StepTab(true),
    ),
    (
        "decade.previous_pane_tab",
        "Show the pane's previous tab",
        "super+shift+[",
        Action::StepPaneTab(false),
    ),
    (
        "decade.next_pane_tab",
        "Show the pane's next tab",
        "super+shift+]",
        Action::StepPaneTab(true),
    ),
    (
        "decade.palette",
        "Open the command palette",
        "super+shift+space",
        Action::Palette,
    ),
    (
        "decade.sidebar",
        "Show or hide the sidebar",
        "super+b",
        Action::Sidebar,
    ),
    (
        "decade.picker",
        "Show the workspace picker",
        "super+tab",
        Action::Picker,
    ),
    (
        "decade.next_needing",
        "Show the workspace that needs you",
        "super+a",
        Action::NextNeeding,
    ),
    (
        "decade.copy",
        "Copy",
        "super+c",
        Action::Clipboard(wire::Chord::Copy),
    ),
    (
        "decade.paste",
        "Paste",
        "super+v",
        Action::Clipboard(wire::Chord::Paste),
    ),
    (
        "decade.cut",
        "Cut",
        "super+x",
        Action::Clipboard(wire::Chord::Cut),
    ),
];

/// Declares decade's commands for this frame, and returns those that ran.
pub fn declare(ui: &mut Ui) -> Vec<Action> {
    COMMANDS
        .iter()
        .filter(|&&(id, title, chord, _)| ui.command(id, title, Some(chord)))
        .map(|&(.., action)| action)
        .collect()
}

/// The action whose default chord is `chord`, for a key the script plays.
fn action_for(chord: Chord) -> Option<Action> {
    COMMANDS
        .iter()
        .find(|(.., text, _)| Chord::parse(text) == Some(chord))
        .map(|&(.., action)| action)
}

/// The routing of keys and the pointer to the panes' clients.
#[derive(Default)]
pub struct Input {
    /// Whether the script's keys go to the focused pane's client, as the
    /// last build left it.
    pub to_client: bool,

    /// The keys the server has as pressed by this viewer.
    forwarded: Vec<u32>,

    /// The keys of chords the script played, held back until their release.
    held_back: Vec<u32>,

    /// The keys una gave the focused pane in this frame, in the order of
    /// their events.
    pane_keys: VecDeque<KeyEvent>,

    /// The pane the pointer is over, 0 for none.
    pub pointer: u32,

    /// The pane a button went down on, while buttons are held, and the buttons.
    grab: Option<(u32, Vec<u32>)>,
}

/// What routing one event asks of the viewer besides the messages it sent.
#[derive(Default, PartialEq, Debug)]
pub struct Routed {
    /// An action of a chord una did not see.
    pub action: Option<Action>,

    /// A pane the pointer moved onto.
    pub entered: Option<u32>,
}

/// What the viewer knows when it routes an event.
pub struct Context<'a> {
    pub places: &'a [(u32, Place)],
    pub time: u32,

    /// Whether a press goes to una rather than a client: the pane modifier
    /// is held or an overlay is open.
    pub una_takes_press: bool,
    pub side_buttons: bool,

    /// The host's Caps Lock and Num Lock, as `keys` carries them.
    pub locked: u32,
}

impl Input {
    /// Takes the keys una gave the focused pane in this frame, for `route`
    /// to forward as it meets their events.
    pub fn give_pane_keys(&mut self, keys: Vec<KeyEvent>) {
        self.pane_keys = keys.into();
    }

    /// Forwards a key una saw when una gave it to the focused pane, or when
    /// it releases a key the server has as pressed.
    fn host_key(&mut self, key: &KeyEvent, time: u32, link: &Link) {
        if key.repeat {
            return;
        }
        let given = (self.pane_keys.front())
            .is_some_and(|given| given.code == key.code && given.pressed == key.pressed);
        if given {
            self.pane_keys.pop_front();
            self.send_key(key.code, key.pressed, time, link);
        } else if !key.pressed {
            self.send_key(key.code, false, time, link);
        }
    }

    /// Sends a press, or the release of a key the server has as pressed.
    fn send_key(&mut self, code: u32, pressed: bool, time: u32, link: &Link) {
        if pressed {
            if !self.forwarded.contains(&code) {
                self.forwarded.push(code);
            }
        } else {
            let Some(at) = self.forwarded.iter().position(|&held| held == code) else {
                return;
            };
            self.forwarded.remove(at);
        }
        link.send(ViewerMessage::Key {
            time,
            keycode: code,
            pressed,
        });
    }

    /// Routes `event`. `injected` is set for an event una did not see,
    /// which a script plays.
    pub fn route(
        &mut self,
        event: &Event,
        injected: bool,
        context: &Context,
        link: &Link,
    ) -> Routed {
        match event {
            Event::Key(key) if injected => Routed {
                action: self.script_key(key, context.time, link),
                entered: None,
            },
            Event::Key(key) => {
                self.host_key(key, context.time, link);
                Routed::default()
            }
            &Event::PointerMoved { at } => Routed {
                action: None,
                entered: self.moved(at, context, link),
            },
            &Event::PointerButton {
                button,
                pressed,
                at,
                ..
            } => {
                self.button(button, pressed, at, context, link);
                Routed::default()
            }
            Event::Scroll { .. } => {
                Input::scroll(event, context, link);
                Routed::default()
            }
            Event::PointerLeft => {
                if self.grab.is_none() {
                    self.leave(link);
                }
                Routed::default()
            }
            Event::KeysHeld(keycodes) => {
                for &code in keycodes {
                    if !self.forwarded.contains(&code) {
                        self.forwarded.push(code);
                    }
                }
                link.send(ViewerMessage::Keys {
                    locked: context.locked,
                    keycodes: keycodes.clone(),
                });
                Routed::default()
            }
            &Event::KeyRepeat(repeat) => {
                link.send(repeat_message(repeat));
                Routed::default()
            }
            Event::Focus(false) => {
                self.forwarded.clear();
                self.held_back.clear();
                link.send(ViewerMessage::KeysReleased);
                Routed::default()
            }
            _ => Routed::default(),
        }
    }

    fn script_key(&mut self, key: &KeyEvent, time: u32, link: &Link) -> Option<Action> {
        let code = key.code;
        if key.pressed {
            let chord = Chord {
                mods: key.mods,
                key: key.key,
            };
            if let Some(action) = action_for(chord) {
                self.held_back.push(code);
                return Some(action);
            }
            if !self.to_client {
                return None;
            }
        } else if let Some(at) = self.held_back.iter().position(|&held| held == code) {
            self.held_back.remove(at);
            return None;
        }
        self.send_key(code, key.pressed, time, link);
        None
    }

    /// The pane under `at`, and where `at` is in its buffer.
    fn under(at: (f64, f64), places: &[(u32, Place)]) -> Option<(u32, (f64, f64))> {
        (places.iter())
            .find(|(_, place)| place.contains(at))
            .map(|(pane, place)| (*pane, place.in_buffer(at)))
    }

    /// Where `at` is in the buffer of `pane`.
    fn in_pane(pane: u32, at: (f64, f64), places: &[(u32, Place)]) -> Option<(f64, f64)> {
        (places.iter())
            .find(|(id, _)| *id == pane)
            .map(|(_, place)| place.in_buffer(at))
    }

    fn moved(&mut self, at: (f64, f64), context: &Context, link: &Link) -> Option<u32> {
        let target = match &self.grab {
            Some((pane, _)) => Input::in_pane(*pane, at, context.places).map(|xy| (*pane, xy)),
            None => Input::under(at, context.places),
        };
        let Some((pane, (x, y))) = target else {
            self.leave(link);
            return None;
        };
        let entered = (pane != self.pointer && self.grab.is_none()).then_some(pane);
        self.pointer = pane;
        link.send(ViewerMessage::Pointer {
            time: context.time,
            pane,
            x,
            y,
        });
        entered
    }

    fn leave(&mut self, link: &Link) {
        if self.pointer != 0 {
            self.pointer = 0;
            link.send(ViewerMessage::PointerLeft);
        }
    }

    fn button(
        &mut self,
        button: Button,
        pressed: bool,
        at: (f64, f64),
        context: &Context,
        link: &Link,
    ) {
        let code = match button {
            Button::Left => BTN_LEFT,
            Button::Right => BTN_RIGHT,
            Button::Middle => BTN_MIDDLE,
            Button::Other(code) => code,
        };

        // ghostty never clears a side button after its release, and
        // then reports every motion as a drag
        if !context.side_buttons && (BTN_SIDE..=BTN_BACK).contains(&code) {
            return;
        }
        let time = context.time;
        if !pressed {
            let Some((pane, buttons)) = &mut self.grab else {
                return;
            };
            let Some(index) = buttons.iter().position(|&held| held == code) else {
                return;
            };
            buttons.remove(index);
            let pane = *pane;
            if buttons.is_empty() {
                self.grab = None;
            }
            link.send(ViewerMessage::Button {
                time,
                pane,
                button: code,
                pressed: false,
            });
            return;
        }
        let pane = match &mut self.grab {
            Some((pane, buttons)) => {
                buttons.push(code);
                *pane
            }
            None => {
                if context.una_takes_press {
                    return;
                }
                let Some((pane, (x, y))) = Input::under(at, context.places) else {
                    return;
                };
                if pane != self.pointer {
                    self.pointer = pane;
                    link.send(ViewerMessage::Pointer { time, pane, x, y });
                }
                self.grab = Some((pane, vec![code]));
                pane
            }
        };
        link.send(ViewerMessage::Button {
            time,
            pane,
            button: code,
            pressed: true,
        });
    }

    /// Sends a scroll over a pane, one `scroll` for each axis it moved or stopped on.
    fn scroll(event: &Event, context: &Context, link: &Link) {
        let &Event::Scroll {
            at,
            source,
            steps,
            distance,
            stop,
            inverted,
            ..
        } = event
        else {
            return;
        };
        let Some((pane, _)) = Input::under(at, context.places) else {
            return;
        };
        let zoom = (context.places.iter())
            .find(|(id, _)| *id == pane)
            .map_or(1.0, |(_, place)| place.zoom);
        let source = match source {
            ScrollSource::Wheel => 0,
            ScrollSource::Finger => 1,
            ScrollSource::Continuous => 2,
            ScrollSource::WheelTilt => 3,
        };
        let axes = [
            (0, distance.1, steps.1, stop.1),
            (1, distance.0, steps.0, stop.0),
        ];
        for (axis, distance, steps, stop) in axes {
            if distance == 0.0 && steps == 0 && !stop {
                continue;
            }
            link.send(ViewerMessage::Scroll(Scroll {
                time: context.time,
                pane,
                source,
                axis,
                amount: distance / zoom,
                steps,
                stop,
                inverted,
            }));
        }
    }
}

/// The `repeat` message for the host's key repeat, with a rate of 0 when
/// the host repeats no keys.
pub fn repeat_message(repeat: Option<KeyRepeat>) -> ViewerMessage {
    match repeat {
        Some(repeat) => ViewerMessage::Repeat {
            rate: repeat.rate,
            delay: repeat.delay_ms,
        },
        None => ViewerMessage::Repeat { rate: 0, delay: 0 },
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Receiver;

    use una::{Id, Key, Mods, Rect};

    use super::*;

    fn link() -> (Link, Receiver<ViewerMessage>) {
        Link::pair()
    }

    fn place(x: i32, width: i32) -> Place {
        Place {
            rect: Rect {
                x,
                y: 0,
                width,
                height: 100,
            },
            zoom: 1.0,
            id: Id::NONE,
            focused: false,
        }
    }

    fn context(places: &[(u32, Place)]) -> Context<'_> {
        Context {
            places,
            time: 5,
            una_takes_press: false,
            side_buttons: false,
            locked: wire::CAPS_LOCK,
        }
    }

    fn key(key: Key, code: u32, mods: Mods, pressed: bool) -> Event {
        Event::Key(KeyEvent {
            key,
            code,
            text: None,
            mods,
            pressed,
            repeat: false,
        })
    }

    fn drain(messages: &Receiver<ViewerMessage>) -> Vec<String> {
        messages
            .try_iter()
            .map(|message| format!("{message:?}"))
            .collect()
    }

    #[test]
    fn every_command_chord_parses_and_no_two_share_one() {
        let chords: Vec<Chord> = COMMANDS
            .iter()
            .map(|(.., text, _)| Chord::parse(text).unwrap())
            .collect();
        for (index, chord) in chords.iter().enumerate() {
            assert!(!chords[index + 1..].contains(chord), "{chord}");
        }
    }

    #[test]
    fn super_tilde_runs_the_float_command_as_una_reads_it_with_shift_held() {
        let mut ui = Ui::new();
        let tilde = Event::Key(KeyEvent {
            key: Key::Char('`'),
            code: 41,
            text: Some("~".to_string()),
            mods: Mods {
                logo: true,
                shift: true,
                ..Mods::default()
            },
            pressed: true,
            repeat: false,
        });
        let mut ran = Vec::new();
        super::super::frames::frame(&mut ui, 0, Vec::new(), |ui| ran = declare(ui));
        super::super::frames::frame(&mut ui, 10, vec![tilde], |ui| ran = declare(ui));
        assert_eq!(ran, [Action::Float]);
        assert_ne!(Chord::parse("super+~"), Chord::parse("super+shift+`"));
    }

    fn press(code: u32, pressed: bool) -> KeyEvent {
        KeyEvent {
            key: Key::Other,
            code,
            text: None,
            mods: Mods::default(),
            pressed,
            repeat: false,
        }
    }

    #[test]
    fn a_chord_the_script_plays_is_held_back_press_and_release_and_other_keys_pass() {
        let (link, messages) = link();
        let mut input = Input {
            to_client: true,
            ..Input::default()
        };
        let places = [];
        let super_held = Mods {
            logo: true,
            ..Mods::default()
        };
        let t = Key::Char('t');
        input.route(
            &key(Key::Other, 125, Mods::default(), true),
            true,
            &context(&places),
            &link,
        );
        let routed = input.route(
            &key(t, 20, super_held, true),
            true,
            &context(&places),
            &link,
        );
        assert_eq!(routed.action, Some(Action::NewTab));
        input.route(
            &key(t, 20, super_held, false),
            true,
            &context(&places),
            &link,
        );
        input.route(
            &key(t, 20, Mods::default(), true),
            true,
            &context(&places),
            &link,
        );
        let sent = drain(&messages);
        assert_eq!(sent.len(), 2);
        assert!(sent[0].contains("keycode: 125, pressed: true"));
        assert!(sent[1].contains("keycode: 20, pressed: true"));
    }

    /// Routes `events` as a frame in which una gave the focused pane `given`.
    fn frame(input: &mut Input, given: &[KeyEvent], events: &[Event], link: &Link) {
        input.give_pane_keys(given.to_vec());
        for event in events {
            input.route(event, false, &context(&[]), link);
        }
    }

    #[test]
    fn a_key_una_gave_no_pane_is_not_forwarded() {
        let (link, messages) = link();
        let mut input = Input {
            to_client: true,
            ..Input::default()
        };
        frame(&mut input, &[], &[Event::Key(press(30, true))], &link);
        assert!(drain(&messages).is_empty());
    }

    #[test]
    fn the_panes_keys_are_forwarded_and_a_release_una_gave_no_pane_still_follows_its_press() {
        let (link, messages) = link();
        let mut input = Input::default();
        let (down, up) = (press(30, true), press(30, false));
        frame(&mut input, &[down], &[Event::Key(press(30, true))], &link);
        frame(&mut input, &[], &[Event::Key(up)], &link);
        frame(&mut input, &[], &[Event::Key(press(48, false))], &link);
        let sent = drain(&messages);
        assert_eq!(sent.len(), 2);
        assert!(sent[0].contains("keycode: 30, pressed: true"));
        assert!(sent[1].contains("keycode: 30, pressed: false"));
    }

    #[test]
    fn keys_go_in_the_order_of_their_events_around_a_focus_change() {
        let (link, messages) = link();
        let mut input = Input::default();
        let down = press(18, true);
        let events = [
            Event::Focus(true),
            Event::KeysHeld(vec![42]),
            Event::Key(down.clone()),
            Event::Focus(false),
        ];
        frame(&mut input, &[down], &events, &link);
        let sent = drain(&messages);
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[0], "Keys { locked: 1, keycodes: [42] }");
        assert!(sent[1].contains("keycode: 18, pressed: true"));
        assert_eq!(sent[2], "KeysReleased");
    }

    #[test]
    fn a_key_pressed_released_and_pressed_in_one_frame_stays_down() {
        let (link, messages) = link();
        let mut input = Input::default();
        let given = [press(30, true), press(30, false), press(30, true)];
        let events: Vec<Event> = given.iter().cloned().map(Event::Key).collect();
        frame(&mut input, &given, &events, &link);
        let sent = drain(&messages);
        assert_eq!(sent.len(), 3);
        assert!(sent[2].contains("keycode: 30, pressed: true"));
    }

    #[test]
    fn the_release_of_a_key_held_at_focus_follows_it() {
        let (link, messages) = link();
        let mut input = Input::default();
        let events = [Event::KeysHeld(vec![42]), Event::Key(press(42, false))];
        frame(&mut input, &[], &events, &link);
        let sent = drain(&messages);
        assert!(sent[1].contains("keycode: 42, pressed: false"));
    }

    #[test]
    fn the_hosts_key_repeat_goes_as_repeat_and_no_repeat_as_a_rate_of_zero() {
        let (link, messages) = link();
        let mut input = Input::default();
        let places = [];
        let repeat = KeyRepeat {
            rate: 40,
            delay_ms: 250,
        };
        input.route(
            &Event::KeyRepeat(Some(repeat)),
            false,
            &context(&places),
            &link,
        );
        input.route(&Event::KeyRepeat(None), false, &context(&places), &link);
        let sent = drain(&messages);
        assert_eq!(
            sent,
            [
                "Repeat { rate: 40, delay: 250 }",
                "Repeat { rate: 0, delay: 0 }"
            ]
        );
    }

    #[test]
    fn a_scroll_goes_per_axis_with_its_source_steps_stop_and_direction_in_buffer_pixels() {
        let (link, messages) = link();
        let mut input = Input::default();
        let mut zoomed = place(0, 100);
        zoomed.zoom = 0.5;
        let places = [(1, zoomed)];
        let wheel = Event::Scroll {
            at: (10.0, 10.0),
            rows: 1.0,
            columns: 0.0,
            source: ScrollSource::Wheel,
            steps: (0, 120),
            distance: (0.0, 15.0),
            stop: (false, false),
            inverted: true,
        };
        let lifted = Event::Scroll {
            at: (10.0, 10.0),
            rows: 0.0,
            columns: 0.0,
            source: ScrollSource::Finger,
            steps: (0, 0),
            distance: (0.0, 0.0),
            stop: (true, false),
            inverted: false,
        };
        input.route(&wheel, false, &context(&places), &link);
        input.route(&lifted, false, &context(&places), &link);
        let sent = drain(&messages);
        assert_eq!(sent.len(), 2);
        let expected = [
            "source: 0, axis: 0, amount: 30.0, steps: 120, stop: false, inverted: true",
            "source: 1, axis: 1, amount: 0.0, steps: 0, stop: true, inverted: false",
        ];
        for (sent, expected) in sent.iter().zip(expected) {
            assert!(sent.contains(expected), "{sent}");
        }
    }

    #[test]
    fn a_press_names_its_pane_until_the_last_button_comes_up() {
        let (link, messages) = link();
        let mut input = Input::default();
        let places = [(1, place(0, 100)), (2, place(100, 100))];
        let press = |pressed, at| Event::PointerButton {
            button: Button::Left,
            pressed,
            at,
            time_ms: 0,
        };
        let entered = input.route(
            &Event::PointerMoved { at: (10.0, 10.0) },
            false,
            &context(&places),
            &link,
        );
        assert_eq!(entered.entered, Some(1));
        input.route(&press(true, (10.0, 10.0)), false, &context(&places), &link);
        let entered = input.route(
            &Event::PointerMoved { at: (150.0, 10.0) },
            false,
            &context(&places),
            &link,
        );
        assert_eq!(entered.entered, None);
        input.route(
            &press(false, (150.0, 10.0)),
            false,
            &context(&places),
            &link,
        );
        let sent = drain(&messages);
        assert!(sent[2].contains("pane: 1, x: 150.0"));
        assert!(sent[3].contains("pane: 1, button: 272, pressed: false"));
        input.route(
            &Event::PointerMoved { at: (150.0, 10.0) },
            false,
            &context(&places),
            &link,
        );
        assert!(drain(&messages)[0].contains("pane: 2, x: 50.0"));
    }

    #[test]
    fn the_pointer_leaving_the_panes_is_sent_once_and_side_buttons_wait_for_the_setting() {
        let (link, messages) = link();
        let mut input = Input::default();
        let places = [(1, place(0, 100))];
        input.route(
            &Event::PointerMoved { at: (10.0, 10.0) },
            false,
            &context(&places),
            &link,
        );
        input.route(
            &Event::PointerMoved { at: (300.0, 10.0) },
            false,
            &context(&places),
            &link,
        );
        input.route(&Event::PointerLeft, false, &context(&places), &link);
        let side = Event::PointerButton {
            button: Button::Other(BTN_SIDE),
            pressed: true,
            at: (10.0, 10.0),
            time_ms: 0,
        };
        input.route(&side, false, &context(&places), &link);
        let sent = drain(&messages);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1], "PointerLeft");
    }
}
