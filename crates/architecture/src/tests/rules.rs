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
    // Arrange: A role that only receives from one queue, also sends to another and is denied a topic.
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

// Summary: A JSON heredoc in a role and a policy from a template file both lead to their resources.
#[test]
fn policy_text_is_read_in_every_form() {
    // Arrange: A heredoc inline policy of the role and a policy made from a template file.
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
    // Arrange: A mapping, a subscription, a notification, a rule on a bus, its target and a permission.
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

    // Assert: Each connection goes from its source, with the line that names the target or the bus.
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

// Summary: The security groups for a start belong to the started container, and those for the
// source of a pipe belong to the pipe.
#[test]
fn security_groups_of_a_start_belong_to_the_started_container() {
    let database = r#"
resource "aws_security_group" "report" {}
resource "aws_security_group" "books" {
  ingress {
    security_groups = [aws_security_group.report.id]
  }
}
resource "aws_db_instance" "books" {
  vpc_security_group_ids = [aws_security_group.books.id]
}
resource "aws_ecs_task_definition" "report" {}
"#;
    let cases: &[(&str, &str, &[&str])] = &[
        (
            "a schedule that starts a task",
            r#"resource "aws_scheduler_schedule" "report" {
  target {
    ecs_parameters {
      task_definition_arn = aws_ecs_task_definition.report.arn
      network_configuration {
        security_groups = [aws_security_group.report.id]
      }
    }
  }
}"#,
            &[
                "aws_ecs_task_definition.report -> aws_db_instance.books | SecurityGroup main.tf:14",
                "aws_scheduler_schedule.report -> aws_ecs_task_definition.report | Reference main.tf:4",
            ],
        ),
        (
            "an event target that starts a task",
            r#"resource "aws_cloudwatch_event_rule" "report" {}
resource "aws_cloudwatch_event_target" "report" {
  rule = aws_cloudwatch_event_rule.report.name
  ecs_target {
    task_definition_arn = aws_ecs_task_definition.report.arn
    network_configuration {
      security_groups = [aws_security_group.report.id]
    }
  }
}"#,
            &[
                "aws_cloudwatch_event_rule.report -> aws_ecs_task_definition.report | Trigger main.tf:5",
                "aws_ecs_task_definition.report -> aws_db_instance.books | SecurityGroup main.tf:14",
            ],
        ),
        (
            "a schedule and a target that name a task by text",
            r#"resource "aws_scheduler_schedule" "report" {
  target {
    ecs_parameters {
      task_definition_arn = "arn:aws:ecs:us-east-1:123456789012:task-definition/report:1"
      network_configuration {
        security_groups = [aws_security_group.report.id]
      }
    }
  }
}
resource "aws_cloudwatch_event_rule" "report" {}
resource "aws_cloudwatch_event_target" "report" {
  rule = aws_cloudwatch_event_rule.report.name
  ecs_target {
    task_definition_arn = "arn:aws:ecs:us-east-1:123456789012:task-definition/report:1"
    network_configuration {
      security_groups = [aws_security_group.report.id]
    }
  }
}"#,
            &[],
        ),
        (
            "a schedule, a target and a workflow that start no container",
            r#"resource "aws_sqs_queue" "jobs" {}
resource "aws_lambda_function" "cleanup" {}
resource "aws_scheduler_schedule" "report" {
  target {
    arn = aws_sqs_queue.jobs.arn
    network_configuration {
      security_groups = [aws_security_group.report.id]
    }
  }
}
resource "aws_cloudwatch_event_rule" "cleanup" {}
resource "aws_cloudwatch_event_target" "cleanup" {
  rule = aws_cloudwatch_event_rule.cleanup.name
  arn  = aws_lambda_function.cleanup.arn
  network_configuration {
    security_groups = [aws_security_group.report.id]
  }
}
module "restock" {
  source             = "terraform-aws-modules/step-functions/aws"
  security_group_ids = [aws_security_group.report.id]
}"#,
            &[
                "aws_cloudwatch_event_rule.cleanup -> aws_lambda_function.cleanup | Trigger main.tf:14",
                "aws_scheduler_schedule.report -> aws_sqs_queue.jobs | Reference main.tf:5",
            ],
        ),
        (
            "a pipe that connects to its source and starts a task",
            r#"resource "aws_security_group" "poll" {}
resource "aws_vpc_security_group_ingress_rule" "poll" {
  security_group_id            = aws_security_group.books.id
  referenced_security_group_id = aws_security_group.poll.id
}
resource "aws_pipes_pipe" "report" {
  target = aws_ecs_task_definition.report.arn
  source_parameters {
    self_managed_kafka_parameters {
      vpc {
        security_groups = [aws_security_group.poll.id]
      }
    }
  }
  target_parameters {
    ecs_task_parameters {
      network_configuration {
        aws_vpc_configuration {
          security_groups = [aws_security_group.report.id]
        }
      }
    }
  }
}"#,
            &[
                "aws_ecs_task_definition.report -> aws_db_instance.books | SecurityGroup main.tf:28",
                "aws_pipes_pipe.report -> aws_db_instance.books | SecurityGroup main.tf:4",
                "aws_pipes_pipe.report -> aws_ecs_task_definition.report | Reference main.tf:7",
            ],
        ),
    ];
    for &(name, main, expected) in cases {
        // Arrange: The file of the case, followed by a database that allows one security group.
        let main = format!("{main}{database}");

        // Act: Analyze it.
        let result = analyze_files(&[("main.tf", &main)]);

        // Assert: The dependencies are those of the case.
        assert_eq!(dependencies(&result), expected, "{name}");
    }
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

