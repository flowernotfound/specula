use super::{analyze_files, components, dependencies};

// Summary: An attribute that names another component makes a dependency on it.
#[test]
fn reference_points_from_the_referring_component() {
    // Arrange: A function whose environment names a queue, and attributes that are no dependency.
    let main = r#"resource "aws_lambda_function" "checkout" {
  environment {
    variables = {
      ORDERS = aws_sqs_queue.orders.url
    }
  }
  tags       = { catalog = aws_s3_bucket.catalog.arn }
  depends_on = [aws_s3_bucket.catalog]
  s3_bucket  = aws_s3_bucket.catalog.id
  name       = "checkout-${aws_s3_bucket.catalog.id}"
}
resource "aws_sqs_queue" "orders" {}
resource "aws_s3_bucket" "catalog" {}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: Only the environment variable makes a dependency, on its own line.
    assert_eq!(
        dependencies(&result),
        ["aws_lambda_function.checkout -> aws_sqs_queue.orders | Reference main.tf:4"]
    );
}

// Summary: A policy of a component's role points from the component to each allowed resource.
#[test]
fn policy_points_from_the_role_user_to_the_resource() {
    // Arrange: A function whose role allows writing a table and denies deleting a bucket.
    let main = r#"resource "aws_lambda_function" "checkout" {
  role = aws_iam_role.checkout.arn
}
resource "aws_iam_role" "checkout" {}
resource "aws_iam_role_policy" "checkout" {
  role = aws_iam_role.checkout.id
  policy = jsonencode({
    Statement = [
      {
        Effect   = "Allow"
        Action   = ["dynamodb:PutItem"]
        Resource = aws_dynamodb_table.orders.arn
      },
      {
        Effect   = "Deny"
        Action   = ["s3:DeleteObject"]
        Resource = "${aws_s3_bucket.catalog.arn}/*"
      },
    ]
  })
}
resource "aws_dynamodb_table" "orders" {}
resource "aws_s3_bucket" "catalog" {}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The allowed table is the only dependency.
    assert_eq!(
        dependencies(&result),
        ["aws_lambda_function.checkout -> aws_dynamodb_table.orders | IamPolicy main.tf:12"]
    );
}

// Summary: A statement that only allows receiving points from the resource to the component.
#[test]
fn receive_only_statement_points_to_the_consumer() {
    // Arrange: A role that may receive from one queue and also send to another.
    let main = r#"resource "aws_lambda_function" "shipping" {
  role = aws_iam_role.shipping.arn
}
resource "aws_iam_role" "shipping" {}
resource "aws_iam_policy" "shipping" {
  policy = data.aws_iam_policy_document.shipping.json
}
resource "aws_iam_role_policy_attachment" "shipping" {
  role       = aws_iam_role.shipping.name
  policy_arn = aws_iam_policy.shipping.arn
}
data "aws_iam_policy_document" "shipping" {
  statement {
    actions   = ["sqs:ReceiveMessage", "sqs:DeleteMessage"]
    resources = [aws_sqs_queue.orders.arn]
  }
  statement {
    actions   = ["sqs:ReceiveMessage", "sqs:SendMessage"]
    resources = [aws_sqs_queue.returns.arn]
  }
  statement {
    effect    = "Deny"
    actions   = ["sns:Publish"]
    resources = [aws_sns_topic.news.arn]
  }
}
resource "aws_sqs_queue" "orders" {}
resource "aws_sqs_queue" "returns" {}
resource "aws_sns_topic" "news" {}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: Only the queue that is just received from points to the function.
    assert_eq!(
        dependencies(&result),
        [
            "aws_lambda_function.shipping -> aws_sqs_queue.returns | IamPolicy main.tf:19",
            "aws_sqs_queue.orders -> aws_lambda_function.shipping | IamPolicy main.tf:15",
        ]
    );
}

// Summary: Policies written as JSON text, inline or unreadable all lead to their resources.
#[test]
fn policy_text_is_read_in_every_form() {
    // Arrange: A heredoc policy, an inline policy of the role and a template file.
    let main = r#"resource "aws_sfn_state_machine" "restock" {
  role_arn = aws_iam_role.restock.arn
}
resource "aws_iam_role" "restock" {
  inline_policy {
    policy = <<EOT
{"Statement": [{"Effect": "Allow", "Action": "sns:Publish", "Resource": "${aws_sns_topic.news.arn}"}]}
EOT
  }
}
resource "aws_iam_role_policy" "restock" {
  role   = aws_iam_role.restock.name
  policy = templatefile("policy.json", { table = aws_dynamodb_table.stock.arn })
}
resource "aws_sns_topic" "news" {}
resource "aws_dynamodb_table" "stock" {}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: Both policies give a dependency with the line of their reference.
    assert_eq!(
        dependencies(&result),
        [
            "aws_sfn_state_machine.restock -> aws_dynamodb_table.stock | IamPolicy main.tf:13",
            "aws_sfn_state_machine.restock -> aws_sns_topic.news | IamPolicy main.tf:7",
        ]
    );
}

