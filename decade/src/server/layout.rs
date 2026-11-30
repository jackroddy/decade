const MIN_PANE: u32 = 4;

/// A rectangle of whole cells on the grid.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CellRect {
    pub column: u32,
    pub row: u32,
    pub columns: u32,
    pub rows: u32,
}

impl CellRect {
    pub const EMPTY: CellRect = CellRect {
        column: 0,
        row: 0,
        columns: 0,
        rows: 0,
    };

    pub fn contains(&self, column: u32, row: u32) -> bool {
        column >= self.column
            && column < self.column + self.columns
            && row >= self.row
            && row < self.row + self.rows
    }

    /// The cells one in from every side, or `EMPTY` when that leaves none.
    pub fn inner(&self) -> CellRect {
        if self.columns < 3 || self.rows < 3 {
            return CellRect::EMPTY;
        }
        CellRect {
            column: self.column + 1,
            row: self.row + 1,
            columns: self.columns - 2,
            rows: self.rows - 2,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.columns == 0 || self.rows == 0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Axis {
    Horizontal,
    Vertical,
}

/// The split tree of a tab's panes, with each leaf a pane id.
pub enum Node {
    Leaf(usize),
    Split {
        axis: Axis,
        ratio: f32,
        first: Box<Node>,
        second: Box<Node>,
    },
}

/// The id the server gives the client in one of a pane's tabs.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ContentId(pub u64);

/// One of a pane's tabs.
pub struct Tab {
    pub content: ContentId,

    /// What the tab runs, as the viewer labels it.
    pub label: String,
}

pub struct Pane {
    pub id: usize,
    pub name: String,

    /// The names the pane had before it was renamed, which still reach it.
    pub aliases: Vec<String>,
    pub rect: CellRect,
    pub tabs: Vec<Tab>,

    /// The index in `tabs` of the tab shown.
    pub shown: usize,
}

impl Pane {
    pub fn new(id: usize, name: String) -> Pane {
        Pane {
            id,
            name,
            aliases: Vec::new(),
            rect: CellRect::EMPTY,
            tabs: Vec::new(),
            shown: 0,
        }
    }

    /// Whether `name` is the pane's name or one it had before.
    pub fn answers_to(&self, name: &str) -> bool {
        self.name == name || self.aliases.iter().any(|alias| alias == name)
    }

    /// The pane's name, then the names it had before.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.name.as_str()).chain(self.aliases.iter().map(String::as_str))
    }

    /// Give the pane the name `name`, keeping its current name as an alias.
    pub fn rename(&mut self, name: String) {
        self.aliases.retain(|alias| *alias != name);
        let old = std::mem::replace(&mut self.name, name);
        self.aliases.push(old);
    }

    /// The cells the pane's client fills.
    pub fn client_rect(&self) -> CellRect {
        client_area(self.rect, self.tabs.len())
    }

    /// What the tab shown holds.
    pub fn content(&self) -> Option<ContentId> {
        self.tabs.get(self.shown).map(|tab| tab.content)
    }

    /// Put `tab` at `index` among the tabs and show it.
    pub fn add_tab(&mut self, index: usize, tab: Tab) {
        self.tabs.insert(index, tab);
        self.shown = index;
    }

    /// Show the tab at `index`, and return whether the pane has one.
    pub fn show(&mut self, index: usize) -> bool {
        let shown = index < self.tabs.len();
        if shown {
            self.shown = index;
        }
        shown
    }

    /// Remove the tab at `index`, showing the tab after it, or the one
    /// before it when it was the last.
    pub fn remove_tab(&mut self, index: usize) -> Tab {
        let removed = self.tabs.remove(index);
        self.shown = shown_after_removal(self.shown, index, self.tabs.len());
        removed
    }
}

/// A pane floating centred over the split, and the size in cells asked for it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Float {
    pub pane: usize,
    pub columns: u32,
    pub rows: u32,
}

/// A tab's panes and the cells each takes.
pub struct Layout {
    /// The cells the panes share.
    pub area: CellRect,
    pub panes: Vec<Pane>,
    pub focused: usize,
    pub zoom: Option<usize>,
    float: Option<Float>,
    root: Node,
    next_id: usize,
}

impl Layout {
    /// A layout holding one empty pane with this name.
    pub fn new(area: CellRect, name: String) -> Layout {
        Layout::restore(area, vec![Pane::new(0, name)], Node::Leaf(0), 0, None)
    }

