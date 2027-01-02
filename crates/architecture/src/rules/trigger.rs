use std::collections::BTreeSet;

use hcl_edit::Span;
use hcl_edit::expr::Expression;

use super::{Connection, Graph, Search};
use crate::catalog::ModuleClass;
use crate::model::{Kind, Location, Rule};
use crate::pattern::Pattern;
use crate::resolve::{self, Segment, Term, object_key};
use crate::tree::NodeId;

const CONNECTORS: [Connection; 8] = [
    Connection {
        resource_type: "aws_lambda_event_source_mapping",
        source_keys: &["event_source_arn"],
        target_keys: &["function_name"],
    },
    Connection {
        resource_type: "aws_sns_topic_subscription",
        source_keys: &["topic_arn"],
        target_keys: &["endpoint"],
    },
    Connection {
        resource_type: "aws_s3_bucket_notification",
        source_keys: &["bucket"],
        target_keys: &["lambda_function_arn", "queue_arn", "topic_arn"],
    },
    Connection {
        resource_type: "aws_cloudwatch_event_target",
        source_keys: &["rule"],
        target_keys: &["arn", "task_definition_arn"],
    },
    Connection {
        resource_type: "aws_lambda_permission",
        source_keys: &["source_arn"],
        target_keys: &["function_name"],
    },
    Connection {
        resource_type: "aws_lambda_function_event_invoke_config",
        source_keys: &["function_name"],
        target_keys: &["destination"],
    },
    Connection {
        resource_type: "aws_ses_identity_notification_topic",
        source_keys: &["identity"],
        target_keys: &["topic_arn"],
    },
    Connection {
        resource_type: "aws_sqs_queue_redrive_policy",
        source_keys: &["queue_url"],
        target_keys: &["redrive_policy"],
    },
];

pub(super) fn find(graph: &mut Graph) {
    for node in 0..graph.tree.nodes.len() {
        let body = [graph.body(node)];
        match graph.resource_type(node) {
            Some("aws_pipes_pipe") => started_by(graph, node, "source"),
            Some("aws_cloudwatch_event_rule") => {
                started_by(graph, node, "event_bus_name");
                started_by_buckets(graph, node);
            }
            Some(resource_type) => {
                let connector = CONNECTORS
                    .iter()
                    .find(|connector| connector.resource_type == resource_type);
                if let Some(connector) = connector {
                    join(graph, node, connector.source_keys, connector.target_keys);
                }
            }
            None => match graph.module_class(node) {
                Some(ModuleClass::Notification) => join(
                    graph,
                    node,
                    &["bucket"],
                    &["function_arn", "queue_arn", "topic_arn"],
                ),
                Some(ModuleClass::Component(..)) => {
                    let mut sources = graph.values(&body, &["event_source_mapping"]);
                    sources.extend(graph.values(&body, &["allowed_triggers"]));
                    let found: Vec<(NodeId, Location)> = sources
                        .iter()
                        .flat_map(|term| {
                            let mut inner = Vec::new();
                            let keys = ["event_source_arn", "source_arn"];
                            Search::new(&keys, Some(&graph.resolver)).visit(term, &mut inner);
                            inner
                        })
                        .flat_map(|term| graph.resolver.references(&term))
                        .collect();
                    for (source, location) in found {
                        graph.connect(source, node, Rule::Trigger, &location);
                    }
                }
                _ => {}
            },
        }
    }
}

fn started_by(graph: &mut Graph, node: NodeId, key: &str) {
    let body = [graph.body(node)];
    for term in graph.attributes(&body, |names| names == [key]) {
        for (source, location) in graph.resolver.references(&term) {
            graph.connect(source, node, Rule::Trigger, &location);
        }
    }
}

fn join(graph: &mut Graph, node: NodeId, from: &[&str], to: &[&str]) {
    let body = [graph.body(node)];
    let references = |keys| -> Vec<(NodeId, Location)> {
        graph
            .values(&body, keys)
            .iter()
            .flat_map(|term| graph.resolver.references(term))
            .collect()
    };
    let (sources, targets) = (references(from), references(to));
    for &(source, _) in &sources {
        for (target, location) in &targets {
            graph.connect(source, *target, Rule::Trigger, location);
        }
    }
}

const S3_EVENT_SOURCE: &str = "aws.s3";
const BUCKET: &str = "aws_s3_bucket";

