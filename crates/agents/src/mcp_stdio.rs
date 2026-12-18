//! `gridterm mcp`: MCP server over stdio (one JSON-RPC message per line)
//! that agents load from a gridterm cell. Each tool call asks the running
//! app for the caller's cell through the agent socket.

use std::io::{BufRead, Write};
use std::path::PathBuf;

use serde_json::{json, Value};

use crate::jsonrpc::{error, result, text_content};
use crate::socket;

/// A tool: its request on the agent socket takes the tool's arguments as
/// they come.
struct Tool {
    name: &'static str,
    /// Method on the agent socket.
    method: &'static str,
    /// For the model.
    description: &'static str,
    /// Arguments: (name, JSON type, description, required).
    arguments: &'static [(&'static str, &'static str, &'static str, bool)],
    /// Whether it only reads (clients ask the user before running the rest).
    read_only: bool,
}

const TOOLS: &[Tool] = &[
    Tool {
        name: "get_selection",
        method: "selection",
        description: "What the user is looking at in their gridterm cell (the terminal this agent runs in): the \
                      file shown in the cell's last viewed file tab and, if any, the selected lines (1-based, \
                      inclusive) with their text. Use it when the user refers to \"this\", \"the selection\", \
                      \"what I selected\" or \"the file I'm looking at\". Returns {\"file\": null} when no file \
                      is shown.",
        arguments: &[],
        read_only: true,
    },
    Tool {
        name: "get_cell_context",
        method: "cell",
        description: "Context of the user's gridterm cell (the terminal this agent runs in): working directory, \
                      git repository root and branch, programs running in it, the file being viewed, the \
                      file tabs open in the cell (`opened_by_you`: this agent opened the tab with open_file and \
                      may close it) and the cell's terminals (`this_terminal`: the one this agent runs in; \
                      `opened_by_you`: this agent opened it with open_terminal).",
        arguments: &[],
        read_only: true,
    },
    Tool {
        name: "open_file",
        method: "open_file",
        description: "Opens a file as a read-only tab of the user's gridterm cell (the terminal this agent runs \
                      in), to point the user at it. The tab opens in the background: the cell keeps showing \
                      what it showed (usually this terminal); call show_tab to bring the file to the front. \
                      If the file is already open its tab is reused.",
        arguments: &[
            (
                "path",
                "string",
                "File to open; a relative path is resolved against the cell's working directory.",
                true,
            ),
            ("line", "integer", "1-based line to scroll to.", false),
        ],
        read_only: false,
    },
    Tool {
        name: "open_terminal",
        method: "open_terminal",
        description: "Opens a new terminal (a shell of its own) as a tab of the user's gridterm cell (the \
                      terminal this agent runs in) and, with `command`, runs a command in it. Use it instead \
                      of a background process of your own for anything long-running (dev servers, watchers, \
                      log tails, builds in watch mode): the user sees its output in the tab and can stop it. \
                      The tab opens in the background: the cell keeps showing what it showed (usually this \
                      terminal); call show_tab with the returned `tab` to bring it to the front. Once open \
                      the terminal is the user's: this agent cannot type in it, read its output or close it. \
                      When you need the output too, end the command with `2>&1 | tee <file>` and read the \
                      file.",
        arguments: &[
            (
                "command",
                "string",
                "Shell command line to run in the new terminal, typed at its prompt. Without it the shell just \
                 waits for the user.",
                false,
            ),
            (
                "cwd",
                "string",
                "Directory the shell starts in; a relative path is resolved against the cell's working \
                 directory. Default: the working directory of this agent's terminal.",
                false,
            ),
        ],
        read_only: false,
    },
    Tool {
        name: "show_tab",
        method: "show_tab",
        description: "Brings a tab of the user's gridterm cell to the front: an open file, or a terminal. \
                      While another tab is shown this agent's terminal is hidden, so the user does not see \
                      this agent's output or prompts until it is shown again: use it when the user asks to \
                      see the file or the terminal, not routinely.",
        arguments: &[(
            "tab",
            "string",
            "Path of a file open in the cell, \"terminal\" (the one this agent runs in) or \"terminal:<id>\" \
             for another terminal of the cell (see get_cell_context).",
            true,
        )],
        read_only: false,
    },
    Tool {
        name: "close_file",
        method: "close_file",
        description: "Closes a file tab that this agent opened with open_file. Tabs the user opened cannot be \
                      closed.",
        arguments: &[("path", "string", "Path of the file, as given to open_file.", true)],
        read_only: false,
    },
];

