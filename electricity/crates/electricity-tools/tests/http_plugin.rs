//! `HttpPlugin::execute` against a raw loopback server -- the end-to-
//! end shape the conformance harness (Python side) exercises too, but
//! pinned here against hand-written wire responses for cases the
//! mock harness can't express yet (redirects, duplicate headers, a
//! non-UTF-8 body).

use electricity_platform::test_support::symlink;
use electricity_tools::{CheckResult, ToolCall, ToolPlugin};
use electricity_value::{CancellationToken, Dict, Value};
use std::io::{Read, Write};
use std::net::TcpListener;

fn dict_get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_dict()?.get(&Value::Str(key.to_string()))
}

fn params(entries: Vec<(&str, Value)>) -> Value {
    let mut d = Dict::new();
    for (k, v) in entries {
        d.insert(Value::Str(k.to_string()), v);
    }
    Value::Dict(d)
}

static NONE: Value = Value::None;

fn call(token: &CancellationToken) -> ToolCall<'_> {
    ToolCall {
        timeout_seconds: 5,
        config: &NONE,
        token,
        armed: false,
        secret_headers: &[],
        scrub: None,
        on_live: None,
        on_agent_live: None,
        agent_attempt: 1,
        agent_earlier_attempts: None,
        limited: false,
        confine_to: None,
        output_limit: None,
    }
}

fn respond_once(response: &'static [u8]) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 8192];
        let _ = stream.read(&mut buf);
        let _ = stream.write_all(response);
    });
    addr
}

fn record_request(
    response: &'static [u8],
) -> (std::net::SocketAddr, std::sync::mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 8192];
        let n = stream.read(&mut buf).unwrap();
        let _ = tx.send(String::from_utf8_lossy(&buf[..n]).to_string());
        let _ = stream.write_all(response);
    });
    (addr, rx)
}

#[tokio::test]
async fn a_plain_get_returns_the_parsed_json_body() {
    let addr = respond_once(
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{\"ok\": true}\n",
    );
    let token = CancellationToken::new();
    let result = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![("url", Value::Str(format!("http://{addr}/")))]),
        &call(&token),
    )
    .await
    .unwrap();
    assert!(result.ok);
    assert_eq!(dict_get(&result.value, "ok"), Some(&Value::Bool(true)));
    let status = dict_get(&result.raw, "status").unwrap();
    assert_eq!(status, &Value::from(200i64));
}

#[tokio::test]
async fn raw_url_is_redacted_the_same_way_every_other_surface_names_it() {
    // Issue #818: `raw.url` carried the full request URL, userinfo
    // included, even though every other surface that names a request
    // URL redacts it.
    let addr = respond_once(
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{\"ok\": true}\n",
    );
    let password = "pw_value_pw_value";
    let token = CancellationToken::new();
    let result = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![(
            "url",
            Value::Str(format!("http://alice:{password}@{addr}/")),
        )]),
        &call(&token),
    )
    .await
    .unwrap();
    assert!(result.ok);
    let url = dict_get(&result.raw, "url").unwrap();
    let Value::Str(url) = url else {
        panic!("url must be a string")
    };
    assert!(!url.contains(password));
    assert!(!url.contains("alice"));
    assert_eq!(url, &format!("http://{addr}/"));
}

#[tokio::test]
async fn a_404_is_a_returned_failure_with_an_excerpt() {
    let body = b"{\"error\": {\"message\": \"nope\"}}";
    let response = format!(
        "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let full: Vec<u8> = [response.as_bytes(), body].concat();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 8192];
        let _ = stream.read(&mut buf);
        let _ = stream.write_all(&full);
    });
    let token = CancellationToken::new();
    let result = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![("url", Value::Str(format!("http://{addr}/")))]),
        &call(&token),
    )
    .await
    .unwrap();
    assert!(!result.ok);
    assert_eq!(result.stderr.as_deref(), Some("HTTP 404: Not Found: nope"));
}

#[tokio::test]
async fn a_short_body_on_an_error_response_is_a_returned_failure_not_a_raise() {
    // urllib's own `except HTTPError` handler reads the error body
    // lazily, under `except Exception: text = ""` -- a short/failed
    // read on a 4xx/5xx is a *returned* empty-text result, never a
    // raised `IncompleteRead` (issue #485; contrast
    // `a_short_body_against_content_length_is_incomplete_read` in
    // `http_client_send.rs`, the same short body on a *2xx*, which
    // does still raise).
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf);
        let _ = stream.write_all(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 10\r\nConnection: close\r\n\r\n12345",
        );
        // Close early, short of the declared Content-Length.
    });
    let token = CancellationToken::new();
    let result = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![("url", Value::Str(format!("http://{addr}/")))]),
        &call(&token),
    )
    .await
    .expect("a short body on an error response is returned, never raised");
    assert!(!result.ok);
    assert_eq!(result.stderr.as_deref(), Some("HTTP 404: Not Found"));
    let body = dict_get(&result.raw, "body").unwrap();
    assert_eq!(body, &Value::Str(String::new()));
}

