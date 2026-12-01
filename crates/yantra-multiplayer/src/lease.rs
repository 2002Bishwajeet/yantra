//! The guest link and the lease
//! ([ADR-0048](../../../docs/adr/0048-a-guest-joins-a-live-session-by-link.md)
//! decisions 2 to 5).
//!
//! **No I/O and no clock**: the daemon holds the store, asks who calls and
//! passes the time. The store is memory, so a restart ends every lease.
//! `Debug` prints no code and no token.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::room::{self, Thread};

/// A link that nobody opened in this time never opens (decision 2).
pub const OPENS_WITHIN: Duration = Duration::from_secs(30 * 60);
/// A lease with no heartbeat for this time ends (decision 3).
pub const SILENCE: Duration = Duration::from_secs(5 * 60);
/// How many leases one thread holds at once (decision 4).
pub const GUESTS: usize = 5;

/// The hard cap the owner chose at invite time: 1, 4 or 8 hours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cap(Duration);

impl Cap {
    #[must_use]
    pub fn hours(hours: u64) -> Option<Self> {
        matches!(hours, 1 | 4 | 8).then(|| Self(Duration::from_secs(hours * 60 * 60)))
    }

    #[must_use]
    pub fn length(self) -> Duration {
        self.0
    }
}

/// Who a guest is to `whois`: the node's `StableID` and the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub node: String,
    pub user: u64,
}

/// Nobody could be asked who holds an address. It decides nothing about the
/// caller, so it is never a refusal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("could not establish who is calling: {0}")]
pub struct Unasked(pub String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    /// No such code, a code that was opened, or one older than [`OPENS_WITHIN`].
    #[error("the guest link is not open")]
    Link,
    /// The link's thread holds [`GUESTS`] leases. The link stays open.
    #[error("the session holds {GUESTS} guests already")]
    Full,
    #[error("no guest lease is live")]
    NoLease,
    /// A live lease that another identity holds, by its id.
    #[error("guest lease {0} belongs to another identity")]
    Another(String),
}

/// A new link. `id` names its lease to the owner, and `code` goes in the link.
pub struct Invited {
    pub id: String,
    pub code: String,
}

struct Invite {
    id: String,
    /// Made with the code, so an open needs no entropy.
    token: String,
    thread: Thread,
    cap: Cap,
    made: Instant,
}

/// One guest's visit to one Chat thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub id: String,
    pub thread: Thread,
    pub guest: Identity,
    pub cap: Cap,
    opened: Instant,
    beat: Instant,
}

impl Lease {
    fn live(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.beat) < SILENCE
            && now.saturating_duration_since(self.opened) < self.cap.0
    }
}

/// What the owner sees of one link or one visit. It holds no code and no token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guest {
    pub id: String,
    /// `false` while nobody has opened the link.
    pub opened: bool,
    /// Since the join, or since the link was made.
    pub since: Duration,
    /// Until the cap, or until the link no longer opens.
    pub left: Duration,
}

/// Every open link by its code, and every live lease by its token.
#[derive(Default)]
pub struct Leases {
    invites: HashMap<String, Invite>,
    leases: HashMap<String, Lease>,
}

impl std::fmt::Debug for Invited {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Invited")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Leases {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Leases")
            .field("invites", &self.invites.len())
            .field("leases", &self.leases.len())
            .finish()
    }
}

impl Leases {
    /// A link to `thread` for one guest. `None` only when the OS has no entropy.
    pub fn invite(&mut self, thread: Thread, cap: Cap, now: Instant) -> Option<Invited> {
        self.sweep(now);
        let (id, code, token) = (
            room::session_id()?,
            room::session_id()?,
            room::session_id()?,
        );
        self.invites.insert(
            code.clone(),
            Invite {
                id: id.clone(),
                token,
                thread,
                cap,
                made: now,
            },
        );
        Some(Invited { id, code })
    }

