//! Rewrites the values of a template, with their intrinsic functions, into expressions.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::hcl::{Expr, Piece, Value};
use super::types;
use crate::document::{self, Node};
use crate::generated::is_identifier;
use crate::resolve::PARAMETER_PATH;

const DYNAMIC_REFERENCE_START: &str = "{{resolve:";
const DYNAMIC_REFERENCE_END: &str = "}}";
const PARAMETER_SERVICES: [&str; 2] = ["ssm:", "ssm-secure:"];
const SSM_PARAMETER_TYPE: &str = "AWS::SSM::Parameter::Value<";

const USER_DATA_PROPERTIES: [&str; 12] = [
    "AssumeRolePolicyDocument",
    "Body",
    "Definition",
    "DefinitionBody",
    "DefinitionSubstitutions",
    "EventPattern",
    "Pattern",
    "PolicyDocument",
    "RequestParameters",
    "RequestTemplates",
    "ResponseParameters",
    "Variables",
];

#[derive(Clone, Copy)]
pub(super) enum Keys {
    Snake,
    /// `ValueFrom` is written as `valueFrom`, as ECS writes container definitions.
    Camel,
    AsWritten,
}

impl Keys {
    fn write(self, key: &str) -> String {
        match self {
            Keys::Snake => types::snake_case(key),
            Keys::Camel => {
                let mut characters = key.chars();
                let first = characters.next().map(|first| first.to_ascii_lowercase());
                first.into_iter().chain(characters).collect()
            }
            Keys::AsWritten => key.to_string(),
        }
    }

    pub(super) fn inside(self, property: &str) -> Keys {
        if USER_DATA_PROPERTIES.contains(&property) {
            Keys::AsWritten
        } else {
            self
        }
    }
}

/// A property of a resource, with what `Globals` says about it.
#[derive(Clone)]
pub(super) enum Property<'t> {
    One(&'t Node),
    Map {
        own_line: usize,
        entries: Vec<(&'t str, Property<'t>)>,
    },
    /// The list of `Globals` and that of the resource.
    Lists(&'t Node, &'t Node),
}

impl<'t> Property<'t> {
    pub(super) fn line(&self) -> usize {
        match self {
            Property::One(node) => node.line,
            Property::Map { own_line, .. } => *own_line,
            Property::Lists(_, own) => own.line,
        }
    }

    pub(super) fn node(&self) -> Option<&'t Node> {
        match self {
            Property::One(node) => Some(node),
            Property::Map { .. } | Property::Lists(..) => None,
        }
    }

    pub(super) fn is_map(&self) -> bool {
        match self {
            Property::One(node) => matches!(node.value, document::Value::Mapping(_)),
            Property::Map { .. } => true,
            Property::Lists(..) => false,
        }
    }

    pub(super) fn entries(&self) -> Vec<(&'t str, Property<'t>)> {
        match self {
            Property::One(node) => entries(node)
                .map(|(key, value)| (key, Property::One(value)))
                .collect(),
            Property::Map { entries, .. } => entries.clone(),
            Property::Lists(..) => Vec::new(),
        }
    }

    pub(super) fn get(&self, key: &str) -> Option<Property<'t>> {
        match self {
            Property::One(node) => node.get(key).map(Property::One),
            Property::Map { entries, .. } => entries
                .iter()
                .find(|(candidate, _)| *candidate == key)
                .map(|(_, property)| property.clone()),
            Property::Lists(..) => None,
        }
    }

    pub(super) fn child(&self, key: &str) -> Option<&'t Node> {
        self.get(key).and_then(|property| property.node())
    }
}

fn entries(node: &Node) -> impl Iterator<Item = (&str, &Node)> {
    node.entries()
        .iter()
        .map(|(key, value)| (key.as_str(), value))
}

pub(super) fn function(node: &Node) -> Option<(&str, &Node)> {
    match node.entries() {
        [(name, argument)] if name == "Ref" || name.starts_with("Fn::") => Some((name, argument)),
        _ => None,
    }
}

fn is_plain_map(node: &Node) -> bool {
    matches!(node.value, document::Value::Mapping(_)) && function(node).is_none()
}

pub(super) fn label(id: &str) -> String {
    if is_identifier(id) {
        return id.to_string();
    }
    let kept = id.chars().map(|character| {
        if character.is_ascii_alphanumeric() || "-_".contains(character) {
            character
        } else {
            '_'
        }
    });
    std::iter::once('_').chain(kept).collect()
}

