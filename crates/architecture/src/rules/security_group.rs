use std::collections::{BTreeSet, HashMap};

use super::{Graph, Search, routing};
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
    let mut members: HashMap<NodeId, BTreeSet<NodeId>> = HashMap::new();
    for &component in &graph.components {
        let terms = graph.attributes(&graph.bodies(component), |names| {
            names.iter().any(|name| name.contains("security_group")) && !is_rule(names)
        });
        for group in terms.iter().flat_map(|term| graph.resolver.nodes(term)) {
            members.entry(group).or_default().insert(component);
        }
        if graph.module_class(component).is_some()
            || graph.resource_type(component) == Some("aws_eks_cluster")
        {
            members.entry(component).or_default().insert(component);
        }
    }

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
                if !accepts_connections(graph, receiver) {
                    continue;
                }
                graph.connect(sender, receiver, Rule::SecurityGroup, &permission.location);
            }
        }
    }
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

/// A schedule or a workflow passes its security groups to the tasks that it starts.
fn accepts_connections(graph: &Graph, component: NodeId) -> bool {
    !matches!(
        graph.component_class(component),
        Some((Kind::Event | Kind::Workflow, _))
    )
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
