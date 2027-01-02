//! Dependencies on components that a string names by ARN or that a data source looks up by name.

use super::{analyze_files, dependencies};

// Summary: An ARN in an attribute leads to the component of that name in another root.
#[test]
fn arn_in_an_attribute_reaches_another_root() {
    // Arrange: A queue, and a root with a topic of its name and a function that holds both ARNs.
    let queue = r#"resource "aws_sqs_queue" "orders" {
  name = "shop-orders"
}
"#;
    let function = r#"resource "aws_lambda_function" "checkout" {
  environment {
    variables = {
      QUEUE = "arn:aws:sqs:eu-west-1:111111111111:shop-orders"
      TOPIC = "arn:aws:sns:eu-west-1:111111111111:shop-orders"
    }
  }
}
resource "aws_sns_topic" "orders" {
  name = "shop-orders"
}
"#;

    // Act: Analyze both roots.
    let result = analyze_files(&[
        ("envs/dev/data/main.tf", queue),
        ("envs/dev/app/main.tf", function),
    ]);

    // Assert: The function depends on the queue and the topic, each on the line of its ARN.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev/app:aws_lambda_function.checkout -> envs/dev/app:aws_sns_topic.orders \
             | Reference envs/dev/app/main.tf:5",
            "envs/dev/app:aws_lambda_function.checkout -> envs/dev/data:aws_sqs_queue.orders \
             | Reference envs/dev/app/main.tf:4",
        ]
    );
}

// Summary: The ARN form of each service names a resource of its type.
#[test]
fn arn_forms_name_their_resource_types() {
    let cases = [
        ("aws_sqs_queue", "name", "sqs:r:1:store"),
        ("aws_sns_topic", "name", "sns:r:1:store:1234"),
        ("aws_s3_bucket", "bucket", "s3:::store/reports/*"),
        (
            "aws_dynamodb_table",
            "name",
            "dynamodb:r:1:table/store/index/by-date",
        ),
        (
            "aws_lambda_function",
            "function_name",
            "lambda:r:1:function:store:live",
        ),
        (
            "aws_ecs_task_definition",
            "family",
            "ecs:r:1:task-definition/store:3",
        ),
        ("aws_ecs_service", "name", "ecs:r:1:service/main/store"),
        (
            "aws_sfn_state_machine",
            "name",
            "states:r:1:stateMachine:store",
        ),
        ("aws_kinesis_stream", "name", "kinesis:r:1:stream/store"),
        (
            "aws_kinesis_firehose_delivery_stream",
            "name",
            "firehose:r:1:deliverystream/store",
        ),
        (
            "aws_cloudwatch_event_bus",
            "name",
            "events:r:1:event-bus/store",
        ),
        (
            "aws_cloudwatch_event_rule",
            "name",
            "events:r:1:rule/main/store",
        ),
        ("aws_db_instance", "identifier", "rds:r:1:db:store"),
        (
            "aws_rds_cluster",
            "cluster_identifier",
            "rds:r:1:cluster:store",
        ),
        (
            "aws_lb",
            "name",
            "elasticloadbalancing:r:1:loadbalancer/app/store/50dc",
        ),
        (
            "aws_opensearch_domain",
            "domain_name",
            "es:r:1:domain/store/*",
        ),
        (
            "aws_elasticache_replication_group",
            "replication_group_id",
            "elasticache:r:1:replicationgroup:store",
        ),
        (
            "aws_elasticache_cluster",
            "cluster_id",
            "elasticache:r:1:cluster:store",
        ),
    ];
    for (resource_type, attribute, arn) in cases {
        // Arrange: A resource, and a function whose environment holds an ARN of its name.
        let main = format!(
            r#"resource "{resource_type}" "named" {{
  {attribute} = "store"
}}
resource "aws_lambda_function" "reader" {{
  environment {{
    variables = {{ TARGET = "arn:aws:{arn}" }}
  }}
}}
"#
        );

        // Act: Analyze the file.
        let result = analyze_files(&[("envs/dev/main.tf", &main)]);

        // Assert: The function depends on the resource.
        let dependencies = dependencies(&result);
        assert!(
            dependencies
                .iter()
                .any(|dependency| dependency.contains(&format!(
                    "aws_lambda_function.reader -> envs/dev:{resource_type}.named |"
                ))),
            "{resource_type}: {dependencies:?}"
        );
    }
}

// Summary: A policy resource ARN gives a dependency from the role user, also in JSON text.
#[test]
fn policy_resource_arns_reach_another_root() {
    // Arrange: A table and a bucket, and a role whose two policies name them.
    let data = r#"resource "aws_dynamodb_table" "orders" {
  name = "shop-orders"
}
resource "aws_s3_bucket" "reports" {
  bucket = "shop-reports"
}
"#;
    let app = r#"resource "aws_lambda_function" "checkout" {
  role = aws_iam_role.checkout.arn
}
resource "aws_iam_role" "checkout" {}
resource "aws_iam_role_policy" "orders" {
  role = aws_iam_role.checkout.id
  policy = jsonencode({
    Statement = [{
      Effect   = "Allow"
      Action   = "dynamodb:PutItem"
      Resource = "arn:aws:dynamodb:*:*:table/shop-orders"
    }]
  })
}
resource "aws_iam_role_policy" "reports" {
  role   = aws_iam_role.checkout.id
  policy = <<JSON
{"Statement": [{"Effect": "Allow", "Action": "s3:PutObject", "Resource": "arn:aws:s3:::shop-reports/*"}]}
JSON
}
"#;

    // Act: Analyze both roots.
    let result = analyze_files(&[
        ("envs/dev/data/main.tf", data),
        ("envs/dev/app/main.tf", app),
    ]);

    // Assert: Both are IAM dependencies on the line that holds the ARN or starts its text.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev/app:aws_lambda_function.checkout -> \
             envs/dev/data:aws_dynamodb_table.orders | IamPolicy envs/dev/app/main.tf:11",
            "envs/dev/app:aws_lambda_function.checkout -> envs/dev/data:aws_s3_bucket.reports \
             | IamPolicy envs/dev/app/main.tf:17",
        ]
    );
}

