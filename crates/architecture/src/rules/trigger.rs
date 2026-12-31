use super::Graph;
use crate::catalog::ModuleClass;
use crate::model::{Location, Rule};
use crate::tree::NodeId;

/// Resources and modules that connect a source, named by the first keys, to what it starts.
const CONNECTORS: [(&str, &[&str], &[&str]); 8] = [
    (
        "aws_lambda_event_source_mapping",
        &["event_source_arn"],
        &["function_name"],
    ),
    ("aws_sns_topic_subscription", &["topic_arn"], &["endpoint"]),
    (
        "aws_s3_bucket_notification",
        &["bucket"],
        &["lambda_function_arn", "queue_arn", "topic_arn"],
    ),
    (
        "aws_cloudwatch_event_target",
        &["rule"],
        &["arn", "task_definition_arn"],
    ),
    ("aws_lambda_permission", &["source_arn"], &["function_name"]),
    (
        "aws_lambda_function_event_invoke_config",
        &["function_name"],
        &["destination"],
    ),
    (
        "aws_ses_identity_notification_topic",
        &["identity"],
        &["topic_arn"],
    ),
    (
        "aws_sqs_queue_redrive_policy",
        &["queue_url"],
        &["redrive_policy"],
    ),
];

pub(super) fn find(graph: &mut Graph) {
    for node in 0..graph.tree.nodes.len() {
        let body = [graph.body(node)];
        match graph.resource_type(node) {
            Some("aws_pipes_pipe") => started_by(graph, node, "source"),
            Some("aws_cloudwatch_event_rule") => started_by(graph, node, "event_bus_name"),
            Some(resource_type) => {
                let connector = CONNECTORS
                    .iter()
                    .find(|(connector, _, _)| *connector == resource_type);
                if let Some((_, from, to)) = connector {
                    join(graph, node, from, to);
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
                            super::search(term, &["event_source_arn", "source_arn"], &mut inner);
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
