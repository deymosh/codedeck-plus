use super::*;
use base64::Engine as _;

use super::auth::{new_code, token_key};
use super::handlers::route;
use super::http::{host_allowed, Request};
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{Signature, SigningKey};

/// A browser's key pair, as WebCrypto makes one: the signing half stays
/// with the test (the browser), the public half is what the page sends.
pub(crate) struct TestKey {
    signing: SigningKey,
    pub public: BrowserKey,
}

impl TestKey {
    pub(crate) fn new(seed: u8) -> Self {
        let signing = SigningKey::from_bytes(&[seed.max(1); 32].into()).expect("a scalar");
        let raw = signing.verifying_key().to_encoded_point(false);
        let public = BrowserKey::parse(&base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw.as_bytes())).unwrap();
        Self { signing, public }
    }

    pub(crate) fn base64url(&self) -> String {
        self.public.to_base64url()
    }

    /// Sign `input` as WebCrypto does: `r‖s`, base64url.
    pub(crate) fn sign(&self, input: &[u8]) -> String {
        let sig: Signature = self.signing.sign(input);
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sig.to_bytes())
    }
}

/// A clock the test moves.
pub(crate) fn clock() -> (Rc<Cell<u64>>, Box<dyn Fn() -> u64>) {
    let now = Rc::new(Cell::new(1_800_000_000_000u64));
    let read = Rc::clone(&now);
    (now, Box::new(move || read.get()))
}

/// A page over `home` on the clock `now`, its config view showing `fields`.
pub(crate) fn page(home: &Path, fields: Vec<Value>, now: Box<dyn Fn() -> u64>) -> (Rc<Web>, mpsc::UnboundedReceiver<Input>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let config = ConfigView { path: home.join("config.json"), fields };
    let web = Web::with_clock("npub1machine".into(), &["wss://box.tail1234.ts.net:7447".into()], tx, home, config, now);
    // The identity the tests sign browsers in with is paired, as the
    // heartbeat tells the page.
    web.set_devices(&[phone("npub1owner")]);
    (web, rx)
}

/// A paired identity, as the heartbeat hands it to the page.
fn phone(npub: &str) -> bridge_core::PairedPhone {
    bridge_core::PairedPhone {
        npub: npub.into(),
        pubkey_hex: "ab".repeat(32),
        label: "Pixel".into(),
        paired_at: "2026-01-02T03:04:05Z".into(),
        clients: Vec::new(),
    }
}

/// A page over a fresh temp dir, which the caller must keep alive.
fn web() -> (Rc<Web>, mpsc::UnboundedReceiver<Input>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let (web, rx) = page(dir.path(), Vec::new(), Box::new(now_ms));
    (web, rx, dir)
}

/// Start a sign-in at [`PEER`] with `key` and have the owner approve it,
/// returning the browser's cookie token.
pub(crate) fn sign_in_with(web: &Web, inputs: &mut mpsc::UnboundedReceiver<Input>, key: &TestKey) -> String {
    let (token, _) = web.start_sign_in(PEER, "Mozilla/5.0", key.public.clone()).expect("a start");
    let code = loop {
        match inputs.try_recv() {
            Ok(Input::WebSignInPending { code, .. }) => break code,
            Ok(_) => continue,
            Err(_) => panic!("the engine is told the code"),
        }
    };
    web.signed_in(&code, "npub1owner");
    token
}

fn sign_in(web: &Web, inputs: &mut mpsc::UnboundedReceiver<Input>) -> String {
    sign_in_with(web, inputs, &TestKey::new(7))
}

fn request(method: &str, path: &str, host: &str) -> Request {
    Request {
        method: method.into(),
        path: path.into(),
        host: Some(host.into()),
        origin: (method == "POST").then(|| format!("https://{host}")),
        cookie: None,
        user_agent: None,
        body: Vec::new(),
    }
}

/// The head of a stream request, as a browser on the page sends it.
pub(crate) fn stream_head(origin: &str, cookie: Option<&str>) -> Vec<u8> {
    let cookie = cookie.map(|c| format!("Cookie: {COOKIE}={c}\r\n")).unwrap_or_default();
    format!(
        "GET {STREAM_PATH} HTTP/1.1\r\nHost: {HOST}\r\nOrigin: {origin}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n{cookie}\r\n"
    )
    .into_bytes()
}

