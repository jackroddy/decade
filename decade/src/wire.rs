#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, IoSlice, IoSliceMut};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags};
use rustix::io::Errno;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags,
};

// the header, all integers little-endian:
//
//     0       4       6     7       8
//     | length | opcode | fds | flags |
//
// see docs/viewer.md for the messages that follow it
const HEADER_LEN: usize = 8;
const LENGTH: usize = 0;
const OPCODE: usize = 4;
const FDS: usize = 6;
const FLAGS: usize = 7;

/// The newest protocol version this build speaks.
pub const VERSION: u32 = 2;

/// The `transport` of a viewer on the server's machine.
pub const LOCAL: u32 = 0;

/// The denominator of a scale: 120 is 1, 150 is 1.25.
pub const SCALE: u32 = 120;

/// The Caps Lock bit of `locked` in `keys`.
pub const CAPS_LOCK: u32 = 1;

/// The Num Lock bit of `locked` in `keys`.
pub const NUM_LOCK: u32 = 2;

// the bits of a pane's `flags` in `tab`
pub const PINNED: u32 = 1;
pub const SCRATCH: u32 = 2;
pub const CAPTURES: u32 = 4;
pub const INPUT: u32 = 8;
pub const RESTARTABLE: u32 = 16;

/// How long a side with unsent messages waits before trying the socket again.
pub const OUTBOX_RETRY: Duration = Duration::from_millis(5);

// linux evdev codes, from <linux/input-event-codes.h>
pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;
pub const KEY_LEFTCTRL: u32 = 29;
pub const KEY_LEFTSHIFT: u32 = 42;
pub const KEY_LEFTALT: u32 = 56;
pub const KEY_LEFTMETA: u32 = 125;

const MAX_MESSAGE_LEN: usize = 1 << 20;
const MAX_FDS_PER_SEND: usize = 28;

const FD_SPACE: usize = rustix::cmsg_space!(ScmRights(MAX_FDS_PER_SEND));
const RECEIVE_CHUNK: usize = 64 * 1024;

// rustix 0.38 has no name for MSG_CTRUNC; these are its
// values in <bits/socket.h> on every Linux architecture
// and in <sys/socket.h> on macOS
#[cfg(target_os = "linux")]
const MSG_CTRUNC: u32 = 0x8;
#[cfg(target_os = "macos")]
const MSG_CTRUNC: u32 = 0x20;

#[cfg(target_os = "linux")]
const SEND_FLAGS: SendFlags = SendFlags::DONTWAIT.union(SendFlags::NOSIGNAL);
#[cfg(target_os = "linux")]
const RECEIVE_FLAGS: RecvFlags = RecvFlags::DONTWAIT.union(RecvFlags::CMSG_CLOEXEC);

// macOS has neither MSG_NOSIGNAL nor MSG_CMSG_CLOEXEC; a
// viewer there talks to a server on another machine and
// passes no fds
#[cfg(target_os = "macos")]
const SEND_FLAGS: SendFlags = SendFlags::DONTWAIT;
#[cfg(target_os = "macos")]
const RECEIVE_FLAGS: RecvFlags = RecvFlags::DONTWAIT;

/// A message from a viewer to the server.
#[derive(Debug)]
pub enum ViewerMessage {
    Error {
        message: String,
    },
    Hello {
        version: u32,
        transport: u32,
        width: u32,
        height: u32,
        scale: u32,
    },
    Formats {
        formats: Vec<Format>,
    },
    Resize {
        width: u32,
        height: u32,
        scale: u32,
    },
    BufferFailed {
        pane: u32,
        id: u32,
    },
    Release {
        pane: u32,
        id: u32,
        fence: Option<OwnedFd>,
    },
    Ready {
        pane: u32,
    },
    Key {
        time: u32,
        keycode: u32,
        pressed: bool,
    },
    Keys {
        locked: u32,
        keycodes: Vec<u32>,
    },
    KeysReleased,
    Pointer {
        time: u32,
        pane: u32,
        x: f64,
        y: f64,
    },
    Button {
        time: u32,
        pane: u32,
        button: u32,
        pressed: bool,
    },
    Scroll(Scroll),
    Offer {
        selection: Selection,
        serial: u32,
        seen: u32,
        mimes: Vec<String>,
    },
    Cleared {
        selection: Selection,
        serial: u32,
    },
    Request {
        selection: Selection,
        serial: u32,
        mime: String,
        fd: OwnedFd,
    },
    List,
    Repeat {
        rate: u32,
        delay: u32,
    },
    PointerLeft,
    Cells {
        width: u32,
        height: u32,
        columns: u32,
        rows: u32,
    },
    Layout(Layout),
    ClosePane {
        pane: u32,
    },
    NewPane {
        pane: u32,
    },
    NewPaneTab {
        pane: u32,
    },
    Restart {
        pane: u32,
    },
    SetFlag {
        pane: u32,
        flag: u32,
        on: bool,
    },
    RenamePane {
        pane: u32,
        name: String,
    },
    Launch {
        workspace: u32,
        args: Vec<String>,
    },
    Chord {
        chord: Chord,
    },
    NewTab {
        workspace: u32,
    },
    ShowTab {
        tab: u32,
    },
    RenameTab {
        tab: u32,
        name: String,
    },
    CloseTab {
        tab: u32,
    },
    ShowWorkspace {
        workspace: u32,
    },
    NewWorkspace {
        cwd: String,
    },
    RenameWorkspace {
        workspace: u32,
        name: String,
    },
    MoveWorkspace {
        workspace: u32,
        index: u32,
    },
    ChangeDirectory {
        workspace: u32,
        cwd: String,
    },
    Sleep {
        workspace: u32,
        asleep: bool,
    },
    CloseWorkspace {
        workspace: u32,
    },
    ClearAgents {
        workspace: u32,
    },
    GroupWorkspace {
        workspace: u32,
        group: u32,
    },
    NewGroup {
        name: String,
    },
    RenameGroup {
        group: u32,
        name: String,
    },
    FoldGroup {
        group: u32,
        folded: bool,
    },
    MoveGroup {
        group: u32,
        index: u32,
    },
    DeleteGroup {
        group: u32,
    },
    SleepGroup {
        group: u32,
        asleep: bool,
    },
    Answer {
        request: u32,
        answer: Answer,
    },
    Settings {
        follow_pointer: bool,
        side_buttons: bool,
    },
    Sidebar {
        open: bool,
    },
    Refresh {
        millihertz: u32,
    },
}

/// A message from the server to a viewer.
#[derive(Debug)]
pub enum ServerMessage {
    Error {
        message: String,
    },
    Welcome {
        version: u32,
    },
    Buffer {
        pane: u32,
        id: u32,
        width: u32,
        height: u32,
        format: u32,
        modifier: u64,
        planes: Vec<Plane>,
    },
    Forget {
        pane: u32,
        id: u32,
    },
    Frame {
        pane: u32,
        id: u32,
        fence: Option<OwnedFd>,
    },
    CursorShape {
        shape: String,
    },
    CursorHidden,
    Offer {
        selection: Selection,
        serial: u32,
        mimes: Vec<String>,
    },
    Cleared {
        selection: Selection,
        serial: u32,
    },
    Request {
        selection: Selection,
        serial: u32,
        mime: String,
        fd: OwnedFd,
    },
    Showing {
        id: u32,
    },
    Close {
        message: String,
    },
    Listing {
        workspaces: Vec<Listed>,
    },
    Groups {
        groups: Vec<Group>,
    },
    Workspace(Workspace),
    WorkspaceClosed {
        id: u32,
    },
    Order {
        ids: Vec<u32>,
    },
    Tab(Tab),
    TabClosed {
        id: u32,
    },
    Title {
        pane: u32,
        title: String,
    },
    Agents {
        workspace: u32,
        agents: Vec<Agent>,
    },
    Point {
        workspace: u32,
        pane: u32,
        age: u32,
        note: String,
    },
    Recordings {
        recordings: Vec<Recording>,
    },
    Driven {
        pane: u32,
        age: u32,
        label: String,
    },
    Consent(Consent),
    Settings {
        follow_pointer: bool,
        side_buttons: bool,
    },
    Sidebar {
        open: bool,
    },
}

/// A DRM fourcc and modifier the viewer's host can import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub format: u32,
    pub modifier: u64,
}

/// A selection that crosses between server and viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    Clipboard,
    Primary,
}

/// A clipboard chord the viewer passes to the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chord {
    Copy,
    Paste,
    Cut,
}

/// A person's answer to a consent request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// Allow once, or allow a request that offers no more.
    Once,

    /// Allow, and accept captures or input from then on.
    Accept,
    Deny,
}

/// One plane of a dmabuf.
#[derive(Debug)]
pub struct Plane {
    pub fd: OwnedFd,
    pub offset: u32,
    pub stride: u32,
}

/// One axis of a pointer scroll over a pane, as `scroll` carries it.
#[derive(Debug, Clone, PartialEq)]
pub struct Scroll {
    pub time: u32,
    pub pane: u32,
    pub source: u32,
    pub axis: u32,
    pub amount: f64,
    pub steps: i32,
    pub stop: bool,
    pub inverted: bool,
}

/// A workspace as `listing` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub id: u32,
    pub name: String,
    pub cwd: String,
    pub panes: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub id: u32,
    pub name: String,
    pub folded: bool,
}

/// A workspace as `workspace` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    pub id: u32,
    pub name: String,
    pub cwd: String,
    pub branch: String,
    pub group: u32,
    pub asleep: bool,

    /// The tab the workspace shows.
    pub tab: u32,
    pub tabs: Vec<u32>,
}

/// One node of a tab's tree, which `tab` and `layout` list in preorder.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Node {
    Pane(u32),

    /// A split whose first child takes `ratio` of the room, followed by
    /// the first child's subtree and then the second's.
    Split {
        axis: Axis,
        ratio: f32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    /// Side by side, the first child on the left.
    Horizontal,

    /// One above the other, the first child on top.
    Vertical,
}