/// A rule for the events of `aws.s3` is started by the buckets that `detail.bucket.name` of its
/// pattern names.
fn started_by_buckets(graph: &mut Graph, node: NodeId) {
    let body = [graph.body(node)];
    let mut found = Vec::new();
    for pattern in graph.attributes(&body, |names| names == ["event_pattern"]) {
        bucket_names(graph, &pattern, &mut found);
    }
    let started_by: BTreeSet<NodeId> = found
        .iter()
        .flat_map(|&(bucket, _)| graph.owners(bucket))
        .collect();
    graph.refer_from(node);
    let referred: Vec<(NodeId, Location)> = graph
        .attributes(&body, |names| names == ["event_pattern"])
        .iter()
        .flat_map(|term| graph.resolver.references(term))
        .collect();
    graph.resolver.evaluator.referrer.clear();
    for (target, location) in referred {
        if graph.owners(target).is_disjoint(&started_by) {
            graph.connect(node, target, Rule::Reference, &location);
        }
    }
    for (bucket, location) in found {
        graph.connect(bucket, node, Rule::Trigger, &location);
    }
}

/// Adds the buckets that the pattern names, written as an object or as JSON text.
fn bucket_names<'a>(
    graph: &Graph<'_, 'a>,
    pattern: &Term<'a>,
    found: &mut Vec<(NodeId, Location)>,
) {
    let evaluator = &graph.resolver.evaluator;
    let instance = pattern.scope.instance;
    let is_bucket = |node: NodeId| {
        graph.resource_type(node) == Some(BUCKET)
            || matches!(
                graph.component_class(node),
                Some((Kind::Storage, "Amazon S3"))
            )
    };
    let named = |name: &Pattern| evaluator.find(BUCKET, name, instance).nodes;
    let json = match pattern.expression {
        Expression::String(text) => Some((text.value().to_string(), Vec::new())),
        Expression::StringTemplate(template) => {
            resolve::json_template(template, |expression| pattern.child(expression))
        }
        Expression::HeredocTemplate(heredoc) => {
            resolve::json_template(&heredoc.template, |expression| pattern.child(expression))
        }
        _ => None,
    };
    if let Some((text, interpolations)) = json {
        let location = pattern.file.location(pattern.expression.span());
        let Ok(value) = serde_json::from_str::<serde_json::Value>(text.trim()) else {
            return;
        };
        let is_of_s3 = value["source"]
            .as_array()
            .is_some_and(|sources| sources.iter().any(|source| source == S3_EVENT_SOURCE));
        if !is_of_s3 {
            return;
        }
        let names = value["detail"]["bucket"]["name"].as_array();
        for name in names.into_iter().flatten().filter_map(|name| name.as_str()) {
            let interpolation = name
                .strip_prefix(resolve::INTERPOLATION_PREFIX)
                .and_then(|rest| rest.strip_suffix('_'))
                .and_then(|index| interpolations.get(index.parse::<usize>().ok()?));
            let buckets: Vec<NodeId> = match interpolation {
                Some(term) => graph
                    .resolver
                    .nodes(term)
                    .into_iter()
                    .chain(
                        evaluator
                            .strings(&term.scope, term.expression)
                            .iter()
                            .flat_map(|text| named(&text.pattern)),
                    )
                    .collect(),
                None => named(&Pattern::literal(name)),
            };
            let buckets = buckets.into_iter().filter(|&node| is_bucket(node));
            found.extend(buckets.map(|bucket| (bucket, location.clone())));
        }
        return;
    }
    graph.resolver.objects(pattern, |holder, object| {
        let value = |wanted: &str| {
            object
                .iter()
                .find(|(key, _)| object_key(key) == Some(wanted))
                .map(|(_, value)| holder.child(value.expr()))
        };
        let (Some(source), Some(detail)) = (value("source"), value("detail")) else {
            return true;
        };
        let is_of_s3 = matches!(
            source.expression,
            Expression::Array(sources)
                if sources.iter().any(|source| source.as_str() == Some(S3_EVENT_SOURCE))
        );
        if !is_of_s3 {
            return false;
        }
        let mut names = detail;
        for key in ["bucket", "name"] {
            names.path.push(Segment::Attribute(key.to_string()));
        }
        for name in resolve::select(&names) {
            let elements = match name.expression {
                Expression::Array(array) => {
                    array.iter().map(|element| name.child(element)).collect()
                }
                _ => vec![name],
            };
            for element in elements {
                let location = element.file.location(element.expression.span());
                let referred = graph.resolver.nodes(&element);
                let by_name = evaluator
                    .strings(&element.scope, element.expression)
                    .iter()
                    .flat_map(|text| named(&text.pattern))
                    .collect::<Vec<_>>();
                let buckets = referred.into_iter().chain(by_name);
                let buckets = buckets.filter(|&node| is_bucket(node));
                found.extend(buckets.map(|bucket| (bucket, location.clone())));
            }
        }
        false
    });
}
