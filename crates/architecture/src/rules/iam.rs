use std::collections::{BTreeSet, HashMap};

use super::Graph;
use crate::catalog::ModuleClass;
use crate::model::Rule;
use crate::policy::{Reader, Statement};
use crate::tree::NodeId;

const ROLE_KEYS: [&str; 15] = [
    "role",
    "role_arn",
    "task_role_arn",
    "tasks_iam_role_arn",
    "service_role",
    "service_role_arn",
    "iam_role",
    "iam_role_arn",
    "iam_roles",
    "instance_role_arn",
    "iam_instance_profile",
    "job_role_arn",
    "jobRoleArn",
    "lambda_role",
    "credentials",
];

/// Actions that take messages or records out of the resource.
const RECEIVE_ACTIONS: [&str; 3] = [
    "sqs:ReceiveMessage",
    "kinesis:GetRecords",
    "dynamodb:GetRecords",
];

/// Actions that a consumer needs besides the receiving ones.
const CONSUMER_ACTIONS: [&str; 12] = [
    "sqs:DeleteMessage",
    "sqs:GetQueueAttributes",
    "sqs:GetQueueUrl",
    "sqs:ChangeMessageVisibility",
    "kinesis:GetShardIterator",
    "kinesis:DescribeStream",
    "kinesis:DescribeStreamSummary",
    "kinesis:ListShards",
    "kinesis:ListStreams",
    "dynamodb:GetShardIterator",
    "dynamodb:DescribeStream",
    "dynamodb:ListStreams",
];

fn only_receives(actions: &[String]) -> bool {
    let receives = |action: &String| RECEIVE_ACTIONS.contains(&action.as_str());
    actions.iter().any(receives)
        && actions
            .iter()
            .all(|action| receives(action) || CONSUMER_ACTIONS.contains(&action.as_str()))
}

/// A permission to write logs names the function that logs, which is not a dependency.
fn only_logs(actions: &[String]) -> bool {
    !actions.is_empty() && actions.iter().all(|action| action.starts_with("logs:"))
}

pub(super) fn find(graph: &mut Graph) {
    let policies = policies(graph);
    for component in graph.components.clone() {
        let mut roles = role_nodes(graph, component);
        if graph.module_class(component).is_some() {
            roles.insert(component);
        }
        for statement in roles.iter().filter_map(|role| policies.get(role)).flatten() {
            if only_logs(&statement.actions) {
                continue;
            }
            for (resource, location) in &statement.resources {
                if only_receives(&statement.actions) {
                    graph.connect(*resource, component, Rule::IamPolicy, location);
                } else {
                    graph.connect(component, *resource, Rule::IamPolicy, location);
                }
            }
        }
    }
}

/// The roles, and the modules that make roles, that a component uses.
fn role_nodes(graph: &Graph, component: NodeId) -> BTreeSet<NodeId> {
    let terms = graph.attributes(&graph.bodies(component), |names| {
        names.iter().any(|name| ROLE_KEYS.contains(name))
    });
    let mut inner = Vec::new();
    for term in graph.attributes(&graph.bodies(component), |_| true) {
        super::search(&term, &ROLE_KEYS, &mut inner);
    }
    terms
        .iter()
        .chain(&inner)
        .flat_map(|term| graph.resolver.nodes(term))
        .flat_map(|node| resolve_role(graph, node))
        .collect()
}

fn resolve_role(graph: &Graph, node: NodeId) -> BTreeSet<NodeId> {
    match graph.resource_type(node) {
        Some("aws_iam_role") => BTreeSet::from([node]),
        Some("aws_iam_instance_profile") => graph
            .attributes(&[graph.body(node)], |names| names == ["role"])
            .iter()
            .flat_map(|term| graph.resolver.nodes(term))
            .filter(|&role| graph.resource_type(role) != Some("aws_iam_instance_profile"))
            .flat_map(|role| resolve_role(graph, role))
            .collect(),
        Some(_) => BTreeSet::new(),
        None => BTreeSet::from([node]),
    }
}

/// The statements of the policies attached to each role or module.
fn policies(graph: &Graph) -> HashMap<NodeId, Vec<Statement>> {
    let mut found: HashMap<NodeId, Vec<Statement>> = HashMap::new();
    for node in 0..graph.tree.nodes.len() {
        let body = [graph.body(node)];
        let attributes = |key: &str| graph.attributes(&body, |names| names == [key]);
        let roles = |key: &str| -> BTreeSet<NodeId> {
            attributes(key)
                .iter()
                .flat_map(|term| graph.resolver.nodes(term))
                .flat_map(|role| resolve_role(graph, role))
                .collect()
        };
        let (holders, documents) = match graph.resource_type(node) {
            Some("aws_iam_role_policy") => (roles("role"), attributes("policy")),
            Some("aws_iam_role_policy_attachment") => (roles("role"), attributes("policy_arn")),
            Some("aws_iam_policy_attachment") => (roles("roles"), attributes("policy_arn")),
            Some("aws_iam_role") => {
                let mut documents = attributes("managed_policy_arns");
                documents
                    .extend(graph.attributes(&body, |names| names == ["inline_policy", "policy"]));
                (BTreeSet::from([node]), documents)
            }
            Some(_) => continue,
            None => {
                if !matches!(graph.module_class(node), Some(ModuleClass::Component(..))) {
                    continue;
                }
                let mut reader = Reader::new(graph.tree, &graph.resolver);
                module_policies(graph, node, &mut reader);
                found.entry(node).or_default().extend(reader.finish());
                continue;
            }
        };
        for holder in holders {
            let mut reader = Reader::new(graph.tree, &graph.resolver);
            for document in &documents {
                reader.policy(document);
            }
            found.entry(holder).or_default().extend(reader.finish());
        }
    }
    found
}

fn module_policies<'a>(graph: &Graph<'_, 'a>, node: NodeId, reader: &mut Reader<'_, '_, 'a>) {
    let body = [graph.body(node)];
    for term in graph.values(
        &body,
        &[
            "policy_statements",
            "tasks_iam_role_statements",
            "task_iam_role_statements",
        ],
    ) {
        reader.objects(&term);
    }
    for term in graph.values(
        &body,
        &[
            "policy",
            "policies",
            "policy_json",
            "policy_jsons",
            "tasks_iam_role_policies",
        ],
    ) {
        reader.policy(&term);
    }
}
