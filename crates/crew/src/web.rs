// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Asking a web server: with the certificates of the system and the proxy of the session, and without a word about the PC or the user.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use regex::Regex;
use ureq::config::ConfigBuilder;
use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig, parse_pem};
use ureq::typestate::AgentScope;

use crate::pc::Pc;
use crate::tr;

/// Where distros keep the certificates that a secure connection is checked with.
const CERTIFICATES: [&str; 6] = [
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/ca-bundle.pem",
    "/var/lib/ca-certificates/ca-bundle.pem",
    "/etc/ssl/cert.pem",
];

/// The certificates of the system, because a company can have its own there. Without any, those that came with the app.
fn roots(pc: &Pc) -> RootCerts {
    let own = pc.env_path("SSL_CERT_FILE");
    let file = own.into_iter().chain(CERTIFICATES.map(|place| pc.path(place))).find_map(|place| std::fs::read(place).ok()).unwrap_or_default();
    let certificate = |item| if let Ok(PemItem::Certificate(one)) = item { Some(one) } else { None };
    let all: Vec<Certificate<'static>> = parse_pem(&file).filter_map(certificate).collect();
    if all.is_empty() { RootCerts::WebPki } else { RootCerts::Specific(Arc::new(all)) }
}

/// The proxy that the user's session names, unless this host is to be reached without it. One that can't be used is an error: a question that goes
/// out past it would show an address that is to stay hidden.
fn proxy(pc: &Pc, host: &str) -> Result<Option<ureq::Proxy>, ureq::Error> {
    let named = |name: &str| pc.env(name).or_else(|| pc.env(&name.to_uppercase())).filter(|value| !value.trim().is_empty());
    let direct = |one: &str| {
        let one = one.trim();
        let inside = one.trim_start_matches('*').trim_start_matches('.');
        one == "*" || !inside.is_empty() && host.strip_suffix(inside).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
    };
    if named("no_proxy").is_some_and(|list| list.split(',').any(direct)) {
        return Ok(None);
    }
    named("https_proxy").or_else(|| named("all_proxy")).map(|address| ureq::Proxy::new(address.trim())).transpose()
}

pub fn has_proxy(pc: &Pc, host: &str) -> bool {
    !matches!(proxy(pc, host), Ok(None))
}

/// The name of the server in an address.
pub fn host_of(address: &str) -> &str {
    address.split("://").nth(1).and_then(|rest| rest.split(['/', ':']).next()).unwrap_or_default()
}

pub fn bad_proxy() -> String {
    tr!("The proxy that is set for your session can't be used, so nothing was asked: a question past it would show your address.")
}

pub fn nonsense() -> String {
    tr!("The service gave an answer that makes no sense. Try again later.")
}

/// Why there is no answer.
pub fn trouble(error: &ureq::Error) -> String {
    match error {
        ureq::Error::StatusCode(code) => tr!("The service answered with the error {code}. Try again later.", code),
        ureq::Error::InvalidProxyUrl => bad_proxy(),
        _ => tr!("The service couldn't be reached. Is this PC online?"),
    }
}

/// For questions to one host. patience: seconds for a whole question. more: what else is to be said about it.
pub fn agent(
    pc: &Pc,
    host: &str,
    patience: u64,
    more: impl FnOnce(ConfigBuilder<AgentScope>) -> ConfigBuilder<AgentScope>,
) -> Result<ureq::Agent, ureq::Error> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(patience)))
        .user_agent("Tux-Crew")
        .tls_config(TlsConfig::builder().root_certs(roots(pc)).build())
        .proxy(proxy(pc, host)?);
    Ok(more(config).build().into())
}

/// Seconds since 1970 of "2026-06-01T10:00:00Z", "2026-06-01 10:00 UTC" or "2026-06-01".
pub fn utc(text: &str) -> Option<i64> {
    static FORM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([0-9]{4})-([0-9]{2})-([0-9]{2})(?:[T ]([0-9]{2}):([0-9]{2})(?::([0-9]{2}))?(?:Z| UTC))?$").expect("a good pattern")
    });
    let parts = FORM.captures(text)?;
    let [year, month, day, hour, minute, second] = [1, 2, 3, 4, 5, 6].map(|n| parts.get(n).and_then(|p| p.as_str().parse::<i64>().ok()).unwrap_or(0));
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    Some(seconds([year, month, day, hour, minute, second]))
}