// Summary: A data source that looks a resource up by name leads to it in another root.
#[test]
fn data_source_reaches_the_resource_of_its_name() {
    // Arrange: A queue and a role, and a root that looks both up by name.
    let data = r#"resource "aws_sqs_queue" "orders" {
  name = "shop-orders"
}
resource "aws_iam_role" "worker" {
  name = "shop-worker"
}
resource "aws_iam_role_policy" "worker" {
  role = aws_iam_role.worker.id
  policy = jsonencode({
    Statement = [{ Effect = "Allow", Action = "sns:Publish", Resource = aws_sns_topic.news.arn }]
  })
}
resource "aws_sns_topic" "news" {}
"#;
    let app = r#"data "aws_sqs_queue" "orders" {
  name = "shop-orders"
}
data "aws_iam_role" "worker" {
  name = "shop-worker"
}
resource "aws_lambda_function" "checkout" {
  role = data.aws_iam_role.worker.arn
  environment {
    variables = { QUEUE = data.aws_sqs_queue.orders.url }
  }
}
"#;

    // Act: Analyze both roots.
    let result = analyze_files(&[
        ("envs/dev/data/main.tf", data),
        ("envs/dev/app/main.tf", app),
    ]);

    // Assert: The queue is a reference, and the topic comes from the policy of the role.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev/app:aws_lambda_function.checkout -> envs/dev/data:aws_sns_topic.news \
             | IamPolicy envs/dev/data/main.tf:10",
            "envs/dev/app:aws_lambda_function.checkout -> envs/dev/data:aws_sqs_queue.orders \
             | Reference envs/dev/app/main.tf:10",
        ]
    );
}

// Summary: A data source of a task definition is not followed.
#[test]
fn task_definition_data_source_is_not_followed() {
    // Arrange: A task definition, and a function that looks it up by family.
    let main = r#"resource "aws_ecs_task_definition" "report" {
  family = "shop-report"
}
data "aws_ecs_task_definition" "report" {
  task_definition = "shop-report"
}
resource "aws_lambda_function" "runner" {
  environment {
    variables = { TASK = data.aws_ecs_task_definition.report.arn }
  }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("envs/dev/main.tf", main)]);

    // Assert: There is no dependency.
    assert_eq!(dependencies(&result), [""; 0]);
}

// Summary: A literal target group ARN in a service definition routes from its load balancer.
#[test]
fn target_group_arn_in_a_definition_routes() {
    // Arrange: A load balancer that forwards to a named group, and a service that registers it.
    let ingress = r#"resource "aws_lb" "public" {}
resource "aws_lb_target_group" "api" {
  name = "shop-api"
}
resource "aws_lb_listener" "public" {
  load_balancer_arn = aws_lb.public.arn
  default_action {
    target_group_arn = aws_lb_target_group.api.arn
  }
}
"#;
    let configuration =
        "service: api\ntask_definition: taskdef.json\nservice_definition: servicedef.json\n";
    let task = r#"{ "family": "api", "containerDefinitions": [] }"#;
    let service = r#"{
  "loadBalancers": [
    { "targetGroupArn": "arn:aws:elasticloadbalancing:r:1:targetgroup/shop-api/6d0e" }
  ]
}"#;

    // Act: Analyze the files.
    let result = analyze_files(&[
        ("envs/dev/ingress/main.tf", ingress),
        ("deploy/dev/ecspresso.yml", configuration),
        ("deploy/dev/taskdef.json", task),
        ("deploy/dev/servicedef.json", service),
    ]);

    // Assert: The load balancer routes to the service.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev/ingress:aws_lb.public -> deploy/dev:ecspresso.yml \
             | Routing deploy/dev/servicedef.json:3"
        ]
    );
}

