use std::cmp::Reverse;
use std::collections::HashMap;

use super::agents;

use crate::wire::{Agent, Consent, Group, Recording, ServerMessage, Tab, Workspace};

/// The `state` of an agent that is done. Needing attention is the one above it.
const DONE: u32 = 3;

/// The state the server sends for the chrome, as the newest messages left it.
#[derive(Default)]
pub struct Chrome {
    pub groups: Vec<Group>,
    pub workspaces: HashMap<u32, Workspace>,

    /// The workspaces in the picker's order.
    pub order: Vec<u32>,
    pub tabs: HashMap<u32, Tab>,

    /// The window title of each pane's client.
    pub titles: HashMap<u32, String>,
    pub agents: HashMap<u32, Aged<Vec<Agent>>>,

    /// The pane each workspace's agent points at, with the tag's note.
    pub points: HashMap<u32, Aged<(u32, String)>>,
    pub recordings: Aged<Vec<Recording>>,

    /// The pane an agent's input plays in, 0 for none, with its tag's label.
    pub driven: Aged<(u32, String)>,
    pub consent: Consent,
    pub follow_pointer: bool,
    pub side_buttons: bool,
    pub sidebar: bool,

    /// The workspace this viewer shows, 0 until `showing` arrives.
    pub showing: u32,
}

/// A value that came with ages, and the time it arrived.
#[derive(Default)]
pub struct Aged<T> {
    pub value: T,

    /// Milliseconds on una's clock when the value arrived. An age in it
    /// counts on from here.
    pub at_ms: u64,
}

impl<T> Aged<T> {
    fn new(value: T, at_ms: u64) -> Aged<T> {
        Aged { value, at_ms }
    }
}

impl Chrome {
    /// Takes in `message` when it carries chrome state, or hands it back.
    pub fn apply(&mut self, message: ServerMessage, now_ms: u64) -> Option<ServerMessage> {
        match message {
            ServerMessage::Groups { groups } => self.groups = groups,
            ServerMessage::Workspace(workspace) => {
                self.workspaces.insert(workspace.id, workspace);
            }
            ServerMessage::WorkspaceClosed { id } => {
                self.workspaces.remove(&id);
                self.tabs.retain(|_, tab| tab.workspace != id);
                self.agents.remove(&id);
                self.points.remove(&id);
            }
            ServerMessage::Order { ids } => self.order = ids,
            ServerMessage::Tab(tab) => {
                self.tabs.insert(tab.id, tab);
            }
            ServerMessage::TabClosed { id } => {
                self.tabs.remove(&id);
            }
            ServerMessage::Title { pane, title } => {
                self.titles.insert(pane, title);
            }
            ServerMessage::Agents { workspace, agents } => {
                self.agents.insert(workspace, Aged::new(agents, now_ms));
            }
            ServerMessage::Point {
                workspace,
                pane,
                age,
                note,
            } => {
                let at_ms = now_ms.saturating_sub(age.into());
                self.points
                    .insert(workspace, Aged::new((pane, note), at_ms));
            }
            ServerMessage::Recordings { recordings } => {
                self.recordings = Aged::new(recordings, now_ms);
            }
            ServerMessage::Driven { pane, age, label } => {
                let at_ms = now_ms.saturating_sub(age.into());
                self.driven = Aged::new((pane, label), at_ms);
            }
            ServerMessage::Consent(consent) => self.consent = consent,
            ServerMessage::Settings {
                follow_pointer,
                side_buttons,
            } => {
                self.follow_pointer = follow_pointer;
                self.side_buttons = side_buttons;
            }
            ServerMessage::Sidebar { open } => self.sidebar = open,
            ServerMessage::Showing { id } => self.showing = id,
            message => return Some(message),
        }
        None
    }

    /// The workspace this viewer shows.
    pub fn workspace(&self) -> Option<&Workspace> {
        self.workspaces.get(&self.showing)
    }

    /// The tab the shown workspace shows.
    pub fn tab(&self) -> Option<&Tab> {
        self.tabs.get(&self.workspace()?.tab)
    }