    /// Spends `code` and binds its lease to `guest`. The answer is the lease
    /// and its token, which only that guest's cookie holds. A thread with
    /// [`GUESTS`] leases refuses and spends nothing.
    pub fn open(
        &mut self,
        code: &str,
        guest: Identity,
        now: Instant,
    ) -> Result<(String, Lease), Refused> {
        self.sweep(now);
        let thread = &self.invites.get(code).ok_or(Refused::Link)?.thread;
        let seated = |lease: &&Lease| lease.thread == *thread;
        if self.leases.values().filter(seated).count() >= GUESTS {
            return Err(Refused::Full);
        }
        let invite = self.invites.remove(code).ok_or(Refused::Link)?;
        let lease = Lease {
            id: invite.id,
            thread: invite.thread,
            guest,
            cap: invite.cap,
            opened: now,
            beat: now,
        };
        self.leases.insert(invite.token.clone(), lease.clone());
        Ok((invite.token, lease))
    }

    /// The live lease that `token` names, when `guest` is who opened it.
    /// Another identity is refused, and the lease stays.
    pub fn admit(&mut self, token: &str, guest: &Identity, now: Instant) -> Result<Lease, Refused> {
        self.held(token, guest, now).cloned()
    }

    /// [`Self::admit`], and the guest's page is still there at `now`.
    pub fn beat(&mut self, token: &str, guest: &Identity, now: Instant) -> Result<(), Refused> {
        self.held(token, guest, now)?.beat = now;
        Ok(())
    }

    /// Ends lease `id`, or spends its link when nobody opened it. `false`
    /// when neither is there.
    pub fn end(&mut self, id: &str, now: Instant) -> bool {
        self.sweep(now);
        let held = self.invites.len() + self.leases.len();
        self.invites.retain(|_, invite| invite.id != id);
        self.leases.retain(|_, lease| lease.id != id);
        held != self.invites.len() + self.leases.len()
    }

    /// Every link and every visit of `thread`, the oldest first.
    pub fn on(&mut self, thread: &Thread, now: Instant) -> Vec<Guest> {
        self.sweep(now);
        let seen = |id: &str, opened, from: Instant, lasts: Duration| {
            let since = now.saturating_duration_since(from);
            Guest {
                id: id.to_owned(),
                opened,
                since,
                left: lasts.saturating_sub(since),
            }
        };
        let links = self
            .invites
            .values()
            .filter(|invite| invite.thread == *thread);
        let visits = self.leases.values().filter(|lease| lease.thread == *thread);
        let mut guests: Vec<Guest> = links
            .map(|invite| seen(&invite.id, false, invite.made, OPENS_WITHIN))
            .chain(visits.map(|lease| seen(&lease.id, true, lease.opened, lease.cap.0)))
            .collect();
        // The maps have no order, and two entries of one instant need the id.
        guests.sort_by(|a, b| b.since.cmp(&a.since).then_with(|| a.id.cmp(&b.id)));
        guests
    }

    fn held(&mut self, token: &str, guest: &Identity, now: Instant) -> Result<&mut Lease, Refused> {
        self.sweep(now);
        let lease = self.leases.get_mut(token).ok_or(Refused::NoLease)?;
        if lease.guest != *guest {
            return Err(Refused::Another(lease.id.clone()));
        }
        Ok(lease)
    }

    fn sweep(&mut self, now: Instant) {
        self.invites
            .retain(|_, invite| now.saturating_duration_since(invite.made) < OPENS_WITHIN);
        self.leases.retain(|_, lease| lease.live(now));
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);
    const MINUTE: Duration = Duration::from_secs(60);

    fn thread() -> Thread {
        Thread {
            workspace: "web".to_owned(),
            thread: "a".to_owned(),
        }
    }

    fn friend() -> Identity {
        Identity {
            node: "nFRIEND".to_owned(),
            user: 2,
        }
    }

    fn hour() -> Cap {
        Cap::hours(1).expect("a cap")
    }

    fn invited(leases: &mut Leases, cap: Cap, now: Instant) -> Invited {
        leases.invite(thread(), cap, now).expect("entropy")
    }

    fn guest(n: u64) -> Identity {
        Identity {
            node: format!("nGUEST{n}"),
            user: 10 + n,
        }
    }

    /// [`GUESTS`] identities each hold a lease on [`thread`] from `now`, and
    /// one more link waits. The answer is the tokens and that link.
    fn full(leases: &mut Leases, now: Instant) -> (Vec<String>, Invited) {
        let tokens = (0..GUESTS as u64)
            .map(|n| {
                let link = invited(leases, hour(), now);
                let (token, _) = leases.open(&link.code, guest(n), now).expect("a seat");
                token
            })
            .collect();
        (tokens, invited(leases, hour(), now))
    }

