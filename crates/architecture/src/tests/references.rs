use super::{analyze_files, dependencies};

// Summary: A reference through locals, a module argument and a module output reaches the resource.
#[test]
fn reference_is_followed_through_names() {
    // Arrange: A queue passed into one module and a table returned by another.
    let main = r#"resource "aws_sqs_queue" "orders" {}
locals {
  queue_url = aws_sqs_queue.orders.url
}
module "shipping" {
  source    = "./shipping"
  queue_url = local.queue_url
}
module "stock" {
  source = "./stock"
}
resource "aws_lambda_function" "report" {
  environment {
    variables = { TABLE = module.stock.table_name }
  }
}
"#;
    let shipping = r#"variable "queue_url" {}
resource "aws_lambda_function" "this" {
  environment {
    variables = { QUEUE = var.queue_url }
  }
}
"#;
    let stock = r#"resource "aws_dynamodb_table" "this" {}
output "table_name" {
  value = aws_dynamodb_table.this.name
}
"#;

    // Act: Analyze the three directories.
    let result = analyze_files(&[
        ("main.tf", main),
        ("shipping/main.tf", shipping),
        ("stock/main.tf", stock),
    ]);

    // Assert: Each dependency has the line in the component that uses the name.
    assert_eq!(
        dependencies(&result),
        [
            "aws_lambda_function.report -> module.stock.aws_dynamodb_table.this | Reference main.tf:14",
            "module.shipping.aws_lambda_function.this -> aws_sqs_queue.orders | Reference shipping/main.tf:4",
        ]
    );
}

// Summary: A key of an object leads only to the references under that key.
#[test]
fn other_keys_of_an_object_are_not_mixed_in() {
    // Arrange: A map of queues read by key, by `lookup` and through `each`.
    let main = r#"resource "aws_sqs_queue" "orders" {}
resource "aws_sqs_queue" "returns" {}
locals {
  queues = {
    orders  = { arn = aws_sqs_queue.orders.arn }
    returns = { arn = aws_sqs_queue.returns.arn, dead = true }
  }
}
resource "aws_lambda_function" "checkout" {
  environment {
    variables = { QUEUE = local.queues.orders.arn }
  }
}
resource "aws_lambda_function" "refund" {
  environment {
    variables = { QUEUE = lookup(local.queues, "returns", null).arn }
  }
}
resource "aws_lambda_function" "audit" {
  for_each = { orders = local.queues.orders }
  environment {
    variables = { QUEUE = each.value.arn }
  }
}
resource "aws_lambda_function" "monitor" {
  environment {
    variables = { DEAD = local.queues.orders.dead }
  }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: No function depends on the queue under a key that it does not read.
    assert_eq!(
        dependencies(&result),
        [
            "aws_lambda_function.audit -> aws_sqs_queue.orders | Reference main.tf:22",
            "aws_lambda_function.checkout -> aws_sqs_queue.orders | Reference main.tf:11",
            "aws_lambda_function.refund -> aws_sqs_queue.returns | Reference main.tf:16",
        ]
    );
}

// Summary: The loop names of `for` expressions and `dynamic` blocks lead to their collections.
#[test]
fn loop_names_lead_to_the_collection() {
    // Arrange: A `for` expression over a list and a `dynamic` block over a map.
    let main = r#"resource "aws_sns_topic" "news" {}
resource "aws_s3_bucket" "covers" {}
locals {
  topics  = [aws_sns_topic.news]
  buckets = { covers = aws_s3_bucket.covers }
}
resource "aws_lambda_function" "digest" {
  environment {
    variables = { TOPICS = join(",", [for topic in local.topics : topic.arn]) }
  }
  dynamic "file_system_config" {
    for_each = local.buckets
    content {
      arn = file_system_config.value.arn
    }
  }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: Both collections are reached from the line that uses the loop name.
    assert_eq!(
        dependencies(&result),
        [
            "aws_lambda_function.digest -> aws_s3_bucket.covers | Reference main.tf:14",
            "aws_lambda_function.digest -> aws_sns_topic.news | Reference main.tf:9",
        ]
    );
}

// Summary: Locals that refer to each other end the search and keep what they reach.
#[test]
fn circular_locals_end() {
    // Arrange: Two locals that name each other, one of them also naming a queue.
    let main = r#"resource "aws_sqs_queue" "orders" {}
locals {
  first  = [local.second, local.first.deeper]
  second = [local.first, aws_sqs_queue.orders.arn]
}
resource "aws_lambda_function" "checkout" {
  layers = local.first
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: The queue is found.
    assert_eq!(
        dependencies(&result),
        ["aws_lambda_function.checkout -> aws_sqs_queue.orders | Reference main.tf:7"]
    );
}