// Summary: Resources that connect two components point from the source to what it starts.
#[test]
fn trigger_points_from_the_source() {
    // Arrange: An event source mapping, a subscription, a notification, a rule and a permission.
    let main = r#"resource "aws_lambda_function" "shipping" {}
resource "aws_sqs_queue" "orders" {}
resource "aws_sns_topic" "news" {}
resource "aws_s3_bucket" "catalog" {}
resource "aws_cloudwatch_event_rule" "nightly" {
  event_bus_name = aws_cloudwatch_event_bus.store.name
}
resource "aws_cloudwatch_event_bus" "store" {}
resource "aws_cognito_user_pool" "readers" {}
resource "aws_lambda_event_source_mapping" "orders" {
  event_source_arn = aws_sqs_queue.orders.arn
  function_name    = aws_lambda_function.shipping.arn
}
resource "aws_sns_topic_subscription" "news" {
  topic_arn = aws_sns_topic.news.arn
  endpoint  = aws_sqs_queue.orders.arn
}
resource "aws_s3_bucket_notification" "catalog" {
  bucket = aws_s3_bucket.catalog.id
  topic {
    topic_arn = aws_sns_topic.news.arn
  }
}
resource "aws_cloudwatch_event_target" "nightly" {
  rule = aws_cloudwatch_event_rule.nightly.name
  arn  = aws_lambda_function.shipping.arn
}
resource "aws_lambda_permission" "readers" {
  function_name = aws_lambda_function.shipping.function_name
  source_arn    = aws_cognito_user_pool.readers.arn
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: Each connection goes from its source, with the line that names the target.
    assert_eq!(
        dependencies(&result),
        [
            "aws_cloudwatch_event_bus.store -> aws_cloudwatch_event_rule.nightly | Trigger main.tf:6",
            "aws_cloudwatch_event_rule.nightly -> aws_lambda_function.shipping | Trigger main.tf:26",
            "aws_cognito_user_pool.readers -> aws_lambda_function.shipping | Trigger main.tf:29",
            "aws_s3_bucket.catalog -> aws_sns_topic.news | Trigger main.tf:21",
            "aws_sns_topic.news -> aws_sqs_queue.orders | Trigger main.tf:16",
            "aws_sqs_queue.orders -> aws_lambda_function.shipping | Trigger main.tf:12",
        ]
    );
}

// Summary: A load balancer and an API point to what they forward requests to.
#[test]
fn routing_points_from_the_receiver() {
    // Arrange: A load balancer in front of a service and a server, and an API.
    let main = r#"resource "aws_lb" "store" {}
resource "aws_lb_listener" "http" {
  load_balancer_arn = aws_lb.store.arn
}
resource "aws_lb_listener_rule" "api" {
  listener_arn = aws_lb_listener.http.arn
  action {
    target_group_arn = aws_lb_target_group.api.arn
  }
}
resource "aws_lb_target_group" "api" {}
resource "aws_ecs_service" "api" {
  load_balancer {
    target_group_arn = aws_lb_target_group.api.arn
  }
}
resource "aws_instance" "legacy" {}
resource "aws_lb_target_group_attachment" "legacy" {
  target_group_arn = aws_lb_target_group.api.arn
  target_id        = aws_instance.legacy.id
}
resource "aws_apigatewayv2_api" "public" {}
resource "aws_apigatewayv2_integration" "search" {
  api_id          = aws_apigatewayv2_api.public.id
  integration_uri = aws_lambda_function.search.invoke_arn
}
resource "aws_apigatewayv2_integration" "store" {
  api_id          = aws_apigatewayv2_api.public.id
  integration_uri = aws_lb_listener.http.arn
}
resource "aws_lambda_function" "search" {}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The listeners, target groups and integrations are left out of the dependencies.
    assert_eq!(
        dependencies(&result),
        [
            "aws_apigatewayv2_api.public -> aws_lambda_function.search | Routing main.tf:25",
            "aws_apigatewayv2_api.public -> aws_lb.store | Routing main.tf:29",
            "aws_lb.store -> aws_ecs_service.api | Routing main.tf:14",
            "aws_lb.store -> aws_instance.legacy | Routing main.tf:20",
        ]
    );
}

// Summary: A security group rule points from the allowed component to the one that allows it.
#[test]
fn security_group_points_from_the_allowed_side() {
    // Arrange: Ingress written in the group, as a rule resource and as a VPC ingress rule.
    let main = r#"resource "aws_instance" "web" {
  vpc_security_group_ids = [aws_security_group.web.id]
}
resource "aws_db_instance" "books" {
  vpc_security_group_ids = [aws_security_group.books.id]
}
resource "aws_elasticache_cluster" "sessions" {
  security_group_ids = [aws_security_group.sessions.id]
}
resource "aws_mq_broker" "events" {
  security_groups = [aws_security_group.events.id]
}
resource "aws_scheduler_schedule" "report" {
  target {
    ecs_parameters {
      network_configuration {
        security_groups = [aws_security_group.books.id]
      }
    }
  }
}
resource "aws_security_group" "web" {}
resource "aws_security_group" "books" {
  ingress {
    security_groups = [aws_security_group.web.id]
  }
}
resource "aws_security_group" "sessions" {}
resource "aws_security_group_rule" "sessions" {
  type                     = "ingress"
  security_group_id        = aws_security_group.sessions.id
  source_security_group_id = aws_security_group.web.id
}
resource "aws_security_group" "events" {}
resource "aws_vpc_security_group_ingress_rule" "events" {
  security_group_id            = aws_security_group.events.id
  referenced_security_group_id = aws_security_group.web.id
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The server points to each store, and nothing points to the schedule.
    assert_eq!(
        dependencies(&result),
        [
            "aws_instance.web -> aws_db_instance.books | SecurityGroup main.tf:25",
            "aws_instance.web -> aws_elasticache_cluster.sessions | SecurityGroup main.tf:32",
            "aws_instance.web -> aws_mq_broker.events | SecurityGroup main.tf:37",
        ]
    );
}

// Summary: A task definition that a service runs is part of the service.
#[test]
fn task_definition_belongs_to_its_service() {
    // Arrange: A service with a task definition and a task definition without a service.
    let main = r#"resource "aws_ecs_service" "api" {
  task_definition = aws_ecs_task_definition.api.arn
}
resource "aws_ecs_task_definition" "api" {
  container_definitions = jsonencode([{
    environment = [{ name = "BUCKET", value = aws_s3_bucket.covers.id }]
    logConfiguration = { options = { bucket = aws_s3_bucket.logs.id } }
  }])
}
resource "aws_ecs_task_definition" "migration" {}
resource "aws_s3_bucket" "covers" {}
resource "aws_s3_bucket" "logs" {}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The service has the dependency of its task definition, and the other one remains.
    assert_eq!(
        (components(&result), dependencies(&result)),
        (
            vec![
                "aws_ecs_service.api".to_string(),
                "aws_ecs_task_definition.migration".to_string(),
                "aws_s3_bucket.covers".to_string(),
                "aws_s3_bucket.logs".to_string(),
            ],
            vec!["aws_ecs_service.api -> aws_s3_bucket.covers | Reference main.tf:6".to_string()]
        )
    );
}