    pub fn restore(
        area: CellRect,
        panes: Vec<Pane>,
        root: Node,
        focused: usize,
        zoom: Option<usize>,
    ) -> Layout {
        let next_id = panes.iter().map(|pane| pane.id + 1).max().unwrap_or(0);
        let mut layout = Layout {
            area,
            panes,
            focused,
            zoom,
            float: None,
            root,
            next_id,
        };
        layout.arrange();
        layout
    }

    pub fn root(&self) -> &Node {
        &self.root
    }

    /// Replace the tree with `root`, which holds each of the panes once.
    pub fn set_root(&mut self, root: Node) {
        self.root = root;
        self.arrange();
    }

    pub fn resize(&mut self, area: CellRect) {
        self.area = area;
        self.arrange();
    }

    pub fn float(&self) -> Option<Float> {
        self.float
    }

    /// Float a pane over the split in place of any pane floating, or put
    /// the floating pane back in its slot for `None`. A zoom of another
    /// pane hides the float, and a zoom of the floating pane ends it.
    pub fn set_float(&mut self, float: Option<Float>) {
        self.float = float.filter(|float| self.pane(float.pane).is_some());
        self.arrange();
    }

    fn arrange(&mut self) {
        for pane in &mut self.panes {
            pane.rect = CellRect::EMPTY;
        }
        if let Some(zoom) = self.zoom {
            if let Some(pane) = self.panes.iter_mut().find(|pane| pane.id == zoom) {
                pane.rect = self.area;
                if self.float.is_some_and(|float| float.pane == zoom) {
                    self.float = None;
                }
                return;
            }
            self.zoom = None;
        }
        let mut rects = Vec::new();
        arrange_node(&self.root, self.area, &mut rects);
        for (id, rect) in rects {
            if let Some(pane) = self.panes.iter_mut().find(|pane| pane.id == id) {
                pane.rect = rect;
            }
        }
        let Some(float) = self.float else {
            return;
        };
        let area = self.area;
        match self.panes.iter_mut().find(|pane| pane.id == float.pane) {
            Some(pane) if !pane.rect.is_empty() => pane.rect = float_rect(float, area),
            Some(_) => {}
            None => self.float = None,
        }
    }

    pub fn pane(&self, id: usize) -> Option<&Pane> {
        self.panes.iter().find(|pane| pane.id == id)
    }

    pub fn pane_mut(&mut self, id: usize) -> Option<&mut Pane> {
        self.panes.iter_mut().find(|pane| pane.id == id)
    }

    pub fn by_name(&self, name: &str) -> Option<usize> {
        (self.panes.iter())
            .find(|pane| pane.answers_to(name))
            .map(|pane| pane.id)
    }

    pub fn visible(&self) -> impl Iterator<Item = &Pane> {
        self.panes.iter().filter(|pane| !pane.rect.is_empty())
    }

    pub fn pane_at(&self, column: u32, row: u32) -> Option<usize> {
        let floating = self.float.map(|float| float.pane);
        let under = || (self.visible()).filter(|pane| pane.rect.contains(column, row));
        (under().find(|pane| Some(pane.id) == floating))
            .or_else(|| under().next())
            .map(|pane| pane.id)
    }

    /// Move the borders of pane `id` so that it is as close to `columns`
    /// by `rows` cells as the splits allow, taking room from the panes
    /// beside it, nearest first, down to their smallest.
    pub fn resize_to(&mut self, id: usize, (columns, rows): (u32, u32)) {
        if self.zoom.is_some() {
            return;
        }
        let Some(path) = leaf_path(&self.root, id) else {
            return;
        };
        for (axis, length) in [(Axis::Horizontal, columns), (Axis::Vertical, rows)] {
            let borders = moved_borders(&self.root, self.area, &path, axis, length);
            set_borders(&mut self.root, self.area, &path, axis, &borders);
        }
        self.arrange();
    }