/// A tab and its tree of panes, as `tab` describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Tab {
    pub id: u32,
    pub workspace: u32,

    /// The serial of the newest `layout` for this tab from this viewer that
    /// the server has handled, or 0.
    pub seen: u32,
    pub name: String,
    pub focused: u32,
    pub zoom: u32,
    pub float: Float,
    pub nodes: Vec<Node>,
    pub panes: Vec<TabPane>,
}

/// The pane floating over a tab's split, 0 for none, and the size in cells
/// asked for it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Float {
    pub pane: u32,
    pub columns: u32,
    pub rows: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabPane {
    pub id: u32,
    pub name: String,
    pub flags: u32,

    /// The app id a pinned pane with no client waits for, or empty.
    pub waiting: String,

    /// The index of the pane tab the pane shows.
    pub shown: u32,

    /// The text on each pane tab's pill.
    pub labels: Vec<String>,
}

/// A tab's tree as the viewer has it, as `layout` carries it.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub serial: u32,
    pub tab: u32,
    pub focused: u32,
    pub zoom: u32,
    pub float: Float,
    pub nodes: Vec<Node>,
    pub panes: Vec<LayoutPane>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutPane {
    pub id: u32,

    /// The index of the pane tab the pane shows.
    pub shown: u32,
}

/// One agent of a workspace, as `agents` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    pub name: String,
    pub pane: u32,
    pub state: u32,
    pub dim: u32,
    pub age: u32,
    pub message: String,
    pub model: String,
    pub context_used: u64,
    pub context_limit: u64,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub subagents: Vec<Subagent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subagent {
    pub name: String,
    pub activity: String,
    pub state: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recording {
    pub pane: u32,
    pub age: u32,
}

/// The consent request waiting for an answer, as `consent` describes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Consent {
    pub request: u32,
    pub kind: u32,
    pub pane: u32,
    pub question: String,
    pub detail: String,
    pub path: String,
}

/// A failure to encode, decode or move messages.
#[derive(Debug)]
pub enum Error {
    UnknownOpcode(u16),
    BadLength(u32),
    TooLong(usize),
    TooManyFds(usize),
    Flags(u8),
    Malformed,
    MissingFds,
    TruncatedFds,
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::UnknownOpcode(opcode) => write!(f, "unknown opcode {opcode}"),
            Error::BadLength(len) => write!(f, "bad message length {len}"),
            Error::TooLong(len) => write!(f, "message of {len} bytes is over 1 MiB"),
            Error::TooManyFds(count) => write!(f, "message carries {count} fds"),
            Error::Flags(flags) => write!(f, "nonzero flags {flags:#x}"),
            Error::Malformed => write!(f, "malformed message"),
            Error::MissingFds => write!(f, "message arrived without its fds"),
            Error::TruncatedFds => write!(f, "fds were truncated"),
            Error::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for Error {}

impl ViewerMessage {
    /// Append the message's bytes to `bytes` and its fds, in argument order, to `fds`.
    ///
    /// # Errors
    ///
    /// When the message is over 1 MiB or carries more than 28 fds. Nothing is appended then.
    pub fn encode(self, bytes: &mut Vec<u8>, fds: &mut Vec<OwnedFd>) -> Result<(), Error> {
        let mut w = Writer::new(bytes, fds);
        let opcode = match self {
            ViewerMessage::Error { message } => {
                w.string(&message);
                0
            }
            ViewerMessage::Hello {
                version,
                transport,
                width,
                height,
                scale,
            } => {
                w.u32(version);
                w.u32(transport);
                w.u32(width);
                w.u32(height);
                w.u32(scale);
                1
            }
            ViewerMessage::Formats { formats } => {
                w.count(formats.len());
                for format in formats {
                    w.u32(format.format);
                    w.u64(format.modifier);
                }
                2
            }
            ViewerMessage::Resize {
                width,
                height,
                scale,
            } => {
                w.u32(width);
                w.u32(height);
                w.u32(scale);
                3
            }
            ViewerMessage::BufferFailed { pane, id } => {
                w.u32(pane);
                w.u32(id);
                4
            }
            ViewerMessage::Release { pane, id, fence } => {
                w.u32(pane);
                w.u32(id);
                w.fence(fence);
                5
            }
            ViewerMessage::Ready { pane } => {
                w.u32(pane);
                6
            }
            ViewerMessage::Key {
                time,
                keycode,
                pressed,
            } => {
                w.u32(time);
                w.u32(keycode);
                w.bool(pressed);
                7
            }
            ViewerMessage::Keys { locked, keycodes } => {
                w.u32(locked);
                w.count(keycodes.len());
                for keycode in keycodes {
                    w.u32(keycode);
                }
                8
            }
            ViewerMessage::KeysReleased => 9,
            ViewerMessage::Pointer { time, pane, x, y } => {
                w.u32(time);
                w.u32(pane);
                w.fixed(x);
                w.fixed(y);
                10
            }
            ViewerMessage::Button {
                time,
                pane,
                button,
                pressed,
            } => {
                w.u32(time);
                w.u32(pane);
                w.u32(button);
                w.bool(pressed);
                11
            }
            ViewerMessage::Scroll(Scroll {
                time,
                pane,
                source,
                axis,
                amount,
                steps,
                stop,
                inverted,
            }) => {
                w.u32(time);
                w.u32(pane);
                w.u32(source);
                w.u32(axis);
                w.fixed(amount);
                w.i32(steps);
                w.bool(stop);
                w.bool(inverted);
                12
            }
            ViewerMessage::Offer {
                selection,
                serial,
                seen,
                mimes,
            } => {
                w.selection(selection);
                w.u32(serial);
                w.u32(seen);
                w.strings(&mimes);
                13
            }
            ViewerMessage::Cleared { selection, serial } => {
                w.selection(selection);
                w.u32(serial);
                14
            }
            ViewerMessage::Request {
                selection,
                serial,
                mime,
                fd,
            } => {
                w.selection(selection);
                w.u32(serial);
                w.string(&mime);
                w.fd(fd);
                15
            }
            ViewerMessage::List => 16,
            ViewerMessage::Repeat { rate, delay } => {
                w.u32(rate);
                w.u32(delay);
                17
            }
            ViewerMessage::PointerLeft => 18,
            ViewerMessage::Cells {
                width,
                height,
                columns,
                rows,
            } => {
                w.u32(width);
                w.u32(height);
                w.u32(columns);
                w.u32(rows);
                19
            }
            ViewerMessage::Layout(layout) => {
                w.u32(layout.serial);
                w.u32(layout.tab);
                w.u32(layout.focused);
                w.u32(layout.zoom);
                w.float(layout.float);
                w.nodes(&layout.nodes);
                w.count(layout.panes.len());
                for pane in layout.panes {
                    w.u32(pane.id);
                    w.u32(pane.shown);
                }
                20
            }
            ViewerMessage::ClosePane { pane } => {
                w.u32(pane);
                21
            }
            ViewerMessage::NewPane { pane } => {
                w.u32(pane);
                22
            }
            ViewerMessage::NewPaneTab { pane } => {
                w.u32(pane);
                23
            }
            ViewerMessage::Restart { pane } => {
                w.u32(pane);
                24
            }
            ViewerMessage::SetFlag { pane, flag, on } => {
                w.u32(pane);
                w.u32(flag);
                w.bool(on);
                25
            }
            ViewerMessage::RenamePane { pane, name } => {
                w.u32(pane);
                w.string(&name);
                26
            }
            ViewerMessage::Launch { workspace, args } => {
                w.u32(workspace);
                w.strings(&args);
                27
            }
            ViewerMessage::Chord { chord } => {
                w.u32(chord as u32);
                28
            }
            ViewerMessage::NewTab { workspace } => {
                w.u32(workspace);
                29
            }
            ViewerMessage::ShowTab { tab } => {
                w.u32(tab);
                30
            }
            ViewerMessage::RenameTab { tab, name } => {
                w.u32(tab);
                w.string(&name);
                31
            }
            ViewerMessage::CloseTab { tab } => {
                w.u32(tab);
                32
            }
            ViewerMessage::ShowWorkspace { workspace } => {
                w.u32(workspace);
                33
            }
            ViewerMessage::NewWorkspace { cwd } => {
                w.string(&cwd);
                34
            }
            ViewerMessage::RenameWorkspace { workspace, name } => {
                w.u32(workspace);
                w.string(&name);
                35
            }
            ViewerMessage::MoveWorkspace { workspace, index } => {
                w.u32(workspace);
                w.u32(index);
                36
            }
            ViewerMessage::ChangeDirectory { workspace, cwd } => {
                w.u32(workspace);
                w.string(&cwd);
                37
            }
            ViewerMessage::Sleep { workspace, asleep } => {
                w.u32(workspace);
                w.bool(asleep);
                38
            }
            ViewerMessage::CloseWorkspace { workspace } => {
                w.u32(workspace);
                39
            }
            ViewerMessage::ClearAgents { workspace } => {
                w.u32(workspace);
                40
            }
            ViewerMessage::GroupWorkspace { workspace, group } => {
                w.u32(workspace);
                w.u32(group);
                41
            }
            ViewerMessage::NewGroup { name } => {
                w.string(&name);
                42
            }
            ViewerMessage::RenameGroup { group, name } => {
                w.u32(group);
                w.string(&name);
                43
            }
            ViewerMessage::FoldGroup { group, folded } => {
                w.u32(group);
                w.bool(folded);
                44
            }
            ViewerMessage::MoveGroup { group, index } => {
                w.u32(group);
                w.u32(index);
                45
            }
            ViewerMessage::DeleteGroup { group } => {
                w.u32(group);
                46
            }
            ViewerMessage::SleepGroup { group, asleep } => {
                w.u32(group);
                w.bool(asleep);
                47
            }
            ViewerMessage::Answer { request, answer } => {
                w.u32(request);
                w.u32(answer as u32);
                48
            }
            ViewerMessage::Settings {
                follow_pointer,
                side_buttons,
            } => {
                w.bool(follow_pointer);
                w.bool(side_buttons);
                49
            }
            ViewerMessage::Sidebar { open } => {
                w.bool(open);
                50
            }
            ViewerMessage::Refresh { millihertz } => {
                w.u32(millihertz);
                51
            }
        };
        w.finish(opcode)
    }
}

impl ServerMessage {
    /// Append the message's bytes to `bytes` and its fds, in argument order, to `fds`.
    ///
    /// # Errors
    ///
    /// When the message is over 1 MiB or carries more than 28 fds. Nothing is appended then.
    pub fn encode(self, bytes: &mut Vec<u8>, fds: &mut Vec<OwnedFd>) -> Result<(), Error> {
        let mut w = Writer::new(bytes, fds);
        let opcode = match self {
            ServerMessage::Error { message } => {
                w.string(&message);
                0
            }
            ServerMessage::Welcome { version } => {
                w.u32(version);
                1
            }
            ServerMessage::Buffer {
                pane,
                id,
                width,
                height,
                format,
                modifier,
                planes,
            } => {
                w.u32(pane);
                w.u32(id);
                w.u32(width);
                w.u32(height);
                w.u32(format);
                w.u64(modifier);
                w.count(planes.len());
                for plane in planes {
                    w.fd(plane.fd);
                    w.u32(plane.offset);
                    w.u32(plane.stride);
                }
                3
            }
            ServerMessage::Forget { pane, id } => {
                w.u32(pane);
                w.u32(id);
                4
            }
            ServerMessage::Frame { pane, id, fence } => {
                w.u32(pane);
                w.u32(id);
                w.fence(fence);
                5
            }
            ServerMessage::CursorShape { shape } => {
                w.string(&shape);
                6
            }
            ServerMessage::CursorHidden => 7,
            ServerMessage::Offer {
                selection,
                serial,
                mimes,
            } => {
                w.selection(selection);
                w.u32(serial);
                w.strings(&mimes);
                8
            }
            ServerMessage::Cleared { selection, serial } => {
                w.selection(selection);
                w.u32(serial);
                9
            }
            ServerMessage::Request {
                selection,
                serial,
                mime,
                fd,
            } => {
                w.selection(selection);
                w.u32(serial);
                w.string(&mime);
                w.fd(fd);
                10
            }
            ServerMessage::Showing { id } => {
                w.u32(id);
                12
            }
            ServerMessage::Close { message } => {
                w.string(&message);
                13
            }
            ServerMessage::Listing { workspaces } => {
                w.count(workspaces.len());
                for workspace in workspaces {
                    w.u32(workspace.id);
                    w.string(&workspace.name);
                    w.string(&workspace.cwd);
                    w.u32(workspace.panes);
                }
                14
            }
            ServerMessage::Groups { groups } => {
                w.count(groups.len());
                for group in groups {
                    w.u32(group.id);
                    w.string(&group.name);
                    w.bool(group.folded);
                }
                16
            }
            ServerMessage::Workspace(workspace) => {
                w.u32(workspace.id);
                w.string(&workspace.name);
                w.string(&workspace.cwd);
                w.string(&workspace.branch);
                w.u32(workspace.group);
                w.bool(workspace.asleep);
                w.u32(workspace.tab);
                w.ids(&workspace.tabs);
                17
            }
            ServerMessage::WorkspaceClosed { id } => {
                w.u32(id);
                18
            }
            ServerMessage::Order { ids } => {
                w.ids(&ids);
                19
            }
            ServerMessage::Tab(tab) => {
                w.u32(tab.id);
                w.u32(tab.workspace);
                w.u32(tab.seen);
                w.string(&tab.name);
                w.u32(tab.focused);
                w.u32(tab.zoom);
                w.float(tab.float);
                w.nodes(&tab.nodes);
                w.count(tab.panes.len());
                for pane in tab.panes {
                    w.u32(pane.id);
                    w.string(&pane.name);
                    w.u32(pane.flags);
                    w.string(&pane.waiting);
                    w.u32(pane.shown);
                    w.strings(&pane.labels);
                }
                20
            }
            ServerMessage::TabClosed { id } => {
                w.u32(id);
                21
            }
            ServerMessage::Title { pane, title } => {
                w.u32(pane);
                w.string(&title);
                22
            }
            ServerMessage::Agents { workspace, agents } => {
                w.u32(workspace);
                w.count(agents.len());
                for agent in agents {
                    w.string(&agent.name);
                    w.u32(agent.pane);
                    w.u32(agent.state);
                    w.u32(agent.dim);
                    w.u32(agent.age);
                    w.string(&agent.message);
                    w.string(&agent.model);
                    w.u64(agent.context_used);
                    w.u64(agent.context_limit);
                    w.u64(agent.tokens_in);
                    w.u64(agent.tokens_out);
                    w.count(agent.subagents.len());
                    for subagent in agent.subagents {
                        w.string(&subagent.name);
                        w.string(&subagent.activity);
                        w.u32(subagent.state);
                    }
                }
                23
            }
            ServerMessage::Point {
                workspace,
                pane,
                age,
                note,
            } => {
                w.u32(workspace);
                w.u32(pane);
                w.u32(age);
                w.string(&note);
                24
            }
            ServerMessage::Recordings { recordings } => {
                w.count(recordings.len());
                for recording in recordings {
                    w.u32(recording.pane);
                    w.u32(recording.age);
                }
                25
            }
            ServerMessage::Driven { pane, age, label } => {
                w.u32(pane);
                w.u32(age);
                w.string(&label);
                26
            }
            ServerMessage::Consent(consent) => {
                w.u32(consent.request);
                w.u32(consent.kind);
                w.u32(consent.pane);
                w.string(&consent.question);
                w.string(&consent.detail);
                w.string(&consent.path);
                27
            }
            ServerMessage::Settings {
                follow_pointer,
                side_buttons,
            } => {
                w.bool(follow_pointer);
                w.bool(side_buttons);
                28
            }
            ServerMessage::Sidebar { open } => {
                w.bool(open);
                29
            }
        };
        w.finish(opcode)
    }
}

struct Writer<'a> {
    bytes: &'a mut Vec<u8>,
    fds: &'a mut Vec<OwnedFd>,
    start: usize,
    fds_start: usize,
}

