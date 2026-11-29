use std::env;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::Sender;

use una::Waker;

use super::link::Inbox;

const RECOUNT: [&str; 7] = [
    "openwindow",
    "closewindow",
    "movewindow",
    "movewindowv2",
    "workspace",
    "workspacev2",
    "changefloatingmode",
];

pub struct Hyprland {
    dir: PathBuf,
}

impl Hyprland {
    /// The Hyprland the viewer runs in, under its runtime directory or,
    /// for a viewer given a private one for a test, under the user's.
    pub fn find() -> Option<Hyprland> {
        let signature = env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
        let user = PathBuf::from(format!("/run/user/{}", rustix::process::getuid().as_raw()));
        let runtimes = env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .into_iter();
        (runtimes.chain([user]))
            .map(|runtime| runtime.join("hypr").join(&signature))
            .find(|dir| dir.join(".socket2.sock").exists())
            .map(|dir| Hyprland { dir })
    }

    fn alone(&self) -> Option<bool> {
        alone_in(&self.ask("j/clients")?, std::process::id())
    }

    /// The identifier of the viewer's window among Hyprland's foreign
    /// toplevels, which `grim -T` captures.
    pub fn stable_id(&self) -> Option<String> {
        let clients: Vec<serde_json::Value> = serde_json::from_str(&self.ask("j/clients")?).ok()?;
        let ours = (clients.iter())
            .find(|client| client["pid"].as_u64() == Some(std::process::id() as u64))?;
        Some(ours["stableId"].as_str()?.to_string())
    }

    fn ask(&self, request: &str) -> Option<String> {
        let mut stream = UnixStream::connect(self.dir.join(".socket.sock")).ok()?;
        stream.write_all(request.as_bytes()).ok()?;
        let mut reply = String::new();
        stream.read_to_string(&mut reply).ok()?;
        Some(reply)
    }
}

/// Tells the viewer whether its window is alone on its Hyprland
/// workspace whenever that may have changed, from a thread of its own.
/// Away from Hyprland it does nothing.
pub fn watch(inbox: Sender<Inbox>, waker: Waker) {
    let Some(hyprland) = Hyprland::find() else {
        return;
    };
    let events = match UnixStream::connect(hyprland.dir.join(".socket2.sock")) {
        Ok(events) => events,
        Err(error) => {
            eprintln!("decade: Hyprland's event socket did not open: {error}");
            return;
        }
    };
    std::thread::spawn(move || {
        for line in BufReader::new(events).lines() {
            let Ok(line) = line else {
                return;
            };
            if !wants_recount(&line) {
                continue;
            }
            if let Some(alone) = hyprland.alone() {
                if inbox.send(Inbox::Alone(alone)).is_err() {
                    return;
                }
                waker.wake();
            }
        }
    });
}

fn wants_recount(line: &str) -> bool {
    line.split_once(">>")
        .is_some_and(|(event, _)| RECOUNT.contains(&event))
}

fn alone_in(clients: &str, pid: u32) -> Option<bool> {
    let clients: Vec<serde_json::Value> = serde_json::from_str(clients).ok()?;
    let workspace = |client: &serde_json::Value| client["workspace"]["id"].as_i64();
    let mapped = |client: &&serde_json::Value| client["mapped"].as_bool() == Some(true);
    let ours = clients
        .iter()
        .filter(mapped)
        .find(|client| client["pid"].as_u64() == Some(pid as u64))?;
    let here = workspace(ours)?;
    let count = clients
        .iter()
        .filter(mapped)
        .filter(|client| workspace(client) == Some(here))
        .count();
    Some(count == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENTS: &str = r#"[
        {"pid": 10, "mapped": true, "workspace": {"id": 1}},
        {"pid": 20, "mapped": true, "workspace": {"id": 2}},
        {"pid": 30, "mapped": true, "workspace": {"id": 2}},
        {"pid": 40, "mapped": true, "workspace": {"id": -98}}
    ]"#;

    #[test]
    fn decade_is_alone_when_no_other_window_shares_its_workspace() {
        assert_eq!(alone_in(CLIENTS, 10), Some(true));
        assert_eq!(alone_in(CLIENTS, 20), Some(false));
        assert_eq!(alone_in(CLIENTS, 99), None);
    }

    #[test]
    fn only_window_and_workspace_events_trigger_a_recount() {
        assert!(wants_recount("openwindow>>abc,2,foot,foot"));
        assert!(wants_recount("workspacev2>>3,3"));
        assert!(!wants_recount("activewindow>>foot,title"));
    }
}
