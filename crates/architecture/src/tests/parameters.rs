//! Dependencies through the paths of SSM parameters, and the database guessed from them.

use super::{analyze_files, dependencies};

const DATA: &str = r#"resource "aws_ssm_parameter" "queues" {
  for_each = {
    "/shop/orders_url" = aws_sqs_queue.orders.url
    "/shop/returns_url" = aws_sqs_queue.returns.url
  }
  name  = each.key
  value = each.value
}
resource "aws_sqs_queue" "orders" {}
resource "aws_sqs_queue" "returns" {}
"#;

const TO_ORDERS: &str = "-> envs/dev/data:aws_sqs_queue.orders |";

// Summary: Each form of a path leads to what the value of the parameter of its key refers to.
#[test]
fn parameter_path_reaches_the_value_of_its_key() {
    let definition = |secrets: &str| {
        format!(
            r#"{{
  "family": "api",
  "containerDefinitions": [
    {{
      {secrets}
    }}
  ]
}}"#
        )
    };
    let cases = [
        (
            "an ARN in valueFrom",
            definition(
                r#""secrets": [{ "name": "Q", "valueFrom": "arn:aws:ssm:r:{{ must_env `A` }}:parameter/shop/orders_url" }]"#,
            ),
        ),
        (
            "a path in valueFrom",
            definition(r#""secrets": [{ "name": "Q", "valueFrom": "/shop/orders_url" }]"#),
        ),
        (
            "an ssm call",
            definition(
                r#""environment": [{ "name": "Q", "value": "{{ ssm `/shop/orders_url` }}" }]"#,
            ),
        ),
        (
            "an ssm call with printf",
            definition(
                r#""environment": [{ "name": "Q", "value": "{{ ssm (printf `/%s/orders_url` (must_env `S`)) }}" }]"#,
            ),
        ),
    ];
    for (name, task) in cases {
        // Act: Analyze the parameters and the task definition file.
        let result = analyze_files(&[
            ("envs/dev/data/main.tf", DATA),
            ("deploy/dev/taskdef.json", &task),
        ]);

        // Assert: The task depends on the queue of the key alone, on the line of the path.
        assert_eq!(
            dependencies(&result),
            [format!(
                "deploy/dev:taskdef.json {TO_ORDERS} Reference deploy/dev/taskdef.json:5"
            )],
            "{name}"
        );
    }
}

// Summary: A parameter data source leads to what the value of the parameter refers to.
#[test]
fn parameter_data_source_is_followed() {
    // Arrange: A function in another root that reads one parameter.
    let app = r#"data "aws_ssm_parameter" "orders" {
  name = "/shop/orders_url"
}
resource "aws_lambda_function" "checkout" {
  environment {
    variables = { QUEUE = data.aws_ssm_parameter.orders.value }
  }
}
"#;

    // Act: Analyze both roots.
    let result = analyze_files(&[
        ("envs/dev/data/main.tf", DATA),
        ("envs/dev/app/main.tf", app),
    ]);

    // Assert: The function depends on the queue of the key alone.
    assert_eq!(
        dependencies(&result),
        [format!(
            "envs/dev/app:aws_lambda_function.checkout {TO_ORDERS} Reference envs/dev/app/main.tf:6"
        )]
    );
}

// Summary: A policy follows a parameter ARN unless its path has a star.
#[test]
fn policy_path_with_a_star_is_not_followed() {
    let cases = [
        ("one path", "arn:aws:ssm:*:*:parameter/shop/orders_url", 1),
        ("a star", "arn:aws:ssm:*:*:parameter/shop/*", 0),
    ];
    for (name, resource, expected) in cases {
        // Arrange: A function whose role reads the parameter ARN.
        let app = format!(
            r#"resource "aws_lambda_function" "checkout" {{
  role = aws_iam_role.checkout.arn
}}
resource "aws_iam_role" "checkout" {{}}
resource "aws_iam_role_policy" "checkout" {{
  role   = aws_iam_role.checkout.id
  policy = jsonencode({{ Statement = [{{ Effect = "Allow", Action = "ssm:GetParameter", Resource = "{resource}" }}] }})
}}
"#
        );

        // Act: Analyze both roots.
        let result = analyze_files(&[
            ("envs/dev/data/main.tf", DATA),
            ("envs/dev/app/main.tf", &app),
        ]);

        // Assert: The case says how many dependencies there are.
        assert_eq!(dependencies(&result).len(), expected, "{name}");
    }
}

/// A root with `databases` and the parameter `name`, and a function that reads the parameter into
/// the variable `variable`.
fn guessed(databases: &str, name: &str, value: &str, variable: &str) -> Vec<String> {
    let data = format!(
        r#"{databases}
resource "aws_ssm_parameter" "url" {{
  name  = "{name}"
  value = {value}
}}
resource "aws_sqs_queue" "jobs" {{}}
"#
    );
    let app = format!(
        r#"data "aws_ssm_parameter" "url" {{
  name = "{name}"
}}
resource "aws_lambda_function" "api" {{
  environment {{
    variables = {{
      {variable} = data.aws_ssm_parameter.url.value
    }}
  }}
}}
"#
    );
    let result = analyze_files(&[
        ("envs/dev/data/main.tf", &data),
        ("envs/dev/app/main.tf", &app),
    ]);
    dependencies(&result)
}

