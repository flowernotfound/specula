//! Expands the resources of SAM, and what their events, policies and connectors make.

use super::expression::{Keys, Property, function as intrinsic, label, traversal};
use super::hcl::{Block, Expr, Piece, Value};
use super::rewrite::{Rewriter, inline_policy, resources};
use super::types;
use crate::document::{self, Node};

const REST_API: &str = "ServerlessRestApi";
const HTTP_API: &str = "ServerlessHttpApi";
const REST_API_TYPE: &str = "aws_api_gateway_rest_api";
const HTTP_API_TYPE: &str = "aws_apigatewayv2_api";
/// The type of a permission that a connector gives, which Terraform does not have.
pub(crate) const CONNECTOR_TYPE: &str = "cloudformation_connector";

const FUNCTION_SOURCES: [(&str, &str); 6] = [
    ("SQS", "Queue"),
    ("Kinesis", "Stream"),
    ("DynamoDB", "Stream"),
    ("MSK", "Stream"),
    ("MQ", "Broker"),
    ("DocumentDB", "Cluster"),
];

/// The resources that SAM makes without a declaration, and that other values can name.
pub(super) fn generated_resources(template: &Node) -> Vec<(String, &'static str)> {
    let mut found = Vec::new();
    for (id, resource_type, resource) in resources(template) {
        let is_function = resource_type == "AWS::Serverless::Function";
        if !is_function && resource_type != "AWS::Serverless::StateMachine" {
            continue;
        }
        let properties = resource.get("Properties");
        if properties.is_none_or(|properties| properties.get("Role").is_none()) {
            found.push((format!("{id}Role"), "aws_iam_role"));
        }
        for (_, event) in events(resource) {
            let has = |key: &str| {
                event
                    .get("Properties")
                    .is_some_and(|properties| properties.get(key).is_some())
            };
            match event.get("Type").and_then(Node::text) {
                Some("Api") if !has("RestApiId") => {
                    found.push((REST_API.to_string(), REST_API_TYPE));
                }
                Some("HttpApi") if !has("ApiId") => {
                    found.push((HTTP_API.to_string(), HTTP_API_TYPE));
                }
                _ => {}
            }
        }
    }
    found
}

fn events(resource: &Node) -> &[(String, Node)] {
    resource
        .get("Properties")
        .and_then(|properties| properties.get("Events"))
        .map(Node::entries)
        .unwrap_or_default()
}

pub(super) fn function<'t>(rewriter: &mut Rewriter<'t>, id: &'t str, resource: &'t Node) {
    let line = resource.key_line;
    let mut block = rewriter.named_block(line, "aws_lambda_function", id, id);
    let properties = rewriter.properties(resource, Some("Function"));
    let except = [
        "Role",
        "Policies",
        "Events",
        "VpcConfig",
        "DeadLetterQueue",
        "EventInvokeConfig",
        "Connectors",
        "AutoPublishAlias",
        "DeploymentPreference",
        "FunctionUrlConfig",
    ];
    rewriter.attributes(&mut block, "aws_lambda_function", &properties, &except);
    role(rewriter, &mut block, "role", id, resource);
    if let Some(network) = find(&properties, "VpcConfig").and_then(Property::node) {
        block.blocks.extend(rewriter.vpc_config(network));
    }
    let target_of = |node: &'t Node, key: &str| node.get(key);
    if let Some(queue) = find(&properties, "DeadLetterQueue").and_then(Property::node) {
        let mut inner = Block::new(queue.line, "dead_letter_config");
        let target = rewriter.value(target_of(queue, "TargetArn"));
        inner.set("target_arn", target);
        block.blocks.push(inner);
    }
    let destinations =
        find(&properties, "EventInvokeConfig").and_then(|config| config.child("DestinationConfig"));
    for (outcome, node) in destinations.map(Node::entries).unwrap_or_default() {
        let destination = rewriter.value(node.get("Destination"));
        if destination.is_null() {
            continue;
        }
        let mut invoke = Block::resource(
            node.line,
            "aws_lambda_function_event_invoke_config",
            &format!("{}-{}", label(id), types::snake_case(outcome)),
        );
        invoke.set("function_name", function_value(node.line, id, "arn"));
        invoke.set("destination", destination);
        rewriter.blocks.push(invoke);
    }
    rewriter.blocks.push(block);
    for (name, event) in events(resource) {
        function_event(rewriter, id, name, event);
    }
}

