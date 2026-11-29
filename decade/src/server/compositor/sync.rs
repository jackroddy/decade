use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use decade_channel::{AgentState, SubagentState};
use decade_ui::Node;

use crate::server::agents::Agent;
use crate::server::workspace::{self, Tab, Workspace};
use crate::wire::{self, ServerMessage};

use super::State;

/// How often the server reads what panes run and sends what changed.
pub(super) const SYNC_EVERY: Duration = Duration::from_millis(250);

/// The state the viewers draw the chrome from, as the server last sent
/// it. Ages are kept as the moments they count from.
#[derive(Default)]
pub(super) struct Chrome {
    groups: Vec<wire::Group>,
    order: Vec<u32>,
    workspaces: BTreeMap<u32, wire::Workspace>,
    tabs: BTreeMap<u32, wire::Tab>,
    titles: BTreeMap<u32, String>,
    agents: BTreeMap<u32, Vec<(wire::Agent, Instant)>>,
    points: BTreeMap<u32, Option<Point>>,
    recordings: Vec<(u32, Instant)>,
    driven: Option<(u32, Instant, String)>,
    consent: wire::Consent,
    settings: (bool, bool),
    sidebar: bool,
}

#[derive(Clone, PartialEq)]
struct Point {
    pane: u32,
    since: Instant,
    note: String,
}

/// One message of the chrome state, named by what it describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Groups,
    Workspace(u32),
    WorkspaceClosed(u32),
    Order,
    Tab(u32),
    TabClosed(u32),
    Title(u32),
    Agents(u32),
    Point(u32),
    Recordings,
    Driven,
    Consent,
    Settings,
    Sidebar,
}

/// The id of workspace or group `id` on the viewer socket, where 0 means
/// none.
pub(super) fn wire_id(id: u32) -> u32 {
    id + 1
}

/// The workspace or group the socket's `id` names, or `None` for 0.
pub(super) fn server_id(id: u32) -> Option<u32> {
    id.checked_sub(1)
}

impl State {
    /// Send every viewer what changed in the chrome state since the last
    /// time.
    pub(super) fn sync_chrome(&mut self) {
        self.chrome_dirty = false;
        let chrome = self.chrome();
        let items = changes(&self.sent, &chrome);
        self.sent = chrome;
        let now = Instant::now();
        let ids: Vec<usize> = self.welcomed().collect();
        for id in ids {
            let Some(viewer) = self.viewers.get_mut(&id) else {
                continue;
            };
            let mut items = items.clone();
            for tab in std::mem::take(&mut viewer.resend) {
                if !items.contains(&Item::Tab(tab)) && self.sent.tabs.contains_key(&tab) {
                    items.push(Item::Tab(tab));
                }
            }
            for item in items {
                let message = message(&self.sent, item, now, &viewer.seen);
                if viewer.outbox.push_server_message(message).is_err() {
                    eprintln!("decade: a message to a viewer could not be encoded");
                }
            }
        }
        for workspace in &mut self.workspaces {
            let shown = (self.viewers.values())
                .any(|viewer| viewer.welcomed && viewer.workspace == workspace.id);
            if shown {
                workspace.router.agents.shown(now);
            }
        }
    }

    /// Read again each workspace's branch and what its panes run, end the
    /// points that have expired, and have the chrome state sent.
    pub(super) fn refresh_labels(&mut self) {
        let now = Instant::now();
        let home = workspace::home();
        for shown in &mut self.workspaces {
            shown.refresh_branch(now);
            if shown.asleep.is_none() {
                shown.refresh_running(now, &home);
            }
            shown.name_agents();
            shown.keep_point(now);
        }
        self.chrome_dirty = true;
    }

