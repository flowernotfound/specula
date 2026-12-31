//! Reads tfstate addresses such as `module.api.aws_sqs_queue.jobs.arn` and finds what they name.

use crate::resolve::Segment;
use crate::source::Value;
use crate::tree::{Child, NodeId, Tree};

/// The head of the traversals that stand for addresses. Terraform code has no such name.
pub(crate) const HEAD: &str = "__tfstate";

/// The parts of `text`, or `None` when it is not an address. In a `formatted` address, an index
/// with a format verb stands for any element, and a verb elsewhere makes the address unreadable.
pub(crate) fn address(text: &str, formatted: bool) -> Option<Vec<Segment>> {
    let text = text.replace('\'', "\"");
    let mut rest = text.trim();
    let mut segments = Vec::new();
    loop {
        if let Some(after) = rest.strip_prefix('[') {
            let (index, after) = index(after)?;
            let is_format = formatted && index.contains('%');
            segments.push(Segment::Index((!is_format).then(|| index.to_string())));
            rest = after;
        } else {
            if !segments.is_empty() {
                rest = rest.strip_prefix('.')?;
            }
            let end = rest
                .find(|character: char| !character.is_alphanumeric() && !"_-".contains(character))
                .unwrap_or(rest.len());
            if end == 0 {
                return None;
            }
            segments.push(Segment::Attribute(rest[..end].to_string()));
            rest = &rest[end..];
        }
        if rest.is_empty() {
            return Some(segments);
        }
    }
}

/// The key between the brackets and what follows the closing one.
fn index(text: &str) -> Option<(&str, &str)> {
    if let Some(quoted) = text.strip_prefix('"') {
        let (key, after) = quoted.split_once('"')?;
        Some((key, after.strip_prefix(']')?))
    } else {
        text.split_once(']')
    }
}

pub(crate) enum Target<'a, 'p> {
    Node(NodeId),
    /// An output of the module instance, and the parts of the address below it.
    Output {
        instance: usize,
        value: Value<'a>,
        rest: &'p [Segment],
    },
    Missing,
}

/// Finds what `path` names, starting at the root module of `tree`. Data sources are not followed,
/// and an address inside an external module stands for the module.
pub(crate) fn find<'a, 'p>(tree: &Tree<'a>, mut path: &'p [Segment]) -> Target<'a, 'p> {
    let mut instance = 0;
    while let [Segment::Attribute(keyword), name, rest @ ..] = path
        && keyword == "module"
    {
        path = rest;
        while let [Segment::Index(_), rest @ ..] = path {
            path = rest;
        }
        let child = name
            .key()
            .and_then(|name| tree.instances[instance].children.get(name));
        match child {
            Some(&Child::Local(child)) => instance = child,
            Some(&Child::External(node)) => return Target::Node(node),
            None => return Target::Missing,
        }
    }
    let [first, second, rest @ ..] = path else {
        return Target::Missing;
    };
    let (Some(first), Some(second)) = (first.key(), second.key()) else {
        return Target::Missing;
    };
    let found = &tree.instances[instance];
    match first {
        "data" => Target::Missing,
        "output" => match found.module.outputs.get(second) {
            Some(&value) => Target::Output {
                instance,
                value,
                rest,
            },
            None => Target::Missing,
        },
        resource_type => match found.resources.get(&(resource_type, second)) {
            Some(&node) => Target::Node(node),
            None => Target::Missing,
        },
    }
}
