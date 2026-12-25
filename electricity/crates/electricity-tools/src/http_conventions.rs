//! `circuitry.http_conventions`, ported -- issue #778 step 7: strict port
//! parsing and the http(s)-only scheme check, shared by the `http` tool,
//! every adapter's `base_url` ([`crate::http_client::proxy`], and
//! `electricity-adapters::transport`, which depends on this crate), and a
//! proxy URL. Both engines refuse the same input with the same text, so
//! this is never third-party text -- it is Circuitry's own, compared
//! exactly.

// `http_conventions.py::redact_url` -- one copy of the URL
// redaction rule, in `electricity-redaction` (the lower crate this
// one already depends on for `http_error_excerpt`'s own `redact()`
// call), used through `electricity_redaction::redact_url` below
// rather than reimplemented here a second time.

use std::collections::HashMap;

/// `http_conventions.redact_proxy_value` -- *value* (a proxy URL or
/// value, normalized or not) redacted through
/// [`electricity_redaction::redact_url`], dropping any credential
/// outright (the classic, marker-less form every refusal message that
/// names a proxy value uses). A proxy value has no path of its own
/// worth keeping, so the whole authority is the credential: unlike
/// [`redact_request_url`], a later `@` is cut even with no `:` before
/// it (`http://abc/def@proxy:3128` is cut to `http://proxy:3128`).
pub fn redact_proxy_value(value: &str) -> String {
    electricity_redaction::redact_url(value, "", false)
}

/// `http_conventions._proxy_authority` -- the authority text of
/// *normalized* (a proxy value that already has a `scheme://`):
/// bounded at the first `/`, `?` or `#` after it -- the same boundary
/// curl, `http.client` and a raw socket all use when they read the
/// value back out, so `http://proxy.corp:3128/` names the authority
/// `proxy.corp:3128`, never the whole remainder (issue #778). `Err`
/// when an `@` appears in the part *after* that boundary: a password
/// hidden behind a `/`, `?` or `#` to smuggle a second, *real* host
/// past whichever caller stops at the first one would otherwise reach
/// it unchecked.
pub(crate) fn proxy_authority(normalized: &str) -> Result<&str, String> {
    let after_scheme = normalized
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(normalized);
    let boundary = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let (authority, tail) = (&after_scheme[..boundary], &after_scheme[boundary..]);
    if tail.contains('@') {
        return Err(format!(
            "invalid proxy URL '{}'",
            redact_proxy_value(normalized)
        ));
    }
    Ok(authority)
}

/// `http_conventions._proxy_host_port` -- the host[:port] text of
/// *normalized* (a proxy value that already has a `scheme://`):
/// [`proxy_authority`], split at the LAST `@` -- a proxy value's
/// userinfo may itself contain one (issue #778), but never past the
/// authority's own boundary any more.
pub(crate) fn proxy_host_port(normalized: &str) -> Result<&str, String> {
    let authority = proxy_authority(normalized)?;
    Ok(match authority.rfind('@') {
        Some(at) => &authority[at + 1..],
        None => authority,
    })
}

/// The raw port text in *host_port* (userinfo already stripped by the
/// caller): `None` with no `:` separator at all (or none after an IPv6
/// literal's own `]`), otherwise the (possibly empty) text after it.
pub(crate) fn host_port_text(host_port: &str) -> Option<&str> {
    let rest = if let Some(after_bracket) = host_port.strip_prefix('[') {
        match after_bracket.find(']') {
            Some(end) => &after_bracket[end + 1..],
            None => "",
        }
    } else {
        let colon = host_port.find(':')?;
        &host_port[colon..]
    };
    if rest.is_empty() {
        return None;
    }
    // After an IPv6 literal's `]` comes `:` and a port, or nothing at all
    // -- anything else (`[::1]x`) is *not* "no port", it is a port
    // text that will never pass the digit check below, so it still ends
    // up refused, just with the usual "invalid port" text rather than a
    // distinct message of its own (issue #778).
    Some(rest.strip_prefix(':').unwrap_or(rest))
}

/// The strict port in *netloc* (an authority string, userinfo
/// included) -- `Ok(None)` for an absent or empty port (the scheme's own
/// default applies); `Err` with Circuitry's own refusal text (naming
/// *original_url* with any userinfo removed) for anything else: after the
/// host (or after `]` for IPv6) comes `:` and one or more ASCII digits,
/// 1-65535.
fn port_in_range(port_text: &str) -> Option<u16> {
    if !port_text.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let value: u32 = port_text.parse().ok()?;
    (1..=65535).contains(&value).then_some(value as u16)
}

