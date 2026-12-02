//! `inbox` — every session on every paired machine that has something for
//! the user, in three buckets: blocked on them, working, or finished with
//! output they have not seen. The home page's filters and each session
//! card's status mark read it, so the rule lives here once.

use std::collections::{BTreeMap, BTreeSet};

use protocol::common::SessionState;
use serde::Serialize;

use crate::notifications::session_key_of;
use crate::stores::machines::{ListingPresence, MachineView};

/// How long a machine's last heartbeat vouches for its sessions' states.
/// The app's machine header says "Online" for the same span (its
/// `HEARTBEAT_FRESH_MS`), so a session is never "working" under a machine
/// shown offline: a bridge that died without saying so stops counting once
/// its heartbeats are this late.
pub const HEARTBEAT_FRESH_MS: u64 = 90_000;

/// What a session has for the user, most urgent first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, specta::Type)]
#[serde(rename_all = "kebab-case")]
pub enum InboxBucket {
    /// Waiting on a permission or a question.
    NeedsYou,
    /// A turn is running.
    Working,
    /// The agent stopped with output the user has not looked at.
    Done,
}

/// One session in the inbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct InboxEntry {
    pub machine: String,
    pub session_id: String,
    pub bucket: InboxBucket,
}

/// The sessions with something for the user, by bucket (needs you, working,
/// done), each bucket newest activity first. A session with nothing for the
/// user is absent. `now` (ms, this phone's clock) ages the machines'
/// heartbeats.
pub fn build_inbox(machines: &BTreeMap<String, MachineView>, unread: &BTreeSet<String>, now: u64) -> Vec<InboxEntry> {
    let mut found: Vec<(InboxBucket, &str, &str, &str)> = machines
        .values()
        .flat_map(|machine| {
            machine.sessions.values().filter_map(move |session| {
                let is_unread = unread.contains(&session_key_of(&machine.pubkey_hex, &session.info.id));
                // The state is the bridge's word only while its listing is
                // current: a session listed by a machine that went away (said
                // so, or fell silent), or hydrated from the last run, keeps
                // whatever state it had then.
                let current = session.presence == ListingPresence::Live
                    && !machine.machine_offline
                    && machine.incompatible.is_none()
                    && machine.last_heartbeat_at.is_some_and(|at| now.saturating_sub(at) < HEARTBEAT_FRESH_MS);
                let bucket = bucket_of(current.then_some(session.info.state).flatten(), is_unread)?;
                Some((bucket, session.info.last_activity.as_str(), machine.pubkey_hex.as_str(), session.info.id.as_str()))
            })
        })
        .collect();
    // ISO 8601 times from one bridge compare as strings; across bridges this
    // is as good as their clocks.
    found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(a.1)).then_with(|| (a.2, a.3).cmp(&(b.2, b.3))));
    found
        .into_iter()
        .map(|(bucket, _, machine, session_id)| InboxEntry {
            machine: machine.to_string(),
            session_id: session_id.to_string(),
            bucket,
        })
        .collect()
}

