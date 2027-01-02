use std::path::PathBuf;

use super::{analyze_files, components, dependencies};
use crate::{Detail, Kind, Location};

const WORKER: &str = r#"resource "aws_lambda_function" "this" {}
resource "aws_sqs_queue" "jobs" {}
resource "aws_lambda_event_source_mapping" "jobs" {
  event_source_arn = aws_sqs_queue.jobs.arn
  function_name    = aws_lambda_function.this.arn
}
"#;

// Summary: Each call of a module gives its own components and dependencies under its own IDs.
#[test]
fn each_module_call_has_its_own_components() {
    // Arrange: A directory that calls the same module twice.
    let main = r#"module "invoices" {
  source = "../../modules/worker"
}
module "labels" {
  source = "../../modules/worker"
}
"#;

    // Act: Analyze the two directories.
    let result = analyze_files(&[
        ("apps/store/main.tf", main),
        ("modules/worker/main.tf", WORKER),
    ]);

    // Assert: There are four components, and each dependency stays inside its call.
    assert_eq!(
        components(&result),
        [
            "apps/store:module.invoices.aws_lambda_function.this",
            "apps/store:module.invoices.aws_sqs_queue.jobs",
            "apps/store:module.labels.aws_lambda_function.this",
            "apps/store:module.labels.aws_sqs_queue.jobs",
        ]
    );
    assert_eq!(
        dependencies(&result),
        [
            "apps/store:module.invoices.aws_sqs_queue.jobs -> apps/store:module.invoices.aws_lambda_function.this | Trigger modules/worker/main.tf:5",
            "apps/store:module.labels.aws_sqs_queue.jobs -> apps/store:module.labels.aws_lambda_function.this | Trigger modules/worker/main.tf:5",
        ]
    );

    // Assert: The first function is named after the call and is located in the module.
    let first = &result.diagrams[0].components[0];
    assert_eq!(
        (
            first.name.as_str(),
            first.kind,
            first.detail,
            &first.root,
            &first.location
        ),
        (
            "invoices",
            Kind::Function,
            Detail::Service("AWS Lambda"),
            &Some(PathBuf::from("apps/store")),
            &Location {
                path: PathBuf::from("modules/worker/main.tf"),
                line: 1
            }
        )
    );
}

// Summary: A widely used external module is one component whose arguments are its attributes.
#[test]
fn known_external_module_is_a_component() {
    // Arrange: Modules from the registry and from GitHub, with statements, triggers and routing.
    let main = r#"module "search" {
  source = "terraform-aws-modules/lambda/aws"
  environment_variables = {
    TABLE = module.books.dynamodb_table_arn
  }
  policy_statements = {
    covers = {
      actions   = ["s3:GetObject"]
      resources = [module.covers.s3_bucket_arn]
    }
  }
  event_source_mapping = {
    orders = { event_source_arn = aws_sqs_queue.orders.arn }
  }
}
module "books" {
  source = "github.com/terraform-aws-modules/terraform-aws-dynamodb-table?ref=v4"
}
module "covers" {
  source = "terraform-aws-modules/s3-bucket/aws"
}
resource "aws_sqs_queue" "orders" {}
module "alb" {
  source = "terraform-aws-modules/alb/aws"
  security_group_ingress_rules = {
    api = { referenced_security_group_id = aws_security_group.web.id }
  }
}
resource "aws_security_group" "web" {}
resource "aws_instance" "web" {
  vpc_security_group_ids = [aws_security_group.web.id]
}
resource "aws_ecs_service" "catalog" {
  load_balancer {
    target_group_arn = module.alb.target_groups["catalog"].arn
  }
}
module "network" {
  source = "terraform-aws-modules/vpc/aws"
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The network module is no component and no problem.
    assert_eq!(
        components(&result),
        [
            "aws_ecs_service.catalog",
            "aws_instance.web",
            "aws_sqs_queue.orders",
            "module.alb",
            "module.books",
            "module.covers",
            "module.search",
        ]
    );
    assert_eq!(result.problems, []);

    // Assert: Each of the five rules finds one dependency of an external module.
    assert_eq!(
        dependencies(&result),
        [
            "aws_instance.web -> module.alb | SecurityGroup main.tf:26",
            "aws_sqs_queue.orders -> module.search | Trigger main.tf:13",
            "module.alb -> aws_ecs_service.catalog | Routing main.tf:35",
            "module.search -> module.books | Reference main.tf:4",
            "module.search -> module.covers | IamPolicy main.tf:9",
        ]
    );
}

