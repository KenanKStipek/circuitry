//! `curl_support.py::run_curl`, ported to electricity's shared HTTP
//! client -- the one request path every real provider adapter in this
//! crate shares (issue #503's scope table). electricity never runs a
//! `curl` binary: this module sends the request itself, through
//! [`electricity_tools::http_client::send`], and reproduces what
//! Circuitry observably does with curl's own result -- the header
//! set on the wire, Circuitry's own proxy convention (issue #778,
//! shared with the `http` tool via `electricity_tools::http_client::
//! resolve_proxy_checked`, never curl's own environment reading), its
//! `--max-time` as one total deadline, its exit-code mapping, and
//! `run_tracked(text=True)`'s own strict-UTF-8/universal-newline body
//! decode.
//!
//! What this module does *not* do: build the provider-specific
//! request body, interpret a successful JSON response, or choose a
//! hint for a failed one -- that is each adapter's own job (`ollama`,
//! `openai_compat`, `openai`, `anthropic`, `replicate`, `watsonx`),
//! exactly as it is `curl_failure_message`'s own caller's job in the
//! Python reference. This module's own output, [`CurlOutcome`], is
//! deliberately shaped like Python's `subprocess.CompletedProcess`
//! (`returncode`/`stdout`/`stderr`) so every adapter's own curl-exit
//! branches port directly off `curl_support.py`'s own `if proc.
//! returncode != 0:` shape.
//!
//! Cancellation belongs to the caller (issue #498): it races the whole `generate()` call
//! (which runs through this module) against its own cancellation
//! token and drops the future to abort -- dropping the future this
//! module returns drops the `send` future inside it, which is what
//! actually closes the socket (`http_client`'s own `AbortOnDrop`).
//! This module itself never polls a token.

use crate::reply_limit::ReplyLimit;
use electricity_tools::http_client::{
    self, ConnectKind, ConnectTarget, HttpClient, ProxyTarget, RawRequest, Scheme, SendError,
    TimeoutModel,
};
use std::time::Duration;

/// `subprocess.CompletedProcess[str]`'s own three fields, the shape
/// every adapter's own curl-exit branch reads -- `returncode == 0` is
/// success, matching `curl_support.run_curl`'s own caller convention
/// exactly (`if proc.returncode != 0: ...`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurlOutcome {
    pub returncode: i32,
    pub stdout: String,
    pub stderr: String,
    /// The HTTP status, when the request reached a response and
    /// *returncode* is 22 -- electricity's own replacement for
    /// Python's own `_CURL_STATUS_RE` scrape of curl's stderr text
    /// (`classify_curl_exit`): the same information, read directly off
    /// the response rather than re-parsed out of a message this crate
    /// synthesizes itself.
    pub status: Option<u16>,
    /// The response's own `Retry-After` header, verbatim, when the
    /// request reached a response that carried one -- Python's own
    /// `extract_retry_after` reads this off curl's `--write-out`
    /// capture; electricity has the real response headers already, so
    /// it reads it directly instead.
    pub retry_after: Option<String>,
}

/// A failure raised *before* [`CurlOutcome`] exists at all --
/// `curl_support.py`'s own pre-flight `ValueError`s (a forbidden
/// control character, an oversized `--config` write) and
/// `run_tracked(text=True)`'s own strict-decode `UnicodeDecodeError`,
/// which happens *before* Python's own `if proc.returncode != 0:`
/// check ever runs, regardless of the HTTP status. Neither is
/// retryable (issue #503's own "Retry classification" section).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportFailure {
    /// `ValueError`'s own text, verbatim.
    Validation(String),
    /// `UnicodeDecodeError`'s own text, verbatim.
    InvalidUtf8(String),
}

impl std::fmt::Display for TransportFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TransportFailure::Validation(text) | TransportFailure::InvalidUtf8(text) => {
                write!(f, "{text}")
            }
        }
    }
}

/// curl's config-file write, `_curl_config_file`'s own forbidden
/// characters -- a bare CR, LF or NUL would end the line early inside
/// electricity's own in-process equivalent, exactly as it would in a
/// real `--config` file; electricity never writes one, but a value
/// containing one of these is refused all the same, by location, so
/// the security property (an operator-controlled value can't inject a
/// second curl option) stays identical whether or not a real config
/// file is in the picture.
const FORBIDDEN_CONFIG_CHARS: [char; 3] = ['\r', '\n', '\0'];

/// `curl_support.py::_MAX_CONFIG_BYTES` -- comfortably under the
/// smallest common pipe buffer size a real `--config` write would
/// block on.
const MAX_CONFIG_BYTES: usize = 60_000;

fn validate_no_control_chars(value: &str, label: &str) -> Result<(), TransportFailure> {
    if value.chars().any(|c| FORBIDDEN_CONFIG_CHARS.contains(&c)) {
        return Err(TransportFailure::Validation(format!(
            "{label} contains a forbidden control character"
        )));
    }
    Ok(())
}