pub(super) fn state_machine<'t>(rewriter: &mut Rewriter<'t>, id: &'t str, resource: &'t Node) {
    let line = resource.key_line;
    let mut block = rewriter.named_block(line, "aws_sfn_state_machine", id, id);
    let properties = rewriter.properties(resource, Some("StateMachine"));
    let except = ["Role", "Policies", "Events", "Name", "Connectors"];
    rewriter.attributes(&mut block, "aws_sfn_state_machine", &properties, &except);
    if let Some(name) = find(&properties, "Name").and_then(Property::node) {
        let name = rewriter.value(Some(name));
        block.set("name", name);
    }
    role(rewriter, &mut block, "role_arn", id, resource);
    rewriter.blocks.push(block);
    for (name, event) in events(resource) {
        let target = |line| Value::raw(line, traversal("aws_sfn_state_machine", id, "arn"));
        target_event(rewriter, id, name, event, &target);
    }
}

fn find<'p, 't>(
    properties: &'p [(&'t str, Property<'t>)],
    wanted: &str,
) -> Option<&'p Property<'t>> {
    properties
        .iter()
        .find(|(key, _)| *key == wanted)
        .map(|(_, property)| property)
}

fn function_value(line: usize, id: &str, attribute: &str) -> Value {
    Value::raw(line, traversal("aws_lambda_function", id, attribute))
}

/// Sets the role of a function or a state machine, and writes the role that SAM makes for its
/// `Policies` when it names none.
fn role<'t>(
    rewriter: &mut Rewriter<'t>,
    block: &mut Block,
    attribute: &str,
    id: &str,
    resource: &'t Node,
) {
    let properties = resource.get("Properties");
    let property = |key: &str| properties.and_then(|properties| properties.get(key));
    if let Some(role) = property("Role") {
        let role = rewriter.value(Some(role));
        block.set(attribute, role);
        return;
    }
    let line = resource.key_line;
    let generated = format!("{id}Role");
    block.set(
        attribute,
        Value::raw(line, traversal("aws_iam_role", &generated, "arn")),
    );
    let mut role = Block::resource(line, "aws_iam_role", &label(&generated));
    if let Some(policies) = property("Policies") {
        let mut managed = Vec::new();
        add_policies(rewriter, policies, &mut role, &mut managed);
        if !managed.is_empty() {
            role.set("managed_policy_arns", Value::list(policies.line, managed));
        }
    }
    rewriter.blocks.push(role);
}

fn add_policies<'t>(
    rewriter: &mut Rewriter<'t>,
    policies: &'t Node,
    role: &mut Block,
    managed: &mut Vec<Value>,
) {
    let items = match &policies.value {
        document::Value::Sequence(items) => items.as_slice(),
        _ => std::slice::from_ref(policies),
    };
    for policy in items {
        if let Some(("Fn::If", arguments)) = intrinsic(policy)
            && let [_, first, second] = arguments.items()
        {
            add_policies(rewriter, first, role, managed);
            add_policies(rewriter, second, role, managed);
            continue;
        }
        if policy.get("Statement").is_some() {
            let document = rewriter.converter.value(policy, Keys::AsWritten);
            role.blocks.push(inline_policy(document));
            continue;
        }
        match policy.entries() {
            [(name, parameters)] if intrinsic(policy).is_none() => {
                let statements = policy_template(rewriter, name, parameters);
                if !statements.is_empty() {
                    let line = policy.line;
                    let statements = Value::list(line, statements);
                    let document = Value::object(line, [("Statement", statements)]);
                    role.blocks.push(inline_policy(document));
                }
            }
            _ => {
                let arn = rewriter.value(Some(policy));
                managed.push(arn);
            }
        }
    }
}

