/*
 * The tool shapes below follow T3 Code's orchestrator MCP server, at commit 72d5c32:
 * https://github.com/pingdotgg/t3code/blob/72d5c32ba67953805feb6fe9ad3b70b632a64c47/docs/orchestration-v2/orchestrator-mcp-server.md
 * Copyright (c) 2026 T3 Tools Inc. Used under the MIT licence; the full text is in
 * THIRD_PARTY_NOTICES.md at the repository root.
 *
 * Kept: a steer to a running ACP turn is a cancel and a restart in the same session, and one sent
 * before the turn begins waits for it (`t3_thread_send`'s `auto`); a wait takes `timeoutMs`,
 * answers `waitTimedOut` and never cancels the task; a cancel of an ended task returns its state
 * (`task_cancel`). Changed: an ACP task is the daemon's, not a thread; a steer to an ended ACP
 * task is refused, and a cancel has no child tasks to reach. A Claude task is a Chat thread (Y-849).
 */
//! `yantra mcp`: a stdio MCP server whose tools call `yantrad`'s `/api/tasks`,
//! so the main agent can delegate work (ADR-0033 decision 5). The room tools
//! are `yantra_multiplayer::room`'s, forwarded to `/api/mcp`, where the reader is
//! the caller's node with no thread, and this process's own session id, so
//! two main agents on one machine are two members (ADR-0038 decision 2).
//!
//! **With no `--daemon` it speaks on `yantrad`'s socket on the hub**
//! ([ADR-0049] decision 11). It asks `GET /api/delegated` once. For an
//! account that holds a delegation, the task tools are Chat threads:
//! `start_task` takes a workspace and a prompt, and the other five act on that
//! thread through `/api/delegated`. A delegate gets no room tool and no
//! `remove_task`, because the daemon opens neither to it.
//!
//! [ADR-0049]: ../../../docs/adr/0049-the-owner-delegates-chat-threads-to-a-hub-account.md
//!
//! JSON-RPC 2.0, one message per line. **Stdout carries protocol and nothing
//! else**, because the client reads every byte there as a message.

use std::cell::OnceCell;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use yantra_core::delegate;
use yantra_multiplayer::room::{self, PROTOCOL_VERSIONS as SUPPORTED};

const PARSE_ERROR: i64 = -32700;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
/// Starting a task connects to the machine and makes a worktree; stopping one
/// waits up to ten seconds for its turn to end.
const TIMEOUT: Duration = Duration::from_secs(60);
/// The daemon caps a wait at [`delegate::WAIT_LIMIT`]; this is what its
/// answer may take beyond that.
const WAIT_SLACK: Duration = Duration::from_secs(30);

/// Answers requests from `input` until it ends. `None` is yantrad's socket
/// on this hub.
pub fn serve(daemon: Option<&str>, input: impl BufRead, output: impl Write) -> io::Result<()> {
    let daemon = match daemon {
        Some(base) => Daemon::new(base),
        None => Daemon::on(Path::new(crate::passkey::SOCKET)),
    };
    serve_through(&daemon, input, output)
}

fn serve_through(
    daemon: &Daemon,
    mut input: impl BufRead,
    mut output: impl Write,
) -> io::Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        // Bytes, not `lines()`: a line that is not UTF-8 is a parse error, not the end.
        if input.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        if line.trim_ascii().is_empty() {
            continue;
        }
        if let Some(answer) = answer(daemon, &line) {
            writeln!(output, "{answer}")?;
            output.flush()?;
        }
    }
}

fn answer(daemon: &Daemon, line: &[u8]) -> Option<Value> {
    let Ok(message) = serde_json::from_slice::<Value>(line) else {
        return Some(error(&Value::Null, PARSE_ERROR, "Parse error"));
    };
    // A notification, or a response to nothing this server asked, gets no answer.
    let id = message.get("id")?;
    let method = message.get("method")?.as_str()?;
    let params = message.get("params").unwrap_or(&Value::Null);
    Some(match method {
        "initialize" => {
            // The MCP lifecycle: echo a version this server speaks, else offer its newest.
            let version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .and_then(|asked| SUPPORTED.into_iter().find(|known| *known == asked))
                .unwrap_or(SUPPORTED[0]);
            result(
                id,
                json!({"protocolVersion": version,
                       "capabilities": {"tools": {}},
                       "serverInfo": {"name": "yantra", "version": env!("CARGO_PKG_VERSION")}}),
            )
        }
        "ping" => result(id, json!({})),
        "tools/list" => result(
            id,
            json!({"tools": if daemon.lent() { lent_tools() } else { tools() }}),
        ),
        "tools/call" => match call(daemon, params) {
            Ok(said) => result(id, said),
            Err(why) => error(id, INVALID_PARAMS, &why),
        },
        _ => error(id, METHOD_NOT_FOUND, "Method not found"),
    })
}