#[tokio::test]
async fn fail_on_error_false_keeps_ok_true_on_a_500() {
    let addr = respond_once(
        b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    let token = CancellationToken::new();
    let result = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{addr}/"))),
            ("fail_on_error", Value::Bool(false)),
        ]),
        &call(&token),
    )
    .await
    .unwrap();
    assert!(result.ok);
    assert!(result.stderr.is_some());
}

#[tokio::test]
async fn a_post_to_a_303_follows_as_a_get_with_no_body() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let addr_str = addr.to_string();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 8192];
        let n = stream.read(&mut buf).unwrap();
        tx.send(String::from_utf8_lossy(&buf[..n]).to_string())
            .unwrap();
        let resp = format!(
            "HTTP/1.1 303 See Other\r\nLocation: http://{addr_str}/next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let _ = stream.write_all(resp.as_bytes());

        let (mut stream2, _) = listener.accept().unwrap();
        let n2 = stream2.read(&mut buf).unwrap();
        tx.send(String::from_utf8_lossy(&buf[..n2]).to_string())
            .unwrap();
        let _ = stream2
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
    });
    let token = CancellationToken::new();
    let result = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{addr}/start"))),
            ("method", Value::Str("POST".to_string())),
            ("body", Value::Str("payload".to_string())),
        ]),
        &call(&token),
    )
    .await
    .unwrap();
    assert!(result.ok);
    let first = rx.recv().unwrap();
    assert!(first.starts_with("POST /start"));
    assert!(first.contains("payload"));
    let second = rx.recv().unwrap();
    assert!(second.starts_with("GET /next"));
    assert!(
        !second.contains("content-length") && !second.to_lowercase().contains("content-length")
    );
}

#[tokio::test]
async fn a_post_to_a_307_is_a_success_with_stderr_set() {
    let addr = respond_once(
        b"HTTP/1.1 307 Temporary Redirect\r\nLocation: http://example.invalid/next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    let token = CancellationToken::new();
    let result = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{addr}/"))),
            ("method", Value::Str("POST".to_string())),
        ]),
        &call(&token),
    )
    .await
    .unwrap();
    assert!(result.ok);
    assert_eq!(
        result.stderr.as_deref(),
        Some("HTTP 307: Temporary Redirect")
    );
}

// Issue #598: `params.redirects`, word for word with `plugins/http.py`.
// Each server below answers one request only, so following a redirect it
// refuses would fail the call outright.