    /// Split pane `at` to add a pane named `name`, right of a wide pane
    /// or below a tall one, focus the new pane, and return its id.
    pub fn add_beside(&mut self, at: usize, name: String) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        let axis = match self.pane(at) {
            Some(pane) if pane.rect.columns >= pane.rect.rows * 2 => Axis::Horizontal,
            _ => Axis::Vertical,
        };
        self.panes.push(Pane::new(id, name));
        split_after(&mut self.root, at, axis, id);
        self.zoom = None;
        self.focused = id;
        self.arrange();
        id
    }

    /// Remove pane `id`. The last pane stays, with no tabs.
    pub fn remove(&mut self, id: usize) {
        let Some(index) = self.panes.iter().position(|pane| pane.id == id) else {
            return;
        };
        if self.panes.len() == 1 {
            self.panes[index].tabs.clear();
            self.panes[index].shown = 0;
            return;
        }
        self.panes.remove(index);
        let root = std::mem::replace(&mut self.root, Node::Leaf(usize::MAX));
        let (root, heir) = remove_leaf(root, id);
        self.root = root;
        if self.zoom == Some(id) {
            self.zoom = None;
        }
        if self.float.is_some_and(|float| float.pane == id) {
            self.float = None;
        }
        self.arrange();
        if self.focused == id {
            let next = heir
                .or_else(|| self.visible().next().map(|pane| pane.id))
                .or_else(|| self.panes.first().map(|pane| pane.id))
                .unwrap_or(0);
            self.focused = next;
        }
    }
}

/// The cells a floating pane covers: the size asked for, cut to `area`
/// and centred in it, as una's `PaneTree` places it.
fn float_rect(float: Float, area: CellRect) -> CellRect {
    let columns = float.columns.clamp(1, area.columns.max(1));
    let rows = float.rows.clamp(1, area.rows.max(1));
    CellRect {
        column: area.column + area.columns.saturating_sub(columns) / 2,
        row: area.row + area.rows.saturating_sub(rows) / 2,
        columns,
        rows,
    }
}

/// The cells a pane's client fills: inside the outline, below the tab
/// strip when the pane has more than one client.
fn client_area(rect: CellRect, clients: usize) -> CellRect {
    let inner = rect.inner();
    let strip = u32::from(clients > 1);
    if inner.rows <= strip {
        return CellRect::EMPTY;
    }
    CellRect {
        row: inner.row + strip,
        rows: inner.rows - strip,
        ..inner
    }
}

fn shown_after_removal(shown: usize, removed: usize, remaining: usize) -> usize {
    if removed < shown || shown >= remaining {
        shown.saturating_sub(1)
    } else {
        shown
    }
}

fn split_area(area: CellRect, axis: Axis, ratio: f32) -> (CellRect, CellRect) {
    match axis {
        Axis::Horizontal => {
            let first = ((area.columns as f32 * ratio).round() as u32).clamp(0, area.columns);
            (
                CellRect {
                    columns: first,
                    ..area
                },
                CellRect {
                    column: area.column + first,
                    columns: area.columns - first,
                    ..area
                },
            )
        }
        Axis::Vertical => {
            let first = ((area.rows as f32 * ratio).round() as u32).clamp(0, area.rows);
            (
                CellRect {
                    rows: first,
                    ..area
                },
                CellRect {
                    row: area.row + first,
                    rows: area.rows - first,
                    ..area
                },
            )
        }
    }
}

fn arrange_node(node: &Node, area: CellRect, out: &mut Vec<(usize, CellRect)>) {
    match node {
        Node::Leaf(id) => {
            let rect = if area.columns < MIN_PANE || area.rows < MIN_PANE {
                CellRect::EMPTY
            } else {
                area
            };
            out.push((*id, rect));
        }
        Node::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let (a, b) = split_area(area, *axis, *ratio);
            arrange_node(first, a, out);
            arrange_node(second, b, out);
        }
    }
}

/// Split the leaf of pane `target` in half along `axis`, with pane `new`
/// in the second half.
fn split_after(node: &mut Node, target: usize, axis: Axis, new: usize) -> bool {
    match node {
        Node::Leaf(id) if *id == target => {
            *node = Node::Split {
                axis,
                ratio: 0.5,
                first: Box::new(Node::Leaf(target)),
                second: Box::new(Node::Leaf(new)),
            };
            true
        }
        Node::Leaf(_) => false,
        Node::Split { first, second, .. } => {
            split_after(first, target, axis, new) || split_after(second, target, axis, new)
        }
    }
}

