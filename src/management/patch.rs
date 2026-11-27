//! Field-level edits of the configuration document that keep everything else as written:
//! comments, order, quoting, blank lines and keys this version of conduit does not know.
//!
//! A path names mapping keys and sequence items: `sites[id=app].hsts`,
//! `upstreams.web.backends`, `tls.certs[0].cert`. An edit sets a value (creating missing
//! keys on the way), removes one, or appends an item to a list. Values are JSON; they are
//! written as YAML, lists and maps in flow style on the key's own line (`[a, b]`,
//! `{ k: v }`), except a map appended to a block list, which gets a block of its own.
//!
//! The text is located with the YAML parser's source spans and changed in place; each edit
//! re-reads the result, and the whole document must still parse afterwards.

use granit_parser::{Event, Parser, ScalarStyle};
use serde::Deserialize;
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seg {
    Key(String),
    Index(usize),
    /// The item of a list of maps whose `key` is `value` (`sites[id=app]`).
    Find(String, String),
}

/// `sites[id=app].plugins[0]` → segments.
pub fn parse_path(path: &str) -> Result<Vec<Seg>, String> {
    let bad = || format!("bad path {path:?} (like sites[id=app].hsts or upstreams.web.retries)");
    let mut out = Vec::new();
    let b = path.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'[' {
            if b.get(i + 1) == Some(&b'"') {
                // JSON quoting keeps literal map keys (including dots and brackets) intact.
                let mut strings =
                    serde_json::Deserializer::from_str(&path[i + 1..]).into_iter::<String>();
                let key = strings.next().ok_or_else(bad)?.map_err(|_| bad())?;
                i += 1 + strings.byte_offset();
                if b.get(i) != Some(&b']') {
                    return Err(bad());
                }
                out.push(Seg::Key(key));
                i += 1;
            } else {
                let close = path[i..].find(']').ok_or_else(bad)? + i;
                let inner = &path[i + 1..close];
                if let Some((k, v)) = inner.split_once('=') {
                    if k.is_empty() || v.is_empty() {
                        return Err(bad());
                    }
                    out.push(Seg::Find(k.to_string(), v.to_string()));
                } else {
                    out.push(Seg::Index(inner.parse().map_err(|_| bad())?));
                }
                i = close + 1;
            }
        } else {
            let end = path[i..].find(['.', '[', ']']).map_or(b.len(), |e| e + i);
            let key = &path[i..end];
            if key.is_empty() {
                return Err(bad());
            }
            out.push(Seg::Key(key.to_string()));
            i = end;
        }
        if i < b.len() {
            match b[i] {
                b'.' => {
                    i += 1;
                    if i == b.len() || matches!(b[i], b'.' | b'[' | b']') {
                        return Err(bad());
                    }
                }
                b'[' => {}
                _ => return Err(bad()),
            }
        }
    }
    if out.is_empty() {
        return Err(bad());
    }
    Ok(out)
}

pub fn path_string(segs: &[Seg]) -> String {
    let mut s = String::new();
    for seg in segs {
        match seg {
            Seg::Key(k) => {
                if !k.is_empty()
                    && k.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                {
                    if !s.is_empty() {
                        s.push('.');
                    }
                    s.push_str(k);
                } else {
                    s.push('[');
                    s.push_str(&serde_json::to_string(k).expect("string is JSON"));
                    s.push(']');
                }
            }
            Seg::Index(i) => s.push_str(&format!("[{i}]")),
            Seg::Find(k, v) => s.push_str(&format!("[{k}={v}]")),
        }
    }
    s
}

/// One edit, as the API and the CLI take it.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub enum Op {
    /// Set a value; `null` removes the key.
    Set {
        path: String,
        value: Value,
    },
    Remove {
        path: String,
    },
    /// Add an item at the end of a list (created when missing).
    Append {
        path: String,
        value: Value,
    },
}

// ---------------------------------------------------------------------------------------
// The document as nodes with source spans

#[derive(Debug, Clone)]
enum Kind {
    Scalar { value: String, plain: bool },
    Map(Vec<Entry>),
    Seq(Vec<Node>),
    Alias,
}

#[derive(Debug, Clone)]
struct Node {
    kind: Kind,
    /// Byte range of the node's text (a block collection: from its first entry to the end
    /// of its last value).
    start: usize,
    end: usize,
    flow: bool,
}

#[derive(Debug, Clone)]
struct Entry {
    key: String,
    key_start: usize,
    key_end: usize,
    value: Node,
}