async fn execute_redirect(
    addr: std::net::SocketAddr,
    extra: Vec<(&str, Value)>,
) -> electricity_tools::ToolResult {
    let token = CancellationToken::new();
    let mut entries = vec![("url", Value::Str(format!("http://{addr}/start")))];
    entries.extend(extra);
    ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(entries),
        &call(&token),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn redirects_never_fails_on_a_302_without_following_it() {
    let addr = respond_once(
        b"HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 5\r\nConnection: close\r\n\r\nmoved",
    );
    let result = execute_redirect(addr, vec![("redirects", Value::Str("never".to_string()))]).await;
    assert!(!result.ok);
    assert_eq!(
        result.stderr.as_deref(),
        Some("HTTP 302: Found: redirect not followed (redirects: never): moved")
    );
}

#[tokio::test]
async fn redirects_never_with_fail_on_error_false_is_a_success() {
    let addr = respond_once(
        b"HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    let result = execute_redirect(
        addr,
        vec![
            ("redirects", Value::Str("never".to_string())),
            ("fail_on_error", Value::Bool(false)),
        ],
    )
    .await;
    assert!(result.ok);
    assert_eq!(
        result.stderr.as_deref(),
        Some("HTTP 302: Found: redirect not followed (redirects: never)")
    );
}

#[tokio::test]
async fn redirects_never_fails_on_a_3xx_that_is_not_a_redirect() {
    let addr = respond_once(
        b"HTTP/1.1 304 Not Modified\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    let result = execute_redirect(addr, vec![("redirects", Value::Str("never".to_string()))]).await;
    assert!(!result.ok);
    assert_eq!(result.stderr.as_deref(), Some("HTTP 304: Not Modified"));
}

#[tokio::test]
async fn redirects_strip_auth_never_follows_to_http() {
    let addr = respond_once(
        b"HTTP/1.1 301 Moved Permanently\r\nLocation: /next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    let result = execute_redirect(
        addr,
        vec![("redirects", Value::Str("strip_auth".to_string()))],
    )
    .await;
    assert!(!result.ok);
    assert_eq!(
        result.stderr.as_deref(),
        Some(
            "HTTP 301: Moved Permanently: redirect not followed (redirects: strip_auth follows https only)"
        )
    );
}

#[tokio::test]
async fn redirects_follow_to_a_file_scheme_is_refused_with_the_shared_scheme_text() {
    // Issue #778: a followed redirect to any scheme other than
    // http/https is refused with the shared scheme-refusal text --
    // not only `ftp`, and not urllib's own "Redirection to url ... is
    // not allowed" (which `plugins/http.py::_RedirectPolicy.
    // http_error_302` no longer inherits).
    let addr = respond_once(
        b"HTTP/1.1 302 Found\r\nLocation: file:///etc/passwd\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    let token = CancellationToken::new();
    let err = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![("url", Value::Str(format!("http://{addr}/start")))]),
        &call(&token),
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.message,
        "unsupported URL scheme 'file' in 'file:///etc/passwd': only http or https is supported"
    );
}

#[tokio::test]
async fn a_url_with_no_scheme_never_names_a_password_in_the_scheme_refusal() {
    // Issue #778: `alice:pw@host/x` has no `://` at all, so the
    // scheme refusal must still redact it -- the same way a
    // schemeless proxy value already is -- never echoing `pw`.
    let token = CancellationToken::new();
    let err = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![("url", Value::Str("alice:pw@host/x".to_string()))]),
        &call(&token),
    )
    .await
    .unwrap_err();
    assert!(!err.message.contains("pw"), "{}", err.message);
    assert_eq!(
        err.message,
        "unsupported URL scheme 'alice' in 'host/x': only http or https is supported"
    );
}

#[tokio::test]
async fn redirects_never_to_a_file_scheme_is_refused_on_its_own_terms() {
    // The mirror case: under `redirects: never`, a disallowed-scheme
    // target is refused by the mode itself (a `ToolResult`, never
    // raised) -- the shared scheme check never even runs, since the
    // target was never going to be followed either way.
    let addr = respond_once(
        b"HTTP/1.1 302 Found\r\nLocation: file:///etc/passwd\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    let result = execute_redirect(addr, vec![("redirects", Value::Str("never".to_string()))]).await;
    assert!(!result.ok);
    assert_eq!(
        result.stderr.as_deref(),
        Some("HTTP 302: Found: redirect not followed (redirects: never)")
    );
}

#[tokio::test]
async fn a_secret_header_defaults_redirects_to_strip_auth_not_follow() {
    // Issue #725: `ToolCall::secret_headers` makes the default `strip_auth`
    // (never `follow`) when `params.redirects` is absent -- proven here by
    // `strip_auth`'s own `https`-only rule refusing a plain `http` redirect
    // this same document would otherwise follow under the old `follow`
    // default. The cross-origin header-drop itself (`strip_auth` already
    // ported, issue #598) needs a `https` target to exercise at all, which
    // this crate's own conformance suite -- not a raw-wire unit test --
    // covers.
    let redirect_body =
        b"HTTP/1.1 301 Moved Permanently\r\nLocation: /next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let entry_addr = respond_once(redirect_body);

    let token = CancellationToken::new();
    let secret_headers = vec!["x-api-key".to_string()];
    let result = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{entry_addr}/"))),
            (
                "headers",
                Value::Dict({
                    let mut headers = Dict::new();
                    headers.insert(
                        Value::Str("X-Api-Key".to_string()),
                        Value::Str("Bearer sekret".to_string()),
                    );
                    headers
                }),
            ),
        ]),
        &ToolCall {
            timeout_seconds: 5,
            config: &NONE,
            token: &token,
            armed: false,
            secret_headers: &secret_headers,
            scrub: None,
            on_live: None,
            on_agent_live: None,
            agent_attempt: 1,
            agent_earlier_attempts: None,
            limited: false,
            confine_to: None,
            output_limit: None,
        },
    )
    .await
    .unwrap();
    assert!(!result.ok);
    assert_eq!(
        result.stderr.as_deref(),
        Some(
            "HTTP 301: Moved Permanently: redirect not followed (redirects: strip_auth follows https only)"
        )
    );
}

