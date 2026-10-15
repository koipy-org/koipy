//! Web 配置 API（WEB-01/02），对应 `bot/webapi/config_api.py`。
//!
//! 分层：
//! - [`envelope`]：响应封装、CORS/安全头、地址解析、schema；
//! - [`auth`]：`X-Access-Password` 鉴权与失败锁定状态机；
//! - 本模块：配置读写编排（`handle_request`，纯函数、可离线测试）与 hyper 服务端。

pub mod auth;
pub mod envelope;

use std::collections::HashMap;
#[cfg(not(test))]
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use koipy_core::config::model::KoiConfig;
use koipy_core::config::rename::rename_to_yaml;
use koipy_core::parser::YamlPathHandler;

use crate::state::AppState;

use auth::{AuthFailBook, AuthOutcome};
use envelope::{cors_headers, err_response, ok_response, schema_of, security_headers};

/// 一次 API 请求的最小表示（与 HTTP 框架解耦，便于离线测试）。
#[derive(Debug, Clone)]
pub struct ApiRequest {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl ApiRequest {
    pub fn new(method: &str, path: &str) -> Self {
        Self {
            method: method.to_string(),
            path: path.to_string(),
            query: HashMap::new(),
            headers: HashMap::new(),
            body: Vec::new(),
        }
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// API 响应（与 HTTP 框架解耦）。
#[derive(Debug, Clone)]
pub struct ApiResponse {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
    pub extra_headers: Vec<(String, String)>,
}

impl ApiResponse {
    fn json(status: u16, value: &Value) -> Self {
        Self {
            status,
            content_type: "application/json".to_string(),
            body: serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec()),
            extra_headers: Vec::new(),
        }
    }

    fn yaml(body: Vec<u8>) -> Self {
        Self {
            status: 200,
            content_type: "application/x-yaml".to_string(),
            body,
            extra_headers: vec![(
                "Content-Disposition".to_string(),
                "attachment; filename=config.yaml".to_string(),
            )],
        }
    }
}

/// 鉴权与串行化所需的共享状态（对应原版模块级 `_AUTH_FAIL_STATE` 与 `_API_LOCK`）。
#[derive(Debug, Default)]
pub struct WebApiState {
    book: std::sync::Mutex<AuthFailBook>,
    lock: tokio::sync::Mutex<()>,
}

impl WebApiState {
    pub fn new() -> Self {
        Self::default()
    }
}

fn with_book<T>(state: &WebApiState, f: impl FnOnce(&mut AuthFailBook) -> T) -> T {
    let mut guard = state.book.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    f(&mut guard)
}

/// 原版 `_get_access_password`。
#[must_use]
pub fn access_password(cfg: &KoiConfig) -> String {
    cfg.webapi.password.trim().to_string()
}

/// 原版 `_normalize_path`：空串报错，不以 `$` 开头则补 `$.`。
pub fn normalize_path(path: Option<&Value>) -> Result<String, String> {
    let Some(Value::String(raw)) = path else {
        return Err("path is required".to_string());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("path is required".to_string());
    }
    if trimmed.starts_with('$') {
        Ok(trimmed.to_string())
    } else {
        Ok(format!("$.{trimmed}"))
    }
}

/// `serde_yaml::Value` → `serde_json::Value`（键非字符串时退化为 null）。
fn yaml_to_json(value: &serde_yaml::Value) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// `serde_json::Value` → `serde_yaml::Value`。
fn json_to_yaml(value: &Value) -> serde_yaml::Value {
    serde_yaml::to_value(value).unwrap_or(serde_yaml::Value::Null)
}

/// 原版 `_serialize_cfg`：`to_dict(retain_raw=True)` 再转回连字符键。
pub fn serialize_cfg(cfg: &KoiConfig) -> Value {
    match cfg.to_dict_value(true) {
        Ok(value) => yaml_to_json(&rename_to_yaml(&value)),
        Err(_) => Value::Object(serde_json::Map::new()),
    }
}

/// 原版 `_validate_cfg_obj`：必须是对象，且能完整加载为 `KoiConfig`。
pub fn validate_cfg_obj(candidate: &Value) -> Result<KoiConfig, String> {
    if !candidate.is_object() {
        return Err("config payload must be a JSON object".to_string());
    }
    let mut trial = KoiConfig::default();
    trial.apply_patch(&json_to_yaml(candidate)).map_err(|e| e.to_string())?;
    Ok(trial)
}

/// 原版 `_clone_working_config_dict`：优先用未改名的原始映射。
fn clone_working_dict(state: &AppState) -> Value {
    let cfg = state.config();
    match cfg.raw_config() {
        Some(map) => serde_json::to_value(map).unwrap_or_else(|_| serialize_cfg(&cfg)),
        None => serialize_cfg(&cfg),
    }
}

/// 原版 `_resolve_webapi_file`：相对路径以配置文件所在目录为基准。
#[cfg(not(test))]
fn resolve_webapi_file(state: &AppState, raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty file path".to_string());
    }
    let path = PathBuf::from(trimmed);
    if path.is_absolute() {
        return Ok(path);
    }
    let base = state
        .config_path()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    Ok(base.join(path))
}

/// 构造 TLS 配置（原版 `_build_tls_context`）：校验文件存在性，缺失即报错。
#[cfg(not(test))]
fn build_tls_config(state: &AppState, cfg: &KoiConfig) -> Result<Option<(PathBuf, PathBuf)>, String> {
    if !cfg.webapi.tls {
        return Ok(None);
    }
    let cert_raw = cfg.webapi.tlsCertFile.trim().to_string();
    if cert_raw.is_empty() {
        return Err("`webapi.tls=true` requires non-empty `webapi.tlsCertFile`".to_string());
    }
    let cert_path = resolve_webapi_file(state, &cert_raw)?;
    if !cert_path.is_file() {
        return Err(format!("TLS cert file not found: {}", cert_path.display()));
    }
    let key_raw = cfg.webapi.tlsKeyFile.trim().to_string();
    let key_path = if key_raw.is_empty() {
        cert_path.clone()
    } else {
        let path = resolve_webapi_file(state, &key_raw)?;
        if !path.is_file() {
            return Err(format!("TLS key file not found: {}", path.display()));
        }
        path
    };
    Ok(Some((cert_path, key_path)))
}

fn parse_json_body(req: &ApiRequest) -> Result<Value, ApiResponse> {
    if req.body.is_empty() {
        return Err(ApiResponse::json(400, &err_response("invalid json body", None)));
    }
    serde_json::from_slice(&req.body).map_err(|_| ApiResponse::json(400, &err_response("invalid json body", None)))
}

/// 处理一个 API 请求（不含网络 I/O）。`client` 为对端标识，`now` 为单调时钟秒。
pub fn handle_request(state: &AppState, api: &WebApiState, req: &ApiRequest, client: &str, now: f64) -> ApiResponse {
    // CORS 预检（原版 cors_middleware 的 OPTIONS 分支）。
    if req.method.eq_ignore_ascii_case("OPTIONS") {
        return ApiResponse {
            status: 204,
            content_type: String::new(),
            body: Vec::new(),
            extra_headers: Vec::new(),
        };
    }

    let cfg = state.config();
    let needs_auth = req.path.starts_with("/api/") && req.path != "/api/health";
    if needs_auth {
        let password = access_password(&cfg);
        if password.is_empty() {
            return ApiResponse::json(
                503,
                &err_response("Web API password is required by security policy", None),
            );
        }
        let input = req.header("X-Access-Password").unwrap_or("");
        let outcome = with_book(api, |book| auth::authorize(book, &password, input, client, now));
        match outcome {
            AuthOutcome::Allow => {}
            AuthOutcome::Locked(retry_after) => {
                let mut resp = ApiResponse::json(
                    429,
                    &err_response(
                        "Too many authentication failures",
                        Some(json!(format!("retry after {retry_after}s"))),
                    ),
                );
                resp.extra_headers
                    .push(("Retry-After".to_string(), retry_after.to_string()));
                return resp;
            }
            AuthOutcome::Unauthorized => {
                return ApiResponse::json(401, &err_response("Unauthorized", None));
            }
        }
    }

    dispatch(state, api, req, &cfg)
}

fn dispatch(state: &AppState, api: &WebApiState, req: &ApiRequest, cfg: &KoiConfig) -> ApiResponse {
    let method = req.method.to_uppercase();
    match (method.as_str(), req.path.as_str()) {
        ("GET", "/api/health") => ApiResponse::json(200, &ok_response(json!({ "status": "ok" }))),
        ("GET", "/api/config") => ApiResponse::json(200, &ok_response(json!({ "config": serialize_cfg(cfg) }))),
        ("PUT", "/api/config") => {
            let payload = match parse_json_body(req) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            let candidate = extract_config_candidate(&payload);
            let trial = match validate_cfg_obj(&candidate) {
                Ok(t) => t,
                Err(e) => return ApiResponse::json(400, &err_response("config validation failed", Some(json!(e)))),
            };
            if let Err(resp) = apply_patch_blocking(api, state, &candidate) {
                return resp;
            }
            ApiResponse::json(200, &ok_response(json!({ "config": serialize_cfg(&trial) })))
        }
        ("POST", "/api/config/validate") => {
            let payload = match parse_json_body(req) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            let candidate = extract_config_candidate(&payload);
            match validate_cfg_obj(&candidate) {
                Ok(trial) => ApiResponse::json(200, &ok_response(json!({ "config": serialize_cfg(&trial) }))),
                Err(e) => ApiResponse::json(400, &err_response("config validation failed", Some(json!(e)))),
            }
        }
        ("PATCH", "/api/config/path") => patch_config_path(api, state, req),
        ("GET", "/api/config/paths") => {
            let prefix = req.query.get("prefix").map_or("$", String::as_str);
            let handler = YamlPathHandler::from_value(json_to_yaml(&clone_working_dict(state)));
            let Ok(handler) = handler else {
                return ApiResponse::json(400, &err_response("failed to list paths", None));
            };
            let paths = handler.get_all_paths(prefix);
            ApiResponse::json(200, &ok_response(json!({ "paths": paths, "count": paths.len() })))
        }
        ("POST", "/api/config/apply") => apply_config(api, state, req),
        ("GET", "/api/config/schema") => {
            ApiResponse::json(200, &ok_response(json!({ "schema": schema_of(&serialize_cfg(cfg)) })))
        }
        ("GET", "/api/config/export") => match cfg.to_yaml_string_with(true, false) {
            Ok(text) => ApiResponse::yaml(text.into_bytes()),
            Err(_) => ApiResponse::json(500, &err_response("failed to serialize config", None)),
        },
        _ => ApiResponse::json(404, &err_response("not found", None)),
    }
}

fn extract_config_candidate(payload: &Value) -> Value {
    if let Value::Object(map) = payload
        && let Some(inner) = map.get("config")
    {
        return inner.clone();
    }
    payload.clone()
}

fn apply_patch_blocking(api: &WebApiState, state: &AppState, candidate: &Value) -> Result<(), ApiResponse> {
    let _guard = api.lock.try_lock().ok();
    let mut next = (*state.config()).clone();
    if let Err(e) = next.apply_patch(&json_to_yaml(candidate)) {
        return Err(ApiResponse::json(
            400,
            &err_response("config validation failed", Some(json!(e.to_string()))),
        ));
    }
    state.replace_config(next);
    Ok(())
}

fn patch_config_path(api: &WebApiState, state: &AppState, req: &ApiRequest) -> ApiResponse {
    let payload = match parse_json_body(req) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Value::Object(map) = &payload else {
        return ApiResponse::json(400, &err_response("payload must be a JSON object", None));
    };
    let op = map.get("op").and_then(Value::as_str).unwrap_or("").to_lowercase();
    let op = op.trim();
    if !matches!(op, "get" | "set" | "del") {
        return ApiResponse::json(400, &err_response("unsupported op, expected get/set/del", None));
    }
    let normalized = match normalize_path(map.get("path")) {
        Ok(p) => p,
        Err(e) => return ApiResponse::json(400, &err_response(&e, None)),
    };

    let mut handler = match YamlPathHandler::from_value(json_to_yaml(&clone_working_dict(state))) {
        Ok(h) => h,
        Err(e) => {
            return ApiResponse::json(400, &err_response("path operation failed", Some(json!(e.to_string()))));
        }
    };

    match op {
        "get" => match handler.get_value(&normalized) {
            Ok(value) => ApiResponse::json(
                200,
                &ok_response(json!({ "path": normalized, "value": yaml_to_json(value) })),
            ),
            Err(e) => ApiResponse::json(400, &err_response("path operation failed", Some(json!(e.to_string())))),
        },
        "set" => {
            let value = map.get("value").cloned().unwrap_or(Value::Null);
            if let Err(e) = handler.set_value(&normalized, json_to_yaml(&value)) {
                return ApiResponse::json(400, &err_response("path operation failed", Some(json!(e.to_string()))));
            }
            let working = yaml_to_json(&handler.into_data());
            if let Err(e) = validate_cfg_obj(&working) {
                return ApiResponse::json(400, &err_response("path operation failed", Some(json!(e))));
            }
            if let Err(resp) = apply_patch_blocking(api, state, &working) {
                return resp;
            }
            ApiResponse::json(200, &ok_response(json!({ "path": normalized, "value": value })))
        }
        _ => {
            if let Err(e) = handler.del_value(&normalized) {
                return ApiResponse::json(400, &err_response("path operation failed", Some(json!(e.to_string()))));
            }
            let working = yaml_to_json(&handler.into_data());
            if let Err(e) = validate_cfg_obj(&working) {
                return ApiResponse::json(400, &err_response("path operation failed", Some(json!(e))));
            }
            if let Err(resp) = apply_patch_blocking(api, state, &working) {
                return resp;
            }
            ApiResponse::json(200, &ok_response(json!({ "path": normalized, "value": Value::Null })))
        }
    }
}

fn apply_config(api: &WebApiState, state: &AppState, req: &ApiRequest) -> ApiResponse {
    let payload = if req.body.is_empty() {
        Value::Object(serde_json::Map::new())
    } else {
        serde_json::from_slice(&req.body).unwrap_or(Value::Object(serde_json::Map::new()))
    };
    let mode = payload
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("save_reload")
        .trim()
        .to_lowercase();

    let _guard = api.lock.try_lock().ok();
    match mode.as_str() {
        "memory_only" => ApiResponse::json(200, &ok_response(json!({ "mode": mode, "applied": true }))),
        "save" => match state.config_path() {
            Some(path) => match state.config().save(&path) {
                Ok(()) => ApiResponse::json(200, &ok_response(json!({ "mode": mode, "applied": true }))),
                Err(_) => ApiResponse::json(400, &err_response("save failed", None)),
            },
            None => ApiResponse::json(400, &err_response("save failed", None)),
        },
        "save_reload" => match state.commit_config((*state.config()).clone()) {
            Ok(()) => ApiResponse::json(200, &ok_response(json!({ "mode": mode, "applied": true }))),
            Err(_) => ApiResponse::json(400, &err_response("save+reload failed", None)),
        },
        "discard_reload" => match state.config_path() {
            Some(path) => match koipy_core::config::load_file(&path) {
                Ok(loaded) => {
                    state.replace_config(loaded.config);
                    ApiResponse::json(200, &ok_response(json!({ "mode": mode, "applied": true })))
                }
                Err(_) => ApiResponse::json(400, &err_response("discard+reload failed", None)),
            },
            None => ApiResponse::json(400, &err_response("discard+reload failed", None)),
        },
        _ => ApiResponse::json(
            400,
            &err_response(
                "unsupported mode, expected memory_only/save/save_reload/discard_reload",
                None,
            ),
        ),
    }
}

/// 给响应附加 CORS 与安全头（原版两个中间件的行为）。
fn decorate(resp: &mut ApiResponse, req: &ApiRequest, cfg: &KoiConfig) {
    let allowed = envelope::allowed_origins(&cfg.webapi);
    resp.extra_headers.extend(cors_headers(req.header("Origin"), &allowed));
    for (name, value) in security_headers() {
        if !resp.extra_headers.iter().any(|(k, _)| *k == name) {
            resp.extra_headers.push((name, value));
        }
    }
}

/// 启动 Web 配置 API（原版 `start_config_api_server`）。
///
/// 返回 `Ok(None)` 表示按配置未启用或缺少密码；`Ok(Some(handle))` 为已启动。
#[cfg(not(test))]
pub async fn start(
    state: std::sync::Arc<AppState>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) -> std::io::Result<()> {
    use envelope::resolve_bind_address;
    let cfg = state.config();
    if !cfg.webapi.enable {
        tracing::debug!("Web config API disabled (`webapi.enable=false`).");
        return Ok(());
    }
    if access_password(&cfg).is_empty() {
        tracing::error!("Web config API refused to start: `webapi.password` must be non-empty.");
        return Ok(());
    }
    let address = cfg.webapi.address.clone();
    let (host, port) = resolve_bind_address(&address);
    let tls = match build_tls_config(&state, &cfg) {
        Ok(tls) => tls,
        Err(e) => {
            tracing::error!("Failed to start Web config API: {e}");
            return Ok(());
        }
    };
    let scheme = if tls.is_some() { "https" } else { "http" };

    let listener = match tokio::net::TcpListener::bind((host.as_str(), port)).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!("Failed to start Web config API at {scheme}://{host}:{port}: {e}");
            return Ok(());
        }
    };

    let tls_acceptor = match tls {
        Some((cert, key)) => match crate::webapi::tls::acceptor(&cert, &key) {
            Ok(a) => Some(a),
            Err(e) => {
                tracing::error!("Failed to start Web config API at {scheme}://{host}:{port}: {e}");
                return Ok(());
            }
        },
        None => None,
    };

    tracing::info!("Web config API started at {scheme}://{host}:{port}");
    let api = std::sync::Arc::new(WebApiState::new());

    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    tracing::info!("Web config API shutting down");
                    return Ok(());
                }
            }
            accepted = listener.accept() => {
                let Ok((stream, peer)) = accepted else { continue };
                let state = std::sync::Arc::clone(&state);
                let api = std::sync::Arc::clone(&api);
                let client = peer.to_string();
                match &tls_acceptor {
                    Some(acceptor) => {
                        let acceptor = acceptor.clone();
                        tokio::spawn(async move {
                            match acceptor.accept(stream).await {
                                Ok(tls_stream) => {
                                    serve_connection(state, api, client, tls_stream).await;
                                }
                                Err(e) => tracing::debug!("TLS handshake failed: {e}"),
                            }
                        });
                    }
                    None => {
                        tokio::spawn(async move {
                            serve_connection(state, api, client, stream).await;
                        });
                    }
                }
            }
        }
    }
}