    /// Send viewer `id` the whole chrome state, in the order a new viewer
    /// takes it, ending with the workspace it shows.
    pub(super) fn send_chrome(&mut self, id: usize) {
        self.sync_chrome();
        let now = Instant::now();
        let Some(viewer) = self.viewers.get_mut(&id) else {
            return;
        };
        for item in whole(&self.sent) {
            let message = message(&self.sent, item, now, &viewer.seen);
            if viewer.outbox.push_server_message(message).is_err() {
                eprintln!("decade: a message to a viewer could not be encoded");
            }
        }
        let showing = wire_id(viewer.workspace);
        let _ = (viewer.outbox).push_server_message(ServerMessage::Showing { id: showing });
    }

    /// The chrome state as it is now.
    fn chrome(&self) -> Chrome {
        let mut chrome = Chrome {
            groups: (self.groups.iter())
                .map(|group| wire::Group {
                    id: wire_id(group.id),
                    name: group.name.clone(),
                    folded: group.folded,
                })
                .collect(),
            settings: (self.settings.follow_pointer, self.settings.side_buttons),
            sidebar: self.sidebar_open,
            ..Chrome::default()
        };
        for workspace in &self.workspaces {
            let id = wire_id(workspace.id);
            chrome.order.push(id);
            chrome.workspaces.insert(id, workspace_record(workspace));
            for tab in &workspace.tabs {
                chrome.tabs.insert(tab.id, tab_record(workspace, tab));
                for pane in &tab.layout.panes {
                    let title = (pane.content())
                        .and_then(|content| tab.clients[&content].title())
                        .unwrap_or_default();
                    chrome.titles.insert(tab.info(pane.id).id, title);
                }
            }
            let agents = (workspace.router.agents.list.iter())
                .map(|agent| {
                    let pane = (agent.pane.as_deref()).map_or(0, |name| pane_id(workspace, name));
                    agent_record(agent, pane)
                })
                .collect();
            chrome.agents.insert(id, agents);
            let point = (workspace.point.as_ref()).map(|point| Point {
                pane: pane_id(workspace, &point.pane),
                since: point.since,
                note: point.note.clone().unwrap_or_default(),
            });
            chrome.points.insert(id, point);
        }
        chrome.recordings = (self.recorded_panes())
            .map(|(workspace, tab, pane, started)| (self.pane_at(workspace, tab, pane), started))
            .collect();
        chrome.driven = (self.driven()).map(|(workspace, tab, pane, started, label)| {
            (
                self.pane_at(workspace, tab, pane),
                started,
                label.to_string(),
            )
        });
        if let Some((workspace, pane, consent)) = self.consent() {
            let pane = (self.workspace_index(workspace))
                .map_or(0, |index| pane_id(&self.workspaces[index], pane));
            chrome.consent = wire::Consent { pane, ..consent };
        }
        chrome
    }

    /// The socket id of pane `pane` of tab `tab` of workspace `workspace`,
    /// or 0 when it has gone.
    fn pane_at(&self, workspace: u32, tab: usize, pane: usize) -> u32 {
        (self.workspace_index(workspace))
            .and_then(|index| self.workspaces[index].tabs.get(tab))
            .and_then(|tab| tab.info.get(&pane))
            .map_or(0, |info| info.id)
    }

    /// The workspace, tab and pane indexes of the pane with socket id `id`.
    pub(super) fn find_pane(&self, id: u32) -> Option<(usize, usize, usize)> {
        (self.workspaces.iter().enumerate()).find_map(|(index, workspace)| {
            (workspace.tabs.iter().enumerate()).find_map(|(tab, entry)| {
                let (&pane, _) = entry.info.iter().find(|(_, info)| info.id == id)?;
                Some((index, tab, pane))
            })
        })
    }

    /// The workspace and tab indexes of the tab with socket id `id`.
    pub(super) fn find_tab(&self, id: u32) -> Option<(usize, usize)> {
        (self.workspaces.iter().enumerate()).find_map(|(index, workspace)| {
            let tab = workspace.tabs.iter().position(|tab| tab.id == id)?;
            Some((index, tab))
        })
    }
}

/// The socket id of the pane `name` names in `workspace`, or 0 for none.
fn pane_id(workspace: &Workspace, name: &str) -> u32 {
    (workspace.by_name(name))
        .and_then(|(tab, pane)| workspace.tabs[tab].info.get(&pane))
        .map_or(0, |info| info.id)
}