#[tokio::test]
async fn an_unknown_redirects_value_is_a_value_error() {
    let token = CancellationToken::new();
    let err = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{}/", closed_port()))),
            ("redirects", Value::Str("sometimes".to_string())),
        ]),
        &call(&token),
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.message,
        "HttpPlugin: params['redirects'] must be one of 'follow', 'never', 'strip_auth', got 'sometimes'."
    );
}

#[tokio::test]
async fn query_params_with_doseq_append_to_an_existing_query_string() {
    let (addr, rx) =
        record_request(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let token = CancellationToken::new();
    let mut query = Dict::new();
    query.insert(
        Value::Str("tag".to_string()),
        Value::List(vec![
            Value::Str("a".to_string()),
            Value::Str("b".to_string()),
        ]),
    );
    let result = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{addr}/path?existing=1"))),
            ("params", Value::Dict(query)),
        ]),
        &call(&token),
    )
    .await
    .unwrap();
    assert!(result.ok);
    let request_text = rx.recv().unwrap();
    assert!(request_text.starts_with("GET /path?existing=1&tag=a&tag=b"));
}

#[tokio::test]
async fn a_json_body_sets_content_type_and_length() {
    let (addr, rx) =
        record_request(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let token = CancellationToken::new();
    let mut body = Dict::new();
    body.insert(Value::Str("a".to_string()), Value::from(1i64));
    let result = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{addr}/"))),
            ("method", Value::Str("POST".to_string())),
            ("json", Value::Dict(body)),
        ]),
        &call(&token),
    )
    .await
    .unwrap();
    assert!(result.ok);
    let request_text = rx.recv().unwrap();
    assert!(request_text.contains("Content-Type: application/json"));
    assert!(request_text.contains("{\"a\": 1}"));
}

#[tokio::test]
async fn parse_json_on_a_non_json_body_raises_with_the_decode_text() {
    let addr =
        respond_once(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nnot json");
    let token = CancellationToken::new();
    let err = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{addr}/"))),
            ("parse", Value::Str("json".to_string())),
        ]),
        &call(&token),
    )
    .await
    .unwrap_err();
    assert!(
        err.message
            .starts_with("HttpPlugin: parse='json' but response is not JSON:")
    );
}

#[tokio::test]
async fn a_non_utf8_body_decodes_with_replacement_characters() {
    let body: &[u8] = b"\xff\xfe";
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let full: Vec<u8> = [response.as_bytes(), body].concat();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 8192];
        let _ = stream.read(&mut buf);
        let _ = stream.write_all(&full);
    });
    let token = CancellationToken::new();
    let result = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![("url", Value::Str(format!("http://{addr}/")))]),
        &call(&token),
    )
    .await
    .unwrap();
    let text = dict_get(&result.raw, "body").unwrap();
    assert_eq!(text, &Value::Str("\u{fffd}\u{fffd}".to_string()));
}

#[tokio::test]
async fn a_secret_straddling_the_error_excerpts_own_cut_leaves_no_fragment_on_either_side() {
    // Issue #725: the scrub callback runs *before* `http_error_excerpt`
    // cuts the body to its own 500-character cap, so no part of a
    // secret -- not even a fragment that would otherwise land on
    // either side of the cut -- survives into `stderr`.
    const SECRET: &str = "circuitry-test-fragment-secret-725";
    let body = format!("{}{SECRET}{}", "a".repeat(490), "b".repeat(200));
    assert!(body.find(SECRET).unwrap() < 500);
    assert!(body.find(SECRET).unwrap() + SECRET.len() > 500);
    let response = format!(
        "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let addr = respond_once(Box::leak(response.into_bytes().into_boxed_slice()));
    let token = CancellationToken::new();
    let scrub = |s: &str| s.replace(SECRET, "[secret:api]");
    let result = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![("url", Value::Str(format!("http://{addr}/")))]),
        &ToolCall {
            timeout_seconds: 5,
            config: &NONE,
            token: &token,
            armed: false,
            secret_headers: &[],
            scrub: Some(&scrub),
            on_live: None,
            on_agent_live: None,
            agent_attempt: 1,
            agent_earlier_attempts: None,
            limited: false,
            confine_to: None,
            output_limit: None,
        },
    )
    .await
    .unwrap();
    let stderr = result.stderr.unwrap();
    assert!(!stderr.contains(SECRET), "{stderr}");
    // No four-character fragment from either side of the secret
    // survives either -- a weaker scrub that only matched the whole
    // value, applied after the cut split it, could still leak one.
    assert!(!stderr.contains(&SECRET[..4]), "{stderr}");
    assert!(!stderr.contains(&SECRET[SECRET.len() - 4..]), "{stderr}");
    assert!(stderr.contains("[secret:"), "{stderr}");
}