// Summary: A schedule reaches the task that it names by ARN or by the `TaskDefinition` of its input.
#[test]
fn schedule_reaches_the_task_that_it_names() {
    let long = format!(
        r#"input = "{{\"TaskDefinition\":\"shop-report\",\"Note\":\"{}\"}}""#,
        "x".repeat(400)
    );
    let cases = [
        (
            "an ARN with unknown account",
            r#"ecs_parameters {
      task_definition_arn = "arn:aws:ecs:${data.aws_region.here.name}:${data.aws_caller_identity.me.account_id}:task-definition/shop-report"
    }"#,
            4,
        ),
        (
            "an ARN in an object",
            r#"input = jsonencode({
      TaskDefinition = "arn:aws:ecs:r:1:task-definition/shop-report"
    })"#,
            4,
        ),
        (
            "an ARN in a string",
            r#"input = "{\"TaskDefinition\":\"arn:aws:ecs:r:1:task-definition/shop-report:3\"}""#,
            3,
        ),
        (
            "an ARN with a variable in JSON text",
            r#"input = <<JSON
{"TaskDefinition": "arn:aws:ecs:${var.service}:1:task-definition/shop-report"}
JSON"#,
            3,
        ),
        (
            "an object with a family",
            r#"input = jsonencode({
      TaskDefinition = "shop-report"
    })"#,
            3,
        ),
        ("a string of more than 400 characters", long.as_str(), 3),
        (
            "a string template with a variable",
            r#"input = "{\"Cluster\":\"${var.cluster}\",\"TaskDefinition\":\"shop-report\"}""#,
            3,
        ),
        ("JSON text in a local", "input = local.input", 3),
        (
            "JSON text with a revision",
            r#"input = <<JSON
{"Cluster": "${aws_ecs_cluster.main.arn}", "TaskDefinition": "${var.service}-report:7"}
JSON"#,
            3,
        ),
    ];
    for (name, target, line) in cases {
        // Arrange: A schedule, and a task definition file of that family.
        let main = format!(
            r#"resource "aws_scheduler_schedule" "nightly" {{
  target {{
    {target}
  }}
}}
resource "aws_ecs_cluster" "main" {{}}
variable "service" {{
  default = "shop"
}}
locals {{
  input = "{{\"TaskDefinition\":\"shop-report\"}}"
}}
"#
        );
        let task = r#"{ "family": "shop-report", "containerDefinitions": [] }"#;

        // Act: Analyze the files.
        let result = analyze_files(&[
            ("envs/dev/main.tf", &main),
            ("deploy/dev/taskdef.json", task),
        ]);

        // Assert: The schedule depends on the task.
        assert_eq!(
            dependencies(&result),
            [format!(
                "envs/dev:aws_scheduler_schedule.nightly -> deploy/dev:taskdef.json \
                 | Reference envs/dev/main.tf:{line}"
            )],
            "{name}"
        );
    }
}

fn reached(directory: &str, names: &[&str], arn: &str) -> Vec<String> {
    let mut buckets = String::from("variable \"env\" {}\nvariable \"stage\" {}\n");
    for (index, name) in names.iter().enumerate() {
        buckets.push_str(&format!(
            "resource \"aws_s3_bucket\" \"b{index}\" {{\n  bucket = \"{name}\"\n}}\n"
        ));
    }
    let function = format!(
        r#"variable "env" {{}}
variable "stage" {{}}
resource "aws_lambda_function" "reader" {{
  environment {{
    variables = {{ BUCKET = "{arn}" }}
  }}
}}
"#
    );
    let buckets_path = format!("{directory}/data/main.tf");
    let function_path = format!("{directory}/app/main.tf");
    let result = analyze_files(&[(&buckets_path, &buckets), (&function_path, &function)]);
    result
        .diagrams
        .iter()
        .flat_map(|diagram| &diagram.dependencies)
        .map(|dependency| {
            let (_, address) = dependency.to.as_str().rsplit_once('.').unwrap();
            let index: usize = address[1..].parse().unwrap();
            names[index].to_string()
        })
        .collect()
}

// Summary: An ARN with unknown parts reaches the one closest bucket, and a star reaches every bucket that it covers.
#[test]
fn unknown_parts_match_the_closest_name() {
    type Case = (
        &'static str,
        &'static [&'static str],
        &'static str,
        &'static [&'static str],
    );
    let cases: [Case; 12] = [
        (
            "the closest of two",
            &["app-${var.env}-ingest", "app-${var.env}-shipment-ingest"],
            "arn:aws:s3:::app-${var.stage}-ingest",
            &["app-${var.env}-ingest"],
        ),
        (
            "two equally close",
            &["app-blue", "app-gray"],
            "arn:aws:s3:::app-${var.env}",
            &[],
        ),
        (
            "the same variable before any other",
            &["app-${var.env}", "app-x"],
            "arn:aws:s3:::app-${var.env}",
            &["app-${var.env}"],
        ),
        (
            "not across a slash",
            &["app/eu/logs"],
            "arn:aws:s3:::app${var.env}logs",
            &[],
        ),
        (
            "a slash is not taken with the characters after a match",
            &["app-x/y", "app-blue"],
            "arn:aws:s3:::app-${var.env}",
            &["app-blue"],
        ),
        (
            "not across a colon",
            &["app:logs"],
            "arn:aws:s3:::app${var.env}logs",
            &[],
        ),
        (
            "at least one character",
            &["app-logs"],
            "arn:aws:s3:::app-${var.env}logs",
            &[],
        ),
        (
            "every name that a star covers",
            &["app-blue", "app-${var.env}", "web-blue"],
            "arn:aws:s3:::app-*",
            &["app-blue", "app-${var.env}"],
        ),
        (
            "a star beside a written name and a name with a variable",
            &["app-${var.env}", "app-blue"],
            "arn:aws:s3:::app-blue*",
            &["app-${var.env}", "app-blue"],
        ),
        (
            "a literal for a name with a variable",
            &["app-${var.env}"],
            "arn:aws:s3:::app-blue",
            &["app-${var.env}"],
        ),
        (
            "every character of an unknown part is counted",
            &["app-bl${var.env}", "app-${var.env}-${var.env}"],
            "arn:aws:s3:::app-blue-eu",
            &["app-bl${var.env}"],
        ),
        (
            "no known letter or digit",
            &["app-blue"],
            "arn:aws:s3:::*",
            &[],
        ),
    ];
    for (name, names, arn, expected) in cases {
        // Act: Analyze buckets of the names and a function that reads the ARN.
        let result = reached("envs/dev", names, arn);

        // Assert: The function reaches the expected buckets.
        assert_eq!(result, expected, "{name}");
    }
}