fn workspace_record(workspace: &Workspace) -> wire::Workspace {
    wire::Workspace {
        id: wire_id(workspace.id),
        name: workspace.name.clone(),
        cwd: workspace.cwd.display().to_string(),
        branch: workspace.branch.clone().unwrap_or_default(),
        group: workspace.group.map_or(0, wire_id),
        asleep: workspace.asleep.is_some(),
        tab: workspace.tabs[workspace.active_tab].id,
        tabs: workspace.tabs.iter().map(|tab| tab.id).collect(),
    }
}

fn tab_record(workspace: &Workspace, tab: &Tab) -> wire::Tab {
    let layout = &tab.layout;
    let id = |pane: usize| tab.info.get(&pane).map_or(0, |info| info.id);
    let mut nodes = Vec::new();
    preorder(layout.root(), &id, &mut nodes);
    let panes = (layout.panes.iter())
        .map(|pane| {
            let info = tab.info(pane.id);
            let flags = [
                (info.pinned, wire::PINNED),
                (workspace.is_scratch(pane), wire::SCRATCH),
                (info.captures, wire::CAPTURES),
                (info.input, wire::INPUT),
                (
                    workspace.asleep.is_none() && tab.restartable(pane.id),
                    wire::RESTARTABLE,
                ),
            ];
            let waiting = (info.pinned && info.cwd.is_none() && pane.tabs.is_empty())
                .then(|| info.app_id.clone())
                .flatten();
            wire::TabPane {
                id: info.id,
                name: pane.name.clone(),
                flags: (flags.iter()).fold(0, |all, &(on, flag)| if on { all | flag } else { all }),
                waiting: waiting.unwrap_or_default(),
                shown: pane.shown as u32,
                labels: pane.tabs.iter().map(|tab| tab.label.clone()).collect(),
            }
        })
        .collect();
    wire::Tab {
        id: tab.id,
        workspace: wire_id(workspace.id),
        seen: 0,
        name: tab.name.clone().unwrap_or_default(),
        focused: id(layout.focused),
        zoom: layout.zoom.map_or(0, id),
        nodes,
        panes,
    }
}

fn preorder(node: &Node, id: &impl Fn(usize) -> u32, nodes: &mut Vec<wire::Node>) {
    match node {
        Node::Leaf(pane) => nodes.push(wire::Node::Pane(id(*pane))),
        Node::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let axis = match axis {
                decade_ui::Axis::Horizontal => wire::Axis::Horizontal,
                decade_ui::Axis::Vertical => wire::Axis::Vertical,
            };
            nodes.push(wire::Node::Split {
                axis,
                ratio: *ratio,
            });
            preorder(first, id, nodes);
            preorder(second, id, nodes);
        }
    }
}

/// The agent as `agents` carries it with its age left at 0, and the
/// moment its age counts from.
fn agent_record(agent: &Agent, pane: u32) -> (wire::Agent, Instant) {
    let dim = match (agent.connected, agent.pane.is_some()) {
        (_, false) => 2,
        (false, true) => 1,
        (true, true) => 0,
    };
    let since = if dim > 0 {
        agent.last_seen
    } else {
        agent.since
    };
    let report = &agent.report;
    let state = match report.shown_state() {
        None => 0,
        Some(AgentState::Idle) => 1,
        Some(AgentState::Working) => 2,
        Some(AgentState::Done) => 3,
        Some(AgentState::Attention) => 4,
    };
    let subagents = (report.subagents.iter())
        .map(|subagent| wire::Subagent {
            name: subagent.name.clone(),
            activity: subagent.activity.clone().unwrap_or_default(),
            state: match subagent.state {
                SubagentState::Working => 1,
                SubagentState::Done => 2,
                SubagentState::Failed => 3,
            },
        })
        .collect();
    let record = wire::Agent {
        name: agent.name.clone(),
        pane,
        state,
        dim,
        age: 0,
        message: report.message().unwrap_or_default().to_string(),
        model: report.model.clone().unwrap_or_default(),
        context_used: report.context.map_or(0, |context| context.used),
        context_limit: report.context.map_or(0, |context| context.limit),
        tokens_in: report.tokens.map_or(0, |tokens| tokens.input),
        tokens_out: report.tokens.map_or(0, |tokens| tokens.output),
        subagents,
    };
    (record, since)
}

