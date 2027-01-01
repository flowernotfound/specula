use std::collections::{BTreeSet, HashMap};

use super::{Graph, NodeBody, Search, routing};
use crate::catalog::ModuleClass;
use crate::model::{Kind, Location, Rule};
use crate::tree::NodeId;

const SOURCE_KEYS: [&str; 5] = [
    "referenced_security_group_id",
    "source_security_group_id",
    "security_groups",
    "allowed_security_groups",
    "allowed_security_group_ids",
];

struct IngressPermission {
    receiver: NodeId,
    sender: NodeId,
    location: Location,
}

pub(super) fn find(graph: &mut Graph) {
    let members = members(graph);
    let routed = routed_targets(graph);
    for permission in permissions(graph) {
        if permission.sender == permission.receiver {
            continue;
        }
        let (Some(senders), Some(receivers)) = (
            members.get(&permission.sender),
            members.get(&permission.receiver),
        ) else {
            continue;
        };
        for &sender in senders {
            let targets = routed
                .get(&sender)
                .filter(|_| routing::is_balancer(graph, sender));
            for &receiver in receivers {
                // A load balancer sends only to the targets that are registered with it.
                if targets.is_some_and(|targets| !targets.contains(&receiver)) {
                    continue;
                }
                graph.connect(sender, receiver, Rule::SecurityGroup, &permission.location);
            }
        }
    }
}

fn members(graph: &Graph) -> HashMap<NodeId, BTreeSet<NodeId>> {
    let mut members: HashMap<NodeId, BTreeSet<NodeId>> = HashMap::new();
    for &component in &graph.components {
        let holders = if starts_what_it_configures(graph, component) {
            containers(
                graph,
                graph
                    .edges
                    .keys()
                    .filter_map(|&(from, to)| (from == component).then_some(to)),
            )
        } else {
            BTreeSet::from([component])
        };
        let bodies = graph.bodies(component);
        for group in groups(graph, &bodies, |names| !is_pipe_source(names)) {
            members.entry(group).or_default().extend(&holders);
        }
        for group in groups(graph, &bodies, is_pipe_source) {
            members.entry(group).or_default().insert(component);
        }
        if graph.module_class(component).is_some()
            || graph.resource_type(component) == Some("aws_eks_cluster")
        {
            members.entry(component).or_default().extend(&holders);
        }
    }
    for node in 0..graph.tree.nodes.len() {
        if graph.resource_type(node) != Some("aws_cloudwatch_event_target") {
            continue;
        }
        let body = [graph.body(node)];
        let started = graph
            .values(&body, &["arn", "task_definition_arn"])
            .iter()
            .flat_map(|term| graph.resolver.references(term))
            .flat_map(|(target, _)| graph.owners(target))
            .collect::<Vec<_>>();
        let holders = containers(graph, started);
        for group in groups(graph, &body, |_| true) {
            members.entry(group).or_default().extend(&holders);
        }
    }
    members
}

fn groups(
    graph: &Graph,
    bodies: &[NodeBody<'_>],
    wanted: impl Fn(&[&str]) -> bool,
) -> BTreeSet<NodeId> {
    graph
        .attributes(bodies, |names| {
            names.iter().any(|name| name.contains("security_group"))
                && !is_rule(names)
                && wanted(names)
        })
        .iter()
        .flat_map(|term| graph.resolver.nodes(term))
        .collect()
}

fn is_pipe_source(names: &[&str]) -> bool {
    names.first() == Some(&"source_parameters")
}

fn starts_what_it_configures(graph: &Graph, component: NodeId) -> bool {
    matches!(
        graph.component_class(component),
        Some((Kind::Event | Kind::Workflow, _))
    )
}

fn containers(graph: &Graph, nodes: impl IntoIterator<Item = NodeId>) -> BTreeSet<NodeId> {
    nodes
        .into_iter()
        .filter(|&node| matches!(graph.component_class(node), Some((Kind::Container, _))))
        .collect()
}

/// The targets of each node that has a `Routing` dependency.
fn routed_targets(graph: &Graph) -> HashMap<NodeId, BTreeSet<NodeId>> {
    let mut targets: HashMap<NodeId, BTreeSet<NodeId>> = HashMap::new();
    for (&(from, to), evidence) in &graph.edges {
        if evidence.iter().any(|found| found.rule == Rule::Routing) {
            targets.entry(from).or_default().insert(to);
        }
    }
    targets
}

fn is_rule(names: &[&str]) -> bool {
    names.iter().any(|name| {
        name.contains("ingress")
            || name.contains("egress")
            || name.contains("allowed")
            || name.contains("security_group_rules")
    })
}

fn permissions(graph: &Graph) -> Vec<IngressPermission> {
    let mut found = Vec::new();
    for node in 0..graph.tree.nodes.len() {
        let body = [graph.body(node)];
        let receivers = |key: &str| -> Vec<NodeId> {
            graph
                .attributes(&body, |names| names == [key])
                .iter()
                .flat_map(|term| graph.resolver.nodes(term))
                .collect()
        };
        let (receivers, senders) = match graph.resource_type(node) {
            Some("aws_security_group") => (
                vec![node],
                graph.attributes(&body, |names| names == ["ingress", "security_groups"]),
            ),
            Some("aws_security_group_rule") => {
                let is_ingress = body[0]
                    .body
                    .get_attribute("type")
                    .and_then(|attribute| attribute.value.as_str())
                    == Some("ingress");
                if !is_ingress {
                    continue;
                }
                (
                    receivers("security_group_id"),
                    graph.attributes(&body, |names| names == ["source_security_group_id"]),
                )
            }
            Some("aws_vpc_security_group_ingress_rule") => (
                receivers("security_group_id"),
                graph.attributes(&body, |names| names == ["referenced_security_group_id"]),
            ),
            Some(_) => continue,
            None => {
                if !matches!(
                    graph.module_class(node),
                    Some(ModuleClass::Component(..) | ModuleClass::SecurityGroup)
                ) {
                    continue;
                }
                let rules = graph.attributes(&body, |names| {
                    is_rule(names) && !names.iter().any(|name| name.contains("egress"))
                });
                let mut senders = Vec::new();
                let mut search = Search::new(&SOURCE_KEYS, Some(&graph.resolver));
                for rule in rules {
                    search.visit(&rule, &mut senders);
                }
                senders.extend(graph.values(&body, &SOURCE_KEYS[3..]));
                (vec![node], senders)
            }
        };
        for term in &senders {
            for (sender, location) in graph.resolver.references(term) {
                for &receiver in &receivers {
                    found.push(IngressPermission {
                        receiver,
                        sender,
                        location: location.clone(),
                    });
                }
            }
        }
    }
    found
}