/// The service, the part of the ARN before the name, of the resource that a parameter of a policy
/// template names.
fn named_resource(template: &str, parameter: &str) -> Option<(&'static str, &'static str)> {
    Some(match parameter {
        "QueueName" => ("sqs", ""),
        "TableName" => ("dynamodb", "table/"),
        "BucketName" => ("s3", ""),
        "FunctionName" => ("lambda", "function:"),
        "TopicName" => ("sns", ""),
        // The stream of a table is not a Kinesis stream.
        "StreamName" if template != "DynamoDBStreamReadPolicy" => ("kinesis", "stream/"),
        "StateMachineName" => ("states", "stateMachine:"),
        "EventBusName" => ("events", "event-bus/"),
        "DeliveryStreamName" => ("firehose", "deliverystream/"),
        "ParameterName" => ("ssm", "parameter/"),
        "TaskDefinition" => ("ecs", "task-definition/"),
        "DomainName" => ("es", "domain/"),
        _ => return None,
    })
}

fn template_actions(template: &str) -> &'static [&'static str] {
    match template {
        "SQSPollerPolicy" => &["sqs:ReceiveMessage", "sqs:DeleteMessage"],
        "DynamoDBStreamReadPolicy" => &["dynamodb:GetRecords", "dynamodb:DescribeStream"],
        "KinesisStreamReadPolicy" => &["kinesis:GetRecords"],
        _ => &["cloudformation:PolicyTemplate"],
    }
}

/// The statements of a policy template such as `{SQSPollerPolicy: {QueueName: …}}`.
fn policy_template<'t>(
    rewriter: &mut Rewriter<'t>,
    template: &str,
    parameters: &'t Node,
) -> Vec<Value> {
    let mut statements = Vec::new();
    for (parameter, node) in parameters.entries() {
        let Some((service, before)) = named_resource(template, parameter) else {
            continue;
        };
        let name = rewriter.value(Some(node));
        if name.is_null() {
            continue;
        }
        let line = node.line;
        let data = |path: &str| Piece::Expr(Box::new(Value::raw(line, format!("data.{path}"))));
        let text = |text: &str| Piece::Text(text.to_string());
        let mut arn = vec![
            text("arn:"),
            data("aws_partition.current.partition"),
            text(&format!(":{service}:")),
        ];
        match service {
            "s3" => arn.push(text("::")),
            _ => arn.extend([
                data("aws_region.current.name"),
                text(":"),
                data("aws_caller_identity.current.account_id"),
                text(":"),
            ]),
        }
        arn.push(text(before));
        match name.expr {
            Expr::Literal(literal) => arn.push(Piece::Text(literal)),
            Expr::Template(pieces) => arn.extend(pieces),
            _ => arn.push(Piece::Expr(Box::new(name))),
        }
        let actions = template_actions(template)
            .iter()
            .map(|action| Value::literal(line, *action));
        statements.push(Value::object(
            line,
            [
                ("Effect", Value::literal(line, "Allow")),
                ("Action", Value::list(line, actions.collect())),
                ("Resource", Value::new(line, Expr::Template(arn))),
            ],
        ));
    }
    statements
}