pub(super) fn is_secret(parameter: &Node) -> bool {
    parameter
        .get("NoEcho")
        .and_then(Node::text)
        .is_some_and(|written| written.eq_ignore_ascii_case("true"))
}

struct Parameter<'t> {
    kind: &'t str,
    /// `None` for a `NoEcho` parameter and for one without a value or a default.
    value: Option<&'t str>,
}

pub(super) struct Converter<'t> {
    parameters: HashMap<&'t str, Parameter<'t>>,
    pub(super) resources: HashMap<String, &'static str>,
    mappings: HashSet<&'t str>,
    stack_variable: String,
    pub(super) writable_left: usize,
    pub(super) is_over_limit: bool,
}

impl<'t> Converter<'t> {
    /// `values` override the defaults of the parameters.
    pub(super) fn new(
        template: &'t Node,
        values: &'t BTreeMap<String, String>,
        stack_variable: String,
        writable_left: usize,
    ) -> Self {
        let parameters = template.get("Parameters").map(Node::entries);
        let parameters = parameters
            .unwrap_or_default()
            .iter()
            .map(|(name, parameter)| {
                let value = values
                    .get(name)
                    .map(String::as_str)
                    .or_else(|| parameter.get("Default").and_then(Node::text))
                    .filter(|_| !is_secret(parameter));
                let kind = parameter.get("Type").and_then(Node::text);
                let kind = kind.unwrap_or_default();
                (name.as_str(), Parameter { kind, value })
            })
            .collect();
        let mappings = template.get("Mappings").map(Node::entries);
        let mappings = mappings.unwrap_or_default();
        Self {
            parameters,
            resources: HashMap::new(),
            mappings: mappings.iter().map(|(name, _)| name.as_str()).collect(),
            stack_variable,
            writable_left,
            is_over_limit: false,
        }
    }

    pub(super) fn charge(&mut self, amount: usize) -> bool {
        match self.writable_left.checked_sub(amount) {
            Some(writable_left) if !self.is_over_limit => self.writable_left = writable_left,
            _ => self.is_over_limit = true,
        }
        !self.is_over_limit
    }

