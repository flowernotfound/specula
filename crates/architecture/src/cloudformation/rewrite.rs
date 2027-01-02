//! Writes a template, with one set of parameter values, as the body of a Terraform root.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use super::expression::{Converter, Keys, Property, label, traversal};
use super::hcl::{Block, BlockWriter, Expr, Value};
use super::{serverless, types};
use crate::document::Node;
use crate::model::Location;

const DROPPED_PROPERTIES: [&str; 11] = [
    "BodyS3Location",
    "Code",
    "CodeUri",
    "ContentUri",
    "DefinitionS3Location",
    "DefinitionUri",
    "ImageUri",
    "InlineCode",
    "Metadata",
    "TemplateBody",
    "TemplateURL",
];

#[derive(Default)]
pub(crate) struct ResourceNames {
    /// By Terraform type, then by label.
    written: HashMap<&'static str, HashMap<String, (String, String)>>,
}

impl ResourceNames {
    /// The logical ID and the display name of the resource. Both are `label` for a resource that
    /// has no name here.
    pub(crate) fn get<'n>(&'n self, resource_type: &str, label: &'n str) -> (&'n str, &'n str) {
        self.written
            .get(resource_type)
            .and_then(|labels| labels.get(label))
            .map_or((label, label), |(id, name)| (id, name))
    }
}

pub(super) struct Rewritten {
    pub(super) text: String,
    pub(super) origins: Vec<Location>,
    pub(super) names: ResourceNames,
    pub(super) writable_left: usize,
}

pub(super) struct Rewriter<'t> {
    pub(super) converter: Converter<'t>,
    template: &'t Node,
    pub(super) blocks: Vec<Block>,
    pub(super) names: ResourceNames,
    /// The attributes that events add to a resource of the template, by logical ID.
    pub(super) additions: BTreeMap<&'t str, Vec<(String, Value)>>,
    pub(super) implicit_apis: HashSet<&'static str>,
}

/// The resources of `template` with a type, without those that repeat a logical ID.
pub(super) fn resources(template: &Node) -> impl Iterator<Item = (&str, &str, &Node)> {
    let mut seen = HashSet::new();
    let resources = template.get("Resources").map(Node::entries);
    resources
        .unwrap_or_default()
        .iter()
        .filter_map(move |(id, resource)| {
            let resource_type = resource.get("Type")?.text()?;
            seen.insert(id.as_str())
                .then_some((id.as_str(), resource_type, resource))
        })
}

pub(super) fn rewrite(
    template: &Node,
    path: &Path,
    values: &BTreeMap<String, String>,
    writable_left: usize,
) -> Rewritten {
    let mut converter = Converter::new(template, values, stack_variable(path), writable_left);
    for (id, resource_type, _) in resources(template) {
        if let Some(written) = types::terraform_type(resource_type) {
            converter.resources.insert(id.to_string(), written);
        }
    }
    let generated = serverless::generated_resources(template);
    for (id, resource_type) in generated {
        converter.resources.entry(id).or_insert(resource_type);
    }
    let mut rewriter = Rewriter {
        converter,
        template,
        blocks: Vec::new(),
        names: ResourceNames::default(),
        additions: BTreeMap::new(),
        implicit_apis: HashSet::new(),
    };
    for (id, resource_type, resource) in resources(template) {
        if let Some(written) = types::terraform_type(resource_type) {
            rewriter.converter.charge(1 + id.len());
            rewriter.resource(id, resource_type, written, resource);
        }
    }
    serverless::connectors(&mut rewriter, template);
    rewriter.finish(path)
}

/// The variable that stands for the stack name of the template at `path`, different for each path.
fn stack_variable(path: &Path) -> String {
    let mut name = "cfn_stack_".to_string();
    for &byte in path.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() {
            name.push(char::from(byte));
        } else {
            name.push_str(&format!("_{byte:02x}"));
        }
    }
    name
}

impl<'t> Rewriter<'t> {
    fn finish(mut self, path: &Path) -> Rewritten {
        let mut positions: HashMap<String, usize> = HashMap::new();
        for (position, block) in self.blocks.iter().enumerate() {
            positions.entry(block.header.clone()).or_insert(position);
        }
        for (id, additions) in std::mem::take(&mut self.additions) {
            let Some(resource_type) = self.converter.resources.get(id) else {
                continue;
            };
            let header = Block::resource(1, resource_type, &label(id)).header;
            if let Some(&position) = positions.get(&header) {
                for (name, value) in additions {
                    self.blocks[position].set(&name, value);
                }
            }
        }
        let mappings = self.converter.mapping_values(self.template);
        if !mappings.is_empty() {
            let mut locals = Block::new(1, "locals");
            for (name, value) in mappings {
                locals.set(&name, value);
            }
            self.blocks.push(locals);
        }
        if self.converter.is_over_limit {
            for block in &mut self.blocks {
                block.attributes.clear();
                block.blocks.clear();
            }
        }
        let mut writer = BlockWriter::new(path);
        for block in &self.blocks {
            writer.block(block);
        }
        Rewritten {
            text: writer.lines.text,
            origins: writer.lines.origins,
            names: self.names,
            writable_left: self.converter.writable_left,
        }
    }