// Summary: A load balancer with a routing dependency gains none from its security groups alone.
#[test]
fn security_groups_add_only_evidence_to_a_routing_balancer() {
    // Arrange: A balancer that routes to one of two functions, and one that only receives routing.
    let main = r#"resource "aws_security_group" "web" {}
resource "aws_security_group" "app" {
  ingress {
    security_groups = [aws_security_group.web.id]
  }
}
resource "aws_lb" "store" {
  security_groups = [aws_security_group.web.id]
}
resource "aws_lb_listener" "store" {
  load_balancer_arn = aws_lb.store.arn
  default_action {
    target_group_arn = aws_lb_target_group.api.arn
  }
}
resource "aws_lb_target_group" "api" {}
resource "aws_lambda_function" "api" {
  vpc_config {
    security_group_ids = [aws_security_group.app.id]
  }
}
resource "aws_lb_target_group_attachment" "api" {
  target_group_arn = aws_lb_target_group.api.arn
  target_id        = aws_lambda_function.api.arn
}
resource "aws_lambda_function" "batch" {
  vpc_config {
    security_group_ids = [aws_security_group.app.id]
  }
}
resource "aws_lb" "internal" {
  security_groups = [aws_security_group.web.id]
}
resource "aws_apigatewayv2_api" "public" {}
resource "aws_apigatewayv2_integration" "internal" {
  api_id          = aws_apigatewayv2_api.public.id
  integration_uri = aws_lb.internal.arn
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: Only the balancer without targets reaches both functions through the groups.
    assert_eq!(
        dependencies(&result),
        [
            "aws_apigatewayv2_api.public -> aws_lb.internal | Routing main.tf:37",
            "aws_lb.internal -> aws_lambda_function.api | SecurityGroup main.tf:4",
            "aws_lb.internal -> aws_lambda_function.batch | SecurityGroup main.tf:4",
            "aws_lb.store -> aws_lambda_function.api | SecurityGroup main.tf:4, Routing main.tf:24",
        ]
    );
}

// Summary: A sender that routes to no group member reaches every component that allows it.
#[test]
fn allowed_senders_reach_each_group() {
    let cases: [(&str, &str, &[&str]); 2] = [
        (
            "a balancer without targets and two groups",
            r#"resource "aws_security_group" "web" {}
resource "aws_security_group" "api" {
  ingress {
    security_groups = [aws_security_group.web.id]
  }
}
resource "aws_security_group" "batch" {
  ingress {
    security_groups = [aws_security_group.web.id]
  }
}
resource "aws_lb" "store" {
  security_groups = [aws_security_group.web.id]
}
resource "aws_lambda_function" "api" {
  vpc_config {
    security_group_ids = [aws_security_group.api.id]
  }
}
resource "aws_lambda_function" "batch" {
  vpc_config {
    security_group_ids = [aws_security_group.batch.id]
  }
}"#,
            &[
                "aws_lb.store -> aws_lambda_function.api | SecurityGroup main.tf:4",
                "aws_lb.store -> aws_lambda_function.batch | SecurityGroup main.tf:9",
            ],
        ),
        (
            "an API that routes to another function",
            r#"module "public" {
  source             = "terraform-aws-modules/apigateway-v2/aws"
  security_group_ids = [aws_security_group.web.id]
}
resource "aws_apigatewayv2_integration" "api" {
  api_id          = module.public.api_id
  integration_uri = aws_lambda_function.api.arn
}
resource "aws_lambda_function" "api" {}
resource "aws_security_group" "web" {}
resource "aws_security_group" "batch" {
  ingress {
    security_groups = [aws_security_group.web.id]
  }
}
resource "aws_lambda_function" "batch" {
  vpc_config {
    security_group_ids = [aws_security_group.batch.id]
  }
}"#,
            &[
                "module.public -> aws_lambda_function.api | Routing main.tf:7",
                "module.public -> aws_lambda_function.batch | SecurityGroup main.tf:13",
            ],
        ),
    ];
    for (name, main, expected) in cases {
        // Act: Analyze the file.
        let result = analyze_files(&[("main.tf", main)]);

        // Assert: The dependencies are those of the case.
        assert_eq!(dependencies(&result), expected, "{name}");
    }
}

