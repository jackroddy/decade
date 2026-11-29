use std::collections::HashMap;
use std::path::PathBuf;

use decade_ui::{Axis, Node};

use crate::wire::{self, Layout, ViewerMessage};

use super::State;
use super::sync::server_id;

impl State {
    /// Apply a command from viewer `viewer`. A command that names
    /// something gone does nothing.
    pub(super) fn command(&mut self, viewer: usize, message: ViewerMessage) {
        match message {
            ViewerMessage::Layout(layout) => self.apply_layout(viewer, layout),
            ViewerMessage::ClosePane { pane } => {
                if let Some((workspace, tab, id)) = self.find_pane(pane) {
                    self.close_pane(workspace, tab, id);
                }
            }
            ViewerMessage::NewPane { pane } => {
                if let Some((workspace, tab, id)) = self.find_pane(pane) {
                    self.new_terminal_pane(workspace, tab, id);
                }
            }
            ViewerMessage::NewPaneTab { pane } => {
                if let Some((workspace, tab, id)) = self.find_pane(pane) {
                    self.new_pane_tab(workspace, tab, id);
                }
            }
            ViewerMessage::Restart { pane } => {
                if let Some((workspace, tab, id)) = self.find_pane(pane) {
                    self.restart_pane(workspace, tab, id);
                }
            }
            ViewerMessage::SetFlag { pane, flag, on } => {
                if let Some((workspace, tab, id)) = self.find_pane(pane) {
                    self.set_flag(workspace, tab, id, flag, on);
                }
            }
            ViewerMessage::RenamePane { pane, name } => {
                if let Some((workspace, tab, id)) = self.find_pane(pane)
                    && self.workspaces[workspace]
                        .rename_pane(tab, id, &name)
                        .is_ok()
                {
                    self.schedule_save();
                }
            }
            ViewerMessage::Launch { workspace, args } => {
                if let Some(index) = self.workspace_of(workspace) {
                    self.launch(index, &args);
                }
            }
            ViewerMessage::NewTab { workspace } => {
                if let Some(index) = self.workspace_of(workspace) {
                    self.new_tab(index);
                }
            }
            ViewerMessage::ShowTab { tab } => {
                if let Some((workspace, tab)) = self.find_tab(tab) {
                    self.show_tab(workspace, tab);
                }
            }
            ViewerMessage::RenameTab { tab, name } => self.rename_tab(tab, &name),
            ViewerMessage::CloseTab { tab } => {
                if let Some((workspace, tab)) = self.find_tab(tab) {
                    self.close_tab(self.workspaces[workspace].id, tab);
                }
            }
            ViewerMessage::ShowWorkspace { workspace } => {
                if let Some(id) = server_id(workspace) {
                    self.show(viewer, id);
                }
            }
            ViewerMessage::NewWorkspace { cwd } => {
                let id = self.add_workspace(PathBuf::from(cwd));
                self.send_workspace_list();
                self.show(viewer, id);
            }
            ViewerMessage::RenameWorkspace { workspace, name } => {
                if let Some(id) = server_id(workspace) {
                    let _ = self.rename_workspace(id, &name);
                }
            }
            ViewerMessage::MoveWorkspace { workspace, index } => {
                if let Some(from) = self.workspace_of(workspace) {
                    let moved = self.workspaces.remove(from);
                    let to = (index as usize).min(self.workspaces.len());
                    self.workspaces.insert(to, moved);
                    self.send_workspace_list();
                }
            }
            ViewerMessage::ChangeDirectory { workspace, cwd } => {
                if let Some(id) = server_id(workspace) {
                    self.change_directory(id, PathBuf::from(cwd));
                }
            }
            ViewerMessage::Sleep { workspace, asleep } => {
                if let Some(id) = server_id(workspace) {
                    self.set_asleep(id, asleep);
                }
            }
            ViewerMessage::CloseWorkspace { workspace } => {
                if let Some(id) = server_id(workspace) {
                    self.close_workspace(id);
                }
            }
            ViewerMessage::ClearAgents { workspace } => {
                if let Some(index) = self.workspace_of(workspace) {
                    self.clear_agents(index);
                }
            }
            ViewerMessage::GroupWorkspace { workspace, group } => {
                if let Some(id) = server_id(workspace) {
                    self.move_to_group(id, server_id(group));
                }
            }
            ViewerMessage::NewGroup { name } => {
                if self.add_group(&name).is_ok() {
                    self.schedule_save();
                }
            }
            ViewerMessage::RenameGroup { group, name } => {
                if let Some(id) = server_id(group)
                    && self.rename_group(id, &name).is_ok()
                {
                    self.schedule_save();
                }
            }
            ViewerMessage::FoldGroup { group, folded } => {
                let id = server_id(group);
                if let Some(group) = self.groups.iter_mut().find(|known| Some(known.id) == id)
                    && group.folded != folded
                {
                    group.folded = folded;
                    self.schedule_save();
                }
            }
            ViewerMessage::MoveGroup { group, index } => {
                if let Some(id) = server_id(group) {
                    self.move_group(id, index as usize);
                }
            }
            ViewerMessage::DeleteGroup { group } => {
                if let Some(id) = server_id(group) {
                    self.delete_group(id);
                }
            }
            ViewerMessage::SleepGroup { group, asleep } => {
                if let Some(id) = server_id(group) {
                    for workspace in self.members(id) {
                        self.set_asleep(workspace, asleep);
                    }
                }
            }
            ViewerMessage::Answer { request, answer } => self.answer_consent(request, answer),
            ViewerMessage::Settings {
                follow_pointer,
                side_buttons,
            } => {
                let mut settings = self.settings;
                settings.follow_pointer = follow_pointer;
                settings.side_buttons = side_buttons;
                self.settings = settings;
                self.settings_changed();
            }
            ViewerMessage::Sidebar { open } => {
                if open != self.sidebar_open {
                    self.sidebar_open = open;
                    self.schedule_save();
                }
            }
            _ => return,
        }
        self.chrome_changed();
    }

