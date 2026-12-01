//! Every route under `/api`, and whether a delegate reaches it
//! ([ADR-0049](../../../../docs/adr/0049-the-owner-delegates-chat-threads-to-a-hub-account.md)
//! decision 14). The route list is the one wall between a delegate and an
//! owner route, so this table is checked twice: a unit test in `write.rs`
//! reads the router sources and fails on a route that is not here, and
//! `tests/delegation.rs` walks it on the socket as a delegate.
//!
//! `yantrad` is a binary, so both include this file with `#[path]`.

/// Who reaches a route on the hub's socket besides the owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// A delegate, by decisions 7, 9 and 11.
    Lent,
    /// Every local account, as before ADR-0049: About, and an account that
    /// joins itself (ADR-0042 decision 3).
    Open,
    /// Nobody: a delegate gets 403.
    Closed,
}

use Reach::{Closed, Lent, Open};

/// The method, the path as its router spells it, and who reaches it.
pub const ROUTES: &[(&str, &str, Reach)] = &[
    // api.rs
    ("GET", "/machines", Closed),
    ("GET", "/workspaces", Closed),
    ("GET", "/sessions", Closed),
    ("GET", "/workspaces/{name}/status", Closed),
    ("GET", "/readiness", Closed),
    ("GET", "/machines/{name}/readiness", Closed),
    ("GET", "/attention", Closed),
    ("GET", "/readiness/github", Closed),
    ("GET", "/readiness/proxy", Closed),
    ("GET", "/about", Open),
    ("GET", "/ssh-identity", Closed),
    ("GET", "/notifications", Closed),
    ("GET", "/pulls", Closed),
    ("GET", "/github", Closed),
    ("GET", "/repos", Closed),
    ("GET", "/repos/hidden", Closed),
    // passkey.rs
    ("GET", "/passkey", Closed),
    ("POST", "/passkey/code", Closed),
    ("DELETE", "/passkey/{name}", Closed),
    ("POST", "/passkey/register/start", Closed),
    ("POST", "/passkey/register/finish", Closed),
    ("POST", "/passkey/login/start", Closed),
    ("POST", "/passkey/login/finish", Closed),
    ("DELETE", "/sessions/{id}", Closed),
    ("POST", "/sessions/revoke-others", Closed),
    ("POST", "/sessions/read/{name}", Closed),
    ("POST", "/join/code", Closed),
    // write.rs
    ("POST", "/workspaces", Closed),
    ("DELETE", "/workspaces/{name}", Closed),
    ("PATCH", "/workspaces/{name}", Closed),
    ("POST", "/workspaces/{name}/tokens", Closed),
    ("POST", "/workspaces/{name}/logs", Closed),
    ("POST", "/workspaces/{name}/mentions", Closed),
    ("POST", "/workspaces/{name}/commands", Closed),
    ("GET", "/workspaces/{name}/repair", Closed),
    ("POST", "/workspaces/{name}/repair", Closed),
    ("DELETE", "/machines/{machine}/sessions/{session}", Closed),
    ("POST", "/machines/{machine}/probe", Closed),
    ("POST", "/machines/{machine}/dirs", Closed),
    (
        "POST",
        "/workspaces/{name}/threads/{thread}/terminal",
        Closed,
    ),
    ("POST", "/machines/{name}/readiness", Closed),
    ("POST", "/workspaces/{name}/up", Closed),
    ("POST", "/workspaces/{name}/down", Closed),
    ("POST", "/workspaces/{name}/resume", Closed),
    ("GET", "/here", Closed),
    ("POST", "/viewing", Closed),
    ("POST", "/relay", Closed),
    ("POST", "/github/login", Closed),
    ("DELETE", "/github", Closed),
    ("DELETE", "/github/client-id", Closed),
    ("POST", "/github/client-id", Closed),
    ("POST", "/join", Open),
    ("POST", "/join/forget-host-key", Closed),
    ("POST", "/update", Closed),
    ("PUT", "/update/channel", Closed),
    ("POST", "/machines/{machine}/clone", Closed),
    ("GET", "/threads", Closed),
    ("GET", "/workspaces/{name}/threads", Closed),
    ("POST", "/workspaces/{name}/threads", Closed),
    ("POST", "/workspaces/{name}/threads/new", Closed),
    ("GET", "/machines/{machine}/threads", Closed),
    ("POST", "/machines/{machine}/threads/new", Closed),
    ("DELETE", "/machines/{machine}/threads/{thread}", Closed),
    ("POST", "/workspaces/{name}/threads/{thread}/pr", Closed),
    ("POST", "/workspaces/{name}/threads/{thread}/merge", Closed),
    (
        "POST",
        "/workspaces/{name}/threads/{thread}/pending",
        Closed,
    ),
    ("DELETE", "/workspaces/{name}/threads/{thread}", Closed),
    (
        "POST",
        "/workspaces/{name}/threads/{thread}/message",
        Closed,
    ),
    ("POST", "/workspaces/{name}/threads/{thread}/commit", Closed),
    ("POST", "/workspaces/{name}/threads/{thread}/push", Closed),
    ("POST", "/machines/{machine}/install", Closed),
    // chat.rs
    ("GET", "/workspaces/{name}/chat", Closed),
    ("GET", "/machines/{machine}/chat", Closed),
    // mcp.rs
    ("GET", "/mcp", Closed),
    ("POST", "/mcp", Closed),
    ("GET", "/rooms", Closed),
    ("POST", "/rooms", Closed),
    ("DELETE", "/rooms/{room}", Closed),
    ("GET", "/rooms/{room}", Closed),
    ("PATCH", "/rooms/{room}", Closed),
    ("GET", "/rooms/{room}/events", Closed),
    ("POST", "/rooms/{room}/messages", Closed),
    ("POST", "/rooms/{room}/resume", Closed),
    // terminal.rs
    (
        "GET",
        "/machines/{machine}/install/{index}/terminal",
        Closed,
    ),
    ("GET", "/workspaces/{name}/terminal", Closed),
    (
        "GET",
        "/machines/{machine}/sessions/{session}/terminal",
        Closed,
    ),
    ("GET", "/machines/{machine}/owner/terminal", Closed),
    // layout.rs
    ("GET", "/layout", Closed),
    ("PUT", "/layout", Closed),
    // carry.rs
    ("POST", "/carry", Closed),
    ("POST", "/carry/{id}", Closed),
    // guest.rs
    ("POST", "/workspaces/{name}/threads/{thread}/invite", Closed),
    ("GET", "/workspaces/{name}/threads/{thread}/guests", Closed),
    ("DELETE", "/guests/{id}", Closed),
    ("POST", "/guest/join", Closed),
    ("POST", "/guest/heartbeat", Closed),
    ("GET", "/guest/visit", Closed),
    ("GET", "/guest/chat", Closed),
    // mic.rs
    ("GET", "/machines/{machine}/mic", Closed),
    // dictate.rs
    ("GET", "/dictate", Closed),
    ("GET", "/dictate/health", Closed),
    // delegation.rs
    ("GET", "/delegated", Lent),
    ("GET", "/delegated/threads", Lent),
    ("POST", "/delegated/threads", Lent),
    ("GET", "/delegated/threads/{thread}", Lent),
    ("POST", "/delegated/threads/{thread}/prompt", Lent),
    ("POST", "/delegated/threads/{thread}/stop", Lent),
    ("GET", "/delegated/threads/{thread}/wait", Lent),
    ("GET", "/delegations", Closed),
    ("POST", "/delegations/approve/start", Closed),
    ("POST", "/delegations/approve/finish", Closed),
    ("DELETE", "/delegations/{account}", Closed),
    // tasks.rs
    ("GET", "/tasks", Closed),
    ("POST", "/tasks", Closed),
    ("DELETE", "/tasks/{id}", Closed),
    ("GET", "/tasks/{id}", Closed),
    ("POST", "/tasks/{id}/stop", Closed),
    ("POST", "/tasks/{id}/steer", Closed),
    ("GET", "/tasks/{id}/wait", Closed),
    // placement.rs
    ("POST", "/placement", Closed),
    // push.rs
    ("GET", "/push/key", Closed),
    ("DELETE", "/push/subscriptions", Closed),
    ("POST", "/push/subscriptions", Closed),
    ("POST", "/push/test", Closed),
];

/// `path` with a value in each `{name}`.
pub fn sample(path: &str) -> String {
    let filled = path.split('/').map(|part| match part.strip_prefix('{') {
        Some(_) => "x1",
        None => part,
    });
    filled.collect::<Vec<_>>().join("/")
}
