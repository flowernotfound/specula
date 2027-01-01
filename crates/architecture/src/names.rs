//! The names of the resources of one tree, and which of them a name, an ARN or an SSM parameter
//! path stands for.

use std::collections::{BTreeSet, HashMap};

use crate::catalog::ModuleClass;
use crate::eval::{Env, Evaluator, Value};
use crate::model::Kind;
use crate::pattern::{self, Fit, MAX_LENGTH, Pattern};
use crate::resolve::Scope;
use crate::tree::{NodeId, NodeSource};

pub(crate) const PARAMETER: &str = "aws_ssm_parameter";
pub(crate) const TASK_DEFINITION: &str = "aws_ecs_task_definition";

struct NamedType {
    resource_type: &'static str,
    attribute: &'static str,
    /// Whether `id` is the name too.
    is_also_id: bool,
    /// The data source that looks a resource up by name, and the argument with the name.
    data: Option<(&'static str, &'static str)>,
}

const fn named(
    resource_type: &'static str,
    attribute: &'static str,
    data: Option<(&'static str, &'static str)>,
) -> NamedType {
    NamedType {
        resource_type,
        attribute,
        is_also_id: false,
        data,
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
        is_also_id: true,
        data,
    }
}

const NAMED_TYPES: [NamedType; 23] = [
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
        let (found, attribute) = named.data?;
        (found == data_type).then_some((named, attribute))
    })
}

/// The argument of `resource_type` whose value the attribute `attribute` is.
pub(crate) fn name_attribute(resource_type: &str, attribute: &str) -> Option<&'static str> {
    let named = named_type(resource_type)?;
    (attribute == named.attribute || (named.is_also_id && attribute == "id"))
        .then_some(named.attribute)
}

pub(crate) fn query_attribute(data_type: &str) -> Option<&'static str> {
    looked_up(data_type).map(|(_, attribute)| attribute)
}

/// Whether the attribute of a data source is the name that it is looked up by.
pub(crate) fn is_query(data_type: &str, attribute: &str) -> bool {
    looked_up(data_type).is_some_and(|(named, query)| {
        attribute == query || name_attribute(named.resource_type, attribute).is_some()
    })
}

/// The resource type and the name argument of the resource that an external module makes.
fn module_name(class: ModuleClass) -> Option<(&'static str, &'static str)> {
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
    /// The element of the `for_each` of an SSM parameter. The other resources with `for_each` are
    /// one node for all of them.
    element: Option<usize>,
}

#[derive(Default)]
pub(crate) struct Index {
    names: HashMap<&'static str, Vec<Name>>,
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
                    let elements = evaluator.elements(node).len();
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
                    let Some((resource_type, argument)) = module_name(class) else {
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
                        (TASK_DEFINITION, &definition.family),
                        ("aws_ecs_service", &definition.service),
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
        if pattern.len() <= MAX_LENGTH && pattern.can_name() {
            self.names.entry(resource_type).or_default().push(Name {
                pattern,
                node,
                element,
            });
        }
    }
}

/// A parameter name is the same with and without its first `/`.
fn normalized(resource_type: &str, pattern: Pattern) -> Pattern {
    match pattern.without_prefix("/") {
        Some(rest) if resource_type == PARAMETER => rest,
        _ => pattern,
    }
}

/// What a name, an ARN or a path stands for.
#[derive(Default)]
pub(crate) struct Found {
    pub(crate) nodes: Vec<NodeId>,
    /// SSM parameters, each with the element of its `for_each`.
    pub(crate) parameters: Vec<(NodeId, Option<usize>)>,
}

impl Found {
    pub(crate) fn extend(&mut self, other: Found) {
        self.nodes.extend(other.nodes);
        self.parameters.extend(other.parameters);
    }
}