// Summary: The order of the input files does not change the result.
#[test]
fn file_order_does_not_change_the_result() {
    // Arrange: Files of two environments with a module and problems.
    let call = r#"module "invoices" {
  source = "../../modules/worker"
}
resource "aws_unheard_of" "thing" {}
module "other" {
  source = "example.com/other"
}
"#;
    let mut files = [
        ("envs/dev/main.tf", call),
        ("envs/prod/main.tf", call),
        ("envs/prod/broken.tf", "resource {{{"),
        ("modules/worker/main.tf", WORKER),
    ];

    // Act: Analyze the files in both orders.
    let forward = analyze_files(&files);
    files.reverse();
    let backward = analyze_files(&files);

    // Assert: The results are equal.
    assert_eq!(forward, backward);
}

// Summary: Arguments of external modules given by name lead to triggers, rules and routing.
#[test]
fn arguments_given_by_name_are_searched() {
    // Arrange: External modules whose arguments are locals and a variable of a local module.
    let main = r#"resource "aws_sqs_queue" "orders" {}
resource "aws_sns_topic" "news" {}
resource "aws_s3_bucket" "covers" {}
resource "aws_lambda_function" "resize" {}
resource "aws_security_group" "web" {}
resource "aws_instance" "web" {
  vpc_security_group_ids = [aws_security_group.web.id]
}
resource "aws_lb" "store" {}
resource "aws_lb_listener" "http" {
  load_balancer_arn = aws_lb.store.arn
  default_action {
    target_group_arn = aws_lb_target_group.api.arn
  }
}
resource "aws_lb_target_group" "api" {}
locals {
  mappings      = { orders = { event_source_arn = aws_sqs_queue.orders.arn } }
  ingress       = { web = { referenced_security_group_id = aws_security_group.web.id } }
  balancer      = { api = { target_group_arn = aws_lb_target_group.api.arn } }
  notifications = { resize = { function_arn = aws_lambda_function.resize.arn } }
}
module "worker" {
  source               = "terraform-aws-modules/lambda/aws"
  event_source_mapping = local.mappings
}
module "db" {
  source                       = "terraform-aws-modules/rds-aurora/aws"
  security_group_ingress_rules = local.ingress
}
module "api" {
  source        = "terraform-aws-modules/ecs/aws//modules/service"
  load_balancer = local.balancer
}
module "covers" {
  source               = "terraform-aws-modules/s3-bucket/aws//modules/notification"
  bucket               = aws_s3_bucket.covers.id
  lambda_notifications = local.notifications
}
module "wrapper" {
  source   = "./wrapper"
  triggers = { news = { source_arn = aws_sns_topic.news.arn } }
}
"#;
    let wrapper = r#"variable "triggers" {}
module "digest" {
  source           = "terraform-aws-modules/lambda/aws"
  allowed_triggers = var.triggers
}
"#;

    // Act: Analyze the two directories.
    let result = analyze_files(&[("main.tf", main), ("wrapper/main.tf", wrapper)]);

    // Assert: Each dependency has the line of the reference in the named value.
    assert_eq!(
        dependencies(&result),
        [
            "aws_instance.web -> module.db | SecurityGroup main.tf:19",
            "aws_lb.store -> module.api | Routing main.tf:20",
            "aws_s3_bucket.covers -> aws_lambda_function.resize | Trigger main.tf:21",
            "aws_sns_topic.news -> module.wrapper.module.digest | Trigger main.tf:42",
            "aws_sqs_queue.orders -> module.worker | Trigger main.tf:18",
        ]
    );
}

// Summary: Named arguments that refer to each other end the search and keep what they reach.
#[test]
fn circular_arguments_end() {
    // Arrange: Two locals that name each other, given to an external module.
    let main = r#"resource "aws_sqs_queue" "orders" {}
locals {
  first  = { next = local.second }
  second = { next = local.first, event_source_arn = aws_sqs_queue.orders.arn }
}
module "worker" {
  source               = "terraform-aws-modules/lambda/aws"
  event_source_mapping = local.first
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The queue starts the function.
    assert_eq!(
        dependencies(&result),
        ["aws_sqs_queue.orders -> module.worker | Trigger main.tf:4"]
    );
}

// Summary: An argument that reaches its source through 9,000 locals in a row is searched to the end.
#[test]
fn long_chain_of_locals_is_searched_to_the_end() {
    // Arrange: A module argument that leads to a queue through 9,000 locals.
    let links: String = (0..9000)
        .map(|index| format!("  a{index} = [local.a{}]\n", index + 1))
        .collect();
    let main = format!(
        r#"resource "aws_sqs_queue" "orders" {{}}
module "worker" {{
  source               = "terraform-aws-modules/lambda/aws"
  event_source_mapping = local.a0
}}
locals {{
{links}  a9000 = {{ event_source_arn = aws_sqs_queue.orders.arn }}
}}
"#
    );

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", &main)]);

    // Assert: The queue starts the function.
    assert_eq!(
        dependencies(&result),
        ["aws_sqs_queue.orders -> module.worker | Trigger main.tf:9007"]
    );
}

// Summary: A meaningful label names a component in a module before the name of the call does.
#[test]
fn meaningful_label_names_the_component() {
    // Arrange: A module with a queue labelled `jobs` below its first line.
    let main = r#"module "invoices" {
  source = "./worker"
}
"#;

    // Act: Analyze the two directories.
    let result = analyze_files(&[("main.tf", main), ("worker/main.tf", WORKER)]);

    // Assert: The queue keeps its label and the line of its declaration.
    let queue = &result.diagrams[0].components[1];
    assert_eq!(
        (queue.name.as_str(), &queue.location),
        (
            "jobs",
            &Location {
                path: PathBuf::from("worker/main.tf"),
                line: 2
            }
        )
    );
}