/// `_escape_config_value` -- curl's own double-quoted config value
/// escaping, `\` and `"` only.
fn escape_config_value(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// `_curl_config_file`'s own byte count, for the size check only --
/// electricity never actually writes this text anywhere. *proxy_url*
/// is the raw text `_curl_config_file`'s own `proxy =`/`noproxy =`
/// line(s) would carry -- cof writes one or the other on *every*
/// call, proxy configured or not, so this must too (issue #778).
fn curl_config_bytes(url: &str, headers: &[(String, String)], proxy_url: Option<&str>) -> usize {
    let mut text = format!("url = \"{}\"\n", escape_config_value(url));
    for (name, value) in headers {
        text.push_str(&format!(
            "header = \"{name}: {}\"\n",
            escape_config_value(value)
        ));
    }
    match proxy_url {
        Some(value) => {
            text.push_str(&format!("proxy = \"{}\"\n", escape_config_value(value)));
            text.push_str("noproxy = \"\"\n");
        }
        None => text.push_str("noproxy = \"*\"\n"),
    }
    text.len()
}

fn validate_request(
    url: &str,
    headers: &[(String, String)],
    proxy_url: Option<&str>,
) -> Result<(), TransportFailure> {
    validate_no_control_chars(url, "url")?;
    for (name, value) in headers {
        validate_no_control_chars(name, "header name")?;
        validate_no_control_chars(value, "header value")?;
    }
    let config_bytes = curl_config_bytes(url, headers, proxy_url);
    if config_bytes > MAX_CONFIG_BYTES {
        return Err(TransportFailure::Validation(format!(
            "url + headers are {config_bytes} bytes, over the {MAX_CONFIG_BYTES}-byte limit \
             for a single curl --config write"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------
// A minimal `url = "scheme://[user:pass@]host[:port][/path][?query]"`
// splitter -- electricity's own equivalent of what curl itself parses
// out of the `--config` file's `url =` line; narrower than
// `urllib.parse.urlsplit` (no fragment, no relative references) since
// every URL this module ever sees is already absolute (an adapter's
// own `base_url.rstrip('/') + path`).
// ---------------------------------------------------------------------

pub(crate) struct ParsedUrl {
    pub(crate) scheme: String,
    pub(crate) userinfo: Option<(String, String)>,
    pub(crate) host: String,
    pub(crate) port: Option<u16>,
    pub(crate) target: String,
}

pub(crate) fn default_port(scheme: &str) -> u16 {
    if scheme == "https" { 443 } else { 80 }
}

/// A URL for use in electricity's own refusal text -- never the raw
/// value, which can carry userinfo or a credential-looking query
/// parameter from a misconfigured `base_url`/proxy: the same one
/// function -- [`electricity_tools::http_conventions::redact_request_
/// url`] -- every other refusal/warning/event/state/hint text that
/// names a request URL on either engine uses, applied here too since
/// these errors happen *before* a [`CurlOutcome`] exists at all and so
/// never reach [`crate::curl_text::curl_failure_message`].
pub(crate) fn redact_url_for_error(url: &str) -> String {
    electricity_tools::http_conventions::redact_request_url(url)
}

pub(crate) fn parse_url(url: &str) -> Result<ParsedUrl, TransportFailure> {
    // curl's own convention, same as a proxy value
    // ([`resolve_curl_proxy_from`]): a URL with no `scheme://` prefix
    // (a configured `base_url` of `localhost:11434`, say) defaults to
    // `http://` rather than being refused -- confirmed directly
    // against a real curl invocation with a schemeless `--config`
    // `url =` line.
    let normalized = if url.contains("://") {
        std::borrow::Cow::Borrowed(url)
    } else {
        std::borrow::Cow::Owned(format!("http://{url}"))
    };
    let (scheme, rest) = normalized
        .split_once("://")
        .expect("normalized always contains \"://\"");
    let scheme = scheme.to_ascii_lowercase();
    // Refused before any I/O, the same way the `http` tool refuses a
    // non-http(s) `base_url` -- one shared check, one shared text.
    electricity_tools::http_conventions::check_scheme(&scheme, &normalized, &["http", "https"])
        .map_err(TransportFailure::Validation)?;
    // The authority ends at `/`, `?` or `#` (issue #778) -- a bare
    // fragment with no path/query of its own (`http://h:80#x`) must
    // not be read as part of the port.
    let split_at = rest.find(['/', '?', '#']);
    let (authority, path_and_query) = match split_at {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let target = if path_and_query.is_empty() {
        "/".to_string()
    } else if path_and_query.starts_with('?') {
        format!("/{path_and_query}")
    } else {
        path_and_query.to_string()
    };
    let (userinfo_raw, hostport) = match authority.rfind('@') {
        Some(idx) => (Some(&authority[..idx]), &authority[idx + 1..]),
        None => (None, authority),
    };
    // curl (and the `http` tool's own `split_proxy_url`) percent-
    // decodes userinfo before using it -- whether it names the
    // request's own credentials or a proxy's (issue #778).
    let userinfo = userinfo_raw.map(|raw| match raw.split_once(':') {
        Some((user, pass)) => (
            electricity_tools::http::http_url::unquote(user),
            electricity_tools::http::http_url::unquote(pass),
        ),
        None => (
            electricity_tools::http::http_url::unquote(raw),
            String::new(),
        ),
    });
    // The port is parsed strictly -- a value `u16::parse` would
    // reject outright (`99999`) used to silently fall back to the
    // scheme's own default port instead of being refused. *authority*
    // (userinfo still attached, when present), never *hostport* --
    // `strict_port` needs the whole authority to tell a genuine
    // userinfo apart from a password hidden behind the authority's
    // own `/`/`?`/`#` boundary (issue #778).
    let port = electricity_tools::http_conventions::strict_port(authority, &normalized)
        .map_err(TransportFailure::Validation)?;
    let host = if let Some(rest) = hostport.strip_prefix('[') {
        match rest.split_once(']') {
            Some((addr, _)) => addr.to_string(),
            None => hostport.to_string(),
        }
    } else {
        match hostport.rfind(':') {
            Some(idx) => hostport[..idx].to_string(),
            None => hostport.to_string(),
        }
    };
    if host.is_empty() {
        return Err(TransportFailure::Validation(format!(
            "electricity: unsupported URL: {}",
            redact_url_for_error(&normalized)
        )));
    }
    Ok(ParsedUrl {
        scheme,
        userinfo,
        host,
        port,
        target,
    })
}

// ---------------------------------------------------------------------
// Circuitry's own proxy rule (issue #778) -- one resolver,
// `electricity_tools::http_client::resolve_proxy_checked`, shared with
// the `http` tool rather than a second, separate copy of the
// convention kept here.
// ---------------------------------------------------------------------

/// The real process environment, read once per request -- the public
/// entry point every adapter call uses; [`resolve_curl_proxy_from`]
/// below is the pure, test-driven form.
pub(crate) fn resolve_curl_proxy(
    scheme: &str,
    host: &str,
    port: Option<u16>,
) -> Result<Option<ProxyTarget>, TransportFailure> {
    let env = electricity_tools::http_client::environment();
    resolve_curl_proxy_from(scheme, host, port, &env)
}

/// The extra headers curl itself sends for a plain (non-CONNECT)
/// proxied `http` request: `Proxy-Authorization` (built from the
/// proxy URL's own userinfo, exactly the way the request URL's own
/// userinfo becomes `Authorization`) and `Proxy-Connection: Keep-
/// Alive`. Neither is ever sent for an `https` request, which tunnels
/// through `CONNECT` instead -- a tunneled request sends its own
/// `basic_auth` on the `CONNECT` line itself (`http_client::send`'s
/// own doc comment on [`ProxyTarget::basic_auth`]), and has no proxy-
/// facing keep-alive of its own. A pure function, not inlined at its
/// one call site, so a unit test can check it directly without going
/// through [`resolve_curl_proxy`]'s own real-environment read (issue
/// #778 step 7: this crate reproduces what curl observably puts on
/// the wire, not merely what Circuitry's own adapter code configured).
pub(crate) fn proxy_wire_headers(
    proxy: &Option<ProxyTarget>,
    scheme: Scheme,
) -> Vec<(String, String)> {
    if scheme != Scheme::Http {
        return Vec::new();
    }
    let Some(proxy) = proxy else {
        return Vec::new();
    };
    let mut headers = Vec::new();
    if let Some(basic_auth) = &proxy.basic_auth {
        headers.push((
            "Proxy-Authorization".to_string(),
            format!("Basic {basic_auth}"),
        ));
    }
    headers.push(("Proxy-Connection".to_string(), "Keep-Alive".to_string()));
    headers
}

/// [`proxy_wire_headers`], minus `Proxy-Connection: Keep-Alive` --
/// cyberdiner's own wire headers must match cof's exactly (issue
/// #778): cof's cyberdiner sends a plain (non-CONNECT) proxied request
/// through urllib, which (unlike curl) never adds that header on its
/// own.
pub(crate) fn cyberdiner_proxy_headers(
    proxy: &Option<ProxyTarget>,
    scheme: Scheme,
) -> Vec<(String, String)> {
    proxy_wire_headers(proxy, scheme)
        .into_iter()
        .filter(|(name, _)| !name.eq_ignore_ascii_case("Proxy-Connection"))
        .collect()
}

/// The raw proxy URL text [`electricity_tools::http_client::
/// resolve_proxy_checked_with_port`] itself resolves for
/// *scheme*/*host*(:*port*) -- never [`ProxyTarget`]'s own parsed
/// form, which [`resolve_curl_proxy`] already decodes userinfo out of
/// for `basic_auth`. Used only for the `--config` byte count check
/// ([`curl_config_bytes`]), which (like cof's own `_curl_config_file`)
/// counts the `proxy =`/`noproxy =` line(s) it would write, not the
/// request's own parsed proxy target (issue #778).
fn resolve_curl_proxy_url_text(
    scheme: &str,
    host: &str,
    port: Option<u16>,
) -> Result<Option<String>, TransportFailure> {
    let env = electricity_tools::http_client::environment();
    electricity_tools::http_client::resolve_proxy_checked_with_port(scheme, host, port, &env)
        .map_err(TransportFailure::Validation)
}

fn resolve_curl_proxy_from(
    scheme: &str,
    host: &str,
    port: Option<u16>,
    env: &[(String, String)],
) -> Result<Option<ProxyTarget>, TransportFailure> {
    let Some(value) =
        electricity_tools::http_client::resolve_proxy_checked_with_port(scheme, host, port, env)
            .map_err(TransportFailure::Validation)?
    else {
        return Ok(None);
    };
    let parsed = parse_url(&value)?;
    let port = parsed.port.unwrap_or_else(|| default_port(&parsed.scheme));
    let basic_auth = parsed.userinfo.map(|(user, password)| {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"))
    });
    Ok(Some(ProxyTarget {
        host: parsed.host,
        port,
        basic_auth,
    }))
}

// ---------------------------------------------------------------------
// Body decoding: `run_tracked(text=True)`'s own strict UTF-8 decode
// with universal newlines.
// ---------------------------------------------------------------------

fn unicode_decode_error_text(bytes: &[u8], err: std::str::Utf8Error) -> String {
    let pos = err.valid_up_to();
    let byte = bytes[pos];
    let reason = match err.error_len() {
        None => "unexpected end of data",
        Some(_) if (0x80..=0xC1).contains(&byte) || byte >= 0xF5 => "invalid start byte",
        Some(_) => "invalid continuation byte",
    };
    format!("'utf-8' codec can't decode byte 0x{byte:02x} in position {pos}: {reason}")
}

/// `text=True`'s own universal-newline translation, applied *after* a
/// successful decode: `\r\n` and a lone `\r` both become `\n`.
fn translate_universal_newlines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

fn decode_curl_text(bytes: &[u8]) -> Result<String, TransportFailure> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok(translate_universal_newlines(text)),
        Err(err) => Err(TransportFailure::InvalidUtf8(unicode_decode_error_text(
            bytes, err,
        ))),
    }
}

// ---------------------------------------------------------------------
// curl's own exit-code mapping (issue #503's own table).
// ---------------------------------------------------------------------

fn connect_kind_exit(kind: ConnectKind) -> i32 {
    match kind {
        ConnectKind::Dns => 6,
        ConnectKind::Refused | ConnectKind::Other => 7,
        ConnectKind::Timeout => 28,
        ConnectKind::TlsHandshake => 35,
        ConnectKind::TlsCertificate => 60,
    }
}

/// What ends a request of [`run_curl`]: a [`ReplyLimit`] for a call to a
/// model, a number of seconds for any other.
#[derive(Debug, Clone, Copy)]
pub enum TimeLimit<'a> {
    Seconds(u32),
    Reply(&'a ReplyLimit),
}

impl From<u32> for TimeLimit<'_> {
    fn from(seconds: u32) -> Self {
        TimeLimit::Seconds(seconds)
    }
}

impl<'a> From<&'a ReplyLimit> for TimeLimit<'a> {
    fn from(limit: &'a ReplyLimit) -> Self {
        TimeLimit::Reply(limit)
    }
}

impl TimeLimit<'_> {
    /// curl's own `--max-time`, one total deadline (`0` means no limit), or
    /// what *self*'s [`ReplyLimit`] says.
    fn timeout_model(self) -> TimeoutModel {
        match self {
            TimeLimit::Seconds(0) => TimeoutModel::Total(Duration::from_secs(u32::MAX as u64)),
            TimeLimit::Seconds(seconds) => {
                TimeoutModel::Total(Duration::from_secs(u64::from(seconds)))
            }
            TimeLimit::Reply(limit) => limit.timeout_model(),
        }
    }

    /// *outcome*, or, when a [`ReplyLimit`] is what ended the call, the same
    /// in its words (`curl_support.py::_ended_by_limit`). What had come is
    /// left out, since an error shows a body in place of the reason.
    fn in_words(self, mut outcome: CurlOutcome) -> CurlOutcome {
        if let (28, TimeLimit::Reply(limit)) = (outcome.returncode, self) {
            let words = limit.words(outcome.stdout.is_empty());
            outcome.stdout = String::new();
            outcome.stderr = format!("curl: (28) {words}");
        }
        outcome
    }
}

fn send_error_outcome(err: SendError) -> CurlOutcome {
    let (code, text) = match err {
        SendError::Connect { kind, text } => (connect_kind_exit(kind), text),
        SendError::Timeout => (28, "Operation timed out".to_string()),
        SendError::RemoteDisconnected => (52, "Empty reply from server".to_string()),
        SendError::IncompleteRead { read, expected } => (
            18,
            format!("transfer closed with {expected} bytes remaining to read (got {read})"),
        ),
        SendError::Other(text) => (2, text),
        // Never actually reached: only `http.rs`'s own `save_to`
        // dispatch ever builds a `BodySink`. Kept here only so this
        // match stays exhaustive.
        SendError::BodyOverCap { declared } => (2, format!("{declared:?}")),
        SendError::Sink(text) => (2, text),
    };
    CurlOutcome {
        returncode: code,
        stdout: String::new(),
        stderr: format!("curl: ({code}) {text}"),
        status: None,
        retry_after: None,
    }
}

/// A body-phase failure recorded on an otherwise-successful response
/// ([`http_client::RawResponse::body_error`]) -- always a failure
/// that happened *after* the response began, so it maps to curl's own
/// "after the response began" exits (56/18), never 52 (issue #503's
/// own table: 52 is "closed before any response", only ever reachable
/// as the outer [`SendError`] above, never through this path).
///
/// *partial_body* ([`http_client::RawResponse::partial_body`]) is
/// never empty on this path unless the connection genuinely dropped
/// before a single byte of the body arrived -- real curl keeps
/// writing to stdout as bytes arrive, so whatever it received before
/// the connection died is still there when it exits nonzero (issue
/// #515: the prior version of this function always
/// discarded it, matching `http_client`'s own urllib-parity clearing
/// of [`http_client::RawResponse::body`] instead -- correct for the
/// `http` *tool*, wrong for a curl-shelling adapter). A partial
/// multi-byte UTF-8 sequence cut off mid-codepoint is decoded lossily
/// here rather than raised as its own failure: it is only ever used
/// as an error message's own *detail* text (`curl_text::
/// parse_error_body`), never parsed as the success path's JSON.
fn body_error_outcome(err: SendError, partial_body: &[u8]) -> CurlOutcome {
    let (code, text) = match err {
        SendError::IncompleteRead { read, expected } => (
            18,
            format!("transfer closed with {expected} bytes remaining to read (got {read})"),
        ),
        SendError::RemoteDisconnected => (56, "Recv failure: Connection reset by peer".to_string()),
        SendError::Timeout => (28, "Operation timed out".to_string()),
        SendError::Connect { kind, text } => (connect_kind_exit(kind), text),
        SendError::Other(text) => (2, text),
        // Never actually reached (same reasoning as `send_error_outcome`
        // above).
        SendError::BodyOverCap { declared } => (2, format!("{declared:?}")),
        SendError::Sink(text) => (2, text),
    };
    CurlOutcome {
        returncode: code,
        stdout: translate_universal_newlines(&String::from_utf8_lossy(partial_body)),
        stderr: format!("curl: ({code}) {text}"),
        status: None,
        retry_after: None,
    }
}

/// curl exit codes a failed request can retry on (`adapters/_retry.py::
/// RETRYABLE_CURL_EXIT_CODES`) -- shared here so every adapter's own
/// retry-info construction reads the same set this module's own exit
/// mapping produces, rather than re-listing it. Includes 18 (a
/// premature EOF partway through the body, fewer bytes delivered than
/// promised): this transport can reach it today on a non-streaming
/// request too (`a_short_body_against_content_length_maps_to_exit_18`),
/// and the Python engine's own set must stay exactly in step (#674).
pub fn is_retryable_exit(returncode: i32) -> bool {
    matches!(returncode, 6 | 7 | 18 | 28 | 35 | 52 | 56)
}

// ---------------------------------------------------------------------
// The shared request path.
// ---------------------------------------------------------------------

/// One header electricity itself adds, title-cased the way curl's own
/// request line is (the mock harness compares headers by name,
/// case-insensitively, so casing on the wire is cosmetic only).
pub(crate) fn host_header_value(host: &str, port: u16, scheme: &str) -> String {
    if port == default_port(scheme) {
        host.to_string()
    } else {
        format!("{host}:{port}")
    }
}

/// Sends one curl-equivalent request: *url* and *headers* are exactly
/// what an adapter would have handed `curl_support.run_curl` (the
/// adapter's own headers, Bearer/API-key included -- never `Host`/
/// `Accept`/`Content-Length`/`User-Agent`, which this function adds
/// itself, matching curl's own behaviour); *body*, when present,
/// implies `POST` the same way curl's own `--data-binary` does (curl
/// has no explicit `-X` from any caller in this crate: every request
/// either carries a body and is a `POST`, or carries none and is a
/// `GET`).
/// *url*/*headers*/*body* turned into the [`ConnectTarget`]/[`RawRequest`]
/// pair [`run_curl`] and [`run_curl_streaming`] both send -- every
/// header electricity itself adds (`Host`, `Accept`, a URL-userinfo
/// `Authorization`, `Content-Length`, `User-Agent`), in that order,
/// then *headers* verbatim.
fn prepare_request(
    url: &str,
    headers: &[(String, String)],
    body: Option<&str>,
) -> Result<(ConnectTarget, RawRequest), TransportFailure> {
    // Scheme and port checked first, matching
    // `curl_support.py::_build_config_and_cmd`'s own order
    // (`http_conventions.check_url` before the config, including its
    // own control-character/size checks, is ever built) (issue #778).
    let parsed = parse_url(url)?;
    let port = parsed.port.unwrap_or_else(|| default_port(&parsed.scheme));
    let proxy = resolve_curl_proxy(&parsed.scheme, &parsed.host, parsed.port)?;
    let proxy_url_text = resolve_curl_proxy_url_text(&parsed.scheme, &parsed.host, parsed.port)?;
    validate_request(url, headers, proxy_url_text.as_deref())?;
    let scheme_enum = if parsed.scheme == "https" {
        Scheme::Https
    } else {
        Scheme::Http
    };

    let mut wire_headers: Vec<(String, String)> = Vec::new();
    wire_headers.push((
        "Host".to_string(),
        host_header_value(&parsed.host, port, &parsed.scheme),
    ));
    wire_headers.push(("Accept".to_string(), "*/*".to_string()));
    let has_authorization = headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("authorization"));
    if !has_authorization {
        if let Some((user, password)) = &parsed.userinfo {
            use base64::Engine;
            let creds =
                base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
            wire_headers.push(("Authorization".to_string(), format!("Basic {creds}")));
        }
    }
    for (name, value) in headers {
        wire_headers.push((name.clone(), value.clone()));
    }
    if let Some(body) = body {
        wire_headers.push(("Content-Length".to_string(), body.len().to_string()));
    }
    wire_headers.push((
        "User-Agent".to_string(),
        format!("electricity/{}", env!("CARGO_PKG_VERSION")),
    ));
    wire_headers.extend(proxy_wire_headers(&proxy, scheme_enum));

    let wire_target = match (&proxy, scheme_enum) {
        (Some(_), Scheme::Http) => {
            let host_display = host_header_value(&parsed.host, port, &parsed.scheme);
            format!("{}://{}{}", parsed.scheme, host_display, parsed.target)
        }
        _ => parsed.target.clone(),
    };

    let connect_target = ConnectTarget {
        scheme: scheme_enum,
        host: parsed.host.clone(),
        port,
        proxy,
    };
    let raw_request = RawRequest {
        method: if body.is_some() { "POST" } else { "GET" }.to_string(),
        target: wire_target,
        headers: wire_headers,
        body: body.map(|b| b.as_bytes().to_vec()),
    };
    Ok((connect_target, raw_request))
}

/// [`http_client::RawResponse`] turned into a [`CurlOutcome`] -- the
/// one place both [`run_curl`] and [`run_curl_streaming`] turn a
/// completed response into curl's own exit-code/stdout/stderr shape,
/// so the two can't drift on what counts as success, a 4xx/5xx, or a
/// body-phase failure.
fn response_outcome(response: http_client::RawResponse) -> Result<CurlOutcome, TransportFailure> {
    let retry_after = response
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("retry-after"))
        .map(|(_, value)| value.clone());
    if let Some(err) = response.body_error {
        let mut outcome = body_error_outcome(err, &response.partial_body);
        outcome.retry_after = retry_after;
        return Ok(outcome);
    }
    let stdout = decode_curl_text(&response.body)?;
    if response.status >= 400 {
        Ok(CurlOutcome {
            returncode: 22,
            stdout,
            stderr: format!(
                "curl: (22) The requested URL returned error: {}",
                response.status
            ),
            status: Some(response.status),
            retry_after,
        })
    } else {
        Ok(CurlOutcome {
            returncode: 0,
            stdout,
            stderr: String::new(),
            status: None,
            retry_after,
        })
    }
}