/// Whether an `@` appears anywhere in *url* after its parsed *netloc*
/// -- a password hidden behind a `/`, `?` or `#` can still smuggle a
/// second, real host past a boundary that stops at the first one
/// (issue #778). True regardless of whether *netloc* already carries
/// userinfo of its own: an email address used as a username
/// (`https://me@corp.com:pa/ss@api.example.com/v1`) still leaves a
/// credential fragment exposed if this were ever gated on *netloc*
/// having no `@` of its own.
fn at_follows_netloc(url: &str, netloc: &str) -> bool {
    let scheme_end = url.find("://");
    let rest = scheme_end
        .and_then(|idx| url.get(idx + 3 + netloc.len()..))
        .unwrap_or("");
    rest.contains('@')
}

/// *netloc*'s port, the strict port rule -- when an `@` appears
/// anywhere in *original_url* after its parsed authority
/// ([`at_follows_netloc`]) -- e.g. `https://user:pa/ss@api.example.
/// com/v1` (the authority ends at the first `/`, so *netloc* reads
/// `user:pa`, and `pa` looks like an ordinary invalid port, not half
/// of a password), or `https://me@corp.com:pa/ss@api.example.com/v1`
/// (the authority's own userinfo is itself an email address,
/// `me@corp.com`, and `pa` is still a port attempt, not half of a
/// password) -- the "port" text is really a credential fragment: the
/// refusal never echoes it, and names *original_url* with everything
/// up to the LAST `@` in the whole value cut away instead of the
/// usual userinfo-stripped form, whether or not the authority's own
/// userinfo already has an `@` of its own (issue #778).
pub fn strict_port(netloc: &str, original_url: &str) -> Result<Option<u16>, String> {
    let host_port = match netloc.rfind('@') {
        Some(at) => &netloc[at + 1..],
        None => netloc,
    };
    let Some(port_text) = host_port_text(host_port) else {
        return Ok(None);
    };
    if port_text.is_empty() {
        return Ok(None);
    }
    if let Some(value) = port_in_range(port_text) {
        return Ok(Some(value));
    }
    let redacted = redact_request_url(original_url);
    if at_follows_netloc(original_url, netloc) {
        return Err(format!("invalid port in URL '{redacted}'"));
    }
    Err(format!("invalid port in URL '{redacted}': '{port_text}'"))
}

/// Like [`strict_port`], but for a proxy value: its host[:port] text
/// comes from [`proxy_host_port`], not `urlsplit`'s own netloc, and any
/// refusal names *normalized* through [`redact_proxy_value`] (issue
/// #778).
pub(crate) fn strict_port_for_proxy(normalized: &str) -> Result<Option<u16>, String> {
    let host_port = proxy_host_port(normalized)?;
    let Some(port_text) = host_port_text(host_port) else {
        return Ok(None);
    };
    if port_text.is_empty() {
        return Ok(None);
    }
    if let Some(value) = port_in_range(port_text) {
        return Ok(Some(value));
    }
    Err(format!(
        "invalid port in URL '{}': '{}'",
        redact_proxy_value(normalized),
        port_text
    ))
}

/// *url*, redacted through [`electricity_redaction::redact_url`] with
/// no marker (the credential dropped outright, with its `@`) -- the
/// one function every refusal, warning, event, state or hint that
/// names a request URL uses. Shared by every surface that names a
/// request URL after parsing it: [`check_scheme`], [`strict_port`],
/// `curl_text::redact_host_url`, `curl_text::curl_failure_message`,
/// and every adapter error that names a request URL after I/O.
pub fn redact_request_url(url: &str) -> String {
    electricity_redaction::redact_url(url, "", true)
}

/// The one whitespace set [`embedded_url_len`]'s own boundary uses, on
/// both engines: ASCII 9-13 (tab, LF, VT, FF, CR), 32 (space), and
/// U+001C-U+001F (file/group/record/unit separator) -- every one of
/// these Python's own `\s`/`str.isspace` already matches, spelled out
/// explicitly rather than through `char::is_whitespace`, which is
/// false for U+001C-U+001F and would otherwise let the two engines end
/// an embedded URL at different points.
fn is_embedded_url_boundary_whitespace(c: char) -> bool {
    matches!(c, '\u{09}'..='\u{0d}' | '\u{20}' | '\u{1c}'..='\u{1f}')
}

