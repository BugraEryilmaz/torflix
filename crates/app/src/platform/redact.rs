//! Keeps titles, paths, magnets, tokens and peer addresses out of logs.
//!
//! Call sites wrap values they know are sensitive, such as titles, in
//! [`Sensitive`]. As a second line of defence the logger passes every line
//! through [`text`], which recognizes magnets, URL paths and queries, secret
//! parameters, file paths, IP addresses and long hashes. Setting
//! `TORFLIX_LOG_SENSITIVE=1` turns both off for a local debugging session.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

static SHOW: AtomicBool = AtomicBool::new(false);

pub fn show_sensitive(show: bool) {
    SHOW.store(show, Ordering::Relaxed);
}

pub fn showing_sensitive() -> bool {
    SHOW.load(Ordering::Relaxed)
}

/// A value that only appears in logs when sensitive logging is on.
pub struct Sensitive<T>(pub T);

impl<T: fmt::Display> fmt::Display for Sensitive<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if showing_sensitive() {
            self.0.fmt(f)
        } else {
            f.write_str("<redacted>")
        }
    }
}

const SECRET_KEYS: &[&str] = &[
    "api_key",
    "apikey",
    "access_token",
    "token",
    "password",
    "passkey",
    "secret",
    "key",
];

fn starts_with_ignore_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// Bytes that end a path, URL or token.
fn ends_token(b: u8) -> bool {
    b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b'<' | b'>' | b'|' | b'`')
}

/// Paths may contain spaces, so they run to a quote, a `: ` separator or
/// the end of the line. Over-redacting the rest of a line is acceptable.
fn path_end(s: &str) -> usize {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' | b'"' | b'\'' | b'<' | b'>' | b'|' | b'`' => return i,
            b':' if bytes.get(i + 1) == Some(&b' ') => return i,
            b',' if bytes.get(i + 1) == Some(&b' ') => return i,
            _ => i += 1,
        }
    }
    i
}

/// The bytes between a secret's name and its value: `=` or `:`, maybe with
/// spaces, and the quotes of a JSON field such as `"token": "…"`. Says
/// whether the value is quoted.
fn separator(after: &str) -> Option<(usize, bool)> {
    let b = after.as_bytes();
    let blank = |c: Option<&u8>| c.is_some_and(u8::is_ascii_whitespace);
    let mut i = usize::from(b.first() == Some(&b'"'));
    while blank(b.get(i)) {
        i += 1;
    }
    if !matches!(b.get(i), Some(b'=' | b':')) {
        return None;
    }
    i += 1;
    while blank(b.get(i)) {
        i += 1;
    }
    let quoted = b.get(i) == Some(&b'"');
    Some((i + usize::from(quoted), quoted))
}

/// The end of a quoted value: its closing quote that is not escaped, or the
/// end of a cut-off excerpt.
fn quoted_end(value: &str) -> usize {
    let b = value.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => return i,
            _ => i += 1,
        }
    }
    b.len()
}

fn token_end(s: &str) -> usize {
    s.bytes().position(ends_token).unwrap_or(s.len())
}

/// An IPv4 address with an optional port, as a byte length.
fn ipv4(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0;
    for part in 0..4 {
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() && i - start < 3 {
            i += 1;
        }
        if i == start {
            return None;
        }
        if part < 3 {
            if bytes.get(i) != Some(&b'.') {
                return None;
            }
            i += 1;
        }
    }
    // A fourth part longer than three digits, or 1.2.3.4.5, is not an address.
    let version = bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit);
    if bytes.get(i).is_some_and(u8::is_ascii_digit) || version {
        return None;
    }
    if bytes.get(i) == Some(&b':') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i += 1;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    Some(i)
}