    /// A block of the resource `id`, whose component is displayed as `name`.
    pub(super) fn named_block(
        &mut self,
        line: usize,
        resource_type: &'static str,
        id: &str,
        name: &str,
    ) -> Block {
        let label = label(id);
        let labels = self.names.written.entry(resource_type).or_default();
        labels.insert(label.clone(), (id.to_string(), name.to_string()));
        Block::resource(line, resource_type, &label)
    }

    pub(super) fn properties(
        &mut self,
        resource: &'t Node,
        section: Option<&str>,
    ) -> Vec<(&'t str, Property<'t>)> {
        let own = resource.get("Properties");
        let global = section.and_then(|section| self.template.get("Globals")?.get(section));
        match (global, own) {
            (Some(global), Some(own)) => self.converter.merged_entries(global, own),
            (global, own) => own
                .or(global)
                .map(Node::entries)
                .unwrap_or_default()
                .iter()
                .map(|(key, value)| (key.as_str(), Property::One(value)))
                .collect(),
        }
    }

    pub(super) fn attributes(
        &mut self,
        block: &mut Block,
        resource_type: &str,
        properties: &[(&'t str, Property<'t>)],
        except: &[&str],
    ) {
        for (key, property) in properties {
            if DROPPED_PROPERTIES.contains(key) || except.contains(key) {
                continue;
            }
            let name = attribute_name(resource_type, key);
            let keys = if name == "body" {
                Keys::AsWritten
            } else {
                Keys::Snake.inside(key)
            };
            let value = self.converter.property(property, keys);
            if name == "body" || name == "definition" {
                block.set(&name, Value::json(value));
            } else {
                block.set(&name, value);
            }
        }
    }

    pub(super) fn value(&mut self, node: Option<&'t Node>) -> Value {
        match node {
            Some(node) => self.converter.value(node, Keys::Snake),
            None => Value::null(1),
        }
    }

