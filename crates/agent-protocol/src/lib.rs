//! The driver protocol: how the bridge talks to the agent host.
//!
//! The bridge is Rust; agent SDKs (the Claude Agent SDK, OpenCode's client)
//! are JavaScript. One Node process, the agent host (`packages/agent-host`),
//! holds a driver per agent and multiplexes every session over its
//! stdin/stdout as JSON lines ([`codec`]). Its stderr is log output.
//!
//! The split of responsibilities is what keeps the bridge agent-neutral:
//! - a **driver** owns everything specific to its agent — spawning it,
//!   translating its events into transcript entries, what its modes mean,
//!   when it needs the user's permission, how credentials and provider
//!   profiles reach it;
//! - the **bridge** owns everything the phone sees — sessions, seqs,
//!   transcripts, cards and their timeouts, restarts, persistence.
//!
//! The shape follows the Agent Client Protocol: the bridge sends requests
//! (`start-session`, `prompt`, …), the host streams [`SessionEvent`]s and
//! asks the bridge when it needs the user (`request-permission`,
//! `ask-question`, `request-plan-approval`).
//!
//! These types are the source of truth; the host's TypeScript types are
//! generated from them by `tests/gen_ts_bindings.rs`.

pub mod codec;
pub mod messages;
mod secret;