pub(crate) const PEER: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 20));
pub(crate) const HOST: &str = "192.168.1.5:7447";
const DAY: u64 = 24 * 3600 * 1000;

#[test]
fn only_addresses_localhost_and_the_endpoints_hosts_are_served() {
    let hosts = vec!["box.tail1234.ts.net".to_string()];
    for ok in ["192.168.1.5:7447", "localhost:7447", "[::1]:7447", "BOX.tail1234.ts.net:7447", "10.0.0.2"] {
        assert!(host_allowed(ok, &hosts), "{ok}");
    }
    // A bracketed host is an IPv6 literal and an optional port, nothing more:
    // the redirect copies the Host into its Location, where `[::1]@evil.example`
    // would read as userinfo and another host.
    for refused in [
        "evil.example:7447",
        "",
        "box.tail1234.ts.net.evil.example",
        "[::1]@evil.example",
        "[::1]junk",
        "[::1",
        "[::1]:",
        "[::1]:74x7",
        "[evil.example]:7447",
        "[]",
    ] {
        assert!(!host_allowed(refused, &hosts), "{refused}");
    }
}

#[test]
fn a_post_from_another_origin_is_refused() {
    let (web, _, _dir) = web();
    let mut post = request("POST", "/api/sign-in", HOST);
    post.body = serde_json::json!({ "key": TestKey::new(1).base64url() }).to_string().into_bytes();
    post.origin = Some("https://evil.example".into());
    assert_eq!(route(&post, PEER, &web).status, 403);
    post.origin = None;
    assert_eq!(route(&post, PEER, &web).status, 403);
}

#[test]
fn a_sign_in_start_needs_a_key_a_browser_can_sign_with() {
    let (web, _, _dir) = web();
    let mut post = request("POST", "/api/sign-in", HOST);
    assert_eq!(route(&post, PEER, &web).status, 400, "no key");
    post.body = br#"{"key":"AAAA"}"#.to_vec();
    assert_eq!(route(&post, PEER, &web).status, 400, "not a point");
    post.body = serde_json::json!({ "key": TestKey::new(1).base64url() }).to_string().into_bytes();
    let started = route(&post, PEER, &web);
    assert_eq!(started.status, 200);
    let cookie = started.set_cookie.unwrap();
    assert!(cookie.contains("Secure") && cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));
}

#[test]
fn every_file_the_page_links_is_served_before_sign_in() {
    let (web, _, _dir) = web();
    let linked: Vec<&str> = INDEX_HTML.split(['"', '\'']).filter(|s| s.starts_with('/') && s.contains('.')).collect();
    assert!(linked.contains(&"/favicon.png"), "{linked:?}");
    for path in linked {
        let served = route(&request("GET", path, HOST), PEER, &web);
        assert_eq!(served.status, 200, "{path}");
    }
    let icon = route(&request("GET", "/favicon.png", HOST), PEER, &web);
    assert_eq!(icon.content_type, "image/png");
}

#[test]
fn a_cookie_alone_reaches_nothing_but_its_own_sign_in() {
    let (web, mut inputs, _dir) = web();
    let token = sign_in(&web, &mut inputs);
    let mut me = request("GET", "/api/me", HOST);
    me.cookie = Some(token.clone());
    let body: Value = serde_json::from_slice(&route(&me, PEER, &web).body).unwrap();
    assert_eq!(body["state"], "signed-in");
    assert_eq!(body["machine"], "npub1machine");
    assert_eq!(body["id"], TestKey::new(7).public.id());
    for (method, path) in [
        ("GET", "/api/status"),
        ("GET", "/api/browsers"),
        ("POST", "/api/browsers/sign-out"),
        ("GET", "/api/devices"),
        ("GET", "/api/config"),
        ("POST", "/api/config"),
    ] {
        let mut req = request(method, path, HOST);
        req.cookie = Some(token.clone());
        assert_eq!(route(&req, PEER, &web).status, 404, "{method} {path} answers only on the signed stream");
    }
}