impl<'a> Writer<'a> {
    fn new(bytes: &'a mut Vec<u8>, fds: &'a mut Vec<OwnedFd>) -> Self {
        let start = bytes.len();
        let fds_start = fds.len();
        bytes.extend_from_slice(&[0; HEADER_LEN]);
        Writer {
            bytes,
            fds,
            start,
            fds_start,
        }
    }

    fn u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn i32(&mut self, value: i32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.u32(value as u32);
        self.u32((value >> 32) as u32);
    }

    fn f32(&mut self, value: f32) {
        self.u32(value.to_bits());
    }

    fn fixed(&mut self, value: f64) {
        self.i32((value * 256.0).round() as i32);
    }

    fn bool(&mut self, value: bool) {
        self.u32(value as u32);
    }

    fn count(&mut self, count: usize) {
        self.u32(count as u32);
    }

    fn selection(&mut self, selection: Selection) {
        self.u32(selection as u32);
    }

    fn string(&mut self, s: &str) {
        self.count(s.len());
        self.bytes.extend_from_slice(s.as_bytes());
        let padding = s.len().next_multiple_of(4) - s.len();
        self.bytes.extend_from_slice(&[0; 3][..padding]);
    }

    fn fd(&mut self, fd: OwnedFd) {
        self.fds.push(fd);
    }

    fn fence(&mut self, fence: Option<OwnedFd>) {
        self.bool(fence.is_some());
        if let Some(fd) = fence {
            self.fd(fd);
        }
    }

    fn strings(&mut self, strings: &[String]) {
        self.count(strings.len());
        for s in strings {
            self.string(s);
        }
    }

    fn ids(&mut self, ids: &[u32]) {
        self.count(ids.len());
        for &id in ids {
            self.u32(id);
        }
    }

    fn float(&mut self, float: Float) {
        self.u32(float.pane);
        self.u32(float.columns);
        self.u32(float.rows);
    }

    fn nodes(&mut self, nodes: &[Node]) {
        self.count(nodes.len());
        for &node in nodes {
            let (kind, value, ratio) = match node {
                Node::Pane(id) => (0, id, 0.0),
                Node::Split {
                    axis: Axis::Horizontal,
                    ratio,
                } => (1, 0, ratio),
                Node::Split {
                    axis: Axis::Vertical,
                    ratio,
                } => (2, 0, ratio),
            };
            self.u32(kind);
            self.u32(value);
            self.f32(ratio);
        }
    }

    fn finish(self, opcode: u16) -> Result<(), Error> {
        let len = self.bytes.len() - self.start;
        let fd_count = self.fds.len() - self.fds_start;
        let error = if len > MAX_MESSAGE_LEN {
            Error::TooLong(len)
        } else if fd_count > MAX_FDS_PER_SEND {
            Error::TooManyFds(fd_count)
        } else {
            let header = &mut self.bytes[self.start..self.start + HEADER_LEN];
            header[LENGTH..OPCODE].copy_from_slice(&(len as u32).to_le_bytes());
            header[OPCODE..FDS].copy_from_slice(&opcode.to_le_bytes());
            header[FDS] = fd_count as u8;
            header[FLAGS] = 0;
            return Ok(());
        };
        self.bytes.truncate(self.start);
        self.fds.truncate(self.fds_start);
        Err(error)
    }
}

