use std::os::fd::OwnedFd;

use una::Ui;

use super::link::Link;
use crate::wire::{Selection, ViewerMessage};

/// The host's clipboard and primary selection, bridged to the server through una.
#[derive(Default)]
pub struct Bridge {
    /// Each selection, clipboard first.
    sides: [Side; 2],
}

#[derive(Default)]
struct Side {
    /// The serial of the viewer's newest offer or clear.
    serial: u32,

    /// The serial of the newest server offer or clear.
    seen: u32,

    /// The types of the selection on the host, as the viewer last knew them.
    types: Vec<String>,
}

fn index(selection: Selection) -> usize {
    match selection {
        Selection::Clipboard => 0,
        Selection::Primary => 1,
    }
}

impl Bridge {
    /// Tells the server when a host app set a selection.
    pub fn watch_host(&mut self, ui: &Ui, link: &Link) {
        for selection in [Selection::Clipboard, Selection::Primary] {
            let types = match selection {
                Selection::Clipboard => ui.clipboard_types(),
                Selection::Primary => ui.primary_types(),
            };
            let side = &mut self.sides[index(selection)];

            // una reports a selection only by its types, so a host app
            // that sets one with the same types as the last goes unseen
            if side.types == types {
                continue;
            }
            side.types = types.to_vec();
            side.serial += 1;
            let serial = side.serial;
            link.send(if types.is_empty() {
                ViewerMessage::Cleared { selection, serial }
            } else {
                ViewerMessage::Offer {
                    selection,
                    serial,
                    seen: side.seen,
                    mimes: types.to_vec(),
                }
            });
        }
    }

    /// Puts the server's offer on the host. Each host app's paste asks the server for the data.
    pub fn server_offer(
        &mut self,
        ui: &mut Ui,
        link: &Link,
        selection: Selection,
        serial: u32,
        mimes: Vec<String>,
    ) {
        let side = &mut self.sides[index(selection)];
        side.seen = serial;
        side.types = mimes.clone();
        let link = link.clone();
        let source = move |mime: &str, fd: OwnedFd| {
            link.send(ViewerMessage::Request {
                selection,
                serial,
                mime: mime.to_string(),
                fd,
            });
        };
        match selection {
            Selection::Clipboard => ui.offer_clipboard(mimes, source),
            Selection::Primary => ui.offer_primary(mimes, source),
        }
    }

    pub fn server_cleared(&mut self, selection: Selection, serial: u32) {
        // una has no call that empties a selection, so the host keeps
        // the server's last offer, and a paste from it gets no data
        self.sides[index(selection)].seen = serial;
    }

    /// Writes the host's selection in `mime` to `fd`, or closes `fd` when the host has no such data.
    pub fn server_request(&self, ui: &mut Ui, selection: Selection, mime: &str, fd: OwnedFd) {
        match selection {
            Selection::Clipboard => ui.receive_clipboard_into(mime, fd),
            Selection::Primary => ui.receive_primary_into(mime, fd),
        };
    }
}
