use std::process::Command;
use std::sync::mpsc::Sender;
use std::time::Duration;

use una::{Button, Chord, Event, Key, KeyEvent, Mods, ScrollSource, Waker};

use super::hypr::Hyprland;
use super::link::Inbox;
use crate::keys;
use crate::wire::{KEY_LEFTALT, KEY_LEFTCTRL, KEY_LEFTMETA, KEY_LEFTSHIFT};

/// The pause after each event, in milliseconds.
const STEP_MS: u64 = 30;

/// The pause before a capture, for the last frames to land.
const SETTLE_MS: u64 = 300;

/// The pixels of travel one wheel notch moves.
const NOTCH: f64 = 15.0;

/// One line of a script.
#[derive(Debug, PartialEq)]
enum Step {
    Wait(u64),

    /// Events played one after another, positions in window pixels.
    Play(Vec<Event>),
    Shot(String),
}

/// A script of input for the viewer to play.
pub struct Script(Vec<Step>);

/// Reads the script at `path`, or returns why it cannot be played.
pub fn load(path: &str) -> Result<Script, String> {
    let text = std::fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    let mut steps = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        steps.push(parse(line).map_err(|error| format!("{path}:{}: {error}", number + 1))?);
    }
    Ok(Script(steps))
}

impl Script {
    /// Plays the script on a thread of its own, and tells the viewer when it has finished.
    pub fn play(self, inbox: Sender<Inbox>, waker: Waker) {
        std::thread::spawn(move || {
            sleep(SETTLE_MS);
            for step in self.0 {
                match step {
                    Step::Wait(ms) => sleep(ms),
                    Step::Play(events) => {
                        for event in events {
                            if inbox.send(Inbox::Script(event)).is_err() {
                                return;
                            }
                            waker.wake();
                            sleep(STEP_MS);
                        }
                    }
                    Step::Shot(file) => {
                        sleep(SETTLE_MS);
                        shoot(&file);
                    }
                }
            }
            let _ = inbox.send(Inbox::ScriptDone);
            waker.wake();
        });
    }
}