/// Every message of `chrome`, in the order a new viewer takes them.
fn whole(chrome: &Chrome) -> Vec<Item> {
    let mut items = vec![Item::Groups];
    items.extend(chrome.workspaces.keys().map(|&id| Item::Workspace(id)));
    items.push(Item::Order);
    items.extend(chrome.tabs.keys().map(|&id| Item::Tab(id)));
    items.extend(
        (chrome.titles.iter())
            .filter(|(_, title)| !title.is_empty())
            .map(|(&id, _)| Item::Title(id)),
    );
    items.extend(
        (chrome.agents.iter())
            .filter(|(_, agents)| !agents.is_empty())
            .map(|(&id, _)| Item::Agents(id)),
    );
    items.extend(
        (chrome.points.iter())
            .filter(|(_, point)| point.is_some())
            .map(|(&id, _)| Item::Point(id)),
    );
    items.extend([
        Item::Recordings,
        Item::Driven,
        Item::Consent,
        Item::Settings,
        Item::Sidebar,
    ]);
    items
}

/// The messages that turn `old` into `new`, in the order a new viewer
/// would take them, with closed tabs and workspaces after their kind.
fn changes(old: &Chrome, new: &Chrome) -> Vec<Item> {
    let mut items = Vec::new();
    if old.groups != new.groups {
        items.push(Item::Groups);
    }
    changed(
        &old.workspaces,
        &new.workspaces,
        Item::Workspace,
        &mut items,
    );
    closed(
        &old.workspaces,
        &new.workspaces,
        Item::WorkspaceClosed,
        &mut items,
    );
    if old.order != new.order {
        items.push(Item::Order);
    }
    changed(&old.tabs, &new.tabs, Item::Tab, &mut items);
    closed(&old.tabs, &new.tabs, Item::TabClosed, &mut items);
    for (&id, title) in &new.titles {
        let before = old.titles.get(&id);
        if before.map_or(!title.is_empty(), |before| before != title) {
            items.push(Item::Title(id));
        }
    }
    for (&id, agents) in &new.agents {
        let before = old.agents.get(&id);
        if before.map_or(!agents.is_empty(), |before| before != agents) {
            items.push(Item::Agents(id));
        }
    }
    for (&id, point) in &new.points {
        let before = old.points.get(&id);
        if before.map_or(point.is_some(), |before| before != point) {
            items.push(Item::Point(id));
        }
    }
    if old.recordings != new.recordings {
        items.push(Item::Recordings);
    }
    if old.driven != new.driven {
        items.push(Item::Driven);
    }
    if old.consent != new.consent {
        items.push(Item::Consent);
    }
    if old.settings != new.settings {
        items.push(Item::Settings);
    }
    if old.sidebar != new.sidebar {
        items.push(Item::Sidebar);
    }
    items
}

fn changed<T: PartialEq>(
    old: &BTreeMap<u32, T>,
    new: &BTreeMap<u32, T>,
    item: fn(u32) -> Item,
    items: &mut Vec<Item>,
) {
    for (&id, value) in new {
        if old.get(&id) != Some(value) {
            items.push(item(id));
        }
    }
}

fn closed<T>(
    old: &BTreeMap<u32, T>,
    new: &BTreeMap<u32, T>,
    item: fn(u32) -> Item,
    items: &mut Vec<Item>,
) {
    for &id in old.keys() {
        if !new.contains_key(&id) {
            items.push(item(id));
        }
    }
}

/// Milliseconds from `since` to `now`.
fn age(since: Instant, now: Instant) -> u32 {
    now.saturating_duration_since(since)
        .as_millis()
        .min(u32::MAX as u128) as u32
}

