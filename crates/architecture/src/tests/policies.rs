use super::{analyze_files, dependencies};

// Summary: A policy chosen by a key of a map is read without the policies under the other keys.
#[test]
fn policy_is_chosen_by_its_key() {
    // Arrange: A map of two JSON policies, of which the role takes one.
    let main = r#"resource "aws_dynamodb_table" "orders" {}
resource "aws_dynamodb_table" "returns" {}
locals {
  policies = {
    api    = jsonencode({ Statement = [{ Effect = "Allow", Action = "dynamodb:PutItem", Resource = aws_dynamodb_table.orders.arn }] })
    report = jsonencode({ Statement = [{ Effect = "Allow", Action = "dynamodb:Query", Resource = aws_dynamodb_table.returns.arn }] })
  }
}
resource "aws_lambda_function" "checkout" {
  role = aws_iam_role.checkout.arn
}
resource "aws_iam_role" "checkout" {}
resource "aws_iam_role_policy" "checkout" {
  role   = aws_iam_role.checkout.id
  policy = local.policies.api
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: Only the table of the chosen policy is a dependency.
    assert_eq!(
        dependencies(&result),
        ["aws_lambda_function.checkout -> aws_dynamodb_table.orders | IamPolicy main.tf:5"]
    );
}

// Summary: An object chosen by a key and passed to `jsonencode` is read without the other keys.
#[test]
fn encoded_object_is_chosen_by_its_key() {
    // Arrange: A map of two policy objects, of which the role takes one.
    let main = r#"resource "aws_dynamodb_table" "orders" {}
resource "aws_dynamodb_table" "returns" {}
locals {
  policies = {
    orders  = { Statement = [{ Effect = "Allow", Action = "dynamodb:PutItem", Resource = aws_dynamodb_table.orders.arn }] }
    returns = { Statement = [{ Effect = "Allow", Action = "dynamodb:PutItem", Resource = aws_dynamodb_table.returns.arn }] }
  }
}
resource "aws_lambda_function" "checkout" {
  role = aws_iam_role.checkout.arn
}
resource "aws_iam_role" "checkout" {}
resource "aws_iam_role_policy" "checkout" {
  role   = aws_iam_role.checkout.id
  policy = jsonencode(local.policies.orders)
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: Only the table of the chosen object is a dependency.
    assert_eq!(
        dependencies(&result),
        ["aws_lambda_function.checkout -> aws_dynamodb_table.orders | IamPolicy main.tf:5"]
    );
}

// Summary: Actions chosen by a key of a map decide the direction without the other actions.
#[test]
fn actions_are_chosen_by_their_key() {
    // Arrange: A map of receiving and sending actions, of which the statement takes the first.
    let main = r#"resource "aws_sqs_queue" "orders" {}
locals {
  actions = {
    consume = ["sqs:ReceiveMessage"]
    publish = ["sqs:SendMessage"]
  }
}
resource "aws_lambda_function" "shipping" {
  role = aws_iam_role.shipping.arn
}
resource "aws_iam_role" "shipping" {}
resource "aws_iam_role_policy" "shipping" {
  role   = aws_iam_role.shipping.id
  policy = data.aws_iam_policy_document.shipping.json
}
data "aws_iam_policy_document" "shipping" {
  statement {
    actions   = local.actions.consume
    resources = [aws_sqs_queue.orders.arn]
  }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The queue points to the function.
    assert_eq!(
        dependencies(&result),
        ["aws_sqs_queue.orders -> aws_lambda_function.shipping | IamPolicy main.tf:19"]
    );
}

// Summary: The iterator named by a `dynamic` statement leads to its collection.
#[test]
fn renamed_iterator_of_a_statement_is_followed() {
    // Arrange: A `dynamic` statement whose iterator is renamed.
    let main = r#"resource "aws_sqs_queue" "orders" {}
resource "aws_lambda_function" "shipping" {
  role = aws_iam_role.shipping.arn
}
resource "aws_iam_role" "shipping" {}
resource "aws_iam_role_policy" "shipping" {
  role   = aws_iam_role.shipping.id
  policy = data.aws_iam_policy_document.shipping.json
}
data "aws_iam_policy_document" "shipping" {
  dynamic "statement" {
    for_each = [aws_sqs_queue.orders]
    iterator = s
    content {
      actions   = ["sqs:SendMessage"]
      resources = [s.value.arn]
    }
  }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The queue is a dependency with the line that uses the iterator.
    assert_eq!(
        dependencies(&result),
        ["aws_lambda_function.shipping -> aws_sqs_queue.orders | IamPolicy main.tf:16"]
    );
}

// Summary: Actions are compared without regard to case.
#[test]
fn actions_ignore_case() {
    // Arrange: A receiving statement and a logging statement in unusual case.
    let main = r#"resource "aws_sqs_queue" "orders" {}
resource "aws_lambda_function" "audit" {}
resource "aws_lambda_function" "shipping" {
  role = aws_iam_role.shipping.arn
}
resource "aws_iam_role" "shipping" {}
resource "aws_iam_role_policy" "shipping" {
  role = aws_iam_role.shipping.id
  policy = jsonencode({
    Statement = [
      { Effect = "Allow", Action = "SQS:receivemessage", Resource = aws_sqs_queue.orders.arn },
      { Effect = "Allow", Action = "Logs:PutLogEvents", Resource = aws_lambda_function.audit.arn },
    ]
  })
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The queue points to the function, and the logging statement is no dependency.
    assert_eq!(
        dependencies(&result),
        ["aws_sqs_queue.orders -> aws_lambda_function.shipping | IamPolicy main.tf:11"]
    );
}

// Summary: A shared role adds no dependency to an event rule whose target is known.
#[test]
fn shared_role_of_event_rules_is_no_dependency() {
    // Arrange: Two rules with targets and one without, all with the same role.
    let main = r#"resource "aws_sns_topic" "orders" {}
resource "aws_sns_topic" "returns" {}
resource "aws_iam_role" "events" {}
resource "aws_iam_role_policy" "events" {
  role = aws_iam_role.events.id
  policy = jsonencode({ Statement = [{ Effect = "Allow", Action = "sns:Publish",
    Resource = [aws_sns_topic.orders.arn, aws_sns_topic.returns.arn] }] })
}
resource "aws_cloudwatch_event_rule" "orders" { role_arn = aws_iam_role.events.arn }
resource "aws_cloudwatch_event_rule" "returns" { role_arn = aws_iam_role.events.arn }
resource "aws_cloudwatch_event_rule" "unbound" { role_arn = aws_iam_role.events.arn }
resource "aws_cloudwatch_event_target" "orders" {
  rule = aws_cloudwatch_event_rule.orders.name
  arn  = aws_sns_topic.orders.arn
}
resource "aws_cloudwatch_event_target" "returns" {
  rule = aws_cloudwatch_event_rule.returns.name
  arn  = aws_sns_topic.returns.arn
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: Only the rule without a target takes its dependencies from the role.
    assert_eq!(
        dependencies(&result),
        [
            "aws_cloudwatch_event_rule.orders -> aws_sns_topic.orders | Trigger main.tf:14",
            "aws_cloudwatch_event_rule.returns -> aws_sns_topic.returns | Trigger main.tf:18",
            "aws_cloudwatch_event_rule.unbound -> aws_sns_topic.orders | IamPolicy main.tf:7",
            "aws_cloudwatch_event_rule.unbound -> aws_sns_topic.returns | IamPolicy main.tf:7",
        ]
    );
}

// Summary: Actions that name their own list a thousand times are read in bounded time.
#[test]
fn self_referring_actions_end() {
    // Arrange: A list of actions that names itself 1,000 times.
    let actions = vec!["local.actions"; 1000].join(", ");
    let main = format!(
        r#"locals {{ actions = [{actions}] }}
resource "aws_sqs_queue" "orders" {{}}
resource "aws_lambda_function" "shipping" {{ role = aws_iam_role.shipping.arn }}
resource "aws_iam_role" "shipping" {{}}
resource "aws_iam_role_policy" "shipping" {{
  role   = aws_iam_role.shipping.id
  policy = jsonencode({{ Statement = [{{ Action = local.actions, Resource = aws_sqs_queue.orders.arn }}] }})
}}
"#
    );

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", &main)]);

    // Assert: The queue is a dependency of the function.
    assert_eq!(
        dependencies(&result),
        ["aws_lambda_function.shipping -> aws_sqs_queue.orders | IamPolicy main.tf:7"]
    );
}

// Summary: A role named as `credentials` in the body of a REST API is a role of the API.
#[test]
fn credentials_in_an_api_body_name_its_role() {
    // Arrange: A REST API whose body integrates a queue with a role.
    let main = r#"resource "aws_sqs_queue" "orders" {}
resource "aws_iam_role" "api" {}
resource "aws_iam_role_policy" "api" {
  role   = aws_iam_role.api.id
  policy = jsonencode({ Statement = [{ Action = "sqs:SendMessage", Resource = aws_sqs_queue.orders.arn }] })
}
resource "aws_api_gateway_rest_api" "store" {
  body = jsonencode({ integration = { credentials = aws_iam_role.api.arn } })
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The API depends on the queue.
    assert_eq!(
        dependencies(&result),
        ["aws_api_gateway_rest_api.store -> aws_sqs_queue.orders | IamPolicy main.tf:5"]
    );
}

// Summary: A JSON policy follows the effect and the actions of each statement.
#[test]
fn json_policy_follows_effect_and_actions() {
    // Arrange: A heredoc policy that receives, denies and writes logs.
    let main = r#"resource "aws_sqs_queue" "orders" {}
resource "aws_sns_topic" "news" {}
resource "aws_lambda_function" "audit" {}
resource "aws_lambda_function" "shipping" {
  role = aws_iam_role.shipping.arn
}
resource "aws_iam_role" "shipping" {}
resource "aws_iam_role_policy" "shipping" {
  role   = aws_iam_role.shipping.id
  policy = <<EOT
{"Statement": [
  {"Effect": "Allow", "Action": "sqs:ReceiveMessage", "Resource": "${aws_sqs_queue.orders.arn}"},
  {"Effect": "Deny", "Action": "sns:Publish", "Resource": "${aws_sns_topic.news.arn}"},
  {"Effect": "Allow", "Action": ["logs:PutLogEvents"], "Resource": "${aws_lambda_function.audit.arn}"}
]}
EOT
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The received queue points to the function, and nothing else is a dependency.
    assert_eq!(
        dependencies(&result),
        ["aws_sqs_queue.orders -> aws_lambda_function.shipping | IamPolicy main.tf:12"]
    );
}

// Summary: Every reference in a policy that is not valid JSON is a resource.
#[test]
fn unreadable_policy_takes_every_reference() {
    // Arrange: A heredoc whose JSON is broken.
    let main = r#"resource "aws_sqs_queue" "orders" {}
resource "aws_sns_topic" "news" {}
resource "aws_lambda_function" "shipping" {
  role = aws_iam_role.shipping.arn
}
resource "aws_iam_role" "shipping" {}
resource "aws_iam_role_policy" "shipping" {
  role   = aws_iam_role.shipping.id
  policy = <<EOT
{"Statement": [{"Effect": "Deny", "Resource": "${aws_sqs_queue.orders.arn}"},
  "Resource": "${aws_sns_topic.news.arn}"
EOT
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: Both references are dependencies.
    assert_eq!(
        dependencies(&result),
        [
            "aws_lambda_function.shipping -> aws_sns_topic.news | IamPolicy main.tf:11",
            "aws_lambda_function.shipping -> aws_sqs_queue.orders | IamPolicy main.tf:10",
        ]
    );
}

// Summary: A policy attached to several roles at once applies to their users.
#[test]
fn policy_attachment_applies_to_its_roles() {
    // Arrange: A policy attached by `aws_iam_policy_attachment`.
    let main = r#"resource "aws_sqs_queue" "orders" {}
resource "aws_lambda_function" "shipping" {
  role = aws_iam_role.shipping.arn
}
resource "aws_iam_role" "shipping" {}
resource "aws_iam_policy" "shipping" {
  policy = jsonencode({ Statement = [{ Action = "sqs:SendMessage", Resource = aws_sqs_queue.orders.arn }] })
}
resource "aws_iam_policy_attachment" "shipping" {
  roles      = [aws_iam_role.shipping.name]
  policy_arn = aws_iam_policy.shipping.arn
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The function depends on the queue.
    assert_eq!(
        dependencies(&result),
        ["aws_lambda_function.shipping -> aws_sqs_queue.orders | IamPolicy main.tf:7"]
    );
}

// Summary: Policy locals that refer to each other end the reading and keep what they reach.
#[test]
fn circular_policy_locals_end() {
    // Arrange: Two locals that name each other, one of them also holding a statement.
    let main = r#"resource "aws_sqs_queue" "orders" {}
locals {
  first  = [local.second]
  second = [local.first, { Resource = aws_sqs_queue.orders.arn, Action = local.actions }]
  actions = [local.actions]
}
resource "aws_lambda_function" "shipping" {
  role = aws_iam_role.shipping.arn
}
resource "aws_iam_role" "shipping" {}
resource "aws_iam_role_policy" "shipping" {
  role   = aws_iam_role.shipping.id
  policy = jsonencode({ Statement = local.first })
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The queue is found.
    assert_eq!(
        dependencies(&result),
        ["aws_lambda_function.shipping -> aws_sqs_queue.orders | IamPolicy main.tf:4"]
    );
}

// Summary: Statements chosen by two keys of one map are both read.
#[test]
fn two_keys_of_one_map_are_both_read() {
    // Arrange: A policy that lists two statements of one local map.
    let main = r#"resource "aws_dynamodb_table" "orders" {}
resource "aws_dynamodb_table" "returns" {}
locals {
  statements = {
    orders  = { Action = "dynamodb:PutItem", Resource = aws_dynamodb_table.orders.arn }
    returns = { Action = "dynamodb:PutItem", Resource = aws_dynamodb_table.returns.arn }
  }
}
resource "aws_lambda_function" "checkout" {
  role = aws_iam_role.checkout.arn
}
resource "aws_iam_role" "checkout" {}
resource "aws_iam_role_policy" "checkout" {
  role   = aws_iam_role.checkout.id
  policy = jsonencode({ Statement = [local.statements.orders, local.statements.returns] })
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: Both tables are dependencies.
    assert_eq!(
        dependencies(&result),
        [
            "aws_lambda_function.checkout -> aws_dynamodb_table.orders | IamPolicy main.tf:5",
            "aws_lambda_function.checkout -> aws_dynamodb_table.returns | IamPolicy main.tf:6",
        ]
    );
}

// Summary: A schedule takes dependencies from its role only while its target is unknown.
#[test]
fn role_of_a_schedule_counts_while_its_target_is_unknown() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            "its target has only a security group that a database allows",
            r#"resource "aws_scheduler_schedule" "report" {
  target {
    role_arn = aws_iam_role.scheduler.arn
    ecs_parameters {
      network_configuration {
        security_groups = [aws_security_group.report.id]
      }
    }
  }
}
resource "aws_iam_role" "scheduler" {}
resource "aws_iam_role_policy" "scheduler" {
  role   = aws_iam_role.scheduler.id
  policy = jsonencode({ Statement = [{ Action = "sqs:SendMessage", Resource = aws_sqs_queue.reports.arn }] })
}
resource "aws_sqs_queue" "reports" {}
resource "aws_security_group" "report" {}
resource "aws_db_instance" "books" {
  vpc_security_group_ids = [aws_security_group.books.id]
}
resource "aws_security_group" "books" {
  ingress {
    security_groups = [aws_security_group.report.id]
  }
}"#,
            &["aws_scheduler_schedule.report -> aws_sqs_queue.reports | IamPolicy main.tf:14"],
        ),
        (
            "the ARN of the target names what it starts",
            r#"resource "aws_scheduler_schedule" "report" {
  target {
    arn      = aws_lambda_function.report.arn
    role_arn = aws_iam_role.scheduler.arn
  }
}
resource "aws_iam_role" "scheduler" {}
resource "aws_iam_role_policy" "scheduler" {
  role = aws_iam_role.scheduler.id
  policy = jsonencode({ Statement = [{ Action = "lambda:InvokeFunction",
    Resource = [aws_lambda_function.report.arn, aws_lambda_function.cleanup.arn] }] })
}
resource "aws_lambda_function" "report" {}
resource "aws_lambda_function" "cleanup" {}"#,
            &["aws_scheduler_schedule.report -> aws_lambda_function.report | Reference main.tf:3"],
        ),
    ];
    for &(name, main, expected) in cases {
        // Arrange: The file of the case.
        let files = [("main.tf", main)];

        // Act: Analyze it.
        let result = analyze_files(&files);

        // Assert: The dependencies are those of the case.
        assert_eq!(dependencies(&result), expected, "{name}");
    }
}

// Summary: An ARN with interpolations in a JSON policy is matched by the name that they make.
#[test]
fn interpolated_arn_in_a_json_policy_is_matched() {
    let data = r#"resource "aws_sqs_queue" "orders" {}
resource "aws_ssm_parameter" "url" {
  name  = "/shop/orders_url"
  value = aws_sqs_queue.orders.url
}
resource "aws_dynamodb_table" "orders" {
  name = "shop-orders"
}
"#;
    let cases = [
        (
            "a name with a variable",
            "arn:aws:dynamodb:*:*:table/${var.prefix}-orders",
            "aws_dynamodb_table.orders | IamPolicy envs/dev/app/main.tf:10",
        ),
        (
            "a parameter path with a variable",
            "arn:aws:ssm:*:*:parameter/${var.prefix}/orders_url",
            "aws_sqs_queue.orders | IamPolicy envs/dev/app/main.tf:10",
        ),
    ];
    for (name, resource, expected) in cases {
        // Arrange: A function whose heredoc policy writes the ARN with a variable.
        let app = format!(
            r#"variable "prefix" {{
  default = "shop"
}}
resource "aws_lambda_function" "checkout" {{
  role = aws_iam_role.checkout.arn
}}
resource "aws_iam_role" "checkout" {{}}
resource "aws_iam_role_policy" "checkout" {{
  role = aws_iam_role.checkout.id
  policy = <<JSON
{{"Statement": [{{"Effect": "Allow", "Action": "x:Get", "Resource": "{resource}"}}]}}
JSON
}}
"#
        );

        // Act: Analyze both roots.
        let result = analyze_files(&[
            ("envs/dev/data/main.tf", data),
            ("envs/dev/app/main.tf", &app),
        ]);

        // Assert: The function depends on what the name stands for.
        assert_eq!(
            dependencies(&result),
            [format!(
                "envs/dev/app:aws_lambda_function.checkout -> envs/dev/data:{expected}"
            )],
            "{name}"
        );
    }
}

// Summary: A resource that a JSON policy interpolates is a dependency on that line alone.
#[test]
fn interpolated_resource_in_a_json_policy_is_read_once() {
    // Arrange: A heredoc policy that builds a bucket ARN from the bucket itself.
    let main = r#"resource "aws_s3_bucket" "logs" {
  bucket = "shop-logs"
}
resource "aws_lambda_function" "checkout" {
  role = aws_iam_role.checkout.arn
}
resource "aws_iam_role" "checkout" {}
resource "aws_iam_role_policy" "checkout" {
  role   = aws_iam_role.checkout.id
  policy = <<JSON
{"Statement": [{"Effect": "Allow", "Action": "s3:PutObject",
  "Resource": "arn:aws:s3:::${aws_s3_bucket.logs.bucket}/*"}]}
JSON
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The only evidence is the line of the interpolation.
    assert_eq!(
        dependencies(&result),
        ["aws_lambda_function.checkout -> aws_s3_bucket.logs | IamPolicy main.tf:12"]
    );
}