fn read(text: &str) -> Result<Node, String> {
    enum Open {
        Map {
            start: usize,
            flow: bool,
            entries: Vec<Entry>,
            key: Option<(String, usize, usize)>,
        },
        Seq {
            start: usize,
            flow: bool,
            items: Vec<Node>,
        },
    }
    fn push(stack: &mut [Open], node: Node, root: &mut Option<Node>) -> Result<(), String> {
        match stack.last_mut() {
            None => *root = Some(node),
            Some(Open::Seq { items, .. }) => items.push(node),
            Some(Open::Map { entries, key, .. }) => match key.take() {
                Some((k, ks, ke)) => entries.push(Entry {
                    key: k,
                    key_start: ks,
                    key_end: ke,
                    value: node,
                }),
                None => match node.kind {
                    Kind::Scalar { value, .. } => *key = Some((value, node.start, node.end)),
                    _ => return Err("collections as mapping keys are not supported here".into()),
                },
            },
        }
        Ok(())
    }
    let mut stack: Vec<Open> = Vec::new();
    let mut root = None;
    let mut last_end = 0usize;
    for ev in Parser::new_from_str(text) {
        let (ev, span) = ev.map_err(|e| format!("YAML: {e}"))?;
        let (start, end) = match (span.start.byte_offset(), span.end.byte_offset()) {
            (Some(s), Some(e)) if s <= e && e <= text.len() => (s, e),
            _ => (last_end, last_end),
        };
        let prev_end = last_end;
        last_end = end.max(last_end);
        match ev {
            Event::Scalar(value, style, _, _) => {
                let block = matches!(style, ScalarStyle::Literal | ScalarStyle::Folded);
                let start = if block {
                    let head = &text[prev_end.min(start)..start];
                    prev_end
                        + head
                            .find(['|', '>'])
                            .ok_or("cannot locate a block scalar")?
                } else {
                    start
                };
                let node = Node {
                    kind: Kind::Scalar {
                        value: value.into_owned(),
                        plain: style == ScalarStyle::Plain,
                    },
                    start,
                    end,
                    flow: false,
                };
                push(&mut stack, node, &mut root)?;
            }
            Event::Alias(_) => {
                let node = Node {
                    kind: Kind::Alias,
                    start,
                    end,
                    flow: false,
                };
                push(&mut stack, node, &mut root)?;
            }
            Event::MappingStart(..) => stack.push(Open::Map {
                start,
                flow: text[start..].starts_with('{'),
                entries: Vec::new(),
                key: None,
            }),
            Event::SequenceStart(..) => stack.push(Open::Seq {
                start,
                flow: text[start..].starts_with('['),
                items: Vec::new(),
            }),
            Event::MappingEnd | Event::SequenceEnd => {
                let node = match stack.pop() {
                    Some(Open::Map {
                        start,
                        flow,
                        entries,
                        ..
                    }) => {
                        let end = if flow {
                            text[..end.max(start + 1)].rfind('}').map_or(end, |i| i + 1)
                        } else {
                            entries.last().map_or(start, |e| e.value.end)
                        };
                        Node {
                            kind: Kind::Map(entries),
                            start,
                            end,
                            flow,
                        }
                    }
                    Some(Open::Seq { start, flow, items }) => {
                        let end = if flow {
                            text[..end.max(start + 1)].rfind(']').map_or(end, |i| i + 1)
                        } else {
                            items.last().map_or(start, |n| n.end)
                        };
                        Node {
                            kind: Kind::Seq(items),
                            start,
                            end,
                            flow,
                        }
                    }
                    None => return Err("unbalanced YAML".into()),
                };
                push(&mut stack, node, &mut root)?;
            }
            _ => {}
        }
    }
    root.ok_or_else(|| "the document is empty".into())
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

/// The position after the end of the line containing `at` (past its newline).
fn line_after(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i + 1)
}

fn column(text: &str, at: usize) -> usize {
    at - line_start(text, at)
}

// ---------------------------------------------------------------------------------------
// Values → YAML

fn scalar(v: &Value) -> Result<String, String> {
    Ok(match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => quote(s),
        _ => return Err("not a scalar".into()),
    })
}

/// A plain scalar when it reads back as the same string, otherwise double-quoted.
fn quote(s: &str) -> String {
    let reserved = matches!(
        s.to_ascii_lowercase().as_str(),
        "" | "~" | "null" | "true" | "false" | "yes" | "no" | "on" | "off" | "y" | "n"
    );
    let numeric = s.parse::<f64>().is_ok() || s.starts_with("0x") || s.starts_with("0o");
    let first_ok = s
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_'));
    let rest_ok = s.chars().all(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | ':' | '@' | '=' | '+' | '-')
    });
    let plain =
        !reserved && !numeric && first_ok && rest_ok && !s.ends_with(':') && !s.contains(": ");
    if plain {
        return s.to_string();
    }
    // JSON string escapes are valid YAML double-quoted escapes.
    serde_json::to_string(s).expect("a string serializes")
}

fn key_text(k: &str) -> String {
    quote(k)
}

/// A value in flow style, on one line.
fn flow(v: &Value) -> Result<String, String> {
    Ok(match v {
        Value::Array(a) => format!(
            "[{}]",
            a.iter()
                .map(flow)
                .collect::<Result<Vec<_>, _>>()?
                .join(", ")
        ),
        Value::Object(o) if o.is_empty() => "{}".into(),
        Value::Object(o) => format!(
            "{{ {} }}",
            o.iter()
                .map(|(k, v)| Ok(format!("{}: {}", key_text(k), flow(v)?)))
                .collect::<Result<Vec<_>, String>>()?
                .join(", ")
        ),
        _ => scalar(v)?,
    })
}

/// How wide a `key: value` line may get before a map or list value goes on lines of its own.
const WIDTH: usize = 100;

fn container(v: &Value) -> bool {
    matches!(v, Value::Object(o) if !o.is_empty()) || matches!(v, Value::Array(a) if !a.is_empty())
}

/// A map or list in block style, each line at `indent` (list items as `- `), nested values
/// that fit on one line in flow style. Ends with a newline.
fn block(v: &Value, indent: usize) -> Result<String, String> {
    let pad = " ".repeat(indent);
    let mut out = String::new();
    match v {
        Value::Object(o) if !o.is_empty() => {
            for (k, val) in o {
                out.push_str(&key_lines(indent, &key_text(k), val, false)?);
            }
        }
        Value::Array(a) if !a.is_empty() => {
            for item in a {
                // A map of several keys that fits stays one flow item (`- { url: …, weight: 2 }`);
                // a map of one key reads as `- name: value` (plugins), any other gets lines.
                let several = matches!(item, Value::Object(o) if o.len() > 1);
                if several && indent + 2 + flow(item)?.len() <= WIDTH {
                    out.push_str(&format!("{pad}- {}\n", flow(item)?));
                } else if matches!(item, Value::Object(o) if !o.is_empty()) {
                    // The item's first key on the dash's line, the others under it.
                    let inner = block(item, indent + 2)?;
                    out.push_str(&format!("{pad}- {}", &inner[indent + 2..]));
                } else {
                    out.push_str(&format!("{pad}- {}\n", flow(item)?));
                }
            }
        }
        _ => return Err("not a map or a list".into()),
    }
    Ok(out)
}