fn sleep(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

// a capture of the window itself, unlike one of its output, shows it
// while the session is locked
fn shoot(file: &str) {
    let Some(id) = Hyprland::find().and_then(|hyprland| hyprland.stable_id()) else {
        eprintln!("decade: Hyprland does not list the window, so {file} was not taken");
        return;
    };
    match Command::new("grim").args(["-T", &id, file]).status() {
        Ok(status) if status.success() => {}
        Ok(status) => eprintln!("decade: grim failed for {file}: {status}"),
        Err(error) => eprintln!("decade: grim did not start: {error}"),
    }
}

fn parse(line: &str) -> Result<Step, String> {
    let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
    let rest = rest.trim();
    let numbers = || -> Result<Vec<f64>, String> {
        rest.split_whitespace()
            .map(|word| word.parse().map_err(|_| format!("{word} is not a number")))
            .collect()
    };
    let events = match command {
        "wait" => {
            let ms = rest.parse().map_err(|_| format!("{rest} is not a time"))?;
            return Ok(Step::Wait(ms));
        }
        "shot" if !rest.is_empty() => return Ok(Step::Shot(rest.to_string())),
        "key" => chord(rest)?,
        "type" => rest
            .chars()
            .map(typed)
            .collect::<Result<Vec<_>, _>>()?
            .concat(),
        "move" => {
            let [x, y] = numbers()?[..] else {
                return Err("move takes x and y".into());
            };
            vec![Event::PointerMoved { at: (x, y) }]
        }
        "click" | "right-click" => {
            let [x, y] = numbers()?[..] else {
                return Err(format!("{command} takes x and y"));
            };
            let button = if command == "click" {
                Button::Left
            } else {
                Button::Right
            };
            vec![
                Event::PointerMoved { at: (x, y) },
                press(button, true, (x, y)),
                press(button, false, (x, y)),
            ]
        }
        "drag" => {
            let [x1, y1, x2, y2] = numbers()?[..] else {
                return Err("drag takes x1 y1 x2 y2".into());
            };
            let mut events = vec![
                Event::PointerMoved { at: (x1, y1) },
                press(Button::Left, true, (x1, y1)),
            ];
            for step in 1..=8 {
                let t = step as f64 / 8.0;
                let at = (x1 + (x2 - x1) * t, y1 + (y2 - y1) * t);
                events.push(Event::PointerMoved { at });
            }
            events.push(press(Button::Left, false, (x2, y2)));
            events
        }
        "scroll" => {
            let [x, y, rows] = numbers()?[..] else {
                return Err("scroll takes x, y and the notches down".into());
            };
            vec![
                Event::PointerMoved { at: (x, y) },
                Event::Scroll {
                    at: (x, y),
                    rows,
                    columns: 0.0,
                    source: ScrollSource::Wheel,
                    steps: (0, (rows * 120.0).round() as i32),
                    distance: (0.0, rows * NOTCH),
                    stop: (false, false),
                    inverted: false,
                },
            ]
        }
        _ => return Err(format!("no command named {command}")),
    };
    Ok(Step::Play(events))
}

fn press(button: Button, pressed: bool, at: (f64, f64)) -> Event {
    Event::PointerButton {
        button,
        pressed,
        at,
        time_ms: 0,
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

/// The events of a chord such as `super+t`: its modifiers going down,
/// its key going down and up, and its modifiers going up.
fn chord(text: &str) -> Result<Vec<Event>, String> {
    let (modifiers, code) = keys::chord(text)?;
    let mods = Mods {
        ctrl: modifiers.contains(&KEY_LEFTCTRL),
        shift: modifiers.contains(&KEY_LEFTSHIFT),
        alt: modifiers.contains(&KEY_LEFTALT),
        logo: modifiers.contains(&KEY_LEFTMETA),
    };
    let name = text.rsplit('+').next().unwrap_or(text).to_lowercase();
    let name = match name.as_str() {
        "return" => "enter",
        "esc" => "escape",
        name => name,
    };
    let what = Chord::parse(name).map_or(Key::Other, |chord| chord.key);
    let mut events: Vec<Event> = (modifiers.iter())
        .map(|&modifier| key(Key::Other, modifier, Mods::default(), true))
        .collect();
    events.push(key(what, code, mods, true));
    events.push(key(what, code, mods, false));
    events.extend(
        (modifiers.iter().rev()).map(|&modifier| key(Key::Other, modifier, Mods::default(), false)),
    );
    Ok(events)
}

fn typed(character: char) -> Result<Vec<Event>, String> {
    let (code, shift) = keys::char_key(character).ok_or(format!("no key types {character:?}"))?;
    let what = match character {
        ' ' => Key::Space,
        _ => Key::Char(character.to_ascii_lowercase()),
    };
    let mods = Mods {
        shift,
        ..Mods::default()
    };
    if !shift {
        return Ok(vec![
            key(what, code, mods, true),
            key(what, code, mods, false),
        ]);
    }
    Ok(vec![
        key(Key::Other, KEY_LEFTSHIFT, Mods::default(), true),
        key(what, code, mods, true),
        key(what, code, mods, false),
        key(Key::Other, KEY_LEFTSHIFT, mods, false),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chord_presses_its_modifiers_around_its_key() {
        let Step::Play(events) = parse("key super+shift+t").unwrap() else {
            panic!("a key is played");
        };
        let codes: Vec<(u32, bool)> = (events.iter())
            .map(|event| match event {
                Event::Key(key) => (key.code, key.pressed),
                _ => panic!("only keys"),
            })
            .collect();
        assert_eq!(
            codes,
            [
                (125, true),
                (42, true),
                (20, true),
                (20, false),
                (42, false),
                (125, false)
            ]
        );
        let Event::Key(t) = &events[2] else {
            unreachable!()
        };
        assert_eq!(t.key, Key::Char('t'));
        assert!(t.mods.logo && t.mods.shift);
        let Step::Play(events) = parse("key Return").unwrap() else {
            panic!("a key is played");
        };
        assert!(matches!(&events[0], Event::Key(key) if key.key == Key::Enter && key.code == 28));
    }

    #[test]
    fn steps_parse_and_a_bad_line_says_why() {
        assert_eq!(parse("wait 250").unwrap(), Step::Wait(250));
        assert_eq!(parse("shot a.png").unwrap(), Step::Shot("a.png".into()));
        let Step::Play(events) = parse("type Hi").unwrap() else {
            panic!("typing is played");
        };
        assert_eq!(events.len(), 6);
        let Step::Play(events) = parse("drag 0 0 80 0").unwrap() else {
            panic!("a drag is played");
        };
        assert_eq!(events.len(), 11);
        assert!(parse("click 4").is_err());
        assert!(parse("fly 1 2").is_err());
        assert!(parse("shot").is_err());
    }
}