/// Messages waiting to be written to a socket, with their fds.
#[derive(Default)]
pub struct Outbox {
    bytes: Vec<u8>,
    fds: Vec<OwnedFd>,
    written: usize,

    /// The offset of the first message whose fds have not been sent.
    next_header: usize,
}

impl Outbox {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_viewer_message(&mut self, message: ViewerMessage) -> Result<(), Error> {
        message.encode(&mut self.bytes, &mut self.fds)
    }

    pub fn push_server_message(&mut self, message: ServerMessage) -> Result<(), Error> {
        message.encode(&mut self.bytes, &mut self.fds)
    }

    pub fn is_empty(&self) -> bool {
        self.written == self.bytes.len()
    }

    /// Write as much as the socket takes without blocking, and return whether everything is sent.
    pub fn send(&mut self, stream: &UnixStream) -> io::Result<bool> {
        while self.written < self.bytes.len() {
            let mut end = self.bytes.len();
            let mut fd_count = 0;
            let mut header = self.next_header;
            while header < self.bytes.len() {
                let count = self.bytes[header + FDS] as usize;
                if fd_count + count > MAX_FDS_PER_SEND {
                    end = header;
                    break;
                }
                fd_count += count;
                header += read_u32(&self.bytes[header + LENGTH..]) as usize;
            }

            let fds: Vec<BorrowedFd> = self.fds[..fd_count].iter().map(|fd| fd.as_fd()).collect();
            let mut space = [0; FD_SPACE];
            let mut control = SendAncillaryBuffer::new(&mut space);
            if !fds.is_empty() {
                control.push(SendAncillaryMessage::ScmRights(&fds));
            }
            let result = rustix::net::sendmsg(
                stream,
                &[IoSlice::new(&self.bytes[self.written..end])],
                &mut control,
                SEND_FLAGS,
            );
            drop(fds);
            match result {
                Ok(n) => {
                    // note: a short write still carries every fd, so
                    //       the fds of messages past the written bytes
                    //       arrive ahead of their first byte, which the
                    //       receiver's queue accepts
                    self.fds.drain(..fd_count);
                    self.written += n;
                    self.next_header = header;
                }
                Err(Errno::INTR) => {}
                Err(Errno::AGAIN) => return Ok(false),
                Err(errno) => return Err(errno.into()),
            }
        }
        self.bytes.clear();
        self.fds.clear();
        self.written = 0;
        self.next_header = 0;
        Ok(true)
    }

