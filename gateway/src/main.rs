mod auth;
mod config;
mod mcp;
mod proxy;
mod skill;
mod tls;

use anyhow::{Context, Result};
use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::header::{ALLOW, CONTENT_TYPE, WWW_AUTHENTICATE};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;

use config::GatewayConfig;
use mcp::pelorus_client::PelorusClient;
use mcp::wx_runner::WxRunner;
use mcp::McpState;
use proxy::{full_body, proxy_to_upstream, RespBody};

struct AppState {
    config: GatewayConfig,
    mcp: McpState,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cfg = GatewayConfig::from_env()?;
    let pelorus = PelorusClient::new(cfg.upstream_base_url())?;
    let wx = WxRunner::new(cfg.wx_bin.clone());

    let state = Arc::new(AppState {
        mcp: McpState {
            wx,
            pelorus,
            skill_file: cfg.skill_file.clone(),
            files_dir: cfg.files_dir.clone(),
            subfolder: cfg.subfolder.clone(),
            token: cfg.token.clone(),
        },
        config: cfg.clone(),
    });

    let http_addr = format!("{}:{}", cfg.bind_addr, cfg.http_port);
    let http_listener = TcpListener::bind(&http_addr)
        .await
        .with_context(|| format!("Failed to bind HTTP listener on {http_addr}"))?;
    eprintln!(
        "[gateway] HTTP listening on {http_addr} -> upstream {} (subfolder='{}', web_basic_auth={})",
        cfg.upstream_addr,
        if cfg.subfolder.is_empty() {
            "/"
        } else {
            &cfg.subfolder
        },
        if cfg.disable_basic_auth {
            "disabled"
        } else {
            "enabled"
        }
    );

    let http_state = Arc::clone(&state);
    let http_task = tokio::spawn(async move {
        serve_plain_http(http_listener, http_state).await;
    });

    if let Some(https_port) = cfg.https_port {
        let https_addr = format!("{}:{}", cfg.bind_addr, https_port);
        let https_listener = TcpListener::bind(&https_addr)
            .await
            .with_context(|| format!("Failed to bind HTTPS listener on {https_addr}"))?;
        let acceptor = tls::build_tls_acceptor(cfg.tls_cert.as_deref(), cfg.tls_key.as_deref())?;
        eprintln!("[gateway] HTTPS listening on {https_addr}");
        let https_state = Arc::clone(&state);
        tokio::select! {
            _ = http_task => {},
            _ = serve_https(https_listener, acceptor, https_state) => {},
            _ = shutdown_signal() => {
                eprintln!("[gateway] Shutting down...");
            }
        }
    } else {
        tokio::select! {
            _ = http_task => {},
            _ = shutdown_signal() => {
                eprintln!("[gateway] Shutting down...");
            }
        }
    }

    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
        let mut int = signal(SignalKind::interrupt()).expect("SIGINT handler");
        tokio::select! {
            _ = term.recv() => {},
            _ = int.recv() => {},
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn serve_plain_http(listener: TcpListener, state: Arc<AppState>) {
    loop {
        let (stream, peer_addr) = match listener.accept().await {
            Ok(pair) => pair,
            Err(err) => {
                eprintln!("[gateway] HTTP accept error: {err}");
                continue;
            }
        };
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let io = TokioIo::new(stream);
            let svc = service_fn(move |req| {
                let state = Arc::clone(&state);
                async move { Ok::<_, Infallible>(route_request(req, peer_addr, false, state).await) }
            });
            if let Err(err) = http1::Builder::new()
                .preserve_header_case(true)
                .title_case_headers(true)
                .serve_connection(io, svc)
                .with_upgrades()
                .await
            {
                if !is_benign_conn_err(&err) {
                    eprintln!("[gateway] HTTP connection error ({peer_addr}): {err}");
                }
            }
        });
    }
}

async fn serve_https(
    listener: TcpListener,
    acceptor: tokio_rustls::TlsAcceptor,
    state: Arc<AppState>,
) {
    loop {
        let (stream, peer_addr) = match listener.accept().await {
            Ok(pair) => pair,
            Err(err) => {
                eprintln!("[gateway] HTTPS accept error: {err}");
                continue;
            }
        };
        let acceptor = acceptor.clone();
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let tls_stream = match acceptor.accept(stream).await {
                Ok(s) => s,
                Err(_) => return,
            };
            let io = TokioIo::new(tls_stream);
            let svc = service_fn(move |req| {
                let state = Arc::clone(&state);
                async move { Ok::<_, Infallible>(route_request(req, peer_addr, true, state).await) }
            });
            if let Err(err) = http1::Builder::new()
                .preserve_header_case(true)
                .title_case_headers(true)
                .serve_connection(io, svc)
                .with_upgrades()
                .await
            {
                if !is_benign_conn_err(&err) {
                    eprintln!("[gateway] HTTPS connection error ({peer_addr}): {err}");
                }
            }
        });
    }
}

