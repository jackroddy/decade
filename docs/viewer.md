# The viewer protocol

A decade server runs the compositor and owns every pane. A viewer shows one
of the server's workspaces in a window. It draws the chrome around the panes
and sends commands and input back. This document is the wire between them.
It borrows Wayland's wire format and drops its object model. It is decade's
own protocol. Nothing here promises compatibility with Wayland or anything
else.

This is version 2. The viewer is a una app. The server keeps the state the
chrome is drawn from and sends it to the viewer. The viewer sends back the
commands a person gives. The server renders each pane's client into a buffer
of its own and draws no chrome. "What changed from version 1" lists the
differences.

Version 2 defines a local viewer on the same machine as the server.
Buffers cross as dmabufs. File descriptors travel beside messages. A remote
viewer will use the same messages over a network stream. Encoded frames will
take the place of dmabufs. Version 2 reserves room for that without defining
it.

Only data crosses this wire. No box or widget travels on it.
`decade-channel` speaks decade's channel. That is a different wire. This
document does not describe it.

## Transport

A local viewer connects to the server's unix stream socket. This document
does not fix the socket's path.

Either side may close the connection at any time. A viewer that closes has
detached. The server keeps running.

## Wire format

Every message starts with an 8-byte header. Its arguments follow. All
integers are little-endian.

| bytes | field | meaning |
|---|---|---|
| 0–3 | length | the whole message in bytes, header included, a multiple of 4 |
| 4–5 | opcode | the message, numbered per direction |
| 6 | fds | how many file descriptors travel with the message |
| 7 | flags | 0 in versions 1 and 2 |

A message is at most 1 MiB long. A receiver rejects a longer message, a
nonzero `flags` and an opcode it does not know. It sends `error` and closes.
With the `fds` count, a receiver of a later version can skip a message it
does not know.

Arguments follow in the order a message lists them. Each takes a whole
number of 4-byte words.

| type | encoding |
|---|---|
| `u32`, `i32` | one word |
| `u64` | two words, low word first |
| `f32` | an IEEE 754 single-precision number in one word |
| `fixed` | a signed 24.8 fixed-point number in one word, as in Wayland |
| `scale` | a `u32` holding a scale in 120ths: 120 is 1, 150 is 1.25 |
| `string` | a `u32` byte count, then UTF-8 bytes with no terminator, padded with zeros to a word |
| `fd` | no bytes in the message. One file descriptor, passed as `SCM_RIGHTS` ancillary data on the socket |

A flag or a yes-or-no field is a `u32` that holds 0 or 1. A string that has
no value is empty.

### File descriptors

On a Linux stream socket, the kernel delivers ancillary data with the first
byte of the `sendmsg` call that carried it. The rules below follow from that.

- A sender passes a message's fds in the same `sendmsg` call as the
  message's first byte, never later.
- A sender passes at most 28 fds in one `sendmsg` call.
- A receiver reads with ancillary space for at least 28 fds. If the kernel
  reports truncated ancillary data (`MSG_CTRUNC`), the receiver sends
  `error` and closes.
- The receiver keeps received fds in a queue. A message takes its `fds`
  count from the front of the queue, in the order its arguments list them. A
  complete message whose fds are not all in the queue is an error.

### Ids

The server gives each workspace, group, tab and pane an id. Every id is a
nonzero `u32`. A 0 in an id field means none. An id is unique among
things of its kind for as long as the server runs. The server never reuses
one.

A tab is one split tree of panes in a workspace. A pane may hold several
programs' windows. Each window shows in a tab of the pane's own. This
document calls those pane tabs. A pane tab has no id. The pane and its
index among its pane tabs name it.

## Hello

The viewer speaks first. `hello` has this exact layout in every version of
the protocol. Any server can read it.

`hello(version: u32, transport: u32, width: u32, height: u32, scale: scale)`
: `version` is the newest protocol version the viewer speaks. `transport` is
  0 for a local viewer. `width` and `height` are the window's size in
  logical pixels. `scale` is the host's scale for it.

Right after `hello`, the viewer sends `cells` and then `formats`. The server
sends no `buffer` or `frame` until both have arrived.

`cells(width: u32, height: u32, columns: u32, rows: u32)`
: Viewer to server. `width` and `height` are the size in physical pixels of
  one cell of una's grid. `columns` and `rows` are the size in cells of the
  area the panes share in the window. The viewer sends `cells` again
  whenever any of the four changes. The area changes when the window changes
  size or the sidebar opens or closes.

The server answers with `welcome`, then the whole chrome state (see Chrome
state), then everything else.

`welcome(version: u32)`
: The version both sides use from now on. It is the lower of the two. A server
  that cannot speak any version the viewer offers sends `error` and closes.

The server speaks only version 2. It answers a `hello` whose version is 1
with `error` and closes. A viewer that receives a `welcome` below 2 sends
`error` and closes.

Before `welcome`, the viewer may send nothing but `hello`, `cells` and
`formats`. The one exception is `list` (see Listing), which a client that
only wants the workspace list sends in place of `hello`.

## Size and scale

A window's physical size is `round(logical size × scale)`. The viewer
computes it the way the host does. A size or position in this document is in
physical pixels unless it says logical pixels or cells.

