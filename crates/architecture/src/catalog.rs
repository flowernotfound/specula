//! The table of resource types and of widely used external modules.

use crate::model::Kind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    Component(Kind, &'static str),
    /// A part of another resource, named by the attribute that refers to the owner.
    Part(&'static str),
    /// Read to find dependencies, or of no interest to a diagram.
    Supplementary,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModuleClass {
    Component(Kind, &'static str),
    /// A security group made by a module, whose rules are in its arguments.
    SecurityGroup,
    /// The notifications of an S3 bucket, given as arguments.
    Notification,
    Supplementary,
    Unknown,
}

pub(crate) fn classify(resource_type: &str) -> Class {
    component(resource_type)
        .map(|(kind, service)| Class::Component(kind, service))
        .or_else(|| part(resource_type).map(Class::Part))
        .unwrap_or_else(|| {
            if is_supplementary(resource_type) {
                Class::Supplementary
            } else {
                Class::Unsupported
            }
        })
}

fn component(resource_type: &str) -> Option<(Kind, &'static str)> {
    use Kind::*;
    Some(match resource_type {
        "aws_lambda_function" => (Function, "AWS Lambda"),
        "aws_ecs_service" | "aws_ecs_task_definition" | "aws_ecs_express_gateway_service" => {
            (Container, "Amazon ECS")
        }
        "aws_eks_cluster" => (Container, "Amazon EKS"),
        "aws_apprunner_service" => (Container, "AWS App Runner"),
        "aws_batch_job_definition" | "aws_batch_job_queue" => (Container, "AWS Batch"),
        "aws_instance" | "aws_spot_instance_request" => (Server, "Amazon EC2"),
        "aws_autoscaling_group" => (Server, "Amazon EC2 Auto Scaling"),
        "aws_lightsail_instance" => (Server, "Amazon Lightsail"),
        "aws_db_instance" => (Database, "Amazon RDS"),
        "aws_rds_cluster" => (Database, "Amazon Aurora"),
        "aws_db_proxy" => (Database, "Amazon RDS Proxy"),
        "aws_docdb_cluster" => (Database, "Amazon DocumentDB"),
        "aws_neptune_cluster" => (Database, "Amazon Neptune"),
        "aws_dynamodb_table" => (Database, "Amazon DynamoDB"),
        "aws_redshift_cluster" | "aws_redshiftserverless_workgroup" => {
            (Database, "Amazon Redshift")
        }
        "aws_timestreamwrite_table" => (Database, "Amazon Timestream"),
        "aws_memorydb_cluster" => (Database, "Amazon MemoryDB"),
        "aws_elasticache_cluster"
        | "aws_elasticache_replication_group"
        | "aws_elasticache_serverless_cache" => (Cache, "Amazon ElastiCache"),
        "aws_dax_cluster" => (Cache, "Amazon DynamoDB Accelerator"),
        "aws_opensearch_domain"
        | "aws_elasticsearch_domain"
        | "aws_opensearchserverless_collection" => (Search, "Amazon OpenSearch Service"),
        "aws_s3_bucket" => (Storage, "Amazon S3"),
        "aws_efs_file_system" => (Storage, "Amazon EFS"),
        "aws_sqs_queue" => (Queue, "Amazon SQS"),
        "aws_sns_topic" => (Topic, "Amazon SNS"),
        "aws_kinesis_stream" => (Stream, "Amazon Kinesis Data Streams"),
        "aws_kinesis_firehose_delivery_stream" => (Stream, "Amazon Data Firehose"),
        "aws_msk_cluster" | "aws_msk_serverless_cluster" => (Broker, "Amazon MSK"),
        "aws_mq_broker" => (Broker, "Amazon MQ"),
        "aws_cloudwatch_event_rule" | "aws_cloudwatch_event_bus" => (Event, "Amazon EventBridge"),
        "aws_scheduler_schedule" => (Event, "Amazon EventBridge Scheduler"),
        "aws_pipes_pipe" => (Event, "Amazon EventBridge Pipes"),
        "aws_iot_topic_rule" => (Event, "AWS IoT Core"),
        "aws_sfn_state_machine" => (Workflow, "AWS Step Functions"),
        "aws_api_gateway_rest_api" | "aws_apigatewayv2_api" => (Api, "Amazon API Gateway"),
        "aws_appsync_graphql_api" => (Api, "AWS AppSync"),
        "aws_vpclattice_service" => (Api, "Amazon VPC Lattice"),
        "aws_transfer_server" => (Api, "AWS Transfer Family"),
        "aws_lb" | "aws_alb" | "aws_elb" => (LoadBalancer, "Elastic Load Balancing"),
        "aws_globalaccelerator_accelerator" => (LoadBalancer, "AWS Global Accelerator"),
        "aws_cloudfront_distribution" => (Cdn, "Amazon CloudFront"),
        "aws_amplify_app" => (Cdn, "AWS Amplify"),
        "aws_cognito_user_pool" | "aws_cognito_identity_pool" => (Auth, "Amazon Cognito"),
        "aws_sesv2_email_identity" | "aws_ses_domain_identity" | "aws_ses_email_identity" => {
            (Email, "Amazon SES")
        }
        "aws_pinpoint_app" => (Email, "Amazon Pinpoint"),
        "aws_glue_job" | "aws_glue_crawler" => (DataProcessing, "AWS Glue"),
        "aws_athena_workgroup" => (DataProcessing, "Amazon Athena"),
        "aws_emr_cluster" | "aws_emrserverless_application" => (DataProcessing, "Amazon EMR"),
        "aws_kinesisanalyticsv2_application" | "aws_kinesis_analytics_application" => {
            (DataProcessing, "Amazon Managed Service for Apache Flink")
        }
        "aws_bedrockagent_agent" | "aws_bedrockagent_knowledge_base" => (Ai, "Amazon Bedrock"),
        "aws_bedrockagentcore_agent_runtime" => (Ai, "Amazon Bedrock AgentCore"),
        _ => return None,
    })
}

fn part(resource_type: &str) -> Option<&'static str> {
    Some(match resource_type {
        "aws_lambda_alias" | "aws_lambda_function_url" => "function_name",
        "aws_sqs_queue_policy" => "queue_url",
        "aws_sns_topic_policy" => "arn",
        "aws_api_gateway_stage" | "aws_api_gateway_deployment" | "aws_api_gateway_resource" => {
            "rest_api_id"
        }
        "aws_apigatewayv2_stage" => "api_id",
        "aws_rds_cluster_instance"
        | "aws_rds_cluster_endpoint"
        | "aws_docdb_cluster_instance"
        | "aws_neptune_cluster_instance" => "cluster_identifier",
        "aws_db_proxy_endpoint" => "db_proxy_name",
        "aws_eks_node_group" | "aws_eks_fargate_profile" | "aws_eks_addon" => "cluster_name",
        "aws_lb_listener" | "aws_alb_listener" => "load_balancer_arn",
        "aws_lb_listener_rule" | "aws_alb_listener_rule" => "listener_arn",
        "aws_s3_bucket_notification" => return None,
        other if other.starts_with("aws_s3_bucket_") => "bucket",
        _ => return None,
    })
}

const SUPPLEMENTARY_PROVIDERS: [&str; 8] = [
    "random_",
    "null_",
    "time_",
    "tls_",
    "archive_",
    "local_",
    "external_",
    "cloudinit_",
];

const SUPPLEMENTARY_PREFIXES: &[&str] = &[
    "aws_accessanalyzer_",
    "aws_acm",
    "aws_alb_",
    "aws_ami",
    "aws_api_gateway_",
    "aws_apigatewayv2_",
    "aws_appautoscaling_",
    "aws_apprunner_",
    "aws_appsync_",
    "aws_athena_",
    "aws_autoscaling_",
    "aws_backup_",
    "aws_batch_",
    "aws_bedrock_",
    "aws_bedrockagent_",
    "aws_budgets_",
    "aws_ce_",
    "aws_chatbot_",
    "aws_cloudformation_",
    "aws_cloudfront_",
    "aws_cloudtrail",
    "aws_cloudwatch_",
    "aws_codebuild_",
    "aws_codecommit_",
    "aws_codedeploy_",
    "aws_codepipeline",
    "aws_codestar",
    "aws_cognito_",
    "aws_config_",
    "aws_cur_",
    "aws_customer_gateway",
    "aws_db_",
    "aws_default_",
    "aws_docdb_",
    "aws_dynamodb_",
    "aws_ebs_",
    "aws_ec2_",
    "aws_ecr",
    "aws_ecs_",
    "aws_efs_",
    "aws_egress_only_",
    "aws_eip",
    "aws_eks_",
    "aws_elasticache_",
    "aws_elasticsearch_",
    "aws_flow_log",
    "aws_glue_",
    "aws_guardduty_",
    "aws_iam_",
    "aws_inspector",
    "aws_internet_gateway",
    "aws_key_pair",
    "aws_kinesis_",
    "aws_kms_",
    "aws_lambda_",
    "aws_launch_",
    "aws_lb_",
    "aws_msk_",
    "aws_mq_",
    "aws_nat_gateway",
    "aws_neptune_",
    "aws_network",
    "aws_opensearch",
    "aws_organizations_",
    "aws_pinpoint_",
    "aws_placement_group",
    "aws_quicksight_",
    "aws_ram_",
    "aws_rbin_",
    "aws_rds_",
    "aws_resourcegroups_",
    "aws_route",
    "aws_s3_",
    "aws_scheduler_",
    "aws_secretsmanager_",
    "aws_security_group",
    "aws_securityhub_",
    "aws_service_discovery_",
    "aws_servicecatalog",
    "aws_servicequotas_",
    "aws_ses_",
    "aws_sesv2_",
    "aws_sfn_",
    "aws_shield_",
    "aws_sns_",
    "aws_sqs_",
    "aws_ssm_",
    "aws_ssoadmin_",
    "aws_subnet",
    "aws_synthetics_",
    "aws_transfer_",
    "aws_volume_attachment",
    "aws_vpc",
    "aws_vpn_",
    "aws_waf",
    "aws_xray_",
];

fn is_supplementary(resource_type: &str) -> bool {
    resource_type == "terraform_data"
        || SUPPLEMENTARY_PROVIDERS
            .iter()
            .chain(SUPPLEMENTARY_PREFIXES)
            .any(|prefix| resource_type.starts_with(prefix))
}

/// The module name and submodule of a `terraform-aws-modules` source, from the registry or GitHub.
fn official_module(source: &str) -> Option<(&str, &str)> {
    let source = source.split('?').next().unwrap_or(source);
    if let Some((_, rest)) = source.split_once("terraform-aws-modules/terraform-aws-") {
        let (name, submodule) = rest.split_once("//").unwrap_or((rest, ""));
        return Some((name.trim_end_matches(".git"), submodule));
    }
    let rest = source
        .strip_prefix("registry.terraform.io/")
        .unwrap_or(source)
        .strip_prefix("terraform-aws-modules/")?;
    let (path, submodule) = rest.split_once("//").unwrap_or((rest, ""));
    Some((path.strip_suffix("/aws")?, submodule))
}

pub(crate) fn classify_module(source: &str) -> ModuleClass {
    use Kind::*;
    use ModuleClass::{Component, Notification, SecurityGroup, Supplementary, Unknown};
    let Some((name, submodule)) = official_module(source) else {
        return Unknown;
    };
    match (name, submodule) {
        ("lambda", "") => Component(Function, "AWS Lambda"),
        ("ecs", "" | "modules/service" | "modules/express-service") => {
            Component(Container, "Amazon ECS")
        }
        ("eks", "") => Component(Container, "Amazon EKS"),
        ("app-runner", "") => Component(Container, "AWS App Runner"),
        ("batch", "") => Component(Container, "AWS Batch"),
        ("ec2-instance", "") => Component(Server, "Amazon EC2"),
        ("autoscaling", "") => Component(Server, "Amazon EC2 Auto Scaling"),
        ("rds", "") => Component(Database, "Amazon RDS"),
        ("rds-aurora", "") => Component(Database, "Amazon Aurora"),
        ("rds-proxy", "") => Component(Database, "Amazon RDS Proxy"),
        ("dynamodb-table", "") => Component(Database, "Amazon DynamoDB"),
        ("redshift", "") => Component(Database, "Amazon Redshift"),
        ("elasticache", "") => Component(Cache, "Amazon ElastiCache"),
        ("opensearch", "") => Component(Search, "Amazon OpenSearch Service"),
        ("s3-bucket", "") => Component(Storage, "Amazon S3"),
        ("s3-bucket", "modules/notification") => Notification,
        ("efs", "") => Component(Storage, "Amazon EFS"),
        ("sqs", "") => Component(Queue, "Amazon SQS"),
        ("sns", "") => Component(Topic, "Amazon SNS"),
        ("msk-kafka-cluster", "") => Component(Broker, "Amazon MSK"),
        ("eventbridge", "") => Component(Event, "Amazon EventBridge"),
        ("step-functions", "") => Component(Workflow, "AWS Step Functions"),
        ("apigateway-v2", "") => Component(Api, "Amazon API Gateway"),
        ("appsync", "") => Component(Api, "AWS AppSync"),
        ("alb", "") => Component(LoadBalancer, "Elastic Load Balancing"),
        ("cloudfront", "") => Component(Cdn, "Amazon CloudFront"),
        ("security-group", _) => SecurityGroup,
        (
            "acm" | "cloudwatch" | "ecr" | "iam" | "key-pair" | "kms" | "route53"
            | "secrets-manager" | "ssm-parameter" | "vpc",
            _,
        ) => Supplementary,
        ("ecs" | "eks" | "lambda" | "rds" | "s3-bucket", submodule) if !submodule.is_empty() => {
            Supplementary
        }
        _ => Unknown,
    }
}
