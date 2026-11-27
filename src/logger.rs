//! Minimal error-log writer for the `log` facade: one line per record on stderr.
//! Pingora points stderr at `server.error_log` when daemonized.

use std::io::Write;

use log::{Level, LevelFilter, Log, Metadata, Record};

use crate::timefmt;

/// Pingora logs this as an error when a pooled upstream connection is still held by its
/// idle watcher, a task on another worker thread that is just letting go of it (more
/// likely with `work_stealing: false`). Nothing fails: the request opens a new connection.
/// It is counted (conduit_upstream_reuse_lost_total) and logged at debug instead.
fn benign(record: &Record<'_>) -> bool {
    record.level() == Level::Error
        && record.target() == "pingora_core::connectors"
        && record.args().as_str() == Some("failed to acquire reusable stream")
}

/// Pingora's cache asks for a dictionary to compress the headers of cached responses
/// (useful for its disk storage); conduit's cache keeps them in memory as they are. Logged
/// once, at the first cached response, at debug instead of warn.
fn chatty(record: &Record<'_>) -> bool {
    record.target() == "pingora_cache::meta"
        && record
            .args()
            .as_str()
            .is_some_and(|m| m.starts_with("no header compression dictionary loaded"))
}

/// Pingora logs every failed client TLS handshake as an error ("Downstream handshake error
/// from ADDR: ..." and "Downstream handshake timeout"). On a public address most come from
/// scanners and clients that give up, thousands an hour at times, and drown the errors that
/// matter. They are counted by reason (conduit_tls_handshake_failures_total) and logged at
/// debug instead. `None` for any other record.
fn handshake_failure(record: &Record<'_>) -> Option<&'static str> {
    if record.level() != Level::Error || record.target() != "pingora_core::services::listening" {
        return None;
    }
    let msg = record.args().to_string();
    if msg == "Downstream handshake timeout" {
        return Some("timeout");
    }
    msg.starts_with("Downstream handshake error")
        .then(|| handshake_reason(&msg))
}

/// The reason label for a handshake error, from OpenSSL's or the system's wording.
fn handshake_reason(msg: &str) -> &'static str {
    const CLOSED: [&str; 4] = [
        "unexpected EOF",
        "Connection reset by peer",
        "Broken pipe",
        "Connection closed",
    ];
    const NOT_TLS: [&str; 3] = [
        ":http request:",
        ":https proxy request:",
        ":wrong version number:",
    ];
    const INCOMPATIBLE: [&str; 7] = [
        ":no suitable signature algorithm:",
        ":no shared cipher:",
        ":unsupported protocol:",
        ":version too low:",
        ":unknown protocol:",
        ":bad key share:",
        ":no shared signature algorithms:",
    ];
    let has = |words: &[&str]| words.iter().any(|w| msg.contains(w));
    if has(&NOT_TLS) {
        "not_tls"
    } else if has(&INCOMPATIBLE) {
        "incompatible"
    } else if has(&CLOSED) {
        "closed"
    } else {
        "other"
    }
}

struct Logger {
    level: LevelFilter,
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= self.level
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let mut level = record.level();
        let race = benign(record);
        if race {
            crate::metrics::UPSTREAM_REUSE_LOST.inc();
        }
        let handshake = handshake_failure(record);
        if let Some(reason) = handshake {
            crate::metrics::TLS_HANDSHAKE_FAILED
                .with_label_values(&[reason])
                .inc();
        }
        if race || handshake.is_some() || chatty(record) {
            if self.level < LevelFilter::Debug {
                return;
            }
            level = Level::Debug;
        }
        let line = format!(
            "{} {:<5} {}: {}\n",
            timefmt::rfc3339(timefmt::now_secs()),
            level,
            record.target(),
            record.args()
        );
        let _ = std::io::stderr().lock().write_all(line.as_bytes());
    }

    fn flush(&self) {}
}