/// The length, in bytes from the start of *s*, of a `scheme://...` URL
/// anchored at `s`'s own start -- bounded at
/// [`is_embedded_url_boundary_whitespace`] or a quote/bracket
/// character, never a comma or period a sentence might put right
/// after it (issue #819's own `http_conventions.py::
/// _EMBEDDED_URL_RE`, hand-matched rather than pulling in a regex
/// dependency this crate doesn't otherwise need for one scan).
/// `None` when `s` doesn't start with a scheme (an ASCII letter, then
/// zero or more scheme characters, then `://`) followed by at least
/// one more character.
fn embedded_url_len(s: &str) -> Option<usize> {
    let mut chars = s.char_indices();
    let (_, first) = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    let mut scheme_end = first.len_utf8();
    for (idx, c) in chars.by_ref() {
        if c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.') {
            scheme_end = idx + c.len_utf8();
            continue;
        }
        break;
    }
    if !s[scheme_end..].starts_with("://") {
        return None;
    }
    let body_start = scheme_end + 3;
    let mut end = body_start;
    for (idx, c) in s[body_start..].char_indices() {
        if is_embedded_url_boundary_whitespace(c) || matches!(c, '"' | '\'' | '(' | ')' | '<' | '>')
        {
            break;
        }
        end = body_start + idx + c.len_utf8();
    }
    (end > body_start).then_some(end)
}

/// `http_conventions.py::scrub_embedded_urls` -- every `scheme://...`
/// URL found anywhere inside *text* redacted through
/// [`redact_request_url`] (issue #819), for a surface with no single,
/// well-formed URL value of its own to redact: a curl-backed adapter's
/// response-body excerpt, which may echo back a URL (including its
/// userinfo) Circuitry itself never named raw.
pub fn scrub_embedded_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        match embedded_url_len(rest) {
            Some(len) => {
                out.push_str(&redact_request_url(&rest[..len]));
                rest = &rest[len..];
            }
            None => {
                let ch = rest.chars().next().expect("rest is non-empty");
                out.push(ch);
                rest = &rest[ch.len_utf8()..];
            }
        }
    }
    out
}

/// `http_conventions.py::addresses_in`: every `scheme://...` address in *text*,
/// or *text* with `http://` before it when it is only a host and its port, as
/// `https_proxy` can be set.
pub fn addresses_in(text: &str) -> Vec<String> {
    if !text.contains("://") {
        let alone = is_host_and_port(text).then(|| format!("http://{text}"));
        return alone.into_iter().collect();
    }
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let len = embedded_url_len(rest);
        found.extend(len.map(|len| rest[..len].to_string()));
        rest = &rest[len.unwrap_or(first.len_utf8())..];
    }
    found
}

fn is_host_and_port(text: &str) -> bool {
    let text = text.trim_end_matches('/');
    let text = text.rsplit_once('@').map_or(text, |(_, after)| after);
    text.rsplit_once(':').is_some_and(|(host, port)| {
        (1..=5).contains(&port.len())
            && port.bytes().all(|b| b.is_ascii_digit())
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
            && host.bytes().any(|b| b.is_ascii_alphabetic())
    })
}

/// `http_conventions.py::hide_addresses`: *text* with every address in it
/// replaced, for somebody who isn't to know where that is: what
/// [`redact_request_url`] leaves of one can still hold a key, in its path.
/// That goes for each `scheme://...`, each IP, and what the text repeats of
/// one of the first or of the *known* ones, as a server's answer does: its
/// host (but for a plain word, such as `localhost`), its path, or a part of
/// it that could be a key, cut off or not, in either spelling (`+` or `%2B`).
pub fn hide_addresses(text: &str, known: &[String]) -> String {
    let mut addresses = addresses_in(text);
    addresses.extend_from_slice(known);
    let unquoted: Vec<String> = addresses
        .iter()
        .map(|address| crate::http::http_url::unquote(address))
        .collect();
    addresses.extend(unquoted);
    // All of it is looked for in the text as it is, and only then replaced:
    // what is taken out first could be the beginning of something else.
    let mut spans = repeated(text, &addresses);
    spans.sort_unstable();
    let mut shown = String::with_capacity(text.len());
    let mut done: Option<usize> = None;
    for (start, end) in spans {
        if done.is_none_or(|done| start > done) {
            shown.push_str(&text[done.unwrap_or(0)..start]);
            shown.push_str("***REDACTED***");
        }
        done = done.max(Some(end));
    }
    shown + &text[done.unwrap_or(0)..]
}

