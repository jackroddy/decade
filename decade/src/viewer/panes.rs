use std::collections::HashMap;

use una::{Axis, CellRect, ContentId, Dmabuf, Id, Node, Pane, PaneTree, Rect, Surface};

use super::link::Link;
use crate::wire::{self, Layout, LayoutPane, Plane, Tab, ViewerMessage};

/// The shown tab's tree as una draws it, and the server's `tab` it was built from.
pub struct Mirror {
    pub tree: PaneTree,
    pub source: Tab,

    /// The tree as the server last had it, to tell when the person changed it.
    pub sent: Layout,
}

impl Mirror {
    /// The tree of `tab` laid out over `area`, or `None` for a tab whose tree does not parse.
    pub fn new(tab: &Tab, area: CellRect) -> Option<Mirror> {
        let tree = tree(tab, area)?;
        let sent = layout(&tree, tab.id);
        Some(Mirror {
            tree,
            source: tab.clone(),
            sent,
        })
    }

    /// The tree as the person left it, when it differs from what the server has.
    pub fn changed(&mut self) -> Option<Layout> {
        let now = layout(&self.tree, self.source.id);
        (now != self.sent).then(|| {
            self.sent = now.clone();
            now
        })
    }
}

fn tree(tab: &Tab, area: CellRect) -> Option<PaneTree> {
    let root = node(&mut tab.nodes.iter())?;
    let panes = (tab.panes.iter())
        .map(|shown| {
            let mut pane = Pane::new(shown.id as usize, shown.name.clone());
            pane.tabs = (shown.labels.iter().enumerate())
                .map(|(index, label)| una::Tab {
                    content: ContentId(index as u64),
                    label: label.clone(),
                })
                .collect();
            pane.shown = shown.shown as usize;
            pane
        })
        .collect();
    let mut tree = PaneTree::restore(area, panes, root, tab.focused as usize, None);

    // `PaneTree::float` ends a zoom, and a zoom of another pane only
    // hides the float, so the zoom goes on after it
    if tab.float.pane != 0 {
        let wire::Float {
            pane,
            columns,
            rows,
        } = tab.float;
        tree.float(pane as usize, columns, rows);
    }
    if tab.zoom != 0 {
        tree.toggle_zoom(tab.zoom as usize);
    }
    Some(tree)
}

/// The subtree whose preorder `nodes` starts with.
fn node<'a>(nodes: &mut impl Iterator<Item = &'a wire::Node>) -> Option<Node> {
    Some(match *nodes.next()? {
        wire::Node::Pane(id) => Node::Leaf(id as usize),
        wire::Node::Split { axis, ratio } => Node::Split {
            axis: match axis {
                wire::Axis::Horizontal => Axis::Horizontal,
                wire::Axis::Vertical => Axis::Vertical,
            },
            ratio,
            first: Box::new(node(nodes)?),
            second: Box::new(node(nodes)?),
        },
    })
}

/// `tree` as `layout` carries it, with no serial yet.
fn layout(tree: &PaneTree, tab: u32) -> Layout {
    let mut nodes = Vec::new();
    preorder(tree.root(), &mut nodes);
    Layout {
        serial: 0,
        tab,
        focused: tree.focused as u32,
        zoom: tree.zoom.map_or(0, |zoom| zoom as u32),
        float: (tree.floating()).map_or(wire::Float::default(), |(pane, columns, rows)| {
            wire::Float {
                pane: pane as u32,
                columns,
                rows,
            }
        }),
        nodes,
        panes: (tree.panes.iter())
            .map(|pane| LayoutPane {
                id: pane.id as u32,
                shown: pane.shown as u32,
            })
            .collect(),
    }
}

fn preorder(node: &Node, nodes: &mut Vec<wire::Node>) {
    match node {
        Node::Leaf(id) => nodes.push(wire::Node::Pane(*id as u32)),
        Node::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let axis = match axis {
                Axis::Horizontal => wire::Axis::Horizontal,
                Axis::Vertical => wire::Axis::Vertical,
            };
            nodes.push(wire::Node::Split {
                axis,
                ratio: *ratio,
            });
            preorder(first, nodes);
            preorder(second, nodes);
        }
    }
}