/// `key: value` at `indent`: on one line when it fits (and `keep_block` is false), otherwise
/// `key:` and the value's lines indented under it. Ends with a newline.
fn key_lines(indent: usize, key: &str, v: &Value, keep_block: bool) -> Result<String, String> {
    let pad = " ".repeat(indent);
    let f = flow(v)?;
    if !container(v) || (!keep_block && indent + key.len() + 2 + f.len() <= WIDTH) {
        return Ok(format!("{pad}{key}: {f}\n"));
    }
    Ok(format!("{pad}{key}:\n{}", block(v, indent + 2)?))
}

/// A map as the lines of a block list item: `- k: v` then `  k: v` at `indent`; values that
/// do not fit on their key's line get lines of their own.
fn block_item(v: &Value, indent: usize) -> Result<String, String> {
    let pad = " ".repeat(indent);
    match v {
        Value::Object(o) if !o.is_empty() => {
            let inner = block(v, indent + 2)?;
            Ok(format!("{pad}- {}", &inner[indent + 2..]))
        }
        _ => Ok(format!("{pad}- {}\n", flow(v)?)),
    }
}

/// `{ a: { b: value } }` for the path segments still missing.
fn nest(rest: &[Seg], value: &Value) -> Result<Value, String> {
    let mut v = value.clone();
    for seg in rest.iter().rev() {
        match seg {
            Seg::Key(k) => {
                let mut m = Map::new();
                m.insert(k.clone(), v);
                v = Value::Object(m);
            }
            _ => return Err(format!("{} does not exist", path_string(rest))),
        }
    }
    Ok(v)
}

// ---------------------------------------------------------------------------------------
// Edits

/// Where a path leads: the node, or the deepest existing map and the keys still missing.
enum Found<'a> {
    Node {
        node: &'a Node,
        /// The map entry holding it, when it is a map value.
        entry: Option<&'a Entry>,
        parent: Option<&'a Node>,
    },
    Missing {
        map: &'a Node,
        rest: Vec<Seg>,
    },
}

fn find<'a>(root: &'a Node, segs: &[Seg]) -> Result<Found<'a>, String> {
    let mut node = root;
    let mut entry: Option<&Entry> = None;
    let mut parent: Option<&Node> = None;
    for (i, seg) in segs.iter().enumerate() {
        let here = path_string(&segs[..=i]);
        match (seg, &node.kind) {
            (Seg::Key(k), Kind::Map(entries)) => match entries.iter().find(|e| &e.key == k) {
                Some(e) => {
                    parent = Some(node);
                    entry = Some(e);
                    node = &e.value;
                }
                None => {
                    return Ok(Found::Missing {
                        map: node,
                        rest: segs[i..].to_vec(),
                    });
                }
            },
            (Seg::Key(_), Kind::Scalar { value, .. }) if value.is_empty() || value == "null" => {
                // `key:` with nothing: the map would go here.
                return Err(format!(
                    "{} is empty; set it as a whole",
                    path_string(&segs[..i])
                ));
            }
            (Seg::Index(n), Kind::Seq(items)) => {
                let item = items
                    .get(*n)
                    .ok_or_else(|| format!("{here}: no such item"))?;
                parent = Some(node);
                entry = None;
                node = item;
            }
            (Seg::Find(k, v), Kind::Seq(items)) => {
                let item = items
                    .iter()
                    .find(|it| match &it.kind {
                        Kind::Map(es) => es.iter().any(|e| {
                            &e.key == k
                                && matches!(&e.value.kind, Kind::Scalar { value, .. } if value == v)
                        }),
                        _ => false,
                    })
                    .ok_or_else(|| format!("{here}: no item has {k} {v}"))?;
                parent = Some(node);
                entry = None;
                node = item;
            }
            (Seg::Key(_), _) => return Err(format!("{here}: not a map")),
            (_, _) => return Err(format!("{here}: not a list")),
        }
        if matches!(node.kind, Kind::Alias) && i + 1 < segs.len() {
            return Err(format!(
                "{here} is a YAML alias; edit it where its anchor is"
            ));
        }
    }
    Ok(Found::Node {
        node,
        entry,
        parent,
    })
}

/// Text to splice: replace `start..end` with `with`.
struct Splice {
    start: usize,
    end: usize,
    with: String,
}

fn splice(text: &str, s: Splice) -> String {
    format!("{}{}{}", &text[..s.start], s.with, &text[s.end..])
}

/// After `key`: the position just past its `:`.
fn after_colon(text: &str, e: &Entry) -> Result<usize, String> {
    let rest = &text[e.key_end..];
    let i = rest.find(':').ok_or("cannot locate a key's colon")?;
    Ok(e.key_end + i + 1)
}