// Summary: A target group named under a key of an argument given by name belongs to the balancer.
#[test]
fn target_group_in_a_named_argument_is_found() {
    // Arrange: A load balancer module whose listeners are a local, and a service of the group.
    let main = r#"locals {
  listeners = { http = { forward = { target_group_arn = aws_lb_target_group.api.arn } } }
}
module "alb" {
  source    = "terraform-aws-modules/alb/aws"
  listeners = local.listeners
}
resource "aws_lb_target_group" "api" {}
resource "aws_ecs_service" "api" {
  load_balancer {
    target_group_arn = aws_lb_target_group.api.arn
  }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The load balancer forwards to the service.
    assert_eq!(
        dependencies(&result),
        ["module.alb -> aws_ecs_service.api | Routing main.tf:11"]
    );
}

// Summary: An argument that names elements of itself many times is searched in bounded time.
#[test]
fn self_referring_argument_ends() {
    // Arrange: A list of 1,000 references to itself and one to a queue, given to a module.
    let elements: Vec<String> = (0..1000).map(|index| format!("local.a.x{index}")).collect();
    let main = format!(
        r#"resource "aws_sqs_queue" "orders" {{}}
locals {{ a = [aws_sqs_queue.orders.arn, {}] }}
module "worker" {{
  source                = "terraform-aws-modules/lambda/aws"
  environment_variables = local.a
}}
"#,
        elements.join(", ")
    );

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", &main)]);

    // Assert: The queue is found.
    assert_eq!(
        dependencies(&result),
        ["module.worker -> aws_sqs_queue.orders | Reference main.tf:5"]
    );
}

// Summary: A second root of an environment keeps its module arguments, outputs and external modules.
#[test]
fn second_root_of_an_environment_keeps_its_modules() {
    // Arrange: A root after another one, with a local module and an external module.
    let first = r#"resource "aws_sqs_queue" "first" {}"#;
    let second = r#"resource "aws_sqs_queue" "orders" {}
module "workers" {
  source = "../../../modules/workers"
  target = aws_sqs_queue.orders.url
}
module "mail" {
  source = "terraform-aws-modules/sqs/aws"
}
resource "aws_lambda_function" "reader" {
  environment {
    variables = {
      INNER = module.workers.queue_url
      MAIL  = module.mail.queue_url
    }
  }
}
"#;
    let workers = r#"variable "target" {}
resource "aws_lambda_function" "consumer" {
  environment {
    variables = { TARGET = var.target }
  }
}
resource "aws_sqs_queue" "inner" {}
output "queue_url" { value = aws_sqs_queue.inner.url }
"#;

    // Act: Analyze both roots and the module.
    let result = super::analyze_files(&[
        ("envs/dev/a/main.tf", first),
        ("envs/dev/b/main.tf", second),
        ("modules/workers/main.tf", workers),
    ]);

    // Assert: Each module is reached from the second root.
    assert_eq!(
        super::dependencies(&result),
        [
            "envs/dev/b:aws_lambda_function.reader -> envs/dev/b:module.mail \
             | Reference envs/dev/b/main.tf:13",
            "envs/dev/b:aws_lambda_function.reader -> \
             envs/dev/b:module.workers.aws_sqs_queue.inner | Reference envs/dev/b/main.tf:12",
            "envs/dev/b:module.workers.aws_lambda_function.consumer -> \
             envs/dev/b:aws_sqs_queue.orders | Reference modules/workers/main.tf:4",
        ]
    );
}
