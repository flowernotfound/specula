//! Guesses the database that an environment variable or a secret connects to, from its name and
//! the SSM parameter that it reads.

use std::collections::BTreeSet;

use hcl_edit::Span;
use hcl_edit::structure::Body;

use super::{Graph, NodeBody};
use crate::eval::WrittenEvaluator;
use crate::model::{Kind, Rule};
use crate::names;
use crate::resolve::{Term, object_key};
use crate::tree::NodeId;

const DATABASE_WORDS: [&str; 13] = [
    "DATABASE",
    "DB",
    "RDS",
    "AURORA",
    "POSTGRES",
    "POSTGRESQL",
    "PGHOST",
    "MYSQL",
    "MARIADB",
    "DOCDB",
    "MONGO",
    "MONGODB",
    "JDBC",
];

const VALUE_KEYS: [&str; 3] = ["value", "valueFrom", "value_from"];
/// The arguments whose object maps each environment variable to its value.
const VARIABLE_MAPS: [&str; 4] = [
    "variables",
    "environment_variables",
    "runtime_environment_variables",
    "runtime_environment_secrets",
];
const VARIABLE_BLOCKS: [&str; 2] = ["environment", "secret"];

struct Variable<'a> {
    name: String,
    value: Term<'a>,
}

pub(super) fn find(graph: &mut Graph) {
    let has_parameter =
        (0..graph.tree.nodes.len()).any(|node| graph.resource_type(node) == Some(names::PARAMETER));
    if !has_parameter {
        return;
    }
    let written = graph.resolver.evaluator.written();
    for component in graph.components.clone() {
        if !matches!(
            graph.component_class(component),
            Some((Kind::Container | Kind::Function, _))
        ) {
            continue;
        }
        let mut found = Vec::new();
        let mut referred_to = Vec::new();
        for variable in variables(graph, component) {
            let value = &variable.value;
            let location = value.file.location(value.expression.span());
            let mut parameters = graph.resolver.parameters(value);
            for (parameter, element) in graph.resolver.parameters_of_path(value) {
                let evaluator = &graph.resolver.evaluator;
                for referred in evaluator.parameter_references(parameter, element) {
                    referred_to.push((referred, location.clone()));
                }
                parameters.insert((parameter, element));
            }
            for (parameter, element) in parameters {
                if let Some(database) = guess(graph, &written, &variable.name, parameter, element) {
                    found.push((database, location.clone()));
                }
            }
        }
        for (database, location) in found {
            graph.connect(component, database, Rule::ParameterName, &location);
        }
        for (referred, location) in referred_to {
            graph.connect(component, referred, Rule::Reference, &location);
        }
    }
}

fn guess(
    graph: &Graph,
    written: &WrittenEvaluator,
    name: &str,
    parameter: NodeId,
    element: Option<usize>,
) -> Option<NodeId> {
    let evaluator = &graph.resolver.evaluator;
    let names_database = std::iter::once(name.to_string())
        .chain(evaluator.known_parameter_paths(parameter, element))
        .any(|name| is_database_name(&name));
    if !names_database || !written.is_written_value(parameter, element) {
        return None;
    }
    let root = |node: NodeId| graph.tree.instances[graph.tree.nodes[node].instance].root;
    let databases: BTreeSet<NodeId> = graph
        .components
        .iter()
        .copied()
        .filter(|&node| {
            root(node) == root(parameter)
                && matches!(
                    graph.component_class(node),
                    Some((Kind::Database, service)) if service != "Amazon DynamoDB"
                )
        })
        .collect();
    match databases.len() {
        1 => databases.first().copied(),
        _ => None,
    }
}

fn is_database_name(name: &str) -> bool {
    name.split(['_', '/', '-', '.', ' '])
        .any(|word| DATABASE_WORDS.contains(&word.to_ascii_uppercase().as_str()))
}

fn variables<'a>(graph: &Graph<'_, 'a>, component: NodeId) -> Vec<Variable<'a>> {
    let mut found = Vec::new();
    let bodies = graph.bodies(component);
    for NodeBody {
        scope, body, file, ..
    } in &bodies
    {
        blocks(body, &mut |attribute, name| {
            found.push(Variable {
                name: name.to_string(),
                value: Term {
                    scope: scope.clone(),
                    expression: attribute,
                    file,
                    path: Vec::new(),
                },
            });
        });
    }
    let string = |term: &Term<'a>| -> String {
        graph
            .resolver
            .evaluator
            .strings(&term.scope, term.expression)
            .iter()
            .flat_map(|text| text.pattern.known_text())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut maps = graph.attributes(&bodies, |names| {
        names
            .last()
            .is_some_and(|name| VARIABLE_MAPS.contains(name))
    });
    for term in graph.attributes(&bodies, |names| {
        !names.iter().any(|name| VARIABLE_MAPS.contains(name))
    }) {
        graph.resolver.objects(&term, |holder, object| {
            let value = |wanted: &[&str]| {
                object
                    .iter()
                    .find(|(key, _)| object_key(key).is_some_and(|key| wanted.contains(&key)))
                    .map(|(_, value)| holder.child(value.expr()))
            };
            if let (Some(name), Some(value)) = (value(&["name"]), value(&VALUE_KEYS)) {
                found.push(Variable {
                    name: string(&name),
                    value,
                });
                return false;
            }
            maps.extend(value(&VARIABLE_MAPS));
            true
        });
    }
    for term in maps {
        graph.resolver.objects(&term, |holder, object| {
            for (key, value) in object.iter() {
                if let Some(name) = object_key(key) {
                    found.push(Variable {
                        name: name.to_string(),
                        value: holder.child(value.expr()),
                    });
                }
            }
            false
        });
    }
    found
}

/// Calls `visit` with the value and the name of each `environment` and `secret` block.
fn blocks<'a>(body: &'a Body, visit: &mut impl FnMut(&'a hcl_edit::expr::Expression, &str)) {
    for block in body.blocks() {
        if VARIABLE_BLOCKS.contains(&block.ident.value().as_str())
            && let Some(name) = block.body.get_attribute("name")
            && let Some(value) = VALUE_KEYS
                .iter()
                .find_map(|key| block.body.get_attribute(key))
        {
            visit(&value.value, name.value.as_str().unwrap_or_default());
        }
        blocks(&block.body, visit);
    }
}
