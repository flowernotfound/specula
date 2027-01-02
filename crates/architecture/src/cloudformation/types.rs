//! The resource types of CloudFormation, and the types of Terraform that they are written as.

/// `None` when the type is not written.
pub(super) fn terraform_type(resource_type: &str) -> Option<&'static str> {
    let name = resource_type.strip_prefix("AWS::")?;
    Some(match name {
        "Lambda::Function" | "Serverless::Function" => "aws_lambda_function",
        "Lambda::Alias" | "Lambda::Version" => "aws_lambda_alias",
        "Lambda::Url" => "aws_lambda_function_url",
        "Lambda::EventSourceMapping" => "aws_lambda_event_source_mapping",
        "Lambda::Permission" => "aws_lambda_permission",
        "Lambda::EventInvokeConfig" => "aws_lambda_function_event_invoke_config",
        "ECS::Service" => "aws_ecs_service",
        "ECS::TaskDefinition" => "aws_ecs_task_definition",
        "EKS::Cluster" => "aws_eks_cluster",
        "AppRunner::Service" => "aws_apprunner_service",
        "Batch::JobDefinition" => "aws_batch_job_definition",
        "Batch::JobQueue" => "aws_batch_job_queue",
        "EC2::Instance" => "aws_instance",
        "EC2::SpotFleet" => "aws_spot_instance_request",
        "AutoScaling::AutoScalingGroup" => "aws_autoscaling_group",
        "Lightsail::Instance" => "aws_lightsail_instance",
        "RDS::DBInstance" => "aws_db_instance",
        "RDS::DBCluster" => "aws_rds_cluster",
        "RDS::DBProxy" => "aws_db_proxy",
        "RDS::DBProxyTargetGroup" => "aws_db_proxy_target",
        "DocDB::DBCluster" => "aws_docdb_cluster",
        "Neptune::DBCluster" => "aws_neptune_cluster",
        "DynamoDB::Table" | "DynamoDB::GlobalTable" | "Serverless::SimpleTable" => {
            "aws_dynamodb_table"
        }
        "Redshift::Cluster" => "aws_redshift_cluster",
        "RedshiftServerless::Workgroup" => "aws_redshiftserverless_workgroup",
        "Timestream::Table" => "aws_timestreamwrite_table",
        "MemoryDB::Cluster" => "aws_memorydb_cluster",
        "ElastiCache::CacheCluster" => "aws_elasticache_cluster",
        "ElastiCache::ReplicationGroup" => "aws_elasticache_replication_group",
        "ElastiCache::ServerlessCache" => "aws_elasticache_serverless_cache",
        "DAX::Cluster" => "aws_dax_cluster",
        "OpenSearchService::Domain" => "aws_opensearch_domain",
        "Elasticsearch::Domain" => "aws_elasticsearch_domain",
        "OpenSearchServerless::Collection" => "aws_opensearchserverless_collection",
        "S3::Bucket" => "aws_s3_bucket",
        "EFS::FileSystem" => "aws_efs_file_system",
        "SQS::Queue" => "aws_sqs_queue",
        "SNS::Topic" => "aws_sns_topic",
        "SNS::Subscription" => "aws_sns_topic_subscription",
        "Kinesis::Stream" => "aws_kinesis_stream",
        "KinesisFirehose::DeliveryStream" => "aws_kinesis_firehose_delivery_stream",
        "MSK::Cluster" => "aws_msk_cluster",
        "MSK::ServerlessCluster" => "aws_msk_serverless_cluster",
        "AmazonMQ::Broker" => "aws_mq_broker",
        "Events::Rule" => "aws_cloudwatch_event_rule",
        "Events::EventBus" => "aws_cloudwatch_event_bus",
        "Scheduler::Schedule" => "aws_scheduler_schedule",
        "Pipes::Pipe" => "aws_pipes_pipe",
        "IoT::TopicRule" => "aws_iot_topic_rule",
        "StepFunctions::StateMachine" | "Serverless::StateMachine" => "aws_sfn_state_machine",
        "ApiGateway::RestApi" | "Serverless::Api" => "aws_api_gateway_rest_api",
        "ApiGateway::Method" => "aws_api_gateway_integration",
        "ApiGateway::Resource" => "aws_api_gateway_resource",
        "ApiGateway::Stage" => "aws_api_gateway_stage",
        "ApiGateway::Deployment" => "aws_api_gateway_deployment",
        "ApiGatewayV2::Api" | "Serverless::HttpApi" => "aws_apigatewayv2_api",
        "ApiGatewayV2::Integration" => "aws_apigatewayv2_integration",
        "ApiGatewayV2::Stage" => "aws_apigatewayv2_stage",
        "AppSync::GraphQLApi" | "Serverless::GraphQLApi" => "aws_appsync_graphql_api",
        "AppSync::DataSource" => "aws_appsync_datasource",
        "VpcLattice::Service" => "aws_vpclattice_service",
        "Transfer::Server" => "aws_transfer_server",
        "ElasticLoadBalancingV2::LoadBalancer" => "aws_lb",
        "ElasticLoadBalancingV2::TargetGroup" => "aws_lb_target_group",
        "ElasticLoadBalancingV2::Listener" => "aws_lb_listener",
        "ElasticLoadBalancingV2::ListenerRule" => "aws_lb_listener_rule",
        "ElasticLoadBalancing::LoadBalancer" => "aws_elb",
        "GlobalAccelerator::Accelerator" => "aws_globalaccelerator_accelerator",
        "CloudFront::Distribution" => "aws_cloudfront_distribution",
        "Amplify::App" => "aws_amplify_app",
        "Cognito::UserPool" => "aws_cognito_user_pool",
        "Cognito::IdentityPool" => "aws_cognito_identity_pool",
        "SES::EmailIdentity" => "aws_sesv2_email_identity",
        "Pinpoint::App" => "aws_pinpoint_app",
        "Glue::Job" => "aws_glue_job",
        "Glue::Crawler" => "aws_glue_crawler",
        "Athena::WorkGroup" => "aws_athena_workgroup",
        "EMR::Cluster" => "aws_emr_cluster",
        "EMRServerless::Application" => "aws_emrserverless_application",
        "KinesisAnalyticsV2::Application" => "aws_kinesisanalyticsv2_application",
        "KinesisAnalytics::Application" => "aws_kinesis_analytics_application",
        "Bedrock::Agent" => "aws_bedrockagent_agent",
        "Bedrock::KnowledgeBase" => "aws_bedrockagent_knowledge_base",
        "BedrockAgentCore::Runtime" => "aws_bedrockagentcore_agent_runtime",
        "SSM::Parameter" => "aws_ssm_parameter",
        "IAM::Role" => "aws_iam_role",
        "IAM::Policy" | "IAM::RolePolicy" => "aws_iam_role_policy",
        "IAM::ManagedPolicy" => "aws_iam_policy",
        "IAM::InstanceProfile" => "aws_iam_instance_profile",
        "EC2::SecurityGroup" => "aws_security_group",
        "EC2::SecurityGroupIngress" => "aws_security_group_rule",
        _ => return None,
    })
}

