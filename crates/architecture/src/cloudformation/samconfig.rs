//! Reads the environments of a `samconfig` file, which the SAM CLI takes its parameters from.

use std::collections::BTreeMap;

use crate::document::{self, Node, Value};

/// <https://docs.aws.amazon.com/serverless-application-model/latest/developerguide/serverless-sam-cli-config.html>
pub(super) const FILE_NAMES: [&str; 3] = ["samconfig.toml", "samconfig.yaml", "samconfig.yml"];
pub(super) const DEFAULT_ENVIRONMENT: &str = "default";
const FILE_SCHEME: &str = "file://";

/// What one environment gives to `sam deploy`.
#[derive(Default)]
pub(super) struct Environment {
    /// Relative to the directory of the file.
    pub(super) template: Option<String>,
    pub(super) values: BTreeMap<String, String>,
}

pub(super) struct Error {
    /// 1-based.
    pub(super) line: usize,
    pub(super) message: String,
}

/// The environments that give parameters to `sam deploy`, by name. `name` is that of the file
/// and selects TOML or YAML.
pub(super) fn parse(name: &str, text: &str) -> Result<BTreeMap<String, Environment>, Error> {
    let root = if name.ends_with(".toml") {
        let document = toml_edit::Document::parse(text).map_err(|error| {
            let start = error.span().map_or(0, |span| span.start);
            let before = text.get(..start).unwrap_or_default();
            Error {
                line: before.matches('\n').count() + 1,
                message: error.message().to_string(),
            }
        })?;
        Some(table_node(document.as_table()))
    } else {
        document::parse(text).map_err(|error| Error {
            line: error.line,
            message: error.message,
        })?
    };
    let environments = root.as_ref().map(Node::entries).unwrap_or_default();
    Ok(environments
        .iter()
        .filter_map(|(name, commands)| Some((name.clone(), environment(commands)?)))
        .collect())
}

fn environment(commands: &Node) -> Option<Environment> {
    let parameters = |command: &str| commands.get(command)?.get("parameters");
    let mut merged: BTreeMap<&str, &Node> = BTreeMap::new();
    let mut is_deployed = false;
    for command in ["global", "deploy"] {
        if let Some(parameters) = parameters(command) {
            is_deployed = true;
            let entries = parameters.entries().iter();
            merged.extend(entries.map(|(key, value)| (key.as_str(), value)));
        }
    }
    if !is_deployed {
        return None;
    }
    let mut environment = Environment {
        template: ["template_file", "template"]
            .iter()
            .find_map(|key| merged.get(key)?.text())
            .map(str::to_string),
        values: BTreeMap::new(),
    };
    if let Some(overrides) = merged.get("parameter_overrides") {
        add_overrides(overrides, &mut environment.values);
    }
    Some(environment)
}

/// `parameter_overrides` is a string, a list of strings or a table.
fn add_overrides(overrides: &Node, values: &mut BTreeMap<String, String>) {
    match &overrides.value {
        Value::Scalar(text) => add_words(text, values),
        Value::Sequence(items) => {
            for text in items.iter().filter_map(Node::text) {
                add_words(text, values);
            }
        }
        Value::Mapping(entries) => {
            for (name, value) in entries {
                let items = value.items();
                let written = if items.is_empty() {
                    value.text().map(str::to_string)
                } else {
                    let items: Vec<&str> = items.iter().filter_map(Node::text).collect();
                    Some(items.join(","))
                };
                values.extend(written.map(|written| (name.clone(), written)));
            }
        }
        Value::Empty => {}
    }
}

/// `A=b C="d e"` or `ParameterKey=A,ParameterValue=b …`.
fn add_words(text: &str, values: &mut BTreeMap<String, String>) {
    if text.starts_with(FILE_SCHEME) {
        return;
    }
    for word in words(text) {
        let pair = match word.strip_prefix("ParameterKey=") {
            Some(rest) => rest.split_once(",ParameterValue="),
            None => word.split_once('='),
        };
        if let Some((name, value)) = pair {
            values.insert(name.to_string(), value.to_string());
        }
    }
}

/// The words of `text`, without the quotes around them and the backslashes before quotes and
/// spaces.
fn words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '\\' => match characters.next_if(|&next| matches!(next, ' ' | '"' | '\'' | '\\')) {
                Some(escaped) => word.push(escaped),
                None => word.push(character),
            },
            '"' | '\'' if quote.is_none() => quote = Some(character),
            _ if quote == Some(character) => quote = None,
            _ if character.is_whitespace() && quote.is_none() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            _ => word.push(character),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

fn table_node(table: &dyn toml_edit::TableLike) -> Node {
    let entries = table
        .iter()
        .map(|(key, item)| (key.to_string(), item_node(item)))
        .collect();
    Node::new(1, Value::Mapping(entries))
}

fn item_node(item: &toml_edit::Item) -> Node {
    if let Some(table) = item.as_table_like() {
        return table_node(table);
    }
    match item.as_value() {
        Some(value) => value_node(value),
        None => Node::new(1, Value::Empty),
    }
}

fn value_node(value: &toml_edit::Value) -> Node {
    use toml_edit::Value as Toml;
    let value = match value {
        Toml::String(text) => Value::Scalar(text.value().clone()),
        Toml::Integer(number) => Value::Scalar(number.value().to_string()),
        Toml::Float(number) => Value::Scalar(number.value().to_string()),
        Toml::Boolean(flag) => Value::Scalar(flag.value().to_string()),
        Toml::Datetime(time) => Value::Scalar(time.value().to_string()),
        Toml::Array(array) => Value::Sequence(array.iter().map(value_node).collect()),
        Toml::InlineTable(table) => return table_node(table),
    };
    Node::new(1, value)
}
