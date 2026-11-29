use std::path::{Path, PathBuf};

use una::Ui;

use super::input::Action;
use super::link::Link;
use super::popups::Renamed;
use super::state::Chrome;
use crate::chrome::apps;
use crate::chrome::menu::App;
use crate::wire::ViewerMessage;

const LAUNCH: &str = "Launch";
const NEW_WORKSPACE: &str = "New workspace";
const CHANGE_DIRECTORY: &str = "Change directory";

/// What the directory browser lists for a path typed into the palette.
#[derive(Clone, PartialEq, Debug)]
enum Found {
    /// The typed path, which is a directory.
    Open(PathBuf),

    /// A directory that completes the path's last component, and the
    /// path with it completed.
    Folder(String, String),
}

/// decade's commands and groups in una's palette.
pub struct Palette {
    /// The programs the Launch group starts.
    apps: Vec<App>,
    home: PathBuf,

    /// The path last browsed and what it listed.
    browsed: Option<(String, Vec<Found>)>,

    /// The workspace the Change directory group acts on, while the palette
    /// was opened for one other than the shown workspace.
    changing: Option<u32>,

    /// Whether an overlay was open in a build since `changing` was set.
    opened: bool,
}

impl Palette {
    pub fn new() -> Palette {
        Palette {
            apps: apps::installed(),
            home: PathBuf::from(std::env::var_os("HOME").unwrap_or_default()),
            browsed: None,
            changing: None,
            opened: false,
        }
    }

    /// Opens the palette at the directory browser for a new workspace.
    pub fn open_new_workspace(&mut self, ui: &mut Ui) {
        ui.open_palette_in(&[NEW_WORKSPACE], "~/");
    }

    /// Opens the palette at the directory browser for the directory of
    /// `workspace`.
    pub fn open_change_directory(&mut self, ui: &mut Ui, workspace: u32) {
        self.changing = Some(workspace);
        self.opened = false;
        ui.open_palette_in(&[CHANGE_DIRECTORY], "~/");
    }

    /// Declares the palette's groups and commands for this frame, sends
    /// the command of the one that ran, and returns the actions the viewer
    /// takes itself.
    pub fn declare(&mut self, ui: &mut Ui, chrome: &Chrome, link: &Link) -> Vec<Action> {
        let mut actions = Vec::new();
        let Some(workspace) = chrome.workspace() else {
            return actions;
        };
        let shown = workspace.id;
        ui.command_group(LAUNCH, |ui| {
            for (index, app) in self.apps.iter().enumerate() {
                if ui.command(&format!("decade.launch.{index}"), &app.name, None) {
                    link.send(ViewerMessage::Launch {
                        workspace: shown,
                        args: app.argv.clone(),
                    });
                }
            }
        });
        ui.command_group(NEW_WORKSPACE, |ui| {
            if let Some(cwd) = self.browse(ui, "decade.new_workspace.open") {
                link.send(ViewerMessage::NewWorkspace {
                    cwd: cwd.to_string_lossy().into_owned(),
                });
            }
        });
        let changing = self.changing.unwrap_or(shown);
        ui.command_group(CHANGE_DIRECTORY, |ui| {
            if let Some(cwd) = self.browse(ui, "decade.change_directory.open") {
                link.send(ViewerMessage::ChangeDirectory {
                    workspace: changing,
                    cwd: cwd.to_string_lossy().into_owned(),
                });
            }
        });
        if let Some(position) = (workspace.tabs.iter()).position(|&tab| tab == workspace.tab) {
            let title = format!("Close tab {}", position + 1);
            ui.command_group("Close tab", |ui| {
                if ui.command("decade.close_tab", &title, None) {
                    link.send(ViewerMessage::CloseTab { tab: workspace.tab });
                }
            });
        }
        if ui.command("decade.rename_workspace", "Rename workspace", None) {
            actions.push(Action::Rename(Renamed::Workspace(shown)));
        }
        if ui.command("decade.rename_tab", "Rename tab", None) {
            actions.push(Action::Rename(Renamed::Tab(workspace.tab)));
        }
        if ui.command("decade.settings", "Settings", None) {
            actions.push(Action::Settings);
        }
        let title = format!("Close {} and its panes", workspace.name);
        ui.command_group("Close workspace", |ui| {
            if ui.command("decade.close_workspace", &title, None) {
                link.send(ViewerMessage::CloseWorkspace { workspace: shown });
            }
        });

        // `overlay_open` reads the last build, so the palette counts as
        // open in the build where the command chosen in it runs
        if ui.overlay_open() {
            self.opened = true;
        } else if self.opened {
            self.opened = false;
            self.changing = None;
        }
        actions
    }

    /// Declares the rows of the directory browser for the path typed in
    /// the open group, and returns the directory whose Open row ran.
    fn browse(&mut self, ui: &mut Ui, open_id: &str) -> Option<PathBuf> {
        let typed = ui.palette_query()?;
        let query = if typed.is_empty() { "~/" } else { typed }.to_string();
        if self
            .browsed
            .as_ref()
            .is_none_or(|(browsed, _)| *browsed != query)
        {
            let found = browse(&query, &self.home);
            self.browsed = Some((query.clone(), found));
        }
        let found = self.browsed.as_ref().map_or(&[][..], |(_, found)| found);
        let mut opened = None;
        for row in found {
            match row {
                Found::Open(path) => {
                    if ui.command(open_id, &format!("Open {query}"), None) {
                        opened = Some(path.clone());
                    }
                }
                Found::Folder(name, completed) => ui.completion(name, completed),
            }
        }
        opened
    }
}

