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
    // Arrange: A `for` expression and two `dynamic` blocks, one of them with a renamed iterator.
    let main = r#"resource "aws_sns_topic" "news" {}
resource "aws_s3_bucket" "covers" {}
resource "aws_sqs_queue" "orders" {}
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
  dynamic "dead_letter_config" {
    for_each = [aws_sqs_queue.orders]
    iterator = queue
    content {
      target_arn = queue.value.arn
    }
  }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: Each collection is reached from the line that uses the loop name.
    assert_eq!(
        dependencies(&result),
        [
            "aws_lambda_function.digest -> aws_s3_bucket.covers | Reference main.tf:15",
            "aws_lambda_function.digest -> aws_sns_topic.news | Reference main.tf:10",
            "aws_lambda_function.digest -> aws_sqs_queue.orders | Reference main.tf:22",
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

// Summary: A key of `for_each` leads to the references in keys, not to those in values.
#[test]
fn keys_of_a_collection_do_not_lead_to_its_values() {
    // Arrange: Functions that read the key of a map, of a set and of a map with a computed key.
    let main = r#"resource "aws_sqs_queue" "orders" {}
resource "aws_sqs_queue" "returns" {}
resource "aws_sqs_queue" "refunds" {}
resource "aws_s3_bucket" "covers" {}
locals {
  functions = {
    api = { queue = aws_sqs_queue.orders.url }
  }
}
resource "aws_lambda_function" "map" {
  for_each = local.functions
  handler  = "${each.key}.handler"
  environment {
    variables = { KEYS = join(",", [for key, value in local.functions : key]) }
  }
  dynamic "file_system_config" {
    for_each = local.functions
    content {
      arn = file_system_config.key
    }
  }
}
resource "aws_lambda_function" "set" {
  for_each = toset([aws_sqs_queue.returns.arn])
  handler  = each.key
}
resource "aws_lambda_function" "computed" {
  for_each = { "${aws_s3_bucket.covers.id}" = aws_sqs_queue.refunds.arn }
  handler  = each.key
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: Only the set element and the computed key are dependencies.
    assert_eq!(
        dependencies(&result),
        [
            "aws_lambda_function.computed -> aws_s3_bucket.covers | Reference main.tf:29",
            "aws_lambda_function.set -> aws_sqs_queue.returns | Reference main.tf:25",
        ]
    );
}

// Summary: A list that names elements of itself many times is followed in bounded time.
#[test]
fn self_referring_elements_end() {
    // Arrange: A list of 10,000 references to itself and one to a queue.
    let elements: Vec<String> = (0..10_000)
        .map(|index| format!("local.a.x{index}"))
        .collect();
    let main = format!(
        r#"resource "aws_sqs_queue" "orders" {{}}
locals {{ a = [aws_sqs_queue.orders.arn, {}] }}
resource "aws_lambda_function" "checkout" {{
  layers = local.a
}}
"#,
        elements.join(", ")
    );

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", &main)]);

    // Assert: The queue is found.
    assert_eq!(
        dependencies(&result),
        ["aws_lambda_function.checkout -> aws_sqs_queue.orders | Reference main.tf:4"]
    );
}

// Summary: A module output leads to the references of that output alone.
#[test]
fn only_the_named_output_is_followed() {
    // Arrange: A module with two outputs, of which a function reads one.
    let main = r#"module "stock" {
  source = "./stock"
}
resource "aws_lambda_function" "report" {
  environment {
    variables = { TABLE = module.stock.books }
  }
}
"#;
    let stock = r#"resource "aws_dynamodb_table" "books" {}
resource "aws_dynamodb_table" "covers" {}
output "books" {
  value = aws_dynamodb_table.books.name
}
output "covers" {
  value = aws_dynamodb_table.covers.name
}
"#;

    // Act: Analyze the two directories.
    let result = analyze_files(&[("main.tf", main), ("stock/main.tf", stock)]);

    // Assert: The other table is no dependency.
    assert_eq!(
        dependencies(&result),
        [
            "aws_lambda_function.report -> module.stock.aws_dynamodb_table.books | Reference main.tf:6"
        ]
    );
}

// Summary: An attribute of `each.value` leads only to the references under that attribute.
#[test]
fn attribute_of_an_element_is_not_mixed_with_others() {
    // Arrange: A function for a map whose element names two queues.
    let main = r#"resource "aws_sqs_queue" "orders" {}
resource "aws_sqs_queue" "returns" {}
resource "aws_lambda_function" "shipping" {
  for_each = { api = { a = aws_sqs_queue.orders.url, b = aws_sqs_queue.returns.url } }
  handler  = each.value.a
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("main.tf", main)]);

    // Assert: Only the queue of the attribute is a dependency.
    assert_eq!(
        dependencies(&result),
        ["aws_lambda_function.shipping -> aws_sqs_queue.orders | Reference main.tf:5"]
    );
}

// Summary: Locals of the same name in two files give the same result in either order.
#[test]
fn duplicate_locals_do_not_depend_on_the_file_order() {
    // Arrange: Two files that declare one local with different queues.
    let main = r#"resource "aws_sqs_queue" "orders" {}
resource "aws_sqs_queue" "returns" {}
resource "aws_lambda_function" "shipping" {
  handler = local.queue
}
"#;
    let mut files = [
        ("main.tf", main),
        ("a.tf", "locals { queue = aws_sqs_queue.orders.url }"),
        ("b.tf", "locals { queue = aws_sqs_queue.returns.url }"),
    ];

    // Act: Analyze the files in both orders.
    let forward = analyze_files(&files);
    files.reverse();
    let backward = analyze_files(&files);

    // Assert: Both use the local of the last path.
    assert_eq!(
        (dependencies(&forward), dependencies(&backward)),
        (
            vec![
                "aws_lambda_function.shipping -> aws_sqs_queue.returns | Reference main.tf:4"
                    .to_string()
            ],
            vec![
                "aws_lambda_function.shipping -> aws_sqs_queue.returns | Reference main.tf:4"
                    .to_string()
            ]
        )
    );
}

// Summary: A key of a map made by `merge`, `tomap` or `for` leads to the references in its keys.
#[test]
fn keys_of_a_made_map_lead_to_their_references() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            "merge",
            r#"resource "aws_s3_bucket" "covers" {}
resource "aws_s3_bucket" "scans" {}
resource "aws_lambda_function" "resize" {
  for_each = merge({ "${aws_s3_bucket.covers.id}" = 1 }, { "${aws_s3_bucket.scans.id}" = 2 })
  handler  = each.key
}"#,
            &[
                "aws_lambda_function.resize -> aws_s3_bucket.covers | Reference main.tf:5",
                "aws_lambda_function.resize -> aws_s3_bucket.scans | Reference main.tf:5",
            ],
        ),
        (
            "tomap",
            r#"resource "aws_s3_bucket" "covers" {}
resource "aws_lambda_function" "resize" {
  for_each = tomap({ "${aws_s3_bucket.covers.id}" = 1 })
  handler  = each.key
}"#,
            &["aws_lambda_function.resize -> aws_s3_bucket.covers | Reference main.tf:4"],
        ),
        (
            "a for expression",
            r#"resource "aws_s3_bucket" "covers" {}
resource "aws_lambda_function" "resize" {
  for_each = { for size in ["small"] : aws_s3_bucket.covers.id => size }
  handler  = each.key
}"#,
            &["aws_lambda_function.resize -> aws_s3_bucket.covers | Reference main.tf:4"],
        ),
    ];
    for &(name, main, expected) in cases {
        // Arrange: The file of the case.
        let files = [("main.tf", main)];

        // Act: Analyze it.
        let result = analyze_files(&files);

        // Assert: The resources in the keys are dependencies.
        assert_eq!(dependencies(&result), expected, "{name}");
    }
}