/// `http_conventions.py::_repeated`: where *text* has an address, or repeats
/// one of *addresses*.
fn repeated(text: &str, addresses: &[String]) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    if text.contains("://") {
        let mut at = 0;
        while let Some(first) = text[at..].chars().next() {
            at += match embedded_url_len(&text[at..]) {
                Some(len) => {
                    let address = text[at..at + len].trim_end_matches(['.', ',', ':', ';']);
                    spans.push((at, at + address.len()));
                    len
                }
                None => first.len_utf8(),
            };
        }
    }
    let lower = text.to_ascii_lowercase();
    let mut parts: HashMap<String, Vec<String>> = HashMap::new();
    for (what, kind) in addresses.iter().flat_map(|address| repeats_of(address)) {
        let what = what.to_ascii_lowercase();
        if kind == Repeat::Part {
            let start: String = what.chars().take(KEY_LENGTH).collect();
            parts.entry(start).or_default().push(what);
        } else {
            whole(&lower, &what, kind, &mut spans);
        }
    }
    // (Where each of its characters begins, and the end.)
    let starts: Vec<usize> = lower
        .char_indices()
        .map(|(at, _)| at)
        .chain([lower.len()])
        .collect();
    for ends in starts.windows(KEY_LENGTH + 1) {
        let (at, end) = (ends[0], ends[KEY_LENGTH]);
        for part in parts.get(&lower[at..end]).into_iter().flatten() {
            // As much as there is of it: an answer that is quoted is cut
            // somewhere.
            let same = lower[at..].chars().zip(part.chars());
            let same = same.take_while(|(a, b)| a == b).map(|(c, _)| c.len_utf8());
            spans.push((at, at + same.sum::<usize>()));
        }
    }
    let in_word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '.');
    let mut at = 0;
    while let Some(start) = text[at..].find(in_word).map(|n| at + n) {
        let end = text[start..]
            .find(|c| !in_word(c))
            .map_or(text.len(), |n| start + n);
        if let Some(length) = ip_length(&text[start..end]) {
            spans.push((start, start + length));
        }
        at = end;
    }
    spans
}

/// `http_conventions.py::_KEY_LENGTH`: as short as a part of an address can be
/// and still be taken for a key.
const KEY_LENGTH: usize = 8;

/// What a text can repeat of an address. A host is one only as a whole, and a
/// path may go on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Repeat {
    Host,
    Part,
    Path,
}