/// The message `item` of `chrome` at `now`, for a viewer whose newest
/// handled `layout` serial for each tab is in `seen`.
fn message(chrome: &Chrome, item: Item, now: Instant, seen: &HashMap<u32, u32>) -> ServerMessage {
    match item {
        Item::Groups => ServerMessage::Groups {
            groups: chrome.groups.clone(),
        },
        Item::Workspace(id) => ServerMessage::Workspace(chrome.workspaces[&id].clone()),
        Item::WorkspaceClosed(id) => ServerMessage::WorkspaceClosed { id },
        Item::Order => ServerMessage::Order {
            ids: chrome.order.clone(),
        },
        Item::Tab(id) => ServerMessage::Tab(wire::Tab {
            seen: seen.get(&id).copied().unwrap_or(0),
            ..chrome.tabs[&id].clone()
        }),
        Item::TabClosed(id) => ServerMessage::TabClosed { id },
        Item::Title(pane) => ServerMessage::Title {
            pane,
            title: chrome.titles[&pane].clone(),
        },
        Item::Agents(workspace) => ServerMessage::Agents {
            workspace,
            agents: (chrome.agents[&workspace].iter())
                .map(|(agent, since)| wire::Agent {
                    age: age(*since, now),
                    ..agent.clone()
                })
                .collect(),
        },
        Item::Point(workspace) => match &chrome.points[&workspace] {
            Some(point) => ServerMessage::Point {
                workspace,
                pane: point.pane,
                age: age(point.since, now),
                note: point.note.clone(),
            },
            None => ServerMessage::Point {
                workspace,
                pane: 0,
                age: 0,
                note: String::new(),
            },
        },
        Item::Recordings => ServerMessage::Recordings {
            recordings: (chrome.recordings.iter())
                .map(|&(pane, since)| wire::Recording {
                    pane,
                    age: age(since, now),
                })
                .collect(),
        },
        Item::Driven => match &chrome.driven {
            Some((pane, since, label)) => ServerMessage::Driven {
                pane: *pane,
                age: age(*since, now),
                label: label.clone(),
            },
            None => ServerMessage::Driven {
                pane: 0,
                age: 0,
                label: String::new(),
            },
        },
        Item::Consent => ServerMessage::Consent(chrome.consent.clone()),
        Item::Settings => ServerMessage::Settings {
            follow_pointer: chrome.settings.0,
            side_buttons: chrome.settings.1,
        },
        Item::Sidebar => ServerMessage::Sidebar {
            open: chrome.sidebar,
        },
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::server::workspace::tests::AREA;

    fn workspace() -> Workspace {
        let mut workspace = Workspace::new(4, PathBuf::from("/srv/decade"), AREA);
        workspace.add_pane(0, 0, "code", None);
        workspace
    }

    #[test]
    fn a_tab_lists_its_tree_in_preorder_with_each_panes_socket_id_and_flags() {
        let mut workspace = workspace();
        workspace.toggle_scratch("code");
        let tab = &workspace.tabs[0];
        let terminal = tab.info(0).id;
        let code = tab.info(1).id;
        let record = tab_record(&workspace, tab);
        assert_eq!(record.id, tab.id);
        assert_eq!(record.workspace, 5);
        assert_eq!(record.focused, code);
        assert_eq!(record.zoom, 0);
        assert!(matches!(
            record.nodes[..],
            [
                wire::Node::Split { .. },
                wire::Node::Pane(first),
                wire::Node::Pane(second),
            ] if (first, second) == (terminal, code)
        ));
        let names: Vec<_> = (record.panes.iter())
            .map(|pane| (pane.id, pane.name.as_str(), pane.flags))
            .collect();
        assert_eq!(
            names,
            [(terminal, "terminal", 0), (code, "code", wire::SCRATCH)]
        );
    }

    #[test]
    fn a_workspace_names_its_shown_tab_and_its_group_by_socket_id() {
        let mut workspace = workspace();
        workspace.group = Some(0);
        let record = workspace_record(&workspace);
        assert_eq!((record.id, record.group), (5, 1));
        assert_eq!(record.tab, workspace.tabs[0].id);
        assert_eq!(record.tabs, [workspace.tabs[0].id]);
        assert_eq!(record.cwd, "/srv/decade");
    }

    fn chrome(workspace: &Workspace) -> Chrome {
        let mut chrome = Chrome::default();
        let id = wire_id(workspace.id);
        chrome.order.push(id);
        chrome.workspaces.insert(id, workspace_record(workspace));
        for tab in &workspace.tabs {
            chrome.tabs.insert(tab.id, tab_record(workspace, tab));
            for pane in &tab.layout.panes {
                chrome.titles.insert(tab.info(pane.id).id, String::new());
            }
        }
        chrome.agents.insert(id, Vec::new());
        chrome.points.insert(id, None);
        chrome
    }

    #[test]
    fn a_new_viewer_gets_every_record_in_order_and_no_empty_title_agents_or_point() {
        let workspace = workspace();
        let chrome = chrome(&workspace);
        let tab = workspace.tabs[0].id;
        assert_eq!(
            whole(&chrome),
            [
                Item::Groups,
                Item::Workspace(5),
                Item::Order,
                Item::Tab(tab),
                Item::Recordings,
                Item::Driven,
                Item::Consent,
                Item::Settings,
                Item::Sidebar,
            ]
        );
    }

    #[test]
    fn only_what_changed_is_sent_and_a_gone_tab_or_workspace_is_closed() {
        let mut workspace = workspace();
        let before = chrome(&workspace);
        assert_eq!(changes(&before, &before), []);

        let old_tab = workspace.tabs[0].id;
        let (index, _) = workspace.add_tab(AREA);
        let new_tab = workspace.tabs[index].id;
        workspace.tabs.remove(0);
        workspace.active_tab = 0;
        let mut after = chrome(&workspace);
        let pane = workspace.tabs[0].info(0).id;
        after.titles.insert(pane, "zsh".to_string());
        assert_eq!(
            changes(&before, &after),
            [
                Item::Workspace(5),
                Item::Tab(new_tab),
                Item::TabClosed(old_tab),
                Item::Title(pane),
            ]
        );
        assert_eq!(
            changes(&after, &Chrome::default())[..2],
            [Item::WorkspaceClosed(5), Item::Order]
        );
    }

    #[test]
    fn a_point_that_ends_is_sent_as_pane_zero() {
        let workspace = workspace();
        let mut pointed = chrome(&workspace);
        let since = Instant::now();
        let point = Point {
            pane: 9,
            since,
            note: "here".to_string(),
        };
        pointed.points.insert(5, Some(point));
        let ended = chrome(&workspace);
        assert_eq!(changes(&pointed, &ended), [Item::Point(5)]);
        let message = message(&ended, Item::Point(5), since, &HashMap::new());
        assert!(matches!(
            message,
            ServerMessage::Point { workspace: 5, pane: 0, age: 0, ref note } if note.is_empty()
        ));
        let message = message_at(&pointed, since + Duration::from_millis(1500));
        assert!(matches!(
            message,
            ServerMessage::Point {
                pane: 9,
                age: 1500,
                ..
            }
        ));
    }

    fn message_at(chrome: &Chrome, now: Instant) -> ServerMessage {
        message(chrome, Item::Point(5), now, &HashMap::new())
    }

    #[test]
    fn a_tab_carries_the_newest_layout_serial_the_viewer_sent_for_it() {
        let workspace = workspace();
        let chrome = chrome(&workspace);
        let tab = workspace.tabs[0].id;
        let seen = HashMap::from([(tab, 12)]);
        let ServerMessage::Tab(sent) = message(&chrome, Item::Tab(tab), Instant::now(), &seen)
        else {
            panic!("expected a tab");
        };
        assert_eq!(sent.seen, 12);
        let ServerMessage::Tab(sent) =
            message(&chrome, Item::Tab(tab), Instant::now(), &HashMap::new())
        else {
            panic!("expected a tab");
        };
        assert_eq!(sent.seen, 0);
    }
}