    /// The tab after the shown one in the top bar's order, or before it, wrapping round.
    pub fn tab_after(&self, forward: bool) -> Option<u32> {
        let workspace = self.workspace()?;
        let count = workspace.tabs.len();
        let at = workspace
            .tabs
            .iter()
            .position(|&tab| tab == workspace.tab)?;
        let step = if forward { 1 } else { count - 1 };
        Some(workspace.tabs[(at + step) % count])
    }

    /// The note of the tag an agent's point puts on `pane`, when it has one.
    pub fn point_note(&self, pane: u32) -> Option<&str> {
        (self.points.values())
            .map(|point| &point.value)
            .find(|(at, note)| *at == pane && !note.is_empty())
            .map(|(_, note)| note.as_str())
    }

    /// Whether an agent points at `pane`.
    pub fn pointed(&self, pane: u32) -> bool {
        pane != 0 && (self.points.values()).any(|point| point.value.0 == pane)
    }

    /// Whether a live agent in `pane` needs attention.
    pub fn needs_attention(&self, pane: u32) -> bool {
        (self.agents.values())
            .flat_map(|agents| &agents.value)
            .any(|agent| agent.pane == pane && agents::live_state(agent) == agents::ATTENTION)
    }

    /// The milliseconds an agent has recorded `pane` for at `now_ms`, while it does.
    pub fn recording(&self, pane: u32, now_ms: u64) -> Option<u64> {
        let since = now_ms.saturating_sub(self.recordings.at_ms);
        (self.recordings.value.iter())
            .find(|recording| recording.pane == pane)
            .map(|recording| u64::from(recording.age) + since)
    }

    /// The label of the tag on `pane` while an agent's input plays in it.
    pub fn driven_label(&self, pane: u32) -> Option<&str> {
        let (at, label) = &self.driven.value;
        (*at == pane && pane != 0).then_some(label.as_str())
    }

    /// The workspace's agents, the one its card shows first: live before
    /// dim, then the most urgent, then the one whose state changed last.
    pub fn agents_of(&self, workspace: u32) -> Vec<&Agent> {
        let mut agents: Vec<&Agent> = (self.agents.get(&workspace))
            .map_or(Vec::new(), |agents| agents.value.iter().collect());
        agents.sort_by_key(|agent| {
            Reverse((
                agent.dim == 0,
                agents::live_state(agent),
                Reverse(agent.age),
            ))
        });
        agents
    }

    /// The age of an agent of `workspace` at `now_ms`, from the age it came with.
    pub fn agent_age(&self, workspace: u32, age: u32, now_ms: u64) -> u64 {
        let since = (self.agents.get(&workspace)).map_or(0, |agents| agents.at_ms);
        u64::from(age) + now_ms.saturating_sub(since)
    }

    /// The state of the agent the workspace's card shows, when that agent is live.
    pub fn live_state(&self, workspace: u32) -> u32 {
        (self.agents_of(workspace).first()).map_or(0, |agent| agents::live_state(agent))
    }

    /// The workspaces in the sidebar's order: the ungrouped ones, then
    /// each group's in the groups' order. In each, awake before asleep,
    /// then the most urgent, then the picker's order.
    pub fn sidebar_order(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = (self.order.iter().copied())
            .filter(|id| self.workspaces.contains_key(id))
            .collect();
        ids.sort_by_key(|id| {
            let workspace = &self.workspaces[id];
            let section = (self.groups.iter())
                .position(|group| group.id == workspace.group)
                .map_or(0, |index| index + 1);
            (section, workspace.asleep, Reverse(self.live_state(*id)))
        });
        ids
    }

    /// The workspace after the shown one in the sidebar's order whose
    /// card shows an agent in `state`, wrapping round.
    pub fn next_in(&self, state: u32) -> Option<u32> {
        let ids = self.sidebar_order();
        let at = ids.iter().position(|&id| id == self.showing).unwrap_or(0);
        (1..=ids.len())
            .map(|step| ids[(at + step) % ids.len()])
            .find(|&id| id != self.showing && self.live_state(id) == state)
    }

