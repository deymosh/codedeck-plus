//! Coalescing the queue: outputs and a part's pieces queued behind a
//! publish join it, and what a later message makes redundant is dropped.

use std::collections::VecDeque;

use bridge_core::Addressee;
use protocol::events::{BridgeToPhone, OutputMsg, PartialMsg};

use super::Job;

/// The most a run of outputs grows to by taking in the ones queued after it:
/// what one event carries without being split into fragments.
pub(super) const RUN_MAX_BYTES: usize = protocol::chunking::NIP44_SAFE_PLAINTEXT_BYTES;

/// Take the outputs queued right behind `run` into it, while they continue
/// it — the same session to the same phones, seqs straight on — and it still
/// fits one event. Only the front of `backlog` is looked at, so what goes out
/// keeps its order.
pub(super) fn absorb_run(run: &mut OutputMsg, to: &[Addressee], backlog: &mut VecDeque<Job>) {
    let mut size = protocol::encode_bridge_to_phone(&BridgeToPhone::Output(run.clone())).len();
    while let Some(Job::Publish { to: next_to, message }) = backlog.front() {
        let BridgeToPhone::Output(next) = message.as_ref() else { break };
        let continues = next_to.as_slice() == to
            && next.session_id == run.session_id
            && next.seq == run.seq + run.entries.len() as u64;
        let adds: usize = next.entries.iter().map(|e| serde_json::to_string(e).map_or(0, |j| j.len() + 1)).sum();
        if !continues || size + adds > RUN_MAX_BYTES {
            break;
        }
        let Some(Job::Publish { message, .. }) = backlog.pop_front() else { break };
        let BridgeToPhone::Output(next) = *message else { break };
        run.entries.extend(next.entries);
        size += adds;
    }
}

/// Take the pieces of the same part queued right behind `run` into it, while
/// they continue it, so a relay slower than the agent writes costs one event
/// per round trip, not one per piece. Only the front of `backlog` is looked
/// at, so what goes out keeps its order.
pub(super) fn absorb_partial(run: &mut PartialMsg, to: &[Addressee], backlog: &mut VecDeque<Job>) {
    while let Some(Job::Publish { to: next_to, message }) = backlog.front() {
        let BridgeToPhone::Partial(next) = message.as_ref() else { break };
        let end = run.offset + run.text.encode_utf16().count() as u64;
        let continues = next_to.as_slice() == to && next.session_id == run.session_id && next.key == run.key && next.offset == end;
        if !continues || run.text.len() + next.text.len() > RUN_MAX_BYTES / 2 {
            break;
        }
        let Some(Job::Publish { message, .. }) = backlog.pop_front() else { break };
        let BridgeToPhone::Partial(next) = *message else { break };
        run.text.push_str(&next.text);
    }
}

/// Whether the entry that completes `partial`'s part is already queued for
/// `to`: it carries the whole text, so the piece need not take a round trip.
pub(super) fn completed(partial: &PartialMsg, to: &[Addressee], backlog: &VecDeque<Job>) -> bool {
    backlog.iter().any(|job| {
        matches!(job, Job::Publish { to: next_to, message }
            if next_to.as_slice() == to
                && matches!(message.as_ref(), BridgeToPhone::Output(o)
                    if o.session_id == partial.session_id
                        && o.entries.iter().any(|e| e.part.as_deref() == Some(partial.key.as_str()))))
    })
}

/// Whether a heartbeat to `to` has a newer one queued behind it. A relay
/// keeps only a machine's latest heartbeat (it is replaceable), so the older
/// one need not take a relay's round trip: a turn starting, a card opening
/// and the context filling each mark the list, one right after another.
pub(super) fn superseded(to: &[Addressee], backlog: &VecDeque<Job>) -> bool {
    backlog.iter().any(|job| {
        matches!(job, Job::Publish { to: next_to, message }
            if next_to.as_slice() == to && matches!(message.as_ref(), BridgeToPhone::Sessions(_)))
    })
}
