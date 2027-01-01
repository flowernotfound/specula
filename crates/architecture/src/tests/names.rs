//! Dependencies on components that a string names by ARN or that a data source looks up by name.

use super::{analyze_files, dependencies};

// Summary: An ARN in an attribute leads to the component of that name in another root.
#[test]
fn arn_in_an_attribute_reaches_another_root() {
    // Arrange: A queue, and a function in another root whose environment holds its ARN.
    let queue = r#"resource "aws_sqs_queue" "orders" {
  name = "shop-orders"
}
"#;
    let function = r#"resource "aws_lambda_function" "checkout" {
  environment {
    variables = {
      QUEUE = "arn:aws:sqs:eu-west-1:111111111111:shop-orders"
    }
  }
}
"#;

    // Act: Analyze both roots.
    let result = analyze_files(&[
        ("envs/dev/data/main.tf", queue),
        ("envs/dev/app/main.tf", function),
    ]);

    // Assert: The function depends on the queue, on the line of the ARN.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev/app:aws_lambda_function.checkout -> envs/dev/data:aws_sqs_queue.orders \
             | Reference envs/dev/app/main.tf:4"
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

// Summary: A schedule reaches the task that it names by ARN or by the input of `runTask`.
#[test]
fn schedule_reaches_the_task_that_it_names() {
    let cases = [
        (
            "an ARN with unknown account",
            r#"ecs_parameters {
      task_definition_arn = "arn:aws:ecs:${data.aws_region.here.name}:${data.aws_caller_identity.me.account_id}:task-definition/shop-report"
    }"#,
            4,
        ),
        (
            "an object with a family",
            r#"input = jsonencode({
      TaskDefinition = "shop-report"
    })"#,
            3,
        ),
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

/// The bucket names that a function reaches, of the buckets whose `bucket` arguments are `names`,
/// when the root at `directory` of the function reads `arn`.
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

// Summary: A name with unknown parts matches the closest name within `/` and `:`.
#[test]
fn unknown_parts_match_the_closest_name() {
    type Case = (
        &'static str,
        &'static [&'static str],
        &'static str,
        &'static [&'static str],
    );
    let cases: [Case; 8] = [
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
    let cases: [(&str, &str, &str, usize); 4] = [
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
    ];
    for (name, bucket, arn, expected) in cases {
        // Act: Analyze two roots whose paths name no environment.
        let result = reached("projects", &[bucket], arn);

        // Assert: The case says how many buckets the function reaches.
        assert_eq!(result.len(), expected, "{name}");
    }
}

// Summary: One root without an environment matches unknown parts of different origins.
#[test]
fn unnamed_root_guesses_within_itself() {
    // Arrange: A bucket and a function of one root, with different variables in the name.
    let main = r#"resource "aws_s3_bucket" "logs" {
  bucket = "app-${var.env}"
}
resource "aws_lambda_function" "reader" {
  environment {
    variables = { BUCKET = "arn:aws:s3:::app-${var.stage}" }
  }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("project/main.tf", main)]);

    // Assert: The function depends on the bucket.
    assert_eq!(
        dependencies(&result),
        [
            "project:aws_lambda_function.reader -> project:aws_s3_bucket.logs | Reference project/main.tf:6"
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
            r#""${local.prefix}-orders""#,
        ),
        ("a module output", r#""${module.naming.prefix}-orders""#),
        ("a resource name", r#""${aws_sqs_queue.base.name}-orders""#),
        (
            "a conditional",
            r#"var.flag ? "shop-orders" : "shop-other""#,
        ),
        ("format", r#"format("%s-%s", "shop", "orders")"#),
        ("join", r#"join("-", ["shop", "orders"])"#),
        ("lower", r#"lower("SHOP-ORDERS")"#),
        ("replace", r#"replace("shop_orders", "_", "-")"#),
        ("try", r#"try(local.missing, "shop-orders")"#),
        ("coalesce", r#"coalesce(null, "", "shop-orders")"#),
        ("merge", r#"merge({ a = "x" }, { a = "shop-orders" })["a"]"#),
        ("concat", r#"concat([], ["shop-orders"])[0]"#),
        (
            "a for expression",
            r#"{ for name in toset(["orders"]) : name => "shop-${name}" }["orders"]"#,
        ),
        ("keys", r#"sort(keys({ shop-orders = 1 }))[0]"#),
        ("jsonencode", r#"nonsensitive(jsonencode("shop-orders"))"#),
    ];
    let naming = r#"output "prefix" {
  value = var.prefix
}
variable "prefix" {}
"#;
    for (name, expression) in cases {
        // Arrange: A queue named by the expression, and a function that looks it up.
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
  name = {expression}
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

        // Act: Analyze the roots and the module.
        let result = analyze_files(&[
            ("envs/dev/data/main.tf", &main),
            ("envs/dev/app/main.tf", app),
            ("modules/naming/main.tf", naming),
        ]);

        // Assert: The function depends on the queue.
        let dependencies = dependencies(&result);
        assert!(
            dependencies.iter().any(|dependency| dependency
                .contains("aws_lambda_function.checkout -> envs/dev/data:aws_sqs_queue.orders |")),
            "{name}: {dependencies:?}"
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
      QUEUE = format("arn:aws:sqs:%s:%s:shop-orders", var.region, var.account)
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
