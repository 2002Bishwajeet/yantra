//! `yantra-multiplayer` — rooms, the space that agents and people share, and
//! the guest link and its lease
//! ([ADR-0048](../../../docs/adr/0048-a-guest-joins-a-live-session-by-link.md) decision 8).
//!
//! It depends on no Yantra crate. `yantrad` reaches it through [`Chat`].

use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;

pub mod lease;
pub mod room;
pub mod room_file;

/// What a room's wake of a thread came to (ADR-0038 decision 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Woke {
    /// A turn started with the prompt.
    Started,
    /// No turn started, and a later wake may start one.
    Failed,
    /// No wake reaches this thread: it is an ACP thread, or it is gone.
    Never,
}

/// The chat threads a room wakes and watches, and who a caller is. `yantrad`
/// gives its own; a test gives a fake.
pub trait Chat: Send + Sync {
    /// Starts a turn in `thread` with `prompt`, or waits for one to start.
    fn wake(
        &self,
        thread: room::Thread,
        prompt: String,
    ) -> Pin<Box<dyn Future<Output = Woke> + Send>>;

    /// What `thread`'s stream says it is doing.
    fn activity(&self, thread: &room::Thread) -> Option<room::Activity>;

    /// Who holds the tailnet address `from`. `Ok(None)` when no person does:
    /// no node holds it, or the node is tagged.
    fn identity(
        &self,
        from: IpAddr,
    ) -> Pin<Box<dyn Future<Output = Result<Option<lease::Identity>, lease::Unasked>> + Send>>;
}
