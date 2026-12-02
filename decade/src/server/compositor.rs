mod channels;
mod commands;
mod consent;
mod driving;
mod groups;
mod input;
mod pool;
mod record;
mod render;
mod resizing;
mod screenshot;
mod selection;
mod sync;
mod viewers;

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::low_level::pipe;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::renderer::ImportDma;
use smithay::backend::renderer::utils::on_commit_buffer_handler;
use smithay::desktop::{
    PopupGrab, PopupKeyboardGrab, PopupKind, PopupManager, PopupPointerGrab, PopupUngrabStrategy,
    find_popup_root_surface, get_popup_toplevel_coords,
};
use smithay::input::pointer::CursorImageStatus;
use smithay::input::pointer::Focus;
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::calloop::channel::{self as calloop_channel, Event as ChannelEvent};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{
    EventLoop, Interest, LoopHandle, Mode as CalloopMode, PostAction, RegistrationToken,
};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::backend::ClientData;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::protocol::{wl_buffer, wl_seat};
use smithay::reexports::wayland_server::{Client, Display, DisplayHandle, Resource};
use smithay::utils::{
    Logical, Physical, Point, Rectangle, SERIAL_COUNTER, Serial, Size, Transform,
};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    CompositorClientState, CompositorHandler, CompositorState, SurfaceAttributes, TraversalAction,
    get_parent, with_states, with_surface_tree_downward,
};
use smithay::wayland::dmabuf::{
    DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier,
};
use smithay::wayland::fractional_scale::{
    FractionalScaleHandler, FractionalScaleManagerState, with_fractional_scale,
};
use smithay::wayland::output::OutputHandler;
use smithay::wayland::selection::data_device::{DataDeviceState, set_data_device_focus};
use smithay::wayland::selection::primary_selection::{PrimarySelectionState, set_primary_focus};
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, SurfaceCachedState, ToplevelSurface, XdgShellHandler,
    XdgShellState,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::socket::ListeningSocketSource;
use smithay::wayland::viewporter::ViewporterState;
use smithay::{
    delegate_compositor, delegate_data_device, delegate_dmabuf, delegate_fractional_scale,
    delegate_output, delegate_primary_selection, delegate_seat, delegate_shm, delegate_viewporter,
    delegate_xdg_shell,
};

use crate::control::{self, viewer_socket_path};
use crate::files;
use crate::gpu::Gpu;
use crate::server::children::{Children, restore_dir};
use crate::server::clients::{self, Client as PaneClient};
use crate::server::layout::CellRect;
use crate::server::mcp;
use crate::server::proc;
use crate::server::save::{self, TerminalTab};
use crate::server::settings::{self, Settings};
use crate::server::workspace::{self, Layout, Pane, Workspace};
use crate::wire::OUTBOX_RETRY;
use decade_channel::Restore;

pub use groups::Group;
use input::Repeat;
use selection::Offered;
use viewers::{Cells, Viewer};

const DEFAULT_REFRESH_MILLIHERTZ: i32 = 60_000;
const SAVE_DELAY: Duration = Duration::from_secs(1);
const SAVE_EVERY: Duration = Duration::from_secs(60);
const AGE_EVERY: Duration = Duration::from_secs(60);

/// The cells panes are sized from until a viewer sends its own, a 1920 by
/// 1080 window of 10 by 20 pixel cells.
const DEFAULT_CELLS: Cells = Cells {
    width: 10,
    height: 20,
    columns: 192,
    rows: 54,
};

pub struct State {
    repeat: Repeat,
    compositor_state: CompositorState,
    xdg_shell_state: XdgShellState,
    shm_state: ShmState,
    seat_state: SeatState<State>,
    data_device_state: DataDeviceState,
    primary_selection_state: PrimarySelectionState,

    /// What viewers last heard about each selection, clipboard first.
    offered: [Offered; 2],
    dmabuf_state: DmabufState,
    _fractional_scale_state: FractionalScaleManagerState,
    _viewporter_state: ViewporterState,
    seat: Seat<State>,
    output: Output,
    gpu: Gpu,
    size: Size<i32, Physical>,

    /// The host's refresh rate in millihertz, from the last viewer to send one.
    refresh: i32,
    viewers: HashMap<usize, Viewer>,

    /// The active viewer's cell size and pane area, which every pane is
    /// sized from.
    cells: Cells,

    /// The change stamp of each pane's last commit or resize, by socket id.
    changed: HashMap<u32, u64>,
    next_change: u64,

    /// The panes whose clients get their frame callbacks after this turn's
    /// frames, as a viewer was ready for them.
    callbacks: Vec<u32>,
    next_viewer: usize,
    active: Option<usize>,
    render_failing: bool,
    stopping: bool,
    cursor: CursorImageStatus,
    display_handle: DisplayHandle,
    loop_handle: LoopHandle<'static, State>,
    sockets: HashMap<usize, channels::Socket>,
    next_client: usize,
    children: Children,
    workspaces: Vec<Workspace>,
    next_workspace: u32,

    /// The sidebar's groups, in the order it lists them.
    groups: Vec<Group>,
    next_group: u32,

    /// The screenshot waiting on the person's answer to the dialog.
    asking: Option<screenshot::Asking>,

    /// The id the last consent request got.
    next_request: u32,

    /// The chrome state the viewers last heard.
    sent: sync::Chrome,

    /// Whether the chrome state may have changed since it was last sent.
    chrome_dirty: bool,
    capturing: Vec<screenshot::Capturing>,

    /// The agent's script playing in a scratch pane.
    driving: Option<driving::Driving>,

    /// The recordings, from their first frame until decade answers for
    /// them.
    recordings: Vec<record::Recording>,
    next_recording: u64,

    /// The result of each pane's last recording.
    finished: Vec<record::Finished>,

    /// Where the thread feeding a recording's ffmpeg sends its result.
    recorded: calloop_channel::Sender<(u64, Result<(), String>)>,
    unplaced: Vec<ToplevelSurface>,
    popups: PopupManager,

    /// The grab the last popup to ask for one was given.
    popup_grab: Option<PopupGrab<State>>,
    sidebar_open: bool,
    settings: Settings,
    settings_path: Option<PathBuf>,

    /// Where the workspaces are saved, or `None` when saving is off.
    save_path: Option<PathBuf>,
    save_due: Option<RegistrationToken>,
    pointer: Point<f64, Logical>,

    /// The buttons sent to clients as pressed and not yet released.
    forwarded: Vec<u32>,

    scale: f64,
    start: Instant,
}

