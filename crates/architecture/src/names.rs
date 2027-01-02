//! The names of the resources of one tree, and which of them a name, an ARN or an SSM parameter
//! path stands for.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use crate::catalog::ModuleClass;
use crate::eval::{Env, Evaluator, Value, WrittenEvaluator};
use crate::model::Kind;
use crate::pattern::{self, Fit, MAX_LENGTH, Pattern};
use crate::resolve::Scope;
use crate::tree::{NodeId, NodeSource};

const WORK_PER_FOUND_TARGET: usize = 4;
pub(crate) const PARAMETER: &str = "aws_ssm_parameter";
pub(crate) const TASK_DEFINITION: &str = "aws_ecs_task_definition";

struct NamedType {
    resource_type: &'static str,
    attribute: &'static str,
    id_is_name: bool,
    data_lookup: Option<(&'static str, &'static str)>,
}

const fn named(
    resource_type: &'static str,
    attribute: &'static str,
    data: Option<(&'static str, &'static str)>,
) -> NamedType {
    NamedType {
        resource_type,
        attribute,
        id_is_name: false,
        data_lookup: data,
    }
}

const fn identified(
    resource_type: &'static str,
    attribute: &'static str,
    data: Option<(&'static str, &'static str)>,
) -> NamedType {
    NamedType {
        resource_type,
        attribute,
        id_is_name: true,
        data_lookup: data,
    }
}

const NAMED_TYPES: [NamedType; 25] = [
    named("aws_sesv2_email_identity", "email_identity", None),
    named("aws_athena_workgroup", "name", None),
    named("aws_sqs_queue", "name", Some(("aws_sqs_queue", "name"))),
    named("aws_sns_topic", "name", Some(("aws_sns_topic", "name"))),
    identified("aws_s3_bucket", "bucket", Some(("aws_s3_bucket", "bucket"))),
    identified(
        "aws_dynamodb_table",
        "name",
        Some(("aws_dynamodb_table", "name")),
    ),
    identified(
        "aws_lambda_function",
        "function_name",
        Some(("aws_lambda_function", "function_name")),
    ),
    identified("aws_iam_role", "name", Some(("aws_iam_role", "name"))),
    named(TASK_DEFINITION, "family", None),
    named(
        "aws_ecs_service",
        "name",
        Some(("aws_ecs_service", "service_name")),
    ),
    named(
        "aws_sfn_state_machine",
        "name",
        Some(("aws_sfn_state_machine", "name")),
    ),
    named(
        "aws_kinesis_stream",
        "name",
        Some(("aws_kinesis_stream", "name")),
    ),
    named(
        "aws_kinesis_firehose_delivery_stream",
        "name",
        Some(("aws_kinesis_firehose_delivery_stream", "name")),
    ),
    named(
        "aws_cloudwatch_event_bus",
        "name",
        Some(("aws_cloudwatch_event_bus", "name")),
    ),
    named("aws_cloudwatch_event_rule", "name", None),
    named(
        "aws_api_gateway_rest_api",
        "name",
        Some(("aws_api_gateway_rest_api", "name")),
    ),
    named(
        "aws_db_instance",
        "identifier",
        Some(("aws_db_instance", "db_instance_identifier")),
    ),
    identified(
        "aws_rds_cluster",
        "cluster_identifier",
        Some(("aws_rds_cluster", "cluster_identifier")),
    ),
    named(
        "aws_elasticache_replication_group",
        "replication_group_id",
        Some(("aws_elasticache_replication_group", "replication_group_id")),
    ),
    named("aws_elasticache_cluster", "cluster_id", None),
    named("aws_opensearch_domain", "domain_name", None),
    named(
        "aws_cognito_user_pool",
        "name",
        Some(("aws_cognito_user_pools", "name")),
    ),
    named("aws_lb", "name", Some(("aws_lb", "name"))),
    named(
        "aws_lb_target_group",
        "name",
        Some(("aws_lb_target_group", "name")),
    ),
    identified(PARAMETER, "name", Some((PARAMETER, "name"))),
];