/// Level from `CONDUIT_LOG` (error, warn, info, debug, trace); `info` by default.
pub fn init() {
    let level = std::env::var("CONDUIT_LOG")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(LevelFilter::Info);
    let logger: &'static Logger = Box::leak(Box::new(Logger { level }));
    if log::set_logger(logger).is_ok() {
        log::set_max_level(level);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_pool_race_is_benign() {
        let check = |level, target, args: std::fmt::Arguments<'_>| {
            benign(
                &Record::builder()
                    .level(level)
                    .target(target)
                    .args(args)
                    .build(),
            )
        };
        let msg = "failed to acquire reusable stream";
        assert!(check(
            Level::Error,
            "pingora_core::connectors",
            format_args!("failed to acquire reusable stream")
        ));
        assert!(!check(
            Level::Error,
            "pingora_core::connectors",
            format_args!("{msg} now")
        ));
        assert!(!check(
            Level::Error,
            "conduit::proxy",
            format_args!("failed to acquire reusable stream")
        ));
        assert!(!check(
            Level::Warn,
            "pingora_core::connectors",
            format_args!("failed to acquire reusable stream")
        ));
        let dict = |target| {
            chatty(
                &Record::builder()
                    .level(Level::Warn)
                    .target(target)
                    .args(format_args!("no header compression dictionary loaded - use set_compression_dict_content() or set_compression_dict_path() to set one"))
                    .build(),
            )
        };
        assert!(dict("pingora_cache::meta"));
        assert!(!dict("conduit::cache"));
    }

    #[test]
    fn failed_handshakes_are_counted_by_reason() {
        let check = |level, target, args: std::fmt::Arguments<'_>| {
            handshake_failure(
                &Record::builder()
                    .level(level)
                    .target(target)
                    .args(args)
                    .build(),
            )
        };
        let l = "pingora_core::services::listening";
        let from = |e: &str| {
            format!(
                "Downstream handshake error from 192.0.2.7:51234:  TLSHandshakeFailure context: TLS accept() failed: {e}"
            )
        };
        // As they appear in production (OpenSSL 3 wording).
        for (cause, reason) in [
            ("unexpected EOF", "closed"),
            ("Connection reset by peer (os error 104)", "closed"),
            (
                "error:0A000076:SSL routines:tls_choose_sigalg:no suitable signature algorithm:ssl/t1_lib.c:4686:",
                "incompatible",
            ),
            (
                "error:0A0000C1:SSL routines:tls_post_process_client_hello:no shared cipher:ssl/statem/statem_srvr.c:2509:",
                "incompatible",
            ),
            (
                "error:0A000102:SSL routines:tls_early_post_process_client_hello:unsupported protocol:ssl/statem/statem_srvr.c:1924:",
                "incompatible",
            ),
            (
                "error:0A00018C:SSL routines:tls_early_post_process_client_hello:version too low:ssl/statem/statem_srvr.c:1924:",
                "incompatible",
            ),
            (
                "error:0A00009C:SSL routines:tls_validate_record_header:http request:ssl/record/methods/tlsany_meth.c:68:",
                "not_tls",
            ),
            (
                "error:0A00009B:SSL routines:tls_validate_record_header:https proxy request:ssl/record/methods/tlsany_meth.c:71:",
                "not_tls",
            ),
            (
                "error:0A00010B:SSL routines:tls_validate_record_header:wrong version number:ssl/record/methods/tlsany_meth.c:77:",
                "not_tls",
            ),
            ("something new", "other"),
        ] {
            assert_eq!(
                check(Level::Error, l, format_args!("{}", from(cause))),
                Some(reason),
                "{cause}"
            );
        }
        assert_eq!(
            check(
                Level::Error,
                l,
                format_args!("Downstream handshake error: unexpected EOF")
            ),
            Some("closed")
        );
        assert_eq!(
            check(
                Level::Error,
                l,
                format_args!("Downstream handshake timeout")
            ),
            Some("timeout")
        );
        // Anything else from that module, or the same words elsewhere, is left alone.
        assert_eq!(
            check(
                Level::Error,
                l,
                format_args!("Accept() failed Too many open files")
            ),
            None
        );
        assert_eq!(
            check(
                Level::Error,
                "conduit::tls",
                format_args!("{}", from("unexpected EOF"))
            ),
            None
        );
        assert_eq!(
            check(Level::Warn, l, format_args!("{}", from("unexpected EOF"))),
            None
        );
    }
}
