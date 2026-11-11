//! Secret redaction for configuration documents shown by the management API.
//!
//! Secrets are found with the YAML parser (so comments and quoting cannot hide or fake
//! them) and replaced in place by `"<redacted:N>"`, numbered in document order; the rest
//! of the text keeps its formatting. A candidate sent back may keep a placeholder to keep
//! the stored value. Placeholders are only accepted where a secret belongs, so a value can
//! never be moved into a field that reads show unredacted.

use std::collections::HashMap;

use granit_parser::{Event, Parser, ScalarStyle};

/// Key names whose values are secrets, compared in lowercase.
const SECRET_KEYS: &[&str] = &[
    "api_key",
    "api-key",
    "apikey",
    "password",
    "passwd",
    "secret",
    "token",
    "client_secret",
    "private_key",
    "hmac_key",
    "eab_hmac_key",
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "x-api-key",
];
const SECRET_SUFFIXES: &[&str] = &[
    "_secret",
    "-secret",
    "_token",
    "-token",
    "_password",
    "-password",
    "_api_key",
    "-api-key",
];

fn secret_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    SECRET_KEYS.contains(&k.as_str()) || SECRET_SUFFIXES.iter().any(|s| k.ends_with(s))
}

/// Whether the value at `path` (mapping keys from the root; sequence items are `[]`) is a
/// secret: a secret key name, or a password hash under `basic_auth.users`.
fn secret_path(path: &[String]) -> bool {
    let Some(last) = path.last() else {
        return false;
    };
    if secret_key(last) {
        return true;
    }
    let n = path.len();
    n >= 3 && path[n - 2] == "users" && path[n - 3] == "basic_auth"
}

#[derive(Clone, Debug)]
pub struct Secret {
    /// Byte range of the scalar in the source.
    pub start: usize,
    pub end: usize,
    /// The decoded value.
    pub value: String,
    pub multiline: bool,
}

enum Frame {
    Map { key: Option<String>, want_key: bool },
    Seq,
}

/// Every secret scalar of `text`, in document order.
pub fn find_secrets(text: &str) -> Result<Vec<Secret>, String> {
    let mut stack: Vec<Frame> = Vec::new();
    let mut path: Vec<String> = Vec::new();
    let mut anchors: HashMap<usize, Secret> = HashMap::new();
    let mut out: Vec<Secret> = Vec::new();
    // End of the previous event: a block scalar's span starts at its content, and its
    // `|` / `>` header lies between that and the key.
    let mut last_end = 0usize;
    // The key of the value being read, or `[]` inside a sequence.
    fn value_path(stack: &[Frame], path: &[String]) -> Option<Vec<String>> {
        let mut p = path.to_vec();
        match stack.last()? {
            Frame::Map {
                key,
                want_key: false,
            } => p.push(key.clone().unwrap_or_default()),
            Frame::Map { want_key: true, .. } => return None,
            Frame::Seq => p.push("[]".into()),
        }
        Some(p)
    }
    fn done_value(stack: &mut [Frame]) {
        if let Some(Frame::Map { want_key, .. }) = stack.last_mut() {
            *want_key = true;
        }
    }
    for ev in Parser::new_from_str(text) {
        let (ev, span) = ev.map_err(|e| format!("YAML: {e}"))?;
        let (start, end) = match (span.start.byte_offset(), span.end.byte_offset()) {
            (Some(s), Some(e)) if s <= e && e <= text.len() => (s, e),
            _ => (0, 0),
        };
        let prev_end = last_end;
        last_end = end.max(last_end);
        match ev {
            Event::Scalar(value, style, anchor, _) => {
                let multiline = matches!(style, ScalarStyle::Literal | ScalarStyle::Folded);
                let start = if multiline {
                    let head = &text[prev_end.min(start)..start];
                    match head.find(['|', '>']) {
                        Some(i) => prev_end + i,
                        None => return Err("cannot locate a block scalar header".into()),
                    }
                } else {
                    start
                };
                if let Some(Frame::Map { key, want_key }) = stack.last_mut()
                    && *want_key
                {
                    *key = Some(value.into_owned());
                    *want_key = false;
                    continue;
                }
                let p = value_path(&stack, &path).unwrap_or_default();
                let s = Secret {
                    start,
                    end,
                    value: value.into_owned(),
                    multiline,
                };
                if secret_path(&p) {
                    if end <= start {
                        return Err("cannot locate a secret value in the document".into());
                    }
                    out.push(s.clone());
                }
                if anchor != 0 {
                    anchors.insert(anchor, s);
                }
                done_value(&mut stack);
            }
            Event::Alias(id) => {
                let p = value_path(&stack, &path).unwrap_or_default();
                if secret_path(&p) || p.last().is_some_and(|k| k == "users") {
                    // The secret is written where the anchor is defined.
                    match anchors.get(&id) {
                        Some(s) if secret_path(&p) => out.push(s.clone()),
                        _ => {
                            return Err(
                                "secrets given through YAML aliases of collections cannot be \
                                 redacted; write them in place"
                                    .into(),
                            );
                        }
                    }
                }
                done_value(&mut stack);
            }
            Event::MappingStart(..) | Event::SequenceStart(..) => {
                let seg = match stack.last_mut() {
                    Some(Frame::Map { key, want_key }) => {
                        if *want_key {
                            // A collection as a key: never a secret name.
                            *key = Some(String::new());
                            *want_key = false;
                        }
                        Some(key.clone().unwrap_or_default())
                    }
                    Some(Frame::Seq) => Some("[]".into()),
                    None => None,
                };
                if let Some(seg) = seg {
                    path.push(seg);
                }
                stack.push(if matches!(ev, Event::MappingStart(..)) {
                    Frame::Map {
                        key: None,
                        want_key: true,
                    }
                } else {
                    Frame::Seq
                });
            }
            Event::MappingEnd | Event::SequenceEnd => {
                stack.pop();
                if !stack.is_empty() {
                    path.pop();
                }
                done_value(&mut stack);
            }
            _ => {}
        }
    }
    out.sort_by_key(|s| s.start);
    out.dedup_by_key(|s| s.start);
    Ok(out)
}