const SUPPLEMENTARY_SERVICES: &[&str] = &[
    "AccessAnalyzer",
    "ACMPCA",
    "Amplify",
    "AppConfig",
    "ApiGateway",
    "ApiGatewayV2",
    "ApplicationAutoScaling",
    "ApplicationInsights",
    "ApplicationSignals",
    "AppRunner",
    "AppSync",
    "Athena",
    "AutoScaling",
    "Backup",
    "Batch",
    "Bedrock",
    "Budgets",
    "CertificateManager",
    "Chatbot",
    "CloudFormation",
    "CloudFront",
    "CloudTrail",
    "CloudWatch",
    "CodeBuild",
    "CodeCommit",
    "CodeDeploy",
    "CodePipeline",
    "CodeStar",
    "CodeStarConnections",
    "Cognito",
    "Config",
    "DocDB",
    "DynamoDB",
    "EC2",
    "ECR",
    "ECS",
    "EFS",
    "EKS",
    "ElastiCache",
    "ElasticLoadBalancingV2",
    "Events",
    "EventSchemas",
    "Glue",
    "GuardDuty",
    "IAM",
    "IoT",
    "Kinesis",
    "KMS",
    "Lambda",
    "Logs",
    "MemoryDB",
    "MSK",
    "AmazonMQ",
    "Oam",
    "OpenSearchServerless",
    "Organizations",
    "Pinpoint",
    "RAM",
    "RDS",
    "ResourceGroups",
    "Route53",
    "RUM",
    "S3",
    "Scheduler",
    "SecretsManager",
    "SecurityHub",
    "ServiceDiscovery",
    "SES",
    "SNS",
    "SQS",
    "SSM",
    "StepFunctions",
    "Synthetics",
    "Transfer",
    "VpcLattice",
    "WAF",
    "WAFv2",
    "XRay",
];