/// Seconds since 1970 of a moment in UTC: year, month, day, hour, minute, second.
fn seconds([year, month, day, hour, minute, second]: [i64; 6]) -> i64 {
    // the year begins in March here, so that the odd day is its last one
    let (year, month) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = 365 * year + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400) + (153 * month + 2) / 5 + day - 719_469;
    ((days * 24 + hour) * 60 + minute) * 60 + second
}

/// The same of "Tue, 15 Nov 1994 08:12:31 GMT", as web servers say it.
pub fn http_date(text: &str) -> Option<f64> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let [_, day, month, year, time, "GMT"] = text.split_whitespace().collect::<Vec<_>>()[..] else { return None };
    let month = MONTHS.iter().position(|name| *name == month)? as i64 + 1;
    let [hour, minute, second] = time.split(':').map(|n| n.parse::<i64>().ok()).collect::<Option<Vec<_>>>()?[..] else { return None };
    Some(seconds([year.parse().ok()?, month, day.parse().ok()?, hour, minute, second]) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn pretend() -> (Pc, TempDir) {
        let folder = tempfile::tempdir().unwrap();
        (Pc::pretend(folder.path()), folder)
    }

    #[test]
    fn hosts_that_are_reached_without_the_proxy() {
        let (pc, _folder) = pretend();
        let pc = pc.with_env("HTTPS_PROXY", "http://127.0.0.1:3128");
        assert!(proxy(&pc, "api.example.invalid").unwrap().is_some());
        for (list, direct) in [("example.invalid", true), ("other, .example.invalid", true), ("*", true), ("ample.invalid", false), (",", false)] {
            let pc = pc.clone().with_env("no_proxy", list);
            assert_eq!(proxy(&pc, "api.example.invalid").unwrap().is_none(), direct, "{list}");
        }
    }

    /// Nothing listens there, so each question ends at the proxy. One that went past it would find the server.
    #[test]
    fn no_question_goes_past_the_proxy() {
        let (pc, _folder) = pretend();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let shut = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let address = format!("http://localhost:{}/", server.local_addr().unwrap().port());
        for (name, value) in [("https_proxy", "socks5"), ("ALL_PROXY", "socks5"), ("all_proxy", "http"), ("https_proxy", "odd")] {
            let pc = pc.clone().with_env(name, format!("{value}://127.0.0.1:{shut}"));
            let said = agent(&pc, "localhost", 5, |config| config).and_then(|agent| agent.get(&address).call());
            assert!(said.is_err(), "{name} {value}");
        }
        server.set_nonblocking(true).unwrap();
        assert!(server.accept().is_err());
        assert!(proxy(&pc.with_env("https_proxy", " "), "a").unwrap().is_none());
    }

    #[test]
    fn the_certificates_of_the_system() {
        let (pc, _folder) = pretend();
        assert!(matches!(roots(&pc), RootCerts::WebPki));
        pc.put(CERTIFICATES[1], "# nothing in it\n");
        assert!(matches!(roots(&pc), RootCerts::WebPki));
        pc.put(CERTIFICATES[0], "-----BEGIN CERTIFICATE-----\nMAA=\n-----END CERTIFICATE-----\n");
        assert!(matches!(roots(&pc), RootCerts::Specific(all) if all.len() == 1));
    }

    #[test]
    fn dates() {
        for (text, at) in [
            ("1970-01-01", Some(0)),
            ("2000-02-29T00:00:01Z", Some(951_782_401)),
            ("2026-05-01 10:00 UTC", Some(1_777_629_600)),
            ("2026-13-01", None),
            ("2026-05-01T10:00:00", None),
            ("soon", None),
        ] {
            assert_eq!(utc(text), at, "{text}");
        }
    }

    #[test]
    fn the_time_of_a_server() {
        assert_eq!(http_date("Thu, 01 Jan 1970 00:01:05 GMT"), Some(65.0));
        assert_eq!(http_date("Fri, 25 Dec 2026 20:15:00 GMT"), utc("2026-12-25 20:15 UTC").map(|at| at as f64));
        for bad in ["", "Fri, 25 Dec 2026", "Fri, 25 Foo 2026 20:15:00 GMT", "a b c d e f"] {
            assert_eq!(http_date(bad), None, "{bad}");
        }
    }
}
