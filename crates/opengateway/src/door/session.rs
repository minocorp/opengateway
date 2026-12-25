use std::sync::{Mutex, PoisonError};

use axum::http::{HeaderMap, header};

const LASTS: i64 = 10 * 60_000;
// A code that is shown again has to leave time to use it.
const SHOWN_AGAIN_WHILE: i64 = LASTS / 2;
const WRONG_GUESSES: usize = 100;
// No 0 O, 1 I L, 8 B, S 5 or U V.
const LETTERS: &[u8] = b"ACDEFGHJKMNPQRTVWXY2345679";
const KEY_LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
const CODE_LENGTH: usize = 12;

pub(crate) const COOKIE: &str = "opengateway";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Opens {
    Page,
    Computer,
}

fn random(letters: &[u8], length: usize) -> Result<String, getrandom::Error> {
    // Bytes past the last whole multiple would favour the first letters.
    let fair = 256 - 256 % letters.len();
    let mut drawn = String::with_capacity(length);
    while drawn.len() < length {
        let mut bytes = [0; 64];
        getrandom::fill(&mut bytes)?;
        drawn.extend(
            bytes
                .iter()
                .filter(|byte| usize::from(**byte) < fair)
                .filter_map(|byte| letters.get(usize::from(*byte) % letters.len()))
                .map(|letter| char::from(*letter))
                .take(length - drawn.len()),
        );
    }
    Ok(drawn)
}

pub(crate) fn new_key() -> Result<String, getrandom::Error> {
    Ok(format!("og_{}", random(KEY_LETTERS, 40)?))
}

pub(crate) fn new_id() -> Result<String, getrandom::Error> {
    random(LETTERS, CODE_LENGTH)
}

// Takes as long for a wrong first letter as for a wrong last one.
fn is_same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |all, (a, b)| all | (a ^ b))
            == 0
}

#[derive(Debug)]
struct Code {
    text: String,
    opens: Opens,
    until: i64,
}

#[derive(Debug, Default)]
struct Known {
    codes: Vec<Code>,
    wrong: Vec<i64>,
}

impl Known {
    fn find(&mut self, text: &str, opens: Opens, now: i64) -> Option<usize> {
        self.codes.retain(|code| code.until > now);
        self.wrong.retain(|at| now - at < LASTS);
        if self.wrong.len() >= WRONG_GUESSES {
            return None;
        }
        // All of them are compared, whichever matches.
        let found = self
            .codes
            .iter()
            .enumerate()
            .fold(None, |found, (at, code)| {
                if is_same(&code.text, text) && code.opens == opens {
                    Some(at)
                } else {
                    found
                }
            });
        if found.is_none() {
            self.wrong.push(now);
        }
        found
    }
}

// Codes that work once, for ten minutes. They are not kept over a restart.
#[derive(Debug, Default)]
pub(crate) struct Codes(Mutex<Known>);

impl Codes {
    fn known(&self) -> std::sync::MutexGuard<'_, Known> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn fresh(&self, opens: Opens, now: i64) -> Result<String, getrandom::Error> {
        let text = random(LETTERS, CODE_LENGTH)?;
        let mut known = self.known();
        known.codes.retain(|code| code.until > now);
        known.codes.push(Code {
            text: text.clone(),
            opens,
            until: now + LASTS,
        });
        Ok(text)
    }

    // The one a page already shows, so that renewing it does not change what is there.
    pub(crate) fn shown(&self, opens: Opens, now: i64) -> Result<String, getrandom::Error> {
        let open = self
            .known()
            .codes
            .iter()
            .rev()
            .find(|code| code.opens == opens && code.until - now > SHOWN_AGAIN_WHILE)
            .map(|code| code.text.clone());
        open.map_or_else(|| self.fresh(opens, now), Ok)
    }

    pub(crate) fn is_open(&self, text: &str, opens: Opens, now: i64) -> bool {
        self.known().find(text, opens, now).is_some()
    }

    pub(crate) fn take(&self, text: &str, opens: Opens, now: i64) -> bool {
        let mut known = self.known();
        let found = known.find(text, opens, now);
        if let Some(at) = found {
            known.codes.swap_remove(at);
        }
        found.is_some()
    }
}

fn text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

pub(crate) fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(found, _)| *found == name)
        .map(|(_, value)| value)
}