// Summary: A security group that allows itself makes no dependency between its members.
#[test]
fn a_group_that_allows_itself_connects_nothing() {
    // Arrange: A group with a rule from itself, used by two functions.
    let main = r#"resource "aws_security_group" "app" {}
resource "aws_vpc_security_group_ingress_rule" "app" {
  security_group_id            = aws_security_group.app.id
  referenced_security_group_id = aws_security_group.app.id
}
resource "aws_lambda_function" "api" {
  vpc_config {
    security_group_ids = [aws_security_group.app.id]
  }
}
resource "aws_lambda_function" "batch" {
  vpc_config {
    security_group_ids = [aws_security_group.app.id]
  }
}"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: There is no dependency.
    assert_eq!(dependencies(&result), [""; 0]);
}

// Summary: A rule that names the security group made by an EKS cluster connects the cluster.
#[test]
fn security_group_of_an_eks_cluster_stands_for_the_cluster() {
    // Arrange: Rules in which the cluster's own security group allows and is allowed.
    let main = r#"resource "aws_eks_cluster" "apps" {
  vpc_config {}
}
resource "aws_security_group" "internal" {}
resource "aws_lb" "internal" {
  security_groups = [aws_security_group.internal.id]
}
resource "aws_security_group_rule" "from_internal" {
  type                     = "ingress"
  security_group_id        = aws_eks_cluster.apps.vpc_config[0].cluster_security_group_id
  source_security_group_id = aws_security_group.internal.id
}
resource "aws_db_instance" "books" {
  vpc_security_group_ids = [aws_security_group.books.id]
}
resource "aws_security_group" "books" {}
resource "aws_security_group_rule" "from_apps" {
  type                     = "ingress"
  security_group_id        = aws_security_group.books.id
  source_security_group_id = aws_eks_cluster.apps.vpc_config[0].cluster_security_group_id
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The load balancer points to the cluster, and the cluster to the database.
    assert_eq!(
        dependencies(&result),
        [
            "aws_eks_cluster.apps -> aws_db_instance.books | SecurityGroup main.tf:20",
            "aws_lb.internal -> aws_eks_cluster.apps | SecurityGroup main.tf:11",
        ]
    );
}