// Summary: Roots without an environment match unknown parts only of the same origin.
#[test]
fn unnamed_roots_need_the_same_origin() {
    let cases: [(&str, &str, &str, usize); 15] = [
        (
            "a different variable",
            "app-${var.env}",
            "arn:aws:s3:::app-${var.stage}",
            0,
        ),
        (
            "a literal for a variable",
            "app-${var.env}",
            "arn:aws:s3:::app-blue",
            0,
        ),
        (
            "the same variable",
            "app-${var.env}",
            "arn:aws:s3:::app-${var.env}",
            1,
        ),
        ("two literals", "app-blue", "arn:aws:s3:::app-blue", 1),
        (
            "a star over a written name",
            "app-blue",
            "arn:aws:s3:::app-*",
            1,
        ),
        (
            "the same variable before a star",
            "app-${var.env}-logs",
            "arn:aws:s3:::app-${var.env}-*",
            1,
        ),
        (
            "a different variable before a star",
            "app-${var.env}-logs",
            "arn:aws:s3:::app-${var.stage}-*",
            0,
        ),
        (
            "two unsupported functions before a star",
            "app-${upper(var.env)}-logs",
            "arn:aws:s3:::app-${upper(var.env)}-*",
            0,
        ),
        (
            "two unsupported functions",
            "app-${upper(var.env)}",
            "arn:aws:s3:::app-${upper(var.env)}",
            0,
        ),
        (
            "the same data attribute",
            "app-${data.aws_region.here.name}",
            "arn:aws:s3:::app-${data.aws_region.here.name}",
            1,
        ),
        (
            "different data sources",
            "app-${data.aws_region.here.name}",
            "arn:aws:s3:::app-${data.aws_partition.here.name}",
            0,
        ),
        (
            "different data attributes",
            "app-${data.aws_caller_identity.me.account_id}",
            "arn:aws:s3:::app-${data.aws_caller_identity.me.user_id}",
            0,
        ),
        (
            "the same attribute of a variable",
            "app-${var.names.blue}",
            "arn:aws:s3:::app-${var.names.blue}",
            1,
        ),
        (
            "different attributes of a variable",
            "app-${var.names.blue}",
            "arn:aws:s3:::app-${var.names.gray}",
            0,
        ),
        (
            "a variable and its attribute",
            "app-${var.names}",
            "arn:aws:s3:::app-${var.names.blue}",
            0,
        ),
    ];
    for (name, bucket, arn, expected) in cases {
        // Act: Analyze two roots whose paths name no environment.
        let result = reached("projects", &[bucket], arn);

        // Assert: The case says how many buckets the function reaches.
        assert_eq!(result.len(), expected, "{name}");
    }
}

// Summary: Each root without an environment matches unknown parts of different origins within itself.
#[test]
fn unnamed_root_guesses_within_itself() {
    // Arrange: Two roots, each with a bucket and a function that use different variables.
    let main = r#"resource "aws_s3_bucket" "logs" {
  bucket = "app-${var.env}"
}
resource "aws_lambda_function" "reader" {
  environment {
    variables = { BUCKET = "arn:aws:s3:::app-${var.stage}" }
  }
}
"#;

    // Act: Analyze both roots.
    let result = analyze_files(&[("project/main.tf", main), ("tool/main.tf", main)]);

    // Assert: Each function depends on the bucket of its root.
    assert_eq!(
        dependencies(&result),
        [
            "project:aws_lambda_function.reader -> project:aws_s3_bucket.logs | Reference project/main.tf:6",
            "tool:aws_lambda_function.reader -> tool:aws_s3_bucket.logs | Reference tool/main.tf:6",
        ]
    );
}

// Summary: A trigger written as an ARN still reaches the component that references were last read for.
#[test]
fn trigger_arn_reaches_the_last_component() {
    // Arrange: A mapping from the ARN of a queue that is declared after its function.
    let main = r#"resource "aws_lambda_function" "worker" {}
resource "aws_sqs_queue" "jobs" {
  name = "shop-jobs"
}
resource "aws_lambda_event_source_mapping" "jobs" {
  event_source_arn = "arn:aws:sqs:r:1:shop-jobs"
  function_name    = aws_lambda_function.worker.arn
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("envs/dev/main.tf", main)]);

    // Assert: The queue triggers the function.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev:aws_sqs_queue.jobs -> envs/dev:aws_lambda_function.worker \
             | Trigger envs/dev/main.tf:7"
        ]
    );
}