#[test]
fn only_a_signature_keeps_a_browser_signed_in_for_seven_idle_days() {
    let dir = tempfile::tempdir().unwrap();
    let (now, clock) = clock();
    let (web, mut inputs) = page(dir.path(), Vec::new(), clock);
    let token = sign_in(&web, &mut inputs);
    let key = token_key(&token);
    let mut me = request("GET", "/api/me", HOST);
    me.cookie = Some(token);

    // Six days of a cookie being shown, and nothing signed.
    for _ in 0..6 {
        now.set(now.get() + DAY);
        route(&me, PEER, &web);
    }
    now.set(now.get() + DAY - 1);
    assert!(web.still_signed_in(&key), "one ms short of seven days");
    now.set(now.get() + 1);
    assert!(!web.still_signed_in(&key), "the cookie did not keep it alive");
}

#[test]
fn a_browser_in_use_still_lapses_after_thirty_days() {
    let dir = tempfile::tempdir().unwrap();
    let (now, clock) = clock();
    let (web, mut inputs) = page(dir.path(), Vec::new(), clock);
    let key = token_key(&sign_in(&web, &mut inputs));
    for _ in 0..29 {
        now.set(now.get() + DAY);
        assert!(web.still_signed_in(&key));
        web.seen(&key);
    }
    let row = &web.browsers()[0];
    assert_eq!(row.expires_ms, row.since_ms + SESSION_TTL_MS, "the list shows when it actually lapses");
    now.set(now.get() + DAY);
    assert!(!web.still_signed_in(&key));
    assert!(web.browsers().is_empty());
}

#[test]
fn the_list_shows_the_idle_lapse_when_it_comes_first() {
    let (web, mut inputs, _dir) = web();
    sign_in(&web, &mut inputs);
    let row = &web.browsers()[0];
    assert_eq!(row.expires_ms, row.last_seen_ms + IDLE_TTL_MS);
}

#[test]
fn the_stream_is_let_through_only_from_the_page_with_a_signed_in_cookie() {
    let (web, mut inputs, _dir) = web();
    let key = TestKey::new(7);
    let token = sign_in_with(&web, &mut inputs, &key);
    let origin = format!("https://{HOST}");
    let grant = web.stream_grant(&stream_head(&origin, Some(&token))).expect("let through");
    assert_eq!(grant.id, key.public.id());
    assert_eq!(grant.by, "npub1owner");
    assert_eq!(web.stream_grant(&stream_head("https://evil.example", Some(&token))).err(), Some(403), "another origin");
    assert_eq!(web.stream_grant(&stream_head(&origin, None)).err(), Some(401), "no cookie");
    assert_eq!(web.stream_grant(&stream_head(&origin, Some("forged"))).err(), Some(401), "a cookie the page never set");

    let (pending, _) = web.start_sign_in(PEER, "", TestKey::new(9).public).unwrap();
    assert_eq!(web.stream_grant(&stream_head(&origin, Some(&pending))).err(), Some(401), "a browser still waiting for its phone");
}

#[test]
fn streams_are_capped_per_browser_and_the_first_and_last_say_so() {
    let (web, mut inputs, _dir) = web();
    let token = sign_in(&web, &mut inputs);
    while inputs.try_recv().is_ok() {}
    let grant = web.stream_grant(&stream_head(&format!("https://{HOST}"), Some(&token))).expect("let through");
    let opened: Vec<u64> = (0..MAX_STREAMS_PER_BROWSER).map(|_| web.open_stream(&grant).expect("room").0).collect();
    assert!(web.open_stream(&grant).is_none(), "one tab too many");
    let online: Vec<Input> = std::iter::from_fn(|| inputs.try_recv().ok()).collect();
    assert!(matches!(online.as_slice(), [Input::WebBrowserOnline { .. }]), "online once: {online:?}");
    for n in &opened {
        web.close_stream(*n);
    }
    let offline: Vec<Input> = std::iter::from_fn(|| inputs.try_recv().ok()).collect();
    assert!(matches!(offline.as_slice(), [Input::WebBrowserOffline { .. }]), "offline once: {offline:?}");
}