pub async fn run_curl(
    url: &str,
    headers: &[(String, String)],
    body: Option<&str>,
    limit: impl Into<TimeLimit<'_>>,
) -> Result<CurlOutcome, TransportFailure> {
    let (connect_target, raw_request) = prepare_request(url, headers, body)?;
    let client = build_client()?;
    let limit = limit.into();
    let timeout = limit.timeout_model();

    let outcome = match http_client::send(&client, &connect_target, &raw_request, timeout).await {
        Err(err) => send_error_outcome(err),
        Ok(response) => response_outcome(response)?,
    };
    Ok(limit.in_words(outcome))
}

/// Splits *buffer* (every byte received so far) on `\n`, calling
/// *on_line* with each complete line (its trailing `\r`, if any,
/// stripped) as soon as it is available, and leaving any trailing
/// partial line in *buffer* for the next chunk -- `curl_support.
/// run_curl_streaming`'s own ``on_line`` contract, ported: a line is
/// never handed over until its own terminator has actually arrived.
/// Decoded lossily (`String::from_utf8_lossy`): this feeds only a
/// best-effort progress callback, never the authoritative result,
/// which is always parsed from the complete, strictly-decoded body
/// once the call finishes ([`response_outcome`]'s own [`decode_curl_text`]).
fn drain_lines(buffer: &mut Vec<u8>, on_line: &mut dyn FnMut(&str)) {
    while let Some(pos) = buffer.iter().position(|&b| b == b'\n') {
        let mut line: Vec<u8> = buffer.drain(..=pos).collect();
        line.pop(); // the '\n' itself
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        on_line(&String::from_utf8_lossy(&line));
    }
}