Each pane's client has one size. Only one viewer can decide the size of the
panes. The **active viewer** is the one that most recently sent `hello`,
`resize`, `cells`, `key` or `button`. Pointer motion and scrolling do not
change the active viewer.

`resize(width: u32, height: u32, scale: scale)`
: Viewer to server, when the window's logical size or scale changes.

The server sizes every pane. It does so whether or not a viewer shows it. It
lays each tab's tree out over the columns and rows of the active viewer's
`cells`. A pane's client fills the cells inside the pane's outline. A pane
with more than one pane tab gives one row of those to its strip of tabs.
una's `Pane::client_rect` counts the same cells. The client's size is those
columns and rows times the cell size. With no viewer attached, every pane
keeps its last size.

A viewer that is not active lays the same tree out over its own columns and
rows. Its panes may then differ from the size of their buffers.

The viewer shows a pane's buffer one to one when the buffer's size matches
the size una reports for the pane in `SurfaceSignal::size`. Otherwise it
scales the buffer to fit the pane. It keeps the aspect ratio.

## Pane buffers

### Formats

The server can only allocate buffers the viewer's host can import. The
viewer tells it what the host accepts before the first buffer.

`formats(count: u32, then for each: format: u32, modifier: u64)`
: Viewer to server. The pairs are every DRM fourcc and modifier the host can
  import. una lists them in `App::dmabuf_formats`. The viewer sends
  `formats` again whenever that list changes.

The server picks a format it can render to that the host also lists. It
falls back to `LINEAR` when nothing else matches.

### Buffers

The server renders each pane's client into a dmabuf. The client's popups
and subsurfaces go into the same dmabuf. The server keeps one pool of
buffers for each pane and each viewer that shows it. It allocates the pool's
buffers at the pane's size.

A buffer belongs to the server until it sends it in `frame`. It belongs to
the viewer from then until the viewer sends `release`. The server never
draws into a buffer the viewer holds.

una keeps showing the last buffer the viewer presented on a pane until the
viewer presents another. The viewer therefore always holds at least one
buffer of each pane it shows. A pool has at least three buffers.

Buffer ids are unique on the connection. Every message about a buffer also
names its pane.

`buffer(pane: u32, id: u32, width: u32, height: u32, format: u32,
modifier: u64, planes: u32, then for each plane: fd, offset: u32, stride:
u32)`
: Server to viewer. Announces a dmabuf of `pane` before the first `frame`
  that uses it. The server sends it once per buffer. Row 0 is the top.

`buffer_failed(pane: u32, id: u32)`
: Viewer to server. The viewer cannot show buffer `id`. That is so when
  `App::dmabuf_formats` does not list the buffer's format and modifier, or
  when `Surface::present_dmabuf` returns an error. The server forgets the
  buffer. It allocates another in a different format or modifier, or in
  `LINEAR`.

`forget(pane: u32, id: u32)`
: Server to viewer. The server will not use the buffer again. The viewer
  drops it. The server sends this only for a buffer the viewer does not
  hold.

`frame(pane: u32, id: u32, fence: u32, then if fence is 1: fd)`
: Server to viewer. Buffer `id` holds a new frame of `pane`. The frame
  has the buffer's size. The viewer presents it on the pane with
  `Surface::present_dmabuf`.
: When `fence` is 1, the fd is a sync_file that signals when the server has
  finished rendering into the buffer. una passes no fence to the host. The
  viewer therefore waits on the fence before it presents the buffer. When
  `fence` is 0, the buffer relies on implicit sync.

`release(pane: u32, id: u32, fence: u32, then if fence is 1: fd)`
: Viewer to server. The viewer and its host are done with buffer `id`. The
  viewer sends it when una runs the `released` callback it gave
  `Surface::present_dmabuf` for the buffer. When `fence` is 1, the fd is a
  sync_file that signals when the host's last read finishes. The server
  waits on it before drawing into the buffer again. When `fence` is 0, the
  host released the buffer under implicit sync. una gives the viewer no
  fence. A una viewer therefore sends 0.

### The panes a viewer shows

A viewer shows the workspace that `showing` names. Of that workspace, it
shows the visible panes of the tab the workspace shows. Those are every pane
of the tab's tree, or only the zoomed pane while one is zoomed.

The server sends `frame` only for a pane the viewer shows. When the viewer
stops showing a pane, it drops the pane's una surface. una then runs the
`released` callback of each buffer the viewer presented on it. The server
forgets the pane's buffers as they come back. A pane that closes goes the
same way.

### Pacing

`ready(pane: u32)`
: Viewer to server. Now is a good time for the pane's next frame. It means
  what a Wayland frame callback means. The server sends at most one `frame`
  for the pane per `ready` for that pane. `ready` does not accumulate. A
  second `ready` for a pane before its next `frame` counts as one. The
  server ignores a `ready` for a pane the viewer does not show.

The server renders a pane for a viewer only when it has a `ready` for the
pane from that viewer and the pane has changed since that viewer's last
frame of it. A pane changes when its client commits or when the pane
changes size. With no viewer attached, the server renders nothing.