/// The tree without the leaf, and the first leaf of the sibling that took
/// its place.
fn remove_leaf(node: Node, id: usize) -> (Node, Option<usize>) {
    let Node::Split {
        axis,
        ratio,
        first,
        second,
    } = node
    else {
        return (node, None);
    };
    if matches!(*first, Node::Leaf(leaf) if leaf == id) {
        let heir = first_leaf(&second);
        return (*second, Some(heir));
    }
    if matches!(*second, Node::Leaf(leaf) if leaf == id) {
        let heir = first_leaf(&first);
        return (*first, Some(heir));
    }
    let (first, in_first) = remove_leaf(*first, id);
    let (second, in_second) = remove_leaf(*second, id);
    let split = Node::Split {
        axis,
        ratio,
        first: Box::new(first),
        second: Box::new(second),
    };
    (split, in_first.or(in_second))
}

fn first_leaf(node: &Node) -> usize {
    match node {
        Node::Leaf(id) => *id,
        Node::Split { first, .. } => first_leaf(first),
    }
}

/// The sides taken from the root down to the leaf of pane `id`, `true`
/// for a split's second part.
fn leaf_path(node: &Node, id: usize) -> Option<Vec<bool>> {
    match node {
        Node::Leaf(leaf) => (*leaf == id).then(Vec::new),
        Node::Split { first, second, .. } => {
            [(false, first), (true, second)]
                .into_iter()
                .find_map(|(side, child)| {
                    let mut path = leaf_path(child, id)?;
                    path.insert(0, side);
                    Some(path)
                })
        }
    }
}

/// The fewest cells along `axis` that `node` takes with each of its
/// panes at `MIN_PANE`.
fn min_length(node: &Node, axis: Axis) -> u32 {
    match node {
        Node::Leaf(_) => MIN_PANE,
        Node::Split {
            axis: here,
            first,
            second,
            ..
        } => {
            let (a, b) = (min_length(first, axis), min_length(second, axis));
            if *here == axis { a + b } else { a.max(b) }
        }
    }
}

/// The first cell and the length of `area` along `axis`.
fn span(area: CellRect, axis: Axis) -> (u32, u32) {
    match axis {
        Axis::Horizontal => (area.column, area.columns),
        Axis::Vertical => (area.row, area.rows),
    }
}

/// A split along the axis being resized, on the path to a pane.
struct Border {
    /// Whether the pane is in the split's second part, so the border is
    /// before the pane rather than after it.
    before: bool,

    /// The first cell of the split's second part.
    at: u32,

    /// The cells the border can move away from the pane before the part
    /// beyond it is at its smallest.
    room: u32,
}

/// Where each split along `axis` on `path` puts its border, outermost
/// first, once the pane at the end of `path` is `length` cells long or
/// as close to it as the splits allow.
//
// moving a border away from the pane moves every border
// nearer the pane on the same side by as much, so the
// parts between them keep their lengths:
//
//     | a |  b  |pane| c |  d  |
//                    ^   ^
//                    F1  F2      F2 moved 2 right moves F1 2 right
//
fn moved_borders(root: &Node, area: CellRect, path: &[bool], axis: Axis, length: u32) -> Vec<u32> {
    let mut borders = Vec::new();
    let (mut node, mut area) = (root, area);
    let mut span_root = root;
    for &in_second in path {
        let Node::Split {
            axis: here,
            ratio,
            first,
            second,
        } = node
        else {
            break;
        };
        let (a, b) = split_area(area, *here, *ratio);
        let (inside, inside_area) = if in_second { (second, b) } else { (first, a) };
        if *here == axis {
            let room = if in_second {
                span(a, axis).1.saturating_sub(min_length(first, axis))
            } else {
                span(b, axis).1.saturating_sub(min_length(second, axis))
            };
            borders.push(Border {
                before: in_second,
                at: span(b, axis).0,
                room,
            });
            span_root = inside;
        }
        node = inside;
        area = inside_area;
    }
    let current = span(area, axis).1;
    let mut moves = vec![0_i64; borders.len()];
    if length > current {
        let mut wanted = length - current;
        for before in [false, true] {
            for i in (0..borders.len()).rev() {
                if borders[i].before != before {
                    continue;
                }
                let taken = wanted.min(borders[i].room);
                wanted -= taken;
                for (j, border) in borders.iter().enumerate().skip(i) {
                    if border.before == before {
                        moves[j] += taken as i64;
                    }
                }
            }
        }
    } else {
        let given = (current - length).min(current.saturating_sub(min_length(span_root, axis)));
        let nearest =
            (borders.iter().rposition(|border| !border.before)).or(borders.len().checked_sub(1));
        if let Some(i) = nearest {
            moves[i] -= given as i64;
        }
    }
    (borders.iter().zip(moves))
        .map(|(border, moved)| {
            let moved = if border.before { -moved } else { moved };
            (border.at as i64 + moved) as u32
        })
        .collect()
}

