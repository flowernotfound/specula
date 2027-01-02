//! The HCL that templates are rewritten to, and the line of the template that each of its lines
//! comes from.

use std::collections::HashSet;
use std::path::Path;

use crate::ecs::{is_identifier, quoted};
use crate::model::Location;

/// Values nested deeper than this are written as one list of their references, because the HCL
/// parser limits the nesting.
const MAX_WRITTEN_DEPTH: usize = 32;
/// The entries of an object after this many are not written, because the HCL parser takes time
/// that grows with the square of their number.
const MAX_WRITTEN_ENTRIES: usize = 4_000;

#[derive(Clone)]
pub(super) struct Value {
    /// The line of the template. 1-based.
    pub(super) line: usize,
    pub(super) expr: Expr,
}

#[derive(Clone)]
pub(super) enum Expr {
    /// Nothing is written.
    Null,
    Literal(String),
    /// An expression without references to lines of the template, such as a traversal.
    Raw(String),
    /// A string with interpolations.
    Template(Vec<Piece>),
    List(Vec<Value>),
    Object(Vec<(String, Value)>),
    Call(&'static str, Vec<Value>),
    /// One of two values, of a condition that is not evaluated.
    Either(Box<Value>, Box<Value>),
    Index(Box<Value>, Box<Value>),
}

#[derive(Clone)]
pub(super) enum Piece {
    Text(String),
    Expr(Box<Value>),
}

impl Value {
    pub(super) fn new(line: usize, expr: Expr) -> Self {
        Self { line, expr }
    }

    pub(super) fn literal(line: usize, text: impl Into<String>) -> Self {
        Self::new(line, Expr::Literal(text.into()))
    }

    pub(super) fn raw(line: usize, text: impl Into<String>) -> Self {
        Self::new(line, Expr::Raw(text.into()))
    }

    pub(super) fn null(line: usize) -> Self {
        Self::new(line, Expr::Null)
    }

    pub(super) fn is_null(&self) -> bool {
        matches!(self.expr, Expr::Null)
    }

    pub(super) fn object<const N: usize>(line: usize, entries: [(&str, Value); N]) -> Self {
        let entries = entries.map(|(key, value)| (key.to_string(), value));
        Self::new(line, Expr::Object(entries.into()))
    }

    pub(super) fn list(line: usize, items: Vec<Value>) -> Self {
        Self::new(line, Expr::List(items))
    }

    pub(super) fn json(value: Value) -> Self {
        Self::new(value.line, Expr::Call("jsonencode", vec![value]))
    }

    /// The single piece, or a template of the pieces.
    pub(super) fn template(line: usize, mut pieces: Vec<Piece>) -> Self {
        match pieces.as_slice() {
            [] => Self::literal(line, ""),
            [Piece::Text(_)] | [Piece::Expr(_)] => match pieces.swap_remove(0) {
                Piece::Text(text) => Self::literal(line, text),
                Piece::Expr(value) => *value,
            },
            _ => Self::new(line, Expr::Template(pieces)),
        }
    }

    /// The parts of the value that can refer to something.
    fn references<'v>(&'v self, found: &mut Vec<&'v Value>) {
        match &self.expr {
            Expr::Null => {}
            Expr::Literal(text) => {
                if text.starts_with("arn:") {
                    found.push(self);
                }
            }
            Expr::Raw(_) | Expr::Template(_) => found.push(self),
            Expr::List(items) | Expr::Call(_, items) => {
                for item in items {
                    item.references(found);
                }
            }
            Expr::Object(entries) => {
                for (_, value) in entries {
                    value.references(found);
                }
            }
            Expr::Either(first, second) | Expr::Index(first, second) => {
                first.references(found);
                second.references(found);
            }
        }
    }
}

/// A `resource` block, or a block inside one.
pub(super) struct Block {
    /// The line of the template. 1-based.
    pub(super) line: usize,
    pub(super) header: String,
    pub(super) attributes: Vec<(String, Value)>,
    pub(super) blocks: Vec<Block>,
}

impl Block {
    pub(super) fn new(line: usize, header: impl Into<String>) -> Self {
        Self {
            line,
            header: header.into(),
            attributes: Vec::new(),
            blocks: Vec::new(),
        }
    }

    pub(super) fn resource(line: usize, resource_type: &str, label: &str) -> Self {
        let header = format!("resource {} {}", quoted(resource_type), quoted(label));
        Self::new(line, header)
    }

    pub(super) fn set(&mut self, name: &str, value: Value) {
        if !value.is_null() && is_identifier(name) {
            self.attributes.push((name.to_string(), value));
        }
    }
}

pub(super) struct Writer<'p> {
    path: &'p Path,
    pub(super) text: String,
    pub(super) origins: Vec<Location>,
}

impl<'p> Writer<'p> {
    pub(super) fn new(path: &'p Path) -> Self {
        Self {
            path,
            text: String::new(),
            origins: Vec::new(),
        }
    }