fn named_type(resource_type: &str) -> Option<&'static NamedType> {
    let resource_type = match resource_type {
        "aws_alb" => "aws_lb",
        "aws_alb_target_group" => "aws_lb_target_group",
        other => other,
    };
    NAMED_TYPES
        .iter()
        .find(|named| named.resource_type == resource_type)
}

fn looked_up(data_type: &str) -> Option<(&'static NamedType, &'static str)> {
    let data_type = match data_type {
        "aws_alb" => "aws_lb",
        "aws_alb_target_group" => "aws_lb_target_group",
        other => other,
    };
    NAMED_TYPES.iter().find_map(|named| {
        let (found, attribute) = named.data_lookup?;
        (found == data_type).then_some((named, attribute))
    })
}

pub(crate) fn name_attribute(resource_type: &str, attribute: &str) -> Option<&'static str> {
    let named = named_type(resource_type)?;
    (attribute == named.attribute || (named.id_is_name && attribute == "id"))
        .then_some(named.attribute)
}

pub(crate) fn query_attribute(data_type: &str) -> Option<&'static str> {
    looked_up(data_type).map(|(_, attribute)| attribute)
}

pub(crate) fn is_query(data_type: &str, attribute: &str) -> bool {
    looked_up(data_type).is_some_and(|(named, query)| {
        attribute == query || name_attribute(named.resource_type, attribute).is_some()
    })
}

fn module_name_argument(class: ModuleClass) -> Option<(&'static str, &'static str)> {
    let ModuleClass::Component(kind, service) = class else {
        return None;
    };
    Some(match (kind, service) {
        (Kind::Queue, _) => ("aws_sqs_queue", "name"),
        (Kind::Topic, _) => ("aws_sns_topic", "name"),
        (Kind::Storage, "Amazon S3") => ("aws_s3_bucket", "bucket"),
        (Kind::Function, _) => ("aws_lambda_function", "function_name"),
        (Kind::LoadBalancer, _) => ("aws_lb", "name"),
        (Kind::Workflow, _) => ("aws_sfn_state_machine", "name"),
        (Kind::Event, _) => ("aws_cloudwatch_event_bus", "bus_name"),
        (Kind::Database, "Amazon DynamoDB") => ("aws_dynamodb_table", "name"),
        (Kind::Database, "Amazon Aurora") => ("aws_rds_cluster", "name"),
        (Kind::Database, "Amazon RDS") => ("aws_db_instance", "identifier"),
        _ => return None,
    })
}

struct Name {
    pattern: Pattern,
    node: NodeId,
    parameter_element: Option<usize>,
}

#[derive(Default)]
struct Names {
    all: Vec<Name>,
    by_key: HashMap<String, Vec<usize>>,
    with_unknowns: Vec<usize>,
    by_node: HashMap<NodeId, Vec<usize>>,
}

type Target = (NodeId, Option<usize>);

struct Match {
    chosen: Vec<Target>,
    deciding: Vec<NodeId>,
}