pub use codec::{
    decode_bridge_frame, decode_host_frame, encode_frame, FrameError, DRIVER_PROTOCOL_VERSION,
    MAX_LINE_BYTES,
};
pub use messages::*;
pub use secret::Secret;

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::common::{EntryBody, OutputEntry, PermissionOptionKind, Role, SessionOption, ToolKind};
    use serde_json::{json, Value};

    fn bridge_rt(v: Value) -> BridgeFrame {
        let f = decode_bridge_frame(&v.to_string()).unwrap_or_else(|e| panic!("{v} -> {e}"));
        assert_eq!(serde_json::from_str::<Value>(&encode_frame(&f)).unwrap(), v, "exact wire shape");
        f
    }

    fn host_rt(v: Value) -> HostFrame {
        let f = decode_host_frame(&v.to_string()).unwrap_or_else(|e| panic!("{v} -> {e}"));
        assert_eq!(serde_json::from_str::<Value>(&encode_frame(&f)).unwrap(), v, "exact wire shape");
        f
    }

    #[test]
    fn every_bridge_message_round_trips_its_wire_shape() {
        bridge_rt(json!({"v":1,"id":"1","kind":"initialize","payload":{"bridgeVersion":"11.0.0"}}));
        let start = bridge_rt(json!({"v":1,"id":"2","kind":"start-session","payload":{
            "sessionId":"s1","agent":"claude-code","cwd":"/w","mode":"plan","effort":"high","model":"m",
            "persona":"review","resume":"native-1","credentials":{"anthropic_api_key":"sk"},"env":{"GITHUB_TOKEN":"gh"},
            "provider":{"id":"p","label":"P","baseUrl":"https://x","authToken":"t","models":[{"id":"k"}],"defaultModel":"k"}
        }}));
        let BridgeMessage::StartSession(s) = start.message else { panic!("start-session") };
        assert_eq!(s.credentials["anthropic_api_key"].expose(), "sk");
        assert_eq!(s.persona.as_deref(), Some("review"));
        bridge_rt(json!({"v":1,"id":"3","kind":"start-session","payload":{"sessionId":"s","agent":"fake","cwd":"/"}}));
        bridge_rt(json!({"v":1,"id":"3b","kind":"start-session","payload":{
            "sessionId":"s2","agent":"fake","cwd":"/","fork":{"from":"native-1","text":"fix it","occurrence":1}
        }}));
        bridge_rt(json!({"v":1,"id":"4","kind":"end-session","payload":{"sessionId":"s"}}));
        bridge_rt(json!({"v":1,"id":"4b","kind":"delete-conversation","payload":{
            "sessionId":"s","agent":"claude-code","cwd":"/w","conversationId":"native-1"
        }}));
        bridge_rt(json!({"v":1,"id":"5","kind":"prompt","payload":{"sessionId":"s","text":"hi"}}));
        bridge_rt(json!({"v":1,"id":"6","kind":"interrupt","payload":{"sessionId":"s"}}));
        bridge_rt(json!({"v":1,"id":"6b","kind":"stop-task","payload":{"sessionId":"s","taskId":"b1"}}));
        bridge_rt(json!({"v":1,"id":"6c","kind":"revert-session","payload":{"sessionId":"s","text":"fix it","occurrence":0}}));
        let set = bridge_rt(json!({"v":1,"id":"7","kind":"set-option","payload":{"sessionId":"s","option":"effort","value":"max"}}));
        assert!(matches!(set.message, BridgeMessage::SetOption { option: SessionOption::Effort, .. }));
        bridge_rt(json!({"v":1,"id":"8","kind":"list-models","payload":{"agent":"opencode"}}));
        bridge_rt(json!({"v":1,"id":"9","kind":"get-usage","payload":{"sessionId":"s"}}));
        bridge_rt(json!({"v":1,"id":"10","kind":"list-commands","payload":{"sessionId":"s"}}));
        bridge_rt(json!({"v":1,"id":"10p","kind":"list-personas","payload":{"agent":"opencode"}}));
        let personas = bridge_rt(json!({"v":1,"id":"10q","kind":"list-personas","payload":{"agent":"opencode","sessionId":"s"}}));
        let BridgeMessage::ListPersonas { agent, session_id } = personas.message else { panic!("list-personas") };
        assert_eq!((agent.as_str(), session_id.as_deref()), ("opencode", Some("s")));
        bridge_rt(json!({"v":1,"id":"11","kind":"list-plugins","payload":{"agent":"claude-code","available":true}}));
        bridge_rt(json!({"v":1,"id":"12","kind":"plugin-action","payload":{"agent":"claude-code","action":"remove-marketplace","target":"m"}}));
        bridge_rt(json!({"v":1,"id":"13","kind":"list-mcp","payload":{"agent":"claude-code"}}));
        bridge_rt(json!({"v":1,"id":"14","kind":"mcp-action","payload":{"agent":"claude-code","action":"add","servers":[
            {"name":"gh","setup":{"type":"http","url":"https://x/mcp","headers":{"Authorization":"Bearer t"}}},
            {"name":"fs","setup":{"type":"stdio","command":"npx","args":["srv"],"env":{"K":"v"}}}]}}));
        bridge_rt(json!({"v":1,"id":"15","kind":"mcp-action","payload":{"agent":"opencode","action":"remove","names":["gh"]}}));
        bridge_rt(json!({"v":1,"id":"16","kind":"session-mcp","payload":{"sessionId":"s"}}));
        bridge_rt(json!({"v":1,"id":"17","kind":"session-mcp-toggle","payload":{"sessionId":"s","name":"gh","enabled":false}}));
        bridge_rt(json!({"v":1,"id":"17a","kind":"list-permission-rules","payload":{"agent":"opencode"}}));
        bridge_rt(json!({"v":1,"id":"17b","kind":"remove-permission-rules","payload":{"agent":"opencode","ids":["psv_1"]}}));
        bridge_rt(json!({"v":1,"id":"17c","kind":"list-accounts","payload":{"agent":"opencode","all":true}}));
        let key = bridge_rt(json!({"v":1,"id":"17d","kind":"account-action","payload":{"agent":"opencode","account":"nano-gpt",
            "change":{"kind":"key","method":"key","key":"sk-SECRET","label":"work"}}}));
        assert!(!format!("{key:?}").contains("sk-SECRET"), "a logged request hides the key");
        bridge_rt(json!({"v":1,"id":"17e","kind":"account-action","payload":{"agent":"opencode","account":"openai",
            "change":{"kind":"finish","attempt":"con_1","callbackUrl":"http://127.0.0.1:1/auth/callback?code=c"}}}));
        bridge_rt(json!({"v":1,"id":"10","kind":"check-credential","payload":{"agent":"claude-code","credential":"anthropic_api_key","value":"sk"}}));
        bridge_rt(json!({"v":1,"id":"18","kind":"check-provider","payload":{"agent":"opencode","model":"m1",
            "provider":{"id":"or","label":"OpenRouter","baseUrl":"https://openrouter.ai/api","authToken":"tok","models":[{"id":"m1"}]}}}));
        bridge_rt(json!({"v":1,"id":"19","kind":"list-provider-models","payload":{"agent":"opencode","baseUrl":"https://openrouter.ai/api","authToken":"tok"}}));
        bridge_rt(json!({"v":1,"id":"20","kind":"set-providers","payload":{"agent":"opencode","providers":[
            {"id":"or","label":"OpenRouter","baseUrl":"https://openrouter.ai/api","authToken":"tok","models":[{"id":"a/b","label":"B"}],"defaultModel":"a/b"}]}}));
        bridge_rt(json!({"v":1,"id":"21","kind":"set-providers","payload":{"agent":"opencode","providers":[]}}));
        bridge_rt(json!({"v":1,"id":"22","kind":"install-agent","payload":{"agent":"opencode"}}));
        bridge_rt(json!({"v":1,"id":"23","kind":"remove-agent","payload":{"agent":"opencode"}}));
        bridge_rt(json!({"v":1,"id":"h1","kind":"permission-outcome","payload":{"outcome":"selected","optionId":"allow"}}));
        bridge_rt(json!({"v":1,"id":"h2","kind":"plan-outcome","payload":{"outcome":"cancelled","reason":"Timed out"}}));
        bridge_rt(json!({"v":1,"id":"h4","kind":"plan-outcome","payload":{"outcome":"selected","optionId":"revise","feedback":"Fewer steps."}}));
        bridge_rt(json!({"v":1,"id":"h5","kind":"plan-outcome","payload":{"outcome":"selected","optionId":"default"}}));
        bridge_rt(json!({"v":1,"id":"h3","kind":"question-outcome","payload":{"outcome":"answered","answers":[{"type":"selected","labels":["Red","Blue"]},{"type":"text","text":"a, b"}]}}));
    }

    #[test]
    fn every_host_message_round_trips_its_wire_shape() {
        host_rt(json!({"v":1,"id":"1","kind":"initialized","payload":{"hostVersion":"1","agents":[{
            "id":"claude-code","displayName":"Claude Code",
            "modes":[{"id":"plan","label":"Plan"}],"efforts":[],"defaultMode":"default",
            "supports":{"models":true,"usage":true,"providers":true,"providerModels":false,"interrupt":true,"steer":false,"fork":false,"revert":false,"revertShell":false,"commands":true,"plugins":true,"mcp":true,"tasks":true,"permissionRules":false,"accounts":false,"personas":false},
            "credentials":[{"id":"anthropic_api_key","label":"Anthropic API key","envVar":"ANTHROPIC_API_KEY"}],
            "install":{"state":"ready"}
        },{
            "id":"opencode","displayName":"OpenCode","modes":[],"efforts":[],"defaultPersona":"build",
            "supports":{"models":false,"usage":false,"providers":false,"providerModels":true,"interrupt":true,"steer":false,"fork":false,"revert":false,"revertShell":false,"commands":false,"plugins":false,"mcp":false,"tasks":false,"permissionRules":true,"accounts":false,"personas":true},
            "credentials":[],"unavailableReason":"The OpenCode server failed to start","install":{"state":"ready","removable":true}
        },{
            "id":"deepseek-harness","displayName":"DeepSeek Harness","modes":[],"efforts":[],
            "supports":{"models":false,"usage":false,"providers":false,"providerModels":false,"interrupt":false,"steer":false,"fork":false,"revert":false,"revertShell":false,"commands":false,"plugins":false,"mcp":false,"tasks":false,"permissionRules":false,"accounts":false,"personas":false},
            "credentials":[],"install":{"state":"not_installed"}
        }]}}));
        host_rt(json!({"v":1,"id":"2","kind":"ack"}));
        host_rt(json!({"v":1,"id":"2b","kind":"reverted","payload":{"files":["src/a.rs"]}}));
        host_rt(json!({"v":1,"id":"2c","kind":"reverted","payload":{}}));
        host_rt(json!({"v":1,"id":"3","kind":"error","payload":{"message":"no such agent"}}));
        host_rt(json!({"v":1,"id":"4","kind":"models","payload":{"models":[{"id":"m","label":"M"}],"defaultModel":"m"}}));
        host_rt(json!({"v":1,"id":"5","kind":"usage","payload":{}}));
        host_rt(json!({"v":1,"id":"7","kind":"commands","payload":{"commands":[{"name":"compact","argumentHint":"<focus>"}]}}));
        let personas = host_rt(json!({"v":1,"id":"7p","kind":"personas","payload":{"personas":[
            {"id":"build","label":"Build"},{"id":"review","label":"review","description":"Reviews code","color":"#E5C07B"}]}}));
        let HostMessage::Personas { personas } = personas.message else { panic!("personas") };
        assert_eq!(personas[1].id, "review");
        assert_eq!(personas[1].color.as_deref(), Some("#E5C07B"));
        host_rt(json!({"v":1,"id":"7q","kind":"personas","payload":{"personas":[]}}));
        host_rt(json!({"v":1,"id":"8","kind":"plugins","payload":{"installed":[{"id":"c@m","name":"c","enabled":true}],"marketplaces":[{"name":"m","source":"o/r"}],"toggles":true}}));
        host_rt(json!({"v":1,"id":"9","kind":"mcp-servers","payload":{"servers":[{"name":"gh","transport":"http","target":"https://x/mcp","headerKeys":["Authorization"],"enabled":true}],"toggles":true}}));
        host_rt(json!({"v":1,"id":"10","kind":"session-mcp","payload":{"servers":[{"name":"gh","status":"needs-auth"}],"toggles":true,"projectWide":true}}));
        host_rt(json!({"v":1,"id":"10b","kind":"accounts","payload":{"accounts":[{"id":"nano-gpt","name":"NanoGPT",
            "methods":[{"id":"key","kind":"key"}],"connections":[{"id":"cred_1","label":"work","kind":"key","active":true,"removable":true}]}]}}));
        host_rt(json!({"v":1,"id":"10c","kind":"account-sign-in","payload":{"status":"started","attemptId":"con_1",
            "attempt":{"attemptId":"con_1","url":"https://opencode.ai/console/device?user_code=X","instructions":"Enter code: X","expiresAt":1_792_010_428_118_u64}}}));
        host_rt(json!({"v":1,"kind":"account-sign-in-ended","payload":{"agent":"opencode","account":"opencode","attemptId":"con_1","status":"complete"}}));
        host_rt(json!({"v":1,"id":"10a","kind":"permission-rules","payload":{"rules":[
            {"id":"psv_1","project":"/w","tool":"shell","pattern":"git status *","createdAt":1_792_008_058_637_u64}]}}));
        host_rt(json!({"v":1,"id":"6","kind":"usage","payload":{"usage":{"available":true,"windows":[{"label":"5h","utilization":12.5,"resetsAt":null}],"fetchedAt":"t"}}}));
        host_rt(json!({"v":1,"id":"7","kind":"credential-checked","payload":{"valid":false}}));
        host_rt(json!({"v":1,"id":"8","kind":"credential-checked","payload":{}}));
        host_rt(json!({"v":1,"id":"9","kind":"provider-models","payload":{"models":[{"id":"a/b","label":"B"},{"id":"c"}]}}));
        host_rt(json!({"v":1,"kind":"session-event","payload":{"sessionId":"s","event":{"type":"ready"}}}));
        host_rt(json!({"v":1,"kind":"session-event","payload":{"sessionId":"s","event":{
            "type":"info","nativeSessionId":"n","model":"m","mode":"plan","contextWindow":1000000,"contextPercentage":12.0}}}));
        host_rt(json!({"v":1,"kind":"session-event","payload":{"sessionId":"s","event":{"type":"info","mode":"default"}}}));
        host_rt(json!({"v":1,"kind":"session-event","payload":{"sessionId":"s","event":{"type":"info","persona":"review"}}}));
        let entries = host_rt(json!({"v":1,"kind":"session-event","payload":{"sessionId":"s","event":{"type":"entries","entries":[
            {"timestamp":"t","entryType":"text","role":"agent","text":"hello"},
            {"timestamp":"t","entryType":"turn_complete"}
        ]}}}));
        let HostMessage::SessionEvent { event: SessionEvent::Entries { entries }, .. } = entries.message else {
            panic!("entries")
        };
        assert_eq!(
            entries[0],
            OutputEntry::new("t", EntryBody::Text { role: Role::Agent, text: "hello".into() })
        );
        host_rt(json!({"v":1,"kind":"session-event","payload":{"sessionId":"s","event":{"type":"turn","state":"running"}}}));
        let placeholder = |install: serde_json::Value| {
            json!({"v":1,"kind":"agent-changed","payload":{"agent":{
                "id":"opencode","displayName":"OpenCode","modes":[],"efforts":[],
                "supports":{"models":false,"usage":false,"providers":false,"providerModels":false,"interrupt":false,"steer":false,"fork":false,"revert":false,"revertShell":false,"commands":false,"plugins":false,"mcp":false,"tasks":false,"permissionRules":false,"accounts":false,"personas":false},
                "credentials":[],"install":install}}})
        };
        let changed = host_rt(placeholder(json!({"state":"installing"})));
        assert!(!changed.message.is_reply());
        host_rt(placeholder(json!({"state":"failed","reason":"HTTP 503"})));
        host_rt(placeholder(json!({"state":"ready","removable":true})));
        host_rt(json!({"v":1,"kind":"session-event","payload":{"sessionId":"s","event":{"type":"ended"}}}));
        host_rt(json!({"v":1,"kind":"session-event","payload":{"sessionId":"s","event":{"type":"ended","error":"exit 1","resumeLost":true}}}));
        let perm = host_rt(json!({"v":1,"id":"h1","kind":"request-permission","payload":{
            "sessionId":"s","requestId":"toolu_1","toolName":"Bash","kind":"execute","title":"rm -rf build",
            "description":"clean","locations":["/w/build"],
            "options":[{"id":"allow","label":"Allow","kind":"allow_once"},{"id":"deny","label":"Deny","kind":"reject_once"}],
            "subagent":{"label":"Plan"}
        }}));
        let HostMessage::RequestPermission(p) = perm.message else { panic!("request-permission") };
        assert_eq!(p.kind, ToolKind::Execute);
        assert_eq!(p.options[0].kind, PermissionOptionKind::AllowOnce);
        host_rt(json!({"v":1,"id":"h2","kind":"ask-question","payload":{"sessionId":"s","requestId":"q","questions":[
            {"header":"Color","question":"Which?","options":[{"label":"Red"}],"multiSelect":true},
            {"question":"Why?","options":[]}
        ]}}));
        host_rt(json!({"v":1,"id":"h3","kind":"request-plan-approval","payload":{"sessionId":"s","requestId":"p","options":[{"id":"default","label":"Approve"}]}}));
        host_rt(json!({"v":1,"id":"h4","kind":"request-plan-approval","payload":{"sessionId":"s","requestId":"p","options":[{"id":"default","label":"Approve"},{"id":"revise","label":"Keep planning"}],"revise":"revise"}}));
    }

    #[test]
    fn replies_are_told_apart_from_requests() {
        assert!(HostMessage::Ack.is_reply());
        assert!(!HostMessage::SessionEvent { session_id: "s".into(), event: SessionEvent::Ready {} }.is_reply());
        assert!(BridgeMessage::PlanOutcome(PlanOutcome::Cancelled { reason: "x".into() }).is_reply());
        assert!(!BridgeMessage::Interrupt { session_id: "s".into() }.is_reply());
    }

    #[test]
    fn a_frame_from_another_version_is_refused_before_its_body() {
        let err = decode_host_frame(r#"{"v":2,"kind":"teleport","payload":{}}"#).unwrap_err();
        assert_eq!(err, FrameError::Version(2));
    }

    #[test]
    fn malformed_and_unknown_frames_are_errors_not_panics() {
        for line in [
            "",
            "not json",
            "[]",
            r#"{"kind":"ack","payload":{}}"#,
            r#"{"v":1,"kind":"teleport","payload":{}}"#,
            r#"{"v":1,"kind":"ack","payload":{"x":1}}"#,
            r#"{"v":1,"kind":"session-event","payload":{"sessionId":"s","event":{"type":"exploded"}}}"#,
            r#"{"v":1,"kind":"request-permission","payload":{"sessionId":"s","requestId":"r","toolName":"X","kind":"read","title":"","options":[{"id":"a","label":"A","kind":"allow_maybe"}]}}"#,
        ] {
            assert!(matches!(decode_host_frame(line), Err(FrameError::Malformed(_))), "{line}");
        }
    }

    #[test]
    fn an_oversized_line_is_refused_unparsed() {
        let line = format!(r#"{{"v":1,"kind":"error","payload":{{"message":"{}"}}}}"#, "x".repeat(MAX_LINE_BYTES));
        assert!(matches!(decode_host_frame(&line), Err(FrameError::TooLong(_))));
    }

    #[test]
    fn a_trailing_newline_is_accepted_and_encoding_never_emits_one() {
        let f = Frame::notification(HostMessage::SessionEvent {
            session_id: "s".into(),
            event: SessionEvent::Entries {
                entries: vec![OutputEntry::new(
                    "t",
                    EntryBody::Text { role: Role::Agent, text: "two\nlines".into() },
                )],
            },
        });
        let line = encode_frame(&f);
        assert!(!line.contains('\n'));
        assert_eq!(decode_host_frame(&format!("{line}\r\n")).unwrap(), f);
    }

    #[test]
    fn logging_a_start_session_never_prints_its_secrets() {
        let f = decode_bridge_frame(
            &json!({"v":1,"id":"1","kind":"start-session","payload":{
                "sessionId":"s","agent":"claude-code","cwd":"/w",
                "credentials":{"anthropic_api_key":"sk-ant-SECRET"},"env":{"GITHUB_TOKEN":"ghp_SECRET"},
                "provider":{"id":"p","label":"P","baseUrl":"https://x","authToken":"tok-SECRET","models":[]}
            }})
            .to_string(),
        )
        .unwrap();
        assert!(!format!("{f:?}").contains("SECRET"));
    }
}