// Summary: A name never reaches a component of another environment.
#[test]
fn another_environment_is_not_reached() {
    // Arrange: A queue in each of two environments, and a function in one of them.
    let queue = r#"resource "aws_sqs_queue" "orders" {
  name = "shop-orders"
}
"#;
    let function = r#"resource "aws_lambda_function" "checkout" {
  environment {
    variables = { QUEUE = "arn:aws:sqs:r:1:shop-orders" }
  }
}
"#;

    // Act: Analyze the three roots.
    let result = analyze_files(&[
        ("envs/dev/data/main.tf", queue),
        ("envs/prod/data/main.tf", queue),
        ("envs/dev/app/main.tf", function),
    ]);

    // Assert: The function depends on the queue of its environment alone.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev/app:aws_lambda_function.checkout -> envs/dev/data:aws_sqs_queue.orders \
             | Reference envs/dev/app/main.tf:3"
        ]
    );
}

// Summary: Names are evaluated through locals, variables, modules, loops and functions.
#[test]
fn names_are_evaluated_from_expressions() {
    let cases = [
        (
            "a local and a variable default",
            r#"name = "${local.prefix}-orders""#,
        ),
        (
            "a module output",
            r#"name = "${module.naming.prefix}-orders""#,
        ),
        (
            "a resource name",
            r#"name = "${aws_sqs_queue.base.name}-orders""#,
        ),
        (
            "a conditional",
            r#"name = var.flag ? "shop-orders" : "shop-other""#,
        ),
        ("format", r#"name = format("%s-%s", "shop", "orders")"#),
        ("join", r#"name = join("-", ["shop", "orders"])"#),
        ("lower", r#"name = lower("SHOP-ORDERS")"#),
        ("replace", r#"name = replace("shop_orders", "_", "-")"#),
        ("try", r#"name = try(local.missing, "shop-orders")"#),
        ("coalesce", r#"name = coalesce(null, "", "shop-orders")"#),
        (
            "merge",
            r#"name = merge({ a = "x" }, { a = "shop-orders" })["a"]"#,
        ),
        ("concat", r#"name = concat([], ["shop-orders"])[0]"#),
        (
            "a for expression",
            r#"name = { for name in toset(["orders"]) : name => "shop-${name}" }["orders"]"#,
        ),
        (
            "the key of a for expression",
            r#"name = { for key, value in { orders = "shop" } : key => "${value}-${key}" }["orders"]"#,
        ),
        (
            "each key of a set",
            r#"for_each = toset(["orders"])
  name     = "shop-${each.key}""#,
        ),
        ("keys", r#"name = sort(keys({ shop-orders = 1 }))[0]"#),
        (
            "jsonencode",
            r#"name = nonsensitive(jsonencode("shop-orders"))"#,
        ),
    ];
    let naming = r#"output "prefix" {
  value = var.prefix
}
variable "prefix" {}
"#;
    for (name, arguments) in cases {
        // Arrange: A queue named by the arguments, and a function that looks it up.
        let main = format!(
            r#"variable "service" {{
  default = "shop"
}}
variable "flag" {{}}
locals {{
  prefix = var.service
}}
module "naming" {{
  source = "../../modules/naming"
  prefix = local.prefix
}}
resource "aws_sqs_queue" "base" {{
  name = "shop"
}}
resource "aws_sqs_queue" "orders" {{
  {arguments}
}}
"#
        );
        let app = r#"data "aws_sqs_queue" "orders" {
  name = "shop-orders"
}
resource "aws_lambda_function" "checkout" {
  environment {
    variables = { QUEUE = data.aws_sqs_queue.orders.url }
  }
}
"#;

        // Act: Analyze the module and two roots whose paths name no environment.
        let result = analyze_files(&[
            ("projects/data/main.tf", &main),
            ("projects/app/main.tf", app),
            ("modules/naming/main.tf", naming),
        ]);

        // Assert: The function depends on the queue.
        assert_eq!(
            dependencies(&result),
            [
                "projects/app:aws_lambda_function.checkout -> projects/data:aws_sqs_queue.orders \
                 | Reference projects/app/main.tf:6"
            ],
            "{name}"
        );
    }
}

// Summary: An ARN written with `format` is matched against the name of an external module.
#[test]
fn formatted_arn_reaches_an_external_module() {
    // Arrange: A queue of a registry module, and a function that formats its ARN.
    let queue = r#"module "orders" {
  source = "terraform-aws-modules/sqs/aws"
  name   = "shop-orders"
}
"#;
    let function = r#"resource "aws_lambda_function" "checkout" {
  environment {
    variables = {
      QUEUE = format("arn:aws:sqs:%s:%s:%s-orders", var.region, var.account, "shop")
    }
  }
}
"#;

    // Act: Analyze both roots.
    let result = analyze_files(&[
        ("envs/dev/data/main.tf", queue),
        ("envs/dev/app/main.tf", function),
    ]);

    // Assert: The function depends on the module.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev/app:aws_lambda_function.checkout -> envs/dev/data:module.orders \
             | Reference envs/dev/app/main.tf:4"
        ]
    );
}

// Summary: A resource that a `format` ARN takes a value from is a dependency on its line alone.
#[test]
fn formatted_arn_of_a_reference_is_read_once() {
    // Arrange: A function that formats the ARN of a bucket over two lines.
    let main = r#"resource "aws_s3_bucket" "logs" {
  bucket = "shop-logs"
}
resource "aws_lambda_function" "reader" {
  environment {
    variables = {
      BUCKET = format("arn:aws:s3:::%s",
      aws_s3_bucket.logs.bucket)
    }
  }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("envs/dev/main.tf", main)]);

    // Assert: The only evidence is the line of the reference.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev:aws_lambda_function.reader -> envs/dev:aws_s3_bucket.logs \
             | Reference envs/dev/main.tf:8"
        ]
    );
}

