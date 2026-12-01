//! The codec conformance corpus (`fixtures/corpus.json`, see its README): every
//! message type decodes and round-trips, rejected shapes stay rejected, extra
//! fields are ignored.

use protocol::commands::PhoneToBridge;
use protocol::events::BridgeToPhone;
use protocol::{decode_bridge_to_phone, decode_phone_to_bridge, encode_bridge_to_phone, encode_phone_to_bridge};
use serde_json::Value;

const CORPUS: &str = include_str!("../fixtures/corpus.json");

fn corpus() -> Value {
    serde_json::from_str(CORPUS).expect("corpus.json is valid JSON")
}

/// A corpus entry is a message object, or — for a packed payload — the raw
/// wire text as a JSON string. Decoders take wire text, so a string entry is
/// used as-is; re-serializing it would quote it into valid but meaningless
/// JSON and the packing path would never run.
fn wire_text(entry: &Value) -> String {
    entry.as_str().map(str::to_string).unwrap_or_else(|| entry.to_string())
}

/// A packed fixture must really be packed, or the corpus has stopped
/// exercising `packing::unpack` through the public decoders.
fn assert_packed(entry: &Value, where_: &str) {
    if entry.is_string() {
        let text = wire_text(entry);
        assert!(
            text.starts_with(protocol::packing::PACKED_PREFIX),
            "{where_}: a string fixture must be a packed payload, got {text:.80}"
        );
    }
}

#[test]
fn phone_to_bridge_valid_decode_and_semantic_round_trip() {
    for (i, msg) in corpus()["phoneToBridge"]["valid"].as_array().unwrap().iter().enumerate() {
        assert_packed(msg, &format!("phoneToBridge.valid[{i}]"));
        let json = wire_text(msg);
        let decoded = decode_phone_to_bridge(&json)
            .unwrap_or_else(|e| panic!("phoneToBridge.valid[{i}] {json} -> {e}"));
        let wire = encode_phone_to_bridge(&decoded)
            .unwrap_or_else(|e| panic!("phoneToBridge.valid[{i}] re-encode -> {e}"));
        let redecoded = decode_phone_to_bridge(&wire)
            .unwrap_or_else(|e| panic!("phoneToBridge.valid[{i}] re-decode -> {e}"));
        assert_eq!(decoded, redecoded, "phoneToBridge.valid[{i}] not a semantic round-trip");
    }
}

#[test]
fn phone_to_bridge_rejected_are_errors() {
    for (i, msg) in corpus()["phoneToBridge"]["rejected"].as_array().unwrap().iter().enumerate() {
        let json = wire_text(msg);
        let error = decode_phone_to_bridge(&json)
            .err()
            .unwrap_or_else(|| panic!("phoneToBridge.rejected[{i}] {json:.160} decoded but should not have"));
        if msg.is_string() {
            // A malformed packed fixture must be refused by unpacking, not
            // merely fail JSON parsing after a wrong successful unpack.
            assert!(
                error.to_string().starts_with("invalid packed payload"),
                "phoneToBridge.rejected[{i}] must fail unpacking, got: {error}"
            );
        }
    }
}

#[test]
fn bridge_to_phone_valid_decode_and_semantic_round_trip() {
    for (i, msg) in corpus()["bridgeToPhone"]["valid"].as_array().unwrap().iter().enumerate() {
        assert_packed(msg, &format!("bridgeToPhone.valid[{i}]"));
        let json = wire_text(msg);
        let decoded = decode_bridge_to_phone(&json)
            .unwrap_or_else(|e| panic!("bridgeToPhone.valid[{i}] {json} -> {e}"));
        let wire = encode_bridge_to_phone(&decoded);
        let redecoded = decode_bridge_to_phone(&wire)
            .unwrap_or_else(|e| panic!("bridgeToPhone.valid[{i}] re-decode -> {e}"));
        assert_eq!(decoded, redecoded, "bridgeToPhone.valid[{i}] not a semantic round-trip");
    }
}

#[test]
fn bridge_to_phone_rejected_are_errors() {
    for (i, msg) in corpus()["bridgeToPhone"]["rejected"].as_array().unwrap().iter().enumerate() {
        let json = wire_text(msg);
        let error = decode_bridge_to_phone(&json)
            .err()
            .unwrap_or_else(|| panic!("bridgeToPhone.rejected[{i}] {json:.160} decoded but should not have"));
        if msg.is_string() {
            assert!(
                error.to_string().starts_with("invalid packed payload"),
                "bridgeToPhone.rejected[{i}] must fail unpacking, got: {error}"
            );
        }
    }
}