The viewer sends `ready` for a pane when the host asks for that pane's
next frame. una reports that through `Surface::on_frame`. The viewer asks
for it when it first shows the pane and again with each `frame` of the
pane. A pane the host does not draw, such as one in a hidden window, gets
no `ready`.

### Frame callbacks to clients

The server sends a client its Wayland frame callbacks only while some
viewer shows the client. A viewer shows a client when it shows the client's
pane and the pane shows the client's pane tab. After a `ready` for the pane
from any viewer, the server sends any frame that `ready` allows. It then
sends the pane's client its frame callbacks.

A client that no viewer shows gets no frame callbacks. The server does not
render it. That covers a client in a pane tab that is not shown, in a
tab that is not shown, on a workspace no viewer shows, and on a server with
no viewer attached. When a viewer shows the client again, the next `ready`
for its pane brings a frame and the callbacks.

### Changing size

Frames of the old size may still arrive after a pane changes size. The
server rendered them first. A frame's size is always its buffer's size. The
viewer scales an old-size frame to fit. It does the same when sizes differ
for any other reason.

The server forgets each old-size buffer once the viewer has released it. It
allocates new buffers at the new size.

## Chrome state

The server holds the state the viewer draws the chrome from. After
`welcome`, it sends the whole state as the messages of this section, in this
order.

1. `groups`
2. one `workspace` for each workspace
3. `order`
4. one `tab` for each tab of every workspace
5. one `title` for each pane whose client has a title
6. one `agents` for each workspace that has agents
7. one `point` for each workspace whose agent points at a pane
8. `recordings`, `driven` and `consent`
9. `settings` and `sidebar`
10. `showing`

The viewer has the whole state once `showing` arrives. After that the
server sends a message of this section whenever the state it carries
changes. It sends the change to every viewer. A viewer's own commands reach
it back the same way.

Each message replaces what it describes. The viewer keeps no part of the
old value.

### Workspaces and groups

`groups(count: u32, then for each: id: u32, name: string, folded: u32)`
: Server to viewer. Every group in the order the sidebar lists them.
  `folded` is 1 when the open sidebar shows only the group's header.

`workspace(id: u32, name: string, cwd: string, branch: string, group: u32,
asleep: u32, tab: u32, count: u32, then for each: tab: u32)`
: Server to viewer. One workspace that is new or has changed.

| field | meaning |
|---|---|
| `id` | the workspace |
| `name` | its name |
| `cwd` | its working directory, a full path |
| `branch` | the git branch checked out in `cwd`, empty when none |
| `group` | the group it is in, 0 when none |
| `asleep` | 1 while the workspace sleeps |
| `tab` | the tab the workspace shows |
| `count`, then each `tab` | the workspace's tabs, in the order the top bar shows them |

`workspace_closed(id: u32)`
: Server to viewer. The workspace and its tabs and panes are gone.

`order(count: u32, then for each: id: u32)`
: Server to viewer. Every workspace in the order the picker shows them.

`showing(id: u32)`
: Server to viewer. The workspace this viewer shows. Each viewer shows its
  own workspace. This keeps its version 1 meaning.

### Tabs and panes

`tab(id: u32, workspace: u32, seen: u32, name: string, focused: u32, zoom:
u32, float: u32, float_columns: u32, float_rows: u32, nodes: u32, then for
each node: kind: u32, value: u32, ratio: f32,
then panes: u32, then for each pane: id: u32, name: string, flags: u32,
waiting: string, shown: u32, count: u32, then for each: label: string)`
: Server to viewer. One tab and its tree of panes, when the tab is new or
  has changed.

| field | meaning |
|---|---|
| `id` | the tab |
| `workspace` | the workspace it is in |
| `seen` | the serial of the newest `layout` for this tab from this viewer that the server has handled, or 0 |
| `name` | the name the person gave the tab, empty when none |
| `focused` | the focused pane |
| `zoom` | the zoomed pane, 0 when none |
| `float` | the pane floating over the split, 0 when none |
| `float_columns`, `float_rows` | the size in cells asked for the floating pane, 0 when none floats |
| `nodes`, then each node | the tree, node by node, in preorder |
| `panes`, then each pane | every pane of the tree |

Each node takes three words.

| `kind` | node | `value` | `ratio` |
|---|---|---|---|
| 0 | a pane | the pane's id | 0 |
| 1 | a split side by side, the first child on the left | 0 | the share of the columns the first child takes |
| 2 | a split one above the other, the first child on top | 0 | the share of the rows the first child takes |

A split's two subtrees follow it. The first child's subtree comes first.
Kinds 1 and 2 are una's `Axis::Horizontal` and `Axis::Vertical`.

A floating pane stays in the tree, and its slot keeps its place. una's
`PaneTree::float` draws the pane centred over the split, cut to the
tab's cells. The server sizes the pane's client to those cells. A zoom
of another pane hides the float, and a zoom of the floating pane ends
it.

Each pane carries these fields.

| field | meaning |
|---|---|
| `id` | the pane |
| `name` | its name |
| `flags` | the bits below |
| `waiting` | the app id a pinned pane with no client waits for, empty when none |
| `shown` | the index of the pane tab the pane shows |
| `count`, then each `label` | the pane's pane tabs, with the text on each one's pill |