fn function_event<'t>(rewriter: &mut Rewriter<'t>, id: &'t str, name: &str, event: &'t Node) {
    let Some(kind) = event.get("Type").and_then(Node::text) else {
        return;
    };
    let properties = event.get("Properties");
    let property = |key: &str| properties.and_then(|properties| properties.get(key));
    let suffix = format!("{}-{name}", label(id));
    let source = FUNCTION_SOURCES.iter().find(|(found, _)| *found == kind);
    if let Some((_, key)) = source {
        if let Some(node) = property(key) {
            let from = rewriter.value(Some(node));
            mapping(
                rewriter,
                &suffix,
                from,
                function_value(node.line, id, "arn"),
            );
        }
        return;
    }
    match kind {
        "SNS" => {
            let Some(topic) = property("Topic") else {
                return;
            };
            let line = topic.line;
            let topic = rewriter.value(Some(topic));
            let queue = property("SqsSubscription").filter(|queue| {
                queue
                    .text()
                    .is_none_or(|text| text.eq_ignore_ascii_case("true"))
            });
            let Some(queue) = queue else {
                subscription(rewriter, &suffix, topic, function_value(line, id, "arn"));
                return;
            };
            let to = match queue.get("QueueArn") {
                Some(existing) => rewriter.value(Some(existing)),
                None => {
                    let generated = format!("{id}{name}Queue");
                    let block = rewriter.named_block(
                        event.key_line,
                        "aws_sqs_queue",
                        &generated,
                        &generated,
                    );
                    rewriter.blocks.push(block);
                    Value::raw(line, traversal("aws_sqs_queue", &generated, "arn"))
                }
            };
            subscription(rewriter, &suffix, topic, to.clone());
            mapping(rewriter, &suffix, to, function_value(line, id, "arn"));
        }
        "S3" => {
            let Some(bucket) = property("Bucket") else {
                return;
            };
            let mut block = Block::resource(bucket.line, "aws_s3_bucket_notification", &suffix);
            let mut inner = Block::new(bucket.line, "lambda_function");
            inner.set(
                "lambda_function_arn",
                function_value(bucket.line, id, "arn"),
            );
            let bucket = rewriter.value(Some(bucket));
            block.set("bucket", bucket);
            block.blocks.push(inner);
            rewriter.blocks.push(block);
        }
        "Cognito" => {
            let pool = property("UserPool");
            let referred = pool.and_then(|pool| match intrinsic(pool) {
                Some(("Ref", argument)) => argument.text(),
                _ => None,
            });
            if let (Some(pool), Some(referred)) = (pool, referred) {
                let lambda = function_value(pool.line, id, "arn");
                let config = Value::object(pool.line, [("trigger", lambda)]);
                let additions = rewriter.additions.entry(referred).or_default();
                // A pool can start several functions.
                let key = format!("lambda_config_{}", additions.len());
                additions.push((key, config));
            }
        }
        _ => {
            let target = |line| function_value(line, id, "arn");
            target_event(rewriter, id, name, event, &target);
        }
    }
}

fn mapping(rewriter: &mut Rewriter<'_>, suffix: &str, from: Value, function: Value) {
    let mut block = Block::resource(function.line, "aws_lambda_event_source_mapping", suffix);
    block.set("event_source_arn", from);
    block.set("function_name", function);
    rewriter.blocks.push(block);
}

fn subscription(rewriter: &mut Rewriter<'_>, suffix: &str, topic: Value, endpoint: Value) {
    let mut block = Block::resource(endpoint.line, "aws_sns_topic_subscription", suffix);
    block.set("topic_arn", topic);
    block.set("endpoint", endpoint);
    rewriter.blocks.push(block);
}

/// The events that a function and a state machine can both have. `target` is the ARN of the one
/// that the event starts.
fn target_event<'t>(
    rewriter: &mut Rewriter<'t>,
    id: &str,
    name: &str,
    event: &'t Node,
    target: &dyn Fn(usize) -> Value,
) {
    let line = event.key_line;
    let properties = event.get("Properties");
    let property = |key: &str| properties.and_then(|properties| properties.get(key));
    let generated = format!("{id}{name}");
    let rule = |rewriter: &mut Rewriter<'t>, resource_type, attributes: Vec<(&str, Value)>| {
        let mut block = rewriter.named_block(line, resource_type, &generated, name);
        for (attribute, value) in attributes {
            block.set(attribute, value);
        }
        if resource_type == "aws_scheduler_schedule" {
            let mut inner = Block::new(line, "target");
            inner.set("arn", target(line));
            block.blocks.push(inner);
        } else {
            let label = format!("{}-{name}", label(id));
            let mut inner = Block::resource(line, "aws_cloudwatch_event_target", &label);
            inner.set(
                "rule",
                Value::raw(line, traversal(resource_type, &generated, "name")),
            );
            inner.set("arn", target(line));
            rewriter.blocks.push(inner);
        }
        rewriter.blocks.push(block);
    };
    match event.get("Type").and_then(Node::text) {
        Some("Schedule") => rule(rewriter, "aws_cloudwatch_event_rule", Vec::new()),
        Some("ScheduleV2") => rule(rewriter, "aws_scheduler_schedule", Vec::new()),
        Some("EventBridgeRule" | "CloudWatchEvent") => {
            let mut attributes = Vec::new();
            if let Some(bus) = property("EventBusName") {
                attributes.push(("event_bus_name", rewriter.value(Some(bus))));
            }
            if let Some(pattern) = property("Pattern") {
                let pattern = rewriter.converter.value(pattern, Keys::AsWritten);
                attributes.push(("event_pattern", Value::json(pattern)));
            }
            rule(rewriter, "aws_cloudwatch_event_rule", attributes);
        }
        Some("IoTRule") => {
            let mut block = rewriter.named_block(line, "aws_iot_topic_rule", &generated, name);
            let mut inner = Block::new(line, "lambda");
            inner.set("function_arn", target(line));
            block.blocks.push(inner);
            rewriter.blocks.push(block);
        }
        Some("Api") => {
            let api = property("RestApiId");
            let (id_value, integration_line) = match api {
                Some(api) => (rewriter.value(Some(api)), api.line),
                None => (implicit_api(rewriter, line, REST_API, REST_API_TYPE), line),
            };
            let label = format!("{}-{name}", label(id));
            let mut block = Block::resource(line, "aws_api_gateway_integration", &label);
            block.set("rest_api_id", id_value);
            block.set("uri", target(integration_line));
            rewriter.blocks.push(block);
        }
        Some("HttpApi") => {
            let api = property("ApiId");
            let (id_value, integration_line) = match api {
                Some(api) => (rewriter.value(Some(api)), api.line),
                None => (implicit_api(rewriter, line, HTTP_API, HTTP_API_TYPE), line),
            };
            let label = format!("{}-{name}", label(id));
            let mut block = Block::resource(line, "aws_apigatewayv2_integration", &label);
            block.set("api_id", id_value);
            block.set("integration_uri", target(integration_line));
            rewriter.blocks.push(block);
        }
        _ => {}
    }
}