/// Every phone→bridge message type, by wire name. The match is exhaustive,
/// so a new variant does not compile until it is named here — and then the
/// coverage test below fails until the corpus has a fixture for it.
fn p2b_type(m: &PhoneToBridge) -> &'static str {
    match m {
        PhoneToBridge::Input(_) => "input",
        PhoneToBridge::QueuedAction(_) => "queued-action",
        PhoneToBridge::PermissionResponse(_) => "permission-response",
        PhoneToBridge::QuestionResponse(_) => "question-response",
        PhoneToBridge::PlanResponse(_) => "plan-response",
        PhoneToBridge::SetOption(_) => "set-option",
        PhoneToBridge::SyncRequest(_) => "sync-request",
        PhoneToBridge::SyncAck(_) => "sync-ack",
        PhoneToBridge::CreateSession(_) => "create-session",
        PhoneToBridge::ForkSession(_) => "fork-session",
        PhoneToBridge::RevertSession(_) => "revert-session",
        PhoneToBridge::RefreshSessions(_) => "refresh-sessions",
        PhoneToBridge::CloseSession(_) => "close-session",
        PhoneToBridge::Interrupt(_) => "interrupt",
        PhoneToBridge::StopTask(_) => "stop-task",
        PhoneToBridge::CreateFolder(_) => "create-folder",
        PhoneToBridge::UploadFile(_) => "upload-file",
        PhoneToBridge::UsageRequest(_) => "usage-request",
        PhoneToBridge::ModelsRequest(_) => "models-request",
        PhoneToBridge::AgentStyleRequest(_) => "agent-style-request",
        PhoneToBridge::CommandsRequest(_) => "commands-request",
        PhoneToBridge::PersonasRequest(_) => "personas-request",
        PhoneToBridge::PluginsRequest(_) => "plugins-request",
        PhoneToBridge::PluginAction(_) => "plugin-action",
        PhoneToBridge::AgentAction(_) => "agent-action",
        PhoneToBridge::McpRequest(_) => "mcp-request",
        PhoneToBridge::McpAction(_) => "mcp-action",
        PhoneToBridge::SessionMcpRequest(_) => "session-mcp-request",
        PhoneToBridge::SessionMcpToggle(_) => "session-mcp-toggle",
        PhoneToBridge::PermissionRulesRequest(_) => "permission-rules-request",
        PhoneToBridge::PermissionRulesRemove(_) => "permission-rules-remove",
        PhoneToBridge::AccountsRequest(_) => "accounts-request",
        PhoneToBridge::AccountAction(_) => "account-action",
        PhoneToBridge::SetCredentials(_) => "set-credentials",
        PhoneToBridge::PairRequest(_) => "pair-request",
        PhoneToBridge::SetProviderProfile(_) => "set-provider-profile",
        PhoneToBridge::ProviderProfilesRequest(_) => "provider-profiles-request",
        PhoneToBridge::SessionKey(_) => "session-key",
        PhoneToBridge::Presence(_) => "presence",
        PhoneToBridge::TerminalOpen(_) => "terminal-open",
        PhoneToBridge::TerminalInput(_) => "terminal-input",
        PhoneToBridge::TerminalResize(_) => "terminal-resize",
        PhoneToBridge::TerminalReplay(_) => "terminal-replay",
        PhoneToBridge::TerminalTakeover(_) => "terminal-takeover",
        PhoneToBridge::TerminalClose(_) => "terminal-close",
        PhoneToBridge::WebSignIn(_) => "web-sign-in",
        PhoneToBridge::WebBrowsersRequest(_) => "web-browsers-request",
        PhoneToBridge::WebBrowserSignOut(_) => "web-browser-sign-out",
    }
}
const P2B_TYPES: usize = 48;

/// Every bridge→phone message type, by wire name (see [`p2b_type`]).
fn b2p_type(m: &BridgeToPhone) -> &'static str {
    match m {
        BridgeToPhone::Sessions(_) => "sessions",
        BridgeToPhone::Output(_) => "output",
        BridgeToPhone::Partial(_) => "partial",
        BridgeToPhone::InputAck(_) => "input-ack",
        BridgeToPhone::SyncBegin(_) => "sync-begin",
        BridgeToPhone::SyncChunk(_) => "sync-chunk",
        BridgeToPhone::SyncEnd(_) => "sync-end",
        BridgeToPhone::SessionPending(_) => "session-pending",
        BridgeToPhone::SessionReady(_) => "session-ready",
        BridgeToPhone::SessionFailed(_) => "session-failed",
        BridgeToPhone::InputFailed(_) => "input-failed",
        BridgeToPhone::CloseSessionAck(_) => "close-session-ack",
        BridgeToPhone::OptionConfirmed(_) => "option-confirmed",
        BridgeToPhone::FolderAck(_) => "folder-ack",
        BridgeToPhone::Usage(_) => "usage",
        BridgeToPhone::Models(_) => "models",
        BridgeToPhone::AgentStyle(_) => "agent-style",
        BridgeToPhone::Commands(_) => "commands",
        BridgeToPhone::Personas(_) => "personas",
        BridgeToPhone::Plugins(_) => "plugins",
        BridgeToPhone::PluginAck(_) => "plugin-ack",
        BridgeToPhone::AgentAck(_) => "agent-ack",
        BridgeToPhone::RevertAck(_) => "revert-ack",
        BridgeToPhone::McpServers(_) => "mcp-servers",
        BridgeToPhone::McpAck(_) => "mcp-ack",
        BridgeToPhone::SessionMcp(_) => "session-mcp",
        BridgeToPhone::PermissionRules(_) => "permission-rules",
        BridgeToPhone::Accounts(_) => "accounts",
        BridgeToPhone::AccountSignIn(_) => "account-sign-in",
        BridgeToPhone::CredentialsAck(_) => "credentials-ack",
        BridgeToPhone::PairAck(_) => "pair-ack",
        BridgeToPhone::ProviderProfiles(_) => "provider-profiles",
        BridgeToPhone::ProviderProfileAck(_) => "provider-profile-ack",
        BridgeToPhone::TerminalOpened(_) => "terminal-opened",
        BridgeToPhone::TerminalOutput(_) => "terminal-output",
        BridgeToPhone::TerminalInputFrom(_) => "terminal-input-from",
        BridgeToPhone::TerminalExited(_) => "terminal-exited",
        BridgeToPhone::TerminalEvent(_) => "terminal-event",
        BridgeToPhone::WebSignInResult(_) => "web-sign-in-result",
        BridgeToPhone::WebBrowsers(_) => "web-browsers",
    }
}
const B2P_TYPES: usize = 40;