// Summary: A role ARN in the `role` of a function gives the permissions of the role of that name.
#[test]
fn role_arn_names_a_role() {
    // Arrange: A role that may send to a queue, and a function in another root with its ARN.
    let data = r#"resource "aws_sqs_queue" "jobs" {}
resource "aws_iam_role" "worker" {
  name = "shop-worker"
}
resource "aws_iam_role_policy" "worker" {
  role   = aws_iam_role.worker.id
  policy = jsonencode({ Statement = [{ Effect = "Allow", Action = "sqs:SendMessage", Resource = aws_sqs_queue.jobs.arn }] })
}
"#;
    let app = r#"resource "aws_lambda_function" "checkout" {
  role = "arn:aws:iam::111111111111:role/shop-worker"
}
"#;

    // Act: Analyze both roots.
    let result = analyze_files(&[
        ("envs/dev/data/main.tf", data),
        ("envs/dev/app/main.tf", app),
    ]);

    // Assert: The function depends on the queue by the policy.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev/app:aws_lambda_function.checkout -> envs/dev/data:aws_sqs_queue.jobs \
             | IamPolicy envs/dev/data/main.tf:7"
        ]
    );
}

// Summary: An ECS service ARN with a cluster reaches the service of an ecspresso configuration.
#[test]
fn service_arn_reaches_an_ecspresso_service() {
    // Arrange: An ecspresso service, and a function whose environment holds its ARN.
    let main = r#"resource "aws_lambda_function" "deployer" {
  environment {
    variables = { SERVICE = "arn:aws:ecs:r:1:service/main/shop-api" }
  }
}
"#;
    let configuration = "service: shop-api\ntask_definition: taskdef.json\n";
    let task = r#"{ "family": "api-task", "containerDefinitions": [] }"#;

    // Act: Analyze the files.
    let result = analyze_files(&[
        ("envs/dev/main.tf", main),
        ("deploy/dev/ecspresso.yml", configuration),
        ("deploy/dev/taskdef.json", task),
    ]);

    // Assert: The function depends on the service.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev:aws_lambda_function.deployer -> deploy/dev:ecspresso.yml \
             | Reference envs/dev/main.tf:3"
        ]
    );
}

// Summary: Each data source with a name leads to the resource of its type and name.
#[test]
fn data_sources_reach_their_resource_types() {
    let cases = [
        ("aws_sqs_queue", "name", "aws_sqs_queue", "name"),
        ("aws_sns_topic", "name", "aws_sns_topic", "name"),
        ("aws_s3_bucket", "bucket", "aws_s3_bucket", "bucket"),
        ("aws_dynamodb_table", "name", "aws_dynamodb_table", "name"),
        (
            "aws_lambda_function",
            "function_name",
            "aws_lambda_function",
            "function_name",
        ),
        ("aws_ecs_service", "service_name", "aws_ecs_service", "name"),
        (
            "aws_sfn_state_machine",
            "name",
            "aws_sfn_state_machine",
            "name",
        ),
        ("aws_kinesis_stream", "name", "aws_kinesis_stream", "name"),
        (
            "aws_kinesis_firehose_delivery_stream",
            "name",
            "aws_kinesis_firehose_delivery_stream",
            "name",
        ),
        (
            "aws_cloudwatch_event_bus",
            "name",
            "aws_cloudwatch_event_bus",
            "name",
        ),
        (
            "aws_api_gateway_rest_api",
            "name",
            "aws_api_gateway_rest_api",
            "name",
        ),
        (
            "aws_db_instance",
            "db_instance_identifier",
            "aws_db_instance",
            "identifier",
        ),
        (
            "aws_rds_cluster",
            "cluster_identifier",
            "aws_rds_cluster",
            "cluster_identifier",
        ),
        (
            "aws_elasticache_replication_group",
            "replication_group_id",
            "aws_elasticache_replication_group",
            "replication_group_id",
        ),
        (
            "aws_cognito_user_pools",
            "name",
            "aws_cognito_user_pool",
            "name",
        ),
        ("aws_lb", "name", "aws_lb", "name"),
    ];
    for (data_type, query, resource_type, attribute) in cases {
        // Arrange: A resource, and a function in another root that looks it up by name.
        let data = format!(
            r#"resource "{resource_type}" "named" {{
  {attribute} = "store"
}}
"#
        );
        let app = format!(
            r#"data "{data_type}" "found" {{
  {query} = "store"
}}
resource "aws_lambda_function" "reader" {{
  environment {{
    variables = {{ TARGET = data.{data_type}.found.arn }}
  }}
}}
"#
        );

        // Act: Analyze both roots.
        let result = analyze_files(&[
            ("envs/dev/data/main.tf", &data),
            ("envs/dev/app/main.tf", &app),
        ]);

        // Assert: The function depends on the resource.
        assert_eq!(
            dependencies(&result),
            [format!(
                "envs/dev/app:aws_lambda_function.reader -> envs/dev/data:{resource_type}.named \
                 | Reference envs/dev/app/main.tf:6"
            )],
            "{data_type}"
        );
    }
}

