use una::{Palette, Rgba};

use crate::wire::{Agent, Subagent};

// an agent's `state` in `agents`
pub const IDLE: u32 = 1;
pub const WORKING: u32 = 2;
pub const DONE: u32 = 3;
pub const ATTENTION: u32 = 4;

/// The most sub-agents an agent's lines in a popover name.
const SHOWN_SUBAGENTS: usize = 5;

/// The mark of an agent state.
pub fn mark(state: u32) -> char {
    match state {
        ATTENTION => '!',
        DONE => '✓',
        WORKING => '●',
        IDLE => '○',
        _ => '·',
    }
}

/// The name of an agent state.
pub fn label(state: u32) -> &'static str {
    match state {
        ATTENTION => "needs you",
        DONE => "done",
        WORKING => "working",
        _ => "idle",
    }
}

/// The text colour of an agent state's line.
pub fn tint(palette: &Palette, state: u32) -> Rgba {
    match state {
        ATTENTION => palette.light_red,
        DONE => palette.light_green,
        WORKING => palette.light_yellow,
        IDLE => palette.light_foreground,
        _ => palette.muted,
    }
}

/// The state of `agent` that counts toward urgency: its own while it is live, or else none.
pub fn live_state(agent: &Agent) -> u32 {
    if agent.dim == 0 { agent.state } else { 0 }
}

/// `ms` in its largest whole unit: "now" under a minute, then "4m", "2h", "3d".
pub fn age(ms: u64) -> String {
    let minutes = ms / 60_000;
    match minutes {
        0 => "now".to_string(),
        1..60 => format!("{minutes}m"),
        60..1440 => format!("{}h", minutes / 60),
        _ => format!("{}d", minutes / 1440),
    }
}

/// An agent's state line: "! coax needs you · 4m", with " +N" after it
/// for `others` agents not shown, or "· no agent" for none. `age_ms` is
/// the agent's age now.
pub fn state_line(agent: Option<&Agent>, age_ms: u64, others: usize) -> String {
    let Some(agent) = agent else {
        return "· no agent".to_string();
    };
    let name = &agent.name;
    let (glyph, line) = match (agent.dim, agent.state) {
        (2, _) => ('○', format!("{name} no pane")),
        (1, _) => ('○', format!("{name} disconnected · {}", age(age_ms))),
        (_, 0) => (mark(0), name.clone()),
        (_, state) => (
            mark(state),
            format!("{name} {} · {}", label(state), age(age_ms)),
        ),
    };
    match others {
        0 => format!("{glyph} {line}"),
        others => format!("{glyph} {line} +{others}"),
    }
}

/// The line under an agent's state: the count of its sub-agents, then
/// its message, as in "2 sub-agents · reading the tests".
pub fn message_line(agent: &Agent) -> Option<String> {
    let count = match agent.subagents.len() {
        0 => return (!agent.message.is_empty()).then(|| agent.message.clone()),
        1 => "1 sub-agent".to_string(),
        n => format!("{n} sub-agents"),
    };
    Some(match agent.message.as_str() {
        "" => count,
        message => format!("{count} · {message}"),
    })
}

/// What the agent has reported of its usage, as in "claude-opus · 62% ctx · 18.4k tok".
pub fn usage(agent: &Agent) -> Option<String> {
    let mut parts = Vec::new();
    if !agent.model.is_empty() {
        parts.push(agent.model.clone());
    }
    if agent.context_limit > 0 {
        let percent = (agent.context_used as f64 / agent.context_limit as f64 * 100.0).round();
        parts.push(format!("{percent}% ctx"));
    }
    let tokens = agent.tokens_in.saturating_add(agent.tokens_out);
    if tokens > 0 {
        parts.push(format!("{} tok", count(tokens)));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// `n` with a k or M suffix past a thousand: "512", "18.4k", "1.2M".
fn count(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..999_950 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

/// The lines naming an agent's sub-agents: one each up to five, and one for the rest.
pub fn subagent_lines(agent: &Agent) -> Vec<String> {
    let mut lines: Vec<String> = (agent.subagents.iter())
        .take(SHOWN_SUBAGENTS)
        .map(subagent_line)
        .collect();
    let rest = agent.subagents.len().saturating_sub(SHOWN_SUBAGENTS);
    if rest > 0 {
        lines.push(format!("  +{rest} more"));
    }
    lines
}

/// A sub-agent's line: its mark, then "tests · running cargo test", or its name alone.
fn subagent_line(subagent: &Subagent) -> String {
    let mark = match subagent.state {
        2 => '✓',
        3 => '✗',
        _ => '●',
    };
    match subagent.activity.as_str() {
        "" => format!("{mark} {}", subagent.name),
        activity => format!("{mark} {} · {activity}", subagent.name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str, state: u32) -> Agent {
        Agent {
            name: name.to_string(),
            pane: 1,
            state,
            dim: 0,
            age: 0,
            message: String::new(),
            model: String::new(),
            context_used: 0,
            context_limit: 0,
            tokens_in: 0,
            tokens_out: 0,
            subagents: Vec::new(),
        }
    }

    #[test]
    fn an_agents_lines_read_as_the_old_sidebar_wrote_them() {
        let mut coax = agent("coax", DONE);
        assert_eq!(state_line(Some(&coax), 240_000, 1), "✓ coax done · 4m +1");
        coax.dim = 1;
        assert_eq!(
            state_line(Some(&coax), 240_000, 0),
            "○ coax disconnected · 4m"
        );
        assert_eq!(state_line(None, 0, 0), "· no agent");
        coax.model = "claude-opus".to_string();
        coax.context_used = 62;
        coax.context_limit = 100;
        coax.tokens_in = 18_000;
        coax.tokens_out = 400;
        assert_eq!(usage(&coax).unwrap(), "claude-opus · 62% ctx · 18.4k tok");
        coax.message = "reading the tests".to_string();
        let tests = Subagent {
            name: "tests".to_string(),
            activity: String::new(),
            state: 1,
        };
        coax.subagents = vec![tests; 7];
        assert_eq!(
            message_line(&coax).unwrap(),
            "7 sub-agents · reading the tests"
        );
        let lines = subagent_lines(&coax);
        assert_eq!(lines.len(), 6);
        assert_eq!(lines[5], "  +2 more");
    }

    #[test]
    fn an_age_reads_in_its_largest_whole_unit() {
        let ages: Vec<String> = [0, 60_000, 3_540_000, 3_600_000, 82_800_000, 259_200_000]
            .into_iter()
            .map(age)
            .collect();
        assert_eq!(ages, ["now", "1m", "59m", "1h", "23h", "3d"]);
    }
}
