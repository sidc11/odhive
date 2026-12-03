//! Mail API tests: the inbox of a project's mail catcher over REST (list,
//! search, pages, one message, raw and attachment downloads, delete, clear)
//! and its events on the WebSocket, with mail sent over real SMTP.

use std::time::Duration;

use axum::body::to_bytes;
use axum::http::{Method, StatusCode, header};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

mod common;
use common::{Api, Env};

const WAIT: Duration = Duration::from_secs(30);

/// Turns the catcher of `shop` on (or off) in `odhive.toml` and returns the
/// port `odoo.conf` would get (`None` when off).
async fn set_catch(api: &Api, env: &Env, on: bool) -> Option<u16> {
    let dir = env.project_dir("shop");
    let mut p = odhive_core::project::ProjectConfig::load(&dir).expect("load");
    p.mail.catch = on;
    p.save(&dir).expect("save");
    let (status, body) = api
        .post(
            "/api/v1/projects/shop/options/preview",
            Some(json!({ "options": {} })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["text"]
        .as_str()
        .expect("text")
        .lines()
        .find_map(|l| l.strip_prefix("smtp_port = "))
        .map(|p| p.parse().expect("port"))
}

/// Sends `data` (without the closing dot) to the catcher on `port`.
async fn send_mail(port: u16, rcpt: &[&str], data: &str) {
    let stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect");
    let (rd, mut wr) = stream.into_split();
    let mut rd = BufReader::new(rd);
    let mut line = String::new();
    rd.read_line(&mut line).await.expect("greeting");
    let mut cmds = vec![
        "HELO odoo\r\n".to_owned(),
        "MAIL FROM:<odoo@shop.test>\r\n".to_owned(),
    ];
    cmds.extend(rcpt.iter().map(|r| format!("RCPT TO:<{r}>\r\n")));
    cmds.push("DATA\r\n".to_owned());
    cmds.push(format!("{data}\r\n.\r\n"));
    cmds.push("QUIT\r\n".to_owned());
    for cmd in cmds {
        wr.write_all(cmd.as_bytes()).await.expect("write");
        line.clear();
        rd.read_line(&mut line).await.expect("reply");
        assert!(
            line.starts_with('2') || line.starts_with('3'),
            "{cmd:?} → {line}"
        );
    }
}

fn plain(subject: &str, to: &str) -> String {
    format!(
        "From: My Company <noreply@shop.test>\r\nTo: {to}\r\nSubject: {subject}\r\n\
         Date: Fri, 4 Dec 2026 10:00:00 +0000\r\n\r\nHello {to}"
    )
}

const WITH_ATTACHMENT: &str = "From: noreply@shop.test\r\nTo: admin@shop.test\r\n\
Subject: Invoice INV/2026/0001\r\nMIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b1\"\r\n\r\n\
--b1\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
<p>Your <b>invoice</b></p><script>alert(1)</script>\r\n\
--b1\r\nContent-Type: application/pdf; name=\"../../Rechnung \u{e9}.pdf\"\r\n\
Content-Disposition: attachment; filename=\"../../Rechnung \u{e9}.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--b1--";

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

/// The next text message on `ws`.
async fn next(ws: &mut Ws) -> Value {
    loop {
        let msg = tokio::time::timeout(WAIT, ws.next())
            .await
            .expect("timed out")
            .expect("open")
            .expect("frame");
        if let Message::Text(t) = msg {
            return serde_json::from_str(&t).expect("json");
        }
    }
}

async fn bytes(api: &Api, path: &str) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let resp = api.respond(Method::GET, path, None).await;
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = to_bytes(resp.into_body(), usize::MAX).await.expect("body");
    (status, headers, body.to_vec())
}

/// Polls the inbox until it holds `n` messages.
async fn wait_for(api: &Api, n: usize) -> Value {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let (status, body) = api.get("/api/v1/projects/shop/mail").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        if body["total"] == n {
            return body;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "inbox never held {n}: {body}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn the_inbox_lists_searches_shows_downloads_and_deletes_caught_mail() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;

    // Never caught anything: an empty inbox, the catcher off.
    let (status, body) = api.get("/api/v1/projects/shop/mail").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "mails": [], "matched": 0, "total": 0, "total_bytes": 0, "catching": false })
    );
    let (status, body) = api.get("/api/v1/projects/nope/mail").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    let port = set_catch(&api, &env, true).await.expect("port");
    send_mail(
        port,
        &["admin@shop.test"],
        &plain("Password reset", "admin@shop.test"),
    )
    .await;
    send_mail(
        port,
        &["demo@shop.test", "hidden@bcc.test"],
        &plain("Welcome", "demo@shop.test"),
    )
    .await;
    send_mail(port, &["admin@shop.test"], WITH_ATTACHMENT).await;

    let list = wait_for(&api, 3).await;
    assert_eq!(list["catching"], true);
    assert_eq!(list["port"], port);
    let mails = list["mails"].as_array().expect("mails");
    let subjects: Vec<&str> = mails
        .iter()
        .map(|m| m["subject"].as_str().unwrap())
        .collect();
    assert_eq!(
        subjects,
        ["Invoice INV/2026/0001", "Welcome", "Password reset"]
    );
    assert_eq!(mails[1]["from"][0]["name"], "My Company");
    assert_eq!(
        mails[1]["envelope_to"],
        json!(["demo@shop.test", "hidden@bcc.test"])
    );
    assert_eq!(mails[0]["attachments"], 1);

    // Search: subject, sender name, Bcc recipient; case ignored.
    for (q, want) in [
        ("PASSWORD", vec!["Password reset"]),
        ("my company", vec!["Welcome", "Password reset"]),
        ("bcc.test", vec!["Welcome"]),
        ("admin@", vec!["Invoice INV/2026/0001", "Password reset"]),
        ("nothing like it", vec![]),
    ] {
        let (_, body) = api
            .get(&format!(
                "/api/v1/projects/shop/mail?q={}",
                q.replace(' ', "%20")
            ))
            .await;
        let got: Vec<&str> = body["mails"]
            .as_array()
            .expect("mails")
            .iter()
            .map(|m| m["subject"].as_str().unwrap())
            .collect();
        assert_eq!(got, want, "{q}");
        assert_eq!(body["matched"], want.len());
        assert_eq!(body["total"], 3);
    }
    // Pages.
    let (_, page) = api.get("/api/v1/projects/shop/mail?offset=1&limit=1").await;
    assert_eq!(page["mails"][0]["subject"], "Welcome");
    assert_eq!(page["matched"], 3);
    for bad in ["limit=0", "limit=501", "offset=-1", "other=1"] {
        let (status, body) = api.get(&format!("/api/v1/projects/shop/mail?{bad}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }
    let long = "x".repeat(201);
    let (status, _) = api
        .get(&format!("/api/v1/projects/shop/mail?q={long}"))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // One message: bodies as text, the attachment listed.
    let id = mails[0]["id"].as_str().expect("id").to_owned();
    let (status, msg) = api.get(&format!("/api/v1/projects/shop/mail/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{msg}");
    assert_eq!(msg["id"], id.as_str());
    assert!(
        msg["html"]
            .as_str()
            .unwrap()
            .contains("<script>alert(1)</script>")
    );
    assert!(msg["text"].as_str().unwrap().contains("invoice"));
    assert_eq!(msg["attachment_list"][0]["size"], 9);
    assert_eq!(msg["attachment_list"][0]["content_type"], "application/pdf");

    // Raw download: the stored bytes, envelope in front.
    let (status, headers, raw) = bytes(&api, &format!("/api/v1/projects/shop/mail/{id}/raw")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "message/rfc822");
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        format!("attachment; filename=\"{id}.eml\"; filename*=UTF-8''{id}.eml").as_str()
    );
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert!(raw.starts_with(b"Return-Path: <odoo@shop.test>\r\nDelivered-To: admin@shop.test\r\n"));
    assert_eq!(raw.len() as u64, msg["size"].as_u64().unwrap());

    // Attachment: decoded, always a download, a name that is no path.
    let (status, headers, pdf) = bytes(
        &api,
        &format!("/api/v1/projects/shop/mail/{id}/attachments/0"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pdf, b"%PDF-1.4\n");
    assert_eq!(headers[header::CONTENT_TYPE], "application/octet-stream");
    let disposition = headers[header::CONTENT_DISPOSITION].to_str().unwrap();
    assert!(
        disposition.starts_with("attachment; filename=\""),
        "{disposition}"
    );
    assert!(!disposition.contains('/'), "{disposition}");
    assert!(
        disposition.contains("Rechnung%20%C3%A9.pdf"),
        "{disposition}"
    );
    let (status, body) = api
        .get(&format!("/api/v1/projects/shop/mail/{id}/attachments/1"))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "attachment_not_found");

    // Ids that are not ids never reach the folder.
    for bad in ["..%2F..%2Fodhive.toml", "01-0", "1-0.eml", "abc", "1-"] {
        for path in [
            format!("/api/v1/projects/shop/mail/{bad}"),
            format!("/api/v1/projects/shop/mail/{bad}/raw"),
            format!("/api/v1/projects/shop/mail/{bad}/attachments/0"),
        ] {
            let (status, body) = api.get(&path).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
        }
        let (status, _) = api
            .delete(&format!("/api/v1/projects/shop/mail/{bad}"))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (status, body) = api.get("/api/v1/projects/shop/mail/1-0").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "mail_not_found");

    // Delete one; a second delete finds nothing.
    let path = format!("/api/v1/projects/shop/mail/{id}");
    let resp = api.respond(Method::DELETE, &path, None).await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let (status, _) = api.delete(&path).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(
        !env.project_dir("shop")
            .join("mail")
            .join(format!("{id}.eml"))
            .exists()
    );

    // Catcher off: the inbox is still there.
    assert_eq!(set_catch(&api, &env, false).await, None);
    let list = wait_for(&api, 2).await;
    assert_eq!(list["catching"], false);
    assert!(list.get("port").is_none(), "{list}");

    // Clear.
    let (status, body) = api.delete("/api/v1/projects/shop/mail").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "deleted": 2 }));
    wait_for(&api, 0).await;
}