// Summary: A key of a collection whose keys cannot be told leads nowhere.
#[test]
fn unknown_keys_lead_nowhere() {
    let stock = r#"resource "aws_dynamodb_table" "books" {}
output "table_name" {
  value = aws_dynamodb_table.books.name
}
"#;
    let cases: &[(&str, &str)] = &[
        (
            "the result of another function",
            r#"resource "aws_sqs_queue" "orders" {}
resource "aws_lambda_function" "shipping" {
  for_each = setunion([aws_sqs_queue.orders.arn], [])
  handler  = each.key
}"#,
        ),
        (
            "the index of a list",
            r#"resource "aws_sqs_queue" "orders" {}
resource "aws_lambda_function" "shipping" {
  handler = join(",", [for index, queue in [aws_sqs_queue.orders.arn] : index])
}"#,
        ),
        (
            "a resource",
            r#"resource "aws_sqs_queue" "orders" {}
resource "aws_lambda_function" "shipping" {
  for_each = aws_sqs_queue.orders
  handler  = each.key
}"#,
        ),
        (
            "an output of an external module",
            r#"module "books" {
  source = "terraform-aws-modules/dynamodb-table/aws"
}
resource "aws_lambda_function" "shipping" {
  for_each = module.books.dynamodb_table_replicas
  handler  = each.key
}"#,
        ),
        (
            "a whole local module",
            r#"module "stock" {
  source = "./stock"
}
resource "aws_lambda_function" "shipping" {
  for_each = module.stock
  handler  = each.key
}"#,
        ),
        (
            "a policy document",
            r#"resource "aws_sqs_queue" "orders" {}
data "aws_iam_policy_document" "shipping" {
  statement {
    resources = [aws_sqs_queue.orders.arn]
  }
}
resource "aws_lambda_function" "shipping" {
  for_each = data.aws_iam_policy_document.shipping
  handler  = each.key
}"#,
        ),
    ];
    for &(name, main) in cases {
        // Arrange: The file of the case and a module with a table.
        let files = [("main.tf", main), ("stock/main.tf", stock)];

        // Act: Analyze them.
        let result = analyze_files(&files);

        // Assert: Reading the key makes no dependency.
        assert_eq!(dependencies(&result), Vec::<String>::new(), "{name}");
    }
}
