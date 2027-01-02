//! Builds a tree with line numbers from the events of a JSON or YAML text.

use saphyr_parser::{Event, Parser, ScalarStyle, Tag};

pub(crate) const MAX_DEPTH: usize = 64;
const INVALID_INDENTATION: &str = "invalid indentation";

pub(crate) struct Node {
    /// 1-based.
    pub(crate) line: usize,
    /// The line of the key when the node is a value of a mapping, or else `line`. 1-based.
    pub(crate) key_line: usize,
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
    pub(crate) fn new(line: usize, value: Value) -> Self {
        Self {
            line,
            key_line: line,
            value,
        }
    }

    /// The number of nodes in the tree of this node, itself included.
    pub(crate) fn size(&self) -> usize {
        let inner: usize = match &self.value {
            Value::Mapping(entries) => entries.iter().map(|(_, node)| node.size()).sum(),
            Value::Sequence(items) => items.iter().map(Node::size).sum(),
            Value::Scalar(_) | Value::Empty => 0,
        };
        1 + inner
    }

    pub(crate) fn entries(&self) -> &[(String, Node)] {
        match &self.value {
            Value::Mapping(entries) => entries,
            _ => &[],
        }
    }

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
    Scalar(String, usize),
    NotScalar,
}

/// The first document of `text`, or `None` when it has no document. A syntax error anywhere in
/// `text` is returned. A node with a short tag such as `!Ref` or `!Sub` becomes the mapping that
/// the long form writes.
pub(crate) fn parse(text: &str) -> Result<Option<Node>, SyntaxError> {
    let text = without_surrogate_escapes(text);
    parse_events(&text).or_else(|error| {
        if error.message != INVALID_INDENTATION {
            return Err(error);
        }
        parse_events(&with_deeper_closing_brackets(&text)).map_err(|_| error)
    })
}

/// saphyr-parser rejects a `]` or `}` that starts a line at the indentation of the key of its
/// collection, which PyYAML reads. The lines stay the same.
fn with_deeper_closing_brackets(text: &str) -> String {
    let mut written = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        if line.trim_start_matches(' ').starts_with([']', '}']) {
            written.push(' ');
        }
        written.push_str(line);
    }
    written
}

fn parse_events(text: &str) -> Result<Option<Node>, SyntaxError> {
    let mut open: Vec<(usize, Open, Option<String>)> = Vec::new();
    let mut first = None;
    for item in Parser::new_from_str(text) {
        let (event, span) = item.map_err(|error| SyntaxError {
            line: error.marker().line(),
            message: error.info().to_string(),
        })?;
        if first.is_some() {
            continue;
        }
        let line = span.start.line();
        let node = match event {
            Event::MappingStart(_, ref tag) | Event::SequenceStart(_, ref tag) => {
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
                open.push((line, started, function_of(tag.as_deref())));
                continue;
            }
            Event::MappingEnd | Event::SequenceEnd => {
                let Some((line, ended, function)) = open.pop() else {
                    continue;
                };
                let value = match ended {
                    Open::Mapping(entries, _) => Value::Mapping(entries),
                    Open::Sequence(items) => Value::Sequence(items),
                };
                tagged(function, Node::new(line, value))
            }
            Event::Scalar(text, style, _, tag) => {
                let is_null = style == ScalarStyle::Plain
                    && matches!(text.as_ref(), "" | "~" | "null" | "Null" | "NULL");
                let value = if is_null {
                    Value::Empty
                } else {
                    Value::Scalar(text.into_owned())
                };
                tagged(function_of(tag.as_deref()), Node::new(line, value))
            }
            Event::Alias(_) => Node::new(line, Value::Empty),
            _ => continue,
        };
        match open.last_mut() {
            None => first = Some(node),
            Some((_, Open::Sequence(items), _)) => items.push(node),
            Some((_, Open::Mapping(entries, key), _)) => {
                match std::mem::replace(key, Key::Unread) {
                    Key::Unread => {
                        *key = match node.value {
                            Value::Scalar(text) => Key::Scalar(text, node.line),
                            _ => Key::NotScalar,
                        };
                    }
                    Key::Scalar(key, key_line) => entries.push((key, Node { key_line, ..node })),
                    Key::NotScalar => {}
                }
            }
        }
    }
    Ok(first)
}

/// The key of the long form of a short tag of CloudFormation.
fn function_of(tag: Option<&Tag>) -> Option<String> {
    let tag = tag.filter(|tag| tag.handle == "!" && !tag.suffix.is_empty())?;
    Some(match tag.suffix.as_str() {
        "Ref" | "Condition" => tag.suffix.clone(),
        name => format!("Fn::{name}"),
    })
}

fn tagged(function: Option<String>, node: Node) -> Node {
    match function {
        Some(function) => Node::new(node.line, Value::Mapping(vec![(function, node)])),
        None => node,
    }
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