fn is_https(headers: &HeaderMap) -> bool {
    text(headers, "x-forwarded-proto") == Some("https")
}

pub(crate) fn keeps_cookie(headers: &HeaderMap, key: &str) -> String {
    let secure = if is_https(headers) { "; Secure" } else { "" };
    format!("{COOKIE}={key}; Path=/; HttpOnly; SameSite=Lax; Max-Age=34560000{secure}")
}

// The host and port the caller used. It goes into links and into a shell script, so nothing that
// could mean something there passes.
fn host(headers: &HeaderMap) -> Option<&str> {
    text(headers, "host").filter(|host| {
        !host.is_empty()
            && host.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']' | b'_')
            })
    })
}

// How the caller reached this server, also through a proxy that ends HTTPS.
pub(crate) fn reached_at(headers: &HeaderMap) -> Option<String> {
    let scheme = if is_https(headers) { "https" } else { "http" };
    host(headers).map(|host| format!("{scheme}://{host}"))
}

pub(crate) fn is_loopback(address: &str) -> bool {
    ["//localhost", "//127.", "//[::1]"]
        .iter()
        .any(|mark| address.contains(mark))
}

// Whether a form was sent by a page of this server itself.
pub(crate) fn is_from_here(headers: &HeaderMap) -> bool {
    if let Some(site) = text(headers, "sec-fetch-site") {
        return site == "same-origin";
    }
    let origin = text(headers, "origin").and_then(|origin| origin.split_once("://"));
    origin.is_some_and(|(_, at)| Some(at) == host(headers))
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| {
                let name = axum::http::HeaderName::from_static(name);
                (name, HeaderValue::from_str(value).unwrap())
            })
            .collect()
    }

    #[test]
    fn a_code_works_once_for_what_it_was_made_for() {
        let codes = Codes::default();
        let code = codes.fresh(Opens::Page, 0).unwrap();
        assert_eq!(code.len(), 12);
        assert!(code.bytes().all(|b| LETTERS.contains(&b)));
        assert!(!codes.take(&code, Opens::Computer, 1));
        assert!(codes.is_open(&code, Opens::Page, 1));
        assert!(codes.take(&code, Opens::Page, 1));
        assert!(!codes.take(&code, Opens::Page, 1));
    }

    #[test]
    fn a_code_ends_after_ten_minutes() {
        let codes = Codes::default();
        let code = codes.fresh(Opens::Page, 0).unwrap();
        assert!(!codes.take(&code, Opens::Page, LASTS));
    }

    #[test]
    fn a_page_shows_the_same_code_while_it_has_time_left() {
        let codes = Codes::default();
        let first = codes.shown(Opens::Computer, 0).unwrap();
        assert_eq!(codes.shown(Opens::Computer, 1_000).unwrap(), first);
        assert_ne!(codes.shown(Opens::Computer, LASTS / 2).unwrap(), first);
    }

    #[test]
    fn guessing_ends_after_a_hundred() {
        let codes = Codes::default();
        let code = codes.fresh(Opens::Page, 0).unwrap();
        for _ in 0..WRONG_GUESSES {
            assert!(!codes.take("AAAAAAAAAAAA", Opens::Page, 1));
        }
        assert!(!codes.take(&code, Opens::Page, 1));
    }

    #[test]
    fn only_a_page_of_this_server_may_send_a_form() {
        let here = ("host", "gate:8787");
        assert!(is_from_here(&headers(&[
            here,
            ("origin", "http://gate:8787")
        ])));
        assert!(!is_from_here(&headers(&[
            here,
            ("origin", "http://evil.example")
        ])));
        assert!(!is_from_here(&headers(&[here, ("origin", "null")])));
        assert!(!is_from_here(&headers(&[here])));
        assert!(is_from_here(&headers(&[
            here,
            ("sec-fetch-site", "same-origin")
        ])));
        assert!(!is_from_here(&headers(&[
            here,
            ("sec-fetch-site", "same-site")
        ])));
    }

    #[test]
    fn a_host_that_could_mean_something_to_a_shell_is_not_repeated() {
        assert_eq!(reached_at(&headers(&[("host", "a'$(id)")])), None);
        let proxied = headers(&[("host", "og.example"), ("x-forwarded-proto", "https")]);
        assert_eq!(reached_at(&proxied).as_deref(), Some("https://og.example"));
    }
}