// ---

/// A buffer the server announced for a pane.
pub struct Buffer {
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub modifier: u64,
    pub planes: Vec<Plane>,
}

/// One pane of the server's, as the viewer shows it.
#[derive(Default)]
pub struct PaneView {
    /// The una pane the buffers show on, while the pane is shown.
    pub surface: Option<Surface>,
    pub buffers: HashMap<u32, Buffer>,

    /// The size of the buffer last presented.
    pub size: (u32, u32),

    /// Where the pane's content was in the last build.
    pub place: Option<Place>,
}

/// Where a pane's content is in the window, and how it shows its buffer.
#[derive(Clone, Copy)]
pub struct Place {
    pub rect: Rect,

    /// Window pixels per buffer pixel.
    pub zoom: f64,

    /// The id of the content's una box.
    pub id: Id,
    pub focused: bool,
}

impl Place {
    /// `at`, a point in the window, in the pixels of the pane's buffer.
    pub fn in_buffer(self, at: (f64, f64)) -> (f64, f64) {
        (
            (at.0 - self.rect.x as f64) / self.zoom,
            (at.1 - self.rect.y as f64) / self.zoom,
        )
    }

    pub fn contains(&self, at: (f64, f64)) -> bool {
        let (x, y) = (at.0 - self.rect.x as f64, at.1 - self.rect.y as f64);
        x >= 0.0 && y >= 0.0 && x < self.rect.width as f64 && y < self.rect.height as f64
    }
}

/// Window pixels per buffer pixel for a buffer of `buffer` shown on a
/// pane of `pane`: 1 when the sizes match, or else the largest zoom that
/// fits the whole buffer.
pub fn zoom(buffer: (u32, u32), pane: (u32, u32)) -> f64 {
    if buffer == pane || buffer.0 == 0 || buffer.1 == 0 {
        return 1.0;
    }
    (pane.0 as f64 / buffer.0 as f64).min(pane.1 as f64 / buffer.1 as f64)
}

impl PaneView {
    /// Sends `ready` for the pane once the host asks for the pane's next frame.
    pub fn ask_ready(&mut self, pane: u32, link: &Link) {
        if let Some(surface) = &mut self.surface {
            let link = link.clone();
            surface.on_frame(move || link.send(ViewerMessage::Ready { pane }));
        }
    }

    /// Shows buffer `id` from the next frame on, or hands it straight back
    /// to the server, and asks for the pane's next `ready`.
    pub fn present(&mut self, pane: u32, id: u32, link: &Link) {
        self.ask_ready(pane, link);
        let release = ViewerMessage::Release {
            pane,
            id,
            fence: None,
        };
        let (Some(surface), Some(buffer)) = (&mut self.surface, self.buffers.get(&id)) else {
            link.send(release);
            return;
        };
        let Some(dmabuf) = dmabuf(buffer) else {
            link.send(release);
            return;
        };
        let back = link.clone();
        if surface
            .present_dmabuf(dmabuf, move || back.send(release))
            .is_err()
        {
            link.send(ViewerMessage::BufferFailed { pane, id });
            return;
        }
        self.size = (buffer.width, buffer.height);
    }
}