    fn resource(
        &mut self,
        id: &'t str,
        resource_type: &'t str,
        written: &'static str,
        resource: &'t Node,
    ) {
        match resource_type {
            "AWS::Serverless::Function" => return serverless::function(self, id, resource),
            "AWS::Serverless::StateMachine" => {
                return serverless::state_machine(self, id, resource);
            }
            _ => {}
        }
        let line = resource.key_line;
        let mut block = self.named_block(line, written, id, id);
        let section = match resource_type {
            "AWS::Serverless::Api" => Some("Api"),
            "AWS::Serverless::HttpApi" => Some("HttpApi"),
            "AWS::Serverless::SimpleTable" => Some("SimpleTable"),
            _ => None,
        };
        let properties = self.properties(resource, section);
        let property = |key: &str| {
            resource
                .get("Properties")
                .and_then(|properties| properties.get(key))
        };
        let this =
            |line: usize, attribute: &str| Value::raw(line, traversal(written, id, attribute));
        match written {
            "aws_api_gateway_integration" => {
                let integration = property("Integration");
                let inner = |key: &str| integration.and_then(|integration| integration.get(key));
                for (name, node) in [
                    ("rest_api_id", property("RestApiId")),
                    ("uri", inner("Uri")),
                    ("request_templates", inner("RequestTemplates")),
                    ("request_parameters", inner("RequestParameters")),
                    ("credentials", inner("Credentials")),
                ] {
                    let value = self.value(node);
                    block.set(name, value);
                }
            }
            "aws_cloudwatch_event_rule" => {
                self.attributes(&mut block, written, &properties, &["Targets"]);
                let targets = property("Targets").map(Node::items).unwrap_or_default();
                for (index, target) in targets.iter().enumerate() {
                    let mut inner = Block::resource(
                        target.line,
                        "aws_cloudwatch_event_target",
                        &format!("{}-{index}", label(id)),
                    );
                    inner.set("rule", this(target.line, "name"));
                    let arn = self.value(target.get("Arn"));
                    inner.set("arn", arn);
                    self.blocks.push(inner);
                }
            }
            "aws_s3_bucket" => {
                let except = ["NotificationConfiguration"];
                self.attributes(&mut block, written, &properties, &except);
                if let Some(configuration) = property("NotificationConfiguration") {
                    self.bucket_notification(id, this(configuration.line, "id"), configuration);
                }
            }
            "aws_sns_topic" => {
                self.attributes(&mut block, written, &properties, &["Subscription"]);
                let subscriptions = property("Subscription").map(Node::items);
                for (index, subscription) in subscriptions.unwrap_or_default().iter().enumerate() {
                    let mut inner = Block::resource(
                        subscription.line,
                        "aws_sns_topic_subscription",
                        &format!("{}-{index}", label(id)),
                    );
                    inner.set("topic_arn", this(subscription.line, "arn"));
                    let endpoint = self.value(subscription.get("Endpoint"));
                    inner.set("endpoint", endpoint);
                    self.blocks.push(inner);
                }
            }
            "aws_iam_role" => {
                let except = ["Policies", "ManagedPolicyArns"];
                self.attributes(&mut block, written, &properties, &except);
                let managed = self.value(property("ManagedPolicyArns"));
                block.set("managed_policy_arns", managed);
                let policies = property("Policies").map(Node::items);
                for policy in policies.unwrap_or_default() {
                    if let Some(document) = policy.get("PolicyDocument") {
                        let document = self.converter.value(document, Keys::AsWritten);
                        block.blocks.push(inline_policy(document));
                    }
                }
            }
            "aws_iam_role_policy" => {
                let roles = self.value(property("Roles").or_else(|| property("RoleName")));
                block.set("role", roles);
                if let Some(document) = property("PolicyDocument") {
                    let document = self.converter.value(document, Keys::AsWritten);
                    block.set("policy", Value::json(document));
                }
            }
            "aws_iam_policy" => {
                if let Some(document) = property("PolicyDocument") {
                    let document = self.converter.value(document, Keys::AsWritten);
                    block.set("policy", Value::json(document));
                    if let Some(roles) = property("Roles") {
                        let mut attached = Block::resource(
                            roles.line,
                            "aws_iam_role_policy",
                            &format!("{}-roles", label(id)),
                        );
                        let roles = self.value(Some(roles));
                        attached.set("role", roles);
                        let policy = self.converter.value(document_of(resource), Keys::AsWritten);
                        attached.set("policy", Value::json(policy));
                        self.blocks.push(attached);
                    }
                }
            }
            "aws_ecs_task_definition" => {
                let except = ["ContainerDefinitions"];
                self.attributes(&mut block, written, &properties, &except);
                if let Some(containers) = property("ContainerDefinitions") {
                    let containers = self.converter.value(containers, Keys::Camel);
                    block.set("container_definitions", containers);
                }
            }
            "aws_ecs_service" => {
                let except = ["LoadBalancers", "NetworkConfiguration"];
                self.attributes(&mut block, written, &properties, &except);
                let balancers = property("LoadBalancers").map(Node::items);
                for balancer in balancers.unwrap_or_default() {
                    let mut inner = Block::new(balancer.line, "load_balancer");
                    let group = self.value(balancer.get("TargetGroupArn"));
                    inner.set("target_group_arn", group);
                    block.blocks.push(inner);
                }
                let network = property("NetworkConfiguration")
                    .and_then(|network| network.get("AwsvpcConfiguration"));
                if let Some(network) = network {
                    let mut inner = Block::new(network.line, "network_configuration");
                    let groups = self.value(network.get("SecurityGroups"));
                    inner.set("security_groups", groups);
                    block.blocks.push(inner);
                }
            }
            "aws_lb_target_group" => {
                self.attributes(&mut block, written, &properties, &["Targets"]);
                let targets = property("Targets").map(Node::items).unwrap_or_default();
                for (index, target) in targets.iter().enumerate() {
                    let mut inner = Block::resource(
                        target.line,
                        "aws_lb_target_group_attachment",
                        &format!("{}-{index}", label(id)),
                    );
                    inner.set("target_group_arn", this(target.line, "arn"));
                    let member = self.value(target.get("Id"));
                    inner.set("target_id", member);
                    self.blocks.push(inner);
                }
            }
            "aws_security_group" => {
                let except = ["SecurityGroupIngress", "SecurityGroupEgress"];
                self.attributes(&mut block, written, &properties, &except);
                let rules = property("SecurityGroupIngress").map(Node::items);
                for rule in rules.unwrap_or_default() {
                    let mut inner = Block::new(rule.line, "ingress");
                    let source = self.value(rule.get("SourceSecurityGroupId"));
                    inner.set("security_groups", source);
                    block.blocks.push(inner);
                }
            }
            "aws_security_group_rule" => {
                block.set("type", Value::literal(line, "ingress"));
                for (name, key) in [
                    ("security_group_id", "GroupId"),
                    ("source_security_group_id", "SourceSecurityGroupId"),
                ] {
                    let value = self.value(property(key));
                    block.set(name, value);
                }
            }
            "aws_scheduler_schedule" => {
                self.attributes(&mut block, written, &properties, &["Target"]);
                if let Some(target) = property("Target") {
                    let mut inner = Block::new(target.line, "target");
                    for (key, value) in target.entries() {
                        let value = self.value(Some(value));
                        inner.set(&types::snake_case(key), value);
                    }
                    block.blocks.push(inner);
                }
            }
            "aws_appsync_datasource" => {
                let except = [
                    "LambdaConfig",
                    "DynamoDBConfig",
                    "EventBridgeConfig",
                    "HttpConfig",
                ];
                self.attributes(&mut block, written, &properties, &except);
                for (name, config, key) in [
                    ("function_arn", "LambdaConfig", "LambdaFunctionArn"),
                    ("table_name", "DynamoDBConfig", "TableName"),
                    ("event_bus_arn", "EventBridgeConfig", "EventBusArn"),
                    ("endpoint", "HttpConfig", "Endpoint"),
                ] {
                    let value = self.value(property(config).and_then(|config| config.get(key)));
                    block.set(name, value);
                }
            }
            _ => {
                let except = ["VpcConfig"];
                self.attributes(&mut block, written, &properties, &except);
                if let Some(network) = property("VpcConfig") {
                    block
                        .blocks
                        .extend(self.vpc_config(&Property::One(network)));
                }
            }
        }
        self.blocks.push(block);
    }

