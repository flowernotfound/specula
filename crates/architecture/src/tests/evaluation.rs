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

// Summary: A read of a key takes its value, or every value of a map with an unknown key.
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
            "a key that one of two maps has",
            r#"lookup(var.stage == "a" ? { dev = aws_sqs_queue.orders.url } : {}, "dev", aws_sqs_queue.spare.url)"#,
            ["orders", "spare"],
        ),
        (
            "an absent key",
            r#"lookup(local.urls, "none", aws_sqs_queue.spare.url)"#,
            ["spare", ""],
        ),
        (
            "a map with an unknown key and a default",
            r#"lookup(local.staged, "dev", aws_sqs_queue.spare.url)"#,
            ["orders", "spare"],
        ),
        (
            "an index of a map with an unknown key",
            r#"local.staged["dev"]"#,
            ["orders", ""],
        ),
        (
            "an attribute of a map with an unknown key",
            "local.staged.dev",
            ["orders", ""],
        ),
        (
            "a map with two keys that no function tells",
            "{ (upper(var.a)) = aws_sqs_queue.orders.url, (upper(var.b)) = aws_sqs_queue.spare.url }.dev",
            ["orders", "spare"],
        ),
    ];
    for (case, value, queues) in cases {
        // Arrange: Parameters of two keys, and a function that reads one of them.
        let main = format!(
            r#"variable "stage" {{}}
locals {{
  staged = {{ (var.stage) = aws_sqs_queue.orders.url }}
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
                     | Reference envs/dev/main.tf:22"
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

// Summary: Components that share a local each exclude only themselves from it.
#[test]
fn shared_local_excludes_each_reader_from_its_own_lookup() {
    // Arrange: Two functions of near names and two others, all reading one ARN.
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
resource "aws_lambda_function" "early" {
  function_name = "job-early"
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
resource "aws_lambda_function" "late" {
  function_name = "job-late"
  environment {
    variables = { T = local.peer }
  }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("envs/dev/main.tf", main)]);

    // Assert: Each of the two depends on the other, and the others on neither.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev:aws_lambda_function.a -> envs/dev:aws_lambda_function.b \
             | Reference envs/dev/main.tf:10",
            "envs/dev:aws_lambda_function.b -> envs/dev:aws_lambda_function.a \
             | Reference envs/dev/main.tf:22",
        ]
    );
}

// Summary: A role and a local that components share are read for each one apart from itself.
#[test]
fn shared_policy_excludes_each_reader_from_its_own_lookup() {
    // Arrange: A role of two functions of near names and two others, whose policy reads a local.
    let main = r#"variable "a" {}
variable "b" {}
variable "peer" {}
locals {
  peer = "arn:aws:lambda:r:1:function:svc-${var.peer}"
  jobs = aws_sqs_queue.jobs.arn
}
resource "aws_sqs_queue" "jobs" {}
resource "aws_iam_role" "f" {}
resource "aws_iam_role_policy" "f" {
  role   = aws_iam_role.f.id
  policy = jsonencode({ Statement = [{ Effect = "Allow", Action = "*", Resource = [local.peer, local.jobs] }] })
}
resource "aws_lambda_function" "early" {
  function_name = "job-early"
  role          = aws_iam_role.f.arn
  environment {
    variables = { T = local.peer }
  }
}
resource "aws_lambda_function" "a" {
  function_name = "svc-${var.a}"
  role          = aws_iam_role.f.arn
}
resource "aws_lambda_function" "b" {
  function_name = "svc-${var.b}"
  role          = aws_iam_role.f.arn
}
resource "aws_lambda_function" "late" {
  function_name = "job-late"
  role          = aws_iam_role.f.arn
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("envs/dev/main.tf", main)]);

    // Assert: All reach the queue, and only the two of near names reach each other.
    let found: Vec<String> = dependencies(&result)
        .iter()
        .map(|dependency| {
            dependency
                .replace("envs/dev:aws_lambda_function.", "")
                .replace("envs/dev:aws_sqs_queue.", "")
                .replace(" | IamPolicy envs/dev/main.tf:12", "")
        })
        .collect();
    assert_eq!(
        found,
        [
            "a -> b",
            "a -> jobs",
            "b -> a",
            "b -> jobs",
            "early -> jobs",
            "late -> jobs",
        ]
    );
}

// Summary: An ECS service is not a candidate of the names of its own task definition.
#[test]
fn own_task_definition_is_not_a_candidate() {
    let near = r#"variable "own" {}
variable "other" {}
variable "peer" {}
resource "aws_ecs_task_definition" "api" {
  family = "shop-${var.own}"
  container_definitions = jsonencode([{ environment = [
    { name = "T", value = "arn:aws:ecs:r:1:task-definition/shop-${var.peer}" },
  ] }])
}
resource "aws_ecs_service" "api" {
  task_definition = aws_ecs_task_definition.api.arn
}
resource "aws_ecs_task_definition" "batch" {
  family = "shop-${var.other}"
}
"#;
    let shared = r#"resource "aws_iam_role" "task" {}
resource "aws_iam_role_policy" "task" {
  role   = aws_iam_role.task.id
  policy = jsonencode({ Statement = [{ Effect = "Allow", Action = "ecs:RunTask", Resource = "arn:aws:ecs:r:1:task-definition/shop-api" }] })
}
resource "aws_ecs_task_definition" "api" {
  family        = "shop-api"
  task_role_arn = aws_iam_role.task.arn
}
resource "aws_ecs_service" "api" {
  task_definition = aws_ecs_task_definition.api.arn
}
resource "aws_ecs_service" "worker" {
  task_definition = aws_ecs_task_definition.api.arn
}
"#;
    let cases = [
        (
            "a name as close as the own one",
            near,
            &[
                "envs/dev:aws_ecs_service.api -> envs/dev:aws_ecs_task_definition.batch \
               | Reference envs/dev/main.tf:7",
            ][..],
        ),
        (
            "the own name of a task that two services share",
            shared,
            &[],
        ),
    ];
    for (case, main, expected) in cases {
        // Act: Analyze the file.
        let result = analyze_files(&[("envs/dev/main.tf", main)]);

        // Assert: Nothing is reached through the task definition of the service itself.
        assert_eq!(dependencies(&result), expected, "{case}");
    }
}

// Summary: A local that looks a component up is the same for every reader.
#[test]
fn looked_up_local_does_not_depend_on_its_first_reader() {
    // Arrange: Two functions that read a parameter whose value looks the first one up.
    let main = r#"data "aws_lambda_function" "a" {
  function_name = "shop-a"
}
locals {
  a = data.aws_lambda_function.a.arn
}
resource "aws_ssm_parameter" "a" {
  name  = "/shop/a"
  value = local.a
}
data "aws_ssm_parameter" "a" {
  name = "/shop/a"
}
resource "aws_lambda_function" "a" {
  function_name = "shop-a"
  environment {
    variables = { SELF = data.aws_ssm_parameter.a.value }
  }
}
resource "aws_lambda_function" "b" {
  environment {
    variables = { PEER = data.aws_ssm_parameter.a.value }
  }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("envs/dev/main.tf", main)]);

    // Assert: The second function depends on the first.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev:aws_lambda_function.b -> envs/dev:aws_lambda_function.a \
             | Reference envs/dev/main.tf:22"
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

// Summary: An ARN in heredoc JSON is matched, for a list or an indented object.
#[test]
fn heredoc_container_definitions_arn_is_followed() {
    let cases = [
        ("a written ARN", "[{", "arn:aws:sqs:r:1:shop-orders", "}]"),
        (
            "an ARN with variables",
            "[{",
            "arn:aws:sqs:${var.region}:1:shop-${var.name}",
            "}]",
        ),
        (
            "an indented object",
            "  {",
            "arn:aws:sqs:r:1:shop-orders",
            "}",
        ),
    ];
    for (case, open, arn, close) in cases {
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
{open}
  "environment": [{{ "name": "QUEUE", "value": "{arn}" }}],
  "logConfiguration": {{ "options": {{ "group": "arn:aws:sns:r:1:logs" }} }}
{close}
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