/// `http_conventions.py::_repeats_of`.
fn repeats_of(address: &str) -> Vec<(String, Repeat)> {
    use electricity_value::pycompat::quote;
    let address = address.trim_end_matches(['.', ',', ':', ';']);
    let after = address.split_once("://").map_or("", |(_, after)| after);
    let netloc = after.split(['/', '?', '#']).next().unwrap_or("");
    let host = netloc.rsplit_once('@').map_or(netloc, |(_, host)| host);
    let host = match host.strip_prefix('[') {
        Some(host) => host.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    let mut repeats = Vec::new();
    // (`all` of nothing is true.)
    if !host.chars().all(|c| c.is_ascii_alphabetic()) {
        repeats.push((host.to_string(), Repeat::Host));
    }
    let path = after[netloc.len()..].split(['?', '#']).next().unwrap_or("");
    let path = path.trim_end_matches('/');
    if !path.is_empty() {
        repeats.push((path.to_string(), Repeat::Path));
        let quoted: Vec<String> = path.split('/').map(quote).collect();
        repeats.push((quoted.join("/"), Repeat::Path));
    }
    for part in after.split(['/', '?', '&', '=', '#', '@', ':', '.']) {
        if part.chars().count() >= KEY_LENGTH && !part.chars().all(|c| c.is_ascii_lowercase()) {
            repeats.push((part.to_string(), Repeat::Part));
            repeats.push((quote(part), Repeat::Part));
        }
    }
    repeats
}

/// Every *what* in *lower* that nothing goes on before or after, to *spans*.
fn whole(lower: &str, what: &str, kind: Repeat, spans: &mut Vec<(usize, usize)>) {
    let letter = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut from = 0;
    while let Some(at) = lower[from..].find(what).map(|at| from + at) {
        let end = at + what.len();
        let before = lower[..at].chars().next_back();
        let mut after = lower[end..].chars();
        let goes_on = match after.next() {
            Some('.') => kind == Repeat::Host && after.next().is_some_and(letter),
            Some(c) => letter(c) || c == '-',
            None => false,
        };
        let is_the_end_of_one =
            kind == Repeat::Host && before.is_some_and(|c| letter(c) || matches!(c, '.' | '-'));
        if goes_on || is_the_end_of_one {
            from = at + lower[at..].chars().next().map_or(1, char::len_utf8);
        } else {
            spans.push((at, end));
            from = end;
        }
    }
}

/// `http_conventions.py::_ip_length`: how much of *word* is an IP, which is all
/// of it, or all but a port.
fn ip_length(word: &str) -> Option<usize> {
    let address = word.trim_end_matches(['.', ':']);
    [Some(address.len()), address.rfind(':')]
        .into_iter()
        .flatten()
        .find(|&end| address[..end].parse::<std::net::IpAddr>().is_ok())
}

/// Any ASCII control character (0x00-0x1F, 0x7F) or ASCII whitespace
/// (space is 0x20, already inside that first range) -- a URL or proxy
/// value containing one is refused before any I/O, on both engines,
/// with one shared message (issue #778).
pub(crate) fn check_no_control_or_whitespace(
    original_url: &str,
    redact: fn(&str) -> String,
) -> Result<(), String> {
    if original_url
        .chars()
        .any(|c| matches!(c, '\u{0}'..='\u{20}' | '\u{7f}'))
    {
        return Err(format!(
            "URL contains a control character or whitespace: '{}'",
            redact(original_url)
        ));
    }
    Ok(())
}

/// *scheme* must be one of *allowed* (case-insensitively), or
/// *original_url* is refused with Circuitry's own text, userinfo
/// removed. Checked first (issue #778, [`check_no_control_or_whitespace`]): every caller of this
/// function reaches it before [`strict_port`], so this is the one place
/// that check needs to live to cover every URL/proxy value either engine
/// checks at all. *scheme* is named through [`scheme_name`], never as
/// given: every other caller's *scheme* comes from a real
/// [`crate::http::http_url::urlsplit`], but
/// `electricity-adapters::transport`'s own caller finds its scheme by
/// cutting at the first literal `://` -- for a malformed value like
/// `alice:pw@host/x?next=http://y`, that is almost the whole value,
/// userinfo included (issue #778).
pub fn check_scheme(scheme: &str, original_url: &str, allowed: &[&str]) -> Result<(), String> {
    check_no_control_or_whitespace(original_url, redact_request_url)?;
    if allowed
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(scheme))
    {
        return Ok(());
    }
    Err(format!(
        "unsupported URL scheme '{}' in '{}': only {} is supported",
        scheme_name(&scheme.to_ascii_lowercase()),
        redact_request_url(original_url),
        allowed.join(" or ")
    ))
}