const CLUSTER: &str = r#"resource "aws_rds_cluster" "main" {}
resource "aws_dynamodb_table" "sessions" {}"#;

const GUESS: &str = "envs/dev/app:aws_lambda_function.api -> envs/dev/data:aws_rds_cluster.main \
                     | ParameterName envs/dev/app/main.tf:7";

// Summary: A database is guessed from a database word in the variable name or the path.
#[test]
fn database_is_guessed_from_the_name_or_the_path() {
    let cases = [
        ("the variable", "/shop/url", "DATABASE_URL"),
        ("the path", "/shop/aurora/url", "URL"),
        ("a lower case word", "/shop/url", "primary_db"),
    ];
    for (name, path, variable) in cases {
        // Act: Analyze a function that reads a parameter with a written value.
        let result = guessed(CLUSTER, path, r#""initial""#, variable);

        // Assert: The function depends on the only database beside the parameter.
        assert_eq!(result, [GUESS], "{name}");
    }
}

// Summary: No database is guessed when one of the conditions is missing.
#[test]
fn database_guess_needs_every_condition() {
    let two = r#"resource "aws_rds_cluster" "main" {}
resource "aws_db_instance" "other" {}"#;
    let none = r#"resource "aws_dynamodb_table" "sessions" {}"#;
    let cases = [
        ("no database word", CLUSTER, r#""initial""#, "DEBUG_URL"),
        ("two databases", two, r#""initial""#, "DATABASE_URL"),
        ("only DynamoDB", none, r#""initial""#, "DATABASE_URL"),
    ];
    for (name, databases, value, variable) in cases {
        // Act: Analyze a function that reads the parameter.
        let result = guessed(databases, "/shop/url", value, variable);

        // Assert: There is no dependency.
        assert_eq!(result, [""; 0], "{name}");
    }

    // Act: Analyze a function whose parameter refers to a queue.
    let result = guessed(
        CLUSTER,
        "/shop/url",
        "aws_sqs_queue.jobs.url",
        "DATABASE_URL",
    );

    // Assert: The queue is the only dependency.
    assert_eq!(
        result,
        [
            "envs/dev/app:aws_lambda_function.api -> envs/dev/data:aws_sqs_queue.jobs \
             | Reference envs/dev/app/main.tf:7"
        ]
    );
}

// Summary: A parameter whose value holds anything but written characters gives no database guess.
#[test]
fn database_is_not_guessed_for_a_value_that_is_not_fixed() {
    let declarations = r#"variable "host" {}
variable "port" {
  default = "5432"
}
variable "flag" {}
data "aws_region" "here" {}
locals {
  host = "db.${var.host}"
}
resource "aws_rds_cluster" "main" {}"#;
    let cases = [
        ("a variable", r#""postgres://${var.host}/shop""#),
        ("a variable with a default", "var.port"),
        ("a local with a variable", "local.host"),
        ("a data source", "data.aws_region.here.name"),
        ("a condition", r#"var.flag ? "a" : "b""#),
        ("a function of a variable", r#"try(var.host, "initial")"#),
        ("a resource", "aws_rds_cluster.main.endpoint"),
    ];
    for (name, value) in cases {
        // Act: Analyze a function that reads the parameter.
        let result = guessed(declarations, "/shop/url", value, "DATABASE_URL");

        // Assert: Nothing is guessed.
        assert!(
            result
                .iter()
                .all(|dependency| !dependency.contains("ParameterName")),
            "{name}: {result:?}"
        );
    }
}

// Summary: A value that is written through a local or a `for_each` is fixed.
#[test]
fn database_is_guessed_for_a_value_that_is_written_elsewhere() {
    let cases = [
        (
            "a local",
            r#"locals {
  initial = "initial"
}"#,
            r#"name  = "/shop/url"
  value = local.initial"#,
        ),
        (
            "the items of a loop over a variable",
            r#"variable "stages" {}"#,
            r#"for_each = {
    for stage in var.stages : "/shop/url" => { value = "initial" }
  }
  name  = each.key
  value = each.value.value"#,
        ),
        (
            "one item beside an item that refers to a queue",
            r#"resource "aws_sqs_queue" "jobs" {}"#,
            r#"for_each = {
    "/shop/jobs" = aws_sqs_queue.jobs.url
    "/shop/url"  = "initial"
  }
  name  = each.key
  value = each.value"#,
        ),
    ];
    for (case, declarations, parameter) in cases {
        // Arrange: A database, a parameter, and a function that reads it by path.
        let main = format!(
            r#"{declarations}
resource "aws_rds_cluster" "main" {{}}
resource "aws_ssm_parameter" "url" {{
  {parameter}
}}
data "aws_ssm_parameter" "url" {{
  name = "/shop/url"
}}
resource "aws_lambda_function" "api" {{
  environment {{
    variables = {{ DATABASE_URL = data.aws_ssm_parameter.url.value }}
  }}
}}
"#
        );

        // Act: Analyze the file.
        let result = analyze_files(&[("envs/dev/main.tf", &main)]);

        // Assert: The database is guessed.
        assert!(
            result.diagrams[0]
                .dependencies
                .iter()
                .any(|dependency| dependency.to.as_str().ends_with("aws_rds_cluster.main")),
            "{case}: {:?}",
            dependencies(&result)
        );
    }
}

// Summary: A direct reference to the ARN or the name of a parameter gives the database guess.
#[test]
fn database_is_guessed_for_a_direct_reference() {
    let cases = [
        ("the ARN", "aws_ssm_parameter.url.arn", true),
        ("the name", "aws_ssm_parameter.url.name", true),
        ("through a local", "local.url", true),
        (
            "the ARN of one item",
            r#"aws_ssm_parameter.each["/shop/url"].arn"#,
            true,
        ),
        (
            "the ARN of an item with a variable",
            r#"aws_ssm_parameter.each["/shop/other"].arn"#,
            false,
        ),
        ("another attribute", "aws_ssm_parameter.url.version", false),
    ];
    for (name, reference, is_guessed) in cases {
        // Arrange: A function that takes the reference into a variable.
        let main = format!(
            r#"variable "host" {{}}
locals {{
  url = aws_ssm_parameter.url.arn
}}
resource "aws_rds_cluster" "main" {{}}
resource "aws_ssm_parameter" "url" {{
  name  = "/shop/url"
  value = "initial"
}}
resource "aws_ssm_parameter" "each" {{
  for_each = {{
    "/shop/url"   = "initial"
    "/shop/other" = var.host
  }}
  name  = each.key
  value = each.value
}}
resource "aws_lambda_function" "api" {{
  environment {{
    variables = {{
      DATABASE_URL = {reference}
    }}
  }}
}}
"#
        );

        // Act: Analyze the file.
        let result = analyze_files(&[("envs/dev/main.tf", &main)]);

        // Assert: The database is guessed on the line of the reference.
        let expected: &[&str] = if is_guessed {
            &[
                "envs/dev:aws_lambda_function.api -> envs/dev:aws_rds_cluster.main \
               | ParameterName envs/dev/main.tf:21",
            ]
        } else {
            &[]
        };
        assert_eq!(dependencies(&result), expected, "{name}");
    }
}

// Summary: A written value and a variable that names no parameter give no database guess.
#[test]
fn database_guess_needs_a_parameter() {
    // Arrange: A function with a written URL, beside a database and a parameter.
    let main = r#"resource "aws_rds_cluster" "main" {}
resource "aws_ssm_parameter" "url" {
  name  = "/shop/database_url"
  value = "initial"
}
resource "aws_lambda_function" "api" {
  environment {
    variables = {
      DATABASE_URL = "postgres://localhost"
    }
  }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("envs/dev/main.tf", main)]);

    // Assert: There is no dependency.
    assert_eq!(dependencies(&result), [""; 0]);
}

// Summary: The secrets of a task definition file and of a container lead to a guessed database.
#[test]
fn database_is_guessed_for_container_secrets() {
    // Arrange: A task definition file and a task definition resource that read the same path.
    let data = r#"resource "aws_db_instance" "main" {}
resource "aws_ssm_parameter" "url" {
  name  = "/shop/url"
  value = "initial"
}
"#;
    let app = r#"resource "aws_ecs_task_definition" "worker" {
  container_definitions = jsonencode([{
    secrets = [{ name = "DB_URL", valueFrom = "arn:aws:ssm:r:1:parameter/shop/url" }]
  }])
}
"#;
    let task = r#"{
  "family": "api",
  "containerDefinitions": [
    { "secrets": [{ "name": "DB_URL", "valueFrom": "/shop/url" }] }
  ]
}"#;

    // Act: Analyze the files.
    let result = analyze_files(&[
        ("envs/dev/data/main.tf", data),
        ("envs/dev/app/main.tf", app),
        ("deploy/dev/taskdef.json", task),
    ]);

    // Assert: Both depend on the database, on the line of the path.
    assert_eq!(
        dependencies(&result),
        [
            "deploy/dev:taskdef.json -> envs/dev/data:aws_db_instance.main \
             | ParameterName deploy/dev/taskdef.json:4",
            "envs/dev/app:aws_ecs_task_definition.worker -> envs/dev/data:aws_db_instance.main \
             | ParameterName envs/dev/app/main.tf:3",
        ]
    );
}