pub fn run() {
    let viewer_path = viewer_socket_path();
    let _ = std::fs::create_dir_all(control::dir());
    let _lock = control::lock_server();

    let mut event_loop: EventLoop<'static, State> = EventLoop::try_new().unwrap();
    let display: Display<State> = Display::new().unwrap();
    let dh = display.handle();

    let gpu = match Gpu::open() {
        Ok(gpu) => gpu,
        Err(error) => {
            eprintln!("decade: no GPU to render on: {error}");
            std::process::exit(1);
        }
    };
    let dmabuf_state = dmabuf_global(&gpu, &dh);
    let size: Size<i32, Physical> = (1920, 1080).into();
    let scale = 1.0;
    let output = output(&dh, size, scale);
    let (settings, settings_path) = load_settings();
    let repeat = Repeat {
        rate: 25,
        delay: 200,
    };
    let (rate, delay) = repeat.for_clients(&settings);
    let mut seat_state = SeatState::new();
    let mut seat = seat_state.new_wl_seat(&dh, "decade");
    seat.add_keyboard(Default::default(), delay, rate).unwrap();
    seat.add_pointer();

    let handle = event_loop.handle();
    let socket_name = insert_sources(&handle, display, &viewer_path);
    let runtime = files::runtime_dir();
    remove_stale_sockets(&runtime);
    let mcp = start_mcp(&handle);
    let (recorded, written) = calloop_channel::channel();
    handle
        .insert_source(written, |event, _, state: &mut State| {
            if let ChannelEvent::Msg((id, result)) = event {
                state.recording_written(id, result);
            }
        })
        .unwrap();
    let mut state = State {
        repeat,
        compositor_state: CompositorState::new::<State>(&dh),
        xdg_shell_state: XdgShellState::new::<State>(&dh),
        shm_state: ShmState::new::<State>(&dh, vec![]),
        seat_state,
        data_device_state: DataDeviceState::new::<State>(&dh),
        primary_selection_state: PrimarySelectionState::new::<State>(&dh),
        offered: Default::default(),
        dmabuf_state,
        _fractional_scale_state: FractionalScaleManagerState::new::<State>(&dh),
        _viewporter_state: ViewporterState::new::<State>(&dh),
        seat,
        output,
        gpu,
        size,
        refresh: DEFAULT_REFRESH_MILLIHERTZ,
        viewers: HashMap::new(),
        cells: DEFAULT_CELLS,
        changed: HashMap::new(),
        next_change: 0,
        callbacks: Vec::new(),
        next_viewer: 0,
        active: None,
        render_failing: false,
        stopping: false,
        cursor: CursorImageStatus::default_named(),
        display_handle: dh,
        loop_handle: handle.clone(),
        sockets: HashMap::new(),
        next_client: 0,
        children: Children::new(socket_name, runtime, mcp),
        next_workspace: 1,
        workspaces: Vec::new(),
        groups: Vec::new(),
        next_group: 1,
        asking: None,
        next_request: 0,
        sent: sync::Chrome::default(),
        chrome_dirty: false,
        capturing: Vec::new(),
        driving: None,
        recordings: Vec::new(),
        next_recording: 0,
        finished: Vec::new(),
        recorded,
        unplaced: Vec::new(),
        popups: PopupManager::default(),
        popup_grab: None,
        sidebar_open: true,
        settings,
        settings_path,
        save_path: save::path(),
        save_due: None,
        pointer: (0.0, 0.0).into(),
        forwarded: Vec::new(),
        scale,
        start: Instant::now(),
    };
    let exits = state.children.exits().try_clone_to_owned().unwrap();
    handle
        .insert_source(
            Generic::new(exits, Interest::READ, CalloopMode::Level),
            |_, _, state| {
                for (pid, status) in state.children.reap() {
                    state.child_exited(pid, status);
                }
                Ok(PostAction::Continue)
            },
        )
        .unwrap();
    state.restore();

    let every = Timer::from_duration(SAVE_EVERY);
    let _ = handle.insert_source(every, |_, _, state| {
        state.save();
        TimeoutAction::ToDuration(SAVE_EVERY)
    });
    let _ = handle.insert_source(Timer::from_duration(sync::SYNC_EVERY), |_, _, state| {
        state.refresh_labels();
        TimeoutAction::ToDuration(sync::SYNC_EVERY)
    });
    let ages = Timer::from_duration(AGE_EVERY);
    let _ = handle.insert_source(ages, |_, _, state| {
        let now = Instant::now();
        let mut expired = false;
        for shown in &mut state.workspaces {
            expired |= shown.router.agents.expire(now);
            expired |= shown.router.agents.settle(now);
        }
        if expired {
            state.chrome_changed();
        }
        TimeoutAction::ToDuration(AGE_EVERY)
    });
    while !state.stopping {
        let backlog = state
            .viewers
            .values()
            .any(|viewer| !viewer.outbox.is_empty());
        event_loop
            .dispatch(backlog.then_some(OUTBOX_RETRY), &mut state)
            .unwrap();
        if state.chrome_dirty {
            state.sync_chrome();
        }
        state.render_viewers();
        state.flush_viewers();
        state.display_handle.flush_clients().unwrap();
    }
    state.close_viewers();
    state.save();

    state.children.kill_all();
    for workspace in &state.workspaces {
        let _ = std::fs::remove_file(state.children.socket_path(workspace.id));
    }
    let _ = std::fs::remove_file(&viewer_path);
}

/// The linux-dmabuf global, offering the GPU's formats and naming the GPU
/// as the device clients render on.
fn dmabuf_global(gpu: &Gpu, dh: &DisplayHandle) -> DmabufState {
    let mut dmabuf_state = DmabufState::new();
    let formats = gpu.renderer.dmabuf_formats();
    let feedback = DmabufFeedbackBuilder::new(gpu.node.dev_id(), formats.clone())
        .build()
        .map_err(|error| error.to_string());
    match feedback {
        Ok(feedback) => {
            dmabuf_state.create_global_with_default_feedback::<State>(dh, &feedback);
        }
        Err(error) => {
            eprintln!(
                "decade: clients get no GPU to render on and may fall back to software: {error}"
            );
            dmabuf_state.create_global::<State>(dh, formats);
        }
    }
    dmabuf_state
}

fn output(dh: &DisplayHandle, size: Size<i32, Physical>, scale: f64) -> Output {
    let mode = Mode {
        size,
        refresh: DEFAULT_REFRESH_MILLIHERTZ,
    };
    let output = Output::new(
        "decade".into(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "decade".into(),
            model: "nested".into(),
        },
    );
    output.create_global::<State>(dh);
    output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
        Some(Scale::Fractional(scale)),
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
    output
}

/// The settings, and the path to write them to, or `None` when the file
/// there could not be read.
fn load_settings() -> (Settings, Option<PathBuf>) {
    let Some(path) = settings::path() else {
        return (Settings::default(), None);
    };
    match settings::load(&path) {
        Ok(settings) => (settings, Some(path)),
        Err(error) => {
            eprintln!(
                "decade: {} could not be read, so decade uses the defaults and will not write it: {error}",
                path.display()
            );
            (Settings::default(), None)
        }
    }
}

/// Listen for Wayland clients, viewers and the signals that stop the
/// server, and return the Wayland socket's name.
fn insert_sources(
    handle: &LoopHandle<'static, State>,
    display: Display<State>,
    viewer_path: &Path,
) -> OsString {
    let socket = ListeningSocketSource::new_auto().unwrap();
    let socket_name = socket.socket_name().to_os_string();
    handle
        .insert_source(socket, |stream, _, state| {
            state
                .display_handle
                .insert_client(stream, Arc::new(ClientState::default()))
                .unwrap();
        })
        .unwrap();
    handle
        .insert_source(
            Generic::new(display, Interest::READ, CalloopMode::Level),
            |_, display, state| {
                unsafe { display.get_mut().dispatch_clients(state).unwrap() };
                Ok(PostAction::Continue)
            },
        )
        .unwrap();

    // a handler and a socket pair, not a signalfd, since a signalfd needs
    // the signals blocked and every program the server starts would
    // inherit them blocked
    let (stop, stop_signal) = UnixStream::pair().unwrap();
    for signal in [SIGTERM, SIGINT] {
        pipe::register(signal, stop_signal.try_clone().unwrap()).unwrap();
    }
    handle
        .insert_source(
            Generic::new(stop, Interest::READ, CalloopMode::Level),
            |_, _, state| {
                state.stopping = true;
                Ok(PostAction::Continue)
            },
        )
        .unwrap();

    let _ = std::fs::remove_file(viewer_path);
    let viewer_listener = UnixListener::bind(viewer_path).unwrap();
    viewer_listener.set_nonblocking(true).unwrap();
    handle
        .insert_source(
            Generic::new(viewer_listener, Interest::READ, CalloopMode::Level),
            |_, listener, state| {
                loop {
                    match listener.accept() {
                        Ok((stream, _)) => state.viewer_connected(stream),
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                        Err(error) => {
                            eprintln!("decade: accepting a viewer failed: {error}");
                            break;
                        }
                    }
                }
                Ok(PostAction::Continue)
            },
        )
        .unwrap();
    socket_name
}