fn result(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn tools() -> Value {
    let mut tools = task_tools();
    if let (Some(all), Value::Array(rooms)) = (tools.as_array_mut(), room::tools()) {
        all.extend(rooms);
    }
    tools
}

fn task_tools() -> Value {
    let id = json!({"type": "object", "required": ["id"], "additionalProperties": false,
                    "properties": {"id": {"type": "string", "description": "The task id start_task returned"}}});
    json!([
        {"name": "start_task",
         "description": "Start a coding agent on a fleet machine. It works alone in a new git worktree \
                         of the repository, on a new branch, and answers its own permission requests. \
                         Returns the task id, the worktree and the branch. The claude harness differs: \
                         only the owner starts it, its task is a Chat thread in the workspace on that \
                         repository, and the owner answers its permission requests in Chat, so the task \
                         stays running while a request waits. The answer names that workspace. A later \
                         turn in the thread makes the task running again.",
         "inputSchema": {"type": "object", "additionalProperties": false,
             "required": ["machine", "harness", "repo", "prompt"],
             "properties": {
                 "machine": {"type": "string", "description": "The machine, as ssh names it"},
                 "harness": {"type": "string", "enum": ["claude", "codex", "gemini", "grok", "opencode"]},
                 "repo": {"type": "string", "description": "A directory in a git repository on that machine: absolute, or ~/…"},
                 "prompt": {"type": "string", "description": "The task, as the agent will read it"}}}},
        {"name": "task_status",
         "description": "Read a task's state (starting, running, completed, cancelled or failed), \
                         the agent's last message, and the worktree's diff summary once the turn has ended.",
         "inputSchema": id},
        {"name": "list_tasks",
         "description": "List the tasks the daemon holds, with their state.",
         "inputSchema": {"type": "object", "additionalProperties": false, "properties": {}}},
        {"name": "steer_task",
         "description": "Send a task's agent a follow-up prompt. A running turn is cancelled and the prompt \
                         starts a new turn in the same session, so the agent keeps its context. A task that \
                         has not begun its first turn gets the prompt when that turn ends. A task that has \
                         ended refuses it. A task that ends before its agent reads the prompt \
                         shows steerDropped: true. A claude task differs: the prompt waits for the running \
                         turn to end, and an ended task takes it as its next turn.",
         "inputSchema": {"type": "object", "additionalProperties": false, "required": ["id", "prompt"],
             "properties": {
                 "id": id["properties"]["id"],
                 "prompt": {"type": "string", "description": "What the agent reads next"}}}},
        {"name": "wait_task",
         "description": "Wait for a task to end, then return what task_status returns, with waitTimedOut. \
                         A timeout does not cancel the task; wait again or read task_status.",
         "inputSchema": {"type": "object", "additionalProperties": false, "required": ["id"],
             "properties": {
                 "id": id["properties"]["id"],
                 "timeoutMs": {"type": "integer", "minimum": 0,
                               "description": "How long to wait, in milliseconds: 60000 if left out, 600000 at most"}}}},
        {"name": "cancel_task",
         "description": "Cancel a task's turn and end its agent. The worktree stays, so its diff can be reviewed. \
                         A task that has already ended returns its state. A claude task's thread stays in Chat.",
         "inputSchema": id},
        {"name": "remove_task",
         "description": "Stop a task, then delete its worktree and its branch on the machine. \
                         For a claude task, that removes its Chat thread.",
         "inputSchema": id},
    ])
}

/// The task tools as a delegate has them (ADR-0049 decision 11): each task
/// is a Chat thread in a workspace the delegation names.
fn lent_tools() -> Value {
    let id = json!({"type": "object", "required": ["id"], "additionalProperties": false,
                    "properties": {"id": {"type": "string", "description": "The thread id start_task returned"}}});
    json!([
        {"name": "start_task",
         "description": "Open a Chat thread in a workspace that this account's delegation names, and start \
                         Claude on the prompt. The thread is a new git worktree on the workspace's machine. \
                         The owner sees the turn live in the dashboard and answers its permission requests. \
                         Returns the thread id.",
         "inputSchema": {"type": "object", "additionalProperties": false,
             "required": ["workspace", "prompt"],
             "properties": {
                 "workspace": {"type": "string", "description": "The workspace's name"},
                 "prompt": {"type": "string", "description": "The task, as Claude will read it: 16 KiB at most"},
                 "issue": {"type": "string", "description": "An issue of the workspace's own repository, as owner/repo#number"}}}},
        {"name": "task_status",
         "description": "Read a thread's state (running, idle or gone), its branch, its pull request and \
                         Claude's last message, as they were when its last turn ended.",
         "inputSchema": id},
        {"name": "list_tasks",
         "description": "List the threads this account's delegation opened, with their state.",
         "inputSchema": {"type": "object", "additionalProperties": false, "properties": {}}},
        {"name": "steer_task",
         "description": "Send a thread a follow-up prompt. A running turn is not cut: the prompt waits for \
                         its end, as the dashboard's composer does. An idle thread starts a new turn.",
         "inputSchema": {"type": "object", "additionalProperties": false, "required": ["id", "prompt"],
             "properties": {
                 "id": id["properties"]["id"],
                 "prompt": {"type": "string", "description": "What Claude reads next"}}}},
        {"name": "wait_task",
         "description": "Wait for a thread's turn to end, then return what task_status returns, with waitTimedOut. \
                         A timeout does not stop the turn; wait again or read task_status.",
         "inputSchema": {"type": "object", "additionalProperties": false, "required": ["id"],
             "properties": {
                 "id": id["properties"]["id"],
                 "timeoutMs": {"type": "integer", "minimum": 0,
                               "description": "How long to wait, in milliseconds: 60000 if left out, 600000 at most"}}}},
        {"name": "cancel_task",
         "description": "Stop a thread's turn. The thread and its worktree stay.",
         "inputSchema": id},
    ])
}

/// A delegate's tool call on the delegated routes: the daemon's answer, or
/// why the call itself was malformed.
fn lent_call(
    daemon: &Daemon,
    name: &str,
    arguments: &Value,
) -> Result<Result<String, String>, String> {
    let thread = || {
        Ok::<_, String>(format!(
            "/api/delegated/threads/{}",
            id_of(name, arguments)?
        ))
    };
    let text = |key: &str| -> Result<&Value, String> {
        arguments
            .get(key)
            .filter(|value| value.as_str().is_some_and(|text| !text.trim().is_empty()))
            .ok_or_else(|| format!("{name} needs `{key}`"))
    };
    Ok(match name {
        "start_task" => {
            let issue = arguments.get("issue").filter(|issue| issue.is_string());
            let body = json!({"workspace": text("workspace")?, "prompt": text("prompt")?,
                              "issue": issue});
            daemon.send(Method::Post(Some(body)), "/api/delegated/threads")
        }
        "task_status" => daemon.send(Method::Get, &thread()?),
        "list_tasks" => daemon.send(Method::Get, "/api/delegated/threads"),
        "steer_task" => {
            let body = json!({"prompt": text("prompt")?});
            daemon.send(Method::Post(Some(body)), &format!("{}/prompt", thread()?))
        }
        "wait_task" => {
            let path = format!("{}/wait{}", thread()?, timeout(arguments)?);
            daemon.send(Method::Wait, &path)
        }
        "cancel_task" => daemon.send(Method::Post(None), &format!("{}/stop", thread()?)),
        _ => Err(format!(
            "a delegation has no tool `{name}`: it starts, steers, stops and reads its own Chat threads"
        )),
    })
}

/// The `id` a tool call names. It goes into a path, so it is letters and digits.
fn id_of<'a>(name: &str, arguments: &'a Value) -> Result<&'a str, String> {
    arguments
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()))
        .ok_or_else(|| format!("{name} needs the id start_task returned"))
}

/// `?timeoutMs=` for a wait, or nothing.
fn timeout(arguments: &Value) -> Result<String, String> {
    let ms = arguments
        .get("timeoutMs")
        .filter(|ms| !ms.is_null())
        .map(|ms| {
            ms.as_u64()
                .ok_or("wait_task's `timeoutMs` is a whole number of milliseconds")
        })
        .transpose()?;
    Ok(ms.map_or_else(String::new, |ms| format!("?timeoutMs={ms}")))
}