/// Blocked on the user outranks everything; a running turn outranks output
/// not seen yet (a turn streaming while the user looks elsewhere is always
/// unread). The waiting branch does not depend on `unread`: unread is never
/// set for the session on screen, but one blocked on the user must show even
/// then.
fn bucket_of(state: Option<SessionState>, unread: bool) -> Option<InboxBucket> {
    match state {
        Some(SessionState::WaitingPermission | SessionState::WaitingQuestion) => Some(InboxBucket::NeedsYou),
        Some(SessionState::Running) => Some(InboxBucket::Working),
        _ if unread => Some(InboxBucket::Done),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: u64 = 1_000_000;

    fn machine(pubkey: &str, sessions: &[(&str, Option<&str>, &str)]) -> MachineView {
        let sessions: serde_json::Map<String, serde_json::Value> = sessions
            .iter()
            .map(|(id, state, last)| {
                let mut info = json!({
                    "id": id, "agent": "a", "slug": id, "cwd": "/w", "lastActivity": last,
                    "lineCount": 0, "title": null, "project": "w",
                });
                if let Some(state) = state {
                    info["state"] = json!(state);
                }
                (id.to_string(), json!({ "info": info, "presence": "live", "lastListedAt": 0 }))
            })
            .collect();
        serde_json::from_value(json!({ "pubkeyHex": pubkey, "name": pubkey, "sessions": sessions, "lastHeartbeatAt": NOW })).unwrap()
    }

    fn machines(list: Vec<MachineView>) -> BTreeMap<String, MachineView> {
        list.into_iter().map(|m| (m.pubkey_hex.clone(), m)).collect()
    }

    fn unread(keys: &[(&str, &str)]) -> BTreeSet<String> {
        keys.iter().map(|(m, s)| session_key_of(m, s)).collect()
    }

    fn summary(inbox: &[InboxEntry]) -> Vec<(InboxBucket, String)> {
        inbox.iter().map(|e| (e.bucket, format!("{}/{}", e.machine, e.session_id))).collect()
    }

    #[test]
    fn sessions_across_machines_land_by_bucket_then_newest_first() {
        use InboxBucket::*;
        let all = machines(vec![
            machine("m1", &[
                ("idle-read", Some("idle"), "2026-12-01T10:00:00Z"),
                ("done-old", Some("idle"), "2026-12-01T09:00:00Z"),
                ("asks", Some("waiting_question"), "2026-12-01T08:00:00Z"),
            ]),
            machine("m2", &[
                ("runs", Some("running"), "2026-12-01T11:00:00Z"),
                ("perm", Some("waiting_permission"), "2026-12-01T12:00:00Z"),
                ("done-new", None, "2026-12-01T13:00:00Z"),
            ]),
        ]);
        let inbox = build_inbox(&all, &unread(&[("m1", "done-old"), ("m2", "done-new"), ("m2", "runs")]), NOW);
        assert_eq!(
            summary(&inbox),
            vec![
                (NeedsYou, "m2/perm".into()),
                (NeedsYou, "m1/asks".into()),
                (Working, "m2/runs".into()),
                (Done, "m2/done-new".into()),
                (Done, "m1/done-old".into()),
            ]
        );
    }

    #[test]
    fn a_state_the_listing_no_longer_vouches_for_counts_for_nothing() {
        let mut stale = machine("m1", &[("runs", Some("running"), "t"), ("asks", Some("waiting_permission"), "t")]);
        for s in stale.sessions.values_mut() {
            s.presence = ListingPresence::Stale;
        }
        let mut gone = machine("m2", &[("runs", Some("running"), "t")]);
        gone.machine_offline = true;
        let mut unreadable = machine("m3", &[("asks", Some("waiting_question"), "t")]);
        unreadable.incompatible = Some(crate::stores::machines::Incompatible { theirs: Some(99), at: 0 });

        // Died without saying so: its last heartbeat is too old.
        let silent = machine("m4", &[("runs", Some("running"), "t")]);
        let mut never = machine("m5", &[("asks", Some("waiting_question"), "t")]);
        never.last_heartbeat_at = None;

        let all = machines(vec![stale, gone, unreadable, silent, never]);
        let later = NOW + HEARTBEAT_FRESH_MS;
        assert!(build_inbox(&all, &BTreeSet::new(), later).is_empty());
        // Output that arrived is still output not seen.
        assert_eq!(
            summary(&build_inbox(&all, &unread(&[("m2", "runs")]), later)),
            vec![(InboxBucket::Done, "m2/runs".into())]
        );
        // Just within the span, the silent machine still counts.
        assert_eq!(
            summary(&build_inbox(&all, &BTreeSet::new(), later - 1)),
            vec![(InboxBucket::Working, "m4/runs".into())]
        );
    }

    #[test]
    fn a_waiting_session_needs_the_user_even_when_read() {
        let all = machines(vec![machine("m1", &[("asks", Some("waiting_permission"), "t"), ("quiet", Some("idle"), "t")])]);
        assert_eq!(summary(&build_inbox(&all, &BTreeSet::new(), NOW)), vec![(InboxBucket::NeedsYou, "m1/asks".into())]);
    }
}
