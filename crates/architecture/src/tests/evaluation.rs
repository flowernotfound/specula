//! What the values of expressions are, and what follows from them.

use super::{analyze_files, dependencies};

fn reading(parameter: &str) -> Vec<String> {
    let main = format!(
        r#"variable "env" {{}}
variable "flag" {{}}
variable "overrides" {{}}
resource "aws_sqs_queue" "jobs" {{}}
resource "aws_rds_cluster" "main" {{}}
{parameter}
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
    dependencies(&analyze_files(&[("envs/dev/main.tf", &main)]))
}

fn single(value: &str) -> String {
    format!(
        r#"locals {{
  urls = {{ dev = "a", prod = "b" }}
}}
resource "aws_ssm_parameter" "url" {{
  name  = "/shop/url"
  value = {value}
}}"#
    )
}

// Summary: `try` and `coalesce` keep an argument that is an attribute of a resource.
#[test]
fn first_argument_that_refers_to_a_resource_is_kept() {
    let cases = [
        r#"try(aws_sqs_queue.jobs.url, "none")"#,
        r#"coalesce(aws_sqs_queue.jobs.url, "none")"#,
    ];
    for value in cases {
        // Act: Analyze a function that reads a parameter of the value.
        let result = reading(&single(value));

        // Assert: The function depends on the queue.
        assert_eq!(
            result,
            [
                "envs/dev:aws_lambda_function.api -> envs/dev:aws_sqs_queue.jobs \
                 | Reference envs/dev/main.tf:18"
            ],
            "{value}"
        );
    }
}

// Summary: `lookup` takes the value of its key, and its default as another candidate.
#[test]
fn lookup_is_narrowed_to_its_key() {
    let cases = [
        ("a key", "lookup(local.urls, each.key)", ["orders", ""]),
        (
            "a key and a default",
            "lookup(local.urls, each.key, aws_sqs_queue.spare.url)",
            ["orders", "spare"],
        ),
        (
            "an absent key",
            r#"lookup(local.urls, "none", aws_sqs_queue.spare.url)"#,
            ["spare", ""],
        ),
    ];
    for (case, value, queues) in cases {
        // Arrange: Parameters of two keys, and a function that reads one of them.
        let main = format!(
            r#"locals {{
  urls = {{
    "/shop/orders" = aws_sqs_queue.orders.url
    "/shop/returns" = aws_sqs_queue.returns.url
  }}
}}
resource "aws_sqs_queue" "orders" {{}}
resource "aws_sqs_queue" "returns" {{}}
resource "aws_sqs_queue" "spare" {{}}
resource "aws_ssm_parameter" "urls" {{
  for_each = toset(["/shop/orders", "/shop/returns"])
  name  = each.key
  value = {value}
}}
data "aws_ssm_parameter" "orders" {{
  name = "/shop/orders"
}}
resource "aws_lambda_function" "api" {{
  environment {{
    variables = {{ QUEUE = data.aws_ssm_parameter.orders.value }}
  }}
}}
"#
        );

        // Act: Analyze the file.
        let result = analyze_files(&[("envs/dev/main.tf", &main)]);

        // Assert: The function depends on the queues of the case alone.
        let expected: Vec<String> = queues
            .iter()
            .filter(|queue| !queue.is_empty())
            .map(|queue| {
                format!(
                    "envs/dev:aws_lambda_function.api -> envs/dev:aws_sqs_queue.{queue} \
                     | Reference envs/dev/main.tf:20"
                )
            })
            .collect();
        assert_eq!(dependencies(&result), expected, "{case}");
    }
}

// Summary: A component is not a candidate of the names that it writes.
#[test]
fn component_is_not_a_candidate_of_its_own_names() {
    let peer = "arn:aws:lambda:r:1:function:svc-${var.peer}";
    let by_environment = format!(
        r#"  environment {{
    variables = {{ T = "{peer}" }}
  }}"#
    );
    let by_local = r#"  environment {
    variables = { T = local.peer }
  }"#
    .to_string();
    let by_policy = "  role = aws_iam_role.f.arn".to_string();
    let local = format!("locals {{\n  peer = \"{peer}\"\n}}\n");
    let policy = format!(
        r#"resource "aws_iam_role" "f" {{}}
resource "aws_iam_role_policy" "f" {{
  role   = aws_iam_role.f.id
  policy = jsonencode({{ Statement = [{{ Effect = "Allow", Action = "lambda:InvokeFunction", Resource = "{peer}" }}] }})
}}
"#
    );
    let cases = [
        ("an environment variable", by_environment, String::new()),
        ("a local", by_local, local),
        ("a policy", by_policy, policy),
    ];
    for (case, body, declarations) in cases {
        // Arrange: A function that writes the name of another, which is as close as its own.
        let a = format!(
            r#"variable "stage" {{}}
variable "peer" {{}}
resource "aws_lambda_function" "f" {{
  function_name = "svc-${{var.stage}}"
{body}
}}
{declarations}"#
        );
        let b = r#"variable "other" {}
resource "aws_lambda_function" "f" {
  function_name = "svc-${var.other}"
}
"#;

        // Act: Analyze both roots.
        let result = analyze_files(&[("envs/dev/a/main.tf", &a), ("envs/dev/b/main.tf", b)]);

        // Assert: The first function depends on the second.
        let result = dependencies(&result);
        assert_eq!(result.len(), 1, "{case}: {result:?}");
        assert!(
            result[0].starts_with(
                "envs/dev/a:aws_lambda_function.f -> envs/dev/b:aws_lambda_function.f |"
            ),
            "{case}: {result:?}"
        );
    }
}