/// Like [`run_curl`], but calls *on_line* with each line of the
/// response body as it arrives, rather than only once the whole call
/// is done -- `curl_support.run_curl_streaming`, ported onto
/// [`http_client::send_streaming`] rather than a real `curl`
/// subprocess (this crate never shells out at all, see this module's
/// own doc comment): the same request-building, proxy/userinfo
/// handling and exit-code mapping [`run_curl`] has, plus incremental
/// line delivery. The returned [`CurlOutcome`] carries the complete
/// body exactly as a non-streaming call would -- *on_line* only ever
/// drives a caller's own progress callback, never the authoritative
/// result.
pub async fn run_curl_streaming(
    url: &str,
    headers: &[(String, String)],
    body: Option<&str>,
    limit: &ReplyLimit,
    on_line: &mut dyn FnMut(&str),
) -> Result<CurlOutcome, TransportFailure> {
    let (connect_target, raw_request) = prepare_request(url, headers, body)?;
    let client = build_client()?;
    let limit = TimeLimit::Reply(limit);
    let timeout = limit.timeout_model();

    let mut buffer: Vec<u8> = Vec::new();
    let mut on_chunk = |chunk: &[u8]| {
        buffer.extend_from_slice(chunk);
        drain_lines(&mut buffer, on_line);
    };
    let result = http_client::send_streaming(
        &client,
        &connect_target,
        &raw_request,
        timeout,
        &mut on_chunk,
    )
    .await;
    // `curl_support._read_lines_promptly` iterates `stdout` with a plain
    // `for raw_line in stdout:`, whose last item is a final line with no
    // trailing newline when the stream didn't end in one -- delivered to
    // `on_line` exactly like every other line, regardless of whether the
    // call that produced it went on to succeed or fail. `drain_lines` only
    // ever hands over a `\n`-terminated line, so whatever is left once the
    // stream has actually ended (success or failure) is this call's own
    // analogue of that last, unterminated item.
    if !buffer.is_empty() {
        on_line(&String::from_utf8_lossy(&buffer));
    }
    let outcome = match result {
        Err(err) => send_error_outcome(err),
        Ok(response) => response_outcome(response)?,
    };
    Ok(limit.in_words(outcome))
}