fn set_value(
    text: &str,
    entry: Option<&Entry>,
    node: &Node,
    value: &Value,
) -> Result<Splice, String> {
    let flat = matches!(node.kind, Kind::Scalar { .. } | Kind::Alias) || node.flow;
    let empty = matches!(&node.kind, Kind::Scalar { value, plain: true } if value.is_empty());
    match entry {
        // A value written in block style stays in block style; a long one gets lines of its
        // own: from the key's colon to the end of the old value.
        Some(e)
            if container(value)
                && (!flat || {
                    let indent = column(text, e.key_start);
                    let key = &text[e.key_start..e.key_end];
                    indent + key.len() + 2 + flow(value)?.len() > WIDTH
                }) =>
        {
            let colon = after_colon(text, e)?;
            let indent = column(text, e.key_start);
            let end = if empty {
                let line_end = text[colon..].find('\n').map_or(text.len(), |i| colon + i);
                text[colon..line_end]
                    .find(" #")
                    .map_or(line_end, |i| colon + i)
            } else {
                node.end
            };
            let lines = block(value, indent + 2)?;
            Ok(Splice {
                start: colon,
                end,
                with: format!("\n{}", lines.trim_end_matches('\n')),
            })
        }
        // A scalar or flow value: in place, keeping a comment after it.
        _ if flat && !empty => Ok(Splice {
            start: node.start,
            end: node.end,
            with: flow(value)?,
        }),
        // `key:` with nothing: `key: <flow>` on the key's line.
        Some(e) => {
            let colon = after_colon(text, e)?;
            let end = if empty {
                // Up to a comment or the end of the line.
                let line_end = text[colon..].find('\n').map_or(text.len(), |i| colon + i);
                text[colon..line_end]
                    .find(" #")
                    .map_or(line_end, |i| colon + i)
            } else {
                node.end
            };
            Ok(Splice {
                start: colon,
                end,
                with: format!(" {}", flow(value)?),
            })
        }
        // A block list item.
        None => Ok(Splice {
            start: node.start,
            end: node.end,
            with: flow(value)?,
        }),
    }
}

fn insert_key(text: &str, map: &Node, key: &str, value: &Value) -> Result<Splice, String> {
    let Kind::Map(entries) = &map.kind else {
        return Err("not a map".into());
    };
    let pair = format!("{}: {}", key_text(key), flow(value)?);
    if map.flow {
        let close = map.end - 1;
        let inner = text[map.start + 1..close].trim();
        let at = text[..close].trim_end().len();
        let with = if inner.is_empty() {
            format!(" {pair} ")
        } else {
            format!(", {pair}")
        };
        return Ok(Splice {
            start: at,
            end: at,
            with,
        });
    }
    let last = entries.last().ok_or("an empty block map")?;
    let indent = column(text, entries[0].key_start);
    let at = line_after(text, last.value.end.max(last.key_end));
    let lead = if at == text.len() && !text.ends_with('\n') {
        "\n"
    } else {
        ""
    };
    Ok(Splice {
        start: at,
        end: at,
        with: format!("{lead}{}", key_lines(indent, &key_text(key), value, false)?),
    })
}

fn remove_entry(text: &str, map: &Node, e: &Entry) -> Result<Splice, String> {
    let Kind::Map(entries) = &map.kind else {
        return Err("not a map".into());
    };
    if map.flow {
        let i = entries
            .iter()
            .position(|x| x.key_start == e.key_start)
            .unwrap_or(0);
        let (start, end) = if i + 1 < entries.len() {
            (e.key_start, entries[i + 1].key_start)
        } else if i > 0 {
            (entries[i - 1].value.end, e.value.end)
        } else {
            (e.key_start, e.value.end.max(e.key_end))
        };
        return Ok(Splice {
            start,
            end,
            with: String::new(),
        });
    }
    if entries.len() == 1 {
        return Err("removing the only key would leave its map empty; remove the map".into());
    }
    let start = line_start(text, e.key_start);
    if text[start..e.key_start].trim() != "" {
        // `- key: …` opens a list item: removing it would remove the item's dash.
        return Err("the first key of a list item cannot be removed; remove the item".into());
    }
    Ok(Splice {
        start,
        end: line_after(text, e.value.end.max(e.key_end)),
        with: String::new(),
    })
}

fn remove_item(text: &str, seq: &Node, item: &Node) -> Result<Splice, String> {
    let Kind::Seq(items) = &seq.kind else {
        return Err("not a list".into());
    };
    let i = items
        .iter()
        .position(|x| x.start == item.start)
        .unwrap_or(0);
    if seq.flow {
        let (start, end) = if i + 1 < items.len() {
            (item.start, items[i + 1].start)
        } else if i > 0 {
            (items[i - 1].end, item.end)
        } else {
            (item.start, item.end)
        };
        return Ok(Splice {
            start,
            end,
            with: String::new(),
        });
    }
    if items.len() == 1 {
        return Err("removing the only item would leave its list empty; remove the list".into());
    }
    Ok(Splice {
        start: line_start(text, item.start),
        end: line_after(text, item.end),
        with: String::new(),
    })
}

fn append_item(text: &str, seq: &Node, value: &Value) -> Result<Splice, String> {
    let Kind::Seq(items) = &seq.kind else {
        return Err("not a list".into());
    };
    if seq.flow {
        let close = seq.end - 1;
        let at = text[..close].trim_end().len();
        let sep = if items.is_empty() { "" } else { ", " };
        return Ok(Splice {
            start: at,
            end: at,
            with: format!("{sep}{}", flow(value)?),
        });
    }
    let last = items.last().ok_or("an empty block list")?;
    let first = items.first().expect("not empty");
    let dash = text[..first.start]
        .rfind('-')
        .ok_or("cannot locate a list item")?;
    let at = line_after(text, last.end);
    let lead = if at == text.len() && !text.ends_with('\n') {
        "\n"
    } else {
        ""
    };
    Ok(Splice {
        start: at,
        end: at,
        with: format!("{lead}{}", block_item(value, column(text, dash))?),
    })
}