/// Start the MCP server, whose requests arrive on the event loop, and
/// return its address.
fn start_mcp(handle: &LoopHandle<'static, State>) -> Option<String> {
    let (mcp_requests, mcp_source) = calloop_channel::channel();
    handle
        .insert_source(mcp_source, |event, _, state| {
            if let ChannelEvent::Msg(request) = event {
                state.mcp_request(request);
            }
        })
        .unwrap();
    match mcp::start(mcp_requests) {
        Ok(url) => Some(url),
        Err(error) => {
            eprintln!("decade: the MCP server did not start: {error}");
            None
        }
    }
}

fn remove_stale_sockets(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .filter(|name| name.ends_with(".sock"))
            .and_then(|name| name.strip_prefix("decade-"))
            .and_then(|rest| rest.split(['-', '.']).next())
            .and_then(|pid| pid.parse::<u32>().ok())
        else {
            continue;
        };
        if !Path::new(&format!("/proc/{pid}")).exists() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

impl State {
    fn launch(&mut self, workspace: usize, argv: &[String]) {
        let Some((program, args)) = argv.split_first() else {
            return;
        };
        let workspace = &self.workspaces[workspace];
        let mut command = self.children.command(workspace, program, None);
        command.args(args);
        if let Err(error) = self.children.spawn(workspace, command) {
            eprintln!("decade: {error}");
        }
    }

    /// Put back the saved workspaces, or add the home workspace when none
    /// were saved.
    fn restore(&mut self) {
        if let Some(path) = self.save_path.clone() {
            let restored = save::load(&path).and_then(|file| {
                let Some(file) = file else {
                    return Ok(Vec::new());
                };
                self.sidebar_open = file.sidebar_open;
                if let Some(saved) = file.cells {
                    let cells = Cells {
                        width: saved.width,
                        height: saved.height,
                        columns: saved.columns,
                        rows: saved.rows,
                    };
                    if cells.fits() {
                        self.cells = cells;
                    }
                }
                self.groups = file.groups();
                self.next_group = self.groups.len() as u32 + 1;
                let area = self.pane_area();
                (file.workspaces.iter().enumerate())
                    .map(|(index, saved)| saved.workspace(index as u32 + 1, area, &self.groups))
                    .collect::<Result<Vec<_>, String>>()
            });
            match restored {
                Ok(workspaces) => {
                    for (workspace, tabs) in workspaces {
                        let awake = workspace.asleep.is_none();
                        self.workspaces.push(workspace);
                        self.next_workspace += 1;
                        if awake {
                            self.start_workspace(self.workspaces.len() - 1, tabs);
                        }
                    }
                }
                Err(error) => {
                    eprintln!(
                        "decade: {} could not be read, so decade starts fresh and will not save over it: {error}",
                        path.display()
                    );
                    self.save_path = None;
                    self.sidebar_open = true;
                    self.groups.clear();
                    self.next_group = 1;
                }
            }
        }
        if self.workspaces.is_empty() {
            self.add_workspace(workspace::home());
        }
    }

    /// Listen on the workspace's socket, start a terminal for every pane
    /// that holds one and for every terminal tab in `tabs`, and start again
    /// each program whose pane keeps its restore block.
    fn start_workspace(&mut self, workspace: usize, tabs: Vec<TerminalTab>) {
        self.listen(workspace);
        let mut terminals = Vec::new();
        let mut programs = Vec::new();
        for (tab, entry) in self.workspaces[workspace].tabs.iter().enumerate() {
            for pane in &entry.layout.panes {
                let info = entry.info(pane.id);
                if info.cwd.is_some() {
                    terminals.push((tab, pane.id));
                }

                // spawn_terminal runs a terminal command in the pane's
                // own terminal
                let typed = info.cwd.is_some();
                let restore = (info.restore.clone()).filter(|restore| !(restore.terminal && typed));
                if let Some(restore) = restore {
                    programs.push((tab, pane.id, restore));
                }
            }
        }
        for (tab, id) in terminals {
            self.spawn_terminal(workspace, tab, id);
        }
        for saved in tabs {
            let restore = saved.restore.as_ref();
            self.spawn_pane_tab(workspace, saved.tab, saved.pane, &saved.cwd, restore);
        }
        for (tab, id, restore) in programs {
            if restore.terminal {
                let cwd = self.workspaces[workspace].cwd.clone();
                self.spawn_pane_tab(workspace, tab, id, &cwd, Some(&restore));
            } else {
                self.spawn_restored(workspace, tab, id, &restore);
            }
        }
    }

    /// Start the argv of `restore` in its directory, told the pane's name.
    fn spawn_restored(&mut self, workspace: usize, tab: usize, id: usize, restore: &Restore) {
        let shown = &self.workspaces[workspace];
        let (Some(pane), Some((program, args))) =
            (shown.tabs[tab].layout.pane(id), restore.argv.split_first())
        else {
            return;
        };
        let mut command = self.children.command(shown, program, Some(&pane.name));
        command.args(args).current_dir(restore_dir(shown, restore));
        if let Err(error) = self.children.spawn(shown, command) {
            eprintln!("decade: {error}");
        }
    }

    /// Start a ghostty that goes in the pane as a new tab, running the
    /// terminal command of `restore` when there is one.
    fn spawn_pane_tab(
        &mut self,
        workspace: usize,
        tab: usize,
        id: usize,
        cwd: &Path,
        restore: Option<&Restore>,
    ) {
        let entry = &mut self.workspaces[workspace].tabs[tab];
        let Some(pane) = entry.layout.pane(id) else {
            return;
        };
        let name = pane.name.clone();
        let info = entry.info_mut(id);
        let class = format!("{name}.t{}", info.next_tab);
        info.next_tab += 1;
        let shown = &self.workspaces[workspace];
        let ghostty = match restore {
            Some(restore) => self.children.restoring(shown, &name, &class, restore),
            None => self.children.ghostty(shown, &name, &class, cwd),
        };
        if let Err(error) = self.children.spawn(shown, ghostty) {
            eprintln!("decade: {error}");
        }
    }

    /// Start the ghostty of a pane that holds a terminal, in the pane's cwd,
    /// running the terminal command of the pane's restore block when it
    /// has one.
    fn spawn_terminal(&mut self, workspace: usize, tab: usize, id: usize) {
        let shown = &self.workspaces[workspace];
        let Some(pane) = shown.tabs[tab].layout.pane(id) else {
            return;
        };
        let cwd = shown.tabs[tab]
            .info(id)
            .cwd
            .as_deref()
            .unwrap_or(&shown.cwd);
        let restore =
            (shown.tabs[tab].info(id).restore.as_ref()).filter(|restore| restore.terminal);
        let ghostty = match restore {
            Some(restore) => (self.children).restoring(shown, &pane.name, &pane.name, restore),
            None => self.children.ghostty(shown, &pane.name, &pane.name, cwd),
        };
        match self.children.spawn(shown, ghostty) {
            Ok(pid) => self.workspaces[workspace].tabs[tab].started(id, pid),
            Err(error) => eprintln!("decade: {error}"),
        }
    }

    fn now(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }

    fn current(&self) -> usize {
        self.active
            .and_then(|id| self.viewers.get(&id))
            .and_then(|viewer| self.workspace_index(viewer.workspace))
            .unwrap_or(0)
    }

    /// Focus the focused pane again, if the tab is the one on screen.
    fn refocus(&mut self, workspace: usize, tab: usize) {
        if workspace == self.current() && tab == self.workspaces[workspace].active_tab {
            let focused = self.layout().focused;
            self.focus(focused);
        }
    }

    fn layout(&self) -> &Layout {
        self.workspaces[self.current()].layout()
    }

    fn layout_mut(&mut self) -> &mut Layout {
        let current = self.current();
        self.workspaces[current].layout_mut()
    }

    /// The active tab of the workspace on screen.
    fn tab(&self) -> &workspace::Tab {
        self.workspaces[self.current()].tab()
    }

    /// The workspace, tab and id of the pane whose client draws `surface`,
    /// as its toplevel, one of its popups or a subsurface of either.
    fn pane_of_any_surface(&self, surface: &WlSurface) -> Option<(usize, usize, usize)> {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        if let Some(popup) = self.popups.find_popup(&root) {
            root = find_popup_root_surface(&popup).ok()?;
        }
        self.pane_of_surface(&root)
    }

    /// The workspace, tab and id of the pane showing `surface`.
    fn pane_of_surface(&self, surface: &WlSurface) -> Option<(usize, usize, usize)> {
        self.workspaces
            .iter()
            .enumerate()
            .find_map(|(index, workspace)| {
                workspace
                    .tabs
                    .iter()
                    .enumerate()
                    .find_map(|(tab, entry)| Some((index, tab, entry.pane_of_surface(surface)?)))
            })
    }

    fn add_workspace(&mut self, cwd: PathBuf) -> u32 {
        let id = self.next_workspace;
        self.next_workspace += 1;
        let mut created = Workspace::new(id, cwd, self.pane_area());
        created.name = workspace::unique_name(&created.name, " ", |name| {
            self.workspaces.iter().all(|known| known.name != name)
        });
        self.workspaces.push(created);
        self.start_workspace(self.workspaces.len() - 1, Vec::new());
        id
    }

    fn send_workspace_list(&mut self) {
        self.schedule_save();
    }

    fn change_directory(&mut self, id: u32, cwd: PathBuf) {
        let Some(index) = self.workspace_index(id) else {
            return;
        };
        self.workspaces[index].change_directory(cwd, Instant::now());
        self.schedule_save();
        self.chrome_changed();
    }

    fn close_workspace(&mut self, id: u32) {
        let Some(index) = self.workspace_index(id) else {
            return;
        };
        for tab in 0..self.workspaces[index].tabs.len() {
            self.mark_closing(index, tab);
        }
        self.finish_closing(index);
    }

    /// Put the workspace in the state a server stop leaves it in: its
    /// programs killed, its other windows asked to close, and its tabs
    /// rebuilt empty from its saved record.
    fn sleep_workspace(&mut self, id: u32) {
        let Some(index) = self.workspace_index(id) else {
            return;
        };
        let shown = &self.workspaces[index];
        if shown.asleep.is_some() {
            return;
        }

        // the record is taken while the shells run, so it
        // holds the directories they are in now
        let record = save::saved(shown, &self.groups);
        let (restored, tabs) = match record.workspace(id, self.pane_area(), &self.groups) {
            Ok(rebuilt) => rebuilt,
            Err(error) => {
                eprintln!("decade: {} cannot sleep: {error}", shown.name);
                return;
            }
        };
        self.children.kill_workspace(id);
        for client in shown.tabs.iter().flat_map(|tab| tab.clients.values()) {
            client.toplevel.send_close();
        }
        let name = shown.name.clone();
        for scratch in 0..shown.scratch.len() {
            let slept = format!("workspace {name} went to sleep");
            self.answer_scratch(index, scratch, Some(Err(slept)));
        }
        self.refuse_screenshots(id, format!("workspace {name} went to sleep"));
        self.unlisten(index);
        self.dismiss_popups();
        self.workspaces[index].sleep(restored, tabs);
        if index == self.current() {
            self.workspace_shown();
        } else {
            self.relayout_workspace(index);
        }
        self.schedule_save();
    }

    /// Start the sleeping workspace's terminals and listen on its socket again.
    fn wake_workspace(&mut self, id: u32) {
        let Some(index) = self.workspace_index(id) else {
            return;
        };
        let Some(tabs) = self.workspaces[index].asleep.take() else {
            return;
        };
        self.start_workspace(index, tabs);
        self.relayout_workspace(index);
        self.schedule_save();
    }

    fn close_tab(&mut self, workspace: u32, tab: usize) {
        let Some(index) = self.workspace_index(workspace) else {
            return;
        };
        if tab >= self.workspaces[index].tabs.len() {
            return;
        }
        self.mark_closing(index, tab);
        self.finish_closing(index);
    }

    /// Mark the tab closing and ask every client in it to close.
    fn mark_closing(&mut self, workspace: usize, tab: usize) {
        let closed = &mut self.workspaces[workspace].tabs[tab];
        closed.closing = true;
        for client in closed.clients.values() {
            client.toplevel.send_close();
        }
    }

    /// Remove the workspace's closing tabs that no client is left in, and
    /// the workspace once its last tab has gone.
    fn finish_closing(&mut self, workspace: usize) {
        let closed: Vec<usize> = self.workspaces[workspace].closed_tabs().collect();
        if closed.is_empty() {
            return;
        }
        if closed.len() == self.workspaces[workspace].tabs.len() {
            self.remove_workspace(workspace);
            return;
        }
        let mut active_removed = false;
        for &tab in closed.iter().rev() {
            active_removed |= self.workspaces[workspace].remove_tab(tab);
        }
        if active_removed && workspace == self.current() {
            self.workspace_shown();
        } else {
            self.relayout_workspace(workspace);
        }
    }

    /// Stop listening on the workspace's socket, and drop its channel
    /// clients.
    fn unlisten(&mut self, index: usize) {
        let shown = &mut self.workspaces[index];
        if let Some(token) = shown.listener.take() {
            self.loop_handle.remove(token);
        }
        let id = shown.id;
        let _ = std::fs::remove_file(self.children.socket_path(id));
        let (dropped, kept) = std::mem::take(&mut self.sockets)
            .into_iter()
            .partition(|(_, socket)| socket.workspace == id);
        self.sockets = kept;
        let dropped: HashMap<usize, channels::Socket> = dropped;
        for socket in dropped.into_values() {
            if let Some(token) = socket.flushing {
                self.loop_handle.remove(token);
            }
        }
    }

    fn remove_workspace(&mut self, index: usize) {
        self.unlisten(index);
        let removed = self.workspaces.remove(index);
        if self.workspaces.is_empty() {
            self.add_workspace(workspace::home());
        }
        let first = self.workspaces[0].id;
        let moved: Vec<usize> = self
            .viewers
            .iter()
            .filter(|(_, viewer)| viewer.workspace == removed.id)
            .map(|(&id, _)| id)
            .collect();
        self.send_workspace_list();
        for &viewer in &moved {
            self.set_shown(viewer, first);
        }
        if self.active.is_some_and(|active| moved.contains(&active)) {
            self.workspace_shown();
        }
        self.chrome_changed();
    }

    fn rename_workspace(&mut self, id: u32, name: &str) -> Result<(), String> {
        let taken =
            (self.workspaces.iter()).any(|workspace| workspace.id != id && workspace.name == name);
        workspace::check_name(name, taken)?;
        let index = self.workspace_index(id).ok_or("the workspace has gone")?;
        self.workspaces[index].name = name.to_string();
        self.send_workspace_list();
        Ok(())
    }

    fn workspace_shown(&mut self) {
        self.relayout_all();
        let focused = self.layout().focused;
        self.focus(focused);
    }

    /// The workspace, tab and pane process `pid` was started from, by the
    /// `DECADE_SOCKET`, `DECADE_PANE` and `DECADE_INTO` it inherited. The
    /// last is whether the window joins that pane as a tab.
    fn launched_from(&self, pid: u32) -> Option<(usize, usize, usize, bool)> {
        let placement = self.children.placement(&proc::environ(pid)?)?;
        let index = self.workspace_index(placement.workspace)?;
        let (tab, at, into) = self.workspaces[index]
            .launch_target(placement.into.as_deref(), placement.pane.as_deref());
        Some((index, tab, at, into))
    }

    fn workspace_index(&self, id: u32) -> Option<usize> {
        self.workspaces
            .iter()
            .position(|workspace| workspace.id == id)
    }

    fn resized(&mut self, width: u32, height: u32, scale: f64) {
        self.size = (width as i32, height as i32).into();
        let rescaled = scale != self.scale;
        if rescaled {
            self.scale = scale;
            for client in (self.workspaces.iter())
                .flat_map(|workspace| &workspace.tabs)
                .flat_map(|tab| tab.clients.values())
            {
                self.send_scale(client.toplevel.wl_surface());
            }
        }
        self.resize_layouts();
        self.output.change_current_state(
            Some(self.mode()),
            None,
            rescaled.then_some(Scale::Fractional(scale)),
            None,
        );
        self.relayout_all();
    }

    /// The cells the panes share on the active viewer's grid.
    fn pane_area(&self) -> CellRect {
        CellRect {
            column: 0,
            row: 0,
            columns: self.cells.columns,
            rows: self.cells.rows,
        }
    }

    /// The pixels the cells `rect` cover on the active viewer's grid.
    fn px_rect(&self, rect: CellRect) -> Rectangle<i32, Physical> {
        let (width, height) = (self.cells.width as i32, self.cells.height as i32);
        Rectangle::new(
            (rect.column as i32 * width, rect.row as i32 * height).into(),
            (rect.columns as i32 * width, rect.rows as i32 * height).into(),
        )
    }

    /// The pixels pane `pane`'s client fills.
    fn client_area(&self, pane: &Pane) -> Rectangle<i32, Physical> {
        self.px_rect(pane.client_rect())
    }

    fn resize_layouts(&mut self) {
        let area = self.pane_area();
        for tab in self
            .workspaces
            .iter_mut()
            .flat_map(|workspace| &mut workspace.tabs)
        {
            tab.layout.resize(area);
        }
    }

    fn relayout_all(&mut self) {
        for workspace in 0..self.workspaces.len() {
            self.relayout_workspace(workspace);
        }
    }

    fn schedule_save(&mut self) {
        if self.save_path.is_none() || self.save_due.is_some() {
            return;
        }
        let timer = Timer::from_duration(SAVE_DELAY);
        let due = self.loop_handle.insert_source(timer, |_, _, state| {
            state.save_due = None;
            state.save();
            TimeoutAction::Drop
        });
        self.save_due = due.ok();
    }

    fn save(&self) {
        let Some(path) = &self.save_path else {
            return;
        };
        let cells = save::SavedCells {
            width: self.cells.width,
            height: self.cells.height,
            columns: self.cells.columns,
            rows: self.cells.rows,
        };
        let saved = save::save(
            path,
            &self.workspaces,
            &self.groups,
            self.sidebar_open,
            cells,
        );
        if let Err(error) = saved {
            eprintln!("decade: could not save to {}: {error}", path.display());
        }
    }

    fn relayout_workspace(&mut self, workspace: usize) {
        let panes: Vec<(usize, usize)> = self.workspaces[workspace]
            .tabs
            .iter()
            .enumerate()
            .flat_map(|(tab, entry)| entry.layout.panes.iter().map(move |pane| (tab, pane.id)))
            .collect();
        for (tab, id) in panes {
            self.configure(workspace, tab, id);
        }
        self.chrome_changed();
        self.schedule_save();
    }

    fn configure(&mut self, workspace: usize, tab: usize, id: usize) {
        let shown = &self.workspaces[workspace];
        let entry = &shown.tabs[tab];
        let layout = &entry.layout;
        let Some(pane) = layout.pane(id) else {
            return;
        };
        let (_, size) = self.client_geometry(pane);
        if size.w <= 0 || size.h <= 0 {
            return;
        }
        let changed = entry.info(id).id;
        let focused =
            workspace == self.current() && tab == shown.active_tab && layout.focused == id;
        for (index, client) in entry.clients_in(pane).enumerate() {
            let toplevel = &client.toplevel;
            toplevel.with_pending_state(|state| {
                state.size = Some(size);

                // a maximized client must take the size it is given,
                // where an unmaximized one may restore a size of its
                // own, and a tiled one drops its shadow and corners
                for fixed in [
                    xdg_toplevel::State::Maximized,
                    xdg_toplevel::State::TiledLeft,
                    xdg_toplevel::State::TiledRight,
                    xdg_toplevel::State::TiledTop,
                    xdg_toplevel::State::TiledBottom,
                ] {
                    state.states.set(fixed);
                }
                if focused && index == pane.shown {
                    state.states.set(xdg_toplevel::State::Activated);
                } else {
                    state.states.unset(xdg_toplevel::State::Activated);
                }
            });
            if toplevel.is_initial_configure_sent() {
                toplevel.send_pending_configure();
            } else {
                toplevel.send_configure();
            }
            self.replace_popups(toplevel.wl_surface());
        }
        self.pane_changed(changed);
    }

    fn replace_popups(&self, toplevel: &WlSurface) {
        for (popup, _) in PopupManager::popups_for_surface(toplevel) {
            let PopupKind::Xdg(popup) = popup else {
                continue;
            };
            let positioner = popup.with_pending_state(|state| state.positioner);
            self.place_popup(&popup, positioner);
            if popup.is_initial_configure_sent() {
                let _ = popup.send_pending_configure();
            }
        }
    }

    fn focus(&mut self, id: usize) {
        if self.layout().pane(id).is_none() {
            return;
        }
        let previous = self.layout().focused;
        self.layout_mut().focused = id;
        if previous != id {
            self.end_point_at(id);
        }
        let surface = (self.tab().toplevel(id)).map(|toplevel| toplevel.wl_surface().clone());
        let keyboard = self.seat.get_keyboard().unwrap();
        keyboard.set_focus(self, surface, SERIAL_COUNTER.next_serial());
        let current = self.current();
        let tab = self.workspaces[current].active_tab;
        self.configure(current, tab, previous);
        self.configure(current, tab, id);
        self.chrome_changed();
        self.schedule_save();
    }

    /// End the point in the current workspace if it is at pane `id`.
    fn end_point_at(&mut self, id: usize) {
        let Some(name) = self.layout().pane(id).map(|pane| pane.name.clone()) else {
            return;
        };
        let current = self.current();
        self.workspaces[current].end_point_at(&name);
    }

    /// Give pane `id` of tab `tab` of workspace `workspace` the focus,
    /// and the keyboard when the tab is the one on screen.
    fn focus_at(&mut self, workspace: usize, tab: usize, id: usize) {
        if workspace == self.current() && tab == self.workspaces[workspace].active_tab {
            self.focus(id);
            return;
        }
        let layout = &mut self.workspaces[workspace].tabs[tab].layout;
        if layout.pane(id).is_some() {
            layout.focused = id;
            self.chrome_changed();
            self.schedule_save();
        }
    }

    /// Open a pane with a terminal beside pane `at` of tab `tab` of
    /// workspace `workspace`, and focus it.
    fn new_terminal_pane(&mut self, workspace: usize, tab: usize, at: usize) {
        let shown = &mut self.workspaces[workspace];
        if shown.asleep.is_some() || shown.tabs[tab].layout.pane(at).is_none() {
            return;
        }
        let cwd = shown.cwd.clone();
        let id = shown.add_pane(tab, at, "terminal", Some(cwd));
        self.spawn_terminal(workspace, tab, id);
        self.relayout_workspace(workspace);
        self.focus_at(workspace, tab, id);
    }

    /// Start a terminal as a new tab of pane `id` of tab `tab` of workspace
    /// `workspace`, in the pane's directory or else the workspace's.
    fn new_pane_tab(&mut self, workspace: usize, tab: usize, id: usize) {
        let shown = &self.workspaces[workspace];
        if shown.tabs[tab].layout.pane(id).is_none() {
            return;
        }
        let cwd = (shown.tabs[tab].info(id).cwd.clone()).unwrap_or_else(|| shown.cwd.clone());
        self.spawn_pane_tab(workspace, tab, id, &cwd, None);
    }

    /// Add a tab with a terminal to workspace `workspace`, and show it.
    fn new_tab(&mut self, workspace: usize) {
        if self.workspaces[workspace].asleep.is_some() {
            return;
        }
        let area = self.pane_area();
        let (tab, _) = self.workspaces[workspace].add_tab(area);
        let id = self.workspaces[workspace].tabs[tab].layout.focused;
        self.spawn_terminal(workspace, tab, id);
        self.show_tab(workspace, tab);
    }

    /// Make tab `tab` the one workspace `workspace` shows.
    fn show_tab(&mut self, workspace: usize, tab: usize) {
        let shown = &mut self.workspaces[workspace];
        if tab >= shown.tabs.len() || tab == shown.active_tab {
            return;
        }
        shown.active_tab = tab;
        if workspace == self.current() {
            self.workspace_shown();
        } else {
            self.relayout_workspace(workspace);
        }
    }

    /// Start the shell of pane `id` of tab `tab` of workspace `workspace`
    /// again, when it has exited.
    fn restart_pane(&mut self, workspace: usize, tab: usize, id: usize) {
        let entry = &self.workspaces[workspace].tabs[tab];
        if self.workspaces[workspace].asleep.is_some() || !entry.restartable(id) {
            return;
        }
        if (entry.info(id).pid).is_some_and(|pid| self.children.running(pid)) {
            return;
        }
        self.spawn_terminal(workspace, tab, id);
    }

    fn remove_pane(&mut self, workspace: usize, tab: usize, id: usize) {
        let shown = &mut self.workspaces[workspace];
        let entry = &mut shown.tabs[tab];
        let Some(pane) = entry.layout.pane(id) else {
            return;
        };
        let name = pane.name.clone();
        let removed = entry.info(id).pid;
        entry.remove_pane(id);
        shown.forget_pane(&name);
        let children = &mut self.children;

        // the removed pane's program can outlive its window
        // for a moment, and a tab's last pane stays in the
        // layout with its pid, so that pid never holds the
        // tab open
        let running = |pid| Some(pid) != removed && children.running(pid);
        if shown.tab_is_spent(tab, running) {
            shown.tabs[tab].closing = true;
        }
        if shown.tabs[tab].closing {
            self.finish_closing(workspace);
            return;
        }
        self.relayout_workspace(workspace);
        self.refocus(workspace, tab);
    }

    /// Remove the pane if it has no client, is not pinned and is not a
    /// scratch pane, and return whether it went.
    fn prune(&mut self, workspace: usize, tab: usize, id: usize) -> bool {
        let shown = &self.workspaces[workspace];
        let Some(pane) = shown.tabs[tab].layout.pane(id) else {
            return false;
        };
        if !pane.tabs.is_empty() || shown.keeps_empty(tab, pane) {
            return false;
        }
        self.remove_pane(workspace, tab, id);
        true
    }

    /// Ask the client of pane `id` of tab `tab` of workspace `workspace`
    /// to close, or remove the pane when it has none and nothing keeps it.
    fn close_pane(&mut self, workspace: usize, tab: usize, id: usize) {
        let shown = &self.workspaces[workspace];
        let entry = &shown.tabs[tab];
        let Some(pane) = entry.layout.pane(id) else {
            return;
        };
        let scratched = shown.is_scratch(pane);
        match entry.toplevel(id) {
            Some(toplevel) => toplevel.send_close(),
            None if !entry.info(id).pinned || scratched => self.remove_pane(workspace, tab, id),
            None => {}
        }
    }

    fn settings_changed(&mut self) {
        if let Some(path) = &self.settings_path
            && let Err(error) = settings::save(path, &self.settings)
        {
            eprintln!("decade: could not write {}: {error}", path.display());
        }
    }

    /// Pin pane `id` of tab `tab` of workspace `workspace` to wait for
    /// its client's app id when it is empty, or unpin it.
    fn set_pinned(&mut self, workspace: usize, tab: usize, id: usize, on: bool) {
        let entry = &self.workspaces[workspace].tabs[tab];
        let Some(pane) = entry.layout.pane(id) else {
            return;
        };
        let app_id = (entry.clients_in(pane).next())
            .and_then(|client| clients::app_id(client.toplevel.wl_surface()));
        let entry = &mut self.workspaces[workspace].tabs[tab];
        if !on {
            entry.unpin(id);
            self.prune(workspace, tab, id);
        } else if let Some(app_id) = app_id {
            entry.pin(id, app_id);
        }
        self.chrome_changed();
        self.schedule_save();
    }

    /// Mark pane `id` of tab `tab` of workspace `workspace` as a scratch
    /// pane, or unmark it. An empty transient pane that loses the mark is
    /// removed.
    fn set_scratch(&mut self, workspace: usize, tab: usize, id: usize, on: bool) {
        let shown = &mut self.workspaces[workspace];
        let Some(pane) = shown.tabs[tab].layout.pane(id) else {
            return;
        };
        if shown.is_scratch(pane) == on {
            return;
        }
        let name = pane.name.clone();
        shown.toggle_scratch(&name);
        self.prune(workspace, tab, id);
        self.chrome_changed();
        self.schedule_save();
    }

    /// The index of the active tab of the workspace on screen.
    fn tab_index(&self) -> usize {
        self.workspaces[self.current()].active_tab
    }

    fn client_geometry(&self, pane: &Pane) -> (Point<i32, Logical>, Size<i32, Logical>) {
        let rect = self.client_area(pane);
        (
            rect.loc.to_f64().to_logical(self.scale).to_i32_round(),
            rect.size.to_f64().to_logical(self.scale).to_i32_round(),
        )
    }

    /// Give `popup` the positioner it asked for and the place it takes,
    /// kept inside the client area of the pane showing its toplevel.
    fn place_popup(&self, popup: &PopupSurface, positioner: PositionerState) {
        let kind = PopupKind::Xdg(popup.clone());
        let bounds = find_popup_root_surface(&kind).ok().and_then(|root| {
            let (workspace, tab, id) = self.pane_of_surface(&root)?;
            let pane = self.workspaces[workspace].tabs[tab].layout.pane(id)?;
            let (_, client) = self.client_geometry(pane);
            Some((client, get_popup_toplevel_coords(&kind)))
        });
        let geometry = match bounds {
            Some((client, parent)) => popup_geometry(positioner, client, parent),
            None => positioner.get_geometry(),
        };
        popup.with_pending_state(|state| {
            state.positioner = positioner;
            state.geometry = geometry;
        });
    }

    /// Dismiss every popup open over a pane. When one held a grab, end it
    /// and give the keyboard back to the focused pane.
    fn dismiss_popups(&mut self) {
        let grabbed = match self.popup_grab.take() {
            Some(mut grab) if !grab.has_ended() => {
                grab.ungrab(PopupUngrabStrategy::All);
                Some(grab)
            }
            _ => None,
        };
        for workspace in &self.workspaces {
            for tab in &workspace.tabs {
                for client in tab.clients.values() {
                    let root = client.toplevel.wl_surface();
                    let open: Vec<PopupKind> = PopupManager::popups_for_surface(root)
                        .map(|(popup, _)| popup)
                        .collect();
                    for popup in open {
                        let _ = PopupManager::dismiss_popup(root, &popup);
                    }
                }
            }
        }
        let Some(grab) = grabbed else {
            return;
        };
        let serials = [
            grab.serial(),
            grab.previous_serial().unwrap_or(grab.serial()),
        ];
        let serial = SERIAL_COUNTER.next_serial();
        let keyboard = self.seat.get_keyboard().unwrap();
        if serials.iter().any(|&held| keyboard.has_grab(held)) {
            keyboard.unset_grab(self);
        }
        let pointer = self.seat.get_pointer().unwrap();
        if serials.iter().any(|&held| pointer.has_grab(held)) {
            pointer.unset_grab(self, serial, self.now());
        }
        let surface = (self.tab().toplevel(self.layout().focused))
            .map(|toplevel| toplevel.wl_surface().clone());
        keyboard.set_focus(self, surface, serial);
    }

    /// The output's mode at the window's size and the host's refresh rate.
    fn mode(&self) -> Mode {
        Mode {
            size: self.size,
            refresh: self.refresh,
        }
    }

    /// Gives the output the host's refresh rate.
    fn refreshed(&mut self, millihertz: u32) {
        self.refresh = i32::try_from(millihertz).unwrap_or(i32::MAX);
        let mode = self.mode();
        self.output
            .change_current_state(Some(mode), None, None, None);
        self.output.set_preferred(mode);
    }

    fn send_scale(&self, surface: &WlSurface) {
        with_states(surface, |states| {
            with_fractional_scale(states, |fractional| {
                fractional.set_preferred_scale(self.scale);
            });
        });
    }
}

/// Where the corner of `surface`'s window geometry sits from the corner of
/// its buffer.
fn window_origin(surface: &WlSurface) -> Point<i32, Logical> {
    with_states(surface, |states| {
        let mut cached = states.cached_state.get::<SurfaceCachedState>();
        cached.current().geometry.map(|geometry| geometry.loc)
    })
    .unwrap_or_default()
}

/// The popups open over `toplevel`, topmost first, each with where its
/// buffer's corner sits from the corner of the toplevel's window geometry.
fn popups_over(toplevel: &WlSurface) -> impl Iterator<Item = (PopupKind, Point<i32, Logical>)> {
    PopupManager::popups_for_surface(toplevel).map(|(popup, offset)| {
        let at = offset - popup.geometry().loc;
        (popup, at)
    })
}

/// The rectangle a popup takes, relative to its parent's window geometry,
/// moved by its positioner to fit a pane's client area of size `client`
/// where the parent's window geometry has its corner at `parent`.
fn popup_geometry(
    positioner: PositionerState,
    client: Size<i32, Logical>,
    parent: Point<i32, Logical>,
) -> Rectangle<i32, Logical> {
    let area = Rectangle::new((-parent.x, -parent.y).into(), client);
    positioner.get_unconstrained_geometry(area)
}

fn send_frames_surface_tree(surface: &WlSurface, time: u32) {
    with_surface_tree_downward(
        surface,
        (),
        |_, _, &()| TraversalAction::DoChildren(()),
        |_, states, &()| {
            for callback in states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .frame_callbacks
                .drain(..)
            {
                callback.done(time);
            }
        },
        |_, _, &()| true,
    );
}

/// Whether a surface under `surface` has asked for a frame callback that
/// has not been answered.
fn waits_for_frame(surface: &WlSurface) -> bool {
    let mut waits = false;
    with_surface_tree_downward(
        surface,
        (),
        |_, _, &()| TraversalAction::DoChildren(()),
        |_, states, &()| {
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            waits |= !attributes.current().frame_callbacks.is_empty();
        },
        |_, _, &()| true,
    );
    waits
}

#[derive(Default)]
struct ClientState {
    compositor_state: CompositorClientState,
}

impl ClientData for ClientState {}

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().compositor_state
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<State>(surface);
        if let Some((workspace, tab, id)) = self.pane_of_any_surface(surface) {
            self.pane_changed(self.workspaces[workspace].tabs[tab].info(id).id);
        }
        self.finish_captures(surface, false);
        self.popups.commit(surface);
        self.popups.cleanup();
        if let Some(PopupKind::Xdg(popup)) = self.popups.find_popup(surface)
            && !popup.is_initial_configure_sent()
        {
            let _ = popup.send_configure();
        }
        if let Some(i) = self
            .unplaced
            .iter()
            .position(|toplevel| toplevel.wl_surface() == surface)
        {
            let app_id = clients::app_id(surface);
            let toplevel = self.unplaced.remove(i);
            let pid = surface
                .client()
                .and_then(|client| client.get_credentials(&self.display_handle).ok())
                .map(|credentials| credentials.pid as u32);
            let expected = pid
                .and_then(|pid| self.expecting(pid))
                .map(|(index, tab, id)| (index, tab, id, false));
            let placed = expected.or_else(|| {
                (self.workspaces.iter().enumerate())
                    .filter(|(_, workspace)| workspace.asleep.is_none())
                    .find_map(|(index, workspace)| {
                        let prefix = workspace::app_id_prefix(workspace.id);
                        workspace.tabs.iter().enumerate().find_map(|(tab, entry)| {
                            let (id, terminal_tab) = entry.place(app_id.as_deref(), &prefix)?;
                            Some((index, tab, id, terminal_tab))
                        })
                    })
            });
            let (workspace, tab, id, terminal_tab) = match placed {
                Some(placed) => placed,
                None => {
                    let (workspace, tab, at, into) = pid
                        .and_then(|pid| self.launched_from(pid))
                        .filter(|&(workspace, ..)| self.workspaces[workspace].asleep.is_none())
                        .unwrap_or_else(|| {
                            let shown = &self.workspaces[self.current()];
                            (
                                self.current(),
                                shown.active_tab,
                                shown.layout().focused,
                                false,
                            )
                        });
                    self.wake_workspace(self.workspaces[workspace].id);
                    let base = app_id.as_deref().unwrap_or("window");
                    let id = if into {
                        at
                    } else {
                        let id = self.workspaces[workspace].add_pane(tab, at, base, None);
                        self.relayout_workspace(workspace);
                        id
                    };
                    (workspace, tab, id, false)
                }
            };
            let client = PaneClient::new(toplevel, app_id, pid, terminal_tab);
            self.workspaces[workspace].add_client(tab, id, client);
            self.configure(workspace, tab, id);

            // ghostty draws itself focused until its first keyboard leave,
            // so each new window gets focus once before it returns to the
            // focused pane
            let keyboard = self.seat.get_keyboard().unwrap();
            keyboard.set_focus(self, Some(surface.clone()), SERIAL_COUNTER.next_serial());
            let focused = self.layout().focused;
            self.focus(focused);
        }
        if let Some((workspace, tab, id)) = self.pane_of_surface(surface)
            && let entry = &self.workspaces[workspace].tabs[tab]
            && let Some(pane) = entry.layout.pane(id)
            && entry
                .clients_in(pane)
                .any(|client| !client.toplevel.is_initial_configure_sent())
        {
            self.configure(workspace, tab, id);
        }
    }
}

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        self.output.enter(surface.wl_surface());
        self.unplaced.push(surface);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.unplaced.retain(|toplevel| toplevel != &surface);
        let Some((workspace, tab, id)) = self.pane_of_surface(surface.wl_surface()) else {
            return;
        };
        let shown = &mut self.workspaces[workspace];
        let closing = shown.tabs[tab].closing;
        shown.tabs[tab].remove_client(id, &surface);
        let Some(pane) = shown.tabs[tab].layout.pane(id) else {
            return;
        };
        if !pane.tabs.is_empty() {
            self.configure(workspace, tab, id);
            self.refocus(workspace, tab);
            self.chrome_changed();
            return;
        }
        let scratch = (shown.scratch.iter()).position(|scratch| scratch.pane == pane.name);

        // the next program for a scratch pane starts only once its
        // occupant has gone, and not in a workspace or tab that is closing
        let next = scratch
            .filter(|_| !closing)
            .and_then(|index| Some((index, shown.scratch[index].next.take()?)));
        if let Some((index, next)) = next {
            self.start_scratch(workspace, index, next);
        }
        if self.prune(workspace, tab, id) {
            return;
        }
        if self.workspaces[workspace].tabs[tab].closing {
            self.finish_closing(workspace);
        } else {
            self.refocus(workspace, tab);
        }
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        self.output.enter(surface.wl_surface());
        self.place_popup(&surface, positioner);
        let _ = self.popups.track_popup(PopupKind::Xdg(surface));
    }

    fn grab(&mut self, surface: PopupSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let Some(seat) = Seat::<State>::from_resource(&seat) else {
            return;
        };
        let popup = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&popup) else {
            return;
        };
        let Ok(mut grab) = self.popups.grab_popup(root, popup, &seat, serial) else {
            return;
        };
        let keyboard = seat.get_keyboard().unwrap();
        let previous = grab.previous_serial().unwrap_or(serial);
        if keyboard.is_grabbed() && !keyboard.has_grab(serial) && !keyboard.has_grab(previous) {
            grab.ungrab(PopupUngrabStrategy::All);
            return;
        }
        keyboard.set_focus(self, grab.current_grab(), serial);
        keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        let pointer = seat.get_pointer().unwrap();
        let previous = grab.previous_serial().unwrap_or_else(|| grab.serial());
        if pointer.is_grabbed() && !pointer.has_grab(serial) && !pointer.has_grab(previous) {
            grab.ungrab(PopupUngrabStrategy::All);
            return;
        }
        pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        self.popup_grab = Some(grab);
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        self.place_popup(&surface, positioner);
        surface.send_repositioned(token);
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _: &wl_buffer::WlBuffer) {}
}

impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl DmabufHandler for State {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(&mut self, _: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        if self.gpu.renderer.import_dmabuf(&dmabuf, None).is_ok() {
            let _ = notifier.successful::<State>();
        } else {
            notifier.failed();
        }
    }
}

impl SeatHandler for State {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<State> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, seat: &Seat<State>, focused: Option<&WlSurface>) {
        let dh = &self.display_handle;
        let client = focused.and_then(|surface| dh.get_client(surface.id()).ok());
        set_data_device_focus(dh, seat, client.clone());
        set_primary_focus(dh, seat, client);
    }
    fn cursor_image(&mut self, _: &Seat<State>, image: CursorImageStatus) {
        self.cursor = image;
        let ids: Vec<usize> = self.welcomed().collect();
        for id in ids {
            self.send_cursor(id);
        }
    }
}

impl OutputHandler for State {}

impl FractionalScaleHandler for State {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        self.send_scale(&surface);
    }
}

delegate_compositor!(State);
delegate_xdg_shell!(State);
delegate_shm!(State);
delegate_dmabuf!(State);
delegate_seat!(State);
delegate_data_device!(State);
delegate_primary_selection!(State);
delegate_output!(State);
delegate_fractional_scale!(State);
delegate_viewporter!(State);

#[cfg(test)]
mod tests {
    use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_positioner::{
        Anchor, ConstraintAdjustment, Gravity,
    };

