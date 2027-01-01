//! Strings with unknown parts, and whether two of them can be the same string.

use std::rc::Rc;

use crate::template;

pub(crate) const MAX_LENGTH: usize = 400;

/// Where an unknown part comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    Variable(Rc<str>),
    Data(Rc<str>),
    Other,
}

impl Origin {
    fn is_same_value(&self, other: &Origin) -> bool {
        self != &Origin::Other && self == other
    }

    pub(crate) fn attribute(&self, name: &str) -> Origin {
        let joined = |base: &str| Rc::from(format!("{base}.{name}"));
        match self {
            Origin::Variable(base) => Origin::Variable(joined(base)),
            Origin::Data(base) => Origin::Data(joined(base)),
            Origin::Other => Origin::Other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Text(String),
    Unknown(Origin),
    /// The `*` of an ARN.
    Any,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pattern {
    parts: Vec<Part>,
}

impl Pattern {
    /// The places of template actions in `text` are unknown parts.
    pub(crate) fn literal(text: &str) -> Self {
        let mut pattern = Self::default();
        let mut previous = None;
        for character in text.chars() {
            if !template::is_placeholder(character) {
                pattern.push_char(character);
            } else if previous != Some(character) {
                pattern.parts.push(Part::Unknown(Origin::Other));
            }
            previous = Some(character);
        }
        pattern
    }

    pub(crate) fn unknown(origin: Origin) -> Self {
        Self {
            parts: vec![Part::Unknown(origin)],
        }
    }

    fn push_char(&mut self, character: char) {
        match self.parts.last_mut() {
            Some(Part::Text(text)) => text.push(character),
            _ => self.parts.push(Part::Text(character.to_string())),
        }
    }

    pub(crate) fn append(&mut self, other: &Pattern) {
        for part in &other.parts {
            match (self.parts.last_mut(), part) {
                (Some(Part::Text(text)), Part::Text(more)) => text.push_str(more),
                _ => self.parts.push(part.clone()),
            }
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.parts
            .iter()
            .map(|part| match part {
                Part::Text(text) => text.len(),
                Part::Unknown(_) | Part::Any => 1,
            })
            .sum()
    }

    /// The string, when no part of it is unknown.
    pub(crate) fn as_text(&self) -> Option<&str> {
        match self.parts.as_slice() {
            [] => Some(""),
            [Part::Text(text)] => Some(text),
            _ => None,
        }
    }

    /// The origin, when the whole string is one unknown part.
    pub(crate) fn as_unknown(&self) -> Option<&Origin> {
        match self.parts.as_slice() {
            [Part::Unknown(origin)] => Some(origin),
            _ => None,
        }
    }

    pub(crate) fn known_text(&self) -> impl Iterator<Item = &str> {
        self.parts.iter().filter_map(|part| match part {
            Part::Text(text) => Some(text.as_str()),
            Part::Unknown(_) | Part::Any => None,
        })
    }

    /// Whether a letter or a digit is known.
    pub(crate) fn can_name(&self) -> bool {
        self.known_text()
            .any(|text| text.chars().any(char::is_alphanumeric))
    }

    pub(crate) fn has_any(&self) -> bool {
        self.parts.contains(&Part::Any)
    }

    pub(crate) fn starts_with(&self, prefix: &str) -> bool {
        matches!(self.parts.first(), Some(Part::Text(text)) if text.starts_with(prefix))
    }

    pub(crate) fn without_prefix(&self, prefix: &str) -> Option<Pattern> {
        let mut parts = self.parts.clone();
        match parts.first_mut() {
            Some(Part::Text(text)) => {
                *text = text.strip_prefix(prefix)?.to_string();
                if text.is_empty() {
                    parts.remove(0);
                }
                Some(Pattern { parts })
            }
            _ => None,
        }
    }

    pub(crate) fn map_text(&self, change: impl Fn(&str) -> String) -> Pattern {
        let parts = self
            .parts
            .iter()
            .map(|part| match part {
                Part::Text(text) => Part::Text(change(text)),
                other => other.clone(),
            })
            .collect();
        Pattern { parts }
    }

    pub(crate) fn with_stars_as_any(&self) -> Pattern {
        let mut parts = Vec::new();
        for part in &self.parts {
            let Part::Text(text) = part else {
                parts.push(part.clone());
                continue;
            };
            for (index, piece) in text.split('*').enumerate() {
                if index > 0 {
                    parts.push(Part::Any);
                }
                if !piece.is_empty() {
                    parts.push(Part::Text(piece.to_string()));
                }
            }
        }
        Pattern { parts }
    }

    pub(crate) fn split(&self, separators: &[char]) -> Vec<Pattern> {
        let mut pieces = vec![Pattern::default()];
        for part in &self.parts {
            let Part::Text(text) = part else {
                pieces
                    .last_mut()
                    .expect("never empty")
                    .parts
                    .push(part.clone());
                continue;
            };
            for character in text.chars() {
                if separators.contains(&character) {
                    pieces.push(Pattern::default());
                } else {
                    pieces.last_mut().expect("never empty").push_char(character);
                }
            }
        }
        pieces
    }

    /// The string with unknown parts written as the places of template actions.
    pub(crate) fn with_placeholders(&self) -> String {
        self.parts
            .iter()
            .map(|part| match part {
                Part::Text(text) => text.clone(),
                Part::Unknown(_) | Part::Any => template::PLACEHOLDER.to_string(),
            })
            .collect()
    }

    /// A string that differs between patterns whose known parts or origins differ.
    pub(crate) fn key(&self) -> String {
        self.parts
            .iter()
            .map(|part| match part {
                Part::Text(text) => text.clone(),
                Part::Unknown(origin) => format!("\0{origin:?}\0"),
                Part::Any => "\0*\0".to_string(),
            })
            .collect()
    }

    /// Whether the known text at the ends of the two can be in one string.
    fn has_compatible_ends(&self, other: &Pattern) -> bool {
        let starts = match (self.parts.first(), other.parts.first()) {
            (Some(Part::Text(a)), Some(Part::Text(b))) => a.starts_with(b) || b.starts_with(a),
            _ => true,
        };
        let ends = match (self.parts.last(), other.parts.last()) {
            (Some(Part::Text(a)), Some(Part::Text(b))) => a.ends_with(b) || b.ends_with(a),
            _ => true,
        };
        starts && ends
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fit {
    /// Equal, where `*` stands for any text.
    Exact,
    /// Equal when unknown parts of different origins stand for some text. Holds the number of
    /// characters that they take.
    Partial(u32),
}

/// `query` can hold `Part::Any`, `name` cannot.
pub(crate) fn exact(query: &Pattern, name: &Pattern) -> Option<Fit> {
    if !query.has_compatible_ends(name) {
        return None;
    }
    cost(&tokens(query, false), &tokens(name, false), false).map(|_| Fit::Exact)
}

/// An unknown part takes one or more characters other than `/` and `:`.
pub(crate) fn partial(query: &Pattern, name: &Pattern) -> Option<Fit> {
    if !query.has_compatible_ends(name) {
        return None;
    }
    cost(&tokens(query, true), &tokens(name, true), true).map(Fit::Partial)
}

#[derive(Clone, Copy)]
enum Token<'p> {
    Character(char),
    /// One character of an unknown part.
    Unknown(&'p Origin),
    /// The other characters of an unknown part.
    Rest,
    Any,
}

fn tokens(pattern: &Pattern, loose: bool) -> Vec<Token<'_>> {
    let mut found = Vec::new();
    for part in &pattern.parts {
        match part {
            Part::Text(text) => found.extend(text.chars().map(Token::Character)),
            Part::Unknown(origin) => {
                found.push(Token::Unknown(origin));
                if loose {
                    found.push(Token::Rest);
                }
            }
            Part::Any => found.push(Token::Any),
        }
    }
    found
}

fn is_separator(character: char) -> bool {
    matches!(character, '/' | ':')
}

/// The cost of `repeated`, which takes any number of tokens, taking `token`.
fn absorbed(repeated: Token<'_>, token: Token<'_>) -> Option<u32> {
    match (repeated, token) {
        (Token::Any, _) => Some(0),
        (Token::Rest, Token::Character(character)) => (!is_separator(character)).then_some(1),
        (Token::Rest, Token::Unknown(_)) => Some(1),
        _ => None,
    }
}

/// The cost of one token of each side standing for the same character.
fn paired(a: Token<'_>, b: Token<'_>, loose: bool) -> Option<u32> {
    match (a, b) {
        (Token::Character(a), Token::Character(b)) => (a == b).then_some(0),
        (Token::Unknown(a), Token::Unknown(b)) if a.is_same_value(b) => Some(0),
        (Token::Unknown(_), Token::Unknown(_)) => loose.then_some(1),
        (Token::Unknown(_), Token::Character(character))
        | (Token::Character(character), Token::Unknown(_)) => {
            (loose && !is_separator(character)).then_some(1)
        }
        _ => None,
    }
}

/// The least number of characters that unknown parts take in a string that both stand for.
fn cost(a: &[Token<'_>], b: &[Token<'_>], loose: bool) -> Option<u32> {
    let width = b.len() + 1;
    let at = |i: usize, j: usize| i * width + j;
    let mut costs: Vec<Option<u32>> = vec![None; (a.len() + 1) * width];
    costs[at(a.len(), b.len())] = Some(0);
    for i in (0..=a.len()).rev() {
        for j in (0..=b.len()).rev() {
            let (first, second) = (a.get(i).copied(), b.get(j).copied());
            let mut best = costs[at(i, j)];
            let mut offer = |next: Option<u32>, step: Option<u32>| {
                if let (Some(next), Some(step)) = (next, step) {
                    best = Some(best.map_or(next + step, |best| best.min(next + step)));
                }
            };
            if let Some(repeated @ (Token::Rest | Token::Any)) = first {
                offer(costs[at(i + 1, j)], Some(0));
                if let Some(token) = second {
                    offer(costs[at(i, j + 1)], absorbed(repeated, token));
                }
            }
            if let Some(repeated @ (Token::Rest | Token::Any)) = second {
                offer(costs[at(i, j + 1)], Some(0));
                if let Some(token) = first {
                    offer(costs[at(i + 1, j)], absorbed(repeated, token));
                }
            }
            if let (Some(first), Some(second)) = (first, second) {
                offer(costs[at(i + 1, j + 1)], paired(first, second, loose));
            }
            costs[at(i, j)] = best;
        }
    }
    costs[0]
}