#[test]
fn signing_out_closes_the_browsers_streams() {
    let (web, mut inputs, _dir) = web();
    let token = sign_in(&web, &mut inputs);
    let grant = web.stream_grant(&stream_head(&format!("https://{HOST}"), Some(&token))).expect("let through");
    let (_, lane, reason) = web.open_stream(&grant).unwrap();
    assert!(web.revoke(&grant.id));
    assert!(lane.is_closed());
    assert_eq!(reason.get(), protocol::web::closed::SIGNED_OUT);
}

#[test]
fn an_ipv6_host_is_rate_limited_by_its_slash_64() {
    let (web, _, _dir) = web();
    let key = || TestKey::new(3).public;
    for i in 0..STARTS_PER_MINUTE {
        let peer = IpAddr::V6(std::net::Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 0, 0, 0, i as u16 + 1));
        assert!(web.start_sign_in(peer, "", key()).is_some());
    }
    let same_64 = IpAddr::V6(std::net::Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 9, 9, 9, 9));
    assert!(web.start_sign_in(same_64, "", key()).is_none(), "another address in the same /64 counts as the same host");
    let other_64 = IpAddr::V6(std::net::Ipv6Addr::new(0x2001, 0xdb8, 1, 3, 0, 0, 0, 1));
    assert!(web.start_sign_in(other_64, "", key()).is_some());
}

#[test]
fn a_pending_browser_dropped_or_signed_out_withdraws_its_code() {
    let (web, mut inputs, _dir) = web();
    let mut first = None;
    for i in 0..=MAX_PENDING {
        // A peer of its own each, so the rate limit does not interfere.
        let peer = IpAddr::V4(std::net::Ipv4Addr::new(10, 0, (i / 250) as u8, (i % 250) as u8 + 1));
        let (token, code) = web.start_sign_in(peer, "", TestKey::new(3).public).expect("a start");
        first.get_or_insert((token, code));
    }
    let (first_token, first_code) = first.unwrap();
    let withdrawn: Vec<String> = std::iter::from_fn(|| inputs.try_recv().ok())
        .filter_map(|input| match input {
            Input::WebSignInWithdrawn { code } => Some(code),
            _ => None,
        })
        .collect();
    assert_eq!(withdrawn, vec![first_code], "the oldest pending browser made room, and its code went with it");
    assert!(web.browser(Some(&first_token)).is_none());

    let (token, code) = web.start_sign_in(IpAddr::V4(std::net::Ipv4Addr::new(10, 9, 9, 9)), "", TestKey::new(3).public).unwrap();
    while inputs.try_recv().is_ok() {}
    web.sign_out(&token_key(&token));
    assert!(matches!(inputs.try_recv(), Ok(Input::WebSignInWithdrawn { code: c }) if c == code));
}

#[test]
fn signed_in_browsers_are_capped_by_the_longest_signed_in() {
    let (web, _, _dir) = web();
    let mut tokens = Vec::new();
    for i in 0..=MAX_SESSIONS {
        let peer = IpAddr::V4(std::net::Ipv4Addr::new(10, 1, (i / 250) as u8, (i % 250) as u8 + 1));
        let (token, code) = web.start_sign_in(peer, "", TestKey::new(3).public).unwrap();
        web.signed_in(&code, "npub1owner");
        tokens.push(token);
    }
    let signed_in = web.browsers.borrow().values().filter(|b| matches!(b.access, Access::SignedIn { .. })).count();
    assert_eq!(signed_in, MAX_SESSIONS);
    assert!(web.browser(Some(&tokens[0])).is_none(), "the first one signed in went first");
    assert!(web.browser(tokens.last().map(String::as_str)).is_some(), "never the one just let in");
}

#[test]
fn sign_in_starts_are_rate_limited_per_address() {
    let (web, _, _dir) = web();
    for _ in 0..STARTS_PER_MINUTE {
        assert!(web.start_sign_in(PEER, "", TestKey::new(3).public).is_some());
    }
    assert!(web.start_sign_in(PEER, "", TestKey::new(3).public).is_none());
    assert!(web.start_sign_in(IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 21)), "", TestKey::new(3).public).is_some());
}