    /// The index of the workspace the socket's `id` names.
    fn workspace_of(&self, id: u32) -> Option<usize> {
        self.workspace_index(server_id(id)?)
    }

    fn set_asleep(&mut self, id: u32, asleep: bool) {
        if asleep {
            self.sleep_workspace(id);
        } else {
            self.wake_workspace(id);
        }
    }

    fn rename_tab(&mut self, tab: u32, name: &str) {
        let Some((workspace, tab)) = self.find_tab(tab) else {
            return;
        };
        let renamed = if name.is_empty() {
            self.workspaces[workspace].tabs[tab].name = None;
            Ok(())
        } else {
            self.workspaces[workspace].rename_tab(tab, name)
        };
        if renamed.is_ok() {
            self.schedule_save();
        }
    }

    /// Turn the pane flag `flag` of `tab` on or off.
    fn set_flag(&mut self, workspace: usize, tab: usize, id: usize, flag: u32, on: bool) {
        match flag {
            wire::PINNED => self.set_pinned(workspace, tab, id, on),
            wire::SCRATCH => self.set_scratch(workspace, tab, id, on),
            wire::CAPTURES | wire::INPUT => {
                let Some(info) = self.workspaces[workspace].tabs[tab].info.get_mut(&id) else {
                    return;
                };
                if flag == wire::CAPTURES {
                    info.captures = on;
                } else {
                    info.input = on;
                }
                self.workspaces[workspace].mark_panes();
                self.schedule_save();
            }
            _ => {}
        }
    }

    /// Take the viewer's tree for a tab when it holds the same panes as
    /// the server's, and send the tab back to the viewer either way.
    fn apply_layout(&mut self, viewer: usize, layout: Layout) {
        let Some((workspace, tab)) = self.find_tab(layout.tab) else {
            return;
        };
        if let Some(entry) = self.viewers.get_mut(&viewer) {
            let seen = entry.seen.entry(layout.tab).or_insert(0);
            *seen = (*seen).max(layout.serial);
            entry.resend.push(layout.tab);
        }
        let entry = &self.workspaces[workspace].tabs[tab];
        let local: HashMap<u32, usize> = (entry.info.iter())
            .filter(|(pane, _)| entry.layout.pane(**pane).is_some())
            .map(|(&pane, info)| (info.id, pane))
            .collect();
        let Some(root) = tree(&layout.nodes, &local) else {
            return;
        };
        let focused = local.get(&layout.focused).copied();
        let zoom = local.get(&layout.zoom).copied();
        if layout.zoom != 0 && zoom.is_none() {
            return;
        }
        let entry = &mut self.workspaces[workspace].tabs[tab];
        entry.layout.zoom = zoom;
        entry.layout.set_root(root);
        let mut shown_changed = false;
        for shown in &layout.panes {
            if let Some(pane) = (local.get(&shown.id)).and_then(|&id| entry.layout.pane_mut(id))
                && pane.shown != shown.shown as usize
            {
                shown_changed |= pane.show(shown.shown as usize);
            }
        }
        self.relayout_workspace(workspace);
        let before = self.workspaces[workspace].tabs[tab].layout.focused;
        match focused {
            Some(id) if id != before || shown_changed => self.focus_at(workspace, tab, id),
            _ => {}
        }
    }
}