/// `[v6]` or `[v6]:port`.
fn ipv6(s: &str) -> Option<usize> {
    let close = s.find(']')?;
    let inner = &s[1..close];
    if inner.len() < 2
        || !inner.contains(':')
        || !inner
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
    {
        return None;
    }
    let mut i = close + 1;
    let bytes = s.as_bytes();
    if bytes.get(i) == Some(&b':') {
        i += 1;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    Some(i)
}

/// Remove sensitive values from one log line.
pub fn text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    let bytes = input.as_bytes();
    while i < input.len() {
        let rest = &input[i..];
        let boundary = i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_';
        let b = bytes[i];
        if boundary && starts_with_ignore_case(rest, "magnet:") {
            out.push_str("magnet:<redacted>");
            i += token_end(rest);
            continue;
        }
        if boundary
            && let Some(scheme) = ["https://", "http://", "udp://", "wss://", "ws://"]
                .into_iter()
                .find(|s| starts_with_ignore_case(rest, s))
        {
            let end = token_end(rest);
            let url = &rest[..end];
            let host_end = url[scheme.len()..]
                .find(['/', '?', '#'])
                .map_or(url.len(), |h| h + scheme.len());
            // Credentials before the host are secret too.
            let host = &url[scheme.len()..host_end];
            let host = host.rsplit('@').next().unwrap_or(host);
            out.push_str(&url[..scheme.len()]);
            out.push_str(host);
            if host_end < url.len() {
                out.push_str("/<redacted>");
            }
            i += end;
            continue;
        }
        if boundary && starts_with_ignore_case(rest, "bearer ") {
            let token = rest["bearer".len()..].trim_start_matches(' ');
            let scheme = rest.len() - token.len();
            out.push_str(&rest[..scheme]);
            out.push_str("<redacted>");
            i += scheme + token_end(token);
            continue;
        }
        if boundary
            && let Some((skipped, quoted)) = SECRET_KEYS.iter().find_map(|k| {
                starts_with_ignore_case(rest, k)
                    .then(|| separator(&rest[k.len()..]))
                    .flatten()
                    .map(|(sep, quoted)| (k.len() + sep, quoted))
            })
        {
            let value = &rest[skipped..];
            let end = if quoted {
                quoted_end(value)
            } else {
                value
                    .bytes()
                    .position(|b| ends_token(b) || b == b'&' || b == b',')
                    .unwrap_or(value.len())
            };
            out.push_str(&rest[..skipped]);
            out.push_str("<redacted>");
            i += skipped + end;
            continue;
        }
        let drive = b.is_ascii_alphabetic()
            && rest.as_bytes().get(1) == Some(&b':')
            && matches!(rest.as_bytes().get(2), Some(b'\\' | b'/'));
        let unc = rest.starts_with("\\\\");
        let unix = (b == b'/' || rest.starts_with("~/"))
            && (i == 0 || matches!(bytes[i - 1], b' ' | b'(' | b'=' | b'"' | b'\'' | b'['))
            && rest
                .as_bytes()
                .get(if b == b'~' { 2 } else { 1 })
                .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_'));
        if boundary && (drive || unc) || unix {
            out.push_str("<path>");
            i += path_end(rest).max(1);
            continue;
        }
        if boundary
            && b == b'['
            && let Some(len) = ipv6(rest)
        {
            out.push_str("<address>");
            i += len;
            continue;
        }
        if boundary && b.is_ascii_hexdigit() {
            let run = rest.bytes().take_while(u8::is_ascii_hexdigit).count();
            if run >= 32
                && !rest
                    .as_bytes()
                    .get(run)
                    .is_some_and(u8::is_ascii_alphanumeric)
            {
                out.push_str("<hash>");
                i += run;
                continue;
            }
        }
        if boundary && b.is_ascii_digit() {
            if let Some(len) = ipv4(rest) {
                out.push_str("<address>");
                i += len;
            } else {
                // Copy the whole number, so a version's tail is not re-read
                // as an address.
                let run = rest
                    .bytes()
                    .take_while(|b| b.is_ascii_digit() || *b == b'.')
                    .count();
                out.push_str(&rest[..run]);
                i += run;
            }
            continue;
        }
        let next = rest.chars().next().expect("not at the end");
        out.push(next);
        i += next.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magnets_hashes_and_urls() {
        assert_eq!(
            text("open magnet:?xt=urn:btih:abc&dn=Night+Train&tr=udp://t:1 now"),
            "open magnet:<redacted> now"
        );
        assert_eq!(
            text("hash 0123456789abcdef0123456789abcdef01234567 ok"),
            "hash <hash> ok"
        );
        assert_eq!(text("short abcdef1234 ok"), "short abcdef1234 ok");
        assert_eq!(
            text("GET https://user:pw@api.example.org/3/search?query=Night&api_key=x failed"),
            "GET https://api.example.org/<redacted> failed"
        );
        assert_eq!(
            text("host https://example.org fine"),
            "host https://example.org fine"
        );
    }

    #[test]
    fn secret_parameters() {
        assert_eq!(text("token=abc.def&x=1"), "token=<redacted>&x=1");
        assert_eq!(text("Password: hunter2 rest"), "Password: <redacted> rest");
        assert_eq!(text("monkey=1 apikey=zz"), "monkey=1 apikey=<redacted>");
        // Reply excerpts in provider errors are JSON or headers.
        assert_eq!(
            text(r#"unreadable: {"token":"eyJhbGciOi.x","user":"ada"}"#),
            r#"unreadable: {"token":"<redacted>","user":"ada"}"#
        );
        assert_eq!(
            text(r#"{"password" : "hunter2"}"#),
            r#"{"password" : "<redacted>"}"#
        );
        assert_eq!(text("api_key = zz rest"), "api_key = <redacted> rest");
        assert_eq!(
            text("Authorization: Bearer eyJ.abc-def rest"),
            "Authorization: Bearer <redacted> rest"
        );
        assert_eq!(text("Bearer   eyJ.abc rest"), "Bearer   <redacted> rest");
        // A quoted value runs to its closing quote, or to the cut.
        assert_eq!(
            text(r#"{"password":"a b, c&d \"e\" f","n":1}"#),
            r#"{"password":"<redacted>","n":1}"#
        );
        assert_eq!(text(r#"{"token":"eyJ abc"#), r#"{"token":"<redacted>"#);
        assert_eq!(
            text("{\"secret\"\t:\n \"a b\"}"),
            "{\"secret\"\t:\n \"<redacted>\"}"
        );
    }

    #[test]
    fn paths() {
        assert_eq!(
            text(r"Cannot open C:\Users\Ada Lovelace\Videos\Night Train.mkv: denied"),
            "Cannot open <path>: denied"
        );
        assert_eq!(text("file /home/ada/My Films/a.mkv"), "file <path>");
        assert_eq!(
            text("open ~/Movies/x.mp4, retrying"),
            "open <path>, retrying"
        );
        assert_eq!(text(r"share \\nas\films\x.mkv"), "share <path>");
        // Not paths.
        assert_eq!(text("A/V 0.01 s"), "A/V 0.01 s");
        assert_eq!(text("12 / 30 s"), "12 / 30 s");
        assert_eq!(text("bt.2020/pq"), "bt.2020/pq");
    }

    #[test]
    fn addresses() {
        assert_eq!(
            text("peer 192.168.1.20:6881 stalled"),
            "peer <address> stalled"
        );
        assert_eq!(text("peer [2001:db8::1]:51413 gone"), "peer <address> gone");
        assert_eq!(text("from 10.0.0.1."), "from <address>.");
        assert_eq!(text("mpv 0.41.0.1.2"), "mpv 0.41.0.1.2");
        assert_eq!(text("ratio 1.25"), "ratio 1.25");
    }

    #[test]
    fn unicode_passes_through() {
        assert_eq!(text("千と千尋 · Ω"), "千と千尋 · Ω");
    }

    #[test]
    fn sensitive_values_hide_unless_enabled() {
        assert_eq!(format!("{}", Sensitive("Night Train")), "<redacted>");
    }
}