    /// Send everything, waiting for the socket until `deadline` or forever with none, and return whether everything is sent.
    pub fn flush(&mut self, stream: &UnixStream, deadline: Option<Instant>) -> io::Result<bool> {
        while !self.send(stream)? {
            if !ready(stream, PollFlags::OUT, deadline) {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Whether `stream` became ready for `flags` before `deadline`, waiting forever with none.
fn ready(stream: &UnixStream, flags: PollFlags, deadline: Option<Instant>) -> bool {
    loop {
        let timeout = deadline.map_or(-1, |deadline| {
            let left = deadline.saturating_duration_since(Instant::now());
            left.as_millis().min(i32::MAX as u128) as i32
        });
        let mut fds = [PollFd::new(stream, flags)];
        match rustix::event::poll(&mut fds, timeout) {
            Err(Errno::INTR) => {}
            _ => return !fds[0].revents().is_empty(),
        }
    }
}

/// Received bytes and fds, from which complete messages are taken.
#[derive(Default)]
pub struct Decoder {
    bytes: Vec<u8>,
    start: usize,
    end: usize,
    fds: VecDeque<OwnedFd>,
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Read once from the socket without blocking, and return false when the peer has closed it.
    pub fn receive(&mut self, stream: &UnixStream) -> Result<bool, Error> {
        self.make_room(RECEIVE_CHUNK);
        let mut space = [0; FD_SPACE];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let result = loop {
            match rustix::net::recvmsg(
                stream,
                &mut [IoSliceMut::new(&mut self.bytes[self.end..])],
                &mut control,
                RECEIVE_FLAGS,
            ) {
                Err(Errno::INTR) => {}
                result => break result,
            }
        };
        for message in control.drain() {
            if let RecvAncillaryMessage::ScmRights(fds) = message {
                self.fds.extend(fds);
            }
        }
        match result {
            Ok(received) => {
                if received.flags.bits() & MSG_CTRUNC != 0 {
                    return Err(Error::TruncatedFds);
                }
                self.end += received.bytes;
                Ok(received.bytes > 0)
            }
            Err(Errno::AGAIN) => Ok(true),
            Err(errno) => Err(Error::Io(errno.into())),
        }
    }

    /// Wait until `deadline`, or forever with none, for the socket to be readable and read once if it is.
    pub fn wait(&mut self, stream: &UnixStream, deadline: Option<Instant>) -> Result<bool, Error> {
        if ready(stream, PollFlags::IN, deadline) {
            self.receive(stream)
        } else {
            Ok(true)
        }
    }

    fn make_room(&mut self, len: usize) {
        if self.start > 0 {
            self.bytes.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
        }
        if self.bytes.len() < self.end + len {
            self.bytes.resize(self.end + len, 0);
        }
    }

    fn next_message(&mut self) -> Result<Option<(u16, Args<'_>)>, Error> {
        let available = &self.bytes[self.start..self.end];
        if available.len() < HEADER_LEN {
            return Ok(None);
        }
        let len = read_u32(&available[LENGTH..]);
        let opcode = u16::from_le_bytes([available[OPCODE], available[OPCODE + 1]]);
        let fd_count = available[FDS] as usize;
        if (len as usize) < HEADER_LEN || !len.is_multiple_of(4) {
            return Err(Error::BadLength(len));
        }
        if len as usize > MAX_MESSAGE_LEN {
            return Err(Error::TooLong(len as usize));
        }
        if available[FLAGS] != 0 {
            return Err(Error::Flags(available[FLAGS]));
        }
        if fd_count > MAX_FDS_PER_SEND {
            return Err(Error::TooManyFds(fd_count));
        }
        if available.len() < len as usize {
            return Ok(None);
        }
        if self.fds.len() < fd_count {
            return Err(Error::MissingFds);
        }
        let args = Args {
            bytes: &available[HEADER_LEN..len as usize],
            fds: self.fds.drain(..fd_count).collect::<Vec<_>>().into_iter(),
        };
        self.start += len as usize;
        Ok(Some((opcode, args)))
    }

    /// Take the next complete message from a viewer, or None until one has arrived.
    pub fn next_viewer_message(&mut self) -> Result<Option<ViewerMessage>, Error> {
        let Some((opcode, mut a)) = self.next_message()? else {
            return Ok(None);
        };
        let message = match opcode {
            0 => ViewerMessage::Error {
                message: a.string()?,
            },
            1 => ViewerMessage::Hello {
                version: a.u32()?,
                transport: a.u32()?,
                width: a.u32()?,
                height: a.u32()?,
                scale: a.u32()?,
            },
            2 => {
                let count = a.count(12)?;
                let mut formats = Vec::with_capacity(count);
                for _ in 0..count {
                    formats.push(Format {
                        format: a.u32()?,
                        modifier: a.u64()?,
                    });
                }
                ViewerMessage::Formats { formats }
            }
            3 => ViewerMessage::Resize {
                width: a.u32()?,
                height: a.u32()?,
                scale: a.u32()?,
            },
            4 => ViewerMessage::BufferFailed {
                pane: a.u32()?,
                id: a.u32()?,
            },
            5 => ViewerMessage::Release {
                pane: a.u32()?,
                id: a.u32()?,
                fence: a.fence()?,
            },
            6 => ViewerMessage::Ready { pane: a.u32()? },
            7 => ViewerMessage::Key {
                time: a.u32()?,
                keycode: a.u32()?,
                pressed: a.bool()?,
            },
            8 => ViewerMessage::Keys {
                locked: a.u32()?,
                keycodes: a.ids()?,
            },
            9 => ViewerMessage::KeysReleased,
            10 => ViewerMessage::Pointer {
                time: a.u32()?,
                pane: a.u32()?,
                x: a.fixed()?,
                y: a.fixed()?,
            },
            11 => ViewerMessage::Button {
                time: a.u32()?,
                pane: a.u32()?,
                button: a.u32()?,
                pressed: a.bool()?,
            },
            12 => ViewerMessage::Scroll(Scroll {
                time: a.u32()?,
                pane: a.u32()?,
                source: a.u32()?,
                axis: a.u32()?,
                amount: a.fixed()?,
                steps: a.i32()?,
                stop: a.bool()?,
                inverted: a.bool()?,
            }),
            13 => ViewerMessage::Offer {
                selection: a.selection()?,
                serial: a.u32()?,
                seen: a.u32()?,
                mimes: a.strings()?,
            },
            14 => ViewerMessage::Cleared {
                selection: a.selection()?,
                serial: a.u32()?,
            },
            15 => ViewerMessage::Request {
                selection: a.selection()?,
                serial: a.u32()?,
                mime: a.string()?,
                fd: a.fd()?,
            },
            16 => ViewerMessage::List,
            17 => ViewerMessage::Repeat {
                rate: a.u32()?,
                delay: a.u32()?,
            },
            18 => ViewerMessage::PointerLeft,
            19 => ViewerMessage::Cells {
                width: a.u32()?,
                height: a.u32()?,
                columns: a.u32()?,
                rows: a.u32()?,
            },
            20 => {
                let serial = a.u32()?;
                let tab = a.u32()?;
                let focused = a.u32()?;
                let zoom = a.u32()?;
                let float = a.float()?;
                let nodes = a.nodes()?;
                let count = a.count(8)?;
                let mut panes = Vec::with_capacity(count);
                for _ in 0..count {
                    panes.push(LayoutPane {
                        id: a.u32()?,
                        shown: a.u32()?,
                    });
                }
                ViewerMessage::Layout(Layout {
                    serial,
                    tab,
                    focused,
                    zoom,
                    float,
                    nodes,
                    panes,
                })
            }
            21 => ViewerMessage::ClosePane { pane: a.u32()? },
            22 => ViewerMessage::NewPane { pane: a.u32()? },
            23 => ViewerMessage::NewPaneTab { pane: a.u32()? },
            24 => ViewerMessage::Restart { pane: a.u32()? },
            25 => ViewerMessage::SetFlag {
                pane: a.u32()?,
                flag: a.u32()?,
                on: a.bool()?,
            },
            26 => ViewerMessage::RenamePane {
                pane: a.u32()?,
                name: a.string()?,
            },
            27 => ViewerMessage::Launch {
                workspace: a.u32()?,
                args: a.strings()?,
            },
            28 => ViewerMessage::Chord {
                chord: match a.u32()? {
                    0 => Chord::Copy,
                    1 => Chord::Paste,
                    2 => Chord::Cut,
                    _ => return Err(Error::Malformed),
                },
            },
            29 => ViewerMessage::NewTab {
                workspace: a.u32()?,
            },
            30 => ViewerMessage::ShowTab { tab: a.u32()? },
            31 => ViewerMessage::RenameTab {
                tab: a.u32()?,
                name: a.string()?,
            },
            32 => ViewerMessage::CloseTab { tab: a.u32()? },
            33 => ViewerMessage::ShowWorkspace {
                workspace: a.u32()?,
            },
            34 => ViewerMessage::NewWorkspace { cwd: a.string()? },
            35 => ViewerMessage::RenameWorkspace {
                workspace: a.u32()?,
                name: a.string()?,
            },
            36 => ViewerMessage::MoveWorkspace {
                workspace: a.u32()?,
                index: a.u32()?,
            },
            37 => ViewerMessage::ChangeDirectory {
                workspace: a.u32()?,
                cwd: a.string()?,
            },
            38 => ViewerMessage::Sleep {
                workspace: a.u32()?,
                asleep: a.bool()?,
            },
            39 => ViewerMessage::CloseWorkspace {
                workspace: a.u32()?,
            },
            40 => ViewerMessage::ClearAgents {
                workspace: a.u32()?,
            },
            41 => ViewerMessage::GroupWorkspace {
                workspace: a.u32()?,
                group: a.u32()?,
            },
            42 => ViewerMessage::NewGroup { name: a.string()? },
            43 => ViewerMessage::RenameGroup {
                group: a.u32()?,
                name: a.string()?,
            },
            44 => ViewerMessage::FoldGroup {
                group: a.u32()?,
                folded: a.bool()?,
            },
            45 => ViewerMessage::MoveGroup {
                group: a.u32()?,
                index: a.u32()?,
            },
            46 => ViewerMessage::DeleteGroup { group: a.u32()? },
            47 => ViewerMessage::SleepGroup {
                group: a.u32()?,
                asleep: a.bool()?,
            },
            48 => ViewerMessage::Answer {
                request: a.u32()?,
                answer: match a.u32()? {
                    0 => Answer::Once,
                    1 => Answer::Accept,
                    2 => Answer::Deny,
                    _ => return Err(Error::Malformed),
                },
            },
            49 => ViewerMessage::Settings {
                follow_pointer: a.bool()?,
                side_buttons: a.bool()?,
            },
            50 => ViewerMessage::Sidebar { open: a.bool()? },
            51 => ViewerMessage::Refresh {
                millihertz: a.u32()?,
            },
            _ => return Err(Error::UnknownOpcode(opcode)),
        };
        a.finish()?;
        Ok(Some(message))
    }

    /// Take the next complete message from the server, or None until one has arrived.
    pub fn next_server_message(&mut self) -> Result<Option<ServerMessage>, Error> {
        let Some((opcode, mut a)) = self.next_message()? else {
            return Ok(None);
        };
        let message = match opcode {
            0 => ServerMessage::Error {
                message: a.string()?,
            },
            1 => ServerMessage::Welcome { version: a.u32()? },
            3 => {
                let pane = a.u32()?;
                let id = a.u32()?;
                let width = a.u32()?;
                let height = a.u32()?;
                let format = a.u32()?;
                let modifier = a.u64()?;
                let count = a.count(8)?;
                let mut planes = Vec::with_capacity(count);
                for _ in 0..count {
                    planes.push(Plane {
                        fd: a.fd()?,
                        offset: a.u32()?,
                        stride: a.u32()?,
                    });
                }
                ServerMessage::Buffer {
                    pane,
                    id,
                    width,
                    height,
                    format,
                    modifier,
                    planes,
                }
            }
            4 => ServerMessage::Forget {
                pane: a.u32()?,
                id: a.u32()?,
            },
            5 => ServerMessage::Frame {
                pane: a.u32()?,
                id: a.u32()?,
                fence: a.fence()?,
            },
            6 => ServerMessage::CursorShape { shape: a.string()? },
            7 => ServerMessage::CursorHidden,
            8 => ServerMessage::Offer {
                selection: a.selection()?,
                serial: a.u32()?,
                mimes: a.strings()?,
            },
            9 => ServerMessage::Cleared {
                selection: a.selection()?,
                serial: a.u32()?,
            },
            10 => ServerMessage::Request {
                selection: a.selection()?,
                serial: a.u32()?,
                mime: a.string()?,
                fd: a.fd()?,
            },
            12 => ServerMessage::Showing { id: a.u32()? },
            13 => ServerMessage::Close {
                message: a.string()?,
            },
            14 => {
                let count = a.count(16)?;
                let mut workspaces = Vec::with_capacity(count);
                for _ in 0..count {
                    workspaces.push(Listed {
                        id: a.u32()?,
                        name: a.string()?,
                        cwd: a.string()?,
                        panes: a.u32()?,
                    });
                }
                ServerMessage::Listing { workspaces }
            }
            16 => {
                let count = a.count(12)?;
                let mut groups = Vec::with_capacity(count);
                for _ in 0..count {
                    groups.push(Group {
                        id: a.u32()?,
                        name: a.string()?,
                        folded: a.bool()?,
                    });
                }
                ServerMessage::Groups { groups }
            }
            17 => ServerMessage::Workspace(Workspace {
                id: a.u32()?,
                name: a.string()?,
                cwd: a.string()?,
                branch: a.string()?,
                group: a.u32()?,
                asleep: a.bool()?,
                tab: a.u32()?,
                tabs: a.ids()?,
            }),
            18 => ServerMessage::WorkspaceClosed { id: a.u32()? },
            19 => ServerMessage::Order { ids: a.ids()? },
            20 => {
                let id = a.u32()?;
                let workspace = a.u32()?;
                let seen = a.u32()?;
                let name = a.string()?;
                let focused = a.u32()?;
                let zoom = a.u32()?;
                let float = a.float()?;
                let nodes = a.nodes()?;
                let count = a.count(24)?;
                let mut panes = Vec::with_capacity(count);
                for _ in 0..count {
                    panes.push(TabPane {
                        id: a.u32()?,
                        name: a.string()?,
                        flags: a.u32()?,
                        waiting: a.string()?,
                        shown: a.u32()?,
                        labels: a.strings()?,
                    });
                }
                ServerMessage::Tab(Tab {
                    id,
                    workspace,
                    seen,
                    name,
                    focused,
                    zoom,
                    float,
                    nodes,
                    panes,
                })
            }
            21 => ServerMessage::TabClosed { id: a.u32()? },
            22 => ServerMessage::Title {
                pane: a.u32()?,
                title: a.string()?,
            },
            23 => {
                let workspace = a.u32()?;
                let count = a.count(64)?;
                let mut agents = Vec::with_capacity(count);
                for _ in 0..count {
                    let name = a.string()?;
                    let pane = a.u32()?;
                    let state = a.u32()?;
                    let dim = a.u32()?;
                    let age = a.u32()?;
                    let message = a.string()?;
                    let model = a.string()?;
                    let context_used = a.u64()?;
                    let context_limit = a.u64()?;
                    let tokens_in = a.u64()?;
                    let tokens_out = a.u64()?;
                    let count = a.count(12)?;
                    let mut subagents = Vec::with_capacity(count);
                    for _ in 0..count {
                        subagents.push(Subagent {
                            name: a.string()?,
                            activity: a.string()?,
                            state: a.u32()?,
                        });
                    }
                    agents.push(Agent {
                        name,
                        pane,
                        state,
                        dim,
                        age,
                        message,
                        model,
                        context_used,
                        context_limit,
                        tokens_in,
                        tokens_out,
                        subagents,
                    });
                }
                ServerMessage::Agents { workspace, agents }
            }
            24 => ServerMessage::Point {
                workspace: a.u32()?,
                pane: a.u32()?,
                age: a.u32()?,
                note: a.string()?,
            },
            25 => {
                let count = a.count(8)?;
                let mut recordings = Vec::with_capacity(count);
                for _ in 0..count {
                    recordings.push(Recording {
                        pane: a.u32()?,
                        age: a.u32()?,
                    });
                }
                ServerMessage::Recordings { recordings }
            }
            26 => ServerMessage::Driven {
                pane: a.u32()?,
                age: a.u32()?,
                label: a.string()?,
            },
            27 => ServerMessage::Consent(Consent {
                request: a.u32()?,
                kind: a.u32()?,
                pane: a.u32()?,
                question: a.string()?,
                detail: a.string()?,
                path: a.string()?,
            }),
            28 => ServerMessage::Settings {
                follow_pointer: a.bool()?,
                side_buttons: a.bool()?,
            },
            29 => ServerMessage::Sidebar { open: a.bool()? },
            _ => return Err(Error::UnknownOpcode(opcode)),
        };
        a.finish()?;
        Ok(Some(message))
    }
}

/// The arguments of one message, with the fds its header counted.
struct Args<'a> {
    bytes: &'a [u8],
    fds: std::vec::IntoIter<OwnedFd>,
}

impl<'a> Args<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], Error> {
        if len > self.bytes.len() {
            return Err(Error::Malformed);
        }
        let (taken, rest) = self.bytes.split_at(len);
        self.bytes = rest;
        Ok(taken)
    }

    fn u32(&mut self) -> Result<u32, Error> {
        Ok(read_u32(self.take(4)?))
    }

    fn i32(&mut self) -> Result<i32, Error> {
        Ok(self.u32()? as i32)
    }

    fn u64(&mut self) -> Result<u64, Error> {
        let low = self.u32()? as u64;
        let high = self.u32()? as u64;
        Ok(low | high << 32)
    }

    fn f32(&mut self) -> Result<f32, Error> {
        Ok(f32::from_bits(self.u32()?))
    }

    fn fixed(&mut self) -> Result<f64, Error> {
        Ok(self.i32()? as f64 / 256.0)
    }

    fn ids(&mut self) -> Result<Vec<u32>, Error> {
        let count = self.count(4)?;
        let mut ids = Vec::with_capacity(count);
        for _ in 0..count {
            ids.push(self.u32()?);
        }
        Ok(ids)
    }

    fn float(&mut self) -> Result<Float, Error> {
        Ok(Float {
            pane: self.u32()?,
            columns: self.u32()?,
            rows: self.u32()?,
        })
    }

    fn nodes(&mut self) -> Result<Vec<Node>, Error> {
        let count = self.count(12)?;
        let mut nodes = Vec::with_capacity(count);
        for _ in 0..count {
            let (kind, value, ratio) = (self.u32()?, self.u32()?, self.f32()?);
            nodes.push(match kind {
                0 => Node::Pane(value),
                1 => Node::Split {
                    axis: Axis::Horizontal,
                    ratio,
                },
                2 => Node::Split {
                    axis: Axis::Vertical,
                    ratio,
                },
                _ => return Err(Error::Malformed),
            });
        }
        Ok(nodes)
    }

    fn bool(&mut self) -> Result<bool, Error> {
        match self.u32()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::Malformed),
        }
    }

    fn selection(&mut self) -> Result<Selection, Error> {
        match self.u32()? {
            0 => Ok(Selection::Clipboard),
            1 => Ok(Selection::Primary),
            _ => Err(Error::Malformed),
        }
    }

    /// Read an element count, rejecting one whose elements of
    /// at least `min_size` bytes could not fit in what is left.
    fn count(&mut self, min_size: usize) -> Result<usize, Error> {
        let count = self.u32()? as usize;
        if count * min_size > self.bytes.len() {
            return Err(Error::Malformed);
        }
        Ok(count)
    }

    fn string(&mut self) -> Result<String, Error> {
        let len = self.u32()? as usize;
        let padded = self.take(len.next_multiple_of(4))?;
        let s = std::str::from_utf8(&padded[..len]).map_err(|_| Error::Malformed)?;
        Ok(s.to_owned())
    }

    fn strings(&mut self) -> Result<Vec<String>, Error> {
        let count = self.count(4)?;
        let mut strings = Vec::with_capacity(count);
        for _ in 0..count {
            strings.push(self.string()?);
        }
        Ok(strings)
    }

    fn fd(&mut self) -> Result<OwnedFd, Error> {
        self.fds.next().ok_or(Error::Malformed)
    }

    fn fence(&mut self) -> Result<Option<OwnedFd>, Error> {
        if self.bool()? {
            Ok(Some(self.fd()?))
        } else {
            Ok(None)
        }
    }

    fn finish(mut self) -> Result<(), Error> {
        if !self.bytes.is_empty() || self.fds.next().is_some() {
            return Err(Error::Malformed);
        }
        Ok(())
    }
}