// Summary: Services that run one task definition do not depend on each other through it.
#[test]
fn shared_task_definition_is_no_dependency() {
    // Arrange: Two services that name the same task definition, which names a bucket.
    let main = r#"resource "aws_ecs_service" "blue" {
  task_definition = aws_ecs_task_definition.api.arn
}
resource "aws_ecs_service" "green" {
  task_definition = aws_ecs_task_definition.api.arn
}
resource "aws_ecs_task_definition" "api" {
  volume {
    name = aws_s3_bucket.covers.id
  }
}
resource "aws_s3_bucket" "covers" {}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: Each service depends on the bucket alone.
    assert_eq!(
        dependencies(&result),
        [
            "aws_ecs_service.blue -> aws_s3_bucket.covers | Reference main.tf:9",
            "aws_ecs_service.green -> aws_s3_bucket.covers | Reference main.tf:9",
        ]
    );
}

// Summary: A reference to a part of a resource is a reference to the resource.
#[test]
fn part_of_a_resource_stands_for_it() {
    // Arrange: A distribution that names the website configuration of a bucket.
    let main = r#"resource "aws_cloudfront_distribution" "store" {
  origin {
    domain_name = aws_s3_bucket_website_configuration.site.website_endpoint
  }
}
resource "aws_s3_bucket_website_configuration" "site" {
  bucket = aws_s3_bucket.site.id
}
resource "aws_s3_bucket" "site" {}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The distribution depends on the bucket.
    assert_eq!(
        dependencies(&result),
        ["aws_cloudfront_distribution.store -> aws_s3_bucket.site | Reference main.tf:3"]
    );
}
