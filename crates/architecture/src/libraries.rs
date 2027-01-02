//! The libraries that show that a program uses a database or a service.

use std::borrow::Cow;

use crate::model::Kind;

#[derive(Clone)]
pub(crate) struct Library {
    pub(crate) used_id: Cow<'static, str>,
    pub(crate) name: Cow<'static, str>,
    pub(crate) kind: Kind,
}

macro_rules! libraries {
    ($($constant:ident = $id:literal, $name:literal, $kind:ident;)*) => {
        $(const $constant: Library = Library {
            used_id: Cow::Borrowed($id),
            name: Cow::Borrowed($name),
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
    APPSYNC = "appsync", "AppSync", Api;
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
    IAM_IDENTITY_CENTER = "iam-identity-center", "IAM Identity Center", Auth;
    ORGANIZATIONS = "aws-organizations", "AWS Organizations", CloudService;
    CLOUDTRAIL = "cloudtrail", "CloudTrail", CloudService;
    AZURE_BLOB_STORAGE = "azure-blob-storage", "Azure Blob Storage", Storage;
    AZURE_COSMOS_DB = "azure-cosmos-db", "Azure Cosmos DB", Database;
    AZURE_DATA_LAKE = "azure-data-lake", "Azure Data Lake Storage", Storage;
    AZURE_EVENT_HUBS = "azure-event-hubs", "Azure Event Hubs", Stream;
    AZURE_FILES = "azure-files", "Azure Files", Storage;
    AZURE_KEY_VAULT = "azure-key-vault", "Azure Key Vault", CloudService;
    AZURE_OPENAI = "azure-openai", "Azure OpenAI", Ai;
    AZURE_QUEUE_STORAGE = "azure-queue-storage", "Azure Queue Storage", Queue;
    AZURE_SERVICE_BUS = "azure-service-bus", "Azure Service Bus", Queue;
    AZURE_TABLE_STORAGE = "azure-table-storage", "Azure Table Storage", Database;
    GOOGLE_WORKSPACE = "google-workspace", "Google Workspace", ExternalService;
    FIREBASE_MESSAGING = "firebase-cloud-messaging", "Firebase Cloud Messaging", ExternalService;
    CLOUD_SQL = "cloud-sql", "Cloud SQL", Database;
    APP_STORE = "app-store", "App Store", ExternalService;
    GOOGLE_PLAY = "google-androidpublisher", "Google Play", ExternalService;
    FACEBOOK = "facebook", "Facebook", ExternalService;
    LINKEDIN = "linkedin", "LinkedIn", ExternalService;
    BITBUCKET = "bitbucket", "Bitbucket", ExternalService;
    WEB_PUSH = "web-push", "Web Push", ExternalService;
    SOLANA = "solana", "Solana", ExternalService;
    ETHEREUM = "ethereum", "Ethereum", ExternalService;
    BITCOIN = "bitcoin", "Bitcoin", ExternalService;
    PLAID = "plaid", "Plaid", ExternalService;
    PUSHER = "pusher", "Pusher", ExternalService;
    CHARGEBEE = "chargebee", "Chargebee", ExternalService;
    LIVEKIT = "livekit", "LiveKit", ExternalService;
    BACKBLAZE_B2 = "backblaze-b2", "Backblaze B2", Storage;
    PUSHOVER = "pushover", "Pushover", ExternalService;
    CASSANDRA = "cassandra", "Cassandra", Database;
    NEO4J = "neo4j", "Neo4j", Database;
    COUCHBASE = "couchbase", "Couchbase", Database;
    INFLUXDB = "influxdb", "InfluxDB", Database;
    RETHINKDB = "rethinkdb", "RethinkDB", Database;
    DGRAPH = "dgraph", "Dgraph", Database;
    ARANGODB = "arangodb", "ArangoDB", Database;
    SNOWFLAKE = "snowflake", "Snowflake", Database;
    DATABRICKS = "databricks", "Databricks", DataProcessing;
    TRINO = "trino", "Trino", DataProcessing;
    ORACLE = "oracle", "Oracle Database", Database;
    SUPABASE = "supabase", "Supabase", ExternalService;
    TURSO = "turso", "Turso", Database;
    ETCD = "etcd", "etcd", Database;
    BADGER = "badger", "Badger", Database;
    BBOLT = "bbolt", "bbolt", Database;
    PEBBLE = "pebble", "Pebble", Database;
    LEVELDB = "leveldb", "LevelDB", Database;
    DUCKDB = "duckdb", "DuckDB", Database;
    DATASTORE = "datastore", "Datastore", Database;
    BIGTABLE = "bigtable", "Bigtable", Database;
    VALKEY = "valkey", "Valkey", Cache;
    MEILISEARCH = "meilisearch", "Meilisearch", Search;
    TYPESENSE = "typesense", "Typesense", Search;
    ALGOLIA = "algolia", "Algolia", Search;
    QDRANT = "qdrant", "Qdrant", Search;
    WEAVIATE = "weaviate", "Weaviate", Search;
    MILVUS = "milvus", "Milvus", Search;
    PINECONE = "pinecone", "Pinecone", Search;
    NSQ = "nsq", "NSQ", Queue;
    PULSAR = "pulsar", "Pulsar", Broker;
    ROCKETMQ = "rocketmq", "RocketMQ", Broker;
    BEANSTALKD = "beanstalkd", "Beanstalkd", Queue;
    MQTT = "mqtt", "MQTT", Broker;
    TEMPORAL = "temporal", "Temporal", Workflow;
    CLOUD_TASKS = "cloud-tasks", "Cloud Tasks", Queue;
    OSS = "alibaba-oss", "Alibaba Cloud OSS", Storage;
    COS = "tencent-cos", "Tencent COS", Storage;
    CLOUDINARY = "cloudinary", "Cloudinary", Storage;
    DROPBOX = "dropbox", "Dropbox", Storage;
    MAILGUN = "mailgun", "Mailgun", Email;
    POSTMARK = "postmark", "Postmark", Email;
    RESEND = "resend", "Resend", Email;
    MAILJET = "mailjet", "Mailjet", Email;
    IMAP = "imap", "IMAP", Email;
    DISCORD = "discord", "Discord", ExternalService;
    TELEGRAM = "telegram", "Telegram", ExternalService;
    LINE = "line", "LINE", ExternalService;
    VONAGE = "vonage", "Vonage", ExternalService;
    MESSAGEBIRD = "messagebird", "MessageBird", ExternalService;
    APNS = "apns", "Apple Push Notification service", ExternalService;
    PAYPAL = "paypal", "PayPal", ExternalService;
    ADYEN = "adyen", "Adyen", ExternalService;
    BRAINTREE = "braintree", "Braintree", ExternalService;
    SQUARE = "square", "Square", ExternalService;
    PADDLE = "paddle", "Paddle", ExternalService;
    RAZORPAY = "razorpay", "Razorpay", ExternalService;
    OMISE = "omise", "Omise", ExternalService;
    PAYJP = "payjp", "PAY.JP", ExternalService;
    ALIPAY = "alipay", "Alipay", ExternalService;
    WECHAT_PAY = "wechat-pay", "WeChat Pay", ExternalService;
    MERCADO_PAGO = "mercado-pago", "Mercado Pago", ExternalService;
    AUTH0 = "auth0", "Auth0", Auth;
    OKTA = "okta", "Okta", Auth;
    KEYCLOAK = "keycloak", "Keycloak", Auth;
    CLERK = "clerk", "Clerk", Auth;
    WORKOS = "workos", "WorkOS", Auth;
    STYTCH = "stytch", "Stytch", Auth;
    ENTRA_ID = "entra-id", "Microsoft Entra ID", Auth;
    MICROSOFT_GRAPH = "microsoft-graph", "Microsoft Graph", ExternalService;
    LDAP = "ldap", "LDAP", Auth;
    FIREBASE = "firebase", "Firebase", ExternalService;
    VERTEX_AI = "vertex-ai", "Vertex AI", Ai;
    COHERE = "cohere", "Cohere", Ai;
    MISTRAL = "mistral", "Mistral AI", Ai;
    OLLAMA = "ollama", "Ollama", Ai;
    REPLICATE = "replicate", "Replicate", Ai;
    SALESFORCE = "salesforce", "Salesforce", ExternalService;
    NOTION = "notion", "Notion", ExternalService;
    JIRA = "jira", "Jira", ExternalService;
    GITLAB = "gitlab", "GitLab", ExternalService;
    ZENDESK = "zendesk", "Zendesk", ExternalService;
    SHOPIFY = "shopify", "Shopify", ExternalService;
    KINTONE = "kintone", "kintone", ExternalService;
    LAUNCHDARKLY = "launchdarkly", "LaunchDarkly", ExternalService;
    SEGMENT = "segment", "Segment", ExternalService;
    POSTHOG = "posthog", "PostHog", ExternalService;
    MIXPANEL = "mixpanel", "Mixpanel", ExternalService;
    AMPLITUDE = "amplitude", "Amplitude", ExternalService;
    CLOUDFLARE = "cloudflare", "Cloudflare", ExternalService;
    DIGITALOCEAN = "digitalocean", "DigitalOcean", ExternalService;
    HETZNER = "hetzner-cloud", "Hetzner Cloud", ExternalService;
    LINODE = "linode", "Linode", ExternalService;
    DOCKER = "docker", "Docker Engine", CloudService;
    KUBERNETES = "kubernetes", "Kubernetes API", CloudService;
    VAULT = "vault", "Vault", CloudService;
    CONSUL = "consul", "Consul", CloudService;
    ZOOKEEPER = "zookeeper", "ZooKeeper", CloudService;
}

const GO_PATH_PREFIXES: &[(&str, &Library)] = &[
    ("github.com/gocql/gocql", &CASSANDRA),
    ("github.com/apache/cassandra-gocql-driver", &CASSANDRA),
    ("github.com/neo4j/neo4j-go-driver", &NEO4J),
    ("github.com/couchbase/gocb", &COUCHBASE),
    ("github.com/influxdata/influxdb-client-go", &INFLUXDB),
    ("github.com/influxdata/influxdb1-client", &INFLUXDB),
    ("gopkg.in/rethinkdb/rethinkdb-go.v6", &RETHINKDB),
    ("github.com/rethinkdb/rethinkdb-go", &RETHINKDB),
    ("gopkg.in/gorethink/gorethink.v4", &RETHINKDB),
    ("github.com/dgraph-io/dgo", &DGRAPH),
    ("github.com/arangodb/go-driver", &ARANGODB),
    ("github.com/snowflakedb/gosnowflake", &SNOWFLAKE),
    ("github.com/databricks/databricks-sdk-go", &DATABRICKS),
    ("github.com/databricks/databricks-sql-go", &DATABRICKS),
    ("github.com/trinodb/trino-go-client", &TRINO),
    ("github.com/sijms/go-ora", &ORACLE),
    ("github.com/godror/godror", &ORACLE),
    ("github.com/supabase-community/supabase-go", &SUPABASE),
    ("github.com/tursodatabase/libsql-client-go", &TURSO),
    ("go.etcd.io/etcd/client/v2", &ETCD),
    ("go.etcd.io/etcd/client/v3", &ETCD),
    ("go.etcd.io/etcd/clientv3", &ETCD),
    ("github.com/dgraph-io/badger", &BADGER),
    ("go.etcd.io/bbolt", &BBOLT),
    ("github.com/boltdb/bolt", &BBOLT),
    ("github.com/syndtr/goleveldb", &LEVELDB),
    ("github.com/marcboeker/go-duckdb", &DUCKDB),
    ("github.com/duckdb/duckdb-go", &DUCKDB),
    ("cloud.google.com/go/datastore", &DATASTORE),
    ("cloud.google.com/go/bigtable", &BIGTABLE),
    ("github.com/valkey-io/valkey-go", &VALKEY),
    ("github.com/meilisearch/meilisearch-go", &MEILISEARCH),
    ("github.com/typesense/typesense-go", &TYPESENSE),
    ("github.com/algolia/algoliasearch-client-go", &ALGOLIA),
    ("github.com/qdrant/go-client", &QDRANT),
    ("github.com/weaviate/weaviate-go-client", &WEAVIATE),
    ("github.com/milvus-io/milvus-sdk-go", &MILVUS),
    ("github.com/milvus-io/milvus/client", &MILVUS),
    ("github.com/pinecone-io/go-pinecone", &PINECONE),
    ("github.com/nsqio/go-nsq", &NSQ),
    ("github.com/apache/pulsar-client-go", &PULSAR),
    ("github.com/apache/rocketmq-client-go", &ROCKETMQ),
    ("github.com/beanstalkd/go-beanstalk", &BEANSTALKD),
    ("github.com/eclipse/paho.mqtt.golang", &MQTT),
    ("go.temporal.io/sdk/client", &TEMPORAL),
    ("cloud.google.com/go/cloudtasks", &CLOUD_TASKS),
    ("github.com/aliyun/aliyun-oss-go-sdk", &OSS),
    ("github.com/tencentyun/cos-go-sdk-v5", &COS),
    ("github.com/cloudinary/cloudinary-go", &CLOUDINARY),
    ("github.com/dropbox/dropbox-sdk-go-unofficial", &DROPBOX),
    ("github.com/mailgun/mailgun-go", &MAILGUN),
    ("github.com/mrz1836/postmark", &POSTMARK),
    ("github.com/keighl/postmark", &POSTMARK),
    ("github.com/resend/resend-go", &RESEND),
    ("github.com/mailjet/mailjet-apiv3-go", &MAILJET),
    ("github.com/emersion/go-imap", &IMAP),
    ("github.com/bwmarrin/discordgo", &DISCORD),
    ("github.com/go-telegram-bot-api/telegram-bot-api", &TELEGRAM),
    ("gopkg.in/telebot.v3", &TELEGRAM),
    ("github.com/go-telegram/bot", &TELEGRAM),
    ("github.com/line/line-bot-sdk-go", &LINE),
    ("github.com/vonage/vonage-go-sdk", &VONAGE),
    ("github.com/messagebird/go-rest-api", &MESSAGEBIRD),
    ("github.com/sideshow/apns2", &APNS),
    ("github.com/plutov/paypal", &PAYPAL),
    ("github.com/adyen/adyen-go-api-library", &ADYEN),
    ("github.com/braintree-go/braintree-go", &BRAINTREE),
    ("github.com/square/square-go-sdk", &SQUARE),
    ("github.com/PaddleHQ/paddle-go-sdk", &PADDLE),
    ("github.com/razorpay/razorpay-go", &RAZORPAY),
    ("github.com/omise/omise-go", &OMISE),
    ("github.com/payjp/payjp-go", &PAYJP),
    ("github.com/smartwalle/alipay", &ALIPAY),
    ("github.com/wechatpay-apiv3/wechatpay-go", &WECHAT_PAY),
    ("github.com/mercadopago/sdk-go", &MERCADO_PAGO),
    ("github.com/auth0/go-auth0", &AUTH0),
    ("github.com/okta/okta-sdk-golang", &OKTA),
    ("github.com/Nerzal/gocloak", &KEYCLOAK),
    ("github.com/clerk/clerk-sdk-go", &CLERK),
    ("github.com/workos/workos-go", &WORKOS),
    ("github.com/stytchauth/stytch-go", &STYTCH),
    (
        "github.com/AzureAD/microsoft-authentication-library-for-go",
        &ENTRA_ID,
    ),
    ("github.com/microsoftgraph/msgraph-sdk-go", &MICROSOFT_GRAPH),
    ("github.com/go-ldap/ldap", &LDAP),
    ("firebase.google.com/go/messaging", &FIREBASE_MESSAGING),
    ("firebase.google.com/go/auth", &FIREBASE),
    ("firebase.google.com/go/db", &FIREBASE),
    ("firebase.google.com/go/v4/messaging", &FIREBASE_MESSAGING),
    ("firebase.google.com/go/v4/auth", &FIREBASE),
    ("firebase.google.com/go/v4/db", &FIREBASE),
    ("cloud.google.com/go/vertexai", &VERTEX_AI),
    ("cloud.google.com/go/aiplatform", &VERTEX_AI),
    ("github.com/cohere-ai/cohere-go", &COHERE),
    ("github.com/gage-technologies/mistral-go", &MISTRAL),
    ("github.com/ollama/ollama/api", &OLLAMA),
    ("github.com/replicate/replicate-go", &REPLICATE),
    ("github.com/simpleforce/simpleforce", &SALESFORCE),
    ("github.com/k-capehart/go-salesforce", &SALESFORCE),
    ("github.com/jomei/notionapi", &NOTION),
    ("github.com/andygrunwald/go-jira", &JIRA),
    ("github.com/ctreminiom/go-atlassian/jira", &JIRA),
    ("github.com/xanzy/go-gitlab", &GITLAB),
    ("gitlab.com/gitlab-org/api/client-go", &GITLAB),
    ("github.com/nukosuke/go-zendesk", &ZENDESK),
    ("github.com/bold-commerce/go-shopify", &SHOPIFY),
    ("github.com/kintone/go-kintone", &KINTONE),
    ("github.com/launchdarkly/go-server-sdk", &LAUNCHDARKLY),
    ("github.com/segmentio/analytics-go", &SEGMENT),
    ("gopkg.in/segmentio/analytics-go.v3", &SEGMENT),
    ("github.com/posthog/posthog-go", &POSTHOG),
    ("github.com/mixpanel/mixpanel-go", &MIXPANEL),
    ("github.com/amplitude/analytics-go", &AMPLITUDE),
    ("github.com/cloudflare/cloudflare-go", &CLOUDFLARE),
    ("github.com/digitalocean/godo", &DIGITALOCEAN),
    ("github.com/hetznercloud/hcloud-go", &HETZNER),
    ("github.com/linode/linodego", &LINODE),
    ("github.com/docker/docker/client", &DOCKER),
    ("github.com/moby/moby/client", &DOCKER),
    ("k8s.io/client-go/kubernetes", &KUBERNETES),
    ("k8s.io/client-go/dynamic", &KUBERNETES),
    ("sigs.k8s.io/controller-runtime/pkg/client", &KUBERNETES),
    ("github.com/hashicorp/vault/api", &VAULT),
    ("github.com/hashicorp/consul/api", &CONSUL),
    ("github.com/go-zookeeper/zk", &ZOOKEEPER),
    ("github.com/hibiken/asynq", &REDIS),
    ("github.com/gocraft/work", &REDIS),
    ("github.com/wagslane/go-rabbitmq", &RABBITMQ),
    (
        "github.com/Azure/azure-storage-blob-go",
        &AZURE_BLOB_STORAGE,
    ),
    ("github.com/Azure/azure-service-bus-go", &AZURE_SERVICE_BUS),
    ("github.com/Azure/azure-event-hubs-go", &AZURE_EVENT_HUBS),
    ("cloud.google.com/go/cloudsqlconn", &CLOUD_SQL),
    ("cloud.google.com/go/sql", &CLOUD_SQL),
    ("github.com/emersion/go-smtp", &SMTP),
    ("github.com/xhit/go-simple-mail", &SMTP),
    ("gopkg.in/mail.v2", &SMTP),
    ("github.com/go-mail/mail", &SMTP),
    ("github.com/shurcooL/githubv4", &GITHUB),
    ("github.com/opencensus-integrations/redigo", &REDIS),
    ("github.com/mediocregopher/radix", &REDIS),
    ("github.com/awa/go-iap/appstore", &APP_STORE),
    ("github.com/awa/go-iap/playstore", &GOOGLE_PLAY),
    ("golang.org/x/oauth2/facebook", &FACEBOOK),
    ("golang.org/x/oauth2/github", &GITHUB),
    ("golang.org/x/oauth2/gitlab", &GITLAB),
    ("golang.org/x/oauth2/slack", &SLACK),
    ("golang.org/x/oauth2/linkedin", &LINKEDIN),
    ("golang.org/x/oauth2/bitbucket", &BITBUCKET),
    ("golang.org/x/oauth2/microsoft", &ENTRA_ID),
    ("golang.org/x/oauth2/paypal", &PAYPAL),
    ("golang.org/x/oauth2/jira", &JIRA),
    ("github.com/SherClockHolmes/webpush-go", &WEB_PUSH),
    ("github.com/gagliardetto/solana-go/rpc", &SOLANA),
    ("github.com/ethereum/go-ethereum/ethclient", &ETHEREUM),
    ("github.com/btcsuite/btcd/rpcclient", &BITCOIN),
    ("github.com/plaid/plaid-go", &PLAID),
    ("github.com/pusher/pusher-http-go", &PUSHER),
    ("github.com/chargebee/chargebee-go", &CHARGEBEE),
    ("github.com/livekit/server-sdk-go", &LIVEKIT),
    ("github.com/Backblaze/blazer", &BACKBLAZE_B2),
    ("github.com/kurin/blazer", &BACKBLAZE_B2),
    ("github.com/appleboy/go-fcm", &FIREBASE_MESSAGING),
    ("github.com/gregdel/pushover", &PUSHOVER),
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

const AZURE_SDK_PREFIX: &str = "github.com/Azure/azure-sdk-for-go/";
const GOOGLE_CLOUD_PREFIX: &str = "cloud.google.com/go/";
const GOOGLE_API_PREFIX: &str = "google.golang.org/api/";

const AWS_SERVICE_PREFIXES: [&str; 2] = [
    "github.com/aws/aws-sdk-go-v2/service/",
    "github.com/aws/aws-sdk-go/service/",
];

fn aws_service_package(name: &str) -> Option<&'static Library> {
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
        "eventbridge" | "cloudwatchevents" => &EVENTBRIDGE,
        "scheduler" => &SCHEDULER,
        "kinesis" => &KINESIS,
        "firehose" => &FIREHOSE,
        "sfn" => &STEP_FUNCTIONS,
        "apigateway" | "apigatewayv2" | "apigatewaymanagementapi" => &API_GATEWAY,
        "appsync" => &APPSYNC,
        "elbv2" | "elasticloadbalancingv2" => &LOAD_BALANCING,
        "bedrock" | "bedrockruntime" | "bedrockagent" | "bedrockagentruntime" => &BEDROCK,
        "textract" => &TEXTRACT,
        "rekognition" => &REKOGNITION,
        "translate" => &TRANSLATE,
        "transcribe" | "transcribeservice" => &TRANSCRIBE,
        "comprehend" => &COMPREHEND,
        "polly" => &POLLY,
        "sagemaker" | "sagemakerruntime" => &SAGEMAKER,
        "ssoadmin" | "identitystore" => &IAM_IDENTITY_CENTER,
        "organizations" => &ORGANIZATIONS,
        "cloudtrail" => &CLOUDTRAIL,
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

pub(crate) fn is_within(path: &str, prefix: &str) -> bool {
    path.strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn shows_no_use(path: &str) -> bool {
    let last = path.rsplit('/').next().unwrap_or(path);
    last == "types"
        || last == "pgtype"
        || (path.starts_with("cloud.google.com/") && last.ends_with("pb"))
}

/// The packages that register a `database/sql` driver when they are imported.
const GO_SQL_DRIVERS: [&str; 10] = [
    "github.com/ClickHouse/clickhouse-go",
    "github.com/go-sql-driver/mysql",
    "github.com/godror/godror",
    "github.com/lib/pq",
    "github.com/marcboeker/go-duckdb",
    "github.com/mattn/go-sqlite3",
    "github.com/microsoft/go-mssqldb",
    "github.com/sijms/go-ora",
    "github.com/snowflakedb/gosnowflake",
    "modernc.org/sqlite",
];

pub(crate) fn is_go_sql_driver(path: &str) -> bool {
    GO_SQL_DRIVERS.iter().any(|driver| is_within(path, driver))
}

pub(crate) fn go(path: &str) -> Option<Library> {
    if shows_no_use(path) {
        return None;
    }
    if let Some(rest) = AWS_SERVICE_PREFIXES
        .iter()
        .find_map(|prefix| path.strip_prefix(prefix))
    {
        return aws(first_element(rest));
    }
    if is_pebble_database(path) {
        return Some(PEBBLE.clone());
    }
    if let Some((_, library)) = GO_PATH_PREFIXES
        .iter()
        .find(|(prefix, _)| is_within(path, prefix))
    {
        return Some((*library).clone());
    }
    if let Some(rest) = path.strip_prefix(AZURE_SDK_PREFIX) {
        return azure(rest);
    }
    if let Some(rest) = path.strip_prefix(GOOGLE_CLOUD_PREFIX) {
        return google_cloud(rest);
    }
    path.strip_prefix(GOOGLE_API_PREFIX).and_then(google_api)
}

/// Only the root package of the module opens a database.
fn is_pebble_database(path: &str) -> bool {
    path.strip_prefix("github.com/cockroachdb/pebble")
        .is_some_and(|rest| matches!(rest, "" | "/v2"))
}

fn first_element(path: &str) -> &str {
    path.split('/').next().unwrap_or(path)
}

fn named(id_prefix: &str, name_prefix: &str, service: &str, kind: Kind) -> Library {
    Library {
        used_id: format!("{id_prefix}-{}", service.replace(' ', "-")).into(),
        name: format!("{name_prefix} {service}").into(),
        kind,
    }
}

const AWS_MONITORING_AND_CREDENTIALS: [&str; 17] = [
    "amp",
    "applicationinsights",
    "applicationsignals",
    "cloudwatch",
    "cloudwatchevidently",
    "cloudwatchlogs",
    "cloudwatchrum",
    "grafana",
    "internetmonitor",
    "networkflowmonitor",
    "oam",
    "signin",
    "sso",
    "ssooidc",
    "sts",
    "synthetics",
    "xray",
];

fn aws(service: &str) -> Option<Library> {
    if AWS_MONITORING_AND_CREDENTIALS.contains(&service) {
        return None;
    }
    let known = aws_service_package(service).cloned();
    Some(known.unwrap_or_else(|| named("aws", "AWS", service, Kind::CloudService)))
}

fn azure(rest: &str) -> Option<Library> {
    let mut parts = rest.split('/');
    let service = match parts.next()? {
        "sdk" => {
            let area = parts.next()?;
            match area {
                "azcore" | "azidentity" | "internal" | "monitor" | "samples" | "template"
                | "tracing" => return None,
                "resourcemanager" => parts.next()?,
                _ => std::iter::once(area)
                    .chain(parts)
                    .find(|part| *part == "keyvault" || part.starts_with("az"))
                    .map_or(area, |part| part.strip_prefix("az").unwrap_or(part)),
            }
        }
        "services" => parts.find(|&part| part != "preview")?,
        _ => return None,
    };
    let library = match service {
        "appinsights" | "applicationinsights" | "monitor" | "operationalinsights" => return None,
        "blob" => &AZURE_BLOB_STORAGE,
        "cosmos" | "cosmos-db" | "cosmosdb" => &AZURE_COSMOS_DB,
        "datalake" => &AZURE_DATA_LAKE,
        "eventhubs" => &AZURE_EVENT_HUBS,
        "file" => &AZURE_FILES,
        "keyvault" => &AZURE_KEY_VAULT,
        "openai" => &AZURE_OPENAI,
        "queue" => &AZURE_QUEUE_STORAGE,
        "servicebus" => &AZURE_SERVICE_BUS,
        "tables" => &AZURE_TABLE_STORAGE,
        _ => return Some(named("azure", "Azure", service, Kind::CloudService)),
    };
    Some(library.clone())
}

const GOOGLE_CLOUD_MONITORING_AND_HELPERS: [&str; 13] = [
    "auth",
    "civil",
    "debugger",
    "errorreporting",
    "httpreplay",
    "iam",
    "internal",
    "logging",
    "longrunning",
    "monitoring",
    "profiler",
    "rpcreplay",
    "trace",
];

fn google_cloud(rest: &str) -> Option<Library> {
    let service = first_element(rest);
    let is_metadata = is_within(rest, "compute/metadata");
    if is_metadata || GOOGLE_CLOUD_MONITORING_AND_HELPERS.contains(&service) {
        return None;
    }
    Some(named(
        "google-cloud",
        "Google Cloud",
        service,
        Kind::CloudService,
    ))
}

const GOOGLE_API_MONITORING_AND_HELPERS: [&str; 13] = [
    "clouderrorreporting",
    "cloudprofiler",
    "cloudtrace",
    "googleapi",
    "iamcredentials",
    "idtoken",
    "impersonate",
    "internal",
    "logging",
    "monitoring",
    "oauth2",
    "sts",
    "transport",
];

/// The APIs of cloud products, with the names of their packages under `cloud.google.com/go/`.
const GOOGLE_API_CLOUD_PRODUCTS: [(&str, &str); 45] = [
    ("apigateway", "apigateway"),
    ("appengine", "appengine"),
    ("artifactregistry", "artifactregistry"),
    ("bigquery", "bigquery"),
    ("bigqueryconnection", "bigquery"),
    ("bigquerydatatransfer", "bigquery"),
    ("bigtableadmin", "bigtable"),
    ("cloudasset", "asset"),
    ("cloudbilling", "billing"),
    ("cloudbuild", "cloudbuild"),
    ("clouddeploy", "deploy"),
    ("cloudfunctions", "functions"),
    ("cloudkms", "kms"),
    ("cloudresourcemanager", "resourcemanager"),
    ("cloudscheduler", "scheduler"),
    ("cloudshell", "shell"),
    ("cloudtasks", "cloudtasks"),
    ("composer", "composer"),
    ("compute", "compute"),
    ("container", "container"),
    ("containeranalysis", "containeranalysis"),
    ("dataflow", "dataflow"),
    ("dataplex", "dataplex"),
    ("dataproc", "dataproc"),
    ("datastore", "datastore"),
    ("dns", "dns"),
    ("eventarc", "eventarc"),
    ("file", "filestore"),
    ("firestore", "firestore"),
    ("iam", "iam"),
    ("language", "language"),
    ("memcache", "memcache"),
    ("pubsub", "pubsub"),
    ("redis", "redis"),
    ("run", "run"),
    ("secretmanager", "secretmanager"),
    ("serviceusage", "serviceusage"),
    ("spanner", "spanner"),
    ("speech", "speech"),
    ("sqladmin", "sql"),
    ("storage", "storage"),
    ("translate", "translate"),
    ("vision", "vision"),
    ("workflowexecutions", "workflows"),
    ("workflows", "workflows"),
];

/// The package of a path under `google.golang.org/api/`, which ends in its version.
fn google_api(rest: &str) -> Option<Library> {
    let is_version = |part: &str| {
        part.strip_prefix('v')
            .is_some_and(|number| number.starts_with(|c: char| c.is_ascii_digit()))
    };
    let parts: Vec<&str> = rest
        .split('/')
        .take_while(|part| !is_version(part))
        .collect();
    if parts.len() == rest.split('/').count() {
        return None;
    }
    let first = *parts.first()?;
    if GOOGLE_API_MONITORING_AND_HELPERS.contains(&first) {
        return None;
    }
    if let Some((_, product)) = GOOGLE_API_CLOUD_PRODUCTS
        .iter()
        .find(|(api, _)| *api == first)
    {
        return go(&format!("{GOOGLE_CLOUD_PREFIX}{product}"));
    }
    let library = match first {
        "admin" | "calendar" | "chat" | "classroom" | "docs" | "drive" | "forms" | "gmail"
        | "groupssettings" | "licensing" | "sheets" | "slides" => &GOOGLE_WORKSPACE,
        "androidpublisher" => &GOOGLE_PLAY,
        "fcm" => &FIREBASE_MESSAGING,
        _ => {
            return Some(named(
                "google",
                "Google",
                &parts.join(" "),
                Kind::ExternalService,
            ));
        }
    };
    Some(library.clone())
}
