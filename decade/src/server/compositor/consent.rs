/// The words of a question to the person whether an agent may capture a
/// pane, play input in it or resize it.
pub struct Wording {
    pub question: String,
    pub detail: String,

    /// The file the question names after the detail, or empty.
    pub path: String,
}

/// Whether `agent` may take a screenshot of pane `pane` in workspace
/// `workspace`.
pub fn screenshot(agent: &str, workspace: &str, pane: &str) -> Wording {
    Wording {
        question: format!("{agent} asks for a screenshot"),
        detail: format!("of pane {pane} in workspace {workspace}"),
        path: String::new(),
    }
}

/// Whether `agent` may save a screenshot of pane `pane` to `file`.
pub fn save(agent: &str, pane: &str, file: &str) -> Wording {
    Wording {
        question: format!("{agent} asks to save a screenshot"),
        detail: format!("of pane {pane} to"),
        path: file.to_string(),
    }
}

/// Whether `agent` may record pane `pane` into `file` for `duration`, or
/// until stopped, up to `limit`, when `duration` is `None`.
pub fn record(agent: &str, pane: &str, duration: Option<&str>, limit: &str, file: &str) -> Wording {
    let detail = match duration {
        Some(duration) => format!("for {duration} to"),
        None => format!("until stopped, up to {limit}, to"),
    };
    Wording {
        question: format!("{agent} asks to record pane {pane}"),
        detail,
        path: file.to_string(),
    }
}

/// Whether `agent` may play a script of `steps` steps lasting `span`, or
/// taking no time for `None`, in pane `pane`.
pub fn input(agent: &str, pane: &str, steps: usize, span: Option<&str>) -> Wording {
    let steps = match steps {
        1 => "1 step".to_string(),
        steps => format!("{steps} steps"),
    };
    let detail = match span {
        Some(span) => format!("Escape stops it · {steps} over {span}"),
        None => format!("Escape stops it · {steps} at once"),
    };
    Wording {
        question: format!("{agent} asks to control pane {pane}"),
        detail,
        path: String::new(),
    }
}

/// Whether `agent` may resize pane `pane` from `from` to `to` pixels.
pub fn resize(agent: &str, pane: &str, from: (i32, i32), to: (u32, u32)) -> Wording {
    Wording {
        question: format!("{agent} asks to resize pane {pane}"),
        detail: format!("from {}x{} to {}x{} pixels", from.0, from.1, to.0, to.1),
        path: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(wording: Wording) -> String {
        [wording.question, wording.detail, wording.path]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn the_screenshot_question_names_the_agent_the_pane_and_the_workspace() {
        assert_eq!(
            text(screenshot("coax", "decade", "terminal")),
            "coax asks for a screenshot of pane terminal in workspace decade"
        );
    }

    #[test]
    fn the_save_question_names_the_agent_the_pane_and_the_file() {
        assert_eq!(
            text(save("coax", "code", "/work/shot.png")),
            "coax asks to save a screenshot of pane code to /work/shot.png"
        );
    }

    #[test]
    fn the_input_question_names_the_agent_the_pane_and_the_steps() {
        let wording = input("coax", "scratch", 12, Some("4.5 seconds"));
        assert_eq!(wording.question, "coax asks to control pane scratch");
        assert_eq!(
            wording.detail,
            "Escape stops it · 12 steps over 4.5 seconds"
        );
        let one = input("An agent", "scratch", 1, None);
        assert_eq!(one.detail, "Escape stops it · 1 step at once");
    }

    #[test]
    fn the_resize_question_names_both_sizes() {
        let wording = resize("coax", "scratch", (812, 590), (1200, 800));
        assert_eq!(wording.question, "coax asks to resize pane scratch");
        assert_eq!(wording.detail, "from 812x590 to 1200x800 pixels");
    }

    #[test]
    fn the_record_question_names_the_pane_the_time_and_the_file() {
        let text = |duration| {
            text(record(
                "coax",
                "code",
                duration,
                "1 minute",
                "/work/demo.gif",
            ))
        };
        assert_eq!(
            text(Some("4.5 seconds")),
            "coax asks to record pane code for 4.5 seconds to /work/demo.gif"
        );
        assert_eq!(
            text(None),
            "coax asks to record pane code until stopped, up to 1 minute, to /work/demo.gif"
        );
    }
}