#[tokio::test]
async fn new_mail_deletes_and_clears_reach_mail_subscribers() {
    let env = Env::new();
    let (api, port) = env.serve_with(Default::default(), Default::default()).await;
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    let smtp = set_catch(&api, &env, true).await.expect("port");

    let mut req = format!("ws://127.0.0.1:{port}/api/v1/ws")
        .into_client_request()
        .expect("request");
    req.headers_mut()
        .insert(header::COOKIE, api.cookie.parse().expect("cookie"));
    req.headers_mut().insert(
        header::ORIGIN,
        format!("http://localhost:{port}").parse().expect("origin"),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.expect("ws");
    assert_eq!(next(&mut ws).await["type"], "hello");
    ws.send(Message::text(json!({ "op": "subscribe_mail" }).to_string()))
        .await
        .expect("send");
    assert_eq!(next(&mut ws).await["type"], "mail_subscribed");

    send_mail(
        smtp,
        &["admin@shop.test"],
        &plain("Password reset", "admin@shop.test"),
    )
    .await;
    let msg = next(&mut ws).await;
    assert_eq!(msg["type"], "mail_events", "{msg}");
    let caught = &msg["events"][0];
    assert_eq!(caught["kind"], "caught");
    assert_eq!(caught["project"], "shop");
    assert_eq!(caught["mail"]["subject"], "Password reset");
    let id = caught["mail"]["id"].as_str().expect("id").to_owned();

    let (status, _) = api
        .delete(&format!("/api/v1/projects/shop/mail/{id}"))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let msg = next(&mut ws).await;
    assert_eq!(
        msg["events"],
        json!([{ "kind": "deleted", "project": "shop", "id": id }])
    );

    let (status, _) = api.delete("/api/v1/projects/shop/mail").await;
    assert_eq!(status, StatusCode::OK);
    let msg = next(&mut ws).await;
    assert_eq!(
        msg["events"],
        json!([{ "kind": "cleared", "project": "shop" }])
    );
}

#[tokio::test]
async fn mail_settings_switch_the_catcher_and_html_bodies_come_sandboxed() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;

    let (status, body) = api.get("/api/v1/projects/shop/mail-settings").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["catch"], false);
    let mut settings = body.clone();

    // On: the catcher listens at once.
    settings["catch"] = json!(true);
    let (status, body) = api
        .put("/api/v1/projects/shop/mail-settings", settings.clone())
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, settings);
    let dir = env.project_dir("shop");
    assert!(
        odhive_core::project::ProjectConfig::load(&dir)
            .expect("load")
            .mail
            .catch
    );
    let list = wait_for(&api, 0).await;
    assert_eq!(list["catching"], true);
    let port = u16::try_from(list["port"].as_u64().expect("port")).expect("u16");

    // Out of range or unknown: refused, nothing saved.
    for bad in [
        json!({ "catch": true, "keep": 0 }),
        json!({ "catch": true, "max_total_mb": 1, "max_message_mb": 10 }),
        json!({ "catch": true, "port": 25 }),
        json!({ "relay": true }),
    ] {
        let (status, body) = api.put("/api/v1/projects/shop/mail-settings", bad).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }

    // A pinned port someone else holds: refused, the old catcher stays.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let taken_port = taken.local_addr().expect("addr").port();
    let mut pinned = settings.clone();
    pinned["port"] = json!(taken_port);
    let (status, body) = api.put("/api/v1/projects/shop/mail-settings", pinned).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "mail_catcher_unavailable");
    let (_, body) = api.get("/api/v1/projects/shop/mail-settings").await;
    assert_eq!(body, settings);
    assert_eq!(wait_for(&api, 0).await["port"], port);
    drop(taken);

    send_mail(port, &["admin@shop.test"], WITH_ATTACHMENT).await;
    send_mail(
        port,
        &["admin@shop.test"],
        &plain("Plain", "admin@shop.test"),
    )
    .await;
    let list = wait_for(&api, 2).await;
    let plain_id = list["mails"][0]["id"].as_str().expect("id").to_owned();
    let html_id = list["mails"][1]["id"].as_str().expect("id").to_owned();

    // The HTML body: its own document, sandboxed, frameable by OdHive only.
    let (status, headers, html) =
        bytes(&api, &format!("/api/v1/projects/shop/mail/{html_id}/html")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "text/html; charset=utf-8");
    assert_eq!(
        headers[header::CONTENT_SECURITY_POLICY],
        odhive_server::security::MAIL_HTML_POLICY
    );
    let csp = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(
        csp.starts_with("sandbox; default-src 'none'; img-src data:;"),
        "{csp}"
    );
    assert!(!csp.contains("script-src"), "{csp}");
    assert!(!csp.contains("allow-"), "{csp}");
    assert_eq!(headers[header::X_FRAME_OPTIONS], "SAMEORIGIN");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    let html = String::from_utf8(html).expect("utf8");
    assert!(html.contains("<b>invoice</b>"), "{html}");

    // Every other route keeps the app's policy.
    let (_, headers, _) = bytes(&api, &format!("/api/v1/projects/shop/mail/{html_id}/raw")).await;
    assert_eq!(
        headers[header::CONTENT_SECURITY_POLICY],
        odhive_server::security::CONTENT_SECURITY_POLICY
    );
    assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY");

    // No HTML body, bad or unknown ids.
    let (status, body) = api
        .get(&format!("/api/v1/projects/shop/mail/{plain_id}/html"))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "mail_html_not_found");
    let (status, body) = api.get("/api/v1/projects/shop/mail/..%2Fx/html").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = api.get("/api/v1/projects/shop/mail/1-1/html").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "mail_not_found");

    // Off: the listener goes, the inbox stays.
    settings["catch"] = json!(false);
    let (status, body) = api
        .put("/api/v1/projects/shop/mail-settings", settings)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let list = wait_for(&api, 2).await;
    assert_eq!(list["catching"], false);
    assert!(list.get("port").is_none(), "{list}");
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());

    // New projects: off unless asked for (the web wizard asks).
    let (status, body) = api
        .post(
            "/api/v1/projects",
            Some(json!({ "name": "web", "community": source, "catch_mail": true })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (_, body) = api.get("/api/v1/projects/web/mail-settings").await;
    assert_eq!(body["catch"], true);
}