/// The tree `nodes` lists in preorder, with each pane's socket id turned
/// into its id in `local`, or `None` unless it names every pane of
/// `local` once.
fn tree(nodes: &[wire::Node], local: &HashMap<u32, usize>) -> Option<Node> {
    let mut rest = nodes.iter();
    let mut seen = Vec::new();
    let root = subtree(&mut rest, local, &mut seen)?;
    let whole = rest.next().is_none() && seen.len() == local.len();
    whole.then_some(root)
}

fn subtree<'a>(
    nodes: &mut impl Iterator<Item = &'a wire::Node>,
    local: &HashMap<u32, usize>,
    seen: &mut Vec<usize>,
) -> Option<Node> {
    match *nodes.next()? {
        wire::Node::Pane(id) => {
            let pane = *local.get(&id)?;
            if seen.contains(&pane) {
                return None;
            }
            seen.push(pane);
            Some(Node::Leaf(pane))
        }
        wire::Node::Split { axis, ratio } => {
            if !(0.0..=1.0).contains(&ratio) {
                return None;
            }
            let axis = match axis {
                wire::Axis::Horizontal => Axis::Horizontal,
                wire::Axis::Vertical => Axis::Vertical,
            };
            let first = subtree(nodes, local, seen)?;
            let second = subtree(nodes, local, seen)?;
            Some(Node::Split {
                axis,
                ratio,
                first: Box::new(first),
                second: Box::new(second),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local() -> HashMap<u32, usize> {
        HashMap::from([(10, 0), (11, 1), (12, 2)])
    }

    fn split(axis: wire::Axis, ratio: f32) -> wire::Node {
        wire::Node::Split { axis, ratio }
    }

    #[test]
    fn a_tree_naming_every_pane_once_is_taken_with_the_panes_own_ids() {
        let nodes = [
            split(wire::Axis::Horizontal, 0.25),
            wire::Node::Pane(12),
            split(wire::Axis::Vertical, 0.5),
            wire::Node::Pane(10),
            wire::Node::Pane(11),
        ];
        let Some(Node::Split {
            axis: Axis::Horizontal,
            ratio,
            first,
            second,
        }) = tree(&nodes, &local())
        else {
            panic!("expected a split side by side");
        };
        assert_eq!(ratio, 0.25);
        assert!(matches!(*first, Node::Leaf(2)));
        let Node::Split { first, second, .. } = *second else {
            panic!("expected a split one above the other");
        };
        assert!(matches!((*first, *second), (Node::Leaf(0), Node::Leaf(1))));
    }

    #[test]
    fn a_tree_that_misses_repeats_or_adds_a_pane_is_refused() {
        let pane = wire::Node::Pane;
        let h = split(wire::Axis::Horizontal, 0.5);
        let missing = [h, pane(10), pane(11)];
        let repeated = [h, pane(10), h, pane(11), pane(10)];
        let unknown = [h, pane(10), h, pane(11), pane(13)];
        let extra = [h, pane(10), h, pane(11), pane(12), pane(12)];
        let short = [h, pane(10), h, pane(11)];
        for nodes in [&missing[..], &repeated, &unknown, &extra, &short] {
            assert!(tree(nodes, &local()).is_none(), "{nodes:?}");
        }
    }

    #[test]
    fn a_ratio_outside_zero_to_one_or_not_a_number_is_refused() {
        let pane = wire::Node::Pane;
        let local = HashMap::from([(10, 0), (11, 1)]);
        for ratio in [-0.1, 1.5, f32::NAN] {
            let nodes = [split(wire::Axis::Vertical, ratio), pane(10), pane(11)];
            assert!(tree(&nodes, &local).is_none(), "{ratio}");
        }
    }
}
