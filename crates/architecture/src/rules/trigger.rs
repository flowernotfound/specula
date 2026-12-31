use super::{Connection, Graph, Search};
use crate::catalog::ModuleClass;
use crate::model::{Location, Rule};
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
            Some("aws_cloudwatch_event_rule") => started_by(graph, node, "event_bus_name"),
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