// Summary: A target group looked up by name routes from its load balancer.
#[test]
fn target_group_data_source_routes() {
    // Arrange: A load balancer that forwards to a named group, and a service that looks it up.
    let ingress = r#"resource "aws_lb" "public" {}
resource "aws_lb_target_group" "api" {
  name = "shop-api"
}
resource "aws_lb_listener" "public" {
  load_balancer_arn = aws_lb.public.arn
  default_action {
    target_group_arn = aws_lb_target_group.api.arn
  }
}
"#;
    let app = r#"data "aws_lb_target_group" "api" {
  name = "shop-api"
}
resource "aws_ecs_service" "api" {
  load_balancer {
    target_group_arn = data.aws_lb_target_group.api.arn
  }
}
"#;

    // Act: Analyze both roots.
    let result = analyze_files(&[
        ("envs/dev/ingress/main.tf", ingress),
        ("envs/dev/app/main.tf", app),
    ]);

    // Assert: The load balancer routes to the service.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev/ingress:aws_lb.public -> envs/dev/app:aws_ecs_service.api \
             | Routing envs/dev/app/main.tf:6"
        ]
    );
}

// Summary: A security group is not looked up by name, unlike a queue beside it.
#[test]
fn security_group_is_not_matched_by_name() {
    // Arrange: A database that allows a named group, and a function that looks the group up.
    let data = r#"resource "aws_security_group" "app" {
  name = "shop-app"
}
resource "aws_security_group" "db" {
  ingress {
    security_groups = [aws_security_group.app.id]
  }
}
resource "aws_db_instance" "main" {
  vpc_security_group_ids = [aws_security_group.db.id]
}
resource "aws_sqs_queue" "jobs" {
  name = "shop-jobs"
}
"#;
    let app = r#"data "aws_security_group" "app" {
  name = "shop-app"
}
data "aws_sqs_queue" "jobs" {
  name = "shop-jobs"
}
resource "aws_lambda_function" "api" {
  vpc_config {
    security_group_ids = [data.aws_security_group.app.id]
  }
  environment {
    variables = { QUEUE = data.aws_sqs_queue.jobs.url }
  }
}
"#;

    // Act: Analyze both roots.
    let result = analyze_files(&[
        ("envs/dev/data/main.tf", data),
        ("envs/dev/app/main.tf", app),
    ]);

    // Assert: The queue is the only dependency.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev/app:aws_lambda_function.api -> envs/dev/data:aws_sqs_queue.jobs \
             | Reference envs/dev/app/main.tf:12"
        ]
    );
}

// Summary: The name argument of each kind of external module is matched by ARN.
#[test]
fn external_modules_are_matched_by_name() {
    let cases = [
        ("sqs", "name", "sqs:r:1:store"),
        ("sns", "name", "sns:r:1:store"),
        ("s3-bucket", "bucket", "s3:::store"),
        ("lambda", "function_name", "lambda:r:1:function:store"),
        (
            "alb",
            "name",
            "elasticloadbalancing:r:1:loadbalancer/app/store/50dc",
        ),
        ("step-functions", "name", "states:r:1:stateMachine:store"),
        ("eventbridge", "bus_name", "events:r:1:event-bus/store"),
        ("dynamodb-table", "name", "dynamodb:r:1:table/store"),
        ("rds-aurora", "name", "rds:r:1:cluster:store"),
        ("rds", "identifier", "rds:r:1:db:store"),
    ];
    for (module, argument, arn) in cases {
        // Arrange: A registry module, and a function in another root with an ARN of its name.
        let data = format!(
            r#"module "named" {{
  source = "terraform-aws-modules/{module}/aws"
  {argument} = "store"
}}
"#
        );
        let app = format!(
            r#"resource "aws_lambda_function" "reader" {{
  environment {{
    variables = {{ TARGET = "arn:aws:{arn}" }}
  }}
}}
"#
        );

        // Act: Analyze both roots.
        let result = analyze_files(&[
            ("envs/dev/data/main.tf", &data),
            ("envs/dev/app/main.tf", &app),
        ]);

        // Assert: The function depends on the module.
        assert_eq!(
            dependencies(&result),
            [
                "envs/dev/app:aws_lambda_function.reader -> envs/dev/data:module.named \
                 | Reference envs/dev/app/main.tf:3"
            ],
            "{module}"
        );
    }
}

// Summary: A root without an environment that a definition brings into one needs the same origin.
#[test]
fn unnamed_root_of_an_environment_needs_the_same_origin() {
    // Arrange: A definition of `dev` reads a root without an environment, beside a `dev` root.
    let shared = r#"resource "aws_sqs_queue" "jobs" {}
resource "aws_s3_bucket" "guessed" {
  bucket = "app-${var.env}"
}
resource "aws_s3_bucket" "written" {
  bucket = "shop-logs"
}
"#;
    let app = r#"resource "aws_lambda_function" "reader" {
  environment {
    variables = {
      GUESSED = "arn:aws:s3:::app-${var.stage}"
      WRITTEN = "arn:aws:s3:::shop-logs"
    }
  }
}
"#;
    let task = r#"{ "family": "api", "containerDefinitions": [
  { "environment": [{ "name": "QUEUE", "value": "{{ tfstate `aws_sqs_queue.jobs.url` }}" }] } ] }"#;

    // Act: Analyze the files.
    let result = analyze_files(&[
        ("shared/main.tf", shared),
        ("envs/dev/app/main.tf", app),
        ("deploy/dev/taskdef.json", task),
    ]);

    // Assert: The function reaches the written name alone, beside the reference of the definition.
    assert_eq!(
        dependencies(&result),
        [
            "deploy/dev:taskdef.json -> shared:aws_sqs_queue.jobs \
             | Reference deploy/dev/taskdef.json:2",
            "envs/dev/app:aws_lambda_function.reader -> shared:aws_s3_bucket.written \
             | Reference envs/dev/app/main.tf:5",
        ]
    );
}