#[test]
fn corpus_covers_every_message_type() {
    let c = corpus();
    let mut p2b = std::collections::BTreeSet::new();
    for msg in c["phoneToBridge"]["valid"].as_array().unwrap() {
        let decoded = decode_phone_to_bridge(&wire_text(msg)).unwrap();
        if let Some(ty) = msg["type"].as_str() {
            assert_eq!(p2b_type(&decoded), ty, "wire name of {msg}");
        }
        p2b.insert(p2b_type(&decoded));
    }
    let mut b2p = std::collections::BTreeSet::new();
    for msg in c["bridgeToPhone"]["valid"].as_array().unwrap() {
        let decoded = decode_bridge_to_phone(&wire_text(msg)).unwrap();
        if let Some(ty) = msg["type"].as_str() {
            assert_eq!(b2p_type(&decoded), ty, "wire name of {msg}");
        }
        b2p.insert(b2p_type(&decoded));
    }
    assert_eq!(p2b.len(), P2B_TYPES, "phone→bridge types with a fixture: {p2b:?}");
    assert_eq!(b2p.len(), B2P_TYPES, "bridge→phone types with a fixture: {b2p:?}");
}

#[test]
fn forward_compatible_messages_still_decode() {
    for (i, entry) in corpus()["forwardCompatible"].as_array().unwrap().iter().enumerate() {
        let dir = entry["dir"].as_str().unwrap();
        let json = entry["msg"].to_string();
        let ok = match dir {
            "p2b" => decode_phone_to_bridge(&json).is_ok(),
            "b2p" => decode_bridge_to_phone(&json).is_ok(),
            other => panic!("forwardCompatible[{i}] unknown dir {other}"),
        };
        assert!(ok, "forwardCompatible[{i}] ({dir}) {json} should decode (extra fields ignored)");
    }
}

#[test]
fn direct_frames_decode_round_trip_and_rejections_stay_rejected() {
    use protocol::direct::{decode_direct_frame, encode_direct_frame};
    let corpus = corpus();
    for (i, frame) in corpus["directFrames"]["valid"].as_array().unwrap().iter().enumerate() {
        let text = frame.to_string();
        let decoded = decode_direct_frame(&text).unwrap_or_else(|e| panic!("directFrames.valid[{i}] {text} -> {e}"));
        assert_eq!(
            decode_direct_frame(&encode_direct_frame(&decoded)),
            Ok(decoded),
            "directFrames.valid[{i}] not a round-trip"
        );
    }
    for (i, frame) in corpus["directFrames"]["rejected"].as_array().unwrap().iter().enumerate() {
        // A string fixture is the raw frame text, anything else its JSON.
        let text = frame.as_str().map(str::to_string).unwrap_or_else(|| frame.to_string());
        assert!(decode_direct_frame(&text).is_err(), "directFrames.rejected[{i}] {text} decoded but should not have");
    }
}

#[test]
fn web_frames_decode_round_trip_and_rejections_stay_rejected() {
    use protocol::web::{decode_web_frame, encode_web_frame};
    let corpus = corpus();
    for (i, frame) in corpus["webFrames"]["valid"].as_array().unwrap().iter().enumerate() {
        let text = frame.to_string();
        let decoded = decode_web_frame(&text).unwrap_or_else(|e| panic!("webFrames.valid[{i}] {text} -> {e}"));
        assert_eq!(decode_web_frame(&encode_web_frame(&decoded)), Ok(decoded), "webFrames.valid[{i}] not a round-trip");
    }
    for (i, frame) in corpus["webFrames"]["rejected"].as_array().unwrap().iter().enumerate() {
        // A string fixture is the raw frame text, anything else its JSON.
        let text = frame.as_str().map(str::to_string).unwrap_or_else(|| frame.to_string());
        assert!(decode_web_frame(&text).is_err(), "webFrames.rejected[{i}] {text} decoded but should not have");
    }
}
