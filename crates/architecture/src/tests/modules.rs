use std::path::PathBuf;

use super::{analyze_files, components, dependencies};
use crate::{Kind, Location};

const WORKER: &str = r#"resource "aws_lambda_function" "this" {}
resource "aws_sqs_queue" "jobs" {}
resource "aws_lambda_event_source_mapping" "jobs" {
  event_source_arn = aws_sqs_queue.jobs.arn
  function_name    = aws_lambda_function.this.arn
}
"#;

// Summary: Each call of a module gives its own components with their own IDs and names.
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

    // Assert: A generic label takes the name of the module call.
    let first = &result.diagrams[0].components[0];
    assert_eq!(
        (
            first.name.as_str(),
            first.kind,
            first.service,
            &first.root,
            &first.location
        ),
        (
            "invoices",
            Kind::Function,
            "AWS Lambda",
            &PathBuf::from("apps/store"),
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

    // Assert: The arguments give the dependencies of every rule.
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