    /// As SAM merges `Globals`: maps are merged and what the resource says wins, lists are joined
    /// with that of `Globals` first, and other values of the resource replace.
    fn merged(&mut self, global: Option<&'t Node>, own: Option<&'t Node>) -> Option<Property<'t>> {
        let (Some(global), Some(own)) = (global, own) else {
            return own.or(global).map(Property::One);
        };
        Some(match (&global.value, &own.value) {
            (document::Value::Sequence(_), document::Value::Sequence(_)) => {
                Property::Lists(global, own)
            }
            _ if is_plain_map(global) && is_plain_map(own) => Property::Map {
                own_line: own.line,
                entries: self.merged_entries(global, own),
            },
            _ => Property::One(own),
        })
    }

    pub(super) fn merged_entries(
        &mut self,
        global: &'t Node,
        own: &'t Node,
    ) -> Vec<(&'t str, Property<'t>)> {
        if !self.charge(global.entries().len() + own.entries().len()) {
            return Vec::new();
        }
        let global: BTreeMap<&str, &Node> = entries(global).collect();
        let own: BTreeMap<&str, &Node> = entries(own).collect();
        let keys: BTreeSet<&str> = global.keys().chain(own.keys()).copied().collect();
        keys.into_iter()
            .filter_map(|key| {
                let merged = self.merged(global.get(key).copied(), own.get(key).copied())?;
                Some((key, merged))
            })
            .collect()
    }

    pub(super) fn property(&mut self, property: &Property<'t>, keys: Keys) -> Value {
        match property {
            Property::One(node) => self.value(node, keys),
            Property::Lists(global, own) => {
                let items = global.items().iter().chain(own.items());
                let items = items.map(|item| self.value(item, keys)).collect();
                Value::list(own.line, items)
            }
            Property::Map { own_line, entries } => {
                let mut object = Vec::new();
                for (key, property) in entries {
                    if !self.charge(1 + key.len()) {
                        break;
                    }
                    let value = self.property(property, keys.inside(key));
                    object.push((keys.write(key), value));
                }
                Value::new(*own_line, Expr::Object(object))
            }
        }
    }

    pub(super) fn value(&mut self, node: &'t Node, keys: Keys) -> Value {
        let line = node.line;
        if !self.charge(1) {
            return Value::null(line);
        }
        if let Some((name, argument)) = function(node) {
            return self.call(line, name, argument, keys);
        }
        match &node.value {
            document::Value::Scalar(text) => self.string(line, text),
            document::Value::Sequence(items) => {
                let items = items.iter().map(|item| self.value(item, keys)).collect();
                Value::list(line, items)
            }
            document::Value::Mapping(entries) => {
                let mut object = Vec::new();
                for (key, value) in entries {
                    if !self.charge(1 + key.len()) {
                        break;
                    }
                    let value = self.value(value, keys.inside(key));
                    object.push((keys.write(key), value));
                }
                Value::new(line, Expr::Object(object))
            }
            document::Value::Empty => Value::null(line),
        }
    }

    fn string(&mut self, line: usize, text: &str) -> Value {
        if !self.charge(text.len()) {
            return Value::null(line);
        }
        if !text.contains(DYNAMIC_REFERENCE_START) {
            return Value::literal(line, text);
        }
        self.string_of_pieces(line, vec![Piece::Text(text.to_string())])
    }

    fn call(&mut self, line: usize, name: &str, argument: &'t Node, keys: Keys) -> Value {
        let items = argument.items();
        match name {
            "Ref" => match argument.text() {
                Some(name) => self.reference(line, name),
                None => unknown(line, Vec::new()),
            },
            "Fn::GetAtt" => {
                if let Some((id, attribute)) = argument.text().and_then(|text| text.split_once('.'))
                {
                    return self.get(line, id, attribute);
                }
                let mut parts = items.iter().map(Node::text);
                match (parts.next().flatten(), parts.next().flatten()) {
                    (Some(id), Some(attribute)) => self.get(line, id, attribute),
                    (Some(id), None) => self.reference(line, id),
                    _ => unknown(line, Vec::new()),
                }
            }
            "Fn::Sub" => self.substitute(line, argument),
            "Fn::Join" => {
                let [delimiter, list] = items else {
                    return unknown(line, Vec::new());
                };
                let list = self.value(list, keys);
                let delimiter = delimiter.text().unwrap_or_default().to_string();
                let Expr::List(joined) = list.expr else {
                    let delimiter = Value::literal(line, delimiter);
                    return Value::new(line, Expr::Call("join", vec![delimiter, list]));
                };
                let mut pieces = Vec::new();
                for (index, item) in joined
                    .into_iter()
                    .filter(|item| !item.is_null())
                    .enumerate()
                {
                    if !self.charge(1 + delimiter.len()) {
                        break;
                    }
                    if index > 0 {
                        pieces.push(Piece::Text(delimiter.clone()));
                    }
                    push(&mut pieces, item);
                }
                self.string_of_pieces(line, pieces)
            }
            "Fn::Select" => {
                let [index, list] = items else {
                    return unknown(line, Vec::new());
                };
                let list = self.value(list, keys);
                let written = index.text().and_then(|text| text.parse::<usize>().ok());
                match (written, list.expr) {
                    (Some(index), Expr::List(mut items)) if index < items.len() => {
                        items.swap_remove(index)
                    }
                    (_, expr) => {
                        let index = self.value(index, keys);
                        let list = Value::new(list.line, expr);
                        Value::new(line, Expr::Index(Box::new(list), Box::new(index)))
                    }
                }
            }
            "Fn::Split" => {
                let [delimiter, text] = items else {
                    return unknown(line, Vec::new());
                };
                let delimiter = delimiter.text().unwrap_or_default().to_string();
                let text = self.value(text, keys);
                match &text.expr {
                    Expr::Literal(literal) if !delimiter.is_empty() => {
                        if !self.charge(literal.len()) {
                            return Value::null(line);
                        }
                        let parts = literal.split(&delimiter);
                        let parts = parts.map(|part| Value::literal(line, part)).collect();
                        Value::list(line, parts)
                    }
                    _ => {
                        let delimiter = Value::literal(line, delimiter);
                        Value::new(line, Expr::Call("split", vec![delimiter, text]))
                    }
                }
            }
            "Fn::If" => {
                let [_, first, second] = items else {
                    return unknown(line, Vec::new());
                };
                let first = self.value(first, keys);
                let second = self.value(second, keys);
                if first.is_null() {
                    second
                } else if second.is_null() {
                    first
                } else {
                    Value::new(line, Expr::Either(Box::new(first), Box::new(second)))
                }
            }
            "Fn::FindInMap" => {
                let [map, first, second, ..] = items else {
                    return unknown(line, Vec::new());
                };
                let first = self.value(first, keys);
                let second = self.value(second, keys);
                let Some(map) = map.text().filter(|map| self.mappings.contains(map)) else {
                    return unknown(line, vec![first, second]);
                };
                let map = Value::raw(line, format!("local.{}", mapping_name(map)));
                let found = Value::new(line, Expr::Index(Box::new(map), Box::new(first)));
                Value::new(line, Expr::Index(Box::new(found), Box::new(second)))
            }
            _ => {
                let argument = self.value(argument, keys);
                unknown(line, vec![argument])
            }
        }
    }

    fn reference(&mut self, line: usize, name: &str) -> Value {
        let data = |path: &str| Value::raw(line, format!("data.{path}"));
        match name {
            "AWS::NoValue" => return Value::null(line),
            "AWS::AccountId" => return data("aws_caller_identity.current.account_id"),
            "AWS::Region" => return data("aws_region.current.name"),
            "AWS::Partition" => return data("aws_partition.current.partition"),
            "AWS::URLSuffix" => return Value::literal(line, "amazonaws.com"),
            "AWS::StackName" => {
                return Value::raw(line, format!("var.{}", self.stack_variable));
            }
            _ => {}
        }
        if let Some(parameter) = self.parameters.get(name) {
            let (kind, value) = (parameter.kind, parameter.value);
            return self.parameter(line, name, kind, value);
        }
        if let Some(resource_type) = self.resources.get(name) {
            let attribute = types::ref_attribute(resource_type);
            return Value::raw(line, format!("{resource_type}.{}.{attribute}", label(name)));
        }
        // `Function.Alias` and `Function.Version` name what SAM makes for a function.
        match name.split_once('.') {
            Some((id, _)) if self.resources.contains_key(id) => self.get(line, id, "Arn"),
            _ => unknown(line, Vec::new()),
        }
    }

    fn parameter(&mut self, line: usize, name: &str, kind: &str, value: Option<&str>) -> Value {
        let Some(value) = value else {
            return Value::raw(line, format!("var.{}", label(name)));
        };
        if !self.charge(value.len()) {
            return Value::null(line);
        }
        if kind.starts_with(SSM_PARAMETER_TYPE) {
            let path = Value::literal(line, value);
            Value::new(line, Expr::Call(PARAMETER_PATH, vec![path]))
        } else if kind == "CommaDelimitedList" || kind.starts_with("List<") {
            let items = value.split(',');
            let items = items.map(|item| Value::literal(line, item.trim()));
            Value::list(line, items.collect())
        } else {
            Value::literal(line, value)
        }
    }

    fn get(&mut self, line: usize, id: &str, attribute: &str) -> Value {
        match self.resources.get(id) {
            Some(resource_type) => {
                let attribute = types::get_attribute(attribute);
                if !is_identifier(&attribute) {
                    return unknown(line, Vec::new());
                }
                Value::raw(line, traversal(resource_type, id, &attribute))
            }
            None => unknown(line, Vec::new()),
        }
    }

    fn substitute(&mut self, line: usize, argument: &'t Node) -> Value {
        let (text, variables) = match argument.items() {
            [text, variables] => (text, variables.entries()),
            _ => (argument, Default::default()),
        };
        let Some(mut rest) = text.text() else {
            return unknown(line, Vec::new());
        };
        if !self.charge(rest.len()) {
            return Value::null(line);
        }
        let variables: HashMap<&str, &Node> = variables
            .iter()
            .map(|(name, value)| (name.as_str(), value))
            .collect();
        let mut pieces = Vec::new();
        while let Some((before, after)) = rest.split_once("${")
            && let Some((name, after)) = after.split_once('}')
        {
            if !self.charge(1) {
                break;
            }
            pieces.push(Piece::Text(before.to_string()));
            rest = after;
            if let Some(literal) = name.strip_prefix('!') {
                pieces.push(Piece::Text(format!("${{{literal}}}")));
                continue;
            }
            let name = name.trim();
            let value = match (variables.get(name), name.split_once('.')) {
                (Some(variable), _) => self.value(variable, Keys::AsWritten),
                (None, Some((id, attribute))) => self.get(line, id, attribute),
                (None, None) => self.reference(line, name),
            };
            push(&mut pieces, value);
        }
        pieces.push(Piece::Text(rest.to_string()));
        self.string_of_pieces(line, pieces)
    }

    fn string_of_pieces(&mut self, line: usize, pieces: Vec<Piece>) -> Value {
        let mut written = Vec::new();
        let mut reference: Option<Vec<Piece>> = None;
        for piece in merge_adjacent_text(pieces) {
            let Piece::Text(text) = piece else {
                reference.as_mut().unwrap_or(&mut written).push(piece);
                continue;
            };
            let mut rest = text.as_str();
            loop {
                match reference.take() {
                    None => match rest.split_once(DYNAMIC_REFERENCE_START) {
                        Some((before, after)) => {
                            written.push(Piece::Text(before.to_string()));
                            reference = Some(Vec::new());
                            rest = after;
                        }
                        None => {
                            written.push(Piece::Text(rest.to_string()));
                            break;
                        }
                    },
                    Some(mut path) => match rest.split_once(DYNAMIC_REFERENCE_END) {
                        Some((before, after)) => {
                            path.push(Piece::Text(before.to_string()));
                            written.push(Piece::Expr(Box::new(dynamic_reference(line, path))));
                            rest = after;
                        }
                        None => {
                            path.push(Piece::Text(rest.to_string()));
                            reference = Some(path);
                            break;
                        }
                    },
                }
            }
        }
        if let Some(path) = reference {
            written.push(Piece::Text(DYNAMIC_REFERENCE_START.to_string()));
            written.extend(path);
        }
        Value::template(line, merge_adjacent_text(written))
    }

    pub(super) fn mapping_values(&mut self, template: &'t Node) -> Vec<(String, Value)> {
        let mappings = template.get("Mappings").map(Node::entries);
        let mappings = mappings.unwrap_or_default().iter();
        mappings
            .map(|(name, value)| (mapping_name(name), self.value(value, Keys::AsWritten)))
            .collect()
    }
}

