use std::collections::{BTreeSet, HashMap};

use super::{Connection, Graph, Search};
use crate::model::{Kind, Location, Rule};
use crate::tree::NodeId;

const INTEGRATIONS: [Connection; 4] = [
    Connection {
        resource_type: "aws_api_gateway_integration",
        source_keys: &["rest_api_id"],
        target_keys: &["uri", "request_templates", "request_parameters"],
    },
    Connection {
        resource_type: "aws_apigatewayv2_integration",
        source_keys: &["api_id"],
        target_keys: &["integration_uri", "request_templates", "request_parameters"],
    },
    Connection {
        resource_type: "aws_appsync_datasource",
        source_keys: &["api_id"],
        target_keys: &["function_arn", "table_name", "event_bus_arn", "endpoint"],
    },
    Connection {
        resource_type: "aws_db_proxy_target",
        source_keys: &["db_proxy_name"],
        target_keys: &["db_instance_identifier", "db_cluster_identifier"],
    },
];

const TARGET_GROUP_KEYS: [&str; 5] = [
    "target_group_arn",
    "target_group_arns",
    "lb_target_group_arn",
    "load_balancers",
    "alternate_target_group_arn",
];

type Balancers = HashMap<NodeId, BTreeSet<NodeId>>;

pub(super) fn find(graph: &mut Graph) {
    let balancers = target_groups(graph);
    for node in 0..graph.tree.nodes.len() {
        let Some(resource_type) = graph.resource_type(node) else {
            continue;
        };
        if let Some(integration) = INTEGRATIONS
            .iter()
            .find(|integration| integration.resource_type == resource_type)
        {
            let sources = references(graph, node, integration.source_keys);
            let targets = references(graph, node, integration.target_keys);
            for &(source, _) in &sources {
                for (target, location) in &targets {
                    graph.connect(source, *target, Rule::Routing, location);
                }
            }
        }
        let attached = match resource_type {
            "aws_lb_target_group_attachment" | "aws_alb_target_group_attachment" => "target_id",
            "aws_autoscaling_attachment" => "autoscaling_group_name",
            _ => continue,
        };
        let members = references(graph, node, &[attached]);
        for (group, _) in references(graph, node, &TARGET_GROUP_KEYS) {
            for &balancer in receivers(graph, &balancers, group).iter() {
                for (member, location) in &members {
                    graph.connect(balancer, *member, Rule::Routing, location);
                }
            }
        }
    }
    for component in graph.components.clone() {
        let found: Vec<(NodeId, Location)> = graph
            .values(&graph.bodies(component), &TARGET_GROUP_KEYS)
            .iter()
            .flat_map(|term| graph.resolver.references(term))
            .collect();
        for (group, location) in found {
            for balancer in receivers(graph, &balancers, group) {
                graph.connect(balancer, component, Rule::Routing, &location);
            }
        }
    }
}

fn references(graph: &Graph, node: NodeId, keys: &[&str]) -> Vec<(NodeId, Location)> {
    graph
        .values(&[graph.body(node)], keys)
        .iter()
        .flat_map(|term| graph.resolver.references(term))
        .collect()
}

fn is_target_group(graph: &Graph, node: NodeId) -> bool {
    matches!(
        graph.resource_type(node),
        Some("aws_lb_target_group" | "aws_alb_target_group")
    )
}

pub(super) fn is_balancer(graph: &Graph, node: NodeId) -> bool {
    matches!(graph.component_class(node), Some((Kind::LoadBalancer, _)))
}

fn target_groups(graph: &Graph) -> Balancers {
    let mut found = Balancers::new();
    for node in 0..graph.tree.nodes.len() {
        let forwards = matches!(
            graph.resource_type(node),
            Some(
                "aws_lb_listener"
                    | "aws_alb_listener"
                    | "aws_lb_listener_rule"
                    | "aws_alb_listener_rule"
            )
        );
        if !forwards && !is_balancer(graph, node) {
            continue;
        }
        let owners = graph.owners(node);
        let resolver = graph.module_class(node).map(|_| &graph.resolver);
        for term in graph.attributes(&[graph.body(node)], |_| true) {
            let mut inner = Vec::new();
            Search::new(&["target_group_arn"], resolver).visit(&term, &mut inner);
            inner.push(term);
            for group in inner.iter().flat_map(|term| graph.resolver.nodes(term)) {
                if is_target_group(graph, group) {
                    found.entry(group).or_default().extend(&owners);
                }
            }
        }
    }
    found
}

fn receivers(graph: &Graph, balancers: &Balancers, node: NodeId) -> BTreeSet<NodeId> {
    if is_balancer(graph, node) {
        BTreeSet::from([node])
    } else {
        balancers.get(&node).cloned().unwrap_or_default()
    }
}