impl<'a> Evaluator<'_, 'a> {
    /// The resources of `resource_type` that `query`, written in `instance`, names.
    pub(crate) fn find(&self, resource_type: &str, query: &Pattern, instance: usize) -> Found {
        let mut found = Found::default();
        let Some(named) = named_type(resource_type) else {
            return found;
        };
        let resource_type = named.resource_type;
        let query = normalized(resource_type, query.clone());
        // A `*` in a path would match the parameters of every component.
        if query.len() > MAX_LENGTH
            || !query.can_name()
            || (resource_type == PARAMETER && query.has_any())
        {
            return found;
        }
        let Some(names) = self.index().names.get(resource_type) else {
            return found;
        };
        let instances = &self.tree.instances;
        let root = instances[instance].root;
        let mut exact = BTreeSet::new();
        let mut partial = Vec::new();
        for name in names {
            let cells = (query.len() + 1) * (name.pattern.len() + 1);
            if !self.budget.spend(1 + cells / 16) {
                break;
            }
            let target = (name.node, name.element);
            let other = instances[self.tree.nodes[name.node].instance].root;
            if pattern::exact(&query, &name.pattern).is_some() {
                exact.insert(target);
            } else if (root == other
                || (instances[root].has_environment && instances[other].has_environment))
                && let Some(Fit::Partial(cost)) = pattern::partial(&query, &name.pattern)
            {
                partial.push((cost, target));
            }
        }
        let chosen: BTreeSet<(NodeId, Option<usize>)> = if query.has_any() {
            exact
                .into_iter()
                .chain(partial.into_iter().map(|(_, target)| target))
                .collect()
        } else if !exact.is_empty() {
            exact
        } else {
            let least = partial.iter().map(|&(cost, _)| cost).min();
            let closest: BTreeSet<(NodeId, Option<usize>)> = partial
                .into_iter()
                .filter(|&(cost, _)| Some(cost) == least)
                .map(|(_, target)| target)
                .collect();
            if closest.len() == 1 {
                closest
            } else {
                BTreeSet::new()
            }
        };
        if resource_type == PARAMETER {
            found.parameters.extend(chosen);
        } else {
            found.nodes.extend(chosen.into_iter().map(|(node, _)| node));
        }
        found
    }

    pub(crate) fn find_arn(&self, arn: &Pattern, instance: usize) -> Found {
        match arn_name(arn) {
            Some((resource_type, name)) => self.find(resource_type, &name, instance),
            None => Found::default(),
        }
    }

    /// What the data source `data.<data_type>.<name>` of `instance` looks up by name.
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

    /// The resources that the value of the SSM parameter refers to.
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

    /// Whether the value of the SSM parameter is made of written characters alone. `self` is an
    /// evaluator from `written`.
    pub(crate) fn is_written_value(&self, node: NodeId, element: Option<usize>) -> bool {
        let NodeSource::Resource(resource) = self.tree.nodes[node].source else {
            return false;
        };
        let body = &resource.declared.block.body;
        let Some(value) = body
            .get_attribute("value")
            .or_else(|| body.get_attribute("insecure_value"))
        else {
            return false;
        };
        let value = self.eval(&value.value, &self.inside(node, element));
        let candidates = value.alternatives();
        !candidates.is_empty()
            && candidates.iter().all(|candidate| {
                matches!(candidate, Value::Text(text)
                    if text.references.is_empty() && text.pattern.as_text().is_some())
            })
    }

    /// The element of the `for_each` of the resource `node` that has the key `key`.
    pub(crate) fn element_of(&self, node: NodeId, key: &str) -> Option<usize> {
        self.index();
        self.elements(node).iter().position(|(found, _)| {
            self.texts(found)
                .iter()
                .any(|text| text.pattern.as_text() == Some(key))
        })
    }

    pub(crate) fn has_parameters(&self) -> bool {
        self.index().names.contains_key(PARAMETER)
    }

    /// The names of the SSM parameter, as far as they are known.
    pub(crate) fn parameter_paths(&self, node: NodeId, element: Option<usize>) -> Vec<String> {
        let names = self.index().names.get(PARAMETER).map(Vec::as_slice);
        let names = names.unwrap_or_default();
        if !self.budget.spend(names.len()) {
            return Vec::new();
        }
        names
            .iter()
            .filter(|name| name.node == node && (element.is_none() || name.element == element))
            .map(|name| name.pattern.known_text().collect::<Vec<_>>().join(" "))
            .collect()
    }
}

/// The resource type and the name in an ARN.
fn arn_name(arn: &Pattern) -> Option<(&'static str, Pattern)> {
    if !arn.starts_with("arn:") {
        return None;
    }
    let arn = arn.with_stars_as_any();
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
        _ => return None,
    };
    name.map(|name| (resource_type, name))
}