    /// A lease that [`friend`] opened at `now`, as (id, token).
    fn opened(leases: &mut Leases, cap: Cap, now: Instant) -> (String, String) {
        let link = invited(leases, cap, now);
        let (token, lease) = leases.open(&link.code, friend(), now).expect("it opens");
        assert_eq!(lease.id, link.id);
        (link.id, token)
    }

    #[test]
    fn the_owner_picks_1_4_or_8_hours_and_nothing_else() {
        for hours in [1, 4, 8] {
            let cap = Cap::hours(hours).expect("a cap");
            assert_eq!(cap.length(), Duration::from_secs(hours * 3600));
        }
        for hours in [0, 2, 3, 5, 9, 24, u64::MAX] {
            assert_eq!(Cap::hours(hours), None, "{hours}");
        }
    }

    #[test]
    fn a_code_and_a_token_are_128_random_bits_and_debug_prints_neither() {
        let mut leases = Leases::default();
        let now = Instant::now();
        let link = invited(&mut leases, hour(), now);
        let other = invited(&mut leases, hour(), now);
        let (token, lease) = leases.open(&link.code, friend(), now).expect("it opens");

        for secret in [&link.code, &other.code, &token] {
            assert_eq!(secret.len(), 32, "128 bits in hex");
            assert!(secret.bytes().all(|b| b.is_ascii_hexdigit()));
        }
        assert_ne!(link.code, other.code);
        assert_ne!(link.code, token);
        assert_ne!(link.id, link.code);
        assert_ne!(link.id, token);

        let printed = format!("{leases:?} {other:?} {lease:?}");
        assert!(!printed.contains(&other.code), "{printed}");
        assert!(!printed.contains(&token), "{printed}");
    }

    #[test]
    fn a_link_opens_at_29_59_and_not_at_30_00() {
        let mut leases = Leases::default();
        let made = Instant::now();
        let early = invited(&mut leases, hour(), made);
        let late = invited(&mut leases, hour(), made);

        let at = made + OPENS_WITHIN - SECOND;
        let (_, lease) = leases.open(&early.code, friend(), at).expect("29:59");
        assert_eq!((lease.thread, lease.guest), (thread(), friend()));

        let at = made + OPENS_WITHIN;
        assert_eq!(leases.open(&late.code, friend(), at), Err(Refused::Link));
    }

    #[test]
    fn a_second_open_is_refused_for_the_same_and_for_another_identity() {
        let mut leases = Leases::default();
        let now = Instant::now();
        let link = invited(&mut leases, hour(), now);
        let (token, _) = leases.open(&link.code, friend(), now).expect("it opens");

        let another = Identity {
            node: "nOTHER".to_owned(),
            user: 3,
        };
        for again in [friend(), another] {
            assert_eq!(leases.open(&link.code, again, now), Err(Refused::Link));
        }
        assert_eq!(
            leases.open("0123456789abcdef0123456789abcdef", friend(), now),
            Err(Refused::Link),
            "a code nobody made"
        );
        assert!(leases.admit(&token, &friend(), now).is_ok(), "the first");
    }

    #[test]
    fn a_beat_at_4_59_holds_the_lease_and_5_00_of_silence_ends_it() {
        let mut leases = Leases::default();
        let start = Instant::now();
        let (_, token) = opened(&mut leases, hour(), start);

        let beat = start + SILENCE - SECOND;
        assert_eq!(leases.beat(&token, &friend(), beat), Ok(()));
        let at = beat + SILENCE - SECOND;
        assert!(
            leases.admit(&token, &friend(), at).is_ok(),
            "the beat moved"
        );

        let at = beat + SILENCE;
        assert_eq!(
            leases.beat(&token, &friend(), at),
            Err(Refused::NoLease),
            "5:00 after the last beat"
        );
        assert_eq!(
            leases.admit(&token, &friend(), beat),
            Err(Refused::NoLease),
            "a dead lease does not come back"
        );
    }