    pub(super) fn vpc_config(&mut self, network: &Property<'t>) -> Option<Block> {
        if !network.is_map() {
            return None;
        }
        let mut inner = Block::new(network.line(), "vpc_config");
        for (key, property) in network.entries() {
            let value = self.converter.property(&property, Keys::Snake);
            inner.set(&types::snake_case(key), value);
        }
        Some(inner)
    }

    fn bucket_notification(&mut self, id: &str, bucket: Value, configuration: &'t Node) {
        let mut block = Block::resource(
            configuration.line,
            "aws_s3_bucket_notification",
            &format!("{}-notification", label(id)),
        );
        block.set("bucket", bucket);
        for (list, name, key, attribute) in [
            (
                "LambdaConfigurations",
                "lambda_function",
                "Function",
                "lambda_function_arn",
            ),
            ("QueueConfigurations", "queue", "Queue", "queue_arn"),
            ("TopicConfigurations", "topic", "Topic", "topic_arn"),
        ] {
            let found = configuration.get(list).map(Node::items);
            for entry in found.unwrap_or_default() {
                let mut inner = Block::new(entry.line, name);
                let target = self.value(entry.get(key));
                inner.set(attribute, target);
                block.blocks.push(inner);
            }
        }
        self.blocks.push(block);
    }
}

fn document_of(resource: &Node) -> &Node {
    resource
        .get("Properties")
        .and_then(|properties| properties.get("PolicyDocument"))
        .unwrap_or(resource)
}

pub(super) fn inline_policy(document: Value) -> Block {
    let mut block = Block::new(document.line, "inline_policy");
    if !matches!(document.expr, Expr::Null) {
        block.set("policy", Value::json(document));
    }
    block
}

fn attribute_name(resource_type: &str, key: &str) -> String {
    let name = match (resource_type, key) {
        ("aws_sqs_queue", "QueueName")
        | ("aws_sns_topic", "TopicName")
        | ("aws_dynamodb_table", "TableName")
        | ("aws_iam_role", "RoleName")
        | ("aws_sfn_state_machine", "StateMachineName")
        | ("aws_kinesis_firehose_delivery_stream", "DeliveryStreamName")
        | ("aws_cognito_user_pool", "UserPoolName")
        | ("aws_ecs_service", "ServiceName") => "name",
        ("aws_s3_bucket", "BucketName") => "bucket",
        ("aws_db_instance", "DBInstanceIdentifier") => "identifier",
        ("aws_rds_cluster", "DBClusterIdentifier") => "cluster_identifier",
        ("aws_elasticache_cluster", "ClusterName") => "cluster_id",
        ("aws_db_instance", "VPCSecurityGroups")
        | ("aws_rds_cluster", "VpcSecurityGroupIds")
        | ("aws_instance", "SecurityGroupIds") => "vpc_security_group_ids",
        ("aws_api_gateway_rest_api" | "aws_apigatewayv2_api", "Body" | "DefinitionBody") => "body",
        ("aws_sfn_state_machine", "DefinitionString" | "Definition") => "definition",
        _ => return types::snake_case(key),
    };
    name.to_string()
}