fn read_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;

    fn pipe() -> (std::io::PipeReader, OwnedFd) {
        let (reader, writer) = std::io::pipe().unwrap();
        (reader, writer.into())
    }

    fn fd() -> OwnedFd {
        pipe().1
    }

    impl Decoder {
        fn push_bytes(&mut self, data: &[u8]) {
            self.make_room(data.len());
            self.bytes[self.end..self.end + data.len()].copy_from_slice(data);
            self.end += data.len();
        }

        fn push_fd(&mut self, fd: OwnedFd) {
            self.fds.push_back(fd);
        }
    }

    fn nodes() -> Vec<Node> {
        vec![
            Node::Split {
                axis: Axis::Horizontal,
                ratio: 0.5,
            },
            Node::Pane(3),
            Node::Split {
                axis: Axis::Vertical,
                ratio: 0.3333,
            },
            Node::Pane(4),
            Node::Pane(9),
        ]
    }

    fn viewer_messages() -> Vec<ViewerMessage> {
        vec![
            ViewerMessage::Error {
                message: "it broke".into(),
            },
            ViewerMessage::Hello {
                version: 2,
                transport: 0,
                width: 1280,
                height: 800,
                scale: 150,
            },
            ViewerMessage::Formats {
                formats: vec![
                    Format {
                        format: 0x34325241,
                        modifier: 0,
                    },
                    Format {
                        format: 0x34325258,
                        modifier: 0x0100_0000_0000_0002,
                    },
                ],
            },
            ViewerMessage::Resize {
                width: 640,
                height: 480,
                scale: 120,
            },
            ViewerMessage::BufferFailed { pane: 3, id: 7 },
            ViewerMessage::Release {
                pane: 3,
                id: 2,
                fence: None,
            },
            ViewerMessage::Release {
                pane: 4,
                id: 3,
                fence: Some(fd()),
            },
            ViewerMessage::Ready { pane: 9 },
            ViewerMessage::Key {
                time: 1000,
                keycode: 30,
                pressed: true,
            },
            ViewerMessage::Keys {
                locked: 2,
                keycodes: vec![29, 42],
            },
            ViewerMessage::KeysReleased,
            ViewerMessage::Pointer {
                time: 1001,
                pane: 3,
                x: -1.5,
                y: 1000.25,
            },
            ViewerMessage::Button {
                time: 1002,
                pane: 3,
                button: 0x110,
                pressed: false,
            },
            ViewerMessage::Scroll(Scroll {
                time: 1003,
                pane: 4,
                source: 1,
                axis: 0,
                amount: -12.75,
                steps: -120,
                stop: false,
                inverted: true,
            }),
            ViewerMessage::Offer {
                selection: Selection::Clipboard,
                serial: 4,
                seen: 2,
                mimes: vec!["text/plain".into(), "UTF8_STRING".into(), "".into()],
            },
            ViewerMessage::Cleared {
                selection: Selection::Primary,
                serial: 5,
            },
            ViewerMessage::Request {
                selection: Selection::Clipboard,
                serial: 9,
                mime: "text/plain;charset=utf-8".into(),
                fd: fd(),
            },
            ViewerMessage::List,
            ViewerMessage::Repeat {
                rate: 25,
                delay: 600,
            },
            ViewerMessage::PointerLeft,
            ViewerMessage::Cells {
                width: 9,
                height: 18,
                columns: 200,
                rows: 58,
            },
            ViewerMessage::Layout(Layout {
                serial: 12,
                tab: 2,
                focused: 4,
                zoom: 0,
                float: Float {
                    pane: 9,
                    columns: 120,
                    rows: 34,
                },
                nodes: nodes(),
                panes: vec![
                    LayoutPane { id: 3, shown: 0 },
                    LayoutPane { id: 4, shown: 1 },
                    LayoutPane { id: 9, shown: 0 },
                ],
            }),
            ViewerMessage::ClosePane { pane: 3 },
            ViewerMessage::NewPane { pane: 4 },
            ViewerMessage::NewPaneTab { pane: 9 },
            ViewerMessage::Restart { pane: 3 },
            ViewerMessage::SetFlag {
                pane: 4,
                flag: SCRATCH,
                on: true,
            },
            ViewerMessage::RenamePane {
                pane: 4,
                name: "logs".into(),
            },
            ViewerMessage::Launch {
                workspace: 1,
                args: vec!["ghostty".into(), "-e".into(), "htop".into()],
            },
            ViewerMessage::Chord { chord: Chord::Copy },
            ViewerMessage::Chord {
                chord: Chord::Paste,
            },
            ViewerMessage::Chord { chord: Chord::Cut },
            ViewerMessage::NewTab { workspace: 1 },
            ViewerMessage::ShowTab { tab: 2 },
            ViewerMessage::RenameTab {
                tab: 2,
                name: "".into(),
            },
            ViewerMessage::CloseTab { tab: 5 },
            ViewerMessage::ShowWorkspace { workspace: 6 },
            ViewerMessage::NewWorkspace {
                cwd: "/srv/naïve".into(),
            },
            ViewerMessage::RenameWorkspace {
                workspace: 6,
                name: "docs".into(),
            },
            ViewerMessage::MoveWorkspace {
                workspace: 6,
                index: 0,
            },
            ViewerMessage::ChangeDirectory {
                workspace: 6,
                cwd: "/tmp".into(),
            },
            ViewerMessage::Sleep {
                workspace: 6,
                asleep: true,
            },
            ViewerMessage::CloseWorkspace { workspace: 7 },
            ViewerMessage::ClearAgents { workspace: 1 },
            ViewerMessage::GroupWorkspace {
                workspace: 6,
                group: 0,
            },
            ViewerMessage::NewGroup {
                name: "work".into(),
            },
            ViewerMessage::RenameGroup {
                group: 2,
                name: "play".into(),
            },
            ViewerMessage::FoldGroup {
                group: 2,
                folded: true,
            },
            ViewerMessage::MoveGroup { group: 2, index: 1 },
            ViewerMessage::DeleteGroup { group: 2 },
            ViewerMessage::SleepGroup {
                group: 3,
                asleep: false,
            },
            ViewerMessage::Answer {
                request: 1,
                answer: Answer::Once,
            },
            ViewerMessage::Answer {
                request: 2,
                answer: Answer::Accept,
            },
            ViewerMessage::Answer {
                request: 3,
                answer: Answer::Deny,
            },
            ViewerMessage::Settings {
                follow_pointer: true,
                side_buttons: false,
            },
            ViewerMessage::Sidebar { open: false },
            ViewerMessage::Refresh {
                millihertz: 119_991,
            },
        ]
    }

    fn server_messages() -> Vec<ServerMessage> {
        vec![
            ServerMessage::Error {
                message: "unknown opcode".into(),
            },
            ServerMessage::Welcome { version: 2 },
            ServerMessage::Buffer {
                pane: 3,
                id: 1,
                width: 1920,
                height: 1200,
                format: 0x34325241,
                modifier: 0x0100_0000_0000_0002,
                planes: vec![
                    Plane {
                        fd: fd(),
                        offset: 0,
                        stride: 7680,
                    },
                    Plane {
                        fd: fd(),
                        offset: 9216000,
                        stride: 512,
                    },
                ],
            },
            ServerMessage::Forget { pane: 3, id: 1 },
            ServerMessage::Frame {
                pane: 3,
                id: 1,
                fence: None,
            },
            ServerMessage::Frame {
                pane: 4,
                id: 2,
                fence: Some(fd()),
            },
            ServerMessage::CursorShape {
                shape: "default".into(),
            },
            ServerMessage::CursorHidden,
            ServerMessage::Offer {
                selection: Selection::Primary,
                serial: 8,
                mimes: vec!["image/png".into()],
            },
            ServerMessage::Cleared {
                selection: Selection::Clipboard,
                serial: 9,
            },
            ServerMessage::Request {
                selection: Selection::Primary,
                serial: 4,
                mime: "text/uri-list".into(),
                fd: fd(),
            },
            ServerMessage::Showing { id: 2 },
            ServerMessage::Close {
                message: "shutting down".into(),
            },
            ServerMessage::Listing {
                workspaces: vec![Listed {
                    id: 3,
                    name: "decade".into(),
                    cwd: "/srv/decade".into(),
                    panes: 2,
                }],
            },
            ServerMessage::Groups {
                groups: vec![
                    Group {
                        id: 1,
                        name: "work".into(),
                        folded: false,
                    },
                    Group {
                        id: 2,
                        name: "naïve".into(),
                        folded: true,
                    },
                ],
            },
            ServerMessage::Workspace(Workspace {
                id: 1,
                name: "main".into(),
                cwd: "/srv/main".into(),
                branch: "".into(),
                group: 2,
                asleep: false,
                tab: 2,
                tabs: vec![2, 5],
            }),
            ServerMessage::WorkspaceClosed { id: 7 },
            ServerMessage::Order { ids: vec![6, 1] },
            ServerMessage::Tab(Tab {
                id: 2,
                workspace: 1,
                seen: 12,
                name: "".into(),
                focused: 4,
                zoom: 9,
                float: Float::default(),
                nodes: nodes(),
                panes: vec![
                    TabPane {
                        id: 3,
                        name: "terminal".into(),
                        flags: PINNED | RESTARTABLE,
                        waiting: "".into(),
                        shown: 0,
                        labels: vec![],
                    },
                    TabPane {
                        id: 4,
                        name: "code".into(),
                        flags: CAPTURES | INPUT | SCRATCH,
                        waiting: "".into(),
                        shown: 1,
                        labels: vec!["nvim".into(), "zsh".into()],
                    },
                    TabPane {
                        id: 9,
                        name: "browser".into(),
                        flags: PINNED,
                        waiting: "firefox".into(),
                        shown: 0,
                        labels: vec![],
                    },
                ],
            }),
            ServerMessage::TabClosed { id: 5 },
            ServerMessage::Title {
                pane: 4,
                title: "wire.rs - nvim".into(),
            },
            ServerMessage::Agents {
                workspace: 1,
                agents: vec![
                    Agent {
                        name: "claude".into(),
                        pane: 3,
                        state: 2,
                        dim: 0,
                        age: 61_000,
                        message: "reading wire.rs".into(),
                        model: "opus".into(),
                        context_used: 120_000,
                        context_limit: 1_000_000,
                        tokens_in: 5_000_000_000,
                        tokens_out: 40_000,
                        subagents: vec![
                            Subagent {
                                name: "explore".into(),
                                activity: "searching".into(),
                                state: 1,
                            },
                            Subagent {
                                name: "review".into(),
                                activity: "".into(),
                                state: 3,
                            },
                        ],
                    },
                    Agent {
                        name: "coax".into(),
                        pane: 0,
                        state: 0,
                        dim: 2,
                        age: 0,
                        message: "".into(),
                        model: "".into(),
                        context_used: 0,
                        context_limit: 0,
                        tokens_in: 0,
                        tokens_out: 0,
                        subagents: vec![],
                    },
                ],
            },
            ServerMessage::Agents {
                workspace: 6,
                agents: vec![],
            },
            ServerMessage::Point {
                workspace: 1,
                pane: 4,
                age: 250,
                note: "here".into(),
            },
            ServerMessage::Recordings {
                recordings: vec![Recording { pane: 4, age: 3000 }],
            },
            ServerMessage::Driven {
                pane: 4,
                age: 10,
                label: "coax".into(),
            },
            ServerMessage::Consent(Consent {
                request: 1,
                kind: 3,
                pane: 4,
                question: "May coax record pane code?".into(),
                detail: "for up to 5 minutes".into(),
                path: "/srv/out.mp4".into(),
            }),
            ServerMessage::Settings {
                follow_pointer: false,
                side_buttons: true,
            },
            ServerMessage::Sidebar { open: true },
        ]
    }

    type Encode<T> = fn(T, &mut Vec<u8>, &mut Vec<OwnedFd>) -> Result<(), Error>;

    fn encode<T>(messages: Vec<T>, encode_one: Encode<T>) -> (Vec<u8>, Vec<OwnedFd>) {
        let mut bytes = Vec::new();
        let mut fds = Vec::new();
        for message in messages {
            encode_one(message, &mut bytes, &mut fds).unwrap();
        }
        (bytes, fds)
    }

    /// Check that `messages` decode with `next` however their bytes split in two.
    fn decode_split_anywhere<T: fmt::Debug>(
        messages: fn() -> Vec<T>,
        encode_one: Encode<T>,
        next: fn(&mut Decoder) -> Result<Option<T>, Error>,
    ) {
        let len = encode(messages(), encode_one).0.len();
        for split in 0..=len {
            let messages = messages();
            let expected = debug(&messages);
            let (bytes, fds) = encode(messages, encode_one);
            let mut decoder = Decoder::new();
            fds.into_iter().for_each(|fd| decoder.push_fd(fd));
            let mut decoded = Vec::new();
            for part in [&bytes[..split], &bytes[split..]] {
                decoder.push_bytes(part);
                while let Some(message) = next(&mut decoder).unwrap() {
                    decoded.push(format!("{message:?}"));
                }
            }
            assert_eq!(decoded, expected, "split at {split}");
        }
    }

    fn debug<T: fmt::Debug>(messages: &[T]) -> Vec<String> {
        messages.iter().map(|m| format!("{m:?}")).collect()
    }

    fn header(len: u32, opcode: u16, fds: u8, flags: u8) -> Vec<u8> {
        let mut bytes = len.to_le_bytes().to_vec();
        bytes.extend_from_slice(&opcode.to_le_bytes());
        bytes.push(fds);
        bytes.push(flags);
        bytes
    }

    // the decoded messages hold the same OwnedFds the
    // encoder took, so their Debug output, fd numbers
    // included, matches the originals exactly

    #[test]
    fn viewer_messages_decode_when_the_bytes_split_at_any_offset() {
        decode_split_anywhere(
            viewer_messages,
            ViewerMessage::encode,
            Decoder::next_viewer_message,
        );
    }

    #[test]
    fn server_messages_decode_when_the_bytes_split_at_any_offset() {
        decode_split_anywhere(
            server_messages,
            ServerMessage::encode,
            Decoder::next_server_message,
        );
    }

    #[test]
    fn a_message_with_fds_takes_them_from_the_front_of_the_queue_in_argument_order() {
        let planes: Vec<OwnedFd> = (0..3).map(|_| fd()).collect();
        let raw: Vec<i32> = planes.iter().map(|fd| fd.as_raw_fd()).collect();
        let fence = fd();
        let fence_raw = fence.as_raw_fd();
        let (bytes, _) = encode(
            vec![
                ServerMessage::Buffer {
                    pane: 1,
                    id: 1,
                    width: 1,
                    height: 1,
                    format: 0,
                    modifier: 0,
                    planes: (0..3)
                        .map(|_| Plane {
                            fd: fd(),
                            offset: 0,
                            stride: 4,
                        })
                        .collect(),
                },
                ServerMessage::Frame {
                    pane: 1,
                    id: 1,
                    fence: Some(fd()),
                },
            ],
            ServerMessage::encode,
        );
        let mut decoder = Decoder::new();
        decoder.push_bytes(&bytes);
        planes.into_iter().for_each(|fd| decoder.push_fd(fd));
        decoder.push_fd(fence);

        let Some(ServerMessage::Buffer { planes, .. }) = decoder.next_server_message().unwrap()
        else {
            panic!("expected a buffer");
        };
        let decoded: Vec<i32> = planes.iter().map(|p| p.fd.as_raw_fd()).collect();
        assert_eq!(decoded, raw);
        let Some(ServerMessage::Frame { fence, .. }) = decoder.next_server_message().unwrap()
        else {
            panic!("expected a frame");
        };
        assert_eq!(fence.unwrap().as_raw_fd(), fence_raw);
    }

    #[test]
    fn a_buffer_with_fewer_fds_queued_than_planes_is_an_error() {
        let (bytes, mut fds) = encode(
            vec![ServerMessage::Buffer {
                pane: 1,
                id: 1,
                width: 1,
                height: 1,
                format: 0,
                modifier: 0,
                planes: (0..3)
                    .map(|_| Plane {
                        fd: fd(),
                        offset: 0,
                        stride: 4,
                    })
                    .collect(),
            }],
            ServerMessage::encode,
        );
        fds.pop();
        let mut decoder = Decoder::new();
        decoder.push_bytes(&bytes);
        fds.into_iter().for_each(|fd| decoder.push_fd(fd));
        assert!(matches!(
            decoder.next_server_message(),
            Err(Error::MissingFds)
        ));
    }

    #[test]
    fn an_unknown_opcode_is_an_error() {
        let mut decoder = Decoder::new();
        decoder.push_bytes(&header(8, 52, 0, 0));
        assert!(matches!(
            decoder.next_viewer_message(),
            Err(Error::UnknownOpcode(52))
        ));
        for opcode in [2, 11, 15, 30, 1000] {
            let mut decoder = Decoder::new();
            decoder.push_bytes(&header(8, opcode, 0, 0));
            assert!(
                matches!(
                    decoder.next_server_message(),
                    Err(Error::UnknownOpcode(unknown)) if unknown == opcode
                ),
                "opcode {opcode}"
            );
        }
    }

    #[test]
    fn nonzero_flags_are_an_error() {
        let mut decoder = Decoder::new();
        decoder.push_bytes(&header(8, 6, 0, 1));
        assert!(matches!(
            decoder.next_viewer_message(),
            Err(Error::Flags(1))
        ));
    }

    #[test]
    fn a_length_that_is_not_a_multiple_of_four_is_an_error() {
        let mut decoder = Decoder::new();
        decoder.push_bytes(&header(10, 6, 0, 0));
        assert!(matches!(
            decoder.next_viewer_message(),
            Err(Error::BadLength(10))
        ));
    }

    #[test]
    fn a_length_shorter_than_the_header_is_an_error() {
        let mut decoder = Decoder::new();
        decoder.push_bytes(&header(4, 6, 0, 0));
        assert!(matches!(
            decoder.next_viewer_message(),
            Err(Error::BadLength(4))
        ));
    }

    #[test]
    fn a_message_over_one_mebibyte_is_an_error_from_its_header_alone() {
        let mut decoder = Decoder::new();
        decoder.push_bytes(&header(MAX_MESSAGE_LEN as u32 + 4, 6, 0, 0));
        assert!(matches!(
            decoder.next_server_message(),
            Err(Error::TooLong(_))
        ));
    }

    #[test]
    fn encoding_a_message_over_one_mebibyte_fails_and_appends_nothing() {
        let mut bytes = vec![1, 2, 3, 4];
        let mut fds = Vec::new();
        let result = ServerMessage::CursorShape {
            shape: "x".repeat(MAX_MESSAGE_LEN),
        }
        .encode(&mut bytes, &mut fds);
        assert!(matches!(result, Err(Error::TooLong(_))));
        assert_eq!(bytes, [1, 2, 3, 4]);
    }

    #[test]
    fn a_selection_past_the_primary_selection_is_malformed() {
        let mut bytes = header(16, 14, 0, 0);
        bytes.extend_from_slice(&[2, 0, 0, 0, 1, 0, 0, 0]);
        let mut decoder = Decoder::new();
        decoder.push_bytes(&bytes);
        assert!(matches!(
            decoder.next_viewer_message(),
            Err(Error::Malformed)
        ));
    }

    #[test]
    fn extra_bytes_after_the_arguments_are_malformed() {
        let mut bytes = header(20, 4, 0, 0);
        bytes.extend_from_slice(&[0; 12]);
        let mut decoder = Decoder::new();
        decoder.push_bytes(&bytes);
        assert!(matches!(
            decoder.next_viewer_message(),
            Err(Error::Malformed)
        ));
    }

    #[test]
    fn strings_carry_a_count_and_pad_to_a_word_with_zeros() {
        let (bytes, _) = encode(
            vec![
                ServerMessage::CursorShape {
                    shape: "text".into(),
                },
                ServerMessage::CursorShape {
                    shape: "default".into(),
                },
                ServerMessage::CursorShape { shape: "".into() },
            ],
            ServerMessage::encode,
        );
        let mut expected = header(16, 6, 0, 0);
        expected.extend_from_slice(&[4, 0, 0, 0]);
        expected.extend_from_slice(b"text");
        expected.extend_from_slice(&header(20, 6, 0, 0));
        expected.extend_from_slice(&[7, 0, 0, 0]);
        expected.extend_from_slice(b"default\0");
        expected.extend_from_slice(&header(12, 6, 0, 0));
        expected.extend_from_slice(&[0, 0, 0, 0]);
        assert_eq!(bytes, expected);
    }

    #[test]
    fn a_u64_is_written_low_word_first() {
        let (bytes, _) = encode(
            vec![ViewerMessage::Formats {
                formats: vec![Format {
                    format: 0,
                    modifier: 0x1122_3344_5566_7788,
                }],
            }],
            ViewerMessage::encode,
        );
        assert_eq!(
            &bytes[16..],
            [0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]
        );
    }

    #[test]
    fn a_header_counts_the_fds_its_message_carries() {
        let (bytes, fds) = encode(
            vec![ViewerMessage::Release {
                pane: 2,
                id: 1,
                fence: Some(fd()),
            }],
            ViewerMessage::encode,
        );
        assert_eq!(
            bytes,
            [20, 0, 0, 0, 5, 0, 1, 0, 2, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0]
        );
        assert_eq!(fds.len(), 1);
    }

    #[test]
    fn messages_and_their_fds_cross_a_real_socket() {
        let (server, viewer) = UnixStream::pair().unwrap();
        let mut outbox = Outbox::new();

        let mut readers = Vec::new();
        let mut planes = Vec::new();
        for i in 0..4 {
            let (reader, writer) = pipe();
            readers.push(reader);
            planes.push(Plane {
                fd: writer,
                offset: i * 100,
                stride: 4096,
            });
        }
        outbox
            .push_server_message(ServerMessage::Buffer {
                pane: 1,
                id: 1,
                width: 1024,
                height: 768,
                format: 0x34325241,
                modifier: 0,
                planes,
            })
            .unwrap();

        // 40 fenced frames carry 40 fds after the buffer's 4,
        // more than one sendmsg may pass
        for id in 0..40 {
            let (reader, writer) = pipe();
            readers.push(reader);
            outbox
                .push_server_message(ServerMessage::Frame {
                    pane: 1,
                    id,
                    fence: Some(writer),
                })
                .unwrap();
            outbox
                .push_server_message(ServerMessage::Showing { id })
                .unwrap();
        }
        while !outbox.send(&server).unwrap() {}
        assert!(outbox.is_empty());

        let mut decoder = Decoder::new();
        let mut received = Vec::new();
        while received.len() < 81 {
            assert!(decoder.receive(&viewer).unwrap());
            while let Some(message) = decoder.next_server_message().unwrap() {
                received.push(message);
            }
        }

        let mut written = Vec::new();
        for message in received {
            match message {
                ServerMessage::Buffer { planes, .. } => {
                    for plane in planes {
                        written.push(plane.fd);
                    }
                }
                ServerMessage::Frame { fence, .. } => written.push(fence.unwrap()),
                ServerMessage::Showing { .. } => {}
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(written.len(), 44);
        for (i, (fd, mut reader)) in written.into_iter().zip(readers).enumerate() {
            std::fs::File::from(fd).write_all(&[i as u8]).unwrap();
            let mut byte = [0];
            reader.read_exact(&mut byte).unwrap();
            assert_eq!(byte[0], i as u8);
        }

        drop(server);
        assert!(!decoder.receive(&viewer).unwrap());
    }

    #[test]
    fn a_split_crosses_as_its_kind_a_zero_and_the_bits_of_its_ratio() {
        let ratio = 1.0f32 / 3.0;
        let (bytes, _) = encode(
            vec![ViewerMessage::Layout(Layout {
                serial: 1,
                tab: 2,
                focused: 3,
                zoom: 0,
                float: Float::default(),
                nodes: vec![Node::Split {
                    axis: Axis::Vertical,
                    ratio,
                }],
                panes: vec![],
            })],
            ViewerMessage::encode,
        );
        assert_eq!(&bytes[36..40], [1, 0, 0, 0]);
        assert_eq!(&bytes[40..44], [2, 0, 0, 0]);
        assert_eq!(&bytes[44..48], [0, 0, 0, 0]);
        assert_eq!(&bytes[48..52], ratio.to_bits().to_le_bytes());
    }

    #[test]
    fn a_node_kind_past_a_vertical_split_is_malformed() {
        // a layout: serial, tab, focused, zoom, no float, one
        // node of kind 3, and no panes
        let mut bytes = header(56, 20, 0, 0);
        for word in [1, 2, 3, 0, 0, 0, 0, 1, 3, 0, 0, 0] {
            bytes.extend_from_slice(&u32::to_le_bytes(word));
        }
        let mut decoder = Decoder::new();
        decoder.push_bytes(&bytes);
        assert!(matches!(
            decoder.next_viewer_message(),
            Err(Error::Malformed)
        ));
    }

    #[test]
    fn a_chord_or_an_answer_past_the_last_one_is_malformed() {
        let mut chord = header(12, 28, 0, 0);
        chord.extend_from_slice(&[3, 0, 0, 0]);
        let mut answer = header(16, 48, 0, 0);
        answer.extend_from_slice(&[1, 0, 0, 0, 3, 0, 0, 0]);
        for bytes in [chord, answer] {
            let mut decoder = Decoder::new();
            decoder.push_bytes(&bytes);
            assert!(matches!(
                decoder.next_viewer_message(),
                Err(Error::Malformed)
            ));
        }
    }
}