fn one(text: &str, op: &Op) -> Result<String, String> {
    let root = read(text)?;
    let (path, value, append, remove) = match op {
        Op::Set { path, value } if value.is_null() => (path, &Value::Null, false, true),
        Op::Set { path, value } => (path, value, false, false),
        Op::Remove { path } => (path, &Value::Null, false, true),
        Op::Append { path, value } => (path, value, true, false),
    };
    let segs = parse_path(path)?;
    let s = match find(&root, &segs)? {
        Found::Node {
            node,
            entry,
            parent,
        } => {
            if remove {
                match (entry, parent) {
                    (Some(e), Some(p)) => remove_entry(text, p, e)?,
                    (None, Some(p)) => remove_item(text, p, node)?,
                    _ => return Err("the document itself cannot be removed".into()),
                }
            } else if append {
                append_item(text, node, value)?
            } else {
                set_value(text, entry, node, value)?
            }
        }
        Found::Missing { map, rest } => {
            if remove {
                // Already absent.
                return Ok(text.to_string());
            }
            let Seg::Key(k) = &rest[0] else {
                return Err(format!("{path}: not found"));
            };
            let v = if append {
                nest(&rest[1..], &Value::Array(vec![value.clone()]))?
            } else {
                nest(&rest[1..], value)?
            };
            insert_key(text, map, k, &v)?
        }
    };
    let out = splice(text, s);
    read(&out).map_err(|e| format!("{path}: the edit does not read back ({e})"))?;
    Ok(out)
}

/// Apply edits in order. Errors name the path.
pub fn apply(text: &str, ops: &[Op]) -> Result<String, String> {
    if ops.is_empty() {
        return Err("no edits".into());
    }
    if ops.len() > 200 {
        return Err("at most 200 edits at once".into());
    }
    let mut out = text.to_string();
    for op in ops {
        let path = match op {
            Op::Set { path, .. } | Op::Remove { path } | Op::Append { path, .. } => path,
        };
        out = one(&out, op).map_err(|e| {
            if e.contains(path.as_str()) {
                e
            } else {
                format!("{path}: {e}")
            }
        })?;
    }
    Ok(out)
}

/// The value at `path` as JSON (`null` when absent): what forms start from. Plain scalars
/// become booleans and numbers where YAML 1.2 reads them so; everything else is a string.
pub fn get(text: &str, path: &str) -> Result<Value, String> {
    let root = read(text)?;
    let segs = parse_path(path)?;
    match find(&root, &segs)? {
        Found::Node { node, .. } => Ok(json(node)),
        Found::Missing { .. } => Ok(Value::Null),
    }
}

/// Locate the configuration that owns a runtime pool. Runtime-generated names are not
/// keys in `upstreams`: site and rule pools live inside their owning site.
/// Resolve against the same document/revision that supplies the editor's values.
pub fn upstream_target(text: &str, name: &str) -> Result<Option<Value>, String> {
    fn at<'a>(mut node: &'a Node, segs: &[Seg]) -> Result<Option<&'a Node>, String> {
        for seg in segs {
            let next = match (&node.kind, seg) {
                (Kind::Alias, _) => return Err("This upstream uses a YAML alias; edit its anchor in the document editor".into()),
                (Kind::Map(es), Seg::Key(k)) => es.iter().find(|e| &e.key == k).map(|e| &e.value),
                (Kind::Seq(items), Seg::Index(i)) => items.get(*i),
                (Kind::Seq(items), Seg::Find(k, v)) => items.iter().find(|n| {
                    matches!(&n.kind, Kind::Map(es) if es.iter().any(|e| &e.key == k && matches!(&e.value.kind, Kind::Scalar { value, .. } if value == v)))
                }),
                _ => None,
            };
            let Some(next) = next else { return Ok(None) };
            node = next;
        }
        Ok(Some(node))
    }
    fn has_alias(n: &Node) -> bool {
        match &n.kind {
            Kind::Alias => true,
            Kind::Map(es) => es.iter().any(|e| has_alias(&e.value)),
            Kind::Seq(items) => items.iter().any(has_alias),
            _ => false,
        }
    }
    let root = read(text)?;
    let named = vec![Seg::Key("upstreams".into()), Seg::Key(name.into())];
    let (kind, segs, site_id) = if at(&root, &named)?.is_some() {
        ("named", named, None)
    } else {
        let Some(rest) = name.strip_prefix("site:") else {
            return Ok(None);
        };
        let (site, rule) = rest
            .split_once(':')
            .map_or((rest, None), |(s, r)| (s, Some(r)));
        if site.is_empty()
            || !site
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        {
            return Ok(None);
        }
        let mut segs = vec![
            Seg::Key("sites".into()),
            Seg::Find("id".into(), site.into()),
        ];
        let kind = if let Some(rule) = rule {
            let Some((i, j)) = rule.strip_prefix("rule").and_then(|r| r.split_once('.')) else {
                return Ok(None);
            };
            let index = |s: &str| s.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
            let (Some(i), Some(j)) = (index(i), index(j)) else {
                return Ok(None);
            };
            segs.extend([
                Seg::Key("plugins".into()),
                Seg::Index(i),
                Seg::Key("rules".into()),
                Seg::Index(j),
                Seg::Key("action".into()),
                Seg::Key("proxy".into()),
            ]);
            "rule"
        } else {
            "site"
        };
        segs.push(Seg::Key("upstream".into()));
        (kind, segs, Some(site))
    };
    let Some(node) = at(&root, &segs)? else {
        return Ok(None);
    };
    if has_alias(node) {
        return Err(
            "This upstream uses a YAML alias; edit its anchor in the document editor".into(),
        );
    }
    let value = json(node);
    // A named reference does not create a site-owned runtime pool.
    if !value.is_object() && !(kind != "named" && value.as_str().is_some_and(|s| s.contains("://")))
    {
        return Ok(None);
    }
    Ok(Some(serde_json::json!({
        "kind": kind, "path": path_string(&segs), "value": value,
        "site_id": site_id, "removable": kind == "named"
    })))
}