fn placeholder(n: usize) -> String {
    format!("\"<redacted:{n}>\"")
}

/// Trailing line breaks of a block scalar belong to the layout, not to the placeholder.
fn trailing_newlines(raw: &str) -> &str {
    let trimmed = raw.trim_end_matches(['\n', '\r']);
    &raw[trimmed.len()..]
}

/// `text` with every secret replaced by its placeholder, and how many there were.
pub fn redact(text: &str) -> Result<(String, usize), String> {
    let secrets = find_secrets(text)?;
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (i, s) in secrets.iter().enumerate() {
        out.push_str(&text[at..s.start]);
        out.push_str(&placeholder(i + 1));
        out.push_str(trailing_newlines(&text[s.start..s.end]));
        at = s.end;
    }
    out.push_str(&text[at..]);
    // Fail closed: what is shown must still be a document whose secrets are all hidden.
    let check = find_secrets(&out)?;
    if check.len() != secrets.len() || check.iter().any(|s| !is_placeholder(&s.value)) {
        return Err("the document could not be redacted safely".into());
    }
    Ok((out, secrets.len()))
}

fn is_placeholder(v: &str) -> bool {
    placeholder_index(v).is_some()
}

fn placeholder_index(v: &str) -> Option<usize> {
    let n = v.strip_prefix("<redacted:")?.strip_suffix('>')?;
    if n.is_empty() || n.len() > 6 || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    n.parse().ok().filter(|&n| n > 0)
}