// Summary: Unknown parts of one origin at the ends of two names stand for the same text.
#[test]
fn a_shared_unknown_part_is_not_compared() {
    // Arrange: A function that may invoke the names that start like its own, in Terraform and in
    // a template.
    let terraform = r#"variable "stack" {}
resource "aws_lambda_function" "a" {
  function_name = "${var.stack}-A"
  role          = aws_iam_role.a.arn
}
resource "aws_lambda_function" "b" {
  function_name = "${var.stack}-B"
}
resource "aws_lambda_function" "c" {
  function_name = "${var.stack}-A-1"
}
resource "aws_iam_role" "a" {}
resource "aws_iam_role_policy" "a" {
  role   = aws_iam_role.a.id
  policy = jsonencode({ Statement = [{ Effect = "Allow", Action = "lambda:InvokeFunction", Resource = "arn:aws:lambda:*:*:function:${var.stack}-A-*" }] })
}
"#;
    let template = "Resources:
  A:
    Type: AWS::Serverless::Function
    Properties:
      FunctionName: !Sub '${AWS::StackName}-A'
      Policies:
        - Statement:
            - Effect: Allow
              Action: lambda:InvokeFunction
              Resource: !Sub 'arn:aws:lambda:*:*:function:${AWS::StackName}-A-*'
  B:
    Type: AWS::Serverless::Function
    Properties:
      FunctionName: !Sub '${AWS::StackName}-B'
  C:
    Type: AWS::Serverless::Function
    Properties:
      FunctionName: !Sub '${AWS::StackName}-A-1'
";

    // Act: Analyze each.
    let from_terraform = analyze_files(&[("main.tf", terraform)]);
    let from_template = analyze_files(&[("template.yaml", template)]);

    // Assert: Only the names that start with the whole name are allowed.
    assert_eq!(
        dependencies(&from_terraform),
        ["aws_lambda_function.a -> aws_lambda_function.c | IamPolicy main.tf:15"]
    );
    assert_eq!(
        dependencies(&from_template),
        ["template.yaml/A -> template.yaml/C | IamPolicy template.yaml:10"]
    );
}

// Summary: An unknown part that two names share at an end is not compared within one root, or in
// any root for a data source.
#[test]
fn only_a_shared_end_is_left_out_of_a_match() {
    let invoker = |name: &str| {
        format!(
            r#"resource "aws_lambda_function" "a" {{
  role = aws_iam_role.a.arn
}}
resource "aws_iam_role" "a" {{}}
resource "aws_iam_role_policy" "a" {{
  role   = aws_iam_role.a.id
  policy = jsonencode({{ Statement = [{{ Effect = "Allow", Action = "lambda:InvokeFunction", Resource = "arn:aws:lambda:*:*:function:{name}" }}] }})
}}
"#
        )
    };
    let target = |name: &str| {
        format!(
            r#"resource "aws_lambda_function" "b" {{
  function_name = "{name}"
}}
"#
        )
    };
    let (one, first, second) = (
        "envs/stg/main.tf",
        "a/envs/stg/main.tf",
        "b/envs/stg/main.tf",
    );
    let allowed = |from: &str, to: &str, file: &str| {
        format!("{from}:aws_lambda_function.a -> {to}:aws_lambda_function.b | IamPolicy {file}:7")
    };
    let within = allowed("envs/stg", "envs/stg", one);
    let across = allowed("a/envs/stg", "b/envs/stg", first);
    let data = "${data.aws_region.current.name}";
    let cases = [
        (
            "the same end in one root",
            "*-A-${var.x}".to_string(),
            "B-${var.x}".to_string(),
            false,
            None,
        ),
        (
            "ends of different origins",
            "${var.x}-A-*".to_string(),
            "${var.y}-B".to_string(),
            false,
            Some(&within),
        ),
        (
            "a variable in two roots",
            "${var.x}-A-*".to_string(),
            "${var.x}-B".to_string(),
            true,
            Some(&across),
        ),
        (
            "a data source in two roots",
            format!("{data}-A-*"),
            format!("{data}-B"),
            true,
            None,
        ),
    ];
    for (name, resource, function, is_apart, expected) in cases {
        // Arrange: A function that may invoke the names of the case, and a function.
        let (policy, named) = (invoker(&resource), target(&function));
        let joined = format!("{policy}{named}");
        let files = if is_apart {
            vec![(first, policy.as_str()), (second, named.as_str())]
        } else {
            vec![(one, joined.as_str())]
        };

        // Act: Analyze them.
        let found = dependencies(&analyze_files(&files));

        // Assert: The permission reaches the function as the case says.
        let expected: Vec<String> = expected.into_iter().cloned().collect();
        assert_eq!(found, expected, "{name}");
    }
}