/// Set the ratio of each split along `axis` on `path` so that it puts its
/// border at the cell `borders` gives it, outermost first.
fn set_borders(root: &mut Node, area: CellRect, path: &[bool], axis: Axis, borders: &[u32]) {
    let (mut node, mut area) = (root, area);
    let mut borders = borders.iter();
    for &in_second in path {
        let Node::Split {
            axis: here,
            ratio,
            first,
            second,
        } = node
        else {
            break;
        };
        if *here == axis
            && let Some(&at) = borders.next()
        {
            let (start, length) = span(area, axis);
            if length > 0 {
                *ratio = (at - start) as f32 / length as f32;
            }
        }
        let (a, b) = split_area(area, *here, *ratio);
        (node, area) = if in_second {
            (&mut **second, b)
        } else {
            (&mut **first, a)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: CellRect = CellRect {
        column: 0,
        row: 0,
        columns: 100,
        rows: 40,
    };

    fn three_anchors() -> Layout {
        let mut layout = Layout::new(AREA, "chat".to_string());
        layout.add_beside(0, "terminal".to_string());
        layout.add_beside(1, "code".to_string());
        layout.focused = 1;
        layout
    }

    fn split(axis: Axis, first: Node, second: Node) -> Node {
        Node::Split {
            axis,
            ratio: 0.5,
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    /// A layout of `root` over `AREA`, its panes named by their ids.
    fn tree(root: Node, panes: usize) -> Layout {
        let panes = (0..panes).map(|id| Pane::new(id, id.to_string())).collect();
        Layout::restore(AREA, panes, root, 0, None)
    }

    fn columns(layout: &Layout) -> Vec<u32> {
        layout.panes.iter().map(|pane| pane.rect.columns).collect()
    }

    #[test]
    fn a_floating_pane_is_centred_at_its_size_over_the_others_and_takes_the_cells_under_it() {
        let mut layout = three_anchors();
        layout.set_float(Some(Float {
            pane: 2,
            columns: 60,
            rows: 24,
        }));
        let float = CellRect {
            column: 20,
            row: 8,
            columns: 60,
            rows: 24,
        };
        assert_eq!(layout.pane(2).unwrap().rect, float);
        assert_eq!(layout.pane(1).unwrap().rect.rows, 20);
        assert_eq!(layout.pane_at(25, 10), Some(2));
        assert_eq!(layout.pane_at(5, 5), Some(0));
        layout.set_float(None);
        assert_eq!(layout.pane(2).unwrap().rect.row, 20);
    }

    #[test]
    fn a_float_is_cut_to_the_area_and_ends_with_its_pane_or_its_zoom() {
        let mut layout = three_anchors();
        layout.zoom = Some(0);
        layout.set_float(Some(Float {
            pane: 1,
            columns: 500,
            rows: 500,
        }));
        assert!(layout.pane(1).unwrap().rect.is_empty());
        layout.zoom = None;
        layout.set_float(layout.float());
        assert_eq!(layout.pane(1).unwrap().rect, AREA);
        layout.zoom = Some(1);
        layout.set_root(split(
            Axis::Horizontal,
            Node::Leaf(0),
            split(Axis::Vertical, Node::Leaf(1), Node::Leaf(2)),
        ));
        assert_eq!(layout.float(), None);
        layout.zoom = None;
        layout.set_float(Some(Float {
            pane: 2,
            columns: 10,
            rows: 10,
        }));
        layout.remove(2);
        assert_eq!(layout.float(), None);
    }

    #[test]
    fn the_three_anchors_split_the_area_into_a_left_half_and_two_right_quarters() {
        let layout = three_anchors();
        let rects: Vec<CellRect> = layout.panes.iter().map(|pane| pane.rect).collect();
        let rect = |column, row, columns, rows| CellRect {
            column,
            row,
            columns,
            rows,
        };
        assert_eq!(
            rects,
            [
                rect(0, 0, 50, 40),
                rect(50, 0, 50, 20),
                rect(50, 20, 50, 20)
            ]
        );
    }

    #[test]
    fn a_new_pane_splits_the_pane_it_was_added_beside_and_its_removal_gives_the_room_back() {
        let mut layout = three_anchors();
        let id = layout.add_beside(0, "terminal2".into());
        assert_eq!(layout.focused, id);
        let chat = layout.pane(0).unwrap().rect;
        let new = layout.pane(id).unwrap().rect;
        assert_eq!(chat.rows + new.rows, 40);
        assert_eq!(chat.columns, 50);
        layout.remove(id);
        assert_eq!(layout.pane(0).unwrap().rect.rows, 40);
        assert!(layout.pane(id).is_none());
        assert_eq!(layout.focused, 0);
        layout.focused = 2;
        layout.remove(2);
        assert_eq!(layout.focused, 1);
    }

    #[test]
    fn removing_the_focused_pane_focuses_the_first_pane_of_its_sibling() {
        let mut layout = three_anchors();
        layout.focused = 0;
        layout.remove(0);
        assert_eq!(layout.focused, 1);
        let mut layout = three_anchors();
        layout.focused = 1;
        layout.remove(1);
        assert_eq!(layout.focused, 2);
        let mut layout = three_anchors();
        layout.focused = 2;
        layout.remove(1);
        assert_eq!(layout.focused, 2);
    }

    #[test]
    fn the_last_pane_stays_when_removed_and_loses_its_tabs() {
        let mut layout = Layout::new(AREA, "terminal".to_string());
        let tab = Tab {
            content: ContentId(7),
            label: String::new(),
        };
        layout.pane_mut(0).unwrap().add_tab(0, tab);
        layout.remove(0);
        assert_eq!(layout.panes.len(), 1);
        assert!(layout.pane(0).unwrap().tabs.is_empty());
    }

    #[test]
    fn a_new_pane_beside_a_wide_pane_goes_right_and_beside_a_tall_one_below() {
        let mut layout = three_anchors();
        let wide = layout.pane(1).unwrap().rect;
        let right = layout.add_beside(1, "right".to_string());
        let rect = layout.pane(right).unwrap().rect;
        assert_eq!(
            (rect.column, rect.row),
            (wide.column + wide.columns / 2, wide.row)
        );
        let tall = layout.pane(0).unwrap().rect;
        let below = layout.add_beside(0, "below".to_string());
        let rect = layout.pane(below).unwrap().rect;
        assert_eq!(
            (rect.column, rect.row),
            (tall.column, tall.row + tall.rows / 2)
        );
    }

    #[test]
    fn zoom_gives_one_pane_the_area_and_hides_the_rest() {
        let mut layout = three_anchors();
        layout.zoom = Some(2);
        layout.resize(AREA);
        assert_eq!(layout.pane(2).unwrap().rect, AREA);
        assert_eq!(layout.visible().count(), 1);
        layout.zoom = None;
        layout.resize(AREA);
        assert_eq!(layout.visible().count(), 3);
    }

    #[test]
    fn resizing_a_pane_to_a_size_moves_its_border_and_stops_at_the_neighbours_smallest() {
        let mut layout = tree(split(Axis::Horizontal, Node::Leaf(0), Node::Leaf(1)), 2);
        layout.resize_to(0, (70, 10));
        assert_eq!(columns(&layout), [70, 30]);

        // no split runs across the panes, so their height stays
        assert_eq!(layout.pane(0).unwrap().rect.rows, 40);
        layout.resize_to(1, (90, 40));
        assert_eq!(columns(&layout), [10, 90]);
        layout.resize_to(0, (100, 40));
        assert_eq!(columns(&layout), [96, 4]);
        layout.resize_to(0, (1, 40));
        assert_eq!(columns(&layout), [4, 96]);
    }

    #[test]
    fn a_pane_takes_room_from_the_neighbour_after_it_first_and_then_from_the_one_before() {
        let inner = split(Axis::Horizontal, Node::Leaf(1), Node::Leaf(2));
        let mut layout = tree(split(Axis::Horizontal, Node::Leaf(0), inner), 3);
        assert_eq!(columns(&layout), [50, 25, 25]);
        layout.resize_to(1, (40, 40));
        assert_eq!(columns(&layout), [50, 40, 10]);
        layout.resize_to(1, (70, 40));
        assert_eq!(columns(&layout), [26, 70, 4]);
    }

    #[test]
    fn growing_past_the_nearest_border_moves_the_outer_one_and_the_nearest_with_it() {
        let inner = split(Axis::Horizontal, Node::Leaf(0), Node::Leaf(1));
        let mut layout = tree(split(Axis::Horizontal, inner, Node::Leaf(2)), 3);
        assert_eq!(columns(&layout), [25, 25, 50]);
        layout.resize_to(0, (60, 40));
        assert_eq!(columns(&layout), [60, 4, 36]);
        layout.resize_to(0, (30, 40));
        assert_eq!(columns(&layout), [30, 34, 36]);
    }

    #[test]
    fn a_pane_shrinks_no_further_than_the_panes_stacked_with_it_allow() {
        // pane 0 is stacked above panes 1 and 2, which sit side by
        // side, so its column can narrow to 2 * MIN_PANE and no less
        let below = split(Axis::Horizontal, Node::Leaf(1), Node::Leaf(2));
        let left = split(Axis::Vertical, Node::Leaf(0), below);
        let mut layout = tree(split(Axis::Horizontal, left, Node::Leaf(3)), 4);
        layout.resize_to(0, (2, 30));
        assert_eq!(columns(&layout), [8, 4, 4, 92]);
        let rows: Vec<u32> = layout.panes.iter().map(|pane| pane.rect.rows).collect();
        assert_eq!(rows, [30, 10, 10, 40]);
    }

    #[test]
    fn a_zoomed_layout_is_not_resized() {
        let mut layout = tree(split(Axis::Horizontal, Node::Leaf(0), Node::Leaf(1)), 2);
        layout.zoom = Some(0);
        layout.resize_to(0, (70, 10));
        layout.zoom = None;
        layout.resize(AREA);
        assert_eq!(columns(&layout), [50, 50]);
    }

    #[test]
    fn a_tab_whose_client_exits_hands_the_pane_to_a_neighbour() {
        // shown is the middle of three and goes: the tab after it moves
        // into its index
        assert_eq!(shown_after_removal(1, 1, 2), 1);
        // shown is the last and goes: the one before it
        assert_eq!(shown_after_removal(2, 2, 2), 1);
        // a tab before the shown one goes: the shown one keeps showing
        assert_eq!(shown_after_removal(2, 0, 2), 1);
        // a tab after the shown one goes
        assert_eq!(shown_after_removal(0, 2, 2), 0);
        assert_eq!(shown_after_removal(0, 0, 0), 0);
    }

    #[test]
    fn a_pane_with_two_or_more_clients_gives_the_strip_its_top_row() {
        let rect = CellRect {
            column: 0,
            row: 0,
            columns: 20,
            rows: 10,
        };
        let one = client_area(rect, 1);
        assert_eq!(one, rect.inner());
        assert_eq!(client_area(rect, 0), one);
        let two = client_area(rect, 2);
        assert_eq!(two.row, one.row + 1);
        assert_eq!(two.rows, one.rows - 1);
        assert_eq!((two.column, two.columns), (one.column, one.columns));
        assert_eq!(client_area(rect, 3), two);
        let short = CellRect { rows: 3, ..rect };
        assert_eq!(client_area(short, 2), CellRect::EMPTY);
    }
}