| bit | flag |
|---|---|
| 1 | pinned. The pane stays, waiting for its program, when its last client goes. |
| 2 | a scratch pane, where agents show things |
| 4 | accepts captures. An agent may capture the pane without asking. |
| 8 | accepts input. An agent may play input in the pane without asking. |
| 16 | restartable. The pane's shell exited, and Enter or the restart button starts it again. |

The label of a tab in the top bar is the label of the pane tab its focused
pane shows. The viewer works it out from `tab`.

`tab_closed(id: u32)`
: Server to viewer. The tab and its panes are gone.

`title(pane: u32, title: string)`
: Server to viewer. The window title of the client the pane shows. It is
  empty when the client has none.

### Agents

`agents(workspace: u32, count: u32, then for each agent: the fields below)`
: Server to viewer. Every agent of the workspace. The server sends it
  whenever any of them changes. An empty list means the workspace has none.

| field | type | meaning |
|---|---|---|
| `name` | `string` | the agent's name |
| `pane` | `u32` | the pane the agent runs in, 0 when none |
| `state` | `u32` | 0 for no state reported, 1 idle, 2 working, 3 done, 4 needs attention |
| `dim` | `u32` | 0 for a live agent, 1 when it disconnected, 2 when it has no pane |
| `age` | `u32` | milliseconds a live agent has held `state`, or since a dim one was last seen |
| `message` | `string` | the agent's question, or else its activity |
| `model` | `string` | the model it runs on |
| `context_used`, `context_limit` | `u64`, `u64` | how much of its context window it has used, both 0 when not reported |
| `tokens_in`, `tokens_out` | `u64`, `u64` | the tokens its session has read and written, both 0 when not reported |
| `subagents` | `u32` | how many sub-agents follow |

Each sub-agent follows its agent with three fields.

| field | type | meaning |
|---|---|---|
| `name` | `string` | the sub-agent's name |
| `activity` | `string` | what it is doing now, in one line |
| `state` | `u32` | 1 working, 2 done, 3 failed |

The viewer counts each `age` on from the moment the message arrives. It
works out from the agents everything the chrome shows about them. That
covers each card, each popover, the state on a tab and a pane that needs
attention.

### Marks on panes

`point(workspace: u32, pane: u32, age: u32, note: string)`
: Server to viewer. The pane the workspace's agent points at. It is 0 when
  none. `age` is the milliseconds since the agent pointed. `note` is the
  text of a tag on the pane's outline. It is empty when none. The viewer
  draws the pulse from `age`.

`recordings(count: u32, then for each: pane: u32, age: u32)`
: Server to viewer. Every pane an agent records and the milliseconds each
  recording has run.

`driven(pane: u32, age: u32, label: string)`
: Server to viewer. The pane an agent's input plays in. It is 0 when none.
  `age` is the milliseconds the input has played. `label` is the text of the
  pane's tag.

### Consent

An agent may ask the person whether it may do something to a pane. The
server keeps the request until a viewer answers it or it times out. Every
viewer shows the request while it waits.

`consent(request: u32, kind: u32, pane: u32, question: string, detail:
string, path: string)`
: Server to viewer. The request waiting for an answer. `request` is 0 when
  none waits. The other fields are then 0 or empty. The server writes
  `question`, `detail` and `path` for a person to read. `path` is the file
  the agent will write. It is empty when none.

| `kind` | the agent asks to | answers the viewer offers |
|---|---|---|
| 1 | take a screenshot | allow once, allow and accept captures, deny |
| 2 | save a screenshot to a file | allow once, allow and accept captures, deny |
| 3 | record the pane | allow once, allow and accept captures, deny |
| 4 | play input in the pane | allow once, allow and accept input, deny |
| 5 | resize the pane | allow, deny |

### Settings and sidebar

`settings(follow_pointer: u32, side_buttons: u32)`
: Server to viewer. `follow_pointer` is 1 when moving the pointer onto a
  pane focuses it. `side_buttons` is 1 when the side mouse buttons reach
  clients.

`sidebar(open: u32)`
: Server to viewer. Whether the sidebar is open.

## Commands

The viewer sends a command when the person changes something the server
holds. Each command names the workspace, tab, group or pane it acts on. The
server applies it and sends the change as chrome state. The server ignores
a command that names something gone.

A command that changes only the chrome stays in the viewer. Opening the
palette is one.

### Layout

The viewer builds a una `PaneTree` from each `tab` it shows. It applies a
change to that tree at once. Dragging a boundary, dragging a pane onto
another, zooming, floating a pane, focusing a pane and showing a pane tab
all change it. The
person may make each change with the pointer or with a chord. The viewer
then sends the whole tree in `layout`.

`layout(serial: u32, tab: u32, focused: u32, zoom: u32, float: u32,
float_columns: u32, float_rows: u32, nodes: u32, then for each node: kind:
u32, value: u32, ratio: f32, then panes: u32, then for each pane: id: u32,
shown: u32)`
: Viewer to server. The tab's tree as the viewer now has it. The float and
  the nodes are encoded as in `tab`. Each pane carries the index of the pane tab it
  shows. `serial` numbers this `layout`. Each serial is higher than the
  viewer's last.
