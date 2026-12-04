//! What one message becomes on the relays: the kind it rides, its tags,
//! and the signed, encrypted events of each copy.

use std::collections::HashMap;

use bridge_core::Addressee;
use nostr::{EventBuilder, Keys, Kind, PublicKey, Tag, TagKind, Timestamp};
use protocol::chunking::frame_encoded_message;
use protocol::crypto::{encrypt_to, Keypair};
use protocol::events::BridgeToPhone;
use protocol::kinds::{LIVE_KIND, RESPONSE_EXPIRY_SECONDS, RESPONSE_KIND, SESSION_LIST_EXPIRY_SECONDS, SESSION_LIST_KIND};
use protocol::nostr_event::SignedEvent;
use protocol::recipients::{self, fragment_d};

/// Which kind a message rides, and whether it expires.
pub fn kind_for(message: &BridgeToPhone) -> (u16, Option<u64>) {
    match message {
        BridgeToPhone::Sessions(_) => (SESSION_LIST_KIND, Some(SESSION_LIST_EXPIRY_SECONDS)),
        // A partial is the one that must never be stored: it is only text on
        // its way to the entry that completes it.
        // Terminal output rides the live kind too: it is the other half of
        // the terminal's byte stream, and a relay must never store it — the
        // bytes a shell printed can hold a secret, and a stored frame would
        // outlive the terminal itself. Loss is fine: every frame carries the
        // terminal's byte offset, and a phone that sees a gap replays from
        // the ring.
        BridgeToPhone::Output(_)
        | BridgeToPhone::Usage(_)
        | BridgeToPhone::Partial(_)
        | BridgeToPhone::TerminalOutput(_) => (LIVE_KIND, None),
        _ => (RESPONSE_KIND, Some(RESPONSE_EXPIRY_SECONDS)),
    }
}

/// The tags of fragment `index` of a copy for `recipient` (its recipient
/// tag), besides `p`, `c` and the expiry.
fn tags_for(message: &BridgeToPhone, recipient: &str, fragment: Option<usize>) -> Vec<(&'static str, String)> {
    if let BridgeToPhone::Sessions(_) = message {
        // Addressable per client, and per fragment when split.
        return vec![("d", fragment.map_or_else(|| recipient.to_string(), |i| fragment_d(recipient, i)))];
    }
    if fragment.is_some() {
        // A fragment has no seq of its own; the reassembled message has it.
        return Vec::new();
    }
    match message {
        BridgeToPhone::Output(o) => vec![("s", o.session_id.clone()), ("seq", o.seq.to_string())],
        BridgeToPhone::SyncBegin(m) => vec![("s", m.session_id.clone())],
        BridgeToPhone::SyncChunk(m) => vec![("s", m.session_id.clone())],
        BridgeToPhone::SyncEnd(m) => vec![("s", m.session_id.clone())],
        _ => Vec::new(),
    }
}

/// Builds the signed events for one message.
pub struct EventFactory {
    keys: Keypair,
    /// Per recipient tag, the `created_at` of its last heartbeat: the next one
    /// is dated later, so a replaceable heartbeat published twice in one
    /// second is never refused as older. Only heartbeats: every other event
    /// is dated by the clock, since one second per event would run the dates
    /// ahead of it under any burst (terminal output alone is ten a second).
    last_beat_at: HashMap<String, u64>,
}

impl EventFactory {
    pub fn new(keys: Keypair) -> Self {
        Self { keys, last_beat_at: HashMap::new() }
    }

    fn next_beat_at(&mut self, recipient_tag: &str, now_secs: u64) -> u64 {
        let last = self.last_beat_at.entry(recipient_tag.to_string()).or_default();
        *last = now_secs.max(*last + 1);
        *last
    }

    /// The signed events carrying `message` to `to`, in order: `p`-tagged to
    /// the phone's identity and `c`-tagged with the copy's recipient tag, the
    /// payload encrypted to `to.key`.
    pub fn events(&mut self, message: &BridgeToPhone, to: &Addressee, now_secs: u64) -> Result<Vec<SignedEvent>, String> {
        let json = protocol::packing::pack(protocol::encode_bridge_to_phone(message));
        let (kind, expiry) = kind_for(message);
        let frames = frame_encoded_message(&json, || hex::encode(rand::random::<[u8; 16]>()));
        let chunked = frames.len() > 1;
        let recipient = PublicKey::from_hex(&to.phone).map_err(|e| format!("bad phone key: {e}"))?;
        let signer = Keys::new(self.keys.secret_key.clone());
        let recipient_tag = recipients::recipient_tag(&self.keys.pubkey_hex, &to.key);
        let created_at = match message {
            BridgeToPhone::Sessions(_) => self.next_beat_at(&recipient_tag, now_secs),
            _ => now_secs,
        };
        frames
            .iter()
            .enumerate()
            .map(|(i, frame)| {
                let content = encrypt_to(&self.keys.secret_key, &to.key, frame).map_err(|e| e.to_string())?;
                let mut tags = vec![
                    Tag::public_key(recipient),
                    Tag::custom(TagKind::custom(recipients::RECIPIENT_TAG), [recipient_tag.clone()]),
                ];
                for (name, value) in tags_for(message, &recipient_tag, chunked.then_some(i)) {
                    tags.push(Tag::custom(TagKind::custom(name), [value]));
                }
                if let Some(expiry) = expiry {
                    tags.push(Tag::expiration(Timestamp::from(created_at + expiry)));
                }
                EventBuilder::new(Kind::Custom(kind), content)
                    .tags(tags)
                    .custom_created_at(Timestamp::from(created_at))
                    .sign_with_keys(&signer)
                    .map(|e| SignedEvent::from_nostr(&e))
                    .map_err(|e| e.to_string())
            })
            .collect()
    }
}
