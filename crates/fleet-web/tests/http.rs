use std::fs;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::{engine::general_purpose::STANDARD, Engine};
use fleet_store::{private::PrivateDir, SendMessage, Store, StoreSettings};
use fleet_types::{AuditData, AuditKind, GateProof, HoldFeed, MessageKind, Verdict};
use fleet_web::{Listener, KEY_FILE};
use hyper::header::AUTHORIZATION;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn bearer(proof: &str) -> String {
    format!("{}: Bearer {proof}\r\n", AUTHORIZATION.as_str())
}

async fn request(address: SocketAddr, method: &str, path: &str, headers: &str) -> String {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(format!("{method} {path} HTTP/1.1\r\n{headers}\r\n").as_bytes())
        .await
        .unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).await.unwrap();
    String::from_utf8(bytes).unwrap()
}

fn body(response: &str, status: u16) -> &str {
    assert!(
        response.starts_with(&format!("HTTP/1.1 {status} ")),
        "{response}"
    );
    response.split_once("\r\n\r\n").unwrap().1
}

#[tokio::test]
async fn listener_guards_documents_and_assets() {
    let home = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let local = "127.0.0.1:0".parse().unwrap();
    let listener = Listener::bind(home.path(), local).await.unwrap();
    let address = listener.address();
    let key_path = home.path().join(KEY_FILE);
    assert_eq!(
        fs::metadata(&key_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let key = fs::read_to_string(&key_path).unwrap();
    assert_eq!(key.trim().len(), 64);
    let extra = Listener::bind(home.path(), local).await.unwrap();
    assert_eq!(fs::read_to_string(&key_path).unwrap(), key);
    drop(extra);
    let server = tokio::spawn(listener.serve());
    let host = format!("Host: {address}\r\n");
    let auth = bearer(key.trim());
    let good = format!("{host}{auth}");
    for path in [
        "/",
        "/api/dashboard",
        "/assets/fleet.css",
        "/morning-report",
    ] {
        let response = request(address, "GET", path, &host).await;
        body(&response, 401);
        assert!(response.contains("www-authenticate: Basic realm=\"Fleet\""));
    }
    for invalid in [
        format!("Host: other.invalid:{}\r\n{auth}", address.port()),
        format!("Host: 127.0.0.1:0\r\n{auth}"),
        format!("{host}{host}{auth}"),
        auth.clone(),
    ] {
        body(&request(address, "GET", "/", &invalid).await, 403);
    }
    body(
        &request(address, "GET", "/", &format!("{good}{auth}")).await,
        401,
    );
    body(
        &request(
            address,
            "GET",
            "/",
            &format!("{host}{}", bearer("incorrect")),
        )
        .await,
        401,
    );
    for method in [
        "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "TRACE", "CUSTOM",
    ] {
        let response = request(address, method, "/api/dashboard", &good).await;
        body(&response, 405);
        assert!(response.contains("allow: GET, HEAD"));
    }
    body(
        &request(address, "CONNECT", "127.0.0.1:443", &good).await,
        405,
    );
    let basic = STANDARD.encode(format!("fleet:{}", key.trim()));
    let browser = format!(
        "Host: localhost:{}\r\nAuthorization: Basic {basic}\r\n",
        address.port()
    );
    let dashboard = request(address, "GET", "/", &browser).await;
    assert!(body(&dashboard, 200).contains("OxidePM Fleet"));
    assert_eq!(
        body(&request(address, "HEAD", "/", &browser).await, 200),
        ""
    );
    assert_eq!(
        body(
            &request(address, "HEAD", "/api/dashboard", &browser).await,
            200
        ),
        ""
    );
    let css = request(address, "GET", "/assets/fleet.css", &browser).await;
    assert!(css.contains("content-type: text/css"));
    assert!(body(&css, 200).contains("color-scheme"));
    assert!(css.contains("content-security-policy: default-src 'none'; style-src 'self'"));
    assert!(css.contains("cache-control: no-store"));
    assert!(css.contains("x-content-type-options: nosniff"));
    assert!(!dashboard.contains(key.trim()));
    body(&request(address, "GET", "/?sample=value", &good).await, 400);
    body(
        &request(address, "GET", "/morning-report", &good).await,
        404,
    );
    body(&request(address, "GET", "/missing", &good).await, 404);
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}

#[tokio::test]
async fn listener_refuses_an_unsafe_key_file() {
    let home = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let key = home.path().join(KEY_FILE);
    fs::write(&key, "a".repeat(64)).unwrap();
    fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
    let result = Listener::bind(home.path(), "127.0.0.1:0".parse().unwrap()).await;
    assert!(matches!(result, Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied));
    assert_eq!(
        fs::metadata(key).unwrap().permissions().mode() & 0o777,
        0o644
    );
}

#[tokio::test]
async fn html_and_json_render_recorded_data_without_writing_the_store() {
    let home = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    seed(home.path(), now);
    let root = PrivateDir::open(home.path()).unwrap();
    root.replace("web-recorded.json", &serde_json::to_vec(&json!({
        "questions": [{"id":"confirm-plan", "text":"<sample>\"&", "asked_at":now}],
        "hosts": [{"name":"workstation","observed_at":now}, {"name":"stale-host","observed_at":1},
                  {"name":"unknown-host","observed_at":null}],
    })).unwrap()).unwrap();
    root.replace("web-train.json", br#"{
        "free_slots": 2,
        "queue": [{"lane":"publish","areas":["cli"],"state":"applying"}],
        "batches": [{"members":[{"lane":"release","revision":"rev-a"}],"state":"passed","evidence":"all-pass"}],
        "proposal_id": null
    }"#).unwrap();
    root.replace("morning-report.txt", b"Morning <sample> & notes")
        .unwrap();
    let database = home.path().join("fleet.sqlite3");
    let before = fs::read(&database).unwrap();

    let listener = Listener::bind(home.path(), "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let address = listener.address();
    let key = fs::read_to_string(home.path().join(KEY_FILE)).unwrap();
    let headers = format!(
        "Host: {address}\r\nAuthorization: Bearer {}\r\n",
        key.trim()
    );
    let server = tokio::spawn(listener.serve());
    let response = request(address, "GET", "/", &headers).await;
    let html = body(&response, 200);
    for visible in [
        "Selected agent",
        "builder",
        "quota limit &lt;sample&gt;",
        "all-pass",
        "release",
        "n***@d***.com",
        "operator",
        "confirm-plan",
        "&lt;sample&gt;&quot;&amp;",
        "stale-host",
        "unknown-host",
        "Open recorded report",
    ] {
        assert!(html.contains(visible), "missing {visible}");
    }
    assert!(!html.contains("<sample>"));
    assert!(!html.contains("<script"));
    let response = request(address, "GET", "/api/dashboard", &headers).await;
    assert!(response.contains("content-type: application/json"));
    let data: Value = serde_json::from_str(body(&response, 200)).unwrap();
    assert_eq!(data["version"], 1);
    assert_eq!(data["routing"][0]["chosen"], "builder");
    assert_eq!(data["gates"][0]["verdict"], "merge");
    assert_eq!(
        data["train"]["area_locks"][0],
        json!({"area":"cli","lane":"publish"})
    );
    assert_eq!(
        data["train"]["proposals"][0]["proposal"]["project"],
        "sample-project"
    );
    assert_eq!(data["presence"][0]["meters"]["5h"]["used_pct"], 43.0);
    assert_eq!(data["threads"][0]["second"], "operator");
    assert_eq!(data["questions"][0]["text"], "<sample>\"&");
    for (i, status) in ["fresh", "stale", "unknown"].into_iter().enumerate() {
        assert_eq!(data["hosts"][i]["status"], status);
    }
    let response = request(address, "GET", "/morning-report", &headers).await;
    assert!(body(&response, 200).contains("Morning &lt;sample&gt; &amp; notes"));
    assert_eq!(fs::read(&database).unwrap(), before);

    root.replace("web-recorded.json", b"malformed sample")
        .unwrap();
    let response = request(address, "GET", "/api/dashboard", &headers).await;
    body(&response, 503);
    assert!(!response.contains("malformed sample"));
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}

fn seed(root: &Path, now: u64) {
    let mut store = Store::open(root, StoreSettings::default()).unwrap();
    store
        .append_audit(
            now,
            "fleet".parse().unwrap(),
            AuditKind::RouterDecision,
            "sample-project".parse().unwrap(),
            AuditData::Route {
                chosen: Some("builder".parse().unwrap()),
                candidates: 2,
                eligible: 1,
            },
        )
        .unwrap();
    store.sync_holds(HoldFeed::Guard, vec![serde_json::from_value(json!({
        "target":{"value":"build","untrusted":true},"project":"sample-project","account":null,
        "reason":{"value":"quota limit <sample>","untrusted":true},"until":now+600,"source":"guard","set_at":now,
    })).unwrap()], now).unwrap();
    let gate = store
        .assess_gate(
            serde_json::from_value(json!({
                "key":{"project":"sample-project","lane":"release","revision":"rev-a"},
                "author":"builder","tier":"low","required":"gates","sample_every":10,
            }))
            .unwrap(),
            now,
        )
        .unwrap();
    store
        .record_gate_verdict(
            &gate.assessment.key,
            GateProof {
                evidence: "all-pass".parse().unwrap(),
                checkers: Vec::new(),
                checks_passed: true,
                verdict: Verdict::Merge,
            },
            now,
        )
        .unwrap();
    store
        .record_merge_proposal(
            &serde_json::from_value(json!({
                "project":"sample-project","integration_ref":"refs/heads/main","base":"base",
                "batch_evidence":"all-pass","steps":[{
                    "member":{"lane":"release","revision":"rev-a"},"branch":"refs/heads/release",
                    "review_ref":"refs/heads/review-release","gate_evidence":"all-pass",
                }],
            }))
            .unwrap(),
        )
        .unwrap();
    store
        .sync_sessions(
            vec![serde_json::from_value(json!({
                "host":"workstation","lane":"release","participant":"builder","state":"busy",
                "state_since":now,"beat_at":now,"fresh_until":now+600,"workflow":"compile",
                "workflow_started_at":now,"model":"worker","account_label":"n***@d***.com",
                "identity":"match","identity_checked_at":now,"process":null,
                "meter_5h":{"used_pct":43.0,"observed_at":now,"expires_at":now+600,"stale":false},
                "meter_7d":null,
            }))
            .unwrap()],
            now,
        )
        .unwrap();
    store
        .send(
            SendMessage {
                from: "builder".parse().unwrap(),
                to: "operator".parse::<fleet_types::LaneId>().unwrap(),
                kind: MessageKind::Notice,
                body: fleet_types::Text::new("Update available").unwrap(),
                thread: None,
                ttl_secs: None,
            },
            now,
        )
        .unwrap();
}

#[tokio::test]
async fn thread_view_serves_an_escaped_snapshot_and_the_same_json_events() {
    let home = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let mut store = Store::open(home.path(), StoreSettings::default()).unwrap();
    let recipient: fleet_types::LaneId = "operator".parse().unwrap();
    let thread = fleet_types::MessageId::new([0x22; 16]);
    let id = store
        .send(
            SendMessage {
                from: "builder".parse().unwrap(),
                to: recipient.clone(),
                kind: MessageKind::Notice,
                body: fleet_types::Text::from_terminal_input("Ready <sample> & notes\u{1b}[0m")
                    .unwrap(),
                thread: Some(thread),
                ttl_secs: None,
            },
            1000,
        )
        .unwrap();
    store
        .append_audit(
            1005,
            "fleet".parse().unwrap(),
            AuditKind::Recorded,
            "operator".parse().unwrap(),
            AuditData::None,
        )
        .unwrap();
    store.ack(id, &recipient, 1010).unwrap();
    drop(store);

    let listener = Listener::bind(home.path(), "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let address = listener.address();
    let key = fs::read_to_string(home.path().join(KEY_FILE)).unwrap();
    let headers = format!("Host: {address}\r\n{}", bearer(key.trim()));
    let server = tokio::spawn(listener.serve());

    let response = request(address, "GET", "/", &headers).await;
    assert!(body(&response, 200).contains(&format!("href=\"/threads/{thread}\"")));
    let response = request(address, "GET", &format!("/threads/{thread}"), &headers).await;
    let html = body(&response, 200);
    assert!(!html.as_bytes().contains(&0x1b));
    let content = html
        .split_once("<pre>")
        .unwrap()
        .1
        .split_once("</pre>")
        .unwrap()
        .0;
    assert_eq!(
        content
            .replace(&thread.to_string(), "THREAD")
            .replace(&id.to_string(), "MESSAGE"),
        include_str!("fixtures/thread.html"),
    );
    let api = format!("/api/threads/{thread}");
    let response = request(address, "GET", &api, &headers).await;
    let view: Value = serde_json::from_str(body(&response, 200)).unwrap();
    assert_eq!(
        view["entries"][0]["body"]["value"],
        "Ready <sample> & notes"
    );
    assert_eq!(view["entries"][0]["untrusted"], true);
    assert_eq!(view["entries"][1]["kind"], "lane_event");
    assert_eq!(view["entries"][2]["kind"], "acknowledgment");
    assert_eq!(
        body(&request(address, "HEAD", &api, &headers).await, 200),
        ""
    );
    body(&request(address, "POST", &api, &headers).await, 405);
    body(
        &request(address, "GET", &api, &format!("Host: {address}\r\n")).await,
        401,
    );
    body(
        &request(
            address,
            "GET",
            "/threads/00000000000000000000000000000000",
            &headers,
        )
        .await,
        404,
    );
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}