/// A tool's answer, or why the call itself was malformed.
fn call(daemon: &Daemon, params: &Value) -> Result<Value, String> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or("tools/call needs a tool name")?;
    let arguments = params.get("arguments").unwrap_or(&Value::Null);
    if daemon.lent() {
        let said = lent_call(daemon, name, arguments)?;
        let is_error = said.is_err();
        let (Ok(text) | Err(text)) = said;
        return Ok(json!({"content": [{"type": "text", "text": text}], "isError": is_error}));
    }
    if room::TOOLS.contains(&name) {
        room::call(name, arguments)?;
        let params = json!({"name": name, "arguments": arguments});
        return Ok(daemon.forward(&params).unwrap_or_else(
            |text| json!({"content": [{"type": "text", "text": text}], "isError": true}),
        ));
    }
    let task = || id_of(name, arguments);
    let said = match name {
        "start_task" => {
            let field = |key: &str| -> Result<Value, String> {
                arguments
                    .get(key)
                    .filter(|value| value.is_string())
                    .cloned()
                    .ok_or_else(|| format!("start_task needs `{key}`"))
            };
            let body = json!({"machine": field("machine")?, "harness": field("harness")?,
                              "repo": field("repo")?, "prompt": field("prompt")?});
            daemon.send(Method::Post(Some(body)), "/api/tasks")
        }
        "task_status" => daemon.send(Method::Get, &format!("/api/tasks/{}", task()?)),
        "list_tasks" => daemon.send(Method::Get, "/api/tasks"),
        "steer_task" => {
            let prompt = arguments
                .get("prompt")
                .and_then(Value::as_str)
                .filter(|prompt| !prompt.trim().is_empty())
                .ok_or("steer_task needs a `prompt`")?;
            let path = format!("/api/tasks/{}/steer", task()?);
            daemon.send(Method::Post(Some(json!({"prompt": prompt}))), &path)
        }
        "wait_task" => {
            let path = format!("/api/tasks/{}/wait{}", task()?, timeout(arguments)?);
            daemon.send(Method::Wait, &path)
        }
        "cancel_task" => daemon.send(Method::Post(None), &format!("/api/tasks/{}/stop", task()?)),
        "remove_task" => daemon.send(Method::Delete, &format!("/api/tasks/{}", task()?)),
        _ => return Err(format!("no tool `{name}`")),
    };
    let is_error = said.is_err();
    let (Ok(text) | Err(text)) = said;
    Ok(json!({"content": [{"type": "text", "text": text}], "isError": is_error}))
}

/// `yantra room resume`: the owner lifts a room's pause (ADR-0038 decision 4).
pub fn resume(daemon: &str, name: &str) -> Result<(), String> {
    Daemon::new(daemon)
        .send(Method::Post(None), &format!("/api/rooms/{name}/resume"))
        .map(drop)
}

/// `yantra room post`: the owner writes into a room (ADR-0038 decision 5).
/// The daemon's `{seq, delivered}` answer comes back as it was sent.
pub fn post_message(daemon: &str, name: &str, text: &str) -> Result<String, String> {
    Daemon::new(daemon).send(
        Method::Post(Some(json!({"text": text}))),
        &format!("/api/rooms/{name}/messages"),
    )
}

/// `yantra room new`: defines a room in a workspace (ADR-0039 decision 1).
pub fn create(
    daemon: &str,
    name: &str,
    workspace: &str,
    brief: Option<&str>,
    base: Option<&str>,
) -> Result<String, String> {
    let body = json!({"name": name, "workspace": workspace, "brief": brief, "base": base});
    Daemon::new(daemon).send(Method::Post(Some(body)), "/api/rooms")
}

/// `yantra room ls`.
pub fn list(daemon: &str) -> Result<String, String> {
    Daemon::new(daemon).send(Method::Get, "/api/rooms")
}

/// `yantra room show`.
pub fn show(daemon: &str, name: &str) -> Result<String, String> {
    Daemon::new(daemon).send(Method::Get, &format!("/api/rooms/{name}"))
}

/// `yantra room edit`. An empty brief clears it.
pub fn edit(daemon: &str, name: &str, brief: &str) -> Result<String, String> {
    Daemon::new(daemon).send(
        Method::Patch(json!({"brief": brief})),
        &format!("/api/rooms/{name}"),
    )
}

/// `yantra room rm`. The daemon answers `{"removed": bool}`.
pub fn remove(daemon: &str, name: &str) -> Result<String, String> {
    Daemon::new(daemon).send(Method::Delete, &format!("/api/rooms/{name}"))
}

/// `yantra chat rm --daemon`: the daemon removes the thread and forgets its
/// row, so a thread whose worktree is gone leaves the list (ADR-0045 decision 4).
pub fn remove_thread(daemon: &str, workspace: &str, id: &str) -> Result<String, String> {
    Daemon::new(daemon).send(
        Method::Delete,
        &format!("/api/workspaces/{workspace}/threads/{id}"),
    )
}

/// What the daemon answers a new home thread with.
#[derive(Debug, PartialEq, Eq, serde::Deserialize)]
pub struct HomeOpened {
    pub thread: String,
    pub machine: String,
}

/// `yantra chat new --home`: the daemon starts Claude in `machine`'s home
/// folder with `prompt` (ADR-0046 decision 1.1).
pub fn new_home(daemon: &str, machine: &str, prompt: &str) -> Result<HomeOpened, String> {
    let daemon = Daemon::new(daemon);
    let said = daemon.send(
        Method::Post(Some(json!({"prompt": prompt}))),
        &format!("/api/machines/{machine}/threads/new"),
    )?;
    serde_json::from_str(&said).map_err(|error| {
        format!(
            "yantrad at {} sent an unreadable answer: {error}",
            daemon.base
        )
    })
}

enum Method {
    Get,
    /// A `GET` that may last as long as the daemon's longest wait.
    Wait,
    Post(Option<Value>),
    Patch(Value),
    /// A `POST` to `/api/mcp`, carrying this process's session id.
    Mcp(Value),
    Delete,
}

struct Daemon {
    base: String,
    agent: ureq::Agent,
    /// yantrad's socket on this hub, which is used in place of `base`.
    socket: Option<PathBuf>,
    session: String,
    /// The agent token the daemon gave this session (ADR-0044 decision 12).
    token: Option<String>,
    /// Whether this account holds a delegation, asked once on the socket.
    lent: OnceCell<bool>,
}

/// Where a session the daemon started finds its agent token.
const TOKEN_ENV: &str = "YANTRA_AGENT_TOKEN";

