use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use super::{Graph, Search};
use crate::catalog::ModuleClass;
use crate::cloudformation::CONNECTOR_TYPE;
use crate::model::Rule;
use crate::policy::{Action, AllowStatement, Reader};
use crate::resolve::Term;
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

const MESSAGE_RECEIVE_ACTIONS: [&str; 3] = [
    "sqs:ReceiveMessage",
    "kinesis:GetRecords",
    "dynamodb:GetRecords",
];

const ACTIONS_THAT_KEEP_RECEIVE_ONLY: [&str; 12] = [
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

fn only_receives(actions: &[Action]) -> bool {
    let is_one_of = |action: &Action, names: &[&str]| match action {
        Action::Named(action) => names.iter().any(|name| action.eq_ignore_ascii_case(name)),
        Action::Unreadable => false,
    };
    let receives = |action: &Action| is_one_of(action, &MESSAGE_RECEIVE_ACTIONS);
    actions.iter().any(receives)
        && actions
            .iter()
            .all(|action| receives(action) || is_one_of(action, &ACTIONS_THAT_KEEP_RECEIVE_ONLY))
}

fn only_writes_logs(actions: &[Action]) -> bool {
    !actions.is_empty()
        && actions.iter().all(|action| match action {
            Action::Named(action) => action.to_ascii_lowercase().starts_with("logs:"),
            Action::Unreadable => false,
        })
}

/// A connector of SAM gives its source a permission on its destination.
fn find_connectors(graph: &mut Graph) {
    for node in 0..graph.tree.nodes.len() {
        if graph.resource_type(node) != Some(CONNECTOR_TYPE) {
            continue;
        }
        let end = |key: &str| {
            graph
                .attributes(&[graph.body(node)], |names| names == [key])
                .iter()
                .flat_map(|term| graph.resolver.references(term))
                .collect::<Vec<_>>()
        };
        let (sources, destinations) = (end("source"), end("destination"));
        for &(source, _) in &sources {
            for (destination, location) in &destinations {
                graph.connect(source, *destination, Rule::IamPolicy, location);
            }
        }
    }
}

pub(super) fn find(graph: &mut Graph) {
    find_connectors(graph);
    let sources = policy_sources(graph);
    let mut read: HashMap<NodeId, Rc<Policies>> = HashMap::new();
    let with_targets = graph.event_components_with_targets();
    for component in graph.components.clone() {
        if with_targets.contains(&component) {
            continue;
        }
        let mut roles = role_nodes(graph, component);
        if graph.module_class(component).is_some() {
            roles.insert(component);
        }
        graph.refer_from(component);
        for role in roles {
            let referrer = &graph.resolver.evaluator.referrer;
            let policies = match read.get(&role) {
                Some(found) if !referrer.is_any_of(&found.deciding) => found.clone(),
                _ => {
                    let sources = sources.get(&role).map(Vec::as_slice);
                    let found = Rc::new(read_policies(graph, sources.unwrap_or_default()));
                    if !referrer.is_any_of(&found.deciding) {
                        read.insert(role, found.clone());
                    }
                    found
                }
            };
            for statement in &policies.statements {
                if only_writes_logs(&statement.actions) {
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
}

fn role_nodes(graph: &Graph, component: NodeId) -> BTreeSet<NodeId> {
    let terms = graph.attributes(&graph.bodies(component), |names| {
        names.iter().any(|name| ROLE_KEYS.contains(name))
    });
    let mut inner = Vec::new();
    let mut search = Search::new(&ROLE_KEYS, None);
    for term in graph.attributes(&graph.bodies(component), |_| true) {
        search.visit(&term, &mut inner);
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

enum Source<'a> {
    Documents(Vec<Term<'a>>),
    Module(NodeId),
}

struct Policies {
    statements: Vec<AllowStatement>,
    deciding: BTreeSet<NodeId>,
}

fn policy_sources<'a>(graph: &Graph<'_, 'a>) -> HashMap<NodeId, Vec<Source<'a>>> {
    let mut found: HashMap<NodeId, Vec<Source<'a>>> = HashMap::new();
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
                if matches!(graph.module_class(node), Some(ModuleClass::Component(..))) {
                    found.entry(node).or_default().push(Source::Module(node));
                }
                continue;
            }
        };
        for holder in holders {
            found
                .entry(holder)
                .or_default()
                .push(Source::Documents(documents.clone()));
        }
    }
    found
}

fn read_policies<'a>(graph: &Graph<'_, 'a>, sources: &[Source<'a>]) -> Policies {
    let referrer = &graph.resolver.evaluator.referrer;
    referrer.take_deciding();
    let mut statements = Vec::new();
    for source in sources {
        let mut reader = Reader::new(graph.tree, &graph.resolver);
        match source {
            Source::Documents(documents) => {
                for document in documents {
                    reader.policy(document);
                }
            }
            Source::Module(node) => module_policies(graph, *node, &mut reader),
        }
        statements.extend(reader.finish());
    }
    Policies {
        statements,
        deciding: referrer.take_deciding(),
    }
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