#[tokio::test]
async fn a_connection_refused_raises_the_wrapped_runtime_error() {
    let addr = closed_port();
    let token = CancellationToken::new();
    let url = format!("http://{addr}/");
    let err = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![("url", Value::Str(url.clone()))]),
        &call(&token),
    )
    .await
    .unwrap_err();
    assert!(
        err.message
            .starts_with(&format!("HTTP request to {url} failed:"))
    );
    assert_eq!(err.cause, electricity_tools::ErrorCause::NoReply);
}

#[tokio::test]
async fn a_connection_refused_never_names_a_password_in_the_url() {
    // `send_error_to_tool_error`'s own `original_url`
    // (what becomes `HTTP request to {url} failed: ...`) is redacted
    // the same way cof's `plugins/http.py` already redacts its own
    // `redact_request_url(url)`.
    let addr = closed_port();
    let token = CancellationToken::new();
    let url = format!("http://alice:s3cr3t@{addr}/");
    let err = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![("url", Value::Str(url))]),
        &call(&token),
    )
    .await
    .unwrap_err();
    assert!(!err.message.contains("alice"), "{}", err.message);
    assert!(!err.message.contains("s3cr3t"), "{}", err.message);
    assert!(
        err.message
            .starts_with(&format!("HTTP request to http://{addr}/ failed:"))
    );
}

#[tokio::test]
async fn a_connection_refused_never_names_a_password_hidden_behind_a_slash() {
    // `urlsplit`'s own netloc for this ends at the first `/`, so it
    // never sees the `@` that follows -- the rest of the password
    // must still never reach the connection-failure message (issue
    // #778).
    let addr = closed_port();
    let token = CancellationToken::new();
    let url = format!("http://{addr}/secret@elsewhere");
    let err = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![("url", Value::Str(url))]),
        &call(&token),
    )
    .await
    .unwrap_err();
    assert!(!err.message.contains("secret"), "{}", err.message);
    assert!(
        err.message
            .starts_with("HTTP request to http://elsewhere failed:")
    );
}

/// A `save_to_temp_dir`'s own directory, removed on `Drop` -- unlike a
/// bare `PathBuf`, nothing this file's own tests do with the returned
/// value leaves it behind afterward (issue #661's own fixed-cap
/// reasoning, applied to a test's own scratch directory rather than a
/// fake process).
struct TempDirGuard(std::path::PathBuf);

impl std::ops::Deref for TempDirGuard {
    type Target = std::path::Path;
    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}

impl AsRef<std::path::Path> for TempDirGuard {
    fn as_ref(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn save_to_temp_dir(name: &str) -> TempDirGuard {
    let dir = std::env::temp_dir().join(format!(
        "electricity-http-save-to-test-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    TempDirGuard(electricity_platform::paths::canonical(&dir).unwrap())
}

#[tokio::test]
async fn save_to_writes_the_body_and_reports_path_bytes_and_sha256() {
    let body = b"hello save_to";
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let full: Vec<u8> = [response.into_bytes(), body.to_vec()].concat();
    let full: &'static [u8] = Box::leak(full.into_boxed_slice());
    let addr = respond_once(full);
    let within = save_to_temp_dir("basic");

    let token = CancellationToken::new();
    let result = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{addr}/"))),
            ("save_to", Value::Str("out/a.bin".to_string())),
            ("within", Value::Str(within.display().to_string())),
        ]),
        &call(&token),
    )
    .await
    .unwrap();
    assert!(result.ok, "{:?}", result.stderr);

    let expected_path = within.join("out").join("a.bin");
    assert_eq!(
        dict_get(&result.value, "path"),
        Some(&Value::Str(expected_path.display().to_string()))
    );
    assert_eq!(
        dict_get(&result.value, "bytes"),
        Some(&Value::from(body.len() as i64))
    );
    let expected_sha256 = {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(body);
        format!("{:x}", hasher.finalize())
    };
    assert_eq!(
        dict_get(&result.value, "sha256"),
        Some(&Value::Str(expected_sha256))
    );
    assert_eq!(
        dict_get(&result.value, "content_type"),
        Some(&Value::Str("text/plain".to_string()))
    );
    assert_eq!(
        dict_get(&result.value, "status"),
        Some(&Value::from(200i64))
    );
    assert_eq!(dict_get(&result.raw, "body"), None);
    assert_eq!(std::fs::read(&expected_path).unwrap(), body);
}

#[tokio::test]
async fn save_to_streams_a_multi_chunk_body_without_buffering_it_whole() {
    // Big enough that hyper hands it to the client across several
    // frames over loopback (never one single read) -- a correctness
    // proof that the chunk-by-chunk hash/write in `send_hop` agrees
    // with the whole body, not a memory-usage measurement in itself.
    let body: Vec<u8> = (0..600_000usize).map(|i| (i % 251) as u8).collect();
    let response_head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    let full: Vec<u8> = [response_head.into_bytes(), body.clone()].concat();
    let full: &'static [u8] = Box::leak(full.into_boxed_slice());
    let addr = respond_once(full);
    let within = save_to_temp_dir("multi-chunk");

    let token = CancellationToken::new();
    let result = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{addr}/"))),
            ("save_to", Value::Str("big.bin".to_string())),
            ("within", Value::Str(within.display().to_string())),
            ("max_bytes", Value::from(10_000_000i64)),
        ]),
        &call(&token),
    )
    .await
    .unwrap();
    assert!(result.ok, "{:?}", result.stderr);
    assert_eq!(
        dict_get(&result.value, "bytes"),
        Some(&Value::from(body.len() as i64))
    );
    let expected_sha256 = {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(&body);
        format!("{:x}", hasher.finalize())
    };
    assert_eq!(
        dict_get(&result.value, "sha256"),
        Some(&Value::Str(expected_sha256))
    );
    assert_eq!(std::fs::read(within.join("big.bin")).unwrap(), body);
}