// Summary: A name that is only the own name of its writer stands for no other component.
#[test]
fn own_name_stands_for_no_other_name() {
    let peer = r#"resource "aws_lambda_function" "peer" {
  function_name = "shop-api"
}
"#;
    let cases = [
        ("the own name alone", "", 0),
        ("a second of the name", peer, 1),
    ];
    for (case, second, expected) in cases {
        // Arrange: A function that writes its own ARN, beside one of a name with a variable.
        let main = r#"variable "x" {}
resource "aws_lambda_function" "api" {
  function_name = "shop-api"
  environment {
    variables = { SELF = "arn:aws:lambda:r:1:function:shop-api" }
  }
}
resource "aws_lambda_function" "other" {
  function_name = "shop-${var.x}"
}
"#;

        // Act: Analyze both roots.
        let result = analyze_files(&[("envs/dev/a/main.tf", main), ("envs/dev/b/main.tf", second)]);

        // Assert: Only another function of the same name is reached.
        let found = dependencies(&result);
        assert_eq!(found.len(), expected, "{case}: {found:?}");
        assert!(
            found.iter().all(|dependency| dependency.starts_with(
                "envs/dev/a:aws_lambda_function.api -> envs/dev/b:aws_lambda_function.peer |"
            )),
            "{case}: {found:?}"
        );
    }
}

// Summary: A component that shares a local with its peer still excludes only itself.
#[test]
fn shared_local_excludes_each_reader_from_its_own_lookup() {
    // Arrange: Two functions of near names that read one ARN with unknown parts.
    let main = r#"variable "a" {}
variable "b" {}
variable "peer" {}
locals {
  peer = "arn:aws:lambda:r:1:function:svc-${var.peer}"
}
resource "aws_lambda_function" "a" {
  function_name = "svc-${var.a}"
  environment {
    variables = { T = local.peer }
  }
}
resource "aws_lambda_function" "b" {
  function_name = "svc-${var.b}"
  environment {
    variables = { T = local.peer }
  }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("envs/dev/main.tf", main)]);

    // Assert: Each function depends on the other.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev:aws_lambda_function.a -> envs/dev:aws_lambda_function.b \
             | Reference envs/dev/main.tf:10",
            "envs/dev:aws_lambda_function.b -> envs/dev:aws_lambda_function.a \
             | Reference envs/dev/main.tf:16",
        ]
    );
}

// Summary: The variables and secrets of an App Runner service give the database guess.
#[test]
fn database_is_guessed_for_an_app_runner_service() {
    for argument in [
        "runtime_environment_secrets",
        "runtime_environment_variables",
    ] {
        // Arrange: A service that takes the ARN of a parameter.
        let main = format!(
            r#"resource "aws_rds_cluster" "main" {{}}
resource "aws_ssm_parameter" "url" {{
  name  = "/shop/url"
  value = "initial"
}}
resource "aws_apprunner_service" "api" {{
  source_configuration {{
    image_repository {{
      image_configuration {{
        {argument} = {{ DATABASE_URL = aws_ssm_parameter.url.arn }}
      }}
    }}
  }}
}}
"#
        );

        // Act: Analyze the file.
        let result = analyze_files(&[("envs/dev/main.tf", &main)]);

        // Assert: The database is guessed.
        assert_eq!(
            dependencies(&result),
            [
                "envs/dev:aws_apprunner_service.api -> envs/dev:aws_rds_cluster.main \
              | ParameterName envs/dev/main.tf:10"
            ],
            "{argument}"
        );
    }
}

// Summary: An ARN in container definitions written as heredoc JSON is matched.
#[test]
fn heredoc_container_definitions_arn_is_followed() {
    let cases = [
        ("a written ARN", "arn:aws:sqs:r:1:shop-orders"),
        (
            "an ARN with variables",
            "arn:aws:sqs:${var.region}:1:shop-${var.name}",
        ),
    ];
    for (case, arn) in cases {
        // Arrange: A queue, and a task definition whose environment holds its ARN.
        let main = format!(
            r#"variable "region" {{}}
variable "name" {{
  default = "orders"
}}
resource "aws_sqs_queue" "orders" {{
  name = "shop-orders"
}}
resource "aws_ecs_task_definition" "api" {{
  container_definitions = <<EOT
[{{
  "environment": [{{ "name": "QUEUE", "value": "{arn}" }}],
  "logConfiguration": {{ "options": {{ "group": "arn:aws:sns:r:1:logs" }} }}
}}]
EOT
}}
resource "aws_sns_topic" "logs" {{
  name = "logs"
}}
"#
        );

        // Act: Analyze the file.
        let result = analyze_files(&[("envs/dev/main.tf", &main)]);

        // Assert: The task depends on the queue alone.
        assert_eq!(
            dependencies(&result),
            [
                "envs/dev:aws_ecs_task_definition.api -> envs/dev:aws_sqs_queue.orders \
              | Reference envs/dev/main.tf:9"
            ],
            "{case}"
        );
    }
}