    fn line(&mut self, text: &str, line: usize) {
        self.text.push_str(text);
        self.text.push('\n');
        self.origins.push(Location {
            path: self.path.to_path_buf(),
            line,
        });
    }

    pub(super) fn block(&mut self, block: &Block) {
        self.line(&format!("{} {{", block.header), block.line);
        // The HCL parser rejects an attribute that a block has twice.
        let mut names = HashSet::new();
        for (name, value) in &block.attributes {
            if names.insert(name) {
                self.value(&format!("{name} = "), value, "", 0);
            }
        }
        for inner in &block.blocks {
            self.block(inner);
        }
        self.line("}", block.line);
    }

    fn value(&mut self, lead: &str, value: &Value, tail: &str, depth: usize) {
        if depth >= MAX_WRITTEN_DEPTH {
            let mut found = Vec::new();
            value.references(&mut found);
            self.line(&format!("{lead}["), value.line);
            for reference in found {
                let mut text = String::new();
                inline(reference, &mut text, 0);
                self.line(&format!("{text},"), reference.line);
            }
            self.line(&format!("]{tail}"), value.line);
            return;
        }
        match &value.expr {
            Expr::Object(entries) => {
                self.line(&format!("{lead}{{"), value.line);
                // The HCL parser rejects a key that an object has twice.
                let mut keys = HashSet::new();
                for (key, value) in entries.iter().take(MAX_WRITTEN_ENTRIES) {
                    if !value.is_null() && keys.insert(key) {
                        let lead = format!("{} = ", quoted(key));
                        self.value(&lead, value, ",", depth + 1);
                    }
                }
                self.line(&format!("}}{tail}"), value.line);
            }
            Expr::List(items) => {
                self.line(&format!("{lead}["), value.line);
                for item in items.iter().filter(|item| !item.is_null()) {
                    self.value("", item, ",", depth + 1);
                }
                self.line(&format!("]{tail}"), value.line);
            }
            Expr::Call(name, arguments) => {
                self.line(&format!("{lead}{name}("), value.line);
                let mut arguments = arguments.iter().peekable();
                while let Some(argument) = arguments.next() {
                    let separator = if arguments.peek().is_some() { "," } else { "" };
                    if argument.is_null() {
                        self.value("", &Value::literal(argument.line, ""), separator, depth + 1);
                    } else {
                        self.value("", argument, separator, depth + 1);
                    }
                }
                self.line(&format!("){tail}"), value.line);
            }
            Expr::Either(first, second) => {
                self.line(&format!("{lead}(var.cfn_condition ? ("), value.line);
                self.value("", first, "", depth + 1);
                self.line(") : (", value.line);
                self.value("", second, "", depth + 1);
                self.line(&format!(")){tail}"), value.line);
            }
            _ => {
                let mut text = String::new();
                inline(value, &mut text, depth);
                self.line(&format!("{lead}{text}{tail}"), value.line);
            }
        }
    }
}

/// `value` on one line.
fn inline(value: &Value, text: &mut String, depth: usize) {
    if depth >= MAX_WRITTEN_DEPTH {
        text.push_str("cfn_unknown()");
        return;
    }
    let list = |open: &str, items: &[Value], close: &str, text: &mut String| {
        text.push_str(open);
        let mut is_first = true;
        for item in items.iter().filter(|item| !item.is_null()) {
            if !is_first {
                text.push_str(", ");
            }
            is_first = false;
            inline(item, text, depth + 1);
        }
        text.push_str(close);
    };
    match &value.expr {
        Expr::Null => text.push_str("null"),
        Expr::Literal(literal) => text.push_str(&quoted(literal)),
        Expr::Raw(raw) => text.push_str(raw),
        Expr::Template(pieces) => {
            text.push('"');
            for piece in pieces {
                match piece {
                    Piece::Text(literal) => {
                        let quoted = quoted(literal);
                        text.push_str(&quoted[1..quoted.len() - 1]);
                    }
                    Piece::Expr(value) => {
                        text.push_str("${");
                        inline(value, text, depth + 1);
                        text.push('}');
                    }
                }
            }
            text.push('"');
        }
        Expr::List(items) => list("[", items, "]", text),
        Expr::Object(entries) => {
            text.push('{');
            let mut keys = HashSet::new();
            for (key, value) in entries.iter().take(MAX_WRITTEN_ENTRIES) {
                if !value.is_null() && keys.insert(key) {
                    text.push_str(&quoted(key));
                    text.push_str(" = ");
                    inline(value, text, depth + 1);
                    text.push(',');
                }
            }
            text.push('}');
        }
        Expr::Call(name, arguments) => {
            text.push_str(name);
            list("(", arguments, ")", text);
        }
        Expr::Either(first, second) => {
            text.push_str("(var.cfn_condition ? ");
            inline(first, text, depth + 1);
            text.push_str(" : ");
            inline(second, text, depth + 1);
            text.push(')');
        }
        Expr::Index(collection, key) => {
            inline(collection, text, depth + 1);
            text.push('[');
            inline(key, text, depth + 1);
            text.push(']');
        }
    }
}