fn build_client() -> Result<HttpClient, TransportFailure> {
    http_client::build_client().map_err(TransportFailure::Validation)
}

/// Ollama's own `check()` probe (`adapters/ollama.py:220-244`):
/// `HEAD {base_url}/api/tags` run through the real `curl` binary,
/// `-q --silent --max-time 2 --head` -- which, with no explicit
/// `--proxy`/`-u` of its own, still honors the proxy environment and
/// a URL's own userinfo exactly as any other curl invocation does.
/// This port reproduces both rather than special-casing the probe:
/// one 2-second total deadline, headers `Host`/`Accept: */*` plus a
/// `Basic` `Authorization` from URL userinfo when present (same as
/// [`run_curl`]), through the same proxy resolution. **Any** HTTP
/// response (status included -- no `--fail`) means reachable; `false`
/// for a connection-level failure, a refused proxy scheme, or the
/// timeout.
pub async fn head_probe(url: &str, timeout: Duration) -> bool {
    let Ok(parsed) = parse_url(url) else {
        return false;
    };
    let port = parsed.port.unwrap_or_else(|| default_port(&parsed.scheme));
    let scheme_enum = if parsed.scheme == "https" {
        Scheme::Https
    } else {
        Scheme::Http
    };
    let Ok(proxy) = resolve_curl_proxy(&parsed.scheme, &parsed.host, parsed.port) else {
        return false;
    };
    let Ok(client) = http_client::build_client() else {
        return false;
    };
    let host_display = host_header_value(&parsed.host, port, &parsed.scheme);
    let target = match (&proxy, scheme_enum) {
        (Some(_), Scheme::Http) => {
            format!("{}://{}{}", parsed.scheme, host_display, parsed.target)
        }
        _ => parsed.target.clone(),
    };
    let connect_target = ConnectTarget {
        scheme: scheme_enum,
        host: parsed.host.clone(),
        port,
        proxy,
    };
    let mut headers = vec![
        ("Host".to_string(), host_display),
        ("Accept".to_string(), "*/*".to_string()),
    ];
    if let Some((user, password)) = &parsed.userinfo {
        use base64::Engine;
        let creds = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
        headers.push(("Authorization".to_string(), format!("Basic {creds}")));
    }
    let raw_request = RawRequest {
        method: "HEAD".to_string(),
        target,
        headers,
        body: None,
    };
    http_client::send(
        &client,
        &connect_target,
        &raw_request,
        TimeoutModel::Total(timeout),
    )
    .await
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn seconds(seconds: u32) -> ReplyLimit {
        crate::reply_limit::reply_limit("test", Some(&seconds.into()), true)
    }

    fn spawn_server(response: &'static str) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 65536];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(response.as_bytes());
        });
        addr
    }

    #[tokio::test]
    async fn a_successful_json_response_decodes_with_returncode_zero() {
        let addr =
            spawn_server("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        let url = format!("http://{addr}/path");
        let outcome = run_curl(&url, &[("X-Test".to_string(), "1".to_string())], None, 5u32)
            .await
            .unwrap();
        assert_eq!(outcome.returncode, 0);
        assert_eq!(outcome.stdout, "ok");
        assert_eq!(outcome.stderr, "");
    }

    #[tokio::test]
    async fn the_exact_header_set_is_sent_with_no_expect_or_accept_encoding() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 65536];
            let n = stream.read(&mut buf).unwrap();
            let text = String::from_utf8_lossy(&buf[..n]).to_string();
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            text
        });
        let url = format!("http://{addr}/chat");
        run_curl(
            &url,
            &[("Authorization".to_string(), "Bearer t".to_string())],
            Some("{}"),
            5,
        )
        .await
        .unwrap();
        let request_text = handle.join().unwrap();
        let lower = request_text.to_ascii_lowercase();
        assert!(lower.contains("host:"));
        assert!(lower.contains("accept: */*"));
        assert!(lower.contains("content-length: 2"));
        assert!(lower.contains("authorization: bearer t"));
        assert!(!lower.contains("expect:"));
        assert!(!lower.contains("accept-encoding"));
    }

    #[tokio::test]
    async fn a_scheme_less_request_url_defaults_to_http_like_curl() {
        let addr =
            spawn_server("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        let url = format!("{addr}/path");
        let outcome = run_curl(&url, &[], None, 5u32).await.unwrap();
        assert_eq!(outcome.returncode, 0);
        assert_eq!(outcome.stdout, "ok");
    }

    #[tokio::test]
    async fn request_url_userinfo_becomes_a_basic_auth_header_like_curl() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 65536];
            let n = stream.read(&mut buf).unwrap();
            let text = String::from_utf8_lossy(&buf[..n]).to_string();
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            text
        });
        let url = format!("http://user:pass@{addr}/x");
        run_curl(&url, &[], None, 5u32).await.unwrap();
        let request_text = handle.join().unwrap();
        let lower = request_text.to_ascii_lowercase();
        assert!(lower.contains("authorization: basic dxnlcjpwyxnz"));
    }

    #[tokio::test]
    async fn request_url_userinfo_never_overrides_an_explicit_authorization_header() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 65536];
            let n = stream.read(&mut buf).unwrap();
            let text = String::from_utf8_lossy(&buf[..n]).to_string();
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            text
        });
        let url = format!("http://user:pass@{addr}/x");
        run_curl(
            &url,
            &[("Authorization".to_string(), "Bearer t".to_string())],
            None,
            5,
        )
        .await
        .unwrap();
        let request_text = handle.join().unwrap();
        let lower = request_text.to_ascii_lowercase();
        assert!(lower.contains("authorization: bearer t"));
        assert!(!lower.contains("basic"));
    }

    #[tokio::test]
    async fn a_connection_refused_maps_to_exit_7_and_is_retryable() {
        let addr = crate::test_support::closed_port();
        let url = format!("http://{addr}/x");
        let outcome = run_curl(&url, &[], None, 5u32).await.unwrap();
        assert_eq!(outcome.returncode, 7);
        assert!(is_retryable_exit(outcome.returncode));
    }

    #[tokio::test]
    async fn a_closed_connection_before_any_response_maps_to_exit_52() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            drop(stream);
        });
        let url = format!("http://{addr}/x");
        let outcome = run_curl(&url, &[], None, 5u32).await.unwrap();
        assert_eq!(outcome.returncode, 52);
        assert!(is_retryable_exit(52));
    }

    #[tokio::test]
    async fn a_reset_mid_body_maps_to_exit_56() {
        // No `Content-Length`: a chunked body with no `Content-Length`
        // header is the one shape that reaches `SendError::
        // RemoteDisconnected` during the body phase (`classify_body_
        // phase_error`'s own `content_length: None` branch) -- a
        // `Content-Length`-framed short body (below) is `IncompleteRead`
        // (exit 18) instead, a different curl exit this test must not
        // collide with.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nHe",
            );
        });
        let url = format!("http://{addr}/x");
        let outcome = run_curl(&url, &[], None, 5u32).await.unwrap();
        assert_eq!(outcome.returncode, 56);
        assert!(is_retryable_exit(56));
    }

    #[tokio::test]
    async fn a_short_body_against_content_length_maps_to_exit_18() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n12345",
            );
        });
        let url = format!("http://{addr}/x");
        let outcome = run_curl(&url, &[], None, 5u32).await.unwrap();
        assert_eq!(outcome.returncode, 18);
        // Issue #515: real curl keeps whatever it already wrote
        // to stdout before the connection died -- this must not come back
        // empty the way `http_client`'s own urllib-parity clearing (for
        // the `http` tool) would otherwise make it.
        assert_eq!(outcome.stdout, "12345");
        // #674: retryable in both engines (`adapters/_retry.py::
        // RETRYABLE_CURL_EXIT_CODES`).
        assert!(is_retryable_exit(18));
    }

    #[tokio::test]
    async fn a_timeout_maps_to_exit_28_and_is_retryable() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            std::thread::sleep(Duration::from_secs(2));
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
        });
        let url = format!("http://{addr}/x");
        // `timeout_seconds` is whole seconds; 1 is the smallest that
        // still lets the test run fast while the server sleeps 2s.
        let outcome = run_curl(&url, &[], None, 1u32).await.unwrap();
        assert_eq!(outcome.returncode, 28);
        assert!(is_retryable_exit(28));
    }

    /// A server that sends its headers at once, and each of *parts* after a
    /// pause of 200 ms, then stays silent for two seconds, or closes.
    fn spawn_slow_server(parts: &'static [&'static str], closes: bool) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
            for part in parts {
                std::thread::sleep(Duration::from_millis(200));
                let _ = stream.write_all(part.as_bytes());
            }
            if !closes {
                std::thread::sleep(Duration::from_secs(2));
            }
        });
        addr
    }

    async fn stream_with_silence(
        addr: std::net::SocketAddr,
        first_byte: f64,
        between: f64,
    ) -> CurlOutcome {
        let limit = ReplyLimit::silence(first_byte, between);
        run_curl_streaming(&format!("http://{addr}/x"), &[], None, &limit, &mut |_| {})
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_stream_goes_on_for_as_long_as_something_comes() {
        // A part every 0.2 s, 1.6 s in all: longer than the silence that would end it, with room for a busy computer.
        let addr = spawn_slow_server(&[": a\n", ": b\n", "c", "d", "e", "f", "g", "\n"], true);
        let outcome = stream_with_silence(addr, 1.4, 1.4).await;
        assert_eq!(outcome.returncode, 0, "{}", outcome.stderr);
        assert_eq!(outcome.stdout, ": a\n: b\ncdefg\n");
    }

    #[tokio::test]
    async fn silence_ends_a_stream_and_headers_are_not_its_first_byte() {
        let addr = spawn_slow_server(&[], false);
        let outcome = stream_with_silence(addr, 0.5, 30.0).await;
        assert_eq!(outcome.returncode, 28);
        assert!(
            outcome
                .stderr
                .starts_with("curl: (28) nothing came for 0.5 seconds.")
        );

        let addr = spawn_slow_server(&["a\n"], false);
        let outcome = stream_with_silence(addr, 30.0, 0.5).await;
        assert_eq!((outcome.returncode, outcome.stdout.as_str()), (28, ""));
        assert!(
            outcome
                .stderr
                .starts_with("curl: (28) nothing more came for 0.5 seconds.")
        );
    }

    #[tokio::test]
    async fn run_curl_streaming_times_out_like_run_curl() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            std::thread::sleep(Duration::from_secs(2));
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
        });
        let url = format!("http://{addr}/x");
        let mut on_line = |_: &str| {};
        let outcome = run_curl_streaming(&url, &[], None, &seconds(1), &mut on_line)
            .await
            .unwrap();
        assert_eq!(outcome.returncode, 28);
        assert!(is_retryable_exit(28));
    }

    #[tokio::test]
    async fn a_4xx_status_maps_to_exit_22_with_the_body_as_stdout() {
        let addr = spawn_server(
            "HTTP/1.1 404 Not Found\r\nContent-Length: 20\r\nConnection: close\r\n\r\n\
             {\"error\": \"missing\"}",
        );
        let url = format!("http://{addr}/x");
        let outcome = run_curl(&url, &[], None, 5u32).await.unwrap();
        assert_eq!(outcome.returncode, 22);
        assert_eq!(outcome.stdout, "{\"error\": \"missing\"}");
        assert_eq!(
            outcome.stderr,
            "curl: (22) The requested URL returned error: 404"
        );
        assert!(!is_retryable_exit(22));
    }

    #[tokio::test]
    async fn a_5xx_status_is_still_retryable_through_exit_22() {
        let addr = spawn_server("HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n");
        let url = format!("http://{addr}/x");
        let outcome = run_curl(&url, &[], None, 5u32).await.unwrap();
        assert_eq!(outcome.returncode, 22);
        // 22 alone doesn't say whether it's retryable -- that's read
        // from the status by each adapter's own call into
        // `electricity_vm::retry::status_is_retryable`, not by this
        // module (curl_text.rs is where that happens).
        assert_eq!(
            outcome.stderr,
            "curl: (22) The requested URL returned error: 503"
        );
    }

    #[tokio::test]
    async fn an_invalid_utf8_body_raises_rather_than_returning_an_outcome() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let mut response =
                b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\n".to_vec();
            response.push(0xFF);
            let _ = stream.write_all(&response);
        });
        let url = format!("http://{addr}/x");
        let err = run_curl(&url, &[], None, 5u32).await.unwrap_err();
        match err {
            TransportFailure::InvalidUtf8(text) => {
                assert_eq!(
                    text,
                    "'utf-8' codec can't decode byte 0xff in position 0: invalid start byte"
                );
            }
            other => panic!("expected InvalidUtf8, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn crlf_and_lone_cr_bodies_both_translate_to_lone_lf() {
        let addr = spawn_server(
            "HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\na\r\nb\rc",
        );
        let url = format!("http://{addr}/x");
        let outcome = run_curl(&url, &[], None, 5u32).await.unwrap();
        assert_eq!(outcome.stdout, "a\nb\nc");
    }

    #[test]
    fn a_control_character_in_a_header_value_is_refused_before_any_io() {
        let err = validate_request(
            "http://example.com/",
            &[("X".to_string(), "a\nb".to_string())],
            None,
        )
        .unwrap_err();
        assert_eq!(
            err,
            TransportFailure::Validation(
                "header value contains a forbidden control character".to_string()
            )
        );
    }

    #[test]
    fn an_oversized_config_is_refused_before_any_io() {
        let huge = "x".repeat(70_000);
        let err =
            validate_request("http://example.com/", &[("X".to_string(), huge)], None).unwrap_err();
        match err {
            TransportFailure::Validation(text) => {
                assert!(text.contains("over the 60000-byte limit"));
            }
            other => panic!("expected Validation, got {other:?}"),
        }
    }

    #[test]
    fn config_size_cases_match_cof() {
        // Replays `generate_adapter_corpus.py`'s own `config_size_cases`
        // (issue #778): `curl_config_bytes` must count the `proxy =`/
        // `noproxy =` line(s) `_curl_config_file` itself writes, on
        // every case -- including the ones with no proxy configured,
        // where cof still writes a `noproxy = "*"` line.
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/golden/adapter_corpus.json"
        );
        let text = std::fs::read_to_string(path).expect("adapter_corpus.json must exist");
        let corpus: serde_json::Value =
            serde_json::from_str(&text).expect("adapter_corpus.json must be valid JSON");
        for case in corpus["config_size_cases"].as_array().unwrap() {
            let headers: Vec<(String, String)> = case["headers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|pair| {
                    let pair = pair.as_array().unwrap();
                    (
                        pair[0].as_str().unwrap().to_string(),
                        pair[1].as_str().unwrap().to_string(),
                    )
                })
                .collect();
            let proxy_url = case["proxy_url"].as_str();
            let expected_bytes = case["config_bytes"].as_u64().unwrap() as usize;
            let expected_over = case["over_limit"].as_bool().unwrap();
            let actual_bytes = curl_config_bytes("http://example.com/x", &headers, proxy_url);
            assert_eq!(actual_bytes, expected_bytes, "case: {case:?}");
            assert_eq!(
                actual_bytes > MAX_CONFIG_BYTES,
                expected_over,
                "case: {case:?}"
            );
        }
    }

    #[test]
    fn a_non_http_proxy_scheme_is_refused_before_any_io() {
        let env = vec![("http_proxy".to_string(), "socks5://proxy:1".to_string())];
        let err = resolve_curl_proxy_from("http", "example.com", None, &env).unwrap_err();
        match err {
            TransportFailure::Validation(text) => {
                assert!(text.contains("unsupported proxy scheme"));
            }
            other => panic!("expected Validation, got {other:?}"),
        }
    }

    #[test]
    fn the_authority_ends_at_a_fragment_too() {
        // A bare fragment right after the port (`http://h:80#x`) must
        // not be read as part of the port text -- `cof`
        // (`urllib.parse.urlsplit`) already stops the authority there
        // (issue #778).
        let parsed = parse_url("http://h:80#x").unwrap();
        assert_eq!(parsed.host, "h");
        assert_eq!(parsed.port, Some(80));
    }

    #[test]
    fn a_non_http_proxy_scheme_refusal_never_names_the_credential() {
        let env = vec![(
            "all_proxy".to_string(),
            "socks5://user:s3cr3t@proxy:1080".to_string(),
        )];
        let err = resolve_curl_proxy_from("http", "example.com", None, &env).unwrap_err();
        match err {
            TransportFailure::Validation(text) => {
                assert_eq!(
                    text,
                    "unsupported proxy scheme 'socks5' in 'socks5://proxy:1080': only \
                     http:// proxies are supported"
                );
                assert!(!text.contains("s3cr3t"));
                assert!(!text.contains("user"));
            }
            other => panic!("expected Validation, got {other:?}"),
        }
    }

    #[test]
    fn a_scheme_less_proxy_value_defaults_to_http_like_curl() {
        let env = vec![("http_proxy".to_string(), "proxy.corp:3128".to_string())];
        let target = resolve_curl_proxy_from("http", "example.com", None, &env)
            .unwrap()
            .unwrap();
        assert_eq!(target.host, "proxy.corp");
        assert_eq!(target.port, 3128);
    }

    #[test]
    fn proxy_wire_headers_adds_keep_alive_only_for_a_proxied_plain_http_request() {
        let proxy = Some(ProxyTarget {
            host: "proxy.corp".to_string(),
            port: 3128,
            basic_auth: None,
        });
        assert_eq!(
            proxy_wire_headers(&proxy, Scheme::Http),
            vec![("Proxy-Connection".to_string(), "Keep-Alive".to_string())]
        );
        assert_eq!(proxy_wire_headers(&proxy, Scheme::Https), Vec::new());
        assert_eq!(proxy_wire_headers(&None, Scheme::Http), Vec::new());
    }

    #[test]
    fn proxy_wire_headers_adds_proxy_authorization_from_the_proxy_urls_own_userinfo() {
        let proxy = Some(ProxyTarget {
            host: "proxy.corp".to_string(),
            port: 3128,
            basic_auth: Some("cHJveHl1c2VyOnByb3h5cGFzcw==".to_string()),
        });
        assert_eq!(
            proxy_wire_headers(&proxy, Scheme::Http),
            vec![
                (
                    "Proxy-Authorization".to_string(),
                    "Basic cHJveHl1c2VyOnByb3h5cGFzcw==".to_string()
                ),
                ("Proxy-Connection".to_string(), "Keep-Alive".to_string())
            ]
        );
        // Never on the `https` path -- that request tunnels through
        // `CONNECT` instead, which sends `basic_auth` on its own line.
        assert_eq!(proxy_wire_headers(&proxy, Scheme::Https), Vec::new());
    }

    #[test]
    fn an_unsupported_url_scheme_refusal_never_names_the_credential() {
        match parse_url("gopher://user:s3cr3t@example.com/path?api_key=sk-test") {
            Err(TransportFailure::Validation(text)) => {
                assert!(text.contains("unsupported URL scheme 'gopher'"));
                assert!(!text.contains("s3cr3t"));
                assert!(!text.contains("sk-test"));
            }
            other => panic!("expected a Validation error, got {}", matches_label(&other)),
        }
    }

    #[test]
    fn an_unsupported_url_refusal_masks_userinfo_and_credential_query_params() {
        match parse_url("https://?api_key=sk-test") {
            Err(TransportFailure::Validation(text)) => {
                assert!(!text.contains("sk-test"));
                assert!(text.contains("unsupported URL"));
            }
            other => panic!("expected a Validation error, got {}", matches_label(&other)),
        }
        match parse_url("https://user:s3cr3t@/path") {
            Err(TransportFailure::Validation(text)) => {
                assert!(!text.contains("s3cr3t"));
                assert!(!text.contains("user"));
            }
            other => panic!("expected a Validation error, got {}", matches_label(&other)),
        }
    }

    fn matches_label(result: &Result<ParsedUrl, TransportFailure>) -> &'static str {
        match result {
            Ok(_) => "Ok",
            Err(TransportFailure::Validation(_)) => "Validation",
            Err(TransportFailure::InvalidUtf8(_)) => "InvalidUtf8",
        }
    }

    #[test]
    fn url_userinfo_becomes_a_basic_auth_proxy_credential() {
        let env = vec![(
            "http_proxy".to_string(),
            "http://user:pass@proxy:3128".to_string(),
        )];
        let target = resolve_curl_proxy_from("http", "example.com", None, &env)
            .unwrap()
            .unwrap();
        assert_eq!(target.host, "proxy");
        assert_eq!(target.port, 3128);
        assert_eq!(target.basic_auth, Some("dXNlcjpwYXNz".to_string()));
    }

    #[test]
    fn percent_encoded_proxy_userinfo_is_decoded_before_basic_auth() {
        // curl percent-decodes a proxy URL's userinfo before building
        // `Proxy-Authorization` (issue #778).
        let env = vec![(
            "http_proxy".to_string(),
            "http://us%40er:pa%3Ass@proxy:3128".to_string(),
        )];
        let target = resolve_curl_proxy_from("http", "example.com", None, &env)
            .unwrap()
            .unwrap();
        use base64::Engine;
        let expected = base64::engine::general_purpose::STANDARD.encode("us@er:pa:ss");
        assert_eq!(target.basic_auth, Some(expected));
    }

    #[tokio::test]
    async fn head_probe_succeeds_on_any_response_status() {
        let addr = spawn_server(
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let url = format!("http://{addr}/api/tags");
        assert!(head_probe(&url, Duration::from_secs(2)).await);
    }

    #[tokio::test]
    async fn head_probe_fails_on_a_closed_port() {
        let addr = crate::test_support::closed_port();
        let url = format!("http://{addr}/api/tags");
        assert!(!head_probe(&url, Duration::from_secs(2)).await);
    }

    #[tokio::test]
    async fn head_probe_accepts_a_scheme_less_base_url_like_curl() {
        let addr =
            spawn_server("HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let url = format!("{addr}/api/tags");
        assert!(head_probe(&url, Duration::from_secs(2)).await);
    }

    #[tokio::test]
    async fn head_probe_sends_basic_auth_from_url_userinfo() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 65536];
            let n = stream.read(&mut buf).unwrap();
            let text = String::from_utf8_lossy(&buf[..n]).to_string();
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            text
        });
        let url = format!("http://user:pass@{addr}/api/tags");
        assert!(head_probe(&url, Duration::from_secs(2)).await);
        let request_text = handle.join().unwrap();
        assert!(
            request_text
                .to_ascii_lowercase()
                .contains("authorization: basic dxnlcjpwyxnz")
        );
    }

    #[test]
    fn drain_lines_leaves_an_unterminated_line_in_the_buffer() {
        let mut buffer = b"complete\npartial".to_vec();
        let mut seen = Vec::new();
        drain_lines(&mut buffer, &mut |line| seen.push(line.to_string()));
        assert_eq!(seen, vec!["complete".to_string()]);
        assert_eq!(buffer, b"partial");
    }

    #[tokio::test]
    async fn run_curl_streaming_delivers_a_final_line_with_no_trailing_newline() {
        let addr = spawn_server(
            "HTTP/1.1 200 OK\r\nContent-Length: 18\r\nConnection: close\r\n\r\nfirst\nunterminated",
        );
        let url = format!("http://{addr}/path");
        let seen = std::cell::RefCell::new(Vec::new());
        let mut on_line = |line: &str| seen.borrow_mut().push(line.to_string());
        let outcome = run_curl_streaming(&url, &[], None, &seconds(5), &mut on_line)
            .await
            .unwrap();
        assert_eq!(outcome.returncode, 0);
        assert_eq!(outcome.stdout, "first\nunterminated");
        assert_eq!(
            *seen.borrow(),
            vec!["first".to_string(), "unterminated".to_string()]
        );
    }

    #[tokio::test]
    async fn run_curl_streaming_never_splits_on_a_raw_unicode_line_separator() {
        // U+2028, U+2029 and U+0085 -- `py_splitlines` treats all three as
        // line boundaries, but a provider can leave any of them raw inside
        // a JSON string value on one NDJSON/SSE line (issue #873).
        // `drain_lines` (this adapter crate's own live-progress reader)
        // must see the whole line through to its own `\n`.
        let addr = spawn_server(
            "HTTP/1.1 200 OK\r\nContent-Length: 20\r\nConnection: close\r\n\r\na\u{2028}b\u{2029}c\u{85}d\nsecond\n",
        );
        let url = format!("http://{addr}/path");
        let seen = std::cell::RefCell::new(Vec::new());
        let mut on_line = |line: &str| seen.borrow_mut().push(line.to_string());
        let outcome = run_curl_streaming(&url, &[], None, &seconds(5), &mut on_line)
            .await
            .unwrap();
        assert_eq!(outcome.returncode, 0);
        assert_eq!(outcome.stdout, "a\u{2028}b\u{2029}c\u{85}d\nsecond\n");
        assert_eq!(
            *seen.borrow(),
            vec![
                "a\u{2028}b\u{2029}c\u{85}d".to_string(),
                "second".to_string()
            ]
        );
    }
}