type MatchKey = (&'static str, String, usize);

#[derive(Default)]
pub(crate) struct Index {
    names: HashMap<&'static str, Names>,
    matches: RefCell<HashMap<MatchKey, Rc<Match>>>,
}

#[derive(Default)]
pub(crate) struct Referrer {
    nodes: RefCell<Vec<NodeId>>,
    deciding: RefCell<BTreeSet<NodeId>>,
}

impl Referrer {
    pub(crate) fn set(&self, nodes: Vec<NodeId>) {
        self.nodes.replace(nodes);
    }

    pub(crate) fn clear(&self) {
        self.nodes.borrow_mut().clear();
    }

    pub(crate) fn without<T>(&self, look_up: impl FnOnce() -> T) -> T {
        let nodes = self.nodes.take();
        let found = look_up();
        self.nodes.replace(nodes);
        found
    }

    pub(crate) fn is_any_of(&self, nodes: &BTreeSet<NodeId>) -> bool {
        self.nodes.borrow().iter().any(|node| nodes.contains(node))
    }

    pub(crate) fn take_deciding(&self) -> BTreeSet<NodeId> {
        self.deciding.take()
    }

    pub(crate) fn add_deciding(&self, nodes: impl IntoIterator<Item = NodeId>) {
        self.deciding.borrow_mut().extend(nodes);
    }
}

impl Index {
    pub(crate) fn build(evaluator: &Evaluator<'_, '_>) -> Index {
        let mut index = Index::default();
        for node in 0..evaluator.tree.nodes.len() {
            match evaluator.tree.nodes[node].source {
                NodeSource::Resource(resource) => {
                    let Some(named) = named_type(resource.resource_type) else {
                        continue;
                    };
                    let body = &resource.declared.block.body;
                    let Some(attribute) = body.get_attribute(named.attribute) else {
                        continue;
                    };
                    let elements = evaluator.elements(node).pairs.len();
                    let elements: Vec<Option<usize>> = if elements == 0 {
                        vec![None]
                    } else {
                        (0..elements).map(Some).collect()
                    };
                    for element in elements {
                        let env = evaluator.inside(node, element);
                        let value = evaluator.eval(&attribute.value, &env);
                        let element = element.filter(|_| named.resource_type == PARAMETER);
                        index.add(evaluator, named.resource_type, &value, node, element);
                    }
                }
                NodeSource::External(call, class) => {
                    let Some((resource_type, argument)) = module_name_argument(class) else {
                        continue;
                    };
                    let Some(attribute) = call.declared.block.body.get_attribute(argument) else {
                        continue;
                    };
                    let instance = evaluator.tree.nodes[node].instance;
                    let env = Env::new(Scope::inside(instance, &call.declared.block.body));
                    let value = evaluator.eval(&attribute.value, &env);
                    index.add(evaluator, resource_type, &value, node, None);
                }
                NodeSource::Definition(definition) => {
                    for (resource_type, written) in [
                        (TASK_DEFINITION, &definition.templated_family),
                        ("aws_ecs_service", &definition.templated_service),
                    ] {
                        if let Some(written) = written {
                            index.insert(resource_type, Pattern::literal(written), node, None);
                        }
                    }
                }
            }
        }
        index
    }

    fn add(
        &mut self,
        evaluator: &Evaluator<'_, '_>,
        resource_type: &'static str,
        value: &Value,
        node: NodeId,
        element: Option<usize>,
    ) {
        for text in evaluator.texts(value) {
            self.insert(resource_type, text.pattern.clone(), node, element);
        }
    }

    fn insert(
        &mut self,
        resource_type: &'static str,
        pattern: Pattern,
        node: NodeId,
        element: Option<usize>,
    ) {
        let pattern = normalized(resource_type, pattern);
        if pattern.len() <= MAX_LENGTH && pattern.has_known_alphanumeric() {
            let names = self.names.entry(resource_type).or_default();
            let position = names.all.len();
            if pattern.can_equal() {
                names
                    .by_key
                    .entry(pattern.key())
                    .or_default()
                    .push(position);
            }
            if pattern.as_text().is_none() {
                names.with_unknowns.push(position);
            }
            names.by_node.entry(node).or_default().push(position);
            names.all.push(Name {
                pattern,
                node,
                parameter_element: element,
            });
        }
    }
}

// An ARN writes the parameter `/a/b` as `parameter/a/b`:
// https://servicereference.us-east-1.amazonaws.com/v1/ssm/ssm.json
fn normalized(resource_type: &str, pattern: Pattern) -> Pattern {
    match pattern.without_prefix("/") {
        Some(rest) if resource_type == PARAMETER => rest,
        _ => pattern,
    }
}

#[derive(Default)]
pub(crate) struct Found {
    pub(crate) nodes: Vec<NodeId>,
    pub(crate) parameters: Vec<(NodeId, Option<usize>)>,
}

impl Found {
    pub(crate) fn drop_nodes(&mut self, dropped: &BTreeSet<NodeId>) {
        self.nodes.retain(|node| !dropped.contains(node));
    }

    pub(crate) fn extend(&mut self, other: Found) {
        self.nodes.extend(other.nodes);
        self.parameters.extend(other.parameters);
    }
}

impl<'a> Evaluator<'_, 'a> {
    pub(crate) fn find(&self, resource_type: &str, query: &Pattern, instance: usize) -> Found {
        let mut found = Found::default();
        let Some(named) = named_type(resource_type) else {
            return found;
        };
        let resource_type = named.resource_type;
        let query = normalized(resource_type, query.clone());
        if !self.budget.spend(1 + query.len() / 16)
            || query.len() > MAX_LENGTH
            || !query.has_known_alphanumeric()
            || (resource_type == PARAMETER && query.has_star())
        {
            return found;
        }
        let index = self.index();
        let Some(names) = index.names.get(resource_type) else {
            return found;
        };
        let root = self.tree.instances[instance].root;
        let key = (resource_type, query.key(), root);
        let memoized = index.matches.borrow().get(&key).cloned();
        let mut matched = match memoized {
            Some(matched) => matched,
            None => {
                let Some(matched) = self.match_names(names, &query, root, &[]) else {
                    return found;
                };
                let matched = Rc::new(matched);
                index.matches.borrow_mut().insert(key, matched.clone());
                matched
            }
        };
        self.referrer.add_deciding(matched.deciding.iter().copied());
        let excluded = self.referrer.nodes.borrow().clone();
        if matched.deciding.iter().any(|node| excluded.contains(node)) {
            let Some(without) = self.match_names(names, &query, root, &excluded) else {
                return found;
            };
            matched = Rc::new(without);
        }
        if !self
            .budget
            .spend(matched.chosen.len() * WORK_PER_FOUND_TARGET)
        {
            return found;
        }
        let chosen = matched.chosen.iter().copied();
        if resource_type == PARAMETER {
            found.parameters.extend(chosen);
        } else {
            found.nodes.extend(chosen.map(|(node, _)| node));
        }
        found
    }

    /// What `query`, written in the root instance `root`, stands for among `names` apart from
    /// `excluded`, or `None` when the work was used up.
    fn match_names(
        &self,
        names: &Names,
        query: &Pattern,
        root: usize,
        excluded: &[NodeId],
    ) -> Option<Match> {
        let instances = &self.tree.instances;
        let target = |name: &Name| (name.node, name.parameter_element);
        let mut exact = BTreeSet::new();
        let mut partial = Vec::new();
        let mut is_own_name = false;
        if !query.has_star() {
            let equal = names.by_key.get(&query.key());
            for &position in equal.into_iter().flatten() {
                if !self.budget.spend(1) {
                    return None;
                }
                let name = &names.all[position];
                if excluded.contains(&name.node) {
                    is_own_name = true;
                } else {
                    exact.insert(target(name));
                }
            }
        }
        if exact.is_empty() && !is_own_name {
            let positions: Box<dyn Iterator<Item = usize>> = match query.as_text() {
                Some(_) => Box::new(names.with_unknowns.iter().copied()),
                None => Box::new(0..names.all.len()),
            };
            for position in positions {
                let name = &names.all[position];
                let is_compared =
                    !excluded.contains(&name.node) && query.has_compatible_ends(&name.pattern);
                let cells = if is_compared {
                    (query.len() + 1) * (name.pattern.len() + 1)
                } else {
                    0
                };
                if !self.budget.spend(1 + cells / 16) {
                    return None;
                }
                if !is_compared {
                    continue;
                }
                let other = instances[self.tree.nodes[name.node].instance].root;
                if query.has_star() && pattern::exact(query, &name.pattern).is_some() {
                    exact.insert(target(name));
                } else if (root == other
                    || (instances[root].has_environment && instances[other].has_environment))
                    && let Some(Fit::Partial(cost)) =
                        pattern::partial(query, &name.pattern, root == other)
                {
                    partial.push((cost, target(name)));
                }
            }
        }
        if query.has_star() {
            exact.extend(partial.into_iter().map(|(_, target)| target));
            return Some(Match {
                chosen: exact.into_iter().collect(),
                deciding: Vec::new(),
            });
        }
        let deciding: BTreeSet<Target> = if exact.is_empty() {
            let least = partial.iter().map(|&(cost, _)| cost).min();
            partial
                .into_iter()
                .filter(|&(cost, _)| Some(cost) == least)
                .map(|(_, target)| target)
                .collect()
        } else {
            exact.clone()
        };
        let nodes = deciding.iter().map(|&(node, _)| node).collect();
        let chosen = if !exact.is_empty() || deciding.len() == 1 {
            deciding
        } else {
            BTreeSet::new()
        };
        Some(Match {
            chosen: chosen.into_iter().collect(),
            deciding: nodes,
        })
    }

    /// The parameters that are named by exactly `path`, which starts with `/`. Unknown parts are
    /// equal only when they have the same origin.
    pub(crate) fn find_parameter_path(&self, path: &Pattern) -> Vec<(NodeId, Option<usize>)> {
        if !path.starts_with("/")
            || !path.can_equal()
            || path.has_star()
            || !path.has_known_alphanumeric()
            || path.len() > MAX_LENGTH
            || !self.budget.spend(1 + path.len() / 16)
        {
            return Vec::new();
        }
        let key = normalized(PARAMETER, path.clone()).key();
        let Some(names) = self.index().names.get(PARAMETER) else {
            return Vec::new();
        };
        let excluded = self.referrer.nodes.borrow();
        let mut found = BTreeSet::new();
        for &position in names.by_key.get(&key).into_iter().flatten() {
            if !self.budget.spend(WORK_PER_FOUND_TARGET) {
                return Vec::new();
            }
            let name = &names.all[position];
            self.referrer.add_deciding([name.node]);
            if !excluded.contains(&name.node) {
                found.insert((name.node, name.parameter_element));
            }
        }
        found.into_iter().collect()
    }

    pub(crate) fn find_arn(&self, arn: &Pattern, instance: usize) -> Found {
        if !self.budget.spend(arn.len()) {
            return Found::default();
        }
        match arn_name(arn) {
            Some((resource_type, name)) => self.find(resource_type, &name, instance),
            None => Found::default(),
        }
    }

    pub(crate) fn data_targets(&self, instance: usize, data_type: &'a str, name: &'a str) -> Found {
        let mut found = Found::default();
        let Some((named, _)) = looked_up(data_type) else {
            return found;
        };
        self.index();
        let Some((query, scope)) = self.query(instance, data_type, name) else {
            return found;
        };
        for text in self.strings(&scope, query) {
            found.extend(self.find(named.resource_type, &text.pattern, instance));
        }
        found
    }

    pub(crate) fn parameter_references(
        &self,
        node: NodeId,
        element: Option<usize>,
    ) -> BTreeSet<NodeId> {
        self.index();
        let NodeSource::Resource(resource) = self.tree.nodes[node].source else {
            return BTreeSet::new();
        };
        let body = &resource.declared.block.body;
        let Some(value) = body
            .get_attribute("value")
            .or_else(|| body.get_attribute("insecure_value"))
        else {
            return BTreeSet::new();
        };
        let value = self.eval(&value.value, &self.inside(node, element));
        self.references(&value)
    }

    pub(crate) fn element_of(&self, node: NodeId, key: &str) -> Option<usize> {
        self.index();
        self.position(node, key)
    }

    pub(crate) fn known_parameter_paths(
        &self,
        node: NodeId,
        element: Option<usize>,
    ) -> Vec<String> {
        let Some(names) = self.index().names.get(PARAMETER) else {
            return Vec::new();
        };
        let positions = names.by_node.get(&node).map(Vec::as_slice);
        let positions = positions.unwrap_or_default();
        if !self.budget.spend(positions.len()) {
            return Vec::new();
        }
        positions
            .iter()
            .map(|&position| &names.all[position])
            .filter(|name| element.is_none() || name.parameter_element == element)
            .map(|name| name.pattern.known_text().collect::<Vec<_>>().join(" "))
            .collect()
    }
}