fn mapping_name(map: &str) -> String {
    format!("cfn_map_{}", label(map))
}

fn unknown(line: usize, arguments: Vec<Value>) -> Value {
    Value::new(line, Expr::Call("cfn_unknown", arguments))
}

fn push(pieces: &mut Vec<Piece>, value: Value) {
    match value.expr {
        Expr::Null => {}
        Expr::Literal(text) => pieces.push(Piece::Text(text)),
        Expr::Template(inner) => pieces.extend(inner),
        _ => pieces.push(Piece::Expr(Box::new(value))),
    }
}

fn merge_adjacent_text(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut merged: Vec<Piece> = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match (merged.last_mut(), piece) {
            (_, Piece::Text(text)) if text.is_empty() => {}
            (Some(Piece::Text(last)), Piece::Text(text)) => last.push_str(&text),
            (_, piece) => merged.push(piece),
        }
    }
    merged
}

/// The parameter path of `{{resolve:ssm:path:version}}`, or an unknown value for other services.
fn dynamic_reference(line: usize, mut path: Vec<Piece>) -> Value {
    let service = match path.first() {
        Some(Piece::Text(text)) => PARAMETER_SERVICES
            .iter()
            .find(|service| text.starts_with(**service)),
        _ => None,
    };
    let (Some(service), Some(Piece::Text(first))) = (service, path.first_mut()) else {
        return unknown(line, Vec::new());
    };
    first.replace_range(..service.len(), "");
    if let Some(Piece::Text(last)) = path.last_mut()
        && let Some((name, version)) = last.rsplit_once(':')
        && version.bytes().all(|byte| byte.is_ascii_digit())
    {
        last.truncate(name.len());
    }
    let path = Value::template(line, merge_adjacent_text(path));
    Value::new(line, Expr::Call(PARAMETER_PATH, vec![path]))
}

pub(super) fn traversal(resource_type: &str, id: &str, attribute: &str) -> String {
    format!("{resource_type}.{}.{attribute}", label(id))
}