/// `path` with a leading `~` as `home`.
fn expand(path: &str, home: &Path) -> PathBuf {
    match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            home.join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(path),
    }
}

/// The rows for a path typed into the directory browser: an Open row when
/// the path is a directory, then the directories that complete its last
/// component.
fn browse(query: &str, home: &Path) -> Vec<Found> {
    let Some(slash) = query.rfind('/') else {
        return Vec::new();
    };
    let (parent, partial) = query.split_at(slash + 1);
    let mut rows = Vec::new();
    let target = expand(query, home);
    if target.is_dir() && partial != "." && partial != ".." {
        rows.push(Found::Open(target));
    }
    let Ok(entries) = std::fs::read_dir(expand(parent, home)) else {
        return rows;
    };
    let partial_lower = partial.to_lowercase();
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| partial.starts_with('.') || !name.starts_with('.'))
        .filter(|name| name.to_lowercase().starts_with(&partial_lower))
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    rows.extend(names.into_iter().map(|name| {
        let completed = format!("{parent}{name}/");
        Found::Folder(name, completed)
    }));
    rows
}

#[cfg(test)]
mod tests {
    use una::{Event, Key, KeyEvent, Mods};

    use super::super::frames::frame;
    use super::*;
    use crate::wire::{ServerMessage, Workspace};

    fn enter() -> Event {
        Event::Key(KeyEvent {
            key: Key::Enter,
            code: 28,
            text: None,
            mods: Mods::default(),
            pressed: true,
            repeat: false,
        })
    }

    /// The commands sent while the palette, opened by `open`, takes Enter.
    fn chosen(open: impl FnOnce(&mut Palette, &mut Ui)) -> Vec<String> {
        let mut chrome = Chrome::default();
        let workspace = Workspace {
            id: 4,
            name: "jack".to_string(),
            cwd: String::new(),
            branch: String::new(),
            group: 0,
            asleep: false,
            tab: 8,
            tabs: vec![8],
        };
        chrome.apply(ServerMessage::Workspace(workspace), 0);
        chrome.apply(ServerMessage::Showing { id: 4 }, 0);
        let mut palette = Palette {
            apps: vec![App {
                name: "Files".to_string(),
                argv: vec!["nautilus".to_string()],
            }],
            home: PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            browsed: None,
            changing: None,
            opened: false,
        };
        let (link, sent) = Link::pair();
        let mut ui = Ui::new();
        frame(&mut ui, 0, Vec::new(), |ui| {
            palette.declare(ui, &chrome, &link);
        });
        open(&mut palette, &mut ui);
        for (now_ms, events) in [(10, Vec::new()), (20, vec![enter()]), (30, Vec::new())] {
            frame(&mut ui, now_ms, events, |ui| {
                palette.declare(ui, &chrome, &link);
            });
        }
        sent.try_iter()
            .map(|message| format!("{message:?}"))
            .collect()
    }

    #[test]
    fn enter_in_the_launch_group_starts_the_program_in_the_shown_workspace() {
        let sent = chosen(|_, ui| ui.open_palette_in(&[LAUNCH], ""));
        assert_eq!(sent, ["Launch { workspace: 4, args: [\"nautilus\"] }"]);
    }

    #[test]
    fn enter_on_a_typed_directory_opens_a_workspace_there() {
        let sent = chosen(|_, ui| ui.open_palette_in(&[NEW_WORKSPACE], "~/src"));
        let cwd = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        assert_eq!(
            sent,
            [format!(
                "NewWorkspace {{ cwd: {:?} }}",
                cwd.to_string_lossy()
            )]
        );
    }

    #[test]
    fn the_change_directory_group_acts_on_the_workspace_it_was_opened_for() {
        let sent = chosen(|palette, ui| palette.open_change_directory(ui, 9));
        let cwd = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cwd = format!("{:?}", format!("{}/", cwd.to_string_lossy()));
        assert!(
            sent[0].starts_with("ChangeDirectory { workspace: 9"),
            "{sent:?}"
        );
        assert!(sent[0].contains(&cwd[1..cwd.len() - 2]), "{sent:?}");
    }

    #[test]
    fn the_browser_offers_to_open_a_directory_and_completes_its_last_component() {
        let crate_dir = env!("CARGO_MANIFEST_DIR");
        let home = Path::new(crate_dir);
        assert_eq!(
            browse("~/sr", home),
            [Found::Folder("src".to_string(), "~/src/".to_string())]
        );
        let found = browse("~/src", home);
        assert_eq!(found[0], Found::Open(home.join("src")));
        assert!(browse("~/src/", home).contains(&Found::Folder(
            "viewer".to_string(),
            "~/src/viewer/".to_string()
        )));
        assert!(browse("no slash", home).is_empty());
    }
}