    /// The text on a tab's pill in the top bar: the name the person gave
    /// it, or else the label of the pane tab its focused pane shows.
    pub fn tab_label(&self, tab: u32) -> String {
        let Some(tab) = self.tabs.get(&tab) else {
            return String::new();
        };
        if !tab.name.is_empty() {
            return tab.name.clone();
        }
        (tab.panes.iter())
            .find(|pane| pane.id == tab.focused)
            .and_then(|pane| pane.labels.get(pane.shown as usize))
            .cloned()
            .unwrap_or_default()
    }

    /// The most urgent live state of the agents in the panes of `tab`.
    pub fn tab_state(&self, tab: u32) -> u32 {
        let Some(tab) = self.tabs.get(&tab) else {
            return 0;
        };
        (self.agents.get(&tab.workspace).into_iter())
            .flat_map(|agents| &agents.value)
            .filter(|agent| tab.panes.iter().any(|pane| pane.id == agent.pane))
            .map(agents::live_state)
            .max()
            .unwrap_or(0)
    }

    /// The most urgent state of the workspace's agents, as `agents` numbers states.
    fn state(&self, workspace: u32) -> u32 {
        (self.agents.get(&workspace))
            .and_then(|agents| agents.value.iter().map(|agent| agent.state).max())
            .unwrap_or(0)
    }

    /// The other workspace whose agents most need the person: one that
    /// needs attention before one that is done, and the first in the
    /// picker's order of equals.
    pub fn next_needing(&self) -> Option<u32> {
        (self.order.iter().copied())
            .filter(|&id| id != self.showing && self.state(id) >= DONE)
            .max_by_key(|&id| (self.state(id), Reverse(self.position(id))))
    }

    fn position(&self, id: u32) -> usize {
        self.order
            .iter()
            .position(|&other| other == id)
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire;

    fn agent(state: u32) -> Agent {
        Agent {
            name: String::new(),
            pane: 0,
            state,
            dim: 0,
            age: 0,
            message: String::new(),
            model: String::new(),
            context_used: 0,
            context_limit: 0,
            tokens_in: 0,
            tokens_out: 0,
            subagents: Vec::new(),
        }
    }

    #[test]
    fn the_next_workspace_needing_the_person_prefers_attention_then_the_picker_order() {
        let mut chrome = Chrome {
            order: vec![1, 2, 3, 4],
            showing: 1,
            ..Chrome::default()
        };
        for (workspace, state) in [(1, 4), (2, 3), (3, 3), (4, 2)] {
            let agents = ServerMessage::Agents {
                workspace,
                agents: vec![agent(state)],
            };
            chrome.apply(agents, 0);
        }
        assert_eq!(chrome.next_needing(), Some(2));
        chrome.apply(
            ServerMessage::Agents {
                workspace: 4,
                agents: vec![agent(4)],
            },
            0,
        );
        assert_eq!(chrome.next_needing(), Some(4));
    }

    #[test]
    fn a_closed_workspace_takes_its_tabs_with_it() {
        let mut chrome = Chrome::default();
        let tab = Tab {
            id: 7,
            workspace: 2,
            seen: 0,
            name: String::new(),
            focused: 1,
            zoom: 0,
            float: crate::wire::Float::default(),
            nodes: vec![wire::Node::Pane(1)],
            panes: Vec::new(),
        };
        assert!(chrome.apply(ServerMessage::Tab(tab), 0).is_none());
        chrome.apply(ServerMessage::WorkspaceClosed { id: 2 }, 0);
        assert!(chrome.tabs.is_empty());
    }

    #[test]
    fn an_age_counts_on_from_when_its_message_arrived() {
        let mut chrome = Chrome::default();
        let driven = ServerMessage::Driven {
            pane: 3,
            age: 400,
            label: "input".to_string(),
        };
        chrome.apply(driven, 1000);
        assert_eq!(chrome.driven.at_ms, 600);
        assert!(chrome.apply(ServerMessage::CursorHidden, 0).is_some());
    }
}