/// The types of `AWS::Serverless` that are no component of their own.
const SUPPLEMENTARY_SERVERLESS: [&str; 5] = [
    "AWS::Serverless::Application",
    "AWS::Serverless::CapacityProvider",
    "AWS::Serverless::Connector",
    "AWS::Serverless::LayerVersion",
    "AWS::Serverless::NetworkConnector",
];

/// Whether a type that is not written is left out of the problems.
pub(super) fn is_supplementary(resource_type: &str) -> bool {
    if resource_type.starts_with("Custom::") || SUPPLEMENTARY_SERVERLESS.contains(&resource_type) {
        return true;
    }
    resource_type
        .strip_prefix("AWS::")
        .and_then(|name| name.split("::").next())
        .is_some_and(|service| SUPPLEMENTARY_SERVICES.contains(&service))
}

/// The attribute that a `Ref` of a resource of the Terraform type gives.
pub(super) fn ref_attribute(terraform_type: &str) -> &'static str {
    match terraform_type {
        "aws_s3_bucket" => "bucket",
        "aws_lambda_function" => "function_name",
        "aws_sqs_queue" => "url",
        "aws_sns_topic"
        | "aws_sfn_state_machine"
        | "aws_lb"
        | "aws_lb_target_group"
        | "aws_lb_listener"
        | "aws_ecs_service"
        | "aws_ecs_task_definition" => "arn",
        "aws_db_instance" => "identifier",
        "aws_rds_cluster" => "cluster_identifier",
        "aws_dynamodb_table"
        | "aws_iam_role"
        | "aws_kinesis_stream"
        | "aws_kinesis_firehose_delivery_stream"
        | "aws_cloudwatch_event_bus"
        | "aws_cloudwatch_event_rule"
        | "aws_scheduler_schedule"
        | "aws_ssm_parameter" => "name",
        _ => "id",
    }
}

/// The attribute that stands for the `Fn::GetAtt` attribute of CloudFormation.
pub(super) fn get_attribute(attribute: &str) -> String {
    match attribute {
        "QueueName" | "TopicName" | "TargetGroupName" | "Name" => "name".to_string(),
        "TopicArn" | "TargetGroupArn" => "arn".to_string(),
        other => snake_case(other),
    }
}

/// `VpcSubnetIds` to `vpc_subnet_ids`. Characters that a name cannot have become `_`.
pub(super) fn snake_case(name: &str) -> String {
    let characters: Vec<char> = name.chars().collect();
    let mut written = String::with_capacity(name.len() + 4);
    for (index, &character) in characters.iter().enumerate() {
        if !character.is_ascii_alphanumeric() {
            written.push('_');
            continue;
        }
        if character.is_ascii_uppercase() && index > 0 {
            let previous = characters[index - 1];
            let is_word_start = previous.is_ascii_lowercase()
                || previous.is_ascii_digit()
                || (previous.is_ascii_uppercase()
                    && characters
                        .get(index + 1)
                        .is_some_and(char::is_ascii_lowercase));
            if is_word_start {
                written.push('_');
            }
        }
        written.push(character.to_ascii_lowercase());
    }
    written
}
