use una::{Button, Chord, Direction, Event, KeyEvent, Point, Ui};

use super::link::Link;
use super::panes::Place;
use super::popups::{Renamed, Target};
use crate::wire::{self, BTN_LEFT, BTN_RIGHT, Scroll, ViewerMessage};

const BTN_MIDDLE: u32 = 0x112;
const BTN_SIDE: u32 = 0x113;
const BTN_BACK: u32 = 0x116;

/// The pixels of travel una counts as one wheel notch.
const NOTCH: f64 = 15.0;

/// What one of decade's chords does.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Focus(Direction),
    Move(Direction),
    Resize(Direction),
    Zoom,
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
const COMMANDS: [(&str, &str, &str, Action); 27] = [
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

/// The action whose default chord is `chord`.
fn action_for(chord: Chord) -> Option<Action> {
    COMMANDS
        .iter()
        .find(|(.., text, _)| Chord::parse(text) == Some(chord))
        .map(|&(.., action)| action)
}

/// The routing of keys and the pointer to the panes' clients.
#[derive(Default)]
pub struct Input {
    /// Whether keys go to the focused pane's client, as the last build left it.
    pub to_client: bool,

    /// The keys forwarded as pressed and not yet released.
    forwarded: Vec<u32>,

    /// The keys of chords decade took, held back until their release.
    held_back: Vec<u32>,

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
}

impl Input {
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
            Event::Key(key) => Routed {
                action: self.key(key, injected, context.time, link),
                entered: None,
            },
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
            &Event::Scroll { at, rows, columns } => {
                self.scroll(at, rows, columns, context, link);
                Routed::default()
            }
            Event::PointerLeft => {
                if self.grab.is_none() {
                    self.leave(link);
                }
                Routed::default()
            }
            Event::Focus(true) => {
                link.send(ViewerMessage::Keys {
                    locked: 0,
                    keycodes: Vec::new(),
                });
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

    fn key(&mut self, key: &KeyEvent, injected: bool, time: u32, link: &Link) -> Option<Action> {
        // the server makes its own repeats
        if key.repeat {
            return None;
        }
        let code = key.code;
        if key.pressed {
            let chord = Chord {
                mods: key.mods,
                key: key.key,
            };
            if let Some(action) = action_for(chord) {
                self.held_back.push(code);
                return injected.then_some(action);
            }
            if !self.to_client {
                return None;
            }
            self.forwarded.push(code);
        } else if let Some(at) = self.held_back.iter().position(|&held| held == code) {
            self.held_back.remove(at);
            return None;
        } else {
            let at = self.forwarded.iter().position(|&held| held == code)?;
            self.forwarded.remove(at);
        }
        link.send(ViewerMessage::Key {
            time,
            keycode: code,
            pressed: key.pressed,
        });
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

    // una gives scroll in notches only, so every scroll goes as a wheel
    // with no stop and no direction
    fn scroll(&mut self, at: (f64, f64), rows: f64, columns: f64, context: &Context, link: &Link) {
        let Some((pane, _)) = Input::under(at, context.places) else {
            return;
        };
        let zoom = (context.places.iter())
            .find(|(id, _)| *id == pane)
            .map_or(1.0, |(_, place)| place.zoom);
        for (axis, notches) in [(0, rows), (1, columns)] {
            if notches == 0.0 {
                continue;
            }
            link.send(ViewerMessage::Scroll(Scroll {
                time: context.time,
                pane,
                source: 0,
                axis,
                amount: notches * NOTCH / zoom,
                steps: (notches * 120.0).round() as i32,
                stop: false,
                inverted: false,
            }));
        }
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
    fn a_chord_decade_takes_is_held_back_press_and_release_and_other_keys_pass() {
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
            false,
            &context(&places),
            &link,
        );
        let routed = input.route(
            &key(t, 20, super_held, true),
            false,
            &context(&places),
            &link,
        );
        assert_eq!(routed.action, None);
        input.route(
            &key(t, 20, super_held, false),
            false,
            &context(&places),
            &link,
        );
        let sent = drain(&messages);
        assert_eq!(sent.len(), 1);
        assert!(sent[0].contains("keycode: 125, pressed: true"));
        let routed = input.route(
            &key(t, 20, super_held, true),
            true,
            &context(&places),
            &link,
        );
        assert_eq!(routed.action, Some(Action::NewTab));
        input.route(
            &key(t, 20, Mods::default(), true),
            false,
            &context(&places),
            &link,
        );
        assert!(drain(&messages)[0].contains("keycode: 20, pressed: true"));
    }

    #[test]
    fn keys_go_nowhere_while_una_has_focus_but_a_forwarded_press_still_gets_its_release() {
        let (link, messages) = link();
        let mut input = Input {
            to_client: true,
            ..Input::default()
        };
        let places = [];
        let a = Key::Char('a');
        input.route(
            &key(a, 30, Mods::default(), true),
            false,
            &context(&places),
            &link,
        );
        input.to_client = false;
        input.route(
            &key(Key::Char('b'), 48, Mods::default(), true),
            false,
            &context(&places),
            &link,
        );
        input.route(
            &key(a, 30, Mods::default(), false),
            false,
            &context(&places),
            &link,
        );
        let sent = drain(&messages);
        assert_eq!(sent.len(), 2);
        assert!(sent[1].contains("keycode: 30, pressed: false"));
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