#[cfg(not(test))]
async fn serve_connection<S>(
    state: std::sync::Arc<AppState>,
    api: std::sync::Arc<WebApiState>,
    client: String,
    stream: S,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    use hyper::service::service_fn;
    use hyper_util::rt::TokioIo;

    let io = TokioIo::new(stream);
    let service = service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
        let state = std::sync::Arc::clone(&state);
        let api = std::sync::Arc::clone(&api);
        let client = client.clone();
        async move { handle_http(state, api, client, req).await }
    });
    let _ = hyper::server::conn::http1::Builder::new()
        .serve_connection(io, service)
        .await;
}

#[cfg(not(test))]
async fn handle_http(
    state: std::sync::Arc<AppState>,
    api: std::sync::Arc<WebApiState>,
    client: String,
    req: hyper::Request<hyper::body::Incoming>,
) -> Result<hyper::Response<http_body_util::Full<bytes::Bytes>>, std::convert::Infallible> {
    use http_body_util::BodyExt;

    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let query = req
        .uri()
        .query()
        .map(|q| {
            q.split('&')
                .filter_map(|pair| pair.split_once('='))
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<HashMap<_, _>>()
        })
        .unwrap_or_default();
    let headers: HashMap<String, String> = req
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();
    let body = match req.into_body().collect().await {
        Ok(collected) => collected.to_bytes().to_vec(),
        Err(_) => Vec::new(),
    };

    let api_req = ApiRequest {
        method,
        path,
        query,
        headers,
        body,
    };
    let mut resp = handle_request(&state, &api, &api_req, &client, now_seconds());
    let cfg = state.config();
    decorate(&mut resp, &api_req, &cfg);

    let mut builder = hyper::Response::builder().status(resp.status);
    if !resp.content_type.is_empty() {
        builder = builder.header("content-type", resp.content_type.clone());
    }
    for (name, value) in &resp.extra_headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let body = http_body_util::Full::new(bytes::Bytes::from(resp.body));
    Ok(builder
        .body(body)
        .unwrap_or_else(|_| hyper::Response::new(http_body_util::Full::new(bytes::Bytes::new()))))
}