: The server adopts the tree when it holds the same panes as the server's
  tree for the tab. Otherwise it keeps its own. Either way it sends `tab`
  with `seen` set to `serial`.

The viewer ignores a `tab` whose `seen` is older than the newest `layout` it
sent for that tab. A `tab` the server sent before it handled the change then
cannot undo it. The viewer takes every other `tab` in place of its own
tree.

### Panes

`close_pane(pane: u32)`
: Viewer to server. The person pressed the x on the pane's bar. The server
  decides whether the pane closes.

`new_pane(pane: u32)`
: Viewer to server. Open a new pane with a shell beside `pane`.

`new_pane_tab(pane: u32)`
: Viewer to server. Start a shell in a new pane tab of `pane`.

`restart(pane: u32)`
: Viewer to server. Start the pane's program again. The restart button
  sends it.

`set_flag(pane: u32, flag: u32, on: u32)`
: Viewer to server. Turn one of the pane's flags on or off. `flag` is one
  of the bits 1, 2, 4 and 8 of the pane flags in `tab`.

`rename_pane(pane: u32, name: string)`
: Viewer to server. Give the pane a new name.

`launch(workspace: u32, count: u32, then for each: arg: string)`
: Viewer to server. Start the program the arguments name in the workspace.
  The first argument is the program.

`chord(chord: u32)`
: Viewer to server. The person pressed a clipboard chord. `chord` is 0 for
  Super+C, 1 for Super+V and 2 for Super+X. The server types keys into
  the client in the focused pane. A terminal decade started has an app id
  that starts with `decade.`. It gets Ctrl+Shift+C for copy and cut, and
  Ctrl+Shift+V for paste. Any other client gets Ctrl+C, Ctrl+V or Ctrl+X.

### Tabs

`new_tab(workspace: u32)`
: Viewer to server. Add a tab with one pane and a shell, and show it.

`show_tab(tab: u32)`
: Viewer to server. Show the tab in its workspace.

`rename_tab(tab: u32, name: string)`
: Viewer to server. Give the tab a name, or take its name away when `name`
  is empty.

`close_tab(tab: u32)`
: Viewer to server. Close the tab and the programs in it.

### Workspaces

`show_workspace(workspace: u32)`
: Viewer to server. Show the workspace in this viewer. The server answers
  with `showing`.

`new_workspace(cwd: string)`
: Viewer to server. Add a workspace in the directory `cwd` and show it in
  this viewer.

`rename_workspace(workspace: u32, name: string)`
: Viewer to server. Give the workspace a new name.

`move_workspace(workspace: u32, index: u32)`
: Viewer to server. Move the workspace to `index` in the picker's order.

`change_directory(workspace: u32, cwd: string)`
: Viewer to server. Make `cwd` the workspace's working directory.

`sleep(workspace: u32, asleep: u32)`
: Viewer to server. Put the workspace to sleep (`asleep` 1) or wake it (0).

`close_workspace(workspace: u32)`
: Viewer to server. Close the workspace and every program in it.

`clear_agents(workspace: u32)`
: Viewer to server. Return the workspace's agents that are done or need
  attention to idle.

`group_workspace(workspace: u32, group: u32)`
: Viewer to server. Put the workspace in the group, or take it out of its
  group when `group` is 0.

### Groups

`new_group(name: string)`
: Viewer to server. Add a group by that name below the others.

`rename_group(group: u32, name: string)`
: Viewer to server. Give the group a new name.

`fold_group(group: u32, folded: u32)`
: Viewer to server. Fold the group (1) or unfold it (0).

`move_group(group: u32, index: u32)`
: Viewer to server. Move the group to `index` in the sidebar's order.

`delete_group(group: u32)`
: Viewer to server. Remove the group. Its workspaces become ungrouped.

`sleep_group(group: u32, asleep: u32)`
: Viewer to server. Put every workspace in the group to sleep (`asleep` 1),
  or wake every sleeping one (0).

### Consent, settings and sidebar

`answer(request: u32, answer: u32)`
: Viewer to server. The person's answer to a consent request. `answer` is 0
  for allow once or allow, 1 for allow and accept, and 2 for deny. The first
  answer from any viewer counts. The server then sends `consent` with
  `request` 0. That closes the dialog in every viewer. The server ignores an
  answer to a request that no longer waits.

`settings(follow_pointer: u32, side_buttons: u32)`
: Viewer to server. New values for both settings.

`sidebar(open: u32)`
: Viewer to server. Open the sidebar (1) or close it (0).

## Input

The viewer routes the person's input. It sends each event to a una widget,
turns it into a command, or forwards it to the client in a pane. The
messages in this section carry what it forwards.

Pointer positions are in pixels of the pane's buffer. The origin is at the
buffer's top left. A viewer whose pane differs in size from its buffer
converts the position before sending it. Positions may be negative or beyond
the buffer's size while a button is held. Times are milliseconds from an
arbitrary start. They increase.

The server has one seat. It tracks the keys and buttons each viewer holds.
When a viewer loses focus or detaches, the server releases only that
viewer's. Messages on different viewers' connections have no order between
them. The server handles each one when it arrives.

### Keys