#[test]
fn pending_sign_ins_are_capped() {
    let (web, _, _dir) = web();
    for i in 0..(MAX_PENDING as u8 + 10) {
        web.start_sign_in(IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, i)), "", TestKey::new(3).public).unwrap();
    }
    assert!(web.browsers.borrow().len() <= MAX_PENDING);
}

#[test]
fn a_code_is_two_unambiguous_groups() {
    let code = new_code();
    assert_eq!(code.len(), 9);
    assert!(code.chars().enumerate().all(|(i, c)| if i == 4 { c == '-' } else { CODE_ALPHABET.contains(&(c as u8)) }));
}

#[test]
fn a_websocket_upgrade_is_told_apart_from_a_page_request() {
    assert!(is_websocket(b"GET / HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n"));
    assert!(!is_websocket(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n"));
    assert_eq!(head_len(b"GET / HTTP/1.1\r\n\r\nbody"), Some(18));
    assert!(is_stream_request(&stream_head("https://x", None)), "the browser's stream");
    assert!(!is_stream_request(b"GET / HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\n\r\n"), "a phone's direct link");
}

#[test]
fn signed_in_browsers_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (web, mut inputs) = page(dir.path(), Vec::new(), Box::new(now_ms));
    let key = TestKey::new(7);
    let token = sign_in_with(&web, &mut inputs, &key);
    web.writer.flush();

    // A new page over the same home, as after a restart.
    let (again, _rx) = page(dir.path(), Vec::new(), Box::new(now_ms));
    let grant = again.stream_grant(&stream_head(&format!("https://{HOST}"), Some(&token))).expect("the cookie still works");
    assert_eq!(grant.browser_key, key.public, "and so does the key it signed in with");

    // The file holds the cookie's SHA-256, never the token itself.
    let raw = std::fs::read_to_string(dir.path().join("web-sessions.json")).unwrap();
    assert!(!raw.contains(&token), "no token is written");
    assert!(raw.contains(&token_key(&token)), "the key's hash is");
    assert!(raw.contains("Mozilla/5.0"), "and the User-Agent came along");
}

#[test]
fn an_expired_keyless_or_corrupt_sessions_file_starts_empty() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("web-sessions.json");
    let record = |public_key: Option<String>, expires: u64| {
        let mut r = serde_json::json!({
            "key": "a".repeat(64), "by": "npub1owner", "sinceMs": 1, "expiresMs": expires, "lastSeenMs": now_ms(),
            "peer": "192.168.1.5", "agent": "x",
        });
        if let Some(k) = public_key {
            r["publicKey"] = Value::String(k);
        }
        serde_json::json!([r])
    };
    let empty = |raw: String| {
        std::fs::write(&path, raw).unwrap();
        page(dir.path(), Vec::new(), Box::new(now_ms)).0.browsers.borrow().is_empty()
    };
    assert!(empty(record(Some(TestKey::new(1).base64url()), 2).to_string()), "an expired one is dropped");
    assert!(empty(record(None, u64::MAX).to_string()), "one from before browser keys signs in again");
    assert!(!empty(record(Some(TestKey::new(1).base64url()), u64::MAX).to_string()), "a good one is kept");
    assert!(empty("{not json".into()), "a corrupt file is empty, not fatal");
}

#[test]
fn the_phone_list_names_each_browser_by_its_keys_id() {
    let (web, mut inputs, _dir) = web();
    let first = TestKey::new(7);
    sign_in_with(&web, &mut inputs, &first);
    let (_second, _) = web.start_sign_in(PEER, "curl/8", TestKey::new(8).public).unwrap();
    let code = loop {
        if let Ok(Input::WebSignInPending { code, .. }) = inputs.try_recv() {
            break code;
        }
    };
    web.signed_in(&code, "npub1owner");

    let phone = web.browsers();
    assert_eq!(phone.len(), 2);
    assert_eq!(phone[0].id, first.public.id(), "the id is the key's, never the token's");
    assert_eq!(phone[0].by, "npub1owner");
    assert_eq!(phone[0].peer, "192.168.1.20");
    assert_eq!(phone[1].agent, "curl/8");
    for browser in &phone {
        assert!(browser.since_ms > 0 && browser.expires_ms > browser.since_ms);
    }
}