#[tokio::test]
async fn save_to_writes_nothing_on_a_non_2xx_status() {
    let body = b"not found";
    let response = format!(
        "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let full: Vec<u8> = [response.into_bytes(), body.to_vec()].concat();
    let full: &'static [u8] = Box::leak(full.into_boxed_slice());
    let addr = respond_once(full);
    let within = save_to_temp_dir("404");

    let token = CancellationToken::new();
    let result = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{addr}/"))),
            ("save_to", Value::Str("a.bin".to_string())),
            ("within", Value::Str(within.display().to_string())),
        ]),
        &call(&token),
    )
    .await
    .unwrap();
    assert!(!result.ok);
    assert_eq!(dict_get(&result.value, "path"), Some(&Value::None));
    assert_eq!(dict_get(&result.value, "bytes"), Some(&Value::from(0i64)));
    assert_eq!(dict_get(&result.value, "sha256"), Some(&Value::None));
    assert!(!within.join("a.bin").exists());
}

#[tokio::test]
async fn save_to_refuses_an_existing_file_without_overwrite_and_replaces_it_with() {
    let within = save_to_temp_dir("overwrite");
    let target = within.join("a.bin");
    std::fs::write(&target, b"old").unwrap();

    let body = b"new-body";
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let full: Vec<u8> = [response.clone().into_bytes(), body.to_vec()].concat();
    let full: &'static [u8] = Box::leak(full.into_boxed_slice());
    let addr = respond_once(full);
    let token = CancellationToken::new();
    let err = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{addr}/"))),
            ("save_to", Value::Str("a.bin".to_string())),
            ("within", Value::Str(within.display().to_string())),
        ]),
        &call(&token),
    )
    .await
    .unwrap_err();
    assert!(err.message.contains("already exists"));
    assert_eq!(std::fs::read(&target).unwrap(), b"old");

    let full2: Vec<u8> = [response.into_bytes(), body.to_vec()].concat();
    let full2: &'static [u8] = Box::leak(full2.into_boxed_slice());
    let addr2 = respond_once(full2);
    let result = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{addr2}/"))),
            ("save_to", Value::Str("a.bin".to_string())),
            ("within", Value::Str(within.display().to_string())),
            ("overwrite", Value::Bool(true)),
        ]),
        &call(&token),
    )
    .await
    .unwrap();
    assert!(result.ok, "{:?}", result.stderr);
    assert_eq!(std::fs::read(&target).unwrap(), body);
}

#[tokio::test]
async fn save_to_max_bytes_true_is_rejected_not_coerced_to_one() {
    let within = save_to_temp_dir("max-bytes-bool");
    let token = CancellationToken::new();
    let err = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{}/", closed_port()))),
            ("save_to", Value::Str("a.bin".to_string())),
            ("within", Value::Str(within.display().to_string())),
            ("max_bytes", Value::Bool(true)),
        ]),
        &call(&token),
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.message,
        "HttpPlugin: params['max_bytes'] must be a positive integer, got True."
    );
}