impl WrittenEvaluator<'_, '_> {
    pub(crate) fn is_written_value(&self, node: NodeId, element: Option<usize>) -> bool {
        let NodeSource::Resource(resource) = self.0.tree.nodes[node].source else {
            return false;
        };
        let body = &resource.declared.block.body;
        let Some(value) = body
            .get_attribute("value")
            .or_else(|| body.get_attribute("insecure_value"))
        else {
            return false;
        };
        let value = self.0.eval(&value.value, &self.0.inside(node, element));
        let candidates = value.alternatives();
        candidates.iter().all(|candidate| {
            matches!(candidate, Value::Text(text)
                if text.references.is_empty() && text.pattern.as_text().is_some())
        })
    }
}

fn arn_name(arn: &Pattern) -> Option<(&'static str, Pattern)> {
    if !arn.starts_with("arn:") {
        return None;
    }
    let arn = arn.with_star_parts();
    let fields = arn.split(&[':']);
    let service = fields.get(2)?.as_text()?;
    let resource = fields.get(5..).filter(|rest| !rest.is_empty())?;
    let mut joined = Pattern::default();
    for (index, field) in resource.iter().enumerate() {
        if index > 0 {
            joined.append(&Pattern::literal(":"));
        }
        joined.append(field);
    }
    let slashed = joined.split(&['/']);
    let coloned = joined.split(&[':']);
    let after = |pieces: &[Pattern], label: &str| -> Option<Pattern> {
        match pieces {
            [first, name, ..] if first.as_text() == Some(label) => Some(name.clone()),
            _ => None,
        }
    };
    let last_after = |pieces: &[Pattern], label: &str| -> Option<Pattern> {
        match pieces {
            [first, .., name] if first.as_text() == Some(label) => Some(name.clone()),
            _ => None,
        }
    };
    let either = |first: (&'static str, Option<Pattern>),
                  second: (&'static str, Option<Pattern>)| {
        let found = |(resource_type, name): (&'static str, Option<Pattern>)| {
            name.map(|name| (resource_type, name))
        };
        found(first).or_else(|| found(second))
    };
    let (resource_type, name) = match service {
        "sqs" => ("aws_sqs_queue", Some(joined.clone())),
        "sns" => ("aws_sns_topic", coloned.first().cloned()),
        "s3" => ("aws_s3_bucket", slashed.first().cloned()),
        "dynamodb" => ("aws_dynamodb_table", after(&slashed, "table")),
        "lambda" => ("aws_lambda_function", after(&coloned, "function")),
        "iam" => ("aws_iam_role", last_after(&slashed, "role")),
        "ecs" => {
            return either(
                (
                    TASK_DEFINITION,
                    after(&joined.split(&['/', ':']), "task-definition"),
                ),
                ("aws_ecs_service", last_after(&slashed, "service")),
            );
        }
        "states" => ("aws_sfn_state_machine", after(&coloned, "stateMachine")),
        "kinesis" => ("aws_kinesis_stream", after(&slashed, "stream")),
        "firehose" => (
            "aws_kinesis_firehose_delivery_stream",
            after(&slashed, "deliverystream"),
        ),
        "events" => {
            return either(
                ("aws_cloudwatch_event_bus", after(&slashed, "event-bus")),
                ("aws_cloudwatch_event_rule", last_after(&slashed, "rule")),
            );
        }
        "rds" => {
            return either(
                ("aws_db_instance", after(&coloned, "db")),
                ("aws_rds_cluster", after(&coloned, "cluster")),
            );
        }
        "elasticloadbalancing" => {
            let balancer = match slashed.as_slice() {
                [first, _, name, ..] if first.as_text() == Some("loadbalancer") => {
                    Some(name.clone())
                }
                _ => None,
            };
            return either(
                ("aws_lb", balancer),
                ("aws_lb_target_group", after(&slashed, "targetgroup")),
            );
        }
        "es" => ("aws_opensearch_domain", after(&slashed, "domain")),
        "elasticache" => {
            return either(
                (
                    "aws_elasticache_replication_group",
                    after(&coloned, "replicationgroup"),
                ),
                ("aws_elasticache_cluster", after(&coloned, "cluster")),
            );
        }
        "ssm" => (PARAMETER, joined.without_prefix("parameter/")),
        "ses" => ("aws_sesv2_email_identity", after(&slashed, "identity")),
        "athena" => ("aws_athena_workgroup", after(&slashed, "workgroup")),
        _ => return None,
    };
    name.map(|name| (resource_type, name))
}
