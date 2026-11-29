use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::files;

const VERSION: u32 = 3;

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Whether the side mouse buttons reach clients.
    pub side_buttons: bool,

    /// Whether moving the pointer onto a pane gives it focus.
    pub follow_pointer: bool,

    /// The keys a second a held key repeats at, in place of the host's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat_rate: Option<u32>,

    /// The milliseconds a key is held before it repeats, in place of the
    /// host's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat_delay: Option<u32>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            side_buttons: false,
            follow_pointer: true,
            repeat_rate: None,
            repeat_delay: None,
        }
    }
}

pub fn path() -> Option<PathBuf> {
    let config = files::xdg_home("XDG_CONFIG_HOME", ".config")?;
    Some(config.join(files::DIR).join("config.toml"))
}

pub fn load(path: &Path) -> Result<Settings, String> {
    match files::read(path)? {
        Some(text) => parse(&text),
        None => Ok(Settings::default()),
    }
}

fn parse(text: &str) -> Result<Settings, String> {
    match files::version(text)? {
        // version 1 also held the chrome's font sizes and drag knobs,
        // which una owns now, and serde skips their keys
        1 | 2 | VERSION => toml::from_str(text).map_err(|error| error.to_string()),
        other => Err(format!("version {other} is not one decade reads")),
    }
}

pub fn save(path: &Path, settings: &Settings) -> io::Result<()> {
    files::write(path, &render(settings))
}

fn render(settings: &Settings) -> String {
    let body = toml::to_string(settings).expect("settings serialize to TOML");
    format!("version = {VERSION}\n{body}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_settings_read_back_the_same() {
        let settings = Settings {
            side_buttons: true,
            follow_pointer: false,
            repeat_rate: Some(40),
            repeat_delay: Some(250),
        };
        assert_eq!(parse(&render(&settings)), Ok(settings));
        assert!(render(&settings).starts_with("version = 3\n"));
    }

    #[test]
    fn unset_repeat_values_are_left_out_of_the_file() {
        let text = render(&Settings::default());
        assert!(!text.contains("repeat"));
        assert_eq!(parse(&text), Ok(Settings::default()));
    }

    #[test]
    fn a_version_two_file_reads_with_no_repeat_values() {
        let text = "version = 2\nside_buttons = true\nfollow_pointer = true\n";
        let settings = parse(text).unwrap();
        assert!(settings.side_buttons);
        assert_eq!((settings.repeat_rate, settings.repeat_delay), (None, None));
    }

    #[test]
    fn a_version_one_file_keeps_its_two_settings_and_drops_the_rest() {
        let text = "version = 1\nfont_size = 16.0\nbar_hold_ms = 120\nfollow_pointer = false\n";
        let settings = parse(text).unwrap();
        assert!(!settings.follow_pointer);
        assert!(!settings.side_buttons);
        assert!(!render(&settings).contains("font_size"));
    }

    #[test]
    fn a_file_of_an_unknown_version_or_with_none_is_refused() {
        assert!(parse("version = 4\n").is_err());
        assert!(parse("follow_pointer = true\n").is_err());
    }
}