#[tokio::test]
async fn save_to_max_bytes_with_a_leading_sign_is_rejected() {
    let within = save_to_temp_dir("max-bytes-sign");
    let token = CancellationToken::new();
    let err = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{}/", closed_port()))),
            ("save_to", Value::Str("a.bin".to_string())),
            ("within", Value::Str(within.display().to_string())),
            ("max_bytes", Value::Str("+5".to_string())),
        ]),
        &call(&token),
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.message,
        "HttpPlugin: params['max_bytes'] must be a positive integer, got '+5'."
    );
}

#[tokio::test]
async fn save_to_over_max_bytes_fails_and_leaves_no_file() {
    let body = b"0123456789";
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let full: Vec<u8> = [response.into_bytes(), body.to_vec()].concat();
    let full: &'static [u8] = Box::leak(full.into_boxed_slice());
    let addr = respond_once(full);
    let within = save_to_temp_dir("max-bytes");

    let token = CancellationToken::new();
    let err = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{addr}/"))),
            ("save_to", Value::Str("a.bin".to_string())),
            ("within", Value::Str(within.display().to_string())),
            ("max_bytes", Value::from(5i64)),
        ]),
        &call(&token),
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.message,
        "HttpPlugin: the response body is 10 bytes, over max_bytes (5); nothing was saved."
    );
    assert!(!within.join("a.bin").exists());
    assert_eq!(
        std::fs::read_dir(&within).unwrap().count(),
        0,
        "no partial/temp file left behind"
    );
}

#[tokio::test]
async fn save_to_over_max_bytes_with_no_content_length_fails_mid_stream_and_leaves_no_file() {
    // No `Content-Length` (so nothing to check up front, unlike the
    // test above): the cap is only discovered once the running total
    // actually passes it, mid-stream -- cof's own text for that case
    // has no byte count in it at all.
    let body = b"0123456789";
    let response = format!(
        "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{}",
        String::from_utf8_lossy(body)
    );
    let addr = respond_once(Box::leak(response.into_bytes().into_boxed_slice()));
    let within = save_to_temp_dir("max-bytes-no-length");

    let token = CancellationToken::new();
    let err = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{addr}/"))),
            ("save_to", Value::Str("a.bin".to_string())),
            ("within", Value::Str(within.display().to_string())),
            ("max_bytes", Value::from(5i64)),
        ]),
        &call(&token),
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.message,
        "HttpPlugin: the response body is over max_bytes (5); nothing was saved."
    );
    assert!(!within.join("a.bin").exists());
    assert_eq!(
        std::fs::read_dir(&within).unwrap().count(),
        0,
        "no partial/temp file left behind"
    );
}

#[tokio::test]
async fn save_to_refuses_an_absolute_path() {
    let token = CancellationToken::new();
    let err = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{}/", closed_port()))),
            ("save_to", Value::Str("/etc/passwd".to_string())),
        ]),
        &call(&token),
    )
    .await
    .unwrap_err();
    assert!(err.message.contains("must be a relative path"));
}

#[tokio::test]
async fn save_to_refuses_escaping_within_via_dot_dot() {
    let within = save_to_temp_dir("escape");
    let token = CancellationToken::new();
    let err = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{}/", closed_port()))),
            ("save_to", Value::Str("../escaped.bin".to_string())),
            ("within", Value::Str(within.display().to_string())),
        ]),
        &call(&token),
    )
    .await
    .unwrap_err();
    assert!(err.message.contains("resolves outside"));
}

#[tokio::test]
async fn save_to_a_dot_dot_that_cancels_out_still_lands_inside_within() {
    let body = b"hello";
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let full: Vec<u8> = [response.into_bytes(), body.to_vec()].concat();
    let full: &'static [u8] = Box::leak(full.into_boxed_slice());
    let addr = respond_once(full);
    let within = save_to_temp_dir("dot-dot-cancels-out");

    let token = CancellationToken::new();
    let result = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{addr}/"))),
            ("save_to", Value::Str("a/../b.bin".to_string())),
            ("within", Value::Str(within.display().to_string())),
        ]),
        &call(&token),
    )
    .await
    .unwrap();
    assert!(result.ok, "{:?}", result.stderr);
    assert_eq!(std::fs::read(within.join("b.bin")).unwrap(), body);
    assert!(!within.join("a").exists(), "no stray 'a' directory");
}