/// The leading part of *scheme* that RFC 3986 allows in a scheme
/// (`ALPHA *( ALPHA / DIGIT / "+" / "-" / "." )`), cut at the first
/// character it doesn't -- the scheme cof's `check_url` names for the
/// same URL. A value cut at the first literal `://` can run into the
/// userinfo (`alice:p` for `alice:p://w@host/x`); only `alice` is named
/// (issue #778).
fn scheme_name(scheme: &str) -> &str {
    let end = scheme
        .char_indices()
        .find(|&(i, c)| {
            let allowed = if i == 0 {
                c.is_ascii_alphabetic()
            } else {
                c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')
            };
            !allowed
        })
        .map_or(scheme.len(), |(i, _)| i);
    &scheme[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_embedded_urls_redacts_a_url_found_inside_prose() {
        let password = "pw_value_pw_value";
        let text = format!(
            "cannot connect to ws://alice:{password}@host:8000/rpc (ConnectionRefusedError)"
        );
        let scrubbed = scrub_embedded_urls(&text);
        assert!(!scrubbed.contains(password));
        assert!(!scrubbed.contains("alice"));
        assert_eq!(
            scrubbed,
            "cannot connect to ws://host:8000/rpc (ConnectionRefusedError)"
        );
    }

    #[test]
    fn scrub_embedded_urls_ends_a_url_at_a_unit_separator() {
        // U+001F ends an embedded URL on both engines
        // (`_EMBEDDED_URL_BOUNDARY`, not `char::is_whitespace`, which
        // is false for it). Unlike the password-before-the-separator
        // shape (which the authority cut alone would also happen to
        // fix), this text is credential-free, so cutting at the LAST
        // `@` instead of stopping at U+001F first would still change
        // it.
        let text = "bad url http://h/a\u{1f}b:c@d";
        assert_eq!(scrub_embedded_urls(text), text);
    }

    #[test]
    fn scrub_embedded_urls_leaves_text_with_no_url_unchanged() {
        assert_eq!(
            scrub_embedded_urls("no url here at all"),
            "no url here at all"
        );
    }

    #[test]
    fn strict_port_accepts_an_absent_or_empty_port() {
        assert_eq!(strict_port("host", "http://host/x").unwrap(), None);
        assert_eq!(strict_port("host:", "http://host:/x").unwrap(), None);
    }

    #[test]
    fn strict_port_accepts_1_to_65535() {
        assert_eq!(strict_port("host:1", "http://host:1/x").unwrap(), Some(1));
        assert_eq!(
            strict_port("host:65535", "http://host:65535/x").unwrap(),
            Some(65535)
        );
    }

    #[test]
    fn strict_port_accepts_an_ipv6_host() {
        assert_eq!(
            strict_port("[::1]:8080", "http://[::1]:8080/x").unwrap(),
            Some(8080)
        );
        assert_eq!(strict_port("[::1]", "http://[::1]/x").unwrap(), None);
    }

    #[test]
    fn strict_port_rejects_text_after_an_ipv6_literal_thats_not_a_port_separator() {
        let url = "http://[::1]x/foo";
        let err = strict_port("[::1]x", url).unwrap_err();
        assert_eq!(err, format!("invalid port in URL '{url}': 'x'"));
    }

    #[test]
    fn strict_port_rejects_zero_out_of_range_and_non_digit_forms() {
        for (netloc, port_text) in [
            ("host:0", "0"),
            ("host:65536", "65536"),
            ("host:abc", "abc"),
            ("host:+9", "+9"),
            ("host:0_9", "0_9"),
            ("host: 9", " 9"),
        ] {
            let url = format!("http://{netloc}/x");
            let err = strict_port(netloc, &url).unwrap_err();
            assert_eq!(err, format!("invalid port in URL '{url}': '{port_text}'"));
        }
    }

    #[test]
    fn strict_port_message_strips_userinfo() {
        let err =
            strict_port("user:secret@host:99999", "http://user:secret@host:99999/x").unwrap_err();
        assert!(!err.contains("secret"));
        assert!(!err.contains("user"));
        assert_eq!(err, "invalid port in URL 'http://host:99999/x': '99999'");
    }

    #[test]
    fn strict_port_never_echoes_a_password_disguised_as_a_port_with_an_email_username() {
        // `https://me@corp.com:pa/ss@api.example.com/v1`'s authority
        // (`me@corp.com:pa`) already has userinfo of its own -- an
        // email address used as a username -- so a gate on "netloc has
        // no `@`" would wrongly treat `pa` as an ordinary invalid
        // port and echo the rest of the password (`pa/ss`) in the
        // refusal (issue #778).
        let url = "https://me@corp.com:pa/ss@api.example.com/v1";
        let netloc = "me@corp.com:pa";
        let err = strict_port(netloc, url).unwrap_err();
        assert_eq!(err, "invalid port in URL 'https://api.example.com/v1'");
        assert!(!err.contains("me"));
        assert!(!err.contains("corp.com"));
        assert!(!err.contains("pa"));
        assert!(!err.contains("ss"));
    }

    #[test]
    fn check_scheme_accepts_an_allowed_scheme() {
        check_scheme("http", "http://host/x", &["http", "https"]).unwrap();
        check_scheme("https", "https://host/x", &["http", "https"]).unwrap();
    }

    #[test]
    fn check_scheme_rejects_a_control_character_or_whitespace() {
        for url in [
            "http://host\0/x",
            "http://ho st/x",
            "http://host\t/x",
            "http://host\n/x",
            "http://host/\u{7f}x",
        ] {
            let err = check_scheme("http", url, &["http", "https"]).unwrap_err();
            assert!(
                err.starts_with("URL contains a control character or whitespace: "),
                "url: {url:?}, err: {err:?}"
            );
        }
    }

    #[test]
    fn check_scheme_rejects_anything_else() {
        let err = check_scheme("ftp", "ftp://host/x", &["http", "https"]).unwrap_err();
        assert_eq!(
            err,
            "unsupported URL scheme 'ftp' in 'ftp://host/x': only http or https is supported"
        );
    }

    #[test]
    fn check_scheme_refusal_never_echoes_a_password_hidden_past_the_authority() {
        // The parsed netloc for each of these is `user:pa` (the
        // authority ends at the hidden-password separator), with no
        // `@` of its own -- a plain `redact_url` leaves the rest of
        // the password (`ss`) untouched (issue #778).
        for sep in ['/', '?', '#'] {
            let url = format!("ftp://user:pa{sep}ss@host/x");
            let err = check_scheme("ftp", &url, &["http", "https"]).unwrap_err();
            assert_eq!(
                err,
                "unsupported URL scheme 'ftp' in 'ftp://host/x': only http or https is supported"
            );
            assert!(!err.contains("user"));
            assert!(!err.contains("pa"));
            assert!(!err.contains("ss"));
        }
    }

    #[test]
    fn check_scheme_control_character_refusal_never_echoes_a_password_hidden_past_the_authority() {
        // Same hidden-password shape as the scheme refusal above, but
        // for the control-character/whitespace check, which runs
        // first (issue #778).
        for sep in ['/', '?', '#'] {
            let url = format!("http://user:qq{sep}rr@host\0/x");
            let err = check_scheme("http", &url, &["http", "https"]).unwrap_err();
            assert!(err.starts_with("URL contains a control character or whitespace: "));
            assert!(!err.contains("user"));
            assert!(!err.contains("qq"));
            assert!(!err.contains("rr"));
        }
    }

    #[test]
    fn check_scheme_names_only_the_rfc3986_part_of_a_scheme_cut_at_the_first_double_slash() {
        // `electricity-adapters::transport` cuts its scheme at the first
        // literal `://`; for these values that text runs into the
        // userinfo. cof's `check_url` names `alice` for both, and the
        // same whole message (issue #778). The query's own `next` value
        // is left exactly as written, never re-encoded -- only a
        // credential-like query key is ever touched.
        for (cut, url, named_url) in [
            ("alice:p", "alice:p://w@host/x", "host/x"),
            (
                "alice:pw@host/x?next=http",
                "alice:pw@host/x?next=http://y",
                "host/x?next=http://y",
            ),
        ] {
            let err = check_scheme(cut, url, &["http", "https"]).unwrap_err();
            assert_eq!(
                err,
                format!(
                    "unsupported URL scheme 'alice' in '{named_url}': only http or https is supported"
                )
            );
        }
        let err = check_scheme("1abc", "1abc://host/x", &["http", "https"]).unwrap_err();
        assert_eq!(
            err,
            "unsupported URL scheme '' in '1abc://host/x': only http or https is supported"
        );
        assert_eq!(scheme_name("gopher"), "gopher");
        assert_eq!(scheme_name("svn+ssh"), "svn+ssh");
    }

    #[test]
    fn redact_url_masks_a_matching_query_key_only() {
        assert_eq!(
            redact_request_url("https://host/x?api_key=sk-test&q=widgets"),
            "https://host/x?api_key=%2A%2A%2A&q=widgets"
        );
    }

    #[test]
    fn redact_url_leaves_a_url_with_no_query_unchanged() {
        assert_eq!(redact_request_url("https://host/x"), "https://host/x");
    }

    #[test]
    fn redact_url_strips_userinfo_and_masks_a_credential_query_param() {
        let password = "pw_value_pw_value";
        let url = format!("https://user:{password}@host/x?api_key=sk-test");
        assert_eq!(redact_request_url(&url), "https://host/x?api_key=%2A%2A%2A");
    }

    #[test]
    fn check_scheme_refusal_masks_a_credential_query_param_too() {
        let err = check_scheme(
            "gopher",
            "gopher://user:s3cr3t@host/path?api_key=sk-test",
            &["http", "https"],
        )
        .unwrap_err();
        assert!(!err.contains("s3cr3t"));
        assert!(!err.contains("sk-test"));
        assert!(err.contains("unsupported URL scheme 'gopher'"));
    }
}
