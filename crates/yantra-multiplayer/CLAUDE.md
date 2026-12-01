# yantra-multiplayer — working notes

This crate holds rooms, the space that agents and people share, and the guest link and its lease
([ADR-0048](../../docs/adr/0048-a-guest-joins-a-live-session-by-link.md) decision 8).

Scoped to this crate. The root [`CLAUDE.md`](../../CLAUDE.md) still binds, and so does
[`yantra-core`'s rule](../yantra-core/CLAUDE.md): never print, never exit.

- **It depends on no Yantra crate**, as a dependency or a dev-dependency. `cargo tree -p yantra-multiplayer` shows it.
  A rule that another crate owns gets a private copy here and a test in that crate that keeps the two equal.
- **`yantrad` reaches it through one trait, [`Chat`](src/lib.rs)**: `wake` starts a turn in a member thread,
  `activity` says what a thread's stream is doing, and `identity` says who holds a tailnet address (Y-841).
  `identity` answers `None` when no person holds it, and an error when nobody could be asked. A test gives a fake.

| Module | What binds it |
| --- | --- |
| `room.rs` | [ADR-0038](../../docs/adr/0038-rooms-and-guest-devices.md) decisions 1 to 5. **No I/O and no clock of its own**: the daemon holds the store and passes the time. The label is an argument the daemon writes from identity, never a field of a call. `wrap` is the only way a message reaches a receiver, and it escapes every `<room` and `</room` in the text. It defines four tools: `room_send`, `room_read`, `room_info` and `room_status`. Presence is listening, working, idle or away (90 s with no call), and `presence` takes the stream's answer for a thread as an argument (Y-551). Nothing here logs or formats a message's text (Q5) |
| `lease.rs` | [ADR-0048](../../docs/adr/0048-a-guest-joins-a-live-session-by-link.md) decisions 2 to 5 (Y-841). **No I/O and no clock**: the daemon holds the store, asks `Chat::identity` who calls and passes an `Instant`. A code, a token and a lease id are 128 random bits each. A code opens once, within 30 minutes, and binds the lease to the caller's node and user. A thread holds 5 leases at once (decision 4, Y-842): a sixth open is `Refused::Full` and spends no code, so the link opens when a seat is free. `admit` is the one rule that compares identity: both fields must be equal, and another identity is refused while the lease stays. A lease ends after 5 minutes with no `beat`, at its cap of 1, 4 or 8 hours, or at `end`. Every call drops what has ended first. The store is memory, so a restart ends every lease. `on` lists the links and the visits of one thread for the owner, the oldest first, as a `Guest` with no code and no token (Y-845). `Debug` prints no code and no token |
| `room_file.rs` | [ADR-0039](../../docs/adr/0039-a-room-is-a-shared-project.md) decision 2. The name passes `room::valid_name` **before** a path is built from it. Every write goes to `<name>.toml.tmp` and is renamed over the file, and a `.tmp` is never listed. A file gets the checks a request gets. The `workspaces` key lists more workspaces whose agent tokens reach the room, and each name gets the check `workspace` gets (Y-784), through a private copy of `yantra_core::workspace::usable_name` that a `yantrad` test keeps equal. A file that does not load costs only itself, as `workspace::list` has it. No error carries a brief or a file's bytes (Q5) |