    #[test]
    fn beats_every_4_minutes_still_end_at_the_cap() {
        for hours in [1, 4, 8] {
            let mut leases = Leases::default();
            let start = Instant::now();
            let cap = Cap::hours(hours).expect("a cap");
            let (_, token) = opened(&mut leases, cap, start);

            let mut at = start + 4 * MINUTE;
            while at < start + cap.length() {
                assert_eq!(leases.beat(&token, &friend(), at), Ok(()), "{hours} h");
                at += 4 * MINUTE;
            }
            let last = start + cap.length() - SECOND;
            assert!(leases.admit(&token, &friend(), last).is_ok(), "{hours} h");

            let end = start + cap.length();
            assert_eq!(
                leases.beat(&token, &friend(), end),
                Err(Refused::NoLease),
                "{hours} h"
            );
        }
    }

    #[test]
    fn the_owner_ends_a_lease_and_a_link_nobody_opened() {
        let mut leases = Leases::default();
        let now = Instant::now();
        let (id, token) = opened(&mut leases, hour(), now);
        let kept = opened(&mut leases, hour(), now);

        assert!(leases.end(&id, now));
        assert_eq!(leases.admit(&token, &friend(), now), Err(Refused::NoLease));
        assert!(!leases.end(&id, now), "it is gone");
        assert!(leases.admit(&kept.1, &friend(), now).is_ok(), "the other");

        let link = invited(&mut leases, hour(), now);
        assert!(leases.end(&link.id, now));
        assert_eq!(leases.open(&link.code, friend(), now), Err(Refused::Link));

        let (id, _) = opened(&mut leases, hour(), now);
        assert!(!leases.end(&id, now + SILENCE), "it ended by itself");
    }

    #[test]
    fn another_node_or_another_user_is_refused_and_the_guest_still_passes() {
        let mut leases = Leases::default();
        let now = Instant::now();
        let (id, token) = opened(&mut leases, hour(), now);

        let other_node = Identity {
            node: "nOTHER".to_owned(),
            ..friend()
        };
        let other_user = Identity {
            user: 1,
            ..friend()
        };
        for stranger in [other_node, other_user] {
            let refused = Err(Refused::Another(id.clone()));
            assert_eq!(leases.admit(&token, &stranger, now), refused.clone());
            assert_eq!(leases.beat(&token, &stranger, now), refused.map(drop));
        }
        assert!(leases.admit(&token, &friend(), now).is_ok());

        // A stranger's beat did not move the heartbeat.
        let at = now + SILENCE;
        assert_eq!(leases.admit(&token, &friend(), at), Err(Refused::NoLease));
    }

    #[test]
    fn the_owner_sees_the_links_and_visits_of_one_thread_and_not_what_ended() {
        let mut leases = Leases::default();
        let start = Instant::now();
        let other = Thread {
            workspace: "web".to_owned(),
            thread: "b".to_owned(),
        };
        assert!(leases.on(&thread(), start).is_empty());

        let (visit, token) = opened(&mut leases, Cap::hours(4).expect("a cap"), start);
        let link = invited(&mut leases, hour(), start + MINUTE);
        let elsewhere = leases
            .invite(other.clone(), hour(), start)
            .expect("entropy");

        let at = start + 3 * MINUTE;
        let seen = leases.on(&thread(), at);
        assert_eq!(
            seen,
            [
                Guest {
                    id: visit.clone(),
                    opened: true,
                    since: 3 * MINUTE,
                    left: 4 * 60 * MINUTE - 3 * MINUTE,
                },
                Guest {
                    id: link.id.clone(),
                    opened: false,
                    since: 2 * MINUTE,
                    left: OPENS_WITHIN - 2 * MINUTE,
                },
            ]
        );
        let printed = format!("{seen:?}");
        assert!(!printed.contains(&link.code) && !printed.contains(&token));
        let ids = |guests: Vec<Guest>| guests.into_iter().map(|g| g.id).collect::<Vec<_>>();
        assert_eq!(ids(leases.on(&other, at)), [elsewhere.id]);

        // The visit goes silent at 5:00, and the link stops opening at 31:00.
        assert_eq!(ids(leases.on(&thread(), start + SILENCE)), [link.id]);
        let at = start + MINUTE + OPENS_WITHIN;
        assert!(leases.on(&thread(), at).is_empty());

        let (kept, _) = opened(&mut leases, hour(), at);
        let ended = invited(&mut leases, hour(), at);
        assert!(leases.end(&ended.id, at));
        assert_eq!(ids(leases.on(&thread(), at)), [kept]);
    }

