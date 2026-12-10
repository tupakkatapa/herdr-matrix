mod server;

use herdr_matrix::Error;
use herdr_matrix::matrix::{
    Api as _, As, Http, Matrix as _, SyncJob, SyncThreads, Syncs as _, post_json,
};
use serde_json::json;
use server::Server;
use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const T: Duration = Duration::from_secs(30);

fn server(file: Arc<Mutex<Vec<u8>>>) -> Server {
    Server::new(move |path| {
        if path.contains("/media/download/") {
            (200, "image/png".into(), file.lock().expect("lock").clone())
        } else if path.starts_with("/_matrix/media/v3/upload") {
            (
                200,
                "application/json".into(),
                br#"{"content_uri": "mxc://s/u"}"#.to_vec(),
            )
        } else {
            (200, "application/json".into(), br#"{"ok": true}"#.to_vec())
        }
    })
}

#[test]
fn client_api() {
    let server = server(Arc::default());
    let mut matrix = Http::new(&format!("{}/", server.url), "tok");
    let body = json!({"a": 1});
    assert_eq!(
        matrix
            .call(
                "PUT",
                "/rooms/r/send/x/1",
                Some(&body),
                &[("since", "s 1")],
                T
            )
            .expect("call"),
        json!({"ok": true})
    );
    let got = server.last();
    assert_eq!(
        (
            got.method.as_str(),
            got.path.as_str(),
            serde_json::from_slice::<serde_json::Value>(&got.body).expect("JSON")
        ),
        (
            "PUT",
            "/_matrix/client/v3/rooms/r/send/x/1?since=s+1",
            json!({"a": 1})
        )
    );
    assert_eq!(got.headers["authorization"], "Bearer tok");
    assert_ne!(matrix.next_txn(), matrix.next_txn());
    matrix.call("GET", "/sync", None, &[], T).expect("GET");
    assert_eq!(server.last().method, "GET");
}

#[test]
fn event_is_fetched_from_its_room() {
    let server = answering(200, "application/json", br#"{"event_id": "$e"}"#);
    let mut matrix = Http::new(&server.url, "tok");
    assert_eq!(
        matrix
            .event("!r:e.org", As::User("@c:e.org"), "$e/1")
            .expect("event"),
        json!({"event_id": "$e"})
    );
    let got = server.last();
    assert_eq!(
        (got.method.as_str(), got.path.as_str()),
        (
            "GET",
            "/_matrix/client/v3/rooms/%21r%3Ae.org/event/%24e%2F1?user_id=%40c%3Ae.org"
        )
    );
}

#[test]
fn event_of_another_room_is_an_error() {
    let server = answering(
        200,
        "application/json",
        br#"{"event_id": "$e", "room_id": "!other:e.org"}"#,
    );
    let mut matrix = Http::new(&server.url, "tok");
    assert!(matrix.event("!r:e.org", As::Bot, "$e").is_err());
    assert!(matrix.event("!other:e.org", As::Bot, "$e").is_ok());
}

#[test]
fn event_id_without_a_dollar_is_not_asked_for() {
    let server = answering(200, "application/json", br#"{"event_id": "$e"}"#);
    let mut matrix = Http::new(&server.url, "tok");
    for id in ["e", "../../account/whoami", ""] {
        assert!(matrix.event("!r:e.org", As::Bot, id).is_err(), "{id}");
    }
    assert!(server.requests.lock().expect("lock").is_empty());
}

#[test]
fn reaction_is_an_annotation_of_its_event() {
    let server = answering(200, "application/json", br#"{"event_id": "$r"}"#);
    let mut matrix = Http::new(&server.url, "tok");
    assert_eq!(
        matrix
            .react("!r:e.org", As::User("@c:e.org"), "7", "$e/1", "\u{1F440}")
            .expect("react"),
        "$r"
    );
    let got = server.last();
    assert_eq!(
        (
            got.method.as_str(),
            got.path.as_str(),
            serde_json::from_slice::<serde_json::Value>(&got.body).expect("JSON")
        ),
        (
            "PUT",
            "/_matrix/client/v3/rooms/%21r%3Ae.org/send/m.reaction/7?user_id=%40c%3Ae.org",
            json!({"m.relates_to": {"rel_type": "m.annotation", "event_id": "$e/1",
                                     "key": "\u{1F440}"}})
        )
    );
    matrix
        .redact("!r:e.org", As::Bot, "8", "$r/2")
        .expect("redact");
    let got = server.last();
    assert_eq!(
        (
            got.method.as_str(),
            got.path.as_str(),
            serde_json::from_slice::<serde_json::Value>(&got.body).expect("JSON")
        ),
        (
            "PUT",
            "/_matrix/client/v3/rooms/%21r%3Ae.org/redact/%24r%2F2/8",
            json!({})
        )
    );
}

#[test]
fn reaction_without_an_event_id_is_malformed() {
    let server = answering(200, "application/json", b"{}");
    let mut matrix = Http::new(&server.url, "tok");
    let err = matrix
        .react("!r:e.org", As::Bot, "1", "$e", "\u{1F440}")
        .expect_err("no id");
    assert!(matches!(err, Error::Malformed(_)), "{err:?}");
}

#[test]
fn reaction_and_redaction_need_an_event_id() {
    let server = answering(200, "application/json", br#"{"event_id": "$r"}"#);
    let mut matrix = Http::new(&server.url, "tok");
    for id in ["e", "../../account/whoami", ""] {
        assert!(
            matrix
                .react("!r:e.org", As::Bot, "1", id, "\u{1F440}")
                .is_err(),
            "{id}"
        );
        assert!(matrix.redact("!r:e.org", As::Bot, "1", id).is_err(), "{id}");
    }
    assert!(server.requests.lock().expect("lock").is_empty());
}

#[test]
fn upload() {
    let server = server(Arc::default());
    let mut matrix = Http::new(&server.url, "tok");
    assert_eq!(
        matrix
            .upload(&mut Cursor::new(b"png"), 3, "image/png")
            .expect("upload"),
        "mxc://s/u"
    );
    let got = server.last();
    assert_eq!(
        (got.method.as_str(), got.path.as_str(), got.body.as_slice()),
        ("POST", "/_matrix/media/v3/upload", &b"png"[..])
    );
    assert_eq!(got.headers["content-type"], "image/png");
    assert_eq!(got.headers["content-length"], "3");
    assert_eq!(got.headers["authorization"], "Bearer tok");
}

#[test]
fn rate_limited_upload_is_sent_again_whole() {
    let answers = Arc::new(Mutex::new(vec![
        (
            429,
            br#"{"errcode": "M_LIMIT_EXCEEDED", "retry_after_ms": 10}"#.to_vec(),
        ),
        (200, br#"{"content_uri": "mxc://s/u"}"#.to_vec()),
    ]));
    let server = Server::new(move |_| {
        let (code, body) = answers.lock().expect("lock").remove(0);
        (code, "application/json".into(), body)
    });
    let mut matrix = Http::new(&server.url, "tok");
    let data = vec![7; 300_000];
    assert_eq!(
        matrix
            .upload(&mut Cursor::new(&data), 300_000, "application/octet-stream")
            .expect("upload"),
        "mxc://s/u"
    );
    let requests = server.requests.lock().expect("lock");
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|r| r.body == data));
}

#[test]
fn upload_limit_is_the_homeservers() {
    let answers = Arc::new(Mutex::new(vec![
        br#"{"m.upload.size": 52428800}"#.to_vec(),
        b"{}".to_vec(),
    ]));
    let server = Server::new(move |_| {
        (
            200,
            "application/json".into(),
            answers.lock().expect("lock").remove(0),
        )
    });
    let mut matrix = Http::new(&server.url, "tok");
    assert_eq!(matrix.upload_limit().expect("limit"), Some(52_428_800));
    let got = server.last();
    assert_eq!(
        (got.method.as_str(), got.path.as_str()),
        ("GET", "/_matrix/client/v1/media/config")
    );
    assert_eq!(got.headers["authorization"], "Bearer tok");
    assert_eq!(matrix.upload_limit().expect("limit"), None);
}

#[test]
fn download() {
    let server = server(Arc::new(Mutex::new(b"picture".to_vec())));
    let mut matrix = Http::new(&server.url, "tok");
    let mut out = Vec::new();
    matrix
        .download("mxc://ex.org/a/b", &mut out)
        .expect("download");
    assert_eq!(out, b"picture");
    let got = server.last();
    assert_eq!(got.path, "/_matrix/client/v1/media/download/ex.org/a%2Fb");
    assert_eq!(got.headers["authorization"], "Bearer tok");
}

#[test]
fn download_has_no_size_of_its_own() {
    let file = vec![1; 26 << 20];
    let server = server(Arc::new(Mutex::new(file.clone())));
    let mut matrix = Http::new(&server.url, "tok");
    let mut out = Vec::new();
    matrix.download("mxc://s/m", &mut out).expect("download");
    assert!(out == file);
}

#[test]
fn http_error_carries_its_matrix_code() {
    let server = Server::new(|_| {
        (
            400,
            "application/json".into(),
            br#"{"errcode": "M_USER_IN_USE"}"#.to_vec(),
        )
    });
    let mut matrix = Http::new(&server.url, "tok");
    let err = matrix
        .call("POST", "/register", Some(&json!({})), &[], T)
        .expect_err("400");
    assert_eq!(err.errcode().as_deref(), Some("M_USER_IN_USE"));
    assert_eq!(err.to_string(), "the homeserver answered 400 M_USER_IN_USE");
}

#[test]
fn rate_limit_is_waited_out_once() {
    let answers = Arc::new(Mutex::new(vec![
        (
            429,
            br#"{"errcode": "M_LIMIT_EXCEEDED", "retry_after_ms": 50}"#.to_vec(),
        ),
        (200, br#"{"ok": true}"#.to_vec()),
    ]));
    let server = Server::new(move |_| {
        let (code, body) = answers.lock().expect("lock").remove(0);
        (code, "application/json".into(), body)
    });
    let mut matrix = Http::new(&server.url, "tok");
    let started = std::time::Instant::now();
    assert_eq!(
        matrix.call("GET", "/sync", None, &[], T).expect("call"),
        json!({"ok": true})
    );
    assert!(started.elapsed() >= Duration::from_millis(50));
    assert_eq!(server.requests.lock().expect("lock").len(), 2);
}

#[test]
fn call_service_that_redirects_is_not_followed() {
    let target = answering(
        200,
        "application/json",
        br#"{"url": "wss://x", "jwt": "J"}"#,
    );
    // The test server writes the type as is: a line break adds a header
    let moved = format!("application/json\r\nLocation: {}/sfu/get", target.url);
    let server = answering(302, &moved, b"{}");
    let err = post_json(&format!("{}/sfu/get", server.url), &json!({})).expect_err("a redirect");
    assert!(target.requests.lock().expect("lock").is_empty());
    assert!(err.to_string().contains("302"), "{err}");
}

#[test]
fn sync_thread_runs_one_sync_of_a_user_at_a_time_and_wakes_the_loop() {
    let server = answering(200, "application/json", br#"{"next_batch": "n1"}"#);
    let (wake, woken) = std::sync::mpsc::channel();
    let mut syncs = SyncThreads::http(&server.url, "tok", wake);
    let job = SyncJob {
        user: Some("@c:e.org".into()),
        since: Some("s0".into()),
        wait: Duration::from_secs(3),
    };
    syncs.start(job.clone());
    syncs.start(SyncJob {
        since: Some("s1".into()),
        ..job.clone()
    });
    woken.recv_timeout(T).expect("woken");
    assert!(syncs.came(Some(Duration::ZERO)) && !syncs.came(None));
    assert!(!syncs.came(Some(Duration::from_mins(1))));
    assert!(syncs.take(None).is_none());
    let (ran, synced) = syncs.take(Some("@c:e.org")).expect("it came");
    assert_eq!(ran, job);
    assert_eq!(synced.expect("a sync").next_batch, "n1");
    assert!(!syncs.came(Some(Duration::ZERO)));
    let requests = server.requests.lock().expect("lock");
    let paths: Vec<&str> = requests.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths.len(), 1, "{paths:?}");
    assert!(
        paths[0].starts_with("/_matrix/client/v3/sync?timeout=3000&since=s0&")
            && paths[0].ends_with("&user_id=%40c%3Ae.org"),
        "{paths:?}"
    );
}

fn answering(code: u16, kind: &str, body: &[u8]) -> Server {
    let (kind, body) = (kind.to_owned(), body.to_vec());
    Server::new(move |_| (code, kind.clone(), body.clone()))
}

#[test]
fn closed_port_is_a_transport_error() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("address");
    let mut matrix = Http::new(&format!("http://{port}"), "tok");
    let err = matrix
        .call("GET", "/sync", None, &[], T)
        .expect_err("refused");
    assert!(matches!(err, Error::Transport(_)), "{err:?}");
}

#[test]
fn ok_with_broken_json_is_malformed() {
    let server = answering(200, "application/json", b"{nope");
    let mut matrix = Http::new(&server.url, "tok");
    let err = matrix
        .call("GET", "/sync", None, &[], T)
        .expect_err("broken");
    assert!(matches!(err, Error::Malformed(_)), "{err:?}");
}

#[test]
fn server_error_page_has_no_errcode() {
    let server = answering(502, "text/html", b"<html>Bad Gateway</html>");
    let mut matrix = Http::new(&server.url, "tok");
    let err = matrix.call("GET", "/sync", None, &[], T).expect_err("502");
    assert!(matches!(err, Error::Http { status: 502, .. }), "{err:?}");
    assert_eq!(err.errcode(), None);
    assert_eq!(err.to_string(), "the homeserver answered 502 Bad Gateway");
}

#[test]
fn revoked_token_says_what_to_check() {
    let server = answering(
        401,
        "application/json",
        br#"{"errcode": "M_UNKNOWN_TOKEN"}"#,
    );
    let mut matrix = Http::new(&server.url, "tok");
    let err = matrix.call("GET", "/sync", None, &[], T).expect_err("401");
    assert_eq!(
        err.to_string(),
        "the homeserver answered 401 M_UNKNOWN_TOKEN"
    );
    assert!(err.hint().expect("a hint").contains("HERDR_MATRIX_TOKEN"));
}

#[test]
fn upload_without_a_uri_is_malformed() {
    let server = answering(200, "application/json", b"{}");
    let mut matrix = Http::new(&server.url, "tok");
    let err = matrix
        .upload(&mut Cursor::new(b"png"), 3, "image/png")
        .expect_err("no uri");
    assert!(matches!(err, Error::Malformed(_)), "{err:?}");
}

#[test]
fn missing_download_is_an_http_error() {
    let server = answering(404, "application/json", br#"{"errcode": "M_NOT_FOUND"}"#);
    let mut matrix = Http::new(&server.url, "tok");
    let err = matrix
        .download("mxc://s/m", &mut Vec::new())
        .expect_err("404");
    assert!(matches!(err, Error::Http { status: 404, .. }), "{err:?}");
}

#[test]
fn odd_mxc_paths_are_quoted() {
    let server = server(Arc::new(Mutex::new(b"x".to_vec())));
    let mut matrix = Http::new(&server.url, "tok");
    matrix
        .download("mxc://ex.org:8448/id", &mut Vec::new())
        .expect("download");
    assert_eq!(
        server.last().path,
        "/_matrix/client/v1/media/download/ex.org%3A8448/id"
    );
    matrix.download("bare", &mut Vec::new()).expect("download");
    assert_eq!(
        server.last().path,
        "/_matrix/client/v1/media/download/bare/"
    );
}

#[test]
fn slow_server_times_out() {
    let server = Server::slow(Duration::from_secs(2), |_| {
        (200, "application/json".into(), b"{}".to_vec())
    });
    let mut matrix = Http::new(&server.url, "tok");
    let started = std::time::Instant::now();
    let err = matrix
        .call("GET", "/sync", None, &[], Duration::from_millis(200))
        .expect_err("timed out");
    assert!(matches!(err, Error::Transport(_)), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn sync_after_the_first_asks_for_a_long_timeline() {
    let server = answering(200, "application/json", br#"{"next_batch": "n"}"#);
    let mut matrix = Http::new(&server.url, "tok");
    matrix
        .sync(Some("s"), As::Bot, Duration::ZERO)
        .expect("sync");
    assert_eq!(
        server.last().path,
        "/_matrix/client/v3/sync?timeout=0&since=s\
         &filter=%7B%22room%22%3A+%7B%22timeline%22%3A+%7B%22limit%22%3A+50%7D%7D%7D"
    );
}

#[test]
fn messages_are_read_back_to_a_token() {
    let server = answering(
        200,
        "application/json",
        br#"{"chunk": [{"event_id": "$b"}, {"event_id": "$a"}], "end": "e"}"#,
    );
    let mut matrix = Http::new(&server.url, "tok");
    assert_eq!(
        matrix
            .messages("!r:e.org", As::User("@c:e.org"), Some("p"), Some("s"))
            .expect("messages"),
        (
            vec![json!({"event_id": "$b"}), json!({"event_id": "$a"})],
            Some("e".to_owned())
        )
    );
    assert_eq!(
        server.last().path,
        "/_matrix/client/v3/rooms/%21r%3Ae.org/messages\
         ?dir=b&from=p&to=s&limit=100&user_id=%40c%3Ae.org"
    );
}

#[test]
fn messages_at_the_end_have_no_token() {
    let server = answering(200, "application/json", br#"{"chunk": []}"#);
    let mut matrix = Http::new(&server.url, "tok");
    assert_eq!(
        matrix
            .messages("!r:e.org", As::Bot, Some("p"), Some("s"))
            .expect("messages"),
        (Vec::new(), None)
    );
}
