use una::{Button, Event, FrameInput, Metrics, Shape, Size, Ui};

/// A text a frame drew, and where its first cell is.
pub type Text = (String, (f64, f64));

/// The text of every shape a frame at `now_ms` with `events` drew, in
/// a window of 800 by 400 pixels with a cell of 10 by 20.
pub fn frame(
    ui: &mut Ui,
    now_ms: u64,
    events: Vec<Event>,
    build: impl FnMut(&mut Ui),
) -> Vec<Text> {
    let cell = Size {
        width: 10,
        height: 20,
    };
    let input = FrameInput {
        window: Size {
            width: 800,
            height: 400,
        },
        scale: 120,
        metrics: Metrics {
            cell,
            large_cell: cell,
        },
        now_ms,
        refresh_millihertz: None,
        events,
        clipboard: None,
        clipboard_types: Vec::new(),
        primary: None,
        primary_types: Vec::new(),
    };
    let scene = ui.frame(input, build);
    (scene.shapes.into_iter())
        .filter_map(|shape| match shape {
            Shape::Text { text, at, .. } => Some((text, (at.x as f64, at.y as f64))),
            _ => None,
        })
        .collect()
}

/// Where the first text that is `text` was drawn.
pub fn find(texts: &[Text], text: &str) -> Option<(f64, f64)> {
    (texts.iter())
        .find(|(shown, _)| shown == text)
        .map(|&(_, at)| at)
}

/// A move to `at` and a press of the left button there, and its release.
pub fn click(at: (f64, f64)) -> (Vec<Event>, Vec<Event>) {
    let at = (at.0 + 4.0, at.1 + 4.0);
    let button = |pressed| Event::PointerButton {
        button: Button::Left,
        pressed,
        at,
        time_ms: 0,
    };
    (
        vec![Event::PointerMoved { at }, button(true)],
        vec![button(false)],
    )
}