/// Replace the placeholders of `candidate` by the values they stand for in `base`.
/// A placeholder must sit where a secret belongs and name a secret of `base`.
pub fn restore(candidate: &str, base: &str) -> Result<String, String> {
    if !candidate.contains("<redacted:") {
        return Ok(candidate.to_string());
    }
    let originals = find_secrets(base)?;
    let secret_spans = find_secrets(candidate)?;
    // Every scalar that looks like a placeholder, wherever it is.
    let mut spans = Vec::new();
    for ev in Parser::new_from_str(candidate) {
        let (ev, span) = ev.map_err(|e| format!("YAML: {e}"))?;
        let Event::Scalar(v, ..) = ev else {
            continue;
        };
        let start = span.start.byte_offset().unwrap_or(usize::MAX);
        let end = span.end.byte_offset().unwrap_or(0);
        let at_secret = secret_spans.iter().any(|s| s.start == start);
        if let Some(n) = placeholder_index(&v) {
            if !at_secret {
                return Err(format!(
                    "<redacted:{n}> may only stand where a secret belongs; enter the value \
                     itself to use it elsewhere"
                ));
            }
            spans.push((start, end, n));
        } else if at_secret && v.contains("<redacted:") {
            return Err(
                "a redacted placeholder was edited; keep it as is or replace the \
                        whole value"
                    .into(),
            );
        }
    }
    spans.sort_by_key(|s| s.0);
    let mut out = String::with_capacity(candidate.len());
    let mut at = 0;
    for (start, end, n) in spans {
        let orig = originals
            .get(n - 1)
            .ok_or_else(|| format!("<redacted:{n}> does not exist in the base revision"))?;
        out.push_str(&candidate[at..start]);
        let raw = &base[orig.start..orig.end];
        if orig.multiline {
            // A block scalar depends on indentation; insert its value quoted instead.
            out.push_str(&serde_json::to_string(&orig.value).map_err(|e| e.to_string())?);
        } else {
            out.push_str(raw.trim_end_matches(['\n', '\r']));
        }
        out.push_str(trailing_newlines(&candidate[start..end]));
        at = end;
    }
    out.push_str(&candidate[at..]);
    if out.contains("<redacted:") && find_secrets(&out)?.iter().any(|s| is_placeholder(&s.value)) {
        return Err("unresolved redacted placeholder".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = r#"# CrowdSec bouncer
crowdsec:
  lapi_url: http://127.0.0.1:8080
  api_key: s3cr3t-key   # inline comment
  api_key_file: /etc/key
sites:
  - id: app
    hosts: [app.example]
    headers:
      request:
        set:
          Authorization: "Bearer abc"
          X-Upstream-Token: 'tok'
          X-Plain: visible
    plugins:
      - basic_auth:
          users:
            alice: $2b$12$hashhashhash
            bob: |
              multi
              line
upstreams:
  web:
    backends: [127.0.0.1:8080]
"#;

    #[test]
    fn finds_every_secret_and_nothing_else() {
        let s = find_secrets(DOC).unwrap();
        let values: Vec<&str> = s.iter().map(|s| s.value.as_str()).collect();
        assert_eq!(
            values,
            [
                "s3cr3t-key",
                "Bearer abc",
                "tok",
                "$2b$12$hashhashhash",
                "multi\nline\n"
            ]
        );
    }

    #[test]
    fn redaction_keeps_layout_and_hides_values() {
        let (r, n) = redact(DOC).unwrap();
        assert_eq!(n, 5);
        for secret in ["s3cr3t-key", "Bearer abc", "'tok'", "hashhash", "multi"] {
            assert!(!r.contains(secret), "{secret} leaked:\n{r}");
        }
        assert!(r.contains("api_key: \"<redacted:1>\"   # inline comment"));
        assert!(r.contains("X-Plain: visible"));
        assert!(r.contains("api_key_file: /etc/key"));
        assert!(r.contains("# CrowdSec bouncer"));
        crate::config::parse(&r.replace("$2b", "x")).ok();
    }

    #[test]
    fn unchanged_round_trip_is_exact_for_inline_values() {
        let doc = DOC.replace(
            "            bob: |\n              multi\n              line\n",
            "",
        );
        let (r, _) = redact(&doc).unwrap();
        assert_eq!(restore(&r, &doc).unwrap(), doc);
    }

    #[test]
    fn block_secrets_come_back_quoted() {
        let (r, _) = redact(DOC).unwrap();
        let back = restore(&r, DOC).unwrap();
        assert!(back.contains("bob: \"multi\\nline\\n\""), "{back}");
        let after: Vec<String> = find_secrets(&back)
            .unwrap()
            .into_iter()
            .map(|s| s.value)
            .collect();
        let before: Vec<String> = find_secrets(DOC)
            .unwrap()
            .into_iter()
            .map(|s| s.value)
            .collect();
        assert_eq!(after, before);
    }

    #[test]
    fn new_values_replace_placeholders() {
        let (r, _) = redact(DOC).unwrap();
        let edited = r.replace("\"<redacted:1>\"", "new-key");
        let back = restore(&edited, DOC).unwrap();
        assert!(back.contains("api_key: new-key"));
        assert!(back.contains("Authorization: \"Bearer abc\""));
    }

    #[test]
    fn placeholders_cannot_move_to_visible_fields() {
        let (r, _) = redact(DOC).unwrap();
        let moved = r.replace("X-Plain: visible", "X-Plain: \"<redacted:1>\"");
        assert!(
            restore(&moved, DOC)
                .unwrap_err()
                .contains("where a secret belongs")
        );
        let comment = format!("{r}\n# <redacted:1>\n");
        // A comment is not a scalar: it stays a placeholder and leaks nothing.
        let back = restore(&comment, DOC).unwrap();
        assert!(back.ends_with("\n# <redacted:1>\n"), "{back}");
        assert_eq!(back.matches("s3cr3t").count(), 1);
    }

    #[test]
    fn unknown_or_edited_placeholders_are_rejected() {
        let (r, _) = redact(DOC).unwrap();
        let unknown = r.replace("<redacted:1>", "<redacted:9>");
        assert!(
            restore(&unknown, DOC)
                .unwrap_err()
                .contains("does not exist")
        );
        let edited = r.replace("\"<redacted:1>\"", "\"<redacted:1>x\"");
        assert!(restore(&edited, DOC).unwrap_err().contains("edited"));
    }

    #[test]
    fn aliases() {
        let doc = "x: &k s3cr3t\ncrowdsec:\n  api_key: *k\n";
        let (r, n) = redact(doc).unwrap();
        assert_eq!(n, 1);
        assert!(!r.contains("s3cr3t"), "{r}");
        let users =
            "u: &u {alice: hash}\nsites:\n  - plugins:\n      - basic_auth:\n          users: *u\n";
        assert!(redact(users).is_err());
    }

    #[test]
    fn no_secrets_no_change() {
        let doc = "upstreams:\n  web:\n    backends: [127.0.0.1:1]\n";
        assert_eq!(redact(doc).unwrap(), (doc.to_string(), 0));
        assert_eq!(restore(doc, doc).unwrap(), doc);
    }
}