fn json(n: &Node) -> Value {
    match &n.kind {
        Kind::Scalar { value, plain: true } => match value.as_str() {
            "" | "~" | "null" => Value::Null,
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            v => v
                .parse::<i64>()
                .map(Value::from)
                .or_else(|_| v.parse::<f64>().map(Value::from))
                .unwrap_or_else(|_| Value::String(v.to_string())),
        },
        Kind::Scalar { value, .. } => Value::String(value.clone()),
        Kind::Map(es) => {
            Value::Object(es.iter().map(|e| (e.key.clone(), json(&e.value))).collect())
        }
        Kind::Seq(items) => Value::Array(items.iter().map(json).collect()),
        Kind::Alias => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DOC: &str = "\
# conduit, edited by hand
server:
  threads: 2   # two is plenty
upstreams:
  web:
    backends:
      - http://10.0.0.1:3000
      - { url: \"http://10.0.0.2:3000\", weight: 2 }
    retries: 1
    health_check:
      type: http
      path: /healthz
  api:
    backends: [http://10.0.0.9:80]
sites:
  # the main application
  - id: app
    hosts: [app.example.com]
    upstream: web
    future_option: kept   # unknown to this version
  - id: docs
    hosts:
      - docs.example.com
    files: { root: /srv/docs }
";

    fn set(path: &str, value: Value) -> Op {
        Op::Set {
            path: path.into(),
            value,
        }
    }

    #[test]
    fn literal_map_keys() {
        for key in ["api.v1", "a]b", "quote\"slash\\", "", "日本語", "a=b"] {
            let segs = vec![Seg::Key("upstreams".into()), Seg::Key(key.into())];
            assert_eq!(parse_path(&path_string(&segs)).unwrap(), segs);
        }
        for bad in [
            r#"a["x"#,
            r#"a["x"]tail"#,
            r#"a["x" ].b"#,
            "a[0].",
            "a[0]b",
            "a]",
        ] {
            assert!(parse_path(bad).is_err(), "{bad}");
        }
        let doc = "# pools\nupstreams:\n  api.v1: { backends: [http://a:1], retries: 1 } # keep\n  api: { retries: 9 }\n";
        let path = r#"upstreams["api.v1"].retries"#;
        let edited = apply(doc, &[set(path, json!(2))]).unwrap();
        assert_eq!(get(&edited, path).unwrap(), 2);
        assert_eq!(get(&edited, "upstreams.api.retries").unwrap(), 9);
        assert!(edited.contains("# keep"));
        let removed = apply(
            &edited,
            &[Op::Remove {
                path: r#"upstreams["api.v1"]"#.into(),
            }],
        )
        .unwrap();
        assert!(get(&removed, r#"upstreams["api.v1"]"#).unwrap().is_null());
        assert_eq!(get(&removed, "upstreams.api.retries").unwrap(), 9);
    }

    #[test]
    fn runtime_upstream_targets() {
        let doc = r#"upstreams:
  api.v1: { backends: [http://a:1] }
sites:
  - id: app.test
    upstream: { backends: [http://b:2], health_check: { type: tcp } }
    plugins:
      - headers: {}
      - rules:
          - action:
              proxy:
                upstream: h2c://c:3
  - id: url
    upstream: https://d:443
  - id: named
    upstream: api.v1
"#;
        for (name, kind, path, removable) in [
            ("api.v1", "named", r#"upstreams["api.v1"]"#, true),
            (
                "site:app.test",
                "site",
                "sites[id=app.test].upstream",
                false,
            ),
            (
                "site:app.test:rule2.1",
                "rule",
                "sites[id=app.test].plugins[1].rules[0].action.proxy.upstream",
                false,
            ),
            ("site:url", "site", "sites[id=url].upstream", false),
        ] {
            let target = upstream_target(doc, name).unwrap().unwrap();
            assert_eq!(target["kind"], kind);
            assert_eq!(target["path"], path);
            assert_eq!(target["removable"], removable);
            assert_eq!(target["value"], get(doc, path).unwrap());
        }
        for name in [
            "missing",
            "site:missing",
            "site:named",
            "site:app.test:rule0.1",
            "site:app.test:rule2.0",
            "site:app.test:rule2.2",
            "site:app.test:rule1.1",
            "site:app.test:rule2.1.extra",
            "site:app.test:other",
            "site:bad[id]",
        ] {
            assert!(upstream_target(doc, name).unwrap().is_none(), "{name}");
        }
        // An alias must give an actionable error, never a misleading missing-pool response.
        let alias = "upstreams:\n  base: &pool { backends: [http://a:1] }\nsites:\n  - id: app\n    upstream: *pool\n";
        assert!(
            upstream_target(alias, "site:app")
                .unwrap_err()
                .contains("anchor")
        );
        let nested_alias = "list: &b [http://a:1]\nupstreams:\n  api: { backends: *b }\n";
        assert!(
            upstream_target(nested_alias, "api")
                .unwrap_err()
                .contains("anchor")
        );
    }

    #[test]
    fn paths() {
        assert_eq!(
            parse_path("sites[id=app].plugins[0].rate_limit").unwrap(),
            vec![
                Seg::Key("sites".into()),
                Seg::Find("id".into(), "app".into()),
                Seg::Key("plugins".into()),
                Seg::Index(0),
                Seg::Key("rate_limit".into())
            ]
        );
        for bad in ["", ".", "a..b", "a[", "a[x]", "a[=b]", "a."] {
            assert!(parse_path(bad).is_err(), "{bad}");
        }
        assert_eq!(
            path_string(&parse_path("upstreams.web.backends[1]").unwrap()),
            "upstreams.web.backends[1]"
        );
    }

    #[test]
    fn set_in_place_keeps_everything_else() {
        let out = apply(DOC, &[set("server.threads", json!(4))]).unwrap();
        assert_eq!(out, DOC.replace("threads: 2 ", "threads: 4 "));
        let out = apply(DOC, &[set("sites[id=app].upstream", json!("api"))]).unwrap();
        assert!(
            out.contains("    upstream: api\n    future_option: kept   # unknown to this version")
        );
        assert!(out.contains("  # the main application\n"));
    }

    #[test]
    fn new_keys_land_in_their_map() {
        let out = apply(DOC, &[set("sites[id=app].hsts", json!("max-age=63072000"))]).unwrap();
        assert!(out.contains("    future_option: kept   # unknown to this version\n    hsts: max-age=63072000\n  - id: docs"), "{out}");
        // Missing maps on the way are created.
        let out = apply(DOC, &[set("sites[id=app].cache.default_ttl", json!("10m"))]).unwrap();
        assert!(out.contains("    cache: { default_ttl: 10m }\n"), "{out}");
        // Into a flow map.
        let out = apply(DOC, &[set("sites[id=docs].files.browse", json!(true))]).unwrap();
        assert!(
            out.contains("files: { root: /srv/docs, browse: true }"),
            "{out}"
        );
        // At the end of a file without a final newline.
        let out = apply(
            DOC.trim_end(),
            &[set("sites[id=docs].force_https", json!(true))],
        )
        .unwrap();
        assert!(
            out.ends_with("files: { root: /srv/docs }\n    force_https: true\n"),
            "{out}"
        );
    }

    #[test]
    fn block_values_stay_block_and_long_values_get_lines() {
        // A block map replaced: still block, under its key.
        let out = apply(
            DOC,
            &[set(
                "upstreams.web.health_check",
                json!({ "type": "tcp", "interval": "10s" }),
            )],
        )
        .unwrap();
        assert!(
            out.contains("    health_check:\n      type: tcp\n      interval: 10s\n  api:"),
            "{out}"
        );
        // A block list replaced: still a block list.
        let out = apply(
            DOC,
            &[set(
                "sites[id=docs].hosts",
                json!(["docs.example.com", "*.docs.example.com"]),
            )],
        )
        .unwrap();
        assert!(
            out.contains(
                "    hosts:\n      - docs.example.com\n      - \"*.docs.example.com\"\n    files:"
            ),
            "{out}"
        );
        // A block list of backends: a weighted one stays a flow item.
        let backends = json!(["http://10.0.0.1:3000", { "url": "http://10.0.0.2:3000", "weight": 2 }, "http://10.0.0.3:3000"]);
        let out = apply(DOC, &[set("upstreams.web.backends", backends.clone())]).unwrap();
        assert!(
            out.contains("    backends:\n      - http://10.0.0.1:3000\n      - { url: http://10.0.0.2:3000, weight: 2 }\n      - http://10.0.0.3:3000\n    retries: 1"),
            "{out}"
        );
        assert_eq!(get(&out, "upstreams.web.backends").unwrap(), backends);
        // A short flow value stays on its line.
        let out = apply(
            DOC,
            &[set("sites[id=app].hosts", json!(["a.test", "b.test"]))],
        )
        .unwrap();
        assert!(out.contains("    hosts: [a.test, b.test]\n"), "{out}");
        // A long new value: block, nested lists of maps under their dash.
        let plugins = json!([
            { "rate_limit": { "requests": 10, "per": "1s" } },
            { "rules": [
                { "match": { "path": { "prefix": "/old" } }, "action": { "redirect": { "status": 301, "to": "https://{host}{request_uri}" } } },
                { "match": { "path": { "prefix": "/api" } }, "action": { "proxy": { "upstream": "api", "strip_prefix": "/api" } } }
            ] }
        ]);
        let out = apply(DOC, &[set("sites[id=app].plugins", plugins.clone())]).unwrap();
        assert!(
            out.contains(
                "    plugins:\n      - rate_limit: { requests: 10, per: 1s }\n      - rules:\n          - match: { path: { prefix: /old } }\n            action: { redirect: { status: 301, to: \"https://{host}{request_uri}\" } }\n          - match: { path: { prefix: /api } }\n"
            ),
            "{out}"
        );
        assert_eq!(get(&out, "sites[id=app].plugins").unwrap(), plugins);
        assert_eq!(get(&out, "sites[id=app].future_option").unwrap(), "kept");
        // Replaced again with something short: back on one line.
        let again = apply(
            &out,
            &[set("sites[id=app].plugins", json!([{ "crowdsec": null }]))],
        )
        .unwrap();
        assert!(
            again.contains("    plugins:\n      - crowdsec: null\n"),
            "{again}"
        );
        // A new site appended with a long value.
        let site =
            json!({ "id": "new", "hosts": ["new.test"], "upstream": "web", "plugins": plugins });
        let out = apply(
            DOC,
            &[Op::Append {
                path: "sites".into(),
                value: site.clone(),
            }],
        )
        .unwrap();
        assert!(out.ends_with("  - id: new\n    hosts: [new.test]\n    upstream: web\n    plugins:\n      - rate_limit: { requests: 10, per: 1s }\n      - rules:\n          - match: { path: { prefix: /old } }\n            action: { redirect: { status: 301, to: \"https://{host}{request_uri}\" } }\n          - match: { path: { prefix: /api } }\n            action: { proxy: { upstream: api, strip_prefix: /api } }\n"), "{out}");
        assert_eq!(get(&out, "sites[id=new]").unwrap(), site);
    }

    #[test]
    fn removals() {
        let out = apply(
            DOC,
            &[Op::Remove {
                path: "upstreams.web.retries".into(),
            }],
        )
        .unwrap();
        assert!(
            !out.contains("retries")
                && out.contains(
                    "      - { url: \"http://10.0.0.2:3000\", weight: 2 }\n    health_check:"
                )
        );
        // A block value goes with all its lines.
        let out = apply(
            DOC,
            &[Op::Remove {
                path: "upstreams.web.health_check".into(),
            }],
        )
        .unwrap();
        assert!(
            !out.contains("health_check")
                && !out.contains("/healthz")
                && out.contains("    retries: 1\n  api:"),
            "{out}"
        );
        // From a flow map, and null as a value means remove.
        let out = apply(DOC, &[set("upstreams.web.backends[1].weight", Value::Null)]).unwrap();
        assert!(out.contains("- { url: \"http://10.0.0.2:3000\" }"), "{out}");
        // A list item, and an absent key is no error.
        let out = apply(
            DOC,
            &[
                Op::Remove {
                    path: "sites[id=docs]".into(),
                },
                Op::Remove {
                    path: "sites[id=app].nothing".into(),
                },
            ],
        )
        .unwrap();
        assert!(
            !out.contains("docs.example.com")
                && out.ends_with("future_option: kept   # unknown to this version\n"),
            "{out}"
        );
        assert!(
            apply(
                DOC,
                &[Op::Remove {
                    path: "sites[id=app].id".into()
                }]
            )
            .unwrap_err()
            .contains("remove the item")
        );
    }

    #[test]
    fn appends() {
        let out = apply(
            DOC,
            &[Op::Append {
                path: "upstreams.web.backends".into(),
                value: json!("http://10.0.0.3:3000"),
            }],
        )
        .unwrap();
        assert!(
            out.contains("weight: 2 }\n      - http://10.0.0.3:3000\n    retries"),
            "{out}"
        );
        let out = apply(
            DOC,
            &[Op::Append {
                path: "upstreams.api.backends".into(),
                value: json!("http://10.0.0.8:80"),
            }],
        )
        .unwrap();
        assert!(
            out.contains("backends: [http://10.0.0.9:80, http://10.0.0.8:80]"),
            "{out}"
        );
        let out = apply(
            DOC,
            &[Op::Append {
                path: "sites".into(),
                value: json!({ "id": "shop", "hosts": ["shop.example.com"], "upstream": "web" }),
            }],
        )
        .unwrap();
        assert!(
            out.ends_with("  - id: shop\n    hosts: [shop.example.com]\n    upstream: web\n"),
            "{out}"
        );
        // A list that does not exist yet.
        let out = apply(
            DOC,
            &[Op::Append {
                path: "sites[id=app].plugins".into(),
                value: json!({ "block_exploits": {} }),
            }],
        )
        .unwrap();
        assert!(
            out.contains("    plugins: [{ block_exploits: {} }]\n"),
            "{out}"
        );
    }

    #[test]
    fn values_are_quoted_when_needed() {
        for (s, q) in [
            ("plain", "plain"),
            ("http://a:1/x", "http://a:1/x"),
            ("10m", "10m"),
            ("*.example.com", "\"*.example.com\""),
            ("true", "\"true\""),
            ("2", "\"2\""),
            ("a: b", "\"a: b\""),
            ("<redacted:1>", "\"<redacted:1>\""),
            ("x # y", "\"x # y\""),
            ("", "\"\""),
            ("line\nbreak", "\"line\\nbreak\""),
        ] {
            assert_eq!(quote(s), q, "{s}");
            let doc = format!("k: {q}\n");
            assert_eq!(get(&doc, "k").unwrap(), json!(s), "{s} reads back");
        }
    }

    #[test]
    fn edits_of_missing_things_are_refused() {
        assert!(
            apply(DOC, &[set("sites[id=nope].hsts", json!("x"))])
                .unwrap_err()
                .contains("no item has id nope")
        );
        assert!(
            apply(DOC, &[set("upstreams.web.backends[7]", json!("x"))])
                .unwrap_err()
                .contains("no such item")
        );
        assert!(
            apply(DOC, &[set("server.threads.x", json!(1))])
                .unwrap_err()
                .contains("not a map")
        );
        assert!(apply(DOC, &[]).is_err());
    }

    #[test]
    fn reading_values() {
        assert_eq!(get(DOC, "server.threads").unwrap(), json!(2));
        assert_eq!(
            get(DOC, "sites[id=docs].files").unwrap(),
            json!({ "root": "/srv/docs" })
        );
        assert_eq!(
            get(DOC, "upstreams.web.backends").unwrap(),
            json!(["http://10.0.0.1:3000", { "url": "http://10.0.0.2:3000", "weight": 2 }])
        );
        assert_eq!(get(DOC, "sites[id=app].hsts").unwrap(), Value::Null);
    }

    #[test]
    fn edited_configuration_still_loads() {
        let doc = "listen:\n  http: [\"127.0.0.1:8080\"]\nsites:\n  - id: a\n    hosts: [a.test]\n    upstream: http://127.0.0.1:1 # comment\n";
        let out = apply(doc, &[
            set("sites[id=a].hsts", json!("max-age=1")),
            set("sites[id=a].max_body_size", json!("8m")),
            set("sites[id=a].cache", json!({ "default_ttl": "1m" })),
            Op::Append { path: "sites".into(), value: json!({ "id": "b", "hosts": ["b.test", "*.b.test"], "upstream": "http://127.0.0.1:2" }) },
        ]).unwrap();
        crate::config::parse(&out).unwrap_or_else(|e| panic!("{e}\n{out}"));
        assert!(out.contains("upstream: http://127.0.0.1:1 # comment\n"));
    }
}
