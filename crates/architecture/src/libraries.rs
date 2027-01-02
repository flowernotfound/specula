//! The libraries that show that a program uses a database or a service.

use crate::model::Kind;

pub(crate) struct Library {
    /// The part of the component ID after `uses:`.
    pub(crate) id: &'static str,
    pub(crate) name: &'static str,
    pub(crate) kind: Kind,
}

macro_rules! libraries {
    ($($constant:ident = $id:literal, $name:literal, $kind:ident;)*) => {
        $(const $constant: Library = Library {
            id: $id,
            name: $name,
            kind: Kind::$kind,
        };)*
    };
}

libraries! {
    POSTGRESQL = "postgresql", "PostgreSQL", Database;
    MYSQL = "mysql", "MySQL", Database;
    SQLITE = "sqlite", "SQLite", Database;
    SQL_SERVER = "sqlserver", "SQL Server", Database;
    MONGODB = "mongodb", "MongoDB", Database;
    CLICKHOUSE = "clickhouse", "ClickHouse", Database;
    SPANNER = "spanner", "Spanner", Database;
    FIRESTORE = "firestore", "Firestore", Database;
    BIGQUERY = "bigquery", "BigQuery", Database;
    REDIS = "redis", "Redis", Cache;
    MEMCACHED = "memcached", "Memcached", Cache;
    ELASTICSEARCH = "elasticsearch", "Elasticsearch", Search;
    OPENSEARCH = "opensearch", "OpenSearch", Search;
    KAFKA = "kafka", "Kafka", Stream;
    RABBITMQ = "rabbitmq", "RabbitMQ", Broker;
    NATS = "nats", "NATS", Broker;
    PUBSUB = "pubsub", "Pub/Sub", Topic;
    CLOUD_STORAGE = "cloud-storage", "Cloud Storage", Storage;
    SECRET_MANAGER = "secret-manager", "Secret Manager", CloudService;
    SMTP = "smtp", "SMTP", Email;
    POP3 = "pop3", "POP3", Email;
    STRIPE = "stripe", "Stripe", ExternalService;
    SENDGRID = "sendgrid", "SendGrid", Email;
    TWILIO = "twilio", "Twilio", ExternalService;
    OPENAI = "openai", "OpenAI", Ai;
    ANTHROPIC = "anthropic", "Anthropic", Ai;
    GEMINI = "gemini", "Gemini", Ai;
    SLACK = "slack", "Slack", ExternalService;
    GITHUB = "github", "GitHub", ExternalService;
    S3 = "s3", "S3", Storage;
    SQS = "sqs", "SQS", Queue;
    SNS = "sns", "SNS", Topic;
    DYNAMODB = "dynamodb", "DynamoDB", Database;
    RDS = "rds", "RDS", Database;
    REDSHIFT = "redshift", "Redshift", Database;
    ELASTICACHE = "elasticache", "ElastiCache", Cache;
    COGNITO = "cognito", "Cognito", Auth;
    SES = "ses", "SES", Email;
    CLOUDFRONT = "cloudfront", "CloudFront", Cdn;
    LAMBDA = "lambda", "Lambda", Function;
    EVENTBRIDGE = "eventbridge", "EventBridge", Event;
    SCHEDULER = "eventbridge-scheduler", "EventBridge Scheduler", Event;
    KINESIS = "kinesis", "Kinesis", Stream;
    FIREHOSE = "firehose", "Firehose", Stream;
    STEP_FUNCTIONS = "step-functions", "Step Functions", Workflow;
    API_GATEWAY = "api-gateway", "API Gateway", Api;
    LOAD_BALANCING = "elastic-load-balancing", "Elastic Load Balancing", LoadBalancer;
    BEDROCK = "bedrock", "Bedrock", Ai;
    TEXTRACT = "textract", "Textract", Ai;
    REKOGNITION = "rekognition", "Rekognition", Ai;
    TRANSLATE = "translate", "Translate", Ai;
    TRANSCRIBE = "transcribe", "Transcribe", Ai;
    COMPREHEND = "comprehend", "Comprehend", Ai;
    POLLY = "polly", "Polly", Ai;
    SAGEMAKER = "sagemaker", "SageMaker", Ai;
    ATHENA = "athena", "Athena", DataProcessing;
    GLUE = "glue", "Glue", DataProcessing;
    BATCH = "batch", "AWS Batch", DataProcessing;
    SECRETS_MANAGER = "secrets-manager", "Secrets Manager", CloudService;
    SSM = "ssm", "SSM Parameter Store", CloudService;
    KMS = "kms", "KMS", CloudService;
    CLOUDFORMATION = "cloudformation", "CloudFormation", CloudService;
    ECS = "ecs", "ECS", CloudService;
    EKS = "eks", "EKS", CloudService;
    ECR = "ecr", "ECR", CloudService;
    EC2 = "ec2", "EC2", CloudService;
    AUTO_SCALING = "auto-scaling", "EC2 Auto Scaling", CloudService;
    IAM = "iam", "IAM", CloudService;
    ROUTE_53 = "route53", "Route 53", CloudService;
    ACM = "acm", "ACM", CloudService;
    APPCONFIG = "appconfig", "AppConfig", CloudService;
    IOT = "iot", "IoT Core", CloudService;
}