// Summary: Two findings of one dependency are listed as its evidence in the order of their lines.
#[test]
fn evidence_of_one_dependency_is_listed_together() {
    // Arrange: A function that names a queue and may send to it.
    let main = r#"resource "aws_sqs_queue" "orders" {}
resource "aws_lambda_function" "checkout" {
  role = aws_iam_role.checkout.arn
  environment {
    variables = { QUEUE = aws_sqs_queue.orders.url }
  }
}
resource "aws_iam_role" "checkout" {}
resource "aws_iam_role_policy" "checkout" {
  role   = aws_iam_role.checkout.id
  policy = jsonencode({ Statement = [{ Action = "sqs:SendMessage", Resource = aws_sqs_queue.orders.arn }] })
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: There is one dependency with both lines.
    assert_eq!(
        dependencies(&result),
        [
            "aws_lambda_function.checkout -> aws_sqs_queue.orders | Reference main.tf:5, IamPolicy main.tf:11"
        ]
    );
}

// Summary: A component does not depend on itself.
#[test]
fn component_does_not_depend_on_itself() {
    // Arrange: A queue that names itself and a subscription from a topic to itself.
    let main = r#"resource "aws_sqs_queue" "orders" {
  redrive_policy = aws_sqs_queue.orders.arn
}
resource "aws_sns_topic" "news" {}
resource "aws_sns_topic_subscription" "news" {
  topic_arn = aws_sns_topic.news.arn
  endpoint  = aws_sns_topic.news.arn
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: There are no dependencies.
    assert_eq!(dependencies(&result), Vec::<String>::new());
}

// Summary: An egress rule of a security group makes no dependency.
#[test]
fn egress_rule_is_no_dependency() {
    // Arrange: A rule that lets one server's group send to another.
    let main = r#"resource "aws_instance" "web" {
  vpc_security_group_ids = [aws_security_group.web.id]
}
resource "aws_instance" "books" {
  vpc_security_group_ids = [aws_security_group.books.id]
}
resource "aws_security_group" "web" {}
resource "aws_security_group" "books" {}
resource "aws_security_group_rule" "out" {
  type                     = "egress"
  security_group_id        = aws_security_group.web.id
  source_security_group_id = aws_security_group.books.id
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: There are no dependencies.
    assert_eq!(dependencies(&result), Vec::<String>::new());
}

// Summary: A launch template gives its security groups and its role to the group that uses it.
#[test]
fn launch_template_belongs_to_its_group() {
    // Arrange: An Auto Scaling group whose template has a security group and an instance profile.
    let main = r#"resource "aws_autoscaling_group" "web" {
  launch_template {
    id = aws_launch_template.web.id
  }
}
resource "aws_launch_template" "web" {
  vpc_security_group_ids = [aws_security_group.web.id]
  iam_instance_profile {
    name = aws_iam_instance_profile.web.name
  }
}
resource "aws_iam_instance_profile" "web" {
  role = aws_iam_role.web.name
}
resource "aws_iam_role" "web" {}
resource "aws_iam_role_policy" "web" {
  role   = aws_iam_role.web.id
  policy = jsonencode({ Statement = [{ Action = "s3:GetObject", Resource = aws_s3_bucket.covers.arn }] })
}
resource "aws_s3_bucket" "covers" {}
resource "aws_security_group" "web" {}
resource "aws_db_instance" "books" {
  vpc_security_group_ids = [aws_security_group.books.id]
}
resource "aws_security_group" "books" {
  ingress {
    security_groups = [aws_security_group.web.id]
  }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The group depends on the bucket and on the database.
    assert_eq!(
        dependencies(&result),
        [
            "aws_autoscaling_group.web -> aws_db_instance.books | SecurityGroup main.tf:27",
            "aws_autoscaling_group.web -> aws_s3_bucket.covers | IamPolicy main.tf:18",
        ]
    );
}

// Summary: Each kind of connecting resource and module argument makes its dependency.
#[test]
fn every_connection_makes_its_dependency() {
    let cases: &[(&str, &str, &str)] = &[
        (
            "a pipe source",
            r#"resource "aws_sqs_queue" "a" {}
resource "aws_pipes_pipe" "b" {
  source = aws_sqs_queue.a.arn
}"#,
            "aws_sqs_queue.a -> aws_pipes_pipe.b | Trigger main.tf:3",
        ),
        (
            "an S3 notification module",
            r#"resource "aws_s3_bucket" "a" {}
resource "aws_sqs_queue" "b" {}
module "n" {
  source            = "terraform-aws-modules/s3-bucket/aws//modules/notification"
  bucket            = aws_s3_bucket.a.id
  sqs_notifications = { b = { queue_arn = aws_sqs_queue.b.arn } }
}"#,
            "aws_s3_bucket.a -> aws_sqs_queue.b | Trigger main.tf:6",
        ),
        (
            "an event invoke config",
            r#"resource "aws_lambda_function" "a" {}
resource "aws_sqs_queue" "b" {}
resource "aws_lambda_function_event_invoke_config" "a" {
  function_name = aws_lambda_function.a.function_name
  destination_config {
    on_failure {
      destination = aws_sqs_queue.b.arn
    }
  }
}"#,
            "aws_lambda_function.a -> aws_sqs_queue.b | Trigger main.tf:7",
        ),
        (
            "an SES notification",
            r#"resource "aws_ses_domain_identity" "a" {}
resource "aws_sns_topic" "b" {}
resource "aws_ses_identity_notification_topic" "a" {
  identity  = aws_ses_domain_identity.a.domain
  topic_arn = aws_sns_topic.b.arn
}"#,
            "aws_ses_domain_identity.a -> aws_sns_topic.b | Trigger main.tf:5",
        ),
        (
            "a redrive policy",
            r#"resource "aws_sqs_queue" "a" {}
resource "aws_sqs_queue" "b" {}
resource "aws_sqs_queue_redrive_policy" "a" {
  queue_url      = aws_sqs_queue.a.id
  redrive_policy = jsonencode({ deadLetterTargetArn = aws_sqs_queue.b.arn })
}"#,
            "aws_sqs_queue.a -> aws_sqs_queue.b | Trigger main.tf:5",
        ),
        (
            "an AppSync data source",
            r#"resource "aws_appsync_graphql_api" "a" {}
resource "aws_dynamodb_table" "b" {}
resource "aws_appsync_datasource" "b" {
  api_id = aws_appsync_graphql_api.a.id
  dynamodb_config {
    table_name = aws_dynamodb_table.b.name
  }
}"#,
            "aws_appsync_graphql_api.a -> aws_dynamodb_table.b | Routing main.tf:6",
        ),
        (
            "a database proxy target",
            r#"resource "aws_db_proxy" "a" {}
resource "aws_db_instance" "b" {}
resource "aws_db_proxy_target" "b" {
  db_proxy_name          = aws_db_proxy.a.name
  db_instance_identifier = aws_db_instance.b.identifier
}"#,
            "aws_db_proxy.a -> aws_db_instance.b | Routing main.tf:5",
        ),
        (
            "an Auto Scaling attachment and a default action",
            r#"resource "aws_lb" "a" {}
resource "aws_lb_listener" "a" {
  load_balancer_arn = aws_lb.a.arn
  default_action {
    target_group_arn = aws_lb_target_group.a.arn
  }
}
resource "aws_lb_target_group" "a" {}
resource "aws_autoscaling_group" "b" {}
resource "aws_autoscaling_attachment" "b" {
  autoscaling_group_name = aws_autoscaling_group.b.name
  lb_target_group_arn    = aws_lb_target_group.a.arn
}"#,
            "aws_lb.a -> aws_autoscaling_group.b | Routing main.tf:11",
        ),
        (
            "a default action in front of a service",
            r#"resource "aws_lb" "a" {}
resource "aws_lb_listener" "a" {
  load_balancer_arn = aws_lb.a.arn
  default_action {
    target_group_arn = aws_lb_target_group.a.arn
  }
}
resource "aws_lb_target_group" "a" {}
resource "aws_ecs_service" "b" {
  load_balancer {
    target_group_arn = aws_lb_target_group.a.arn
  }
}"#,
            "aws_lb.a -> aws_ecs_service.b | Routing main.tf:11",
        ),
        (
            "a REST API integration",
            r#"resource "aws_api_gateway_rest_api" "a" {}
resource "aws_lambda_function" "b" {}
resource "aws_api_gateway_integration" "b" {
  rest_api_id = aws_api_gateway_rest_api.a.id
  uri         = aws_lambda_function.b.invoke_arn
}"#,
            "aws_api_gateway_rest_api.a -> aws_lambda_function.b | Routing main.tf:5",
        ),
        (
            "allowed triggers of a module",
            r#"resource "aws_sns_topic" "a" {}
module "b" {
  source           = "terraform-aws-modules/lambda/aws"
  allowed_triggers = { a = { source_arn = aws_sns_topic.a.arn } }
}"#,
            "aws_sns_topic.a -> module.b | Trigger main.tf:4",
        ),
        (
            "a security group module",
            r#"resource "aws_security_group" "web" {}
resource "aws_instance" "web" {
  vpc_security_group_ids = [aws_security_group.web.id]
}
module "books" {
  source = "terraform-aws-modules/security-group/aws"
  ingress_with_source_security_group_id = [
    { source_security_group_id = aws_security_group.web.id },
  ]
}
resource "aws_db_instance" "books" {
  vpc_security_group_ids = [module.books.security_group_id]
}"#,
            "aws_instance.web -> aws_db_instance.books | SecurityGroup main.tf:8",
        ),
        (
            "task role statements of a module",
            r#"resource "aws_sqs_queue" "a" {}
module "b" {
  source = "terraform-aws-modules/ecs/aws//modules/service"
  tasks_iam_role_statements = [
    { actions = ["sqs:SendMessage"], resources = [aws_sqs_queue.a.arn] },
  ]
}"#,
            "module.b -> aws_sqs_queue.a | IamPolicy main.tf:5",
        ),
        (
            "an ALB target group attachment",
            r#"resource "aws_lb" "a" {}
resource "aws_lb_listener" "a" {
  load_balancer_arn = aws_lb.a.arn
  default_action {
    target_group_arn = aws_lb_target_group.a.arn
  }
}
resource "aws_lb_target_group" "a" {}
resource "aws_instance" "b" {}
resource "aws_alb_target_group_attachment" "b" {
  target_group_arn = aws_lb_target_group.a.arn
  target_id        = aws_instance.b.id
}"#,
            "aws_lb.a -> aws_instance.b | Routing main.tf:12",
        ),
        (
            "an ALB listener",
            r#"resource "aws_lb" "a" {}
resource "aws_alb_listener" "a" {
  load_balancer_arn = aws_lb.a.arn
  default_action {
    target_group_arn = aws_lb_target_group.a.arn
  }
}
resource "aws_lb_target_group" "a" {}
resource "aws_ecs_service" "b" {
  load_balancer {
    target_group_arn = aws_lb_target_group.a.arn
  }
}"#,
            "aws_lb.a -> aws_ecs_service.b | Routing main.tf:11",
        ),
        (
            "an ALB listener rule",
            r#"resource "aws_lb" "a" {}
resource "aws_lb_listener" "a" {
  load_balancer_arn = aws_lb.a.arn
}
resource "aws_alb_listener_rule" "a" {
  listener_arn = aws_lb_listener.a.arn
  action {
    target_group_arn = aws_lb_target_group.a.arn
  }
}
resource "aws_lb_target_group" "a" {}
resource "aws_ecs_service" "b" {
  load_balancer {
    target_group_arn = aws_lb_target_group.a.arn
  }
}"#,
            "aws_lb.a -> aws_ecs_service.b | Routing main.tf:14",
        ),
        (
            "target group ARNs of a group",
            r#"resource "aws_lb" "a" {}
resource "aws_lb_listener" "a" {
  load_balancer_arn = aws_lb.a.arn
  default_action {
    target_group_arn = aws_lb_target_group.a.arn
  }
}
resource "aws_lb_target_group" "a" {}
resource "aws_autoscaling_group" "b" {
  target_group_arns = [aws_lb_target_group.a.arn]
}"#,
            "aws_lb.a -> aws_autoscaling_group.b | Routing main.tf:10",
        ),
        (
            "classic load balancers of a group",
            r#"resource "aws_elb" "a" {}
resource "aws_autoscaling_group" "b" {
  load_balancers = [aws_elb.a.name]
}"#,
            "aws_elb.a -> aws_autoscaling_group.b | Routing main.tf:3",
        ),
        (
            "an alternate target group",
            r#"resource "aws_lb" "a" {}
resource "aws_lb_listener" "a" {
  load_balancer_arn = aws_lb.a.arn
  default_action {
    target_group_arn = aws_lb_target_group.a.arn
  }
}
resource "aws_lb_target_group" "a" {}
resource "aws_ecs_service" "b" {
  load_balancer {
    advanced_configuration {
      alternate_target_group_arn = aws_lb_target_group.a.arn
    }
  }
}"#,
            "aws_lb.a -> aws_ecs_service.b | Routing main.tf:12",
        ),
    ];
    for &(name, main, expected) in cases {
        // Arrange: The file of the case.
        let files = [("main.tf", main)];

        // Act: Analyze it.
        let result = analyze_files(&files);

        // Assert: The dependency of the case is the only one.
        assert_eq!(dependencies(&result), [expected], "{name}");
    }
}

// Summary: A balancer with only a reference dependency still reaches who allows its group.
#[test]
fn a_balancer_without_routing_keeps_its_security_group_dependency() {
    // Arrange: A balancer that names a bucket, whose group a function allows.
    let main = r#"resource "aws_s3_bucket" "logs" {}
resource "aws_security_group" "web" {}
resource "aws_security_group" "app" {
  ingress {
    security_groups = [aws_security_group.web.id]
  }
}
resource "aws_lb" "store" {
  security_groups        = [aws_security_group.web.id]
  desync_mitigation_mode = aws_s3_bucket.logs.id
}
resource "aws_lambda_function" "api" {
  vpc_config {
    security_group_ids = [aws_security_group.app.id]
  }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The balancer depends on the bucket and on the function.
    assert_eq!(
        dependencies(&result),
        [
            "aws_lb.store -> aws_lambda_function.api | SecurityGroup main.tf:5",
            "aws_lb.store -> aws_s3_bucket.logs | Reference main.tf:10",
        ]
    );
}

// Summary: The targets of each balancer limit only the dependencies of that balancer.
#[test]
fn each_balancer_has_its_own_targets() {
    // Arrange: Two balancers with one target each, where the second target allows the first balancer.
    let main = r#"resource "aws_security_group" "web" {}
resource "aws_security_group" "app" {
  ingress {
    security_groups = [aws_security_group.web.id]
  }
}
resource "aws_lb" "a" {
  security_groups = [aws_security_group.web.id]
}
resource "aws_lb" "b" {}
resource "aws_lb_listener" "a" {
  load_balancer_arn = aws_lb.a.arn
  default_action {
    target_group_arn = aws_lb_target_group.jobs.arn
  }
}
resource "aws_lb_listener" "b" {
  load_balancer_arn = aws_lb.b.arn
  default_action {
    target_group_arn = aws_lb_target_group.api.arn
  }
}
resource "aws_lb_target_group" "jobs" {}
resource "aws_lb_target_group" "api" {}
resource "aws_lambda_function" "jobs" {}
resource "aws_lambda_function" "api" {
  vpc_config {
    security_group_ids = [aws_security_group.app.id]
  }
}
resource "aws_lb_target_group_attachment" "jobs" {
  target_group_arn = aws_lb_target_group.jobs.arn
  target_id        = aws_lambda_function.jobs.arn
}
resource "aws_lb_target_group_attachment" "api" {
  target_group_arn = aws_lb_target_group.api.arn
  target_id        = aws_lambda_function.api.arn
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: Each balancer depends only on its target.
    assert_eq!(
        dependencies(&result),
        [
            "aws_lb.a -> aws_lambda_function.jobs | Routing main.tf:33",
            "aws_lb.b -> aws_lambda_function.api | Routing main.tf:37",
        ]
    );
}

// Summary: A pattern of S3 events that refers to a bucket gives only the start from the bucket.
#[test]
fn a_pattern_that_refers_to_a_bucket_is_no_use_of_it() {
    let bucket = "resource \"aws_s3_bucket\" \"files\" {\n  bucket = \"shop-files\"\n}\n";
    let cases = [
        (
            "a heredoc with an interpolation",
            r#"resource "aws_cloudwatch_event_rule" "up" {
  event_pattern = <<EOT
{"source": ["aws.s3"],
 "detail": {"bucket": {"name": ["${aws_s3_bucket.files.id}"]}}}
EOT
}
"#,
        ),
        (
            "a local",
            r#"locals {
  pattern = {
    source = ["aws.s3"]
    detail = { bucket = { name = [aws_s3_bucket.files.id] } }
  }
}
resource "aws_cloudwatch_event_rule" "up" {
  event_pattern = local.pattern
}
"#,
        ),
        (
            "jsonencode of a local",
            r#"locals {
  pattern = {
    source = ["aws.s3"]
    detail = { bucket = { name = [aws_s3_bucket.files.id] } }
  }
}
resource "aws_cloudwatch_event_rule" "up" {
  event_pattern = jsonencode(local.pattern)
}
"#,
        ),
        (
            "names in a local",
            r#"locals {
  names = [aws_s3_bucket.files.id]
}
resource "aws_cloudwatch_event_rule" "up" {
  event_pattern = jsonencode({
    source = ["aws.s3"]
    detail = { bucket = { name = local.names } }
  })
}
"#,
        ),
    ];
    for (name, rule) in cases {
        // Act: Analyze the bucket and the rule.
        let result = analyze_files(&[("main.tf", &format!("{rule}{bucket}"))]);

        // Assert: The one dependency starts at the bucket and is a trigger.
        let found = dependencies(&result);
        assert_eq!(found.len(), 1, "{name}: {found:?}");
        assert!(
            found[0].starts_with(
                "aws_s3_bucket.files -> aws_cloudwatch_event_rule.up | Trigger main.tf:"
            ),
            "{name}: {found:?}"
        );
    }
}

// Summary: Another attribute of a rule that refers to the bucket of its pattern is a reference.
#[test]
fn another_attribute_of_a_rule_keeps_its_reference() {
    // Arrange: A rule whose pattern and role name refer to one bucket on one line.
    let main = r#"resource "aws_s3_bucket" "files" {}
resource "aws_cloudwatch_event_rule" "up" {
  event_pattern = jsonencode({ source = ["aws.s3"], detail = { bucket = { name = [aws_s3_bucket.files.id] } } }), role_arn = aws_s3_bucket.files.arn
}
"#
    .replace("}), role_arn", "})\n  role_arn");

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", &main)]);

    // Assert: The bucket starts the rule, and the rule refers to the bucket on line 4 (1-based).
    assert_eq!(
        dependencies(&result),
        [
            "aws_cloudwatch_event_rule.up -> aws_s3_bucket.files | Reference main.tf:4",
            "aws_s3_bucket.files -> aws_cloudwatch_event_rule.up | Trigger main.tf:3",
        ]
    );
}