The viewer shows each pane on a una `Surface` that takes keys raw. While
the focused pane has keyboard focus, una gives it every press and release,
Tab included. A chord with Ctrl, Alt or Super that runs one of the
viewer's commands is the exception. una keeps back both its press and its
release. The viewer forwards the rest. That includes modifier keys as they
go down and up. A key whose press reached the server gets its release even
when keyboard focus has moved to a una widget since. Two kinds of key need
the server.

- Super+C, Super+V and Super+X go as `chord`.
- Enter goes as `key`. When the focused pane is restartable, the server
  starts its program again and passes the key to no client.

`key(time: u32, keycode: u32, pressed: u32)`
: A key went down (`pressed` 1) or up (0). `keycode` is a Linux evdev code.
  The server owns the keymap. The host's layout plays no part. The
  server works out the modifier state from the keys it receives. The key
  goes to the client in the focused pane of the tab that the viewer's
  workspace shows. The server repeats keys for clients itself. A viewer
  sends no repeats.

`keys(locked: u32, count: u32, then for each: keycode: u32)`
: The window gained keyboard focus. `locked` holds the host's lock state.
  Bit 0 is Caps Lock and bit 1 is Num Lock. The keycodes are the keys held
  down, as una reports them in `Event::KeysHeld`. The server presses them
  without repeating.

`keys_released()`
: The window lost keyboard focus. The server releases every key this viewer
  had pressed.

`repeat(rate: u32, delay: u32)`
: The host's key repeat. `rate` is the keys a second once a key has been
  down `delay` milliseconds. A `rate` of 0 means no repeat. The viewer sends
  it after `welcome` when una has the host's values, and whenever the host
  changes them. The server repeats at
  the newest values any viewer sent. Until one arrives, it repeats at 25 a
  second after 200 milliseconds. Where `config.toml` sets `repeat_rate` or
  `repeat_delay`, the server gives clients that value in place of the
  viewer's.

`refresh(millihertz: u32)`
: The refresh rate of the host output the viewer's window shows on, in
  millihertz. When the window shows on several outputs, it is the highest
  of their rates. The viewer sends it after `welcome` once una knows the
  output, and whenever the rate changes. The server's output takes the
  newest rate any viewer sent. Until one arrives, the rate is 60 Hz.

`key`, `keys`, `keys_released` and `repeat` keep their version 1 layout.

### Pointer

The viewer forwards pointer events over a pane. It applies the
`follow_pointer` setting itself. When the setting is on and the pointer
moves onto another pane, the viewer focuses that pane and sends `layout`.

`pointer(time: u32, pane: u32, x: fixed, y: fixed)`
: The pointer moved to `x`, `y` in `pane`. The pane's client gets pointer
  focus if it did not have it.

`pointer_left()`
: The pointer is over no pane. It left the window or moved onto the chrome.
  The server takes pointer focus from the client that had it.

`button(time: u32, pane: u32, button: u32, pressed: u32)`
: A mouse button changed over `pane`. `button` is a Linux evdev code, such
  as `BTN_LEFT`. While a button is held, the viewer names the pane where the
  press began in every pointer message. Positions are then relative to that
  pane. A button still down when the pointer leaves the window stays down
  until its release arrives. The host's implicit grab delivers that release.
  The viewer forwards a side button only when `side_buttons` is on.

`scroll(time: u32, pane: u32, source: u32, axis: u32, amount: fixed, steps:
i32, stop: u32, inverted: u32)`
: A scroll over `pane` on one axis. `source` is 0 for a wheel, 1 for a
  finger, 2 for continuous and 3 for a wheel tilt. Wayland numbers them the
  same way. `axis` is 0 for vertical and 1 for horizontal. `amount` is in
  pixels of the pane's buffer. A positive amount scrolls down or right.
  Wayland uses the same sign. `steps` is in 120ths of a wheel notch. It is 0
  when the source has none. `stop` is 1 when a finger lifted off this axis.
  Its amount is then 0. `inverted` is 1 when the host has natural scrolling
  on.

## Cursor

The viewer draws the cursor itself with its host's cursor. The cursor then
moves at the host's rate and never waits for a frame. Each viewer may show a
different workspace. A cursor message applies only to the viewer that
receives it. It applies to the pane the viewer last named in `pointer`. The
viewer sets it on that pane with una's `Surface::set_cursor`.

`cursor_shape(shape: string)`
: Server to viewer. A named cursor from the cursor-shape protocol, such as
  `default`, `text` or `pointer`. The viewer shows the
  matching cursor from its host's theme. A client that sets a cursor
  surface of its own gets `default`.

`cursor_hidden()`
: Server to viewer. No cursor over the pane.

These keep their version 1 layout.

## Clipboard

The clipboard messages keep their version 1 layout and meaning. The viewer
bridges both selections to the host through una's clipboard calls.

Two selections cross between server and viewer.

| number | selection |
|---|---|
| 0 | the clipboard |
| 1 | the primary selection |

Either side can own a selection. The same messages run in both
directions. Only the viewer's `offer` carries `seen`. A side offers a
selection when its host or one of its own clients sets it.