/// Prefixes of import paths, matched at whole path elements.
const GO: [(&str, &Library); 62] = [
    ("github.com/jackc/pgx", &POSTGRESQL),
    ("github.com/lib/pq", &POSTGRESQL),
    ("github.com/go-pg/pg", &POSTGRESQL),
    ("github.com/uptrace/bun/driver/pgdriver", &POSTGRESQL),
    ("github.com/uptrace/bun/dialect/pgdialect", &POSTGRESQL),
    ("gorm.io/driver/postgres", &POSTGRESQL),
    ("cloud.google.com/go/alloydbconn", &POSTGRESQL),
    ("github.com/go-sql-driver/mysql", &MYSQL),
    ("gorm.io/driver/mysql", &MYSQL),
    ("github.com/mattn/go-sqlite3", &SQLITE),
    ("modernc.org/sqlite", &SQLITE),
    ("gorm.io/driver/sqlite", &SQLITE),
    ("github.com/glebarez/sqlite", &SQLITE),
    ("github.com/microsoft/go-mssqldb", &SQL_SERVER),
    ("gorm.io/driver/sqlserver", &SQL_SERVER),
    ("go.mongodb.org/mongo-driver/mongo", &MONGODB),
    ("go.mongodb.org/mongo-driver/v2/mongo", &MONGODB),
    ("github.com/ClickHouse/clickhouse-go", &CLICKHOUSE),
    ("gorm.io/driver/clickhouse", &CLICKHOUSE),
    ("cloud.google.com/go/spanner", &SPANNER),
    ("cloud.google.com/go/firestore", &FIRESTORE),
    ("cloud.google.com/go/bigquery", &BIGQUERY),
    ("github.com/redis/go-redis", &REDIS),
    ("github.com/go-redis/redis", &REDIS),
    ("github.com/gomodule/redigo", &REDIS),
    ("github.com/redis/rueidis", &REDIS),
    ("github.com/bradfitz/gomemcache", &MEMCACHED),
    ("github.com/elastic/go-elasticsearch", &ELASTICSEARCH),
    ("github.com/olivere/elastic", &ELASTICSEARCH),
    ("github.com/opensearch-project/opensearch-go", &OPENSEARCH),
    ("github.com/segmentio/kafka-go", &KAFKA),
    ("github.com/IBM/sarama", &KAFKA),
    ("github.com/Shopify/sarama", &KAFKA),
    ("github.com/confluentinc/confluent-kafka-go", &KAFKA),
    ("github.com/twmb/franz-go", &KAFKA),
    ("github.com/rabbitmq/amqp091-go", &RABBITMQ),
    ("github.com/streadway/amqp", &RABBITMQ),
    ("github.com/nats-io/nats.go", &NATS),
    ("cloud.google.com/go/pubsub", &PUBSUB),
    ("cloud.google.com/go/storage", &CLOUD_STORAGE),
    ("cloud.google.com/go/secretmanager", &SECRET_MANAGER),
    ("net/smtp", &SMTP),
    ("github.com/wneessen/go-mail", &SMTP),
    ("gopkg.in/gomail.v2", &SMTP),
    ("github.com/knadh/smtppool", &SMTP),
    ("github.com/jordan-wright/email", &SMTP),
    ("github.com/knadh/go-pop3", &POP3),
    ("github.com/stripe/stripe-go", &STRIPE),
    ("github.com/sendgrid/sendgrid-go", &SENDGRID),
    ("github.com/twilio/twilio-go", &TWILIO),
    ("github.com/sashabaranov/go-openai", &OPENAI),
    ("github.com/openai/openai-go", &OPENAI),
    ("github.com/anthropics/anthropic-sdk-go", &ANTHROPIC),
    ("github.com/google/generative-ai-go", &GEMINI),
    ("google.golang.org/genai", &GEMINI),
    ("github.com/slack-go/slack", &SLACK),
    ("github.com/google/go-github", &GITHUB),
    ("github.com/minio/minio-go", &S3),
    ("github.com/rhnvrm/simples3", &S3),
    ("github.com/aws/aws-sdk-go-v2/feature/s3/manager", &S3),
    (
        "github.com/aws/aws-sdk-go-v2/feature/s3/transfermanager",
        &S3,
    ),
    (
        "github.com/aws/aws-sdk-go-v2/feature/cloudfront/sign",
        &CLOUDFRONT,
    ),
];