impl Daemon {
    fn new(base: &str) -> Self {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(TIMEOUT))
            .build()
            .into();
        Self {
            base: base.trim_end_matches('/').to_owned(),
            agent,
            socket: None,
            session: room::session_id().unwrap_or_default(),
            token: std::env::var(TOKEN_ENV)
                .ok()
                .filter(|token| !token.is_empty()),
            lent: OnceCell::new(),
        }
    }

    /// The daemon behind the socket at `socket`, where the kernel names the
    /// account and no token is sent.
    fn on(socket: &Path) -> Self {
        Self {
            base: format!("unix:{}", socket.display()),
            socket: Some(socket.to_owned()),
            token: None,
            ..Self::new("")
        }
    }

    /// Whether the account on the socket holds a delegation (ADR-0049
    /// decision 11). A daemon reached by address has no delegate.
    fn lent(&self) -> bool {
        *self.lent.get_or_init(|| {
            self.socket.is_some() && self.send(Method::Get, "/api/delegated").is_ok()
        })
    }

    /// One request on the socket, in [`Self::send`]'s words.
    fn on_socket(&self, socket: &Path, method: Method, path: &str) -> Result<String, String> {
        let session = [("mcp-session-id", self.session.as_str())];
        let (verb, headers, body, within): (_, &[_], _, _) = match method {
            Method::Get => ("GET", &[], None, TIMEOUT),
            Method::Wait => ("GET", &[], None, delegate::WAIT_LIMIT + WAIT_SLACK),
            Method::Delete => ("DELETE", &[], None, TIMEOUT),
            Method::Post(body) => ("POST", &[], body, crate::passkey::START_WITHIN),
            Method::Patch(body) => ("PATCH", &[], Some(body), TIMEOUT),
            Method::Mcp(body) => ("POST", &session, Some(body), TIMEOUT),
        };
        let body = body.map(|body| body.to_string());
        crate::passkey::request(socket, verb, path, headers, body.as_deref(), within)
            .and_then(crate::passkey::answered)
    }

    fn authed<B>(&self, request: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        match &self.token {
            Some(token) => request.header("authorization", format!("Bearer {token}")),
            None => request,
        }
    }

    /// A room tool's result from the daemon's own MCP route.
    fn forward(&self, params: &Value) -> Result<Value, String> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params});
        let said = self.send(Method::Mcp(body), "/api/mcp")?;
        let answer: Value = serde_json::from_str(&said).map_err(|error| {
            format!(
                "yantrad at {} sent an unreadable answer: {error}",
                self.base
            )
        })?;
        match (answer.get("result"), answer.pointer("/error/message")) {
            (Some(result), _) => Ok(result.clone()),
            (None, Some(message)) => Err(format!("yantrad refused the call: {message}")),
            (None, None) => Err(format!("yantrad at {} sent no result", self.base)),
        }
    }

    /// The daemon's answer, or what went wrong in words the main agent can act on.
    fn send(&self, method: Method, path: &str) -> Result<String, String> {
        if let Some(socket) = &self.socket {
            return self.on_socket(socket, method, path);
        }
        let url = format!("{}{path}", self.base);
        let sent = match method {
            Method::Get => self.authed(self.agent.get(&url)).call(),
            Method::Wait => self
                .authed(self.agent.get(&url))
                .config()
                .timeout_global(Some(delegate::WAIT_LIMIT + WAIT_SLACK))
                .build()
                .call(),
            Method::Delete => self.authed(self.agent.delete(&url)).call(),
            Method::Post(None) => self.authed(self.agent.post(&url)).send_empty(),
            Method::Post(Some(body)) => self
                .authed(self.agent.post(&url))
                .header("content-type", "application/json")
                .send(body.to_string()),
            Method::Patch(body) => self
                .authed(self.agent.patch(&url))
                .header("content-type", "application/json")
                .send(body.to_string()),
            Method::Mcp(body) => self
                .authed(self.agent.post(&url))
                .header("content-type", "application/json")
                .header("mcp-session-id", &self.session)
                .send(body.to_string()),
        };
        let mut response =
            sent.map_err(|error| format!("could not reach yantrad at {}: {error}", self.base))?;
        let status = response.status();
        let body = response.body_mut().read_to_string().map_err(|error| {
            format!(
                "yantrad at {} sent an unreadable answer: {error}",
                self.base
            )
        })?;
        if status.is_success() {
            Ok(body)
        } else {
            Err(format!(
                "yantrad answered {}: {}",
                status.as_u16(),
                body.trim()
            ))
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::extract::{Path, RawQuery};
    use axum::http::StatusCode;
    use axum::routing::{get, post};

    async fn fake_daemon() -> String {
        async fn start(axum::Json(body): axum::Json<Value>) -> (StatusCode, String) {
            if body["harness"] == "opencode" {
                let started = json!({"id": "ab12cd34", "machine": body["machine"],
                    "harness": "opencode", "repo": body["repo"],
                    "worktree": "/home/u/.yantra/worktrees/ab12cd34", "branch": "yantra/ab12cd34"});
                (StatusCode::CREATED, started.to_string())
            } else if body["harness"] == "claude" {
                (StatusCode::CREATED, json!({"heard": body}).to_string())
            } else {
                (
                    StatusCode::BAD_REQUEST,
                    "`aider` is not a harness: claude, codex, gemini, grok or opencode".to_owned(),
                )
            }
        }
        async fn one(Path(id): Path<String>) -> (StatusCode, String) {
            if id == "ab12cd34" {
                (
                    StatusCode::OK,
                    json!({"id": id, "state": "completed", "lastMessage": "Fixed it.",
                           "summary": {"changed": ["a.rs"], "shortstat": "1 file changed"}})
                    .to_string(),
                )
            } else {
                (StatusCode::NOT_FOUND, format!("no task `{id}`"))
            }
        }
        let app = Router::new()
            .route(
                "/api/tasks",
                post(start).get(|| async { r#"[{"id":"ab12cd34","state":"running"}]"# }),
            )
            .route(
                "/api/tasks/{id}",
                get(one).delete(|Path(id): Path<String>| async move {
                    if id == "ab12cd34" {
                        (StatusCode::OK, r#"{"removed":true}"#.to_owned())
                    } else {
                        (StatusCode::NOT_FOUND, format!("no task `{id}`"))
                    }
                }),
            )
            .route("/api/tasks/{id}/stop", post(one))
            .route(
                "/api/tasks/{id}/steer",
                post(
                    |Path(id): Path<String>, axum::Json(body): axum::Json<Value>| async move {
                        if id == "ab12cd34" {
                            (
                                StatusCode::OK,
                                json!({"id": id, "steered": body}).to_string(),
                            )
                        } else {
                            (StatusCode::CONFLICT, format!("task `{id}` has ended"))
                        }
                    },
                ),
            )
            .route(
                "/api/mcp",
                post(|headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| async move {
                    let session = headers.get("mcp-session-id").and_then(|id| id.to_str().ok());
                    let auth = headers.get("authorization").and_then(|value| value.to_str().ok());
                    let said = json!({"heard": body, "session": session, "auth": auth}).to_string();
                    axum::Json(json!({"jsonrpc": "2.0", "id": body["id"], "result":
                        {"content": [{"type": "text", "text": said}], "isError": false}}))
                }),
            )
            .route(
                "/api/rooms",
                get(|| async { r#"[{"name":"r2","workspace":"web"}]"# }).post(
                    |axum::Json(body): axum::Json<Value>| async move {
                        if body["name"] == "r2" {
                            (StatusCode::CREATED, json!({"heard": body}).to_string())
                        } else {
                            (StatusCode::CONFLICT, "room r9 already exists".to_owned())
                        }
                    },
                ),
            )
            .route(
                "/api/rooms/{room}",
                get(|Path(room): Path<String>| async move {
                    if room == "r2" {
                        (StatusCode::OK, json!({"name": room, "log": []}).to_string())
                    } else {
                        (StatusCode::NOT_FOUND, format!("no room {room}"))
                    }
                })
                .patch(
                    |Path(room): Path<String>, axum::Json(body): axum::Json<Value>| async move {
                        if room == "r2" {
                            (StatusCode::OK, json!({"heard": body}).to_string())
                        } else {
                            (StatusCode::NOT_FOUND, format!("no room {room} is defined"))
                        }
                    },
                )
                .delete(|Path(room): Path<String>| async move {
                    json!({"removed": room == "r2"}).to_string()
                }),
            )
            .route(
                "/api/rooms/{room}/resume",
                post(|Path(room): Path<String>| async move {
                    if room == "r2" {
                        (StatusCode::NO_CONTENT, String::new())
                    } else {
                        (StatusCode::NOT_FOUND, format!("no room {room}"))
                    }
                }),
            )
            .route(
                "/api/rooms/{room}/messages",
                post(
                    |Path(room): Path<String>, axum::Json(body): axum::Json<Value>| async move {
                        if room == "r2" {
                            (StatusCode::OK, json!({"seq": 1, "heard": body}).to_string())
                        } else {
                            (StatusCode::NOT_FOUND, format!("no room {room}"))
                        }
                    },
                ),
            )
            .route(
                "/api/workspaces/{name}/threads/{thread}",
                axum::routing::delete(
                    |Path((name, thread)): Path<(String, String)>| async move {
                        if name == "site" && thread == "0a1b" {
                            (StatusCode::NO_CONTENT, String::new())
                        } else {
                            (StatusCode::NOT_FOUND, format!("no thread {thread}"))
                        }
                    },
                ),
            )
            .route(
                "/api/machines/{machine}/threads/new",
                post(
                    |Path(machine): Path<String>, axum::Json(body): axum::Json<Value>| async move {
                        if machine == "box" && body == json!({"prompt": "hi"}) {
                            (StatusCode::OK, json!({"thread": "0a1b", "machine": machine}).to_string())
                        } else {
                            (StatusCode::BAD_REQUEST, format!("not an ssh destination: {machine}"))
                        }
                    },
                ),
            )
            .route(
                "/api/tasks/{id}/wait",
                get(
                    |Path(id): Path<String>, RawQuery(query): RawQuery| async move {
                        json!({"id": id, "query": query, "waitTimedOut": false}).to_string()
                    },
                ),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a loopback port");
        let address = listener.local_addr().expect("an address");
        tokio::spawn(async move { axum::serve(listener, app).await });
        format!("http://{address}/")
    }

    /// Every line written, parsed.
    async fn exchange(daemon: String, lines: Vec<Value>) -> Vec<Value> {
        let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
        tokio::task::spawn_blocking(move || {
            let mut output = Vec::new();
            serve(Some(&daemon), input.as_bytes(), &mut output).expect("stdin ends cleanly");
            String::from_utf8(output)
                .expect("UTF-8")
                .lines()
                .map(|line| serde_json::from_str(line).expect("every line is one JSON message"))
                .collect()
        })
        .await
        .expect("the server thread")
    }

    async fn one_call(daemon: String, name: &str, arguments: Value) -> Value {
        let answers = exchange(
            daemon,
            vec![json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                        "params": {"name": name, "arguments": arguments}})],
        )
        .await;
        answers[0]["result"].clone()
    }

    fn text(result: &Value) -> &str {
        result["content"][0]["text"].as_str().expect("a text block")
    }

    #[tokio::test]
    async fn the_handshake_echoes_the_version_and_lists_the_task_and_room_tools() {
        let answers = exchange(
            fake_daemon().await,
            vec![
                json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                       "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                                  "clientInfo": {"name": "claude-code", "version": "2"}}}),
                json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
                json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
            ],
        )
        .await;
        assert_eq!(
            answers.len(),
            2,
            "a notification gets no answer: {answers:?}"
        );
        assert_eq!(answers[0]["id"], 0);
        assert_eq!(answers[0]["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(answers[0]["result"]["capabilities"], json!({"tools": {}}));
        let names: Vec<&str> = answers[1]["result"]["tools"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|tool| {
                assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
                tool["name"].as_str().expect("a name")
            })
            .collect();
        assert_eq!(
            names,
            [
                "start_task",
                "task_status",
                "list_tasks",
                "steer_task",
                "wait_task",
                "cancel_task",
                "remove_task",
                "room_send",
                "room_read",
                "room_info",
                "room_status"
            ]
        );
        for n in 0..room::TOOLS.len() {
            assert_eq!(answers[1]["result"]["tools"][7 + n], room::tools()[n]);
        }
        let tools = &answers[1]["result"]["tools"];
        assert_eq!(
            tools[0]["inputSchema"]["properties"]["harness"]["enum"],
            json!(["claude", "codex", "gemini", "grok", "opencode"])
        );
        assert_eq!(tools[3]["inputSchema"]["required"], json!(["id", "prompt"]));
        assert_eq!(
            tools[4]["inputSchema"]["properties"]["timeoutMs"],
            json!({"type": "integer", "minimum": 0,
                   "description": "How long to wait, in milliseconds: 60000 if left out, 600000 at most"})
        );
    }

    #[tokio::test]
    async fn initialize_offers_its_newest_version_for_one_it_does_not_speak() {
        let initialize = |id: u64, params: Value| json!({"jsonrpc": "2.0", "id": id, "method": "initialize", "params": params});
        let answers = exchange(
            fake_daemon().await,
            vec![
                initialize(0, json!({"protocolVersion": "2024-11-05"})),
                initialize(1, json!({"protocolVersion": "1999-01-01"})),
                initialize(2, json!({})),
                initialize(3, json!({"protocolVersion": 7})),
            ],
        )
        .await;
        let versions: Vec<&Value> = answers
            .iter()
            .map(|answer| &answer["result"]["protocolVersion"])
            .collect();
        assert_eq!(
            versions,
            ["2024-11-05", "2025-11-25", "2025-11-25", "2025-11-25"]
        );
    }

    /// One bad line costs one parse error, and the next request is answered.
    #[tokio::test]
    async fn a_line_that_is_not_utf8_is_a_parse_error_and_serving_goes_on() {
        let daemon = fake_daemon().await;
        let mut input = b"\xff\xfe\n".to_vec();
        input.extend_from_slice(
            format!("{}\n", json!({"jsonrpc": "2.0", "id": 9, "method": "ping"})).as_bytes(),
        );
        let output = tokio::task::spawn_blocking(move || {
            let mut output = Vec::new();
            serve(Some(&daemon), input.as_slice(), &mut output).map(|()| output)
        })
        .await
        .expect("the server thread")
        .expect("serve returns Ok");
        let answers: Vec<Value> = String::from_utf8(output)
            .expect("UTF-8")
            .lines()
            .map(|line| serde_json::from_str(line).expect("JSON"))
            .collect();
        assert_eq!(
            answers,
            [
                error(&Value::Null, PARSE_ERROR, "Parse error"),
                result(&json!(9), json!({})),
            ]
        );
    }

    #[tokio::test]
    async fn each_tool_returns_the_daemons_answer() {
        let daemon = fake_daemon().await;
        let started = one_call(
            daemon.clone(),
            "start_task",
            json!({"machine": "pi", "harness": "opencode", "repo": "~/r", "prompt": "fix it"}),
        )
        .await;
        assert_eq!(started["isError"], false, "{started}");
        let body: Value = serde_json::from_str(text(&started)).expect("JSON");
        assert_eq!(body["branch"], "yantra/ab12cd34");
        assert_eq!(body["repo"], "~/r");

        let asked =
            json!({"machine": "pi", "harness": "claude", "repo": "~/r", "prompt": "fix it"});
        let claude = one_call(daemon.clone(), "start_task", asked.clone()).await;
        assert_eq!(claude["isError"], false, "{claude}");
        let body: Value = serde_json::from_str(text(&claude)).expect("JSON");
        assert_eq!(body["heard"], asked, "the daemon decides what claude means");

        let status = one_call(daemon.clone(), "task_status", json!({"id": "ab12cd34"})).await;
        assert!(text(&status).contains("Fixed it."), "{status}");
        let listed = one_call(daemon.clone(), "list_tasks", json!({})).await;
        assert!(text(&listed).contains("running"), "{listed}");
        let stopped = one_call(daemon.clone(), "cancel_task", json!({"id": "ab12cd34"})).await;
        assert!(text(&stopped).contains("completed"), "{stopped}");
        let removed = one_call(daemon, "remove_task", json!({"id": "ab12cd34"})).await;
        assert_eq!(text(&removed), r#"{"removed":true}"#);
        assert_eq!(removed["isError"], false);
    }

    #[tokio::test]
    async fn a_refusal_from_the_daemon_is_a_tool_error_carrying_its_words() {
        let daemon = fake_daemon().await;
        for (name, arguments) in [
            ("task_status", json!({"id": "ffff0000"})),
            ("cancel_task", json!({"id": "ffff0000"})),
            ("remove_task", json!({"id": "ffff0000"})),
        ] {
            let refused = one_call(daemon.clone(), name, arguments).await;
            assert_eq!(refused["isError"], true, "{refused}");
            assert_eq!(text(&refused), "yantrad answered 404: no task `ffff0000`");
        }
        let refused = one_call(
            daemon,
            "start_task",
            json!({"machine": "pi", "harness": "aider", "repo": "~/r", "prompt": "x"}),
        )
        .await;
        assert_eq!(refused["isError"], true);
        assert!(
            text(&refused).starts_with("yantrad answered 400: `aider`"),
            "{refused}"
        );
    }

    #[tokio::test]
    async fn steer_and_wait_reach_their_routes_with_the_body_and_the_query() {
        let daemon = fake_daemon().await;
        let steered = one_call(
            daemon.clone(),
            "steer_task",
            json!({"id": "ab12cd34", "prompt": "and the docs"}),
        )
        .await;
        assert_eq!(steered["isError"], false, "{steered}");
        let body: Value = serde_json::from_str(text(&steered)).expect("JSON");
        assert_eq!(body["steered"], json!({"prompt": "and the docs"}));

        let waited = one_call(
            daemon.clone(),
            "wait_task",
            json!({"id": "ab12cd34", "timeoutMs": 1500}),
        )
        .await;
        let body: Value = serde_json::from_str(text(&waited)).expect("JSON");
        assert_eq!(body["query"], "timeoutMs=1500", "{waited}");
        assert_eq!(body["waitTimedOut"], false);
        for arguments in [
            json!({"id": "ab12cd34"}),
            json!({"id": "ab12cd34", "timeoutMs": null}),
        ] {
            let waited = one_call(daemon.clone(), "wait_task", arguments).await;
            let body: Value = serde_json::from_str(text(&waited)).expect("JSON");
            assert_eq!(body["query"], Value::Null, "the daemon's default: {waited}");
        }
    }

    #[tokio::test]
    async fn a_steer_to_an_ended_task_is_a_tool_error_carrying_the_daemons_words() {
        let refused = one_call(
            fake_daemon().await,
            "steer_task",
            json!({"id": "ffff0000", "prompt": "more"}),
        )
        .await;
        assert_eq!(refused["isError"], true, "{refused}");
        assert_eq!(
            text(&refused),
            "yantrad answered 409: task `ffff0000` has ended"
        );
    }

    #[tokio::test]
    async fn a_steer_with_no_prompt_or_a_wait_with_a_bad_timeout_is_invalid_params() {
        let daemon = fake_daemon().await;
        let calls = [
            ("steer_task", json!({"id": "ab12cd34"})),
            ("steer_task", json!({"id": "ab12cd34", "prompt": "  "})),
            ("wait_task", json!({"id": "ab12cd34", "timeoutMs": -1})),
            ("wait_task", json!({"id": "ab12cd34", "timeoutMs": 1.5})),
            ("wait_task", json!({"id": "ab12cd34", "timeoutMs": "soon"})),
        ];
        let lines = calls
            .iter()
            .enumerate()
            .map(|(id, (name, arguments))| {
                json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                       "params": {"name": name, "arguments": arguments}})
            })
            .collect();
        let answers = exchange(daemon, lines).await;
        assert_eq!(answers.len(), calls.len());
        for (answer, (name, arguments)) in answers.iter().zip(&calls) {
            assert_eq!(
                answer["error"]["code"], INVALID_PARAMS,
                "{name} {arguments}: {answer}"
            );
        }
    }

    #[tokio::test]
    async fn a_daemon_that_cannot_be_reached_is_named() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
        let address = listener.local_addr().expect("an address");
        drop(listener);
        let refused = one_call(format!("http://{address}"), "list_tasks", json!({})).await;
        assert_eq!(refused["isError"], true);
        assert!(
            text(&refused).starts_with(&format!("could not reach yantrad at http://{address}: ")),
            "{refused}"
        );
    }

    #[tokio::test]
    async fn malformed_input_unknown_methods_and_bad_arguments_are_json_rpc_errors() {
        let daemon = fake_daemon().await;
        let input = "{not json\n".to_owned()
            + &[
                json!({"jsonrpc": "2.0", "id": 2, "method": "resources/list"}),
                json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
                       "params": {"name": "rm_rf", "arguments": {}}}),
                json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call",
                       "params": {"name": "task_status", "arguments": {"id": "../machines"}}}),
                json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call",
                       "params": {"name": "start_task", "arguments": {"machine": "pi"}}}),
            ]
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>();
        let answers: Vec<Value> = tokio::task::spawn_blocking(move || {
            let mut output = Vec::new();
            serve(Some(&daemon), input.as_bytes(), &mut output).expect("stdin ends cleanly");
            String::from_utf8(output)
                .expect("UTF-8")
                .lines()
                .map(|line| serde_json::from_str(line).expect("JSON"))
                .collect()
        })
        .await
        .expect("the server thread");
        let codes: Vec<(Value, i64)> = answers
            .iter()
            .map(|answer| {
                (
                    answer["id"].clone(),
                    answer["error"]["code"].as_i64().expect("an error"),
                )
            })
            .collect();
        assert_eq!(
            codes,
            [
                (Value::Null, PARSE_ERROR),
                (json!(2), METHOD_NOT_FOUND),
                (json!(3), INVALID_PARAMS),
                (json!(4), INVALID_PARAMS),
                (json!(5), INVALID_PARAMS),
            ]
        );
        assert_eq!(answers[4]["error"]["message"], "start_task needs `harness`");
    }

    /// ADR-0038 decision 2: the checks are yantra-core's, and a good call
    /// reaches the daemon's own MCP route unchanged, with one session id for
    /// the life of this process.
    #[tokio::test]
    async fn a_room_call_is_checked_here_and_forwarded_to_the_daemon() {
        let daemon = fake_daemon().await;
        let send = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                          "params": {"name": "room_send", "arguments": {"room": "r1", "text": "hello"}}});
        let answers = exchange(daemon.clone(), vec![send.clone(), send]).await;
        let heard: Vec<Value> = answers
            .iter()
            .map(|answer| {
                assert_eq!(answer["result"]["isError"], false, "{answer}");
                serde_json::from_str(text(&answer["result"])).expect("JSON")
            })
            .collect();
        assert_eq!(heard[0]["heard"]["method"], "tools/call");
        assert_eq!(
            heard[0]["heard"]["params"],
            json!({"name": "room_send", "arguments": {"room": "r1", "text": "hello"}})
        );
        let session = heard[0]["session"].as_str().expect("a session id");
        assert_eq!(session.len(), 32, "{session}");
        assert_eq!(heard[1]["session"], session, "one process, one session");
        let other = one_call(
            daemon.clone(),
            "room_send",
            json!({"room": "r1", "text": "hello"}),
        )
        .await;
        let other: Value = serde_json::from_str(text(&other)).expect("JSON");
        assert_ne!(other["session"], session, "another process, another member");

        let answers = exchange(
            daemon,
            vec![json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                        "params": {"name": "room_read", "arguments": {"room": "R1"}}})],
        )
        .await;
        assert_eq!(answers[0]["error"]["code"], INVALID_PARAMS, "{answers:?}");
    }

    #[tokio::test]
    async fn room_info_and_room_status_are_checked_here_and_forwarded_to_the_daemon() {
        let daemon = fake_daemon().await;
        for (name, arguments) in [
            ("room_info", json!({"room": "r1"})),
            (
                "room_status",
                json!({"room": "r1", "doing": "editing src/auth.rs"}),
            ),
        ] {
            let answer = one_call(daemon.clone(), name, arguments.clone()).await;
            assert_eq!(answer["isError"], false, "{answer}");
            let heard: Value = serde_json::from_str(text(&answer)).expect("JSON");
            assert_eq!(
                heard["heard"]["params"],
                json!({"name": name, "arguments": arguments})
            );
        }
        for arguments in [
            json!({"room": "r1", "doing": "one\ntwo"}),
            json!({"room": "r1", "doing": "x".repeat(room::STATUS_LIMIT + 1)}),
            json!({"room": "r1"}),
        ] {
            let answers = exchange(
                daemon.clone(),
                vec![json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                            "params": {"name": "room_status", "arguments": arguments}})],
            )
            .await;
            assert_eq!(answers[0]["error"]["code"], INVALID_PARAMS, "{answers:?}");
        }
    }

    #[tokio::test]
    async fn resume_reaches_the_route_and_names_a_refusal() {
        let daemon = fake_daemon().await;
        let resumed =
            tokio::task::spawn_blocking(move || (resume(&daemon, "r2"), resume(&daemon, "r9")))
                .await
                .expect("the thread");
        assert_eq!(resumed.0, Ok(()));
        assert_eq!(
            resumed.1,
            Err("yantrad answered 404: no room r9".to_owned())
        );
    }

    #[tokio::test]
    async fn post_sends_the_text_to_the_route_and_names_a_refusal() {
        let daemon = fake_daemon().await;
        let posted = tokio::task::spawn_blocking(move || {
            (
                post_message(&daemon, "r2", "carry on"),
                post_message(&daemon, "r9", "hi"),
            )
        })
        .await
        .expect("the thread");
        assert_eq!(
            serde_json::from_str::<Value>(&posted.0.expect("posted")).expect("JSON"),
            json!({"seq": 1, "heard": {"text": "carry on"}})
        );
        assert_eq!(posted.1, Err("yantrad answered 404: no room r9".to_owned()));
    }

    #[tokio::test]
    async fn the_room_definition_verbs_reach_their_routes_and_name_a_refusal() {
        let daemon = fake_daemon().await;
        let said = tokio::task::spawn_blocking(move || {
            [
                create(&daemon, "r2", "web", Some("Ship it."), None),
                create(&daemon, "r9", "web", None, None),
                list(&daemon),
                show(&daemon, "r2"),
                show(&daemon, "r9"),
                edit(&daemon, "r2", ""),
                edit(&daemon, "r9", "x"),
                remove(&daemon, "r2"),
                remove(&daemon, "r9"),
            ]
        })
        .await
        .expect("the thread");
        let json = |said: &Result<String, String>| -> Value {
            serde_json::from_str(said.as_ref().expect("answered")).expect("JSON")
        };
        assert_eq!(
            json(&said[0]),
            json!({"heard": {"name": "r2", "workspace": "web", "brief": "Ship it.", "base": null}})
        );
        assert_eq!(
            said[1],
            Err("yantrad answered 409: room r9 already exists".to_owned())
        );
        assert_eq!(json(&said[2])[0]["workspace"], "web");
        assert_eq!(json(&said[3])["name"], "r2");
        assert_eq!(said[4], Err("yantrad answered 404: no room r9".to_owned()));
        assert_eq!(json(&said[5]), json!({"heard": {"brief": ""}}));
        assert_eq!(
            said[6],
            Err("yantrad answered 404: no room r9 is defined".to_owned())
        );
        assert_eq!(json(&said[7]), json!({"removed": true}));
        assert_eq!(json(&said[8]), json!({"removed": false}));
    }

    /// ADR-0046 decision 1.1: `chat new --home` reaches the daemon's route,
    /// and a refusal names the daemon's words.
    #[tokio::test]
    async fn chat_new_home_through_the_daemon_answers_the_thread() {
        let daemon = fake_daemon().await;
        let said = tokio::task::spawn_blocking(move || {
            [
                new_home(&daemon, "box", "hi"),
                new_home(&daemon, "-o", "hi"),
            ]
        })
        .await
        .expect("the thread");
        assert_eq!(
            said[0],
            Ok(HomeOpened {
                thread: "0a1b".to_owned(),
                machine: "box".to_owned()
            })
        );
        assert_eq!(
            said[1],
            Err("yantrad answered 400: not an ssh destination: -o".to_owned())
        );
    }

    /// ADR-0045 decision 4: `chat rm --daemon` reaches the route that forgets
    /// a thread's row, and a refusal names the daemon's words.
    #[tokio::test]
    async fn chat_rm_through_the_daemon_reaches_the_thread_route() {
        let daemon = fake_daemon().await;
        let said = tokio::task::spawn_blocking(move || {
            [
                remove_thread(&daemon, "site", "0a1b"),
                remove_thread(&daemon, "site", "9z"),
            ]
        })
        .await
        .expect("the thread");
        assert_eq!(said[0], Ok(String::new()));
        assert_eq!(
            said[1],
            Err("yantrad answered 404: no thread 9z".to_owned())
        );
    }

    /// A stub of yantrad's socket. With `lent`, the account holds a
    /// delegation; with none, it is this machine's owner. Every other route
    /// answers what it heard.
    async fn fake_socket(label: &str, lent: bool) -> PathBuf {
        let heard = |method: &'static str| {
            move |uri: axum::http::Uri, body: String| async move {
                let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                json!({"method": method, "path": uri.to_string(), "body": body}).to_string()
            }
        };
        let own = move || async move {
            if lent {
                (
                    StatusCode::OK,
                    r#"{"account":"biswa","workspaces":["web"]}"#.to_owned(),
                )
            } else {
                (
                    StatusCode::FORBIDDEN,
                    "these routes serve an account that holds a delegation".to_owned(),
                )
            }
        };
        let app = Router::new().route("/api/delegated", get(own)).fallback(
            axum::routing::get(heard("GET"))
                .post(heard("POST"))
                .delete(heard("DELETE")),
        );
        let path =
            std::env::temp_dir().join(format!("yantra-mcp-{label}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).expect("a socket");
        tokio::spawn(async move { axum::serve(listener, app).await });
        path
    }

    /// One tool call through the socket at `socket`: the result, and its text as JSON.
    async fn on_socket(socket: PathBuf, name: &str, arguments: Value) -> (Value, Value) {
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                          "params": {"name": name, "arguments": arguments}});
        let answered = tokio::task::spawn_blocking(move || {
            let mut output = Vec::new();
            let input = format!("{line}\n");
            serve_through(&Daemon::on(&socket), input.as_bytes(), &mut output).expect("stdin ends");
            serde_json::from_slice::<Value>(&output).expect("one JSON line")
        })
        .await
        .expect("the server thread");
        let result = answered["result"].clone();
        let said = result["content"][0]["text"].as_str();
        let heard = said.and_then(|said| serde_json::from_str(said).ok());
        let heard = heard.unwrap_or(Value::Null);
        (result, heard)
    }

    /// ADR-0049 decision 11: for a delegate, the task tools are Chat threads
    /// on the delegated routes.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_delegates_task_tools_map_to_the_delegated_routes() {
        let socket = fake_socket("lent", true).await;
        let call = async |name: &str, arguments: Value| {
            let (result, heard) = on_socket(socket.clone(), name, arguments).await;
            assert_eq!(result["isError"], false, "{name}: {result}");
            (
                heard["method"].as_str().map(str::to_owned),
                heard["path"].clone(),
                heard["body"].clone(),
            )
        };
        let post = Some("POST".to_owned());
        let get = Some("GET".to_owned());

        let (method, path, body) = call(
            "start_task",
            json!({"workspace": "web", "prompt": "fix it"}),
        )
        .await;
        assert_eq!(
            (method, path),
            (post.clone(), json!("/api/delegated/threads"))
        );
        assert_eq!(
            body,
            json!({"workspace": "web", "prompt": "fix it", "issue": null})
        );
        let (_, _, body) = call(
            "start_task",
            json!({"workspace": "web", "prompt": "fix it", "issue": "o/r#7"}),
        )
        .await;
        assert_eq!(body["issue"], "o/r#7");

        let (method, path, _) = call("task_status", json!({"id": "0a1b"})).await;
        assert_eq!(
            (method, path),
            (get.clone(), json!("/api/delegated/threads/0a1b"))
        );
        let (method, path, _) = call("list_tasks", json!({})).await;
        assert_eq!(
            (method, path),
            (get.clone(), json!("/api/delegated/threads"))
        );
        let (method, path, body) = call(
            "steer_task",
            json!({"id": "0a1b", "prompt": "and the docs"}),
        )
        .await;
        assert_eq!(
            (method, path),
            (post.clone(), json!("/api/delegated/threads/0a1b/prompt"))
        );
        assert_eq!(body, json!({"prompt": "and the docs"}));
        let (method, path, _) = call("wait_task", json!({"id": "0a1b", "timeoutMs": 250})).await;
        assert_eq!(
            (method, path),
            (get, json!("/api/delegated/threads/0a1b/wait?timeoutMs=250"))
        );
        let (method, path, _) = call("cancel_task", json!({"id": "0a1b"})).await;
        assert_eq!(
            (method, path),
            (post, json!("/api/delegated/threads/0a1b/stop"))
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_delegate_has_six_tools_and_no_room_and_no_remove() {
        let socket = fake_socket("tools", true).await;
        let listed = tokio::task::spawn_blocking({
            let socket = socket.clone();
            move || {
                let mut output = Vec::new();
                let input = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n";
                serve_through(&Daemon::on(&socket), input.as_bytes(), &mut output)
                    .expect("stdin ends");
                serde_json::from_slice::<Value>(&output).expect("one JSON line")
            }
        })
        .await
        .expect("the server thread");
        let names: Vec<&str> = listed["result"]["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert_eq!(
            names,
            [
                "start_task",
                "task_status",
                "list_tasks",
                "steer_task",
                "wait_task",
                "cancel_task"
            ]
        );
        let start = &listed["result"]["tools"][0]["inputSchema"];
        assert_eq!(start["required"], json!(["workspace", "prompt"]));
        for field in ["machine", "harness", "repo", "mode", "model"] {
            assert!(start["properties"].get(field).is_none(), "{field}");
        }

        for (name, arguments) in [
            ("remove_task", json!({"id": "0a1b"})),
            ("room_info", json!({})),
        ] {
            let (result, _) = on_socket(socket.clone(), name, arguments).await;
            assert_eq!(result["isError"], true, "{name}: {result}");
            assert!(
                text(&result).contains("a delegation has no tool"),
                "{result}"
            );
        }
        let (result, _) =
            on_socket(socket.clone(), "start_task", json!({"workspace": "web"})).await;
        assert!(
            result.is_null(),
            "a call with no prompt is malformed, not sent"
        );
    }

    /// The owner's account on the socket holds no delegation, so its tools
    /// are ADR-0033's tasks, sent on the socket.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_socket_with_no_delegation_serves_the_task_tools() {
        let socket = fake_socket("owner", false).await;

        let (result, heard) =
            on_socket(socket.clone(), "task_status", json!({"id": "ab12cd34"})).await;
        assert_eq!(result["isError"], false, "{result}");
        assert_eq!(heard["path"], "/api/tasks/ab12cd34");

        let gone = std::env::temp_dir().join("yantra-mcp-no-such.sock");
        let (result, _) = on_socket(gone, "list_tasks", json!({})).await;
        assert_eq!(result["isError"], true, "{result}");
        assert!(text(&result).contains("run this on the hub"), "{result}");
    }

    /// ADR-0044 decision 12: a session's token rides every request as a
    /// bearer header, and a session with none sends none.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_agent_token_is_sent_as_a_bearer_header() {
        let base = fake_daemon().await;
        let params = json!({"name": "room_info", "arguments": {}});
        let heard = |token: Option<&str>| {
            let mut daemon = Daemon::new(&base);
            daemon.token = token.map(str::to_owned);
            let params = params.clone();
            std::thread::spawn(move || daemon.forward(&params))
                .join()
                .expect("the call ends")
                .expect("an answer")
        };

        let with = heard(Some("tok1"));
        let said: Value =
            serde_json::from_str(with["content"][0]["text"].as_str().expect("text")).expect("JSON");
        assert_eq!(said["auth"], "Bearer tok1");

        let without = heard(None);
        let said: Value =
            serde_json::from_str(without["content"][0]["text"].as_str().expect("text"))
                .expect("JSON");
        assert!(said["auth"].is_null(), "{said}");
    }
}