`offer(selection: u32, serial: u32, seen: u32, count: u32, then for each:
mime: string)` from the viewer, and `offer(selection: u32, serial: u32,
count: u32, then for each: mime: string)` from the server
: The sender owns `selection`. Its data is available in these MIME types.
  `serial` names this offer. Each side numbers its own offers in increasing
  order.
  A newer offer from a side replaces its older one. `seen` is the serial of
  the newest offer or clear for this selection that the viewer had
  received from the server, or 0.
: The receiver presents the offer to its host or its own clients as their
  selection.

`cleared(selection: u32, serial: u32)`
: The sender no longer has data for `selection`. `serial` numbers this
  change the way it numbers offers.

Each side follows two rules, so the two sides agree.

- A side never offers back a selection it set from the other side's offer.
  When its own clients or host then report that selection as new, it sends
  nothing.
- When offers cross, the server's offer wins. The server ignores a viewer
  offer whose `seen` is older than the server's newest offer for that
  selection. The viewer adopts every server offer it receives.

`request(selection: u32, serial: u32, mime: string, then: fd)`
: The sender wants the data from offer `serial` as `mime`. The fd is the
  write end of a pipe. The owner writes the data into it and closes it. The
  requester reads until end of file. A requester that no longer wants the
  data closes the read end. An owner that cannot provide the data closes
  the write end without writing.

Data never travels inside messages. A large paste never delays frames or
input. A remote viewer cannot pass a pipe. Remote transfers will need their
own messages with flow control.

## Listing

`list` and `listing` keep their version 1 layout and meaning. They need no
`hello`.

`list()`
: Client to server, as the first message in place of `hello`. The server
  answers with `listing` and closes the connection. `decade list` uses it.

`listing(count: u32, then for each: id: u32, name: string, cwd: string,
panes: u32)`
: Server to client. Every workspace in the order the picker shows them,
  with its working directory and its number of panes.

## Closing

`close` and `error` keep their version 1 layout and meaning.

`close(message: string)`
: Server to viewer, before the server closes the connection for a reason
  other than an error, such as shutting down. `message` is for a person to
  read.

`error(message: string)`
: Either direction. `message` is for a person to read. After `error`, the
  sender closes the connection.

## What changed from version 1

In version 1 the server drew the chrome and every client into one dmabuf
for the whole window. The viewer showed it and sent raw input for the whole
window. The server routed that input.

| version 1 | version 2 |
|---|---|
| `hello` | the same layout, with version 2. The viewer sends `cells` after it. |
| `welcome` | the same, followed by the whole chrome state |
| `output` | gone. The server renders no window. Each buffer has its pane's size. |
| `resize` | unchanged |
| `formats` | unchanged in layout. The pairs come from `App::dmabuf_formats`. |
| `buffer`, `buffer_failed`, `forget`, `frame`, `release` | each names a pane. Each pane has its own pool. |
| `ready` | names a pane. The server sends no frame without one, even the first. |
| `key`, `keys`, `keys_released`, `repeat` | unchanged in layout. The viewer forwards only keys for a client. |
| `pointer`, `button`, `scroll` | each names a pane. Positions are in the pane's buffer. |
| `pointer_left` | unchanged in layout. It now means the pointer is over no pane. |
| `cursor_shape`, `cursor_hidden` | unchanged. They apply to the pane under the pointer. |
| `offer`, `cleared`, `request` | unchanged |
| `workspaces` | gone. `workspace`, `workspace_closed` and `order` carry the workspaces. |
| `showing` | unchanged. It now ends the chrome state the server sends after `welcome`. |
| `list`, `listing`, `close`, `error` | unchanged |
| `refresh` | new. The server's output had a fixed 60 Hz in version 1. |
| the server's opcode 15, which moved the host's pointer | gone. The viewer routes the pointer and moves it itself. |

The chrome state messages and the commands are new. Clients that no viewer
shows no longer get a frame callback every 500 milliseconds while the
picker is open.

## Opcodes

Opcodes that version 1 used keep their numbers. The numbers of messages
that went are not used again.

Viewer to server:

| opcode | message |
|---|---|
| 0 | `error` |
| 1 | `hello` |
| 2 | `formats` |
| 3 | `resize` |
| 4 | `buffer_failed` |
| 5 | `release` |
| 6 | `ready` |
| 7 | `key` |
| 8 | `keys` |
| 9 | `keys_released` |
| 10 | `pointer` |
| 11 | `button` |
| 12 | `scroll` |
| 13 | `offer` |
| 14 | `cleared` |
| 15 | `request` |
| 16 | `list` |
| 17 | `repeat` |
| 18 | `pointer_left` |
| 19 | `cells` |
| 20 | `layout` |
| 21 | `close_pane` |
| 22 | `new_pane` |
| 23 | `new_pane_tab` |
| 24 | `restart` |
| 25 | `set_flag` |
| 26 | `rename_pane` |
| 27 | `launch` |
| 28 | `chord` |
| 29 | `new_tab` |
| 30 | `show_tab` |
| 31 | `rename_tab` |
| 32 | `close_tab` |
| 33 | `show_workspace` |
| 34 | `new_workspace` |
| 35 | `rename_workspace` |
| 36 | `move_workspace` |
| 37 | `change_directory` |
| 38 | `sleep` |
| 39 | `close_workspace` |
| 40 | `clear_agents` |
| 41 | `group_workspace` |
| 42 | `new_group` |
| 43 | `rename_group` |
| 44 | `fold_group` |
| 45 | `move_group` |
| 46 | `delete_group` |
| 47 | `sleep_group` |
| 48 | `answer` |
| 49 | `settings` |
| 50 | `sidebar` |
| 51 | `refresh` |