// una takes the planes' fds, and the viewer presents a buffer each time
// the server lends it, so each present gets copies
fn dmabuf(buffer: &Buffer) -> Option<Dmabuf> {
    let planes = (buffer.planes.iter())
        .map(|plane| {
            Some(una::Plane {
                fd: plane.fd.try_clone().ok()?,
                offset: plane.offset,
                stride: plane.stride,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Dmabuf {
        width: buffer.width,
        height: buffer.height,
        format: buffer.format,
        modifier: buffer.modifier,
        planes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::TabPane;

    fn pane(id: u32, shown: u32, labels: &[&str]) -> TabPane {
        TabPane {
            id,
            name: format!("p{id}"),
            flags: 0,
            waiting: String::new(),
            shown,
            labels: labels.iter().map(|label| label.to_string()).collect(),
        }
    }

    fn tab() -> Tab {
        Tab {
            id: 9,
            workspace: 1,
            seen: 0,
            name: String::new(),
            focused: 3,
            zoom: 0,
            float: wire::Float::default(),
            nodes: vec![
                wire::Node::Split {
                    axis: wire::Axis::Horizontal,
                    ratio: 0.25,
                },
                wire::Node::Pane(2),
                wire::Node::Split {
                    axis: wire::Axis::Vertical,
                    ratio: 0.5,
                },
                wire::Node::Pane(3),
                wire::Node::Pane(4),
            ],
            panes: vec![
                pane(2, 0, &["sh"]),
                pane(3, 1, &["a", "b"]),
                pane(4, 0, &[]),
            ],
        }
    }

    fn area() -> CellRect {
        CellRect {
            column: 0,
            row: 0,
            columns: 80,
            rows: 24,
        }
    }

    #[test]
    fn a_tab_becomes_a_pane_tree_and_comes_back_as_the_same_layout() {
        let mut mirror = Mirror::new(&tab(), area()).unwrap();
        let shown = mirror.tree.pane(3).unwrap();
        assert_eq!(shown.tabs.len(), 2);
        assert_eq!(shown.shown, 1);
        assert_eq!(mirror.tree.pane(2).unwrap().rect.columns, 20);
        assert_eq!(mirror.sent.nodes, tab().nodes);
        assert_eq!(mirror.changed(), None);
    }

    #[test]
    fn a_change_to_focus_zoom_or_the_shown_pane_tab_is_a_new_layout_once() {
        let mut mirror = Mirror::new(&tab(), area()).unwrap();
        mirror.tree.focused = 2;
        let changed = mirror.changed().unwrap();
        assert_eq!(changed.focused, 2);
        assert_eq!(changed.tab, 9);
        assert_eq!(mirror.changed(), None);
        mirror.tree.pane_mut(3).unwrap().show(0);
        mirror.tree.toggle_zoom(3);
        let changed = mirror.changed().unwrap();
        assert_eq!(changed.zoom, 3);
        assert_eq!(changed.panes[1], LayoutPane { id: 3, shown: 0 });
    }

    #[test]
    fn a_float_under_a_zoom_of_another_pane_comes_back_as_the_same_layout() {
        let mut floating = tab();
        floating.float = wire::Float {
            pane: 4,
            columns: 40,
            rows: 12,
        };
        floating.zoom = 2;
        let mut mirror = Mirror::new(&floating, area()).unwrap();
        assert_eq!(mirror.tree.floating(), Some((4, 40, 12)));
        assert_eq!(mirror.tree.zoom, Some(2));
        assert_eq!(mirror.sent.float, floating.float);
        assert_eq!(mirror.changed(), None);
        mirror.tree.unfloat();
        assert_eq!(mirror.changed().unwrap().float, wire::Float::default());
    }

    #[test]
    fn a_tree_that_ends_early_does_not_parse() {
        let mut broken = tab();
        broken.nodes.pop();
        assert!(Mirror::new(&broken, area()).is_none());
    }

    #[test]
    fn a_buffer_shows_one_to_one_when_it_matches_and_fits_whole_when_not() {
        assert_eq!(zoom((800, 600), (800, 600)), 1.0);
        assert_eq!(zoom((800, 600), (400, 600)), 0.5);
        assert_eq!(zoom((400, 300), (800, 900)), 2.0);
        let place = Place {
            rect: Rect {
                x: 10,
                y: 20,
                width: 400,
                height: 300,
            },
            zoom: 0.5,
            id: Id::NONE,
            focused: false,
        };
        assert_eq!(place.in_buffer((110.0, 70.0)), (200.0, 100.0));
        assert!(place.contains((10.0, 20.0)));
        assert!(!place.contains((410.0, 20.0)));
    }
}