const AWS_SERVICE_PREFIXES: [&str; 2] = [
    "github.com/aws/aws-sdk-go-v2/service/",
    "github.com/aws/aws-sdk-go/service/",
];

/// The names of the service packages of the AWS SDKs.
fn aws_service(name: &str) -> Option<&'static Library> {
    Some(match name {
        "s3" | "s3control" => &S3,
        "sqs" => &SQS,
        "sns" => &SNS,
        "dynamodb" | "dynamodbstreams" => &DYNAMODB,
        "rds" | "rdsdata" | "rdsdataservice" => &RDS,
        "redshift" | "redshiftdata" | "redshiftdataapiservice" => &REDSHIFT,
        "elasticache" => &ELASTICACHE,
        "opensearch" | "opensearchservice" | "elasticsearchservice" => &OPENSEARCH,
        "cognitoidentity" | "cognitoidentityprovider" => &COGNITO,
        "ses" | "sesv2" => &SES,
        "cloudfront" => &CLOUDFRONT,
        "lambda" => &LAMBDA,
        "eventbridge" => &EVENTBRIDGE,
        "scheduler" => &SCHEDULER,
        "kinesis" => &KINESIS,
        "firehose" => &FIREHOSE,
        "sfn" => &STEP_FUNCTIONS,
        "apigatewaymanagementapi" => &API_GATEWAY,
        "elbv2" | "elasticloadbalancingv2" => &LOAD_BALANCING,
        "bedrock" | "bedrockruntime" | "bedrockagentruntime" => &BEDROCK,
        "textract" => &TEXTRACT,
        "rekognition" => &REKOGNITION,
        "translate" => &TRANSLATE,
        "transcribe" | "transcribeservice" => &TRANSCRIBE,
        "comprehend" => &COMPREHEND,
        "polly" => &POLLY,
        "sagemakerruntime" => &SAGEMAKER,
        "athena" => &ATHENA,
        "glue" => &GLUE,
        "batch" => &BATCH,
        "secretsmanager" => &SECRETS_MANAGER,
        "ssm" => &SSM,
        "kms" => &KMS,
        "cloudformation" => &CLOUDFORMATION,
        "ecs" => &ECS,
        "eks" => &EKS,
        "ecr" => &ECR,
        "ec2" => &EC2,
        "autoscaling" => &AUTO_SCALING,
        "iam" => &IAM,
        "route53" => &ROUTE_53,
        "acm" => &ACM,
        "appconfig" | "appconfigdata" => &APPCONFIG,
        "iot" | "iotdataplane" => &IOT,
        _ => return None,
    })
}

/// Whether the package of the path only declares types: `types` of the AWS SDK, the generated
/// messages of Google APIs, and `pgtype`.
fn only_declares_types(path: &str) -> bool {
    let last = path.rsplit('/').next().unwrap_or(path);
    last == "types"
        || last == "pgtype"
        || (path.starts_with("cloud.google.com/") && last.ends_with("pb"))
}

pub(crate) fn go(path: &str) -> Option<&'static Library> {
    if only_declares_types(path) {
        return None;
    }
    if let Some(rest) = AWS_SERVICE_PREFIXES
        .iter()
        .find_map(|prefix| path.strip_prefix(prefix))
    {
        return aws_service(rest.split('/').next().unwrap_or(rest));
    }
    GO.iter()
        .find(|(prefix, _)| {
            path.strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
        .map(|&(_, library)| library)
}
