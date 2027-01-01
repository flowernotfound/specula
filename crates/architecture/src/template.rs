//! Replaces the `{{ … }}` actions of Go templates, and reads the tfstate addresses in them.

use std::collections::{HashMap, HashSet};

use crate::resolve::Segment;
use crate::tfstate;

/// The first code point of the private use planes. Action `n` is replaced with this plus `n`, and
/// an action that writes nothing with spaces.
const FIRST_PLACEHOLDER: u32 = 0xF0000;

/// The first placeholder, for the places where a string is written back with placeholders.
pub(crate) const PLACEHOLDER: char = '\u{F0000}';

pub(crate) fn is_placeholder(character: char) -> bool {
    action_index(character).is_some()
}

pub(crate) const NAME_SEPARATORS: [char; 3] = ['-', '_', '/'];

pub(crate) struct Reference {
    /// 1-based.
    pub(crate) line: usize,
    pub(crate) address: Vec<Segment>,
}

struct Action {
    original: String,
    calls: Calls,
}

/// What an action reads from outside the file.
#[derive(Default)]
struct Calls {
    references: Vec<Reference>,
    /// The paths of the `ssm` calls.
    parameters: Vec<String>,
}

pub(crate) struct Templated {
    /// As many characters and lines as the original.
    pub(crate) text: String,
    actions: Vec<Action>,
}

impl Templated {
    pub(crate) fn new(original: &str) -> Self {
        let mut text = String::with_capacity(original.len());
        let mut actions = Vec::new();
        let mut rest = original;
        let mut line = 1;
        while let Some(start) = rest.find("{{") {
            let Some(length) = action_length(&rest[start..]) else {
                break;
            };
            let (before, from_start) = rest.split_at(start);
            let (action, after) = from_start.split_at(length);
            text.push_str(before);
            line += before.matches('\n').count();
            let inner = action[2..length - 2].trim_matches('-').trim();
            let placeholder = if writes_nothing(inner) {
                ' '
            } else {
                u32::try_from(actions.len())
                    .ok()
                    .and_then(|index| char::from_u32(FIRST_PLACEHOLDER + index))
                    .unwrap_or(' ')
            };
            text.extend(action.chars().map(|character| match character {
                '\n' | '\r' => character,
                _ => placeholder,
            }));
            actions.push(Action {
                original: action.to_string(),
                calls: calls(action, line),
            });
            line += action.matches('\n').count();
            rest = after;
        }
        text.push_str(rest);
        Self { text, actions }
    }

    pub(crate) fn all_references(&self) -> impl Iterator<Item = &Reference> {
        self.actions
            .iter()
            .flat_map(|action| &action.calls.references)
    }

    /// The references of the actions that were written in `scalar`.
    pub(crate) fn references(&self, scalar: &str) -> Vec<&Reference> {
        self.calls_in(scalar)
            .flat_map(|calls| &calls.references)
            .collect()
    }

    /// The paths of the `ssm` calls that were written in `scalar`.
    pub(crate) fn parameters(&self, scalar: &str) -> Vec<&str> {
        self.calls_in(scalar)
            .flat_map(|calls| &calls.parameters)
            .map(String::as_str)
            .collect()
    }

    fn calls_in(&self, scalar: &str) -> impl Iterator<Item = &Calls> {
        let mut seen = HashSet::new();
        scalar
            .chars()
            .filter_map(action_index)
            .filter(move |&index| seen.insert(index))
            .filter_map(|index| self.actions.get(index))
            .map(|action| &action.calls)
    }

    /// `scalar` with the actions that write a value as they were written.
    pub(crate) fn restore(&self, scalar: &str) -> String {
        let mut restored = String::new();
        let mut written: HashMap<usize, std::str::Chars<'_>> = HashMap::new();
        for character in scalar.chars() {
            let original = action_index(character).and_then(|index| {
                let action = self.actions.get(index)?;
                written
                    .entry(index)
                    .or_insert_with(|| action.original.chars())
                    .next()
            });
            restored.push(original.unwrap_or(character));
        }
        restored
    }
}

/// `scalar` without the places of its actions. Where the same separator stands on both sides of
/// a removed place, one is kept.
pub(crate) fn without_actions(scalar: &str) -> String {
    let mut kept = String::new();
    let mut is_after_action = false;
    for character in scalar.chars() {
        if action_index(character).is_some() {
            is_after_action = true;
            continue;
        }
        let is_repeated =
            is_after_action && NAME_SEPARATORS.contains(&character) && kept.ends_with(character);
        is_after_action = false;
        if !is_repeated {
            kept.push(character);
        }
    }
    kept
}

