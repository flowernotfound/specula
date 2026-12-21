use std::ops::Range;

use tree_sitter::{InputEdit, Parser, Point, Tree};

use crate::config::{self, LayerConfig};
use crate::engine::CombinedLayer;
use crate::index::Indexes;
use crate::{Language, MAX_HIGHLIGHT_BYTES, Span, engine};

/// The highlight of one file; it holds the parsed tree and, after an edit, reparses partially using
/// the previous tree.
pub struct Document {
    language: Language,
    text: String,
    state: State,
}

enum State {
    /// Not parsed yet, or parsing failed.
    Empty,
    Tree {
        parser: Parser,
        tree: Tree,
        config: &'static LayerConfig,
        indexes: Indexes,
        combined: Vec<CombinedLayer>,
    },
}

impl Document {
    pub fn new(language: Language) -> Document {
        Document {
            language,
            text: String::new(),
            state: State::Empty,
        }
    }

    /// Tells `Tree::edit` the range that changed compared with the previous string, and reparses
    /// using the previous tree. Does nothing when it is already parsed and the string is the same
    /// as before.
    ///
    /// Adds no colors for a string above `MAX_HIGHLIGHT_BYTES`, or when parsing or building the
    /// language configuration fails.
    pub fn update(&mut self, text: String) {
        self.update_counting_rerun(text);
    }

    /// Runs `update` and returns the total bytes of the ranges where the index queries were rerun.
    pub(crate) fn update_counting_rerun(&mut self, text: String) -> usize {
        let mut rerun = 0;
        if text.len() > MAX_HIGHLIGHT_BYTES {
            self.text = String::new();
            self.state = State::Empty;
            return rerun;
        }
        if matches!(self.state, State::Tree { .. }) && text == self.text {
            return rerun;
        }
        let state = std::mem::replace(&mut self.state, State::Empty);
        self.state = match state {
            State::Tree {
                mut parser,
                mut tree,
                config,
                mut indexes,
                mut combined,
            } => {
                let edit = input_edit(&self.text, &text);
                tree.edit(&edit);
                for layer in &mut combined {
                    layer.tree.edit(&edit);
                }
                match parser.parse(text.as_bytes(), Some(&tree)) {
                    Some(new_tree) => {
                        rerun = indexes.update(config, &edit, &tree, &new_tree, &text);
                        let combined =
                            engine::combined_layers(config, &new_tree, &indexes, &text, combined);
                        State::Tree {
                            parser,
                            tree: new_tree,
                            config,
                            indexes,
                            combined,
                        }
                    }
                    None => State::Empty,
                }
            }
            _ => parse_from_scratch(self.language, &text),
        };
        self.text = text;
        rerun
    }

    /// Returns the `Span`s overlapping `range` in ascending order without overlaps; none goes
    /// outside `range`. Returns empty before `update`.
    pub fn spans(&self, range: Range<usize>) -> Vec<Span> {
        match &self.state {
            State::Empty => Vec::new(),
            State::Tree {
                tree,
                config,
                indexes,
                combined,
                ..
            } => engine::spans(config, tree, indexes, combined, &self.text, range),
        }
    }

    #[cfg(test)]
    pub(crate) fn indexes(&self) -> Option<&Indexes> {
        match &self.state {
            State::Tree { indexes, .. } => Some(indexes),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn rebuilt_indexes(&self) -> Option<Indexes> {
        match &self.state {
            State::Tree { tree, config, .. } => {
                Some(Indexes::build(config, tree, &self.text, config.name))
            }
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn combined_layers(&self) -> Option<&[CombinedLayer]> {
        match &self.state {
            State::Tree { combined, .. } => Some(combined),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn rebuilt_combined_layers(&self) -> Option<Vec<CombinedLayer>> {
        match &self.state {
            State::Tree {
                tree,
                config,
                indexes,
                ..
            } => Some(engine::combined_layers(
                config,
                tree,
                indexes,
                &self.text,
                Vec::new(),
            )),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn tree(&self) -> Option<&Tree> {
        match &self.state {
            State::Tree { tree, .. } => Some(tree),
            _ => None,
        }
    }
}

fn parse_from_scratch(language: Language, text: &str) -> State {
    let Some(config) = config::layer_config(language.grammar()) else {
        return State::Empty;
    };
    let mut parser = Parser::new();
    if parser.set_language(&config.language).is_err() {
        return State::Empty;
    }
    match parser.parse(text.as_bytes(), None) {
        Some(tree) => {
            let indexes = Indexes::build(config, &tree, text, config.name);
            State::Tree {
                combined: engine::combined_layers(config, &tree, &indexes, text, Vec::new()),
                indexes,
                parser,
                tree,
                config,
            }
        }
        None => State::Empty,
    }
}

/// The single changed range left after removing the common prefix and suffix.
fn input_edit(old: &str, new: &str) -> InputEdit {
    let (old_bytes, new_bytes) = (old.as_bytes(), new.as_bytes());
    let limit = old_bytes.len().min(new_bytes.len());
    let mut prefix = common_prefix_len(old_bytes, new_bytes);
    while !old.is_char_boundary(prefix) || !new.is_char_boundary(prefix) {
        prefix -= 1;
    }
    let mut suffix = common_suffix_len(old_bytes, new_bytes, limit - prefix);
    while !old.is_char_boundary(old.len() - suffix) || !new.is_char_boundary(new.len() - suffix) {
        suffix -= 1;
    }
    let old_end = old.len() - suffix;
    let new_end = new.len() - suffix;
    let start_position = point_at(old, prefix);
    InputEdit {
        start_byte: prefix,
        old_end_byte: old_end,
        new_end_byte: new_end,
        start_position,
        old_end_position: advance(start_position, &old[prefix..old_end]),
        new_end_position: advance(start_position, &new[prefix..new_end]),
    }
}

const COMPARE_CHUNK: usize = 64;

fn common_prefix_len(a: &[u8], b: &[u8]) -> usize {
    let limit = a.len().min(b.len());
    let mut len = 0;
    while len + COMPARE_CHUNK <= limit && a[len..len + COMPARE_CHUNK] == b[len..len + COMPARE_CHUNK]
    {
        len += COMPARE_CHUNK;
    }
    len + a[len..limit]
        .iter()
        .zip(&b[len..limit])
        .take_while(|(x, y)| x == y)
        .count()
}

/// Compares from the end; counts no further than `limit`.
fn common_suffix_len(a: &[u8], b: &[u8], limit: usize) -> usize {
    let (a_end, b_end) = (a.len(), b.len());
    let mut len = 0;
    while len + COMPARE_CHUNK <= limit
        && a[a_end - len - COMPARE_CHUNK..a_end - len]
            == b[b_end - len - COMPARE_CHUNK..b_end - len]
    {
        len += COMPARE_CHUNK;
    }
    len + a[..a_end - len]
        .iter()
        .rev()
        .zip(b[..b_end - len].iter().rev())
        .take(limit - len)
        .take_while(|(x, y)| x == y)
        .count()
}

fn point_at(text: &str, byte: usize) -> Point {
    advance(Point::new(0, 0), &text[..byte])
}

/// The position after reading `text` forward from the position `from`; the column counts bytes.
fn advance(from: Point, text: &str) -> Point {
    let bytes = text.as_bytes();
    let newlines = bytes.iter().filter(|&&byte| byte == b'\n').count();
    match bytes.iter().rposition(|&byte| byte == b'\n') {
        Some(last) => Point::new(from.row + newlines, bytes.len() - last - 1),
        None => Point::new(from.row, from.column + bytes.len()),
    }
}
