//! What an agent in a cell is doing, as the agent itself reports it.
//!
//! Claude Code runs the hooks of gridterm's plugin (see `integration`) on
//! every change: each one starts `gridterm agent-event`, which forwards the
//! event to the app through the agent socket. The app knows the terminal
//! from the calling process, like for the MCP tools.
//!
//! Events checked against Claude Code 2.1.345: `PermissionRequest` fires as
//! soon as a permission prompt, a question (`AskUserQuestion`) or a plan
//! approval shows; `Interrupt` replaces `Stop` when the user presses Esc.
//! Nothing fires when the user approves a prompt: the next event is the
//! tool's `PostToolUse`, once it has finished.

use std::io::Read;
use std::path::Path;

use serde_json::{json, Value};

use crate::socket;

/// Socket method of a forwarded hook event.
pub const SOCKET_METHOD: &str = "agent-event";

/// Hook events the plugin subscribes to.
pub const HOOK_EVENTS: &[&str] = &[
    "SessionStart",
    "SessionEnd",
    "UserPromptSubmit",
    "PermissionRequest",
    "PermissionDenied",
    "PostToolUse",
    "PostToolUseFailure",
    "Notification",
    "Stop",
    "StopFailure",
    "Interrupt",
];

/// Tools whose prompt is the tool itself: answering it ends the tool, so
/// `PostToolUse` follows at once and no guess is needed.
const ANSWERED_BY_EVENT: &[&str] = &["AskUserQuestion", "ExitPlanMode"];

/// A hook event, reduced to what the status needs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HookEvent {
    /// `hook_event_name`.
    pub name: String,
    pub tool: Option<String>,
    /// `notification_type` of a `Notification`.
    pub notification: Option<String>,
    /// Fired inside a subagent (`agent_id` present).
    pub subagent: bool,
}

impl HookEvent {
    /// From the JSON a hook receives on stdin (also the socket's params).
    pub fn from_json(v: &Value) -> Option<Self> {
        let text = |key: &str| {
            v.get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        Some(Self {
            name: text("hook_event_name")?,
            tool: text("tool_name"),
            notification: text("notification_type"),
            subagent: text("agent_id").is_some(),
        })
    }

    pub fn to_json(&self) -> Value {
        let mut v = json!({ "hook_event_name": self.name });
        if let Some(tool) = &self.tool {
            v["tool_name"] = tool.as_str().into();
        }
        if let Some(n) = &self.notification {
            v["notification_type"] = n.as_str().into();
        }
        if self.subagent {
            v["agent_id"] = "subagent".into();
        }
        v
    }
}

/// What an event means for the agent's status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signal {
    /// A session started: the agent waits at its prompt.
    Idle,
    /// The agent is in a turn.
    Working,
    /// The agent is blocked until the user answers.
    Waiting {
        /// Tool the prompt is about, if any.
        tool: Option<String>,
        /// Answering in the terminal lets the tool run with no further
        /// event until it ends (a permission prompt), so the answer itself
        /// has to be taken as "working again".
        reply_resumes: bool,
    },
    /// The agent ended its turn.
    Finished,
    /// The user interrupted the turn.
    Interrupted,
    /// The session is over.
    Gone,
}

/// The signal of `event`. `waiting_on` is the tool of the prompt the agent
/// is blocked on, when it is (`Some(None)`: a prompt about no tool): the
/// end of another tool that ran in parallel must not hide the prompt.
pub fn signal(event: &HookEvent, waiting_on: Option<Option<&str>>) -> Option<Signal> {
    let tool = event.tool.as_deref();
    match event.name.as_str() {
        "SessionStart" if !event.subagent => Some(Signal::Idle),
        "SessionEnd" if !event.subagent => Some(Signal::Gone),
        "UserPromptSubmit" => Some(Signal::Working),
        "PermissionRequest" => Some(Signal::Waiting {
            tool: event.tool.clone(),
            reply_resumes: tool.is_some_and(|t| !ANSWERED_BY_EVENT.contains(&t)),
        }),
        "Notification" => match event.notification.as_deref() {
            Some("elicitation_dialog" | "elicitation_url_dialog" | "agent_needs_input") => Some(Signal::Waiting {
                tool: None,
                reply_resumes: false,
            }),
            Some("elicitation_complete" | "elicitation_response") if waiting_on == Some(None) => Some(Signal::Working),
            _ => None,
        },
        "PostToolUse" | "PostToolUseFailure" | "PermissionDenied" => match waiting_on {
            Some(waited) if waited == tool => Some(Signal::Working),
            Some(_) => None,
            // A subagent's tools say nothing about the main turn (it may
            // already be over).
            None if event.subagent => None,
            None => Some(Signal::Working),
        },
        "Stop" | "StopFailure" if !event.subagent => Some(Signal::Finished),
        "Interrupt" if !event.subagent => Some(Signal::Interrupted),
        _ => None,
    }
}