    use super::*;

    #[test]
    fn a_popup_requested_near_the_edge_of_a_pane_is_kept_inside_the_pane() {
        let client = Size::from((400, 300));
        let parent = Point::from((10, 20));
        let positioner = PositionerState {
            rect_size: (200, 150).into(),
            anchor_rect: Rectangle::new((360, 260).into(), (1, 1).into()),
            anchor_edges: Anchor::BottomRight,
            gravity: Gravity::BottomRight,
            constraint_adjustment: ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY,
            ..PositionerState::default()
        };
        let mut placed = popup_geometry(positioner, client, parent);
        placed.loc += parent;
        assert!(
            Rectangle::from_size(client).contains_rect(placed),
            "{placed:?}"
        );
        assert_eq!(placed.size, positioner.rect_size);
    }

    #[test]
    fn a_popup_placed_again_in_a_smaller_pane_is_kept_inside_the_smaller_pane() {
        let parent = Point::from((10, 20));
        let positioner = PositionerState {
            rect_size: (200, 150).into(),
            anchor_rect: Rectangle::new((100, 100).into(), (1, 1).into()),
            anchor_edges: Anchor::BottomRight,
            gravity: Gravity::BottomRight,
            constraint_adjustment: ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY,
            ..PositionerState::default()
        };
        let smaller = Size::from((250, 200));
        let mut placed = popup_geometry(positioner, smaller, parent);
        placed.loc += parent;
        assert!(
            Rectangle::from_size(smaller).contains_rect(placed),
            "{placed:?}"
        );
    }
}