#[test]
fn revoking_a_browser_ends_its_cookie() {
    let (web, mut inputs, _dir) = web();
    let victim = TestKey::new(7);
    let token = sign_in_with(&web, &mut inputs, &victim);
    assert!(web.still_signed_in(&token_key(&token)));
    assert!(web.revoke(&victim.public.id()));
    assert!(!web.still_signed_in(&token_key(&token)), "the revoked browser's cookie no longer works");
    assert!(!web.revoke("0123456789abcdef"), "an unknown id");
}

#[test]
fn a_browser_whose_identity_is_no_longer_paired_reaches_nothing() {
    let (web, mut inputs, _dir) = web();
    let token = sign_in(&web, &mut inputs);
    // Unpaired while the bridge was down: the record survived on disk,
    // the heartbeat no longer lists its identity.
    web.set_devices(&[phone("npub1someoneelse")]);
    assert_eq!(web.page_request(r#"{"type":"config"}"#, "npub1owner").0, 403);
    assert_eq!(web.stream_grant(&stream_head(&format!("https://{HOST}"), Some(&token))).err(), Some(401));
}

#[test]
fn a_restored_browser_whose_identity_was_unpaired_is_signed_out_by_the_first_heartbeat() {
    let dir = tempfile::tempdir().unwrap();
    let (web, mut inputs) = page(dir.path(), Vec::new(), Box::new(now_ms));
    let token = sign_in(&web, &mut inputs);
    web.writer.flush();
    drop(web);

    // Restarted after the owner's phone was unpaired while the bridge was
    // down: the record came back from disk.
    let (tx, _rx) = mpsc::unbounded_channel();
    let config = ConfigView { path: dir.path().join("config.json"), fields: Vec::new() };
    let again = Web::with_clock("npub1machine".into(), &[], tx, dir.path(), config, Box::new(now_ms));
    let mut me = request("GET", "/api/me", HOST);
    me.cookie = Some(token.clone());
    let state = |web: &Web| serde_json::from_slice::<Value>(&route(&me, PEER, web).body).unwrap()["state"].clone();
    // Until the engine hands over the paired set the page knows none, and
    // an empty set must not sign anyone out.
    assert_eq!(state(&again), "signed-in", "kept until the paired set is known");

    again.set_devices(&[phone("npub1someoneelse")]);
    assert_eq!(state(&again), "signed-out", "the page sees it must sign in again");
    again.writer.flush();
    let raw = std::fs::read_to_string(dir.path().join("web-sessions.json")).unwrap();
    assert!(!raw.contains(&token_key(&token)), "and the record is gone from disk");
}

#[test]
fn a_heartbeat_keeps_the_browsers_of_paired_identities() {
    let (web, mut inputs, _dir) = web();
    let token = sign_in(&web, &mut inputs);
    web.set_devices(&[phone("npub1someoneelse"), phone("npub1owner")]);
    assert!(web.still_signed_in(&token_key(&token)));
}

#[test]
fn a_browser_dropped_to_make_room_loses_its_streams() {
    let (web, mut inputs, _dir) = web();
    let token = sign_in(&web, &mut inputs);
    let grant = web.stream_grant(&stream_head(&format!("https://{HOST}"), Some(&token))).expect("let through");
    let (_, lane, _) = web.open_stream(&grant).unwrap();
    for i in 0..MAX_SESSIONS {
        let peer = IpAddr::V4(std::net::Ipv4Addr::new(10, 2, (i / 250) as u8, (i % 250) as u8 + 1));
        let (_, code) = web.start_sign_in(peer, "", TestKey::new(3).public).unwrap();
        web.signed_in(&code, "npub1owner");
    }
    assert!(lane.is_closed(), "the oldest browser went, and its stream with it");
}

#[test]
fn unpairing_its_identity_ends_a_browser() {
    let (web, mut inputs, _dir) = web();
    let token = sign_in(&web, &mut inputs);
    web.end_by("npub1someoneelse");
    assert!(web.still_signed_in(&token_key(&token)));
    web.end_by("npub1owner");
    assert!(!web.still_signed_in(&token_key(&token)));
}

#[test]
fn the_devices_request_shows_paired_phones_without_any_secret() {
    let (web, _, _dir) = web();
    let phone = bridge_core::PairedPhone {
        npub: "npub1phone".into(),
        pubkey_hex: "ab".repeat(32),
        label: "Pixel".into(),
        paired_at: "2026-01-02T03:04:05Z".into(),
        clients: vec![bridge_core::PhoneClient {
            key: protocol::commands::SessionKeyGrant {
                pubkey_hex: "cd".repeat(32),
                bridge_pubkey_hex: "ef".repeat(32),
                expires_at: 1_800_000_000,
                replaces: None,
                label: Some("Pixel 8a".into()),
            },
            previous: None,
            device: "3f9a1c0e7b2d4a58".into(),
            label: Some("Pixel 8a".into()),
            present_until_ms: 1_700_000_000_000,
            presumed: false,
            watch: bridge_core::WatchState::default(),
            watch_terminal: bridge_core::WatchState::default(),
        }],
    };
    web.set_devices(&[phone]);

    let (status, body, write) = web.page_request(r#"{"type":"devices"}"#, "npub1phone");
    assert_eq!(status, 200);
    assert!(write.is_none());
    let json: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["devices"][0]["npub"], "npub1phone");
    assert_eq!(json["devices"][0]["label"], "Pixel");
    assert_eq!(json["devices"][0]["clients"][0]["expiresAt"], 1_800_000_000u64);
    assert_eq!(json["devices"][0]["clients"][0]["presentUntilMs"], 1_700_000_000_000u64);
    assert!(!body.contains(&"ab".repeat(32)), "no identity key");
    assert!(!body.contains(&"cd".repeat(32)), "no session key");
    assert!(!body.contains("pubkey"));
}

#[test]
fn the_config_request_serves_every_field_with_its_value() {
    let dir = tempfile::tempdir().unwrap();
    let fields = vec![serde_json::json!({ "key": "machineName", "value": "desktop", "editable": true, "overridden": false })];
    let (web, _) = page(dir.path(), fields, Box::new(now_ms));
    let (status, body, _) = web.page_request(r#"{"type":"config"}"#, "npub1owner");
    assert_eq!(status, 200);
    let json: Value = serde_json::from_str(&body).unwrap();
    assert!(json["fields"].as_array().unwrap().iter().any(|f| f["key"] == "machineName" && f["value"] == "desktop"));
}

#[test]
fn a_config_set_outside_the_safe_set_is_refused_and_leaves_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let before = r#"{"machineName":"desktop","workspaceRoots":["/srv/w"],"keepMe":42}"#;
    std::fs::write(&path, before).unwrap();
    let (web, _) = page(dir.path(), Vec::new(), Box::new(now_ms));
    let (status, body, write) = web.page_request(r#"{"type":"config-set","set":{"nodePath":"/evil"}}"#, "npub1owner");
    assert_eq!(status, 400);
    assert!(write.is_none());
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["key"], "nodePath");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before, "the file is untouched");
}

#[test]
fn an_endpoint_the_bridge_has_no_listener_for_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.json"), "{}").unwrap();
    let (web, _) = page(dir.path(), Vec::new(), Box::new(now_ms));
    let (status, _, write) = web.page_request(r#"{"type":"config-set","set":{"direct.endpoints":["ws://abc.onion:7448"]}}"#, "npub1owner");
    assert_eq!(status, 400, "the bridge would refuse to start from it");
    assert!(write.is_none());
}

#[test]
fn a_config_set_writes_the_file_keeping_every_other_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    std::fs::write(&path, r#"{"machineName":"desktop","direct":{"listen":"0.0.0.0:7447"},"keepMe":{"x":1}}"#).unwrap();
    // The bridge runs the direct listener, so a wss:// endpoint is one it can serve.
    let listening = serde_json::json!({ "key": "direct.listen", "value": "0.0.0.0:7447", "editable": false, "overridden": false });
    let (web, _) = page(dir.path(), vec![listening], Box::new(now_ms));
    let request = serde_json::json!({
        "type": "config-set",
        "set": { "machineName": "laptop", "relays": ["wss://relay.example"], "direct.endpoints": ["wss://192.168.1.9:7447"] },
    });
    let (status, body, write) = web.page_request(&request.to_string(), "npub1owner");
    assert_eq!(status, 200);
    let json: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["restartNeeded"], true);
    // The stream makes the write on the blocking pool; here, in place.
    let write = write.expect("a write to do");
    crate::config::write_web_settings(&write.path, &write.changes).unwrap();

    let written: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(written["machineName"], "laptop");
    assert_eq!(written["relays"][0], "wss://relay.example");
    assert_eq!(written["direct"]["endpoints"][0], "wss://192.168.1.9:7447");
    assert_eq!(written["direct"]["listen"], "0.0.0.0:7447", "another key in the same object is kept");
    assert_eq!(written["keepMe"]["x"], 1, "an unknown key is kept");
}