/// `gridterm agent-event`: forwards the hook event on `input` to the app at
/// `socket`. Silent whatever happens (a hook's output can end up in the
/// agent's context) and bounded by the socket's timeout.
pub fn forward(mut input: impl Read, socket: Option<&Path>) {
    let Some(socket) = socket else { return };
    let mut text = String::new();
    if input.read_to_string(&mut text).is_err() {
        return;
    }
    let Some(event) = serde_json::from_str::<Value>(&text)
        .ok()
        .as_ref()
        .and_then(HookEvent::from_json)
    else {
        return;
    };
    if let Err(e) = socket::request_with(socket, SOCKET_METHOD, event.to_json()) {
        log::debug!("agent event not delivered: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(name: &str) -> HookEvent {
        HookEvent {
            name: name.into(),
            ..Default::default()
        }
    }

    fn tool_event(name: &str, tool: &str) -> HookEvent {
        HookEvent {
            tool: Some(tool.into()),
            ..event(name)
        }
    }

    #[test]
    fn parses_the_hook_input_and_round_trips() {
        let v = json!({
            "hook_event_name": "PermissionRequest", "tool_name": "Bash", "session_id": "x",
            "tool_input": { "command": "ls" },
        });
        let e = HookEvent::from_json(&v).expect("event");
        assert_eq!(e, tool_event("PermissionRequest", "Bash"));
        assert_eq!(HookEvent::from_json(&e.to_json()), Some(e));
        let sub = HookEvent::from_json(&json!({ "hook_event_name": "PostToolUse", "agent_id": "a1" })).expect("event");
        assert!(sub.subagent);
        assert_eq!(HookEvent::from_json(&sub.to_json()), Some(sub));
        assert_eq!(HookEvent::from_json(&json!({ "tool_name": "Bash" })), None);
    }

    #[test]
    fn a_turn_goes_from_working_to_finished() {
        assert_eq!(signal(&event("SessionStart"), None), Some(Signal::Idle));
        assert_eq!(signal(&event("UserPromptSubmit"), None), Some(Signal::Working));
        assert_eq!(signal(&tool_event("PostToolUse", "Read"), None), Some(Signal::Working));
        assert_eq!(signal(&event("Stop"), None), Some(Signal::Finished));
        assert_eq!(signal(&event("StopFailure"), None), Some(Signal::Finished));
        assert_eq!(signal(&event("Interrupt"), None), Some(Signal::Interrupted));
        assert_eq!(signal(&event("SessionEnd"), None), Some(Signal::Gone));
        assert_eq!(signal(&event("PreCompact"), None), None);
    }

    #[test]
    fn a_permission_prompt_waits_and_its_answer_is_a_guess() {
        assert_eq!(
            signal(&tool_event("PermissionRequest", "Bash"), None),
            Some(Signal::Waiting {
                tool: Some("Bash".into()),
                reply_resumes: true
            })
        );
        // Questions and plans end with their own PostToolUse.
        for tool in ["AskUserQuestion", "ExitPlanMode"] {
            assert_eq!(
                signal(&tool_event("PermissionRequest", tool), None),
                Some(Signal::Waiting {
                    tool: Some(tool.into()),
                    reply_resumes: false
                })
            );
        }
    }

    #[test]
    fn only_the_awaited_tool_ends_the_wait() {
        let waiting = Some(Some("Bash"));
        // Another tool of the same message finished meanwhile.
        assert_eq!(signal(&tool_event("PostToolUse", "Read"), waiting), None);
        assert_eq!(
            signal(&tool_event("PostToolUse", "Bash"), waiting),
            Some(Signal::Working)
        );
        assert_eq!(
            signal(&tool_event("PostToolUseFailure", "Bash"), waiting),
            Some(Signal::Working)
        );
        assert_eq!(signal(&event("Interrupt"), waiting), Some(Signal::Interrupted));
        assert_eq!(signal(&event("Stop"), waiting), Some(Signal::Finished));
    }

    #[test]
    fn elicitations_wait_without_a_tool() {
        let dialog = HookEvent {
            notification: Some("elicitation_dialog".into()),
            ..event("Notification")
        };
        assert_eq!(
            signal(&dialog, None),
            Some(Signal::Waiting {
                tool: None,
                reply_resumes: false
            })
        );
        let done = HookEvent {
            notification: Some("elicitation_complete".into()),
            ..event("Notification")
        };
        assert_eq!(signal(&done, Some(None)), Some(Signal::Working));
        assert_eq!(signal(&done, None), None);
        // The delayed echo of a prompt already reported, and idle reminders.
        for kind in ["permission_prompt", "idle_prompt"] {
            let n = HookEvent {
                notification: Some(kind.into()),
                ..event("Notification")
            };
            assert_eq!(signal(&n, None), None);
        }
    }

    #[test]
    fn subagents_do_not_drive_the_main_turn() {
        let sub = |name: &str, tool: Option<&str>| HookEvent {
            name: name.into(),
            tool: tool.map(str::to_owned),
            subagent: true,
            ..Default::default()
        };
        assert_eq!(signal(&sub("PostToolUse", Some("Read")), None), None);
        assert_eq!(signal(&sub("Stop", None), None), None);
        assert_eq!(signal(&sub("SessionEnd", None), None), None);
        // But a subagent's permission prompt still blocks on the user.
        assert!(matches!(
            signal(&sub("PermissionRequest", Some("Bash")), None),
            Some(Signal::Waiting { .. })
        ));
        assert_eq!(
            signal(&sub("PostToolUse", Some("Bash")), Some(Some("Bash"))),
            Some(Signal::Working)
        );
    }
}