fn is_benign_conn_err(err: &hyper::Error) -> bool {
    err.is_incomplete_message() || err.is_closed()
}

fn strip_subfolder<'a>(path: &'a str, subfolder: &str) -> &'a str {
    if subfolder.is_empty() {
        return path;
    }
    if path == subfolder {
        return "/";
    }
    if let Some(rest) = path.strip_prefix(subfolder) {
        if rest.starts_with('/') {
            return rest;
        }
    }
    path
}

async fn route_request(
    req: Request<Incoming>,
    peer_addr: SocketAddr,
    is_tls: bool,
    state: Arc<AppState>,
) -> Response<RespBody> {
    let raw_path = req.uri().path();
    let rel_path = strip_subfolder(raw_path, &state.config.subfolder);

    // 1. Public /skill endpoint — NO AUTH, NEVER includes token.
    if matches!(rel_path, "/skill" | "/skill/" | "/skill/SKILL.md") {
        return handle_skill_request(&req, is_tls, &state);
    }

    // 2. /mcp endpoint — Bearer token auth ONLY.
    if matches!(rel_path, "/mcp" | "/mcp/") {
        if req.method() == Method::OPTIONS {
            return Response::builder()
                .status(StatusCode::NO_CONTENT)
                .header(ALLOW, "POST, DELETE, OPTIONS")
                .body(full_body(Bytes::new()))
                .unwrap();
        }
        if !auth::check_bearer_auth(req.headers(), &state.config.token) {
            return Response::builder()
                .status(StatusCode::UNAUTHORIZED)
                .header(WWW_AUTHENTICATE, r#"Bearer realm="weixin-runtime""#)
                .header(CONTENT_TYPE, "application/json")
                .body(full_body(
                    r#"{"error":"unauthorized","message":"Valid Authorization: Bearer <token> header is required"}"#,
                ))
                .unwrap();
        }
        let method = req.method().clone();
        let headers = req.headers().clone();
        let body_bytes = match req.into_body().collect().await {
            Ok(collected) => collected.to_bytes(),
            Err(err) => {
                return Response::builder()
                    .status(StatusCode::BAD_REQUEST)
                    .header(CONTENT_TYPE, "application/json")
                    .body(full_body(format!(
                        r#"{{"error":"bad_request","message":"Failed to read body: {err}"}}"#
                    )))
                    .unwrap();
            }
        };
        return mcp::handle_mcp_request(method, &headers, body_bytes, is_tls, &state.mcp).await;
    }

    // 3. All other routes (Selkies Web UI, WebSockets, /pelorus/, /api/pelorus/*):
    //    HTTP Basic Auth where ANY username is accepted and password == TOKEN.
    //    Can be bypassed via GATEWAY_DISABLE_BASIC_AUTH when fronted by an external auth proxy (e.g. Authelia).
    if !state.config.disable_basic_auth
        && !auth::check_basic_auth_any_user(req.headers(), &state.config.token)
    {
        return Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .header(
                WWW_AUTHENTICATE,
                r#"Basic realm="WeChat Runtime", charset="UTF-8""#,
            )
            .header(CONTENT_TYPE, "text/plain; charset=utf-8")
            .body(full_body("Authentication required (any username, password = token)"))
            .unwrap();
    }

    proxy_to_upstream(req, &state.config.upstream_addr, peer_addr, is_tls).await
}

fn handle_skill_request(
    req: &Request<Incoming>,
    is_tls: bool,
    state: &AppState,
) -> Response<RespBody> {
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .header(ALLOW, "GET, HEAD")
            .body(full_body(Bytes::new()))
            .unwrap();
    }
    let body = skill::render_skill(
        &state.config.skill_file,
        req.headers(),
        is_tls,
        &state.config.subfolder,
        &state.config.token,
    );
    let mut builder = Response::builder().status(StatusCode::OK);
    for (k, v) in skill::skill_response_headers() {
        if let Some(name) = k {
            builder = builder.header(name, v);
        }
    }
    if req.method() == Method::HEAD {
        builder.body(full_body(Bytes::new())).unwrap()
    } else {
        builder.body(full_body(body)).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use base64::Engine;
    use serde_json::{json, Value};

    async fn spawn_mock_upstream() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let io = TokioIo::new(stream);
                    let svc = service_fn(|req: Request<Incoming>| async move {
                        let path = req.uri().path().to_string();
                        let auth_present = req.headers().contains_key(hyper::header::AUTHORIZATION);
                        let resp = if path == "/api/pelorus/desktop" {
                            Response::builder()
                                .status(StatusCode::OK)
                                .header(CONTENT_TYPE, "application/json")
                                .body(full_body(r#"{"windows":[{"id":7,"app_id":"wechat","title":"WeChat"}]}"#))
                                .unwrap()
                        } else {
                            Response::builder()
                                .status(StatusCode::OK)
                                .header(CONTENT_TYPE, "application/json")
                                .body(full_body(format!(
                                    r#"{{"path":"{path}","upstream_saw_auth":{auth_present}}}"#
                                )))
                                .unwrap()
                        };
                        Ok::<_, Infallible>(resp)
                    });
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });
        addr
    }

    async fn spawn_test_gateway(
        token: &str,
        upstream_addr: SocketAddr,
        files_dir: std::path::PathBuf,
    ) -> SocketAddr {
        spawn_test_gateway_with_options(token, upstream_addr, files_dir, false).await
    }

    async fn spawn_test_gateway_with_options(
        token: &str,
        upstream_addr: SocketAddr,
        files_dir: std::path::PathBuf,
        disable_basic_auth: bool,
    ) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let cfg = GatewayConfig {
            token: token.to_string(),
            bind_addr: "127.0.0.1".into(),
            http_port: addr.port(),
            https_port: None,
            upstream_addr: upstream_addr.to_string(),
            subfolder: String::new(),
            wx_bin: "/bin/echo".into(),
            skill_file: std::path::PathBuf::from("/nonexistent/SKILL.md"),
            files_dir,
            tls_cert: None,
            tls_key: None,
            disable_basic_auth,
        };
        let pelorus = PelorusClient::new(cfg.upstream_base_url()).unwrap();
        let wx = WxRunner::new(cfg.wx_bin.clone());
        let state = Arc::new(AppState {
            mcp: McpState {
                wx,
                pelorus,
                skill_file: cfg.skill_file.clone(),
                files_dir: cfg.files_dir.clone(),
                subfolder: cfg.subfolder.clone(),
                token: cfg.token.clone(),
            },
            config: cfg,
        });
        tokio::spawn(async move {
            serve_plain_http(listener, state).await;
        });
        addr
    }

    #[tokio::test]
    async fn end_to_end_auth_skill_mcp_and_proxy() {
        let token = "test-secret-token-987654";
        let upstream = spawn_mock_upstream().await;
        let tmp_files_dir =
            std::env::temp_dir().join(format!("weixin-gw-test-files-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp_files_dir).unwrap();
        let gw = spawn_test_gateway(token, upstream, tmp_files_dir.clone()).await;
        let client = reqwest::Client::new();
        let base = format!("http://{gw}");

        // 1. /skill requires NO auth, uses generic default 3000/3001 wording, and MUST NOT contain token
        let skill_resp = client.get(format!("{base}/skill")).send().await.unwrap();
        assert_eq!(skill_resp.status(), 200);
        let skill_body = skill_resp.text().await.unwrap();
        assert!(skill_body.contains("http://localhost:3000/mcp"));
        assert!(skill_body.contains("3001"));
        assert!(!skill_body.contains(token));

        // 2. Web UI (/) rejects unauthenticated & wrong password, accepts ANY username + password=token
        let r_unauth = client.get(format!("{base}/")).send().await.unwrap();
        assert_eq!(r_unauth.status(), 401);
        assert!(r_unauth
            .headers()
            .get("www-authenticate")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("Basic "));

        let bad_basic = format!("Basic {}", BASE64.encode(b"anyuser:wrong"));
        let r_bad = client
            .get(format!("{base}/"))
            .header("Authorization", bad_basic)
            .send()
            .await
            .unwrap();
        assert_eq!(r_bad.status(), 401);

        // Any username (even empty!) works when password == token
        for user in ["", "anything", "alice"] {
            let hdr = format!("Basic {}", BASE64.encode(format!("{user}:{token}")));
            let r_ok = client
                .get(format!("{base}/index.html"))
                .header("Authorization", hdr)
                .send()
                .await
                .unwrap();
            assert_eq!(r_ok.status(), 200);
            let body: Value = r_ok.json().await.unwrap();
            assert_eq!(body["path"], "/index.html");
            assert_eq!(body["upstream_saw_auth"], false);
        }

        // 3. /mcp rejects unauthenticated and Basic Auth, accepts Bearer token
        let mcp_unauth = client
            .post(format!("{base}/mcp"))
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
            .send()
            .await
            .unwrap();
        assert_eq!(mcp_unauth.status(), 401);

        let mcp_basic = client
            .post(format!("{base}/mcp"))
            .header(
                "Authorization",
                format!("Basic {}", BASE64.encode(format!("abc:{token}"))),
            )
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
            .send()
            .await
            .unwrap();
        assert_eq!(mcp_basic.status(), 401);

        // Initialize MCP
        let mcp_init = client
            .post(format!("{base}/mcp"))
            .header("Authorization", format!("Bearer {token}"))
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name":"test","version":"1"} }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(mcp_init.status(), 200);
        let init_json: Value = mcp_init.json().await.unwrap();
        assert_eq!(init_json["result"]["serverInfo"]["name"], "weixin-runtime");

        // tools/list returns both wx_* and ui_* tools
        let mcp_tools = client
            .post(format!("{base}/mcp"))
            .header("Authorization", format!("Bearer {token}"))
            .json(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
            .send()
            .await
            .unwrap();
        assert_eq!(mcp_tools.status(), 200);
        let tools_json: Value = mcp_tools.json().await.unwrap();
        let names: Vec<&str> = tools_json["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(names.contains(&"get_skill"));
        assert!(names.contains(&"upload_files"));
        assert!(names.contains(&"list_files"));
        assert!(names.contains(&"download_file"));
        assert!(names.contains(&"wx_history"));
        assert!(names.contains(&"wx_sessions"));
        assert!(names.contains(&"wx_init"));
        assert!(names.contains(&"ui_desktop"));
        assert!(names.contains(&"ui_tool"));

        // tools/call get_skill returns SKILL.md without leaking token
        let skill_tool = client
            .post(format!("{base}/mcp"))
            .header("Authorization", format!("Bearer {token}"))
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": { "name": "get_skill", "arguments": {} }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(skill_tool.status(), 200);
        let skill_tool_json: Value = skill_tool.json().await.unwrap();
        assert_eq!(skill_tool_json["result"]["isError"], false);
        let skill_tool_text = skill_tool_json["result"]["content"][0]["text"]
            .as_str()
            .unwrap();
        assert!(skill_tool_text.contains("upload_files"));
        assert!(skill_tool_text.contains("download_file"));
        assert!(!skill_tool_text.contains(token));

        // tools/call upload_files (text + base64 binary in subdir)
        let png_bytes: &[u8] = b"\x89PNG\r\n\x1a\nfake-png-bytes";
        let upload_resp = client
            .post(format!("{base}/mcp"))
            .header("Authorization", format!("Bearer {token}"))
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": {
                    "name": "upload_files",
                    "arguments": {
                        "files": [
                            { "filename": "hello.txt", "content_text": "你好世界" },
                            { "filename": "sub/pic.png", "content_base64": BASE64.encode(png_bytes) }
                        ]
                    }
                }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(upload_resp.status(), 200);
        let upload_json: Value = upload_resp.json().await.unwrap();
        assert_eq!(upload_json["result"]["isError"], false);
        assert_eq!(
            std::fs::read_to_string(tmp_files_dir.join("hello.txt")).unwrap(),
            "你好世界"
        );
        assert_eq!(
            std::fs::read(tmp_files_dir.join("sub/pic.png")).unwrap(),
            png_bytes
        );

        // upload_files rejects path traversal
        let bad_upload = client
            .post(format!("{base}/mcp"))
            .header("Authorization", format!("Bearer {token}"))
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 12,
                "method": "tools/call",
                "params": {
                    "name": "upload_files",
                    "arguments": {
                        "files": [{ "filename": "../escape.txt", "content_text": "nope" }]
                    }
                }
            }))
            .send()
            .await
            .unwrap();
        let bad_upload_json: Value = bad_upload.json().await.unwrap();
        assert_eq!(bad_upload_json["result"]["isError"], true);

        // tools/call list_files finds both uploaded files
        let list_resp = client
            .post(format!("{base}/mcp"))
            .header("Authorization", format!("Bearer {token}"))
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 13,
                "method": "tools/call",
                "params": { "name": "list_files", "arguments": { "source": "files" } }
            }))
            .send()
            .await
            .unwrap();
        let list_json: Value = list_resp.json().await.unwrap();
        assert_eq!(list_json["result"]["isError"], false);
        let list_body: Value =
            serde_json::from_str(list_json["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(list_body["total"], 2);

        // tools/call download_file (auto text + auto image + base64)
        let dl_txt = client
            .post(format!("{base}/mcp"))
            .header("Authorization", format!("Bearer {token}"))
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 14,
                "method": "tools/call",
                "params": { "name": "download_file", "arguments": { "filename": "hello.txt" } }
            }))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(dl_txt["result"]["isError"], false);
        let dl_txt_body: Value =
            serde_json::from_str(dl_txt["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(dl_txt_body["encoding"], "text");
        assert_eq!(dl_txt_body["content_text"], "你好世界");

        let dl_img = client
            .post(format!("{base}/mcp"))
            .header("Authorization", format!("Bearer {token}"))
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 15,
                "method": "tools/call",
                "params": { "name": "download_file", "arguments": { "filename": "sub/pic.png" } }
            }))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(dl_img["result"]["isError"], false);
        assert_eq!(dl_img["result"]["content"][1]["type"], "image");
        assert_eq!(dl_img["result"]["content"][1]["mimeType"], "image/png");
        assert_eq!(
            dl_img["result"]["content"][1]["data"].as_str().unwrap(),
            BASE64.encode(png_bytes)
        );

        // tools/call ui_desktop hits internal Pelorus
        let mcp_call = client
            .post(format!("{base}/mcp"))
            .header("Authorization", format!("Bearer {token}"))
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "ui_desktop", "arguments": {} }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(mcp_call.status(), 200);
        let call_json: Value = mcp_call.json().await.unwrap();
        assert_eq!(call_json["result"]["isError"], false);
        assert!(call_json["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("\"app_id\": \"wechat\""));

        let _ = std::fs::remove_dir_all(&tmp_files_dir);
    }

    #[tokio::test]
    async fn disable_basic_auth_skips_web_auth_without_affecting_mcp_or_skill() {
        let token = "test-secret-token-disable-basic";
        let upstream = spawn_mock_upstream().await;
        let tmp_files_dir =
            std::env::temp_dir().join(format!("weixin-gw-test-nobasic-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp_files_dir).unwrap();
        let gw = spawn_test_gateway_with_options(token, upstream, tmp_files_dir.clone(), true).await;
        let client = reqwest::Client::new();
        let base = format!("http://{gw}");

        // Web UI & Pelorus routes bypass Basic Auth when GATEWAY_DISABLE_BASIC_AUTH=true
        let web_resp = client.get(format!("{base}/index.html")).send().await.unwrap();
        assert_eq!(web_resp.status(), 200);
        let web_body: Value = web_resp.json().await.unwrap();
        assert_eq!(web_body["path"], "/index.html");

        let pelorus_resp = client
            .get(format!("{base}/api/pelorus/desktop"))
            .send()
            .await
            .unwrap();
        assert_eq!(pelorus_resp.status(), 200);

        // /skill remains public and never leaks token
        let skill_resp = client.get(format!("{base}/skill")).send().await.unwrap();
        assert_eq!(skill_resp.status(), 200);
        assert!(!skill_resp.text().await.unwrap().contains(token));

        // /mcp MUST still require Bearer auth
        let mcp_unauth = client
            .post(format!("{base}/mcp"))
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
            .send()
            .await
            .unwrap();
        assert_eq!(mcp_unauth.status(), 401);

        let mcp_basic = client
            .post(format!("{base}/mcp"))
            .header(
                "Authorization",
                format!("Basic {}", BASE64.encode(format!("user:{token}"))),
            )
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
            .send()
            .await
            .unwrap();
        assert_eq!(mcp_basic.status(), 401);

        let mcp_bearer = client
            .post(format!("{base}/mcp"))
            .header("Authorization", format!("Bearer {token}"))
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
            .send()
            .await
            .unwrap();
        assert_eq!(mcp_bearer.status(), 200);

        let _ = std::fs::remove_dir_all(&tmp_files_dir);
    }
}