/// The API that SAM makes for the events that name none, one for the template.
fn implicit_api(
    rewriter: &mut Rewriter<'_>,
    line: usize,
    id: &'static str,
    resource_type: &'static str,
) -> Value {
    if rewriter.implicit_apis.insert(id) {
        let block = rewriter.named_block(line, resource_type, id, id);
        rewriter.blocks.push(block);
    }
    Value::raw(line, traversal(resource_type, id, "id"))
}

/// Writes the permissions of the `Connectors` of each resource and of each connector resource.
pub(super) fn connectors<'t>(rewriter: &mut Rewriter<'t>, template: &'t Node) {
    for (id, resource_type, resource) in resources(template) {
        if resource_type == "AWS::Serverless::Connector" {
            let end = |key: &str| {
                resource
                    .get("Properties")
                    .and_then(|properties| properties.get(key))
            };
            if let (Some(source), Some(destination)) = (end("Source"), end("Destination")) {
                let source = endpoint(rewriter, source);
                connector(rewriter, &label(id), source, destination);
            }
            continue;
        }
        let connectors = resource.get("Connectors").map(Node::entries);
        for (name, connection) in connectors.unwrap_or_default() {
            let destination = connection
                .get("Properties")
                .and_then(|properties| properties.get("Destination"));
            let Some(destination) = destination else {
                continue;
            };
            let source = declared(rewriter, id, connection.key_line);
            let suffix = format!("{}-{name}", label(id));
            connector(rewriter, &suffix, source, destination);
        }
    }
}

fn connector<'t>(rewriter: &mut Rewriter<'t>, suffix: &str, source: Value, destination: &'t Node) {
    let items = match &destination.value {
        document::Value::Sequence(items) => items.as_slice(),
        _ => std::slice::from_ref(destination),
    };
    for (index, item) in items.iter().enumerate() {
        let mut block = Block::resource(item.line, CONNECTOR_TYPE, &format!("{suffix}-{index}"));
        block.set("source", source.clone());
        let destination = endpoint(rewriter, item);
        block.set("destination", destination);
        rewriter.blocks.push(block);
    }
}

/// The ARN of the resource that an end of a connector names with `Id` or `Arn`.
fn endpoint<'t>(rewriter: &mut Rewriter<'t>, end: &'t Node) -> Value {
    match end.get("Id").and_then(Node::text) {
        Some(id) => declared(rewriter, id, end.line),
        None => rewriter.value(end.get("Arn")),
    }
}

fn declared(rewriter: &Rewriter<'_>, id: &str, line: usize) -> Value {
    match rewriter.converter.resources.get(id) {
        Some(resource_type) => Value::raw(line, traversal(resource_type, id, "arn")),
        None => Value::null(line),
    }
}