fn action_index(character: char) -> Option<usize> {
    u32::from(character)
        .checked_sub(FIRST_PLACEHOLDER)
        .and_then(|index| usize::try_from(index).ok())
}

/// The length in bytes of the action at the start of `text`, or `None` when the action is not
/// closed.
fn action_length(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut index = 2;
    while index < bytes.len() {
        match bytes[index] {
            b'}' if bytes.get(index + 1) == Some(&b'}') => return Some(index + 2),
            quote @ (b'"' | b'\'' | b'`') => {
                index += 1;
                while *bytes.get(index)? != quote {
                    index += if bytes[index] == b'\\' && quote != b'`' {
                        2
                    } else {
                        1
                    };
                }
                index += 1;
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index += 2 + text.get(index + 2..)?.find("*/")? + 2;
            }
            _ => index += 1,
        }
    }
    None
}

fn writes_nothing(inner: &str) -> bool {
    inner.starts_with("/*")
        || sets_variable(inner)
        || matches!(
            inner.split_whitespace().next(),
            Some("if" | "else" | "end" | "range" | "break" | "continue" | "with" | "define")
        )
}

/// Whether the action is `$x := …` or `$x = …`.
fn sets_variable(inner: &str) -> bool {
    inner.strip_prefix('$').is_some_and(|variable| {
        let after_name = variable
            .trim_start_matches(|character: char| character.is_alphanumeric() || character == '_')
            .trim_start();
        after_name.starts_with(":=") || after_name.starts_with('=')
    })
}

enum Token {
    Word(String),
    Text(String),
    Other,
}

enum Function {
    Tfstate { formatted: bool },
    Ssm { formatted: bool },
}

/// The addresses that `tfstate` and `tfstatef` calls take, with or without a function prefix, and
/// the paths that `ssm` calls take.
fn calls(action: &str, first_line: usize) -> Calls {
    let mut found = Calls::default();
    let mut characters = action.chars().peekable();
    let mut line = first_line;
    let mut function = None;
    while let Some(character) = characters.next() {
        let token = match character {
            '\n' => {
                line += 1;
                continue;
            }
            '/' if characters.peek() == Some(&'*') => {
                let mut previous = ' ';
                characters.next();
                for character in characters.by_ref() {
                    line += usize::from(character == '\n');
                    if previous == '*' && character == '/' {
                        break;
                    }
                    previous = character;
                }
                continue;
            }
            '"' | '`' => {
                let mut text = String::new();
                while let Some(next) = characters.next() {
                    if next == character {
                        break;
                    }
                    if next == '\\' && character == '"' {
                        text.extend(characters.next());
                    } else {
                        text.push(next);
                    }
                }
                Token::Text(text)
            }
            _ if is_word(character) => {
                let mut word = character.to_string();
                while let Some(next) = characters.next_if(|&next| is_word(next)) {
                    word.push(next);
                }
                Token::Word(word)
            }
            _ if character.is_whitespace() => continue,
            _ => Token::Other,
        };
        // `ssm (printf …)` formats the path before the call.
        if matches!(function, Some(Function::Ssm { .. })) {
            match &token {
                Token::Other => continue,
                Token::Word(word) if word == "printf" => {
                    function = Some(Function::Ssm { formatted: true });
                    continue;
                }
                _ => {}
            }
        }
        let called = function.take();
        match token {
            Token::Word(word) if !word.starts_with(['.', '$']) => {
                if word.ends_with("tfstatef") {
                    function = Some(Function::Tfstate { formatted: true });
                } else if word.ends_with("tfstate") {
                    function = Some(Function::Tfstate { formatted: false });
                } else if word == "ssm" {
                    function = Some(Function::Ssm { formatted: false });
                }
            }
            Token::Text(text) => match called {
                Some(Function::Tfstate { formatted }) => {
                    if let Some(address) = tfstate::address(&text, formatted) {
                        found.references.push(Reference { line, address });
                    }
                }
                Some(Function::Ssm { formatted }) => found.parameters.push(if formatted {
                    without_verbs(&text)
                } else {
                    text
                }),
                None => {}
            },
            _ => {}
        }
    }
    found
}

/// The format of `printf` with a placeholder for each value that it writes.
fn without_verbs(format: &str) -> String {
    let placeholder = PLACEHOLDER.to_string();
    ["%s", "%d", "%v"]
        .iter()
        .fold(format.to_string(), |text, verb| {
            text.replace(verb, &placeholder)
        })
}

fn is_word(character: char) -> bool {
    character.is_alphanumeric() || matches!(character, '_' | '.' | '$')
}