Server to viewer:

| opcode | message |
|---|---|
| 0 | `error` |
| 1 | `welcome` |
| 2 | not used, was `output` |
| 3 | `buffer` |
| 4 | `forget` |
| 5 | `frame` |
| 6 | `cursor_shape` |
| 7 | `cursor_hidden` |
| 8 | `offer` |
| 9 | `cleared` |
| 10 | `request` |
| 11 | not used, was `workspaces` |
| 12 | `showing` |
| 13 | `close` |
| 14 | `listing` |
| 15 | not used, was the pointer move |
| 16 | `groups` |
| 17 | `workspace` |
| 18 | `workspace_closed` |
| 19 | `order` |
| 20 | `tab` |
| 21 | `tab_closed` |
| 22 | `title` |
| 23 | `agents` |
| 24 | `point` |
| 25 | `recordings` |
| 26 | `driven` |
| 27 | `consent` |
| 28 | `settings` |
| 29 | `sidebar` |

In both directions, opcodes from 1000 up are reserved for remote frames and
remote clipboard transfers.

## Choices for review

The issues left these details open. Each bullet is the choice this draft
makes.

- `hello` keeps its version 1 layout. Version 1 promised that. The cell size
  and the pane area travel in a new message named `cells`. The viewer sends
  it right after `hello`. A version 1 server rejects `cells` as an unknown
  opcode.
- `cells` carries the area the panes share in cells as well as the cell
  size. The server cannot know the sidebar's width once the viewer draws
  it.
- The server sizes a pane's client from the cells inside its outline. It
  takes away a row for the strip of tabs. It matches una's
  `Pane::client_rect`.
- A viewer scales a buffer to fit its pane when the two sizes differ. That
  happens on an inactive viewer and for a round trip after a resize.
- `welcome` carries only the version. The whole state follows as ordinary
  chrome state messages. `showing` ends it. Each message then stays under
  the 1 MiB limit.
- Every id is a nonzero `u32` that the server never reuses. A 0 means
  none. Tabs and panes get ids unique across the server.
- A chrome state message replaces the whole record it describes. A layout
  change sends the whole `tab`.
- The viewer sends its whole tree in `layout`. `Ui::panes` reports only that
  the tree changed. Resize, move, drop, zoom, the float, focus and the
  shown pane tab all travel this way.
- `layout` carries a serial. `tab` carries the newest serial the server
  handled. The viewer ignores an older `tab`. An echo then does not undo a
  drag in progress.
- The server refuses a `layout` whose panes differ from its own tree. It
  sends its own tree back.
- Ratios travel as `f32`. That is a new argument type. una and decade
  keep them as `f32`.
- `key` does not name a pane. It goes to the focused pane of the tab the
  sending viewer shows. A focus change travels in `layout`.
- The viewer forwards modifier keys. It keeps back only the last key of a
  chord it takes.
- `pointer`, `button` and `scroll` name a pane. While a button is held,
  the viewer keeps naming the pane where the press began.
- `pointer_left` keeps its layout and now means the pointer is over no
  pane.
- The server's undocumented pointer move, opcode 15, goes. The viewer
  moves the pointer itself after a chord focuses a pane.
- The server sends no frame for a pane without a `ready` for it, even the
  first. Version 1 sent one after the first `formats`.
- The viewer sends `ready` for a pane on that pane's own frame signal from
  una, `Surface::on_frame`.
- A client gets frame callbacks after a `ready` for its pane from any
  viewer. A client that no viewer shows gets none and is not rendered. The
  500 ms tick while the picker is open goes. The picker shows no client
  pixels.
- Ages travel as milliseconds at the time of sending. The viewer counts them
  on.
- The viewer works out the tab's label, the state on a tab and a pane that
  needs attention from `tab` and `agents`. None of them has a message of
  its own.
- Pane flags carry accepts captures and restartable. `waiting` carries
  the app id a pinned pane waits for. The viewer needs them for today's
  buttons and placeholders.
- A pane's window title travels in `title` and not in `tab`. Titles change
  often.
- The server writes the consent dialog's text. The viewer picks the
  answers from `kind`. One request waits at a time.
- The camera flash and the shutter after a capture are not carried. The
  chrome state issue does not list them.
- The server keeps the sidebar's open state and saves it. It does that now
  too. The state travels in `sidebar` both ways.
- The commands include the ones today's chrome has beyond the issue's list.
  Those are closing a tab, the pane flags, renaming a pane or a tab,
  launching a program, changing a workspace's directory, clearing agents,
  moving a workspace into a group, deleting a group and sleeping a group.
- Commands set a value rather than toggle it. Two viewers that act at once
  then agree.
- `list` and `listing` stay. `decade list` still needs them.
- Opcodes that version 1 used keep their numbers. New messages take the
  next free numbers.
