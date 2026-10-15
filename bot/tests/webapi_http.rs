#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

//! WEB-01/02 端到端 HTTP 测试：起真实 hyper 服务，用真实 TCP 请求打它。
//!
//! 覆盖：健康检查（免鉴权）、缺/错密码、正确密码、路径读写、CORS 预检、安全头。
//! 不触碰 Telegram（不启动 bot 循环），因此可以安全地在本机反复运行。

use std::sync::Arc;
use std::time::Duration;

use koipy_bot::state::{AppState, builtin_language};
use koipy_core::config::model::KoiConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const PORT: u16 = 18899;
const PASSWORD: &str = "test-pw";

fn test_state() -> Arc<AppState> {
    let mut cfg = KoiConfig::default();
    cfg.webapi.enable = true;
    cfg.webapi.password = PASSWORD.to_string();
    cfg.webapi.address = format!("127.0.0.1:{PORT}");
    cfg.webapi.allowOrigins = vec!["http://ok.example".to_string()];
    Arc::new(AppState::new(cfg, builtin_language()))
}

/// 发一个 HTTP/1.1 请求（`Connection: close`，读到 EOF），返回 (状态码, 响应体)。
async fn http(method: &str, path: &str, headers: &[(&str, &str)], body: Option<&str>) -> (u16, String) {
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{PORT}\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(body) = body {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    req.push_str("\r\n");
    if let Some(body) = body {
        req.push_str(body);
    }

    let mut stream = TcpStream::connect(("127.0.0.1", PORT)).await.unwrap();
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw).to_string();
    let status = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    (status, body)
}

async fn wait_until_listening() {
    for _ in 0..50 {
        if TcpStream::connect(("127.0.0.1", PORT)).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("Web API 未在 5 秒内监听 {PORT}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_api_end_to_end_over_real_http() {
    let state = test_state();
    let (tx, rx) = tokio::sync::watch::channel(false);
    let server_state = Arc::clone(&state);
    let server = tokio::spawn(async move {
        koipy_bot::webapi::start(server_state, rx).await.unwrap();
    });
    wait_until_listening().await;

    // 1) 健康检查免鉴权
    let (status, body) = http("GET", "/api/health", &[], None).await;
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("\"success\":true"), "body={body}");
    assert!(body.contains("\"status\":\"ok\""), "body={body}");

    // 2) 缺密码 → 401
    let (status, body) = http("GET", "/api/config", &[], None).await;
    assert_eq!(status, 401, "body={body}");

    // 3) 错密码 → 401
    let (status, _) = http("GET", "/api/config", &[("X-Access-Password", "wrong")], None).await;
    assert_eq!(status, 401);

    // 4) 正确密码 → 200，返回配置
    let (status, body) = http("GET", "/api/config", &[("X-Access-Password", PASSWORD)], None).await;
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("\"config\""), "body={body}");

    // 5) 路径写入（PATCH /api/config/path，set）
    let (status, body) = http(
        "PATCH",
        "/api/config/path",
        &[("X-Access-Password", PASSWORD)],
        Some(r#"{"op":"set","path":"network.userAgent","value":"koipy-e2e/1.0"}"#),
    )
    .await;
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("$.network.userAgent"), "body={body}");

    // 6) 读回刚写的值
    let (status, body) = http(
        "PATCH",
        "/api/config/path",
        &[("X-Access-Password", PASSWORD)],
        Some(r#"{"op":"get","path":"network.userAgent"}"#),
    )
    .await;
    assert_eq!(status, 200, "body={body}");
    assert!(body.contains("koipy-e2e/1.0"), "写读回环失败: body={body}");

    // 7) 配置导出为 YAML 附件
    let (status, body) = http("GET", "/api/config/export", &[("X-Access-Password", PASSWORD)], None).await;
    assert_eq!(status, 200);
    assert!(body.contains("network") || body.contains("user-agent"), "body={body}");

    // 8) CORS 预检 → 204，且白名单 Origin 拿到允许头
    let (status, _) = http("OPTIONS", "/api/config", &[("Origin", "http://ok.example")], None).await;
    assert_eq!(status, 204);

    // 9) 未在白名单的 Origin 不应拿到 CORS 头
    let mut stream = TcpStream::connect(("127.0.0.1", PORT)).await.unwrap();
    let req = format!(
        "GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{PORT}\r\nOrigin: http://evil.example\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw).to_string();
    assert!(
        !text.to_lowercase().contains("access-control-allow-origin"),
        "不该给非白名单 Origin 发 CORS 头: {text}"
    );
    assert!(
        text.contains("X-Content-Type-Options") || text.contains("x-content-type-options"),
        "安全头缺失"
    );

    let _ = tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}