    #[test]
    fn two_entries_of_one_instant_list_by_id() {
        let mut leases = Leases::default();
        let now = Instant::now();
        let mut made: Vec<String> = (0..8)
            .map(|_| invited(&mut leases, hour(), now).id)
            .collect();
        made.sort();

        let seen: Vec<String> = leases
            .on(&thread(), now)
            .into_iter()
            .map(|g| g.id)
            .collect();
        assert_eq!(seen, made);
    }

    #[test]
    fn a_new_store_knows_no_old_token() {
        let mut before = Leases::default();
        let now = Instant::now();
        let (id, token) = opened(&mut before, hour(), now);

        let mut after = Leases::default();
        assert_eq!(after.admit(&token, &friend(), now), Err(Refused::NoLease));
        assert!(!after.end(&id, now));
    }

    #[test]
    fn a_thread_holds_5_guests_and_the_sixth_link_stays_open() {
        let mut leases = Leases::default();
        let now = Instant::now();
        let (tokens, sixth) = full(&mut leases, now);
        assert_eq!(tokens.len(), 5);

        for _ in 0..2 {
            assert_eq!(
                leases.open(&sixth.code, guest(5), now),
                Err(Refused::Full),
                "a refused open spends no code"
            );
        }
        for (n, token) in tokens.iter().enumerate() {
            assert!(leases.admit(token, &guest(n as u64), now).is_ok(), "{n}");
        }
    }

    #[test]
    fn a_lease_on_another_thread_takes_no_seat() {
        let mut leases = Leases::default();
        let now = Instant::now();
        let other = Thread {
            workspace: "web".to_owned(),
            thread: "b".to_owned(),
        };
        for n in 0..GUESTS as u64 {
            let link = leases.invite(other.clone(), hour(), now).expect("entropy");
            leases.open(&link.code, guest(n), now).expect("a seat");
        }

        let link = invited(&mut leases, hour(), now);
        let (_, lease) = leases.open(&link.code, friend(), now).expect("its own 5");
        assert_eq!(lease.thread, thread());
        let link = leases.invite(other, hour(), now).expect("entropy");
        assert_eq!(leases.open(&link.code, friend(), now), Err(Refused::Full));
    }

    #[test]
    fn the_sixth_link_opens_once_a_guest_is_ended_or_silent() {
        let mut leases = Leases::default();
        let now = Instant::now();
        let (_, sixth) = full(&mut leases, now);
        let first = leases.leases.values().next().expect("a lease").id.clone();
        assert!(leases.end(&first, now));
        assert!(leases.open(&sixth.code, guest(5), now).is_ok(), "after End");

        let mut leases = Leases::default();
        let (tokens, sixth) = full(&mut leases, now);
        let at = now + SILENCE - SECOND;
        for (n, token) in tokens.iter().enumerate().skip(1) {
            assert_eq!(leases.beat(token, &guest(n as u64), at), Ok(()));
        }
        assert_eq!(leases.open(&sixth.code, guest(5), at), Err(Refused::Full));
        let at = now + SILENCE;
        assert!(
            leases.open(&sixth.code, guest(5), at).is_ok(),
            "the first guest was silent for 5 minutes"
        );
    }

    #[test]
    fn a_link_that_a_full_thread_refused_still_dies_at_30_minutes() {
        let mut leases = Leases::default();
        let now = Instant::now();
        let (tokens, sixth) = full(&mut leases, now);
        assert_eq!(leases.open(&sixth.code, guest(5), now), Err(Refused::Full));

        let mut at = now;
        while at + 4 * MINUTE < now + OPENS_WITHIN {
            at += 4 * MINUTE;
            for (n, token) in tokens.iter().enumerate() {
                assert_eq!(leases.beat(token, &guest(n as u64), at), Ok(()));
            }
        }
        let at = now + OPENS_WITHIN;
        assert_eq!(leases.open(&sixth.code, guest(5), at), Err(Refused::Link));
    }
}