impl Tool {
    fn to_json(&self) -> Value {
        let properties: serde_json::Map<String, Value> = self
            .arguments
            .iter()
            .map(|(name, kind, description, _)| {
                ((*name).to_string(), json!({ "type": kind, "description": description }))
            })
            .collect();
        let required: Vec<&str> = self.arguments.iter().filter(|a| a.3).map(|a| a.0).collect();
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": {
                "type": "object",
                "properties": properties,
                "required": required,
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": self.read_only },
        })
    }
}

const NOT_IN_CELL: &str = "gridterm: not running inside a gridterm cell (GRIDTERM_SOCKET is not set)";

/// For the model, with the tools: what the server is and when to use it.
const INSTRUCTIONS: &str = "The gridterm cell (terminal) this agent runs in: the file the user is viewing there and \
                            their selection, and the file and terminal tabs this agent can open for them. Do not \
                            start long-running commands (dev servers, watchers, log tails, builds in watch mode) \
                            as background processes of your own: run them with open_terminal and its `command` \
                            argument, so they run in a tab of the cell where the user sees their output and can \
                            stop them. You cannot read that terminal: when you need the output too, end the \
                            command with `2>&1 | tee <file>` and read the file.";

/// Serves MCP on `input`/`output` until `input` closes. `socket` is the
/// app's agent socket (`$GRIDTERM_SOCKET`).
pub fn run(input: impl BufRead, mut output: impl Write, socket: Option<PathBuf>) {
    for line in input.lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = handle(&line, socket.as_deref()) {
            if writeln!(output, "{reply}").and_then(|_| output.flush()).is_err() {
                break;
            }
        }
    }
}

/// Reply to one message (None for notifications and responses).
pub fn handle(line: &str, socket: Option<&std::path::Path>) -> Option<String> {
    let Ok(msg) = serde_json::from_str::<Value>(line) else {
        return Some(error(Value::Null, -32700, "parse error"));
    };
    let id = msg.get("id").cloned()?;
    let method = msg.get("method").and_then(Value::as_str)?;
    Some(match method {
        "initialize" => {
            let version = msg
                .pointer("/params/protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("2025-06-18");
            result(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "gridterm", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": INSTRUCTIONS,
                }),
            )
        }
        "ping" => result(id, json!({})),
        "tools/list" => result(
            id,
            json!({
                "tools": TOOLS.iter().map(Tool::to_json).collect::<Vec<_>>(),
            }),
        ),
        "tools/call" => {
            let name = msg.pointer("/params/name").and_then(Value::as_str).unwrap_or("");
            match TOOLS.iter().find(|t| t.name == name) {
                None => error(id, -32602, &format!("unknown tool: {name}")),
                Some(tool) => {
                    let arguments = msg.pointer("/params/arguments").cloned().unwrap_or(Value::Null);
                    result(id, call(socket, tool.method, arguments))
                }
            }
        }
        other => error(id, -32601, &format!("method not found: {other}")),
    })
}

fn call(socket: Option<&std::path::Path>, method: &str, arguments: Value) -> Value {
    let Some(socket) = socket else {
        return tool_error(NOT_IN_CELL);
    };
    match socket::request_with(socket, method, arguments) {
        Ok(v) => text_content(&serde_json::to_string_pretty(&v).unwrap_or_default()),
        Err(e) => tool_error(&format!("gridterm: {e}")),
    }
}

fn tool_error(message: &str) -> Value {
    let mut v = text_content(message);
    v["isError"] = true.into();
    v
}