#[tokio::test]
async fn save_to_a_trailing_dot_component_is_refused() {
    let token = CancellationToken::new();
    let within = save_to_temp_dir("trailing-dot");
    let err = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{}/", closed_port()))),
            ("save_to", Value::Str("out/.".to_string())),
            ("within", Value::Str(within.display().to_string())),
        ]),
        &call(&token),
    )
    .await
    .unwrap_err();
    assert!(
        err.message.contains("does not name a file"),
        "{}",
        err.message
    );
}

#[tokio::test]
async fn save_to_through_a_symlinked_directory_inside_within_saves_at_the_resolved_path() {
    let within = save_to_temp_dir("symlink-inside");
    let real_dir = within.join("real");
    std::fs::create_dir(&real_dir).unwrap();
    symlink(&real_dir, &within.join("link"));

    let body = b"via a symlink";
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let full: Vec<u8> = [response.into_bytes(), body.to_vec()].concat();
    let full: &'static [u8] = Box::leak(full.into_boxed_slice());
    let addr = respond_once(full);

    let token = CancellationToken::new();
    let result = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{addr}/"))),
            ("save_to", Value::Str("link/c.bin".to_string())),
            ("within", Value::Str(within.display().to_string())),
        ]),
        &call(&token),
    )
    .await
    .unwrap();
    assert!(result.ok, "{:?}", result.stderr);
    assert_eq!(std::fs::read(real_dir.join("c.bin")).unwrap(), body);
}

#[tokio::test]
async fn save_to_through_a_symlink_leading_outside_within_is_refused_before_any_request() {
    let within = save_to_temp_dir("symlink-outside-within");
    let outside = save_to_temp_dir("symlink-outside-target");
    symlink(&outside, &within.join("link"));

    let token = CancellationToken::new();
    let err = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![
            ("url", Value::Str(format!("http://{}/", closed_port()))),
            ("save_to", Value::Str("link/c.bin".to_string())),
            ("within", Value::Str(within.display().to_string())),
        ]),
        &call(&token),
    )
    .await
    .unwrap_err();
    assert!(err.message.contains("resolves outside"), "{}", err.message);
}

/// A file's stream, a device, and names that Windows would read as another one.
#[cfg(windows)] // Elsewhere they are names like any other.
#[tokio::test]
async fn save_to_refuses_a_name_that_windows_takes_for_something_else() {
    let within = save_to_temp_dir("strange-names");
    std::fs::write(within.join("x.bin"), "as it was").unwrap();
    for name in [
        "x.bin:stream",
        "new.bin:stream",
        "NUL",
        "nul.bin",
        "sub/COM1",
        "x.bin.",
        "x.bin ",
        "sub./x.bin",
    ] {
        let token = CancellationToken::new();
        let err = ToolPlugin::execute(
            &electricity_tools::http::HttpPlugin,
            params(vec![
                ("url", Value::Str(format!("http://{}/", closed_port()))),
                ("save_to", Value::Str(name.to_string())),
                ("within", Value::Str(within.display().to_string())),
                ("overwrite", Value::Bool(true)),
            ]),
            &call(&token),
        )
        .await
        .unwrap_err();
        assert!(
            err.message.contains("resolves outside"),
            "{name}: {}",
            err.message
        );
    }
    let left: Vec<_> = std::fs::read_dir(&*within)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["x.bin"]);
    assert_eq!(std::fs::read(within.join("x.bin")).unwrap(), b"as it was");
}

#[tokio::test]
async fn a_blank_url_is_a_value_error() {
    let token = CancellationToken::new();
    let err = ToolPlugin::execute(
        &electricity_tools::http::HttpPlugin,
        params(vec![("url", Value::Str("   ".to_string()))]),
        &call(&token),
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.message,
        "HttpPlugin requires params['url'] as a non-empty string."
    );
}

#[test]
fn check_is_trivially_ok() {
    let check: CheckResult = electricity_tools::http::HttpPlugin.check();
    assert!(check.ok);
}

/// A loopback address nothing answers: port 1, which nothing listens on in
/// CI or on a developer machine, and which is below the ephemeral range,
/// so a parallel test binding `127.0.0.1:0` is never handed it. Binding
/// `127.0.0.1:0` and dropping the listener freed a port that a parallel
/// test's mock server could take and answer instead. (A bound socket that
/// never listens isn't portable: macOS lets a connect to it time out
/// rather than refusing it.)
fn closed_port() -> std::net::SocketAddr {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 1));
    assert!(
        std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(2)).is_err(),
        "127.0.0.1:1 accepts connections on this machine; these tests need it closed"
    );
    addr
}