#[cfg(not(test))]
fn now_seconds() -> f64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// TLS 支持（仅启用时编译进服务端路径）。
#[cfg(not(test))]
pub mod tls {
    use std::path::Path;

    /// 由 PEM 证书/私钥构造 rustls acceptor。
    pub fn acceptor(cert_path: &Path, key_path: &Path) -> Result<tokio_rustls::TlsAcceptor, String> {
        let certs = load_certs(cert_path)?;
        let key = load_key(key_path)?;
        let config = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(|e| e.to_string())?;
        Ok(tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config)))
    }

    fn load_certs(path: &Path) -> Result<Vec<rustls::pki_types::CertificateDer<'static>>, String> {
        let data = std::fs::read(path).map_err(|e| e.to_string())?;
        let mut reader = std::io::BufReader::new(data.as_slice());
        rustls_pemfile::certs(&mut reader)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }

    fn load_key(path: &Path) -> Result<rustls::pki_types::PrivateKeyDer<'static>, String> {
        let data = std::fs::read(path).map_err(|e| e.to_string())?;
        let mut reader = std::io::BufReader::new(data.as_slice());
        rustls_pemfile::private_key(&mut reader)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "no private key found in PEM".to_string())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn state_with_password(password: &str) -> AppState {
        let mut cfg = KoiConfig::default();
        cfg.webapi.enable = true;
        cfg.webapi.password = password.to_string();
        AppState::new(cfg, koipy_core::localization::LanguagePack::default())
    }

    fn json_body(value: Value) -> Vec<u8> {
        serde_json::to_vec(&value).unwrap()
    }

    #[test]
    fn health_is_open_and_enveloped() {
        let state = state_with_password("pw");
        let api = WebApiState::new();
        let req = ApiRequest::new("GET", "/api/health");
        let resp = handle_request(&state, &api, &req, "c", 0.0);
        assert_eq!(resp.status, 200);
        let body: Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(body, json!({ "success": true, "data": { "status": "ok" } }));
    }

    #[test]
    fn missing_password_config_refuses_service() {
        let state = state_with_password("");
        let api = WebApiState::new();
        let req = ApiRequest::new("GET", "/api/config");
        let resp = handle_request(&state, &api, &req, "c", 0.0);
        assert_eq!(resp.status, 503);
    }

    #[test]
    fn wrong_password_then_lockout() {
        let state = state_with_password("pw");
        let api = WebApiState::new();
        let mut req = ApiRequest::new("GET", "/api/config");
        req.headers.insert("X-Access-Password".to_string(), "bad".to_string());
        for _ in 0..8 {
            let resp = handle_request(&state, &api, &req, "c", 100.0);
            assert_eq!(resp.status, 401);
        }
        let resp = handle_request(&state, &api, &req, "c", 100.0);
        assert_eq!(resp.status, 429);
        assert!(resp.extra_headers.iter().any(|(k, _)| k == "Retry-After"));
    }

    #[test]
    fn get_config_returns_enveloped_config() {
        let state = state_with_password("pw");
        let api = WebApiState::new();
        let mut req = ApiRequest::new("GET", "/api/config");
        req.headers.insert("X-Access-Password".to_string(), "pw".to_string());
        let resp = handle_request(&state, &api, &req, "c", 0.0);
        assert_eq!(resp.status, 200);
        let body: Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(body["success"], json!(true));
        assert!(body["data"]["config"].is_object());
    }

    #[test]
    fn patch_path_set_and_get_roundtrip() {
        let state = state_with_password("pw");
        let api = WebApiState::new();
        let mut set = ApiRequest::new("PATCH", "/api/config/path");
        set.headers.insert("X-Access-Password".to_string(), "pw".to_string());
        set.body = json_body(json!({ "op": "set", "path": "network.userAgent", "value": "UA/1.0" }));
        let resp = handle_request(&state, &api, &set, "c", 0.0);
        assert_eq!(resp.status, 200, "body={}", String::from_utf8_lossy(&resp.body));

        let mut get = ApiRequest::new("PATCH", "/api/config/path");
        get.headers.insert("X-Access-Password".to_string(), "pw".to_string());
        get.body = json_body(json!({ "op": "get", "path": "network.userAgent" }));
        let resp = handle_request(&state, &api, &get, "c", 0.0);
        assert_eq!(resp.status, 200);
        let body: Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(body["data"]["path"], json!("$.network.userAgent"));
        assert_eq!(body["data"]["value"], json!("UA/1.0"));
    }

    #[test]
    fn path_requires_dollar_prefix_normalization() {
        assert_eq!(normalize_path(Some(&json!("a.b"))).unwrap(), "$.a.b");
        assert_eq!(normalize_path(Some(&json!(" $.a"))).unwrap(), "$.a");
        assert!(normalize_path(Some(&json!("  "))).is_err());
        assert!(normalize_path(None).is_err());
    }

    #[test]
    fn unsupported_op_is_rejected() {
        let state = state_with_password("pw");
        let api = WebApiState::new();
        let mut req = ApiRequest::new("PATCH", "/api/config/path");
        req.headers.insert("X-Access-Password".to_string(), "pw".to_string());
        req.body = json_body(json!({ "op": "frobnicate", "path": "a" }));
        let resp = handle_request(&state, &api, &req, "c", 0.0);
        assert_eq!(resp.status, 400);
        let body: Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(body["error"], json!("unsupported op, expected get/set/del"));
    }

    #[test]
    fn validate_rejects_non_object_payload() {
        let state = state_with_password("pw");
        let api = WebApiState::new();
        let mut req = ApiRequest::new("POST", "/api/config/validate");
        req.headers.insert("X-Access-Password".to_string(), "pw".to_string());
        req.body = json_body(json!([1, 2, 3]));
        let resp = handle_request(&state, &api, &req, "c", 0.0);
        assert_eq!(resp.status, 400);
        let body: Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(body["error"], json!("config validation failed"));
    }

    #[test]
    fn apply_mode_unknown_is_rejected() {
        let state = state_with_password("pw");
        let api = WebApiState::new();
        let mut req = ApiRequest::new("POST", "/api/config/apply");
        req.headers.insert("X-Access-Password".to_string(), "pw".to_string());
        req.body = json_body(json!({ "mode": "explode" }));
        let resp = handle_request(&state, &api, &req, "c", 0.0);
        assert_eq!(resp.status, 400);
    }

    #[test]
    fn paths_listing_reports_count() {
        let state = state_with_password("pw");
        let api = WebApiState::new();
        let mut req = ApiRequest::new("GET", "/api/config/paths");
        req.headers.insert("X-Access-Password".to_string(), "pw".to_string());
        let resp = handle_request(&state, &api, &req, "c", 0.0);
        assert_eq!(resp.status, 200);
        let body: Value = serde_json::from_slice(&resp.body).unwrap();
        assert!(body["data"]["count"].as_u64().unwrap() > 0);
    }

    #[test]
    fn export_returns_yaml_attachment() {
        let state = state_with_password("pw");
        let api = WebApiState::new();
        let mut req = ApiRequest::new("GET", "/api/config/export");
        req.headers.insert("X-Access-Password".to_string(), "pw".to_string());
        let resp = handle_request(&state, &api, &req, "c", 0.0);
        assert_eq!(resp.status, 200);
        assert_eq!(resp.content_type, "application/x-yaml");
        assert!(
            resp.extra_headers
                .iter()
                .any(|(k, v)| k == "Content-Disposition" && v.contains("config.yaml"))
        );
    }

    #[test]
    fn cors_headers_applied_for_allowed_origin() {
        let state = state_with_password("pw");
        {
            let mut cfg = (*state.config()).clone();
            cfg.webapi.allowOrigins = vec!["http://ok".to_string()];
            state.replace_config(cfg);
        }
        let api = WebApiState::new();
        let mut req = ApiRequest::new("GET", "/api/health");
        req.headers.insert("Origin".to_string(), "http://ok".to_string());
        let resp = handle_request(&state, &api, &req, "c", 0.0);
        let mut resp = resp;
        let cfg = state.config();
        decorate(&mut resp, &req, &cfg);
        assert!(
            resp.extra_headers
                .iter()
                .any(|(k, v)| k == "Access-Control-Allow-Origin" && v == "http://ok")
        );
        assert!(resp.extra_headers.iter().any(|(k, _)| k == "X-Content-Type-Options"));
    }

    #[test]
    fn options_preflight_returns_204() {
        let state = state_with_password("pw");
        let api = WebApiState::new();
        let req = ApiRequest::new("OPTIONS", "/api/config");
        let resp = handle_request(&state, &api, &req, "c", 0.0);
        assert_eq!(resp.status, 204);
    }
}
