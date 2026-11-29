use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver, Sender};

use rustix::event::{PollFd, PollFlags};
use una::{Event, Waker};

use crate::wire::{Decoder, Outbox, ServerMessage, ViewerMessage};

/// How long the reader waits for a frame's fence before passing the frame on.
const FENCE_WAIT_MS: i32 = 1000;

/// What the viewer's threads hand to its loop.
pub enum Inbox {
    Server(ServerMessage),

    /// The connection to the server ended, for this reason.
    Closed(String),

    /// Whether the window is alone on its Hyprland workspace.
    Alone(bool),

    /// An event the script plays.
    Script(Event),
    ScriptDone,
}

/// The way to the server's socket. una's callbacks hold clones of it.
#[derive(Clone)]
pub struct Link(Sender<ViewerMessage>);

impl Link {
    /// A link whose messages arrive on the receiver, for tests.
    #[cfg(test)]
    pub fn pair() -> (Link, Receiver<ViewerMessage>) {
        let (sender, receiver) = mpsc::channel();
        (Link(sender), receiver)
    }

    pub fn send(&self, message: ViewerMessage) {
        let _ = self.0.send(message);
    }
}

/// Starts the threads that read and write `stream`, and returns the way to write to it.
pub fn start(stream: UnixStream, inbox: Sender<Inbox>, waker: Waker) -> Result<Link, String> {
    stream
        .set_nonblocking(true)
        .map_err(|error| format!("the server socket would not go nonblocking: {error}"))?;
    let reader = stream.try_clone().map_err(|error| error.to_string())?;
    let (sender, outgoing) = mpsc::channel();
    let (read_inbox, read_waker) = (inbox.clone(), waker.clone());
    std::thread::spawn(move || {
        let reason = read(&reader, &read_inbox, &read_waker);
        let _ = read_inbox.send(Inbox::Closed(reason));
        read_waker.wake();
    });
    std::thread::spawn(move || {
        if let Err(reason) = write(&stream, &outgoing) {
            let _ = inbox.send(Inbox::Closed(reason));
            waker.wake();
        }
    });
    Ok(Link(sender))
}

/// Passes on each message from the server until the connection ends, and returns why it ended.
fn read(stream: &UnixStream, inbox: &Sender<Inbox>, waker: &Waker) -> String {
    let mut decoder = Decoder::new();
    loop {
        loop {
            match decoder.next_server_message() {
                Ok(Some(message)) => {
                    wait_for_fence(&message);
                    if inbox.send(Inbox::Server(message)).is_err() {
                        return "the viewer stopped".to_string();
                    }
                    waker.wake();
                }
                Ok(None) => break,
                Err(error) => return format!("the server sent a bad message: {error}"),
            }
        }
        match decoder.wait(stream, None) {
            Ok(true) => {}
            Ok(false) => return "the server closed the connection".to_string(),
            Err(error) => return format!("reading from the server failed: {error}"),
        }
    }
}

// una passes no fence to the host, so a frame is shown only once the
// server has finished rendering it
fn wait_for_fence(message: &ServerMessage) {
    if let ServerMessage::Frame {
        fence: Some(fence), ..
    } = message
    {
        let mut fds = [PollFd::new(fence, PollFlags::IN)];
        let _ = rustix::event::poll(&mut fds, FENCE_WAIT_MS);
    }
}

fn write(stream: &UnixStream, outgoing: &Receiver<ViewerMessage>) -> Result<(), String> {
    let mut outbox = Outbox::new();
    while let Ok(message) = outgoing.recv() {
        let mut next = Some(message);
        while let Some(message) = next {
            outbox
                .push_viewer_message(message)
                .map_err(|error| format!("a message to the server did not encode: {error}"))?;
            next = outgoing.try_recv().ok();
        }
        outbox
            .flush(stream, None)
            .map_err(|error| format!("writing to the server failed: {error}"))?;
    }
    Ok(())
}