#[test]
fn a_config_set_with_a_bad_value_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.json"), "{}").unwrap();
    let (web, _) = page(dir.path(), Vec::new(), Box::new(now_ms));
    for (key, value) in [
        ("machineName", serde_json::json!("")),
        ("relays", serde_json::json!(["ws://192.168.1.9:7447"])),
        ("direct.endpoints", serde_json::json!(["https://x"])),
        ("transcriptKeepLast", serde_json::json!(-1)),
    ] {
        let request = serde_json::json!({ "type": "config-set", "set": { key: value } });
        assert_eq!(web.page_request(&request.to_string(), "npub1owner").0, 400, "{key}");
    }
}

/// What a plain-HTTP request with `head` is answered on the TLS port.
async fn redirected(web: &Web, head: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut browser, server) = tokio::io::duplex(4096);
    browser.write_all(head.as_bytes()).await.unwrap();
    redirect_to_https(server, web).await;
    let mut reply = String::new();
    browser.read_to_string(&mut reply).await.unwrap();
    reply
}

#[tokio::test(flavor = "current_thread")]
async fn plain_http_is_redirected_to_the_same_page_over_https_with_crlf_lines() {
    let (web, _, _dir) = web();
    let reply = redirected(&web, &format!("GET /app.js?x=1 HTTP/1.1\r\nHost: {HOST}\r\n\r\n")).await;
    // Every line ends in CRLF (RFC 9112): a bare LF is only tolerated, and a
    // strict client or proxy reads the head as one line.
    assert!(!reply.replace("\r\n", "").contains('\n'), "{reply:?}");
    assert!(reply.starts_with("HTTP/1.1 301 Moved Permanently\r\n"), "{reply:?}");
    assert!(reply.contains(&format!("\r\nLocation: https://{HOST}/app.js?x=1\r\n")), "{reply:?}");
    assert!(reply.ends_with("\r\n\r\n"), "{reply:?}");

    let elsewhere = redirected(&web, &format!("GET //evil.example/ HTTP/1.1\r\nHost: {HOST}\r\n\r\n")).await;
    assert!(elsewhere.contains(&format!("\r\nLocation: https://{HOST}/\r\n")), "no open redirect: {elsewhere:?}");

    for host in ["evil.example", "[::1]@evil.example"] {
        let refused = redirected(&web, &format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n")).await;
        assert!(refused.starts_with("HTTP/1.1 400 Bad Request\r\n") && !refused.contains("Location"), "{host}: {refused:?}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_request_past_the_page_limit_is_answered_service_unavailable() {
    use tokio::io::AsyncReadExt;
    let (web, _, _dir) = web();
    web.serving.set(MAX_PAGE_REQUESTS);
    let (mut browser, server) = tokio::io::duplex(4096);
    let head = format!("GET / HTTP/1.1\r\nHost: {HOST}\r\n\r\n");
    serve(head.as_bytes(), server, PEER, &web).await;
    let mut reply = String::new();
    browser.read_to_string(&mut reply).await.unwrap();
    assert!(reply.starts_with("HTTP/1.1 503 Service Unavailable\r\n"), "{reply:?}");
    assert!(reply.ends_with(r#"{"error":"Service Unavailable"}"#), "{reply:?}");
    assert_eq!(web.serving.get(), MAX_PAGE_REQUESTS, "a turned-away request takes no slot");
}
