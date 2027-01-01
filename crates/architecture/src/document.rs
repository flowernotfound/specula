//! Builds a tree with line numbers from the events of a JSON or YAML text.

use saphyr_parser::{Event, Parser, ScalarStyle};

pub(crate) const MAX_DEPTH: usize = 64;

pub(crate) struct Node {
    /// 1-based.
    pub(crate) line: usize,
    pub(crate) value: Value,
}

pub(crate) enum Value {
    Mapping(Vec<(String, Node)>),
    Sequence(Vec<Node>),
    Scalar(String),
    /// A null or an alias.
    Empty,
}

impl Node {
    pub(crate) fn get(&self, key: &str) -> Option<&Node> {
        match &self.value {
            Value::Mapping(entries) => entries
                .iter()
                .find(|(candidate, _)| candidate == key)
                .map(|(_, node)| node),
            _ => None,
        }
    }

    pub(crate) fn text(&self) -> Option<&str> {
        match &self.value {
            Value::Scalar(text) => Some(text),
            _ => None,
        }
    }

    pub(crate) fn items(&self) -> &[Node] {
        match &self.value {
            Value::Sequence(items) => items,
            _ => &[],
        }
    }
}

pub(crate) struct SyntaxError {
    /// 1-based.
    pub(crate) line: usize,
    pub(crate) message: String,
}

enum Open {
    Mapping(Vec<(String, Node)>, Key),
    Sequence(Vec<Node>),
}

/// The key of the entry that a mapping reads next.
enum Key {
    Unread,
    Scalar(String),
    NotScalar,
}

/// The first document of `text`, or `None` when it has no document. A syntax error anywhere in
/// `text` is returned.
pub(crate) fn parse(text: &str) -> Result<Option<Node>, SyntaxError> {
    let text = without_surrogate_escapes(text);
    let mut open: Vec<(usize, Open)> = Vec::new();
    let mut first = None;
    for item in Parser::new_from_str(&text) {
        let (event, span) = item.map_err(|error| SyntaxError {
            line: error.marker().line(),
            message: error.info().to_string(),
        })?;
        if first.is_some() {
            continue;
        }
        let line = span.start.line();
        let node = match event {
            Event::MappingStart(..) | Event::SequenceStart(..) => {
                if open.len() == MAX_DEPTH {
                    return Err(SyntaxError {
                        line,
                        message: format!("more than {MAX_DEPTH} levels of nesting"),
                    });
                }
                let started = match event {
                    Event::MappingStart(..) => Open::Mapping(Vec::new(), Key::Unread),
                    _ => Open::Sequence(Vec::new()),
                };
                open.push((line, started));
                continue;
            }
            Event::MappingEnd | Event::SequenceEnd => {
                let Some((line, ended)) = open.pop() else {
                    continue;
                };
                let value = match ended {
                    Open::Mapping(entries, _) => Value::Mapping(entries),
                    Open::Sequence(items) => Value::Sequence(items),
                };
                Node { line, value }
            }
            Event::Scalar(text, style, ..) => {
                let is_null = style == ScalarStyle::Plain
                    && matches!(text.as_ref(), "" | "~" | "null" | "Null" | "NULL");
                let value = if is_null {
                    Value::Empty
                } else {
                    Value::Scalar(text.into_owned())
                };
                Node { line, value }
            }
            Event::Alias(_) => Node {
                line,
                value: Value::Empty,
            },
            _ => continue,
        };
        match open.last_mut() {
            None => first = Some(node),
            Some((_, Open::Sequence(items))) => items.push(node),
            Some((_, Open::Mapping(entries, key))) => match std::mem::replace(key, Key::Unread) {
                Key::Unread => {
                    *key = match node.value {
                        Value::Scalar(text) => Key::Scalar(text),
                        _ => Key::NotScalar,
                    };
                }
                Key::Scalar(key) => entries.push((key, node)),
                Key::NotScalar => {}
            },
        }
    }
    Ok(first)
}

/// saphyr-parser rejects the `\uD800` to `\uDFFF` escapes, with which JSON writes characters above
/// U+FFFF.
fn without_surrogate_escapes(text: &str) -> String {
    let mut bytes = text.as_bytes().to_vec();
    let mut index = 0;
    while index + 1 < bytes.len() {
        if bytes[index] != b'\\' {
            index += 1;
            continue;
        }
        let is_surrogate = matches!(
            bytes.get(index + 1..index + 6),
            Some([b'u', b'd' | b'D', b'8'..=b'9' | b'a'..=b'f' | b'A'..=b'F', third, fourth])
                if third.is_ascii_hexdigit() && fourth.is_ascii_hexdigit()
        );
        if is_surrogate {
            bytes[index..index + 6].fill(b'x');
            index += 6;
        } else {
            index += 2;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
