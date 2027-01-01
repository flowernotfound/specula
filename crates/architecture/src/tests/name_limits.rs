//! Inputs on which evaluating names stops at a limit.

use super::{analyze_files, dependencies};

/// A queue named `name`, and a function whose environment holds the ARN written as `arn`, after
/// the blocks of `declarations`.
fn reached(declarations: &str, name: &str, arn: &str) -> Vec<String> {
    let main = format!(
        r#"{declarations}
resource "aws_sqs_queue" "orders" {{
  name = "{name}"
}}
resource "aws_lambda_function" "checkout" {{
  environment {{
    variables = {{ QUEUE = {arn} }}
  }}
}}
"#
    );
    dependencies(&analyze_files(&[("envs/dev/main.tf", &main)]))
}

/// `locals` named `l0` to `l<count>`, each written by `next` from the one before it.
fn chain(count: usize, first: &str, next: impl Fn(usize) -> String) -> String {
    let mut locals = format!("locals {{\n  l0 = {first}\n");
    for index in 1..=count {
        locals.push_str(&format!("  l{index} = {}\n", next(index - 1)));
    }
    locals.push_str("}\n");
    locals
}

// Summary: A value that is nested too deeply is unknown.
#[test]
fn deep_chain_of_locals_stops() {
    let cases = [(10, 1), (60, 0), (10_000, 0)];
    for (count, expected) in cases {
        // Arrange: A chain of locals that starts at the name of the queue.
        let locals = chain(count, r#""shop-orders""#, |before| {
            format!("\"${{local.l{before}}}\"")
        });
        let arn = format!("\"arn:aws:sqs:r:1:${{local.l{count}}}\"");

        // Act: Analyze a function whose ARN holds the last one.
        let result = reached(&locals, "shop-orders", &arn);

        // Assert: Only a short chain is evaluated to the name.
        assert_eq!(result.len(), expected, "{count}");
    }
}

// Summary: Locals and variables that refer to themselves end the evaluation.
#[test]
fn cycles_end() {
    // Arrange: Two locals in a cycle, and an ARN that holds one of them.
    let locals = r#"locals {
  a = "x${local.b}"
  b = "y${local.a}"
}"#;

    // Act: Analyze the function.
    let result = reached(locals, "shop-orders", r#""arn:aws:sqs:r:1:${local.a}""#);

    // Assert: The ARN matches nothing.
    assert_eq!(result, [""; 0]);
}

// Summary: A string with more candidates or characters than the limits is unknown.
#[test]
fn large_strings_are_unknown() {
    let either = r#"variable "flag" {}
locals {
  one = var.flag ? "a" : "b"
}"#;
    let doubling = chain(40, r#""x""#, |before| {
        format!("\"${{local.l{before}}}${{local.l{before}}}\"")
    });
    let long = "x".repeat(401);
    let cases = [
        (
            "64 candidates",
            either.to_string(),
            "arn:aws:sqs:r:1:q-aaaaaa",
            format!("q-{}", "${local.one}".repeat(6)),
            1,
        ),
        (
            "128 candidates",
            either.to_string(),
            "arn:aws:sqs:r:1:q-aaaaaaa",
            format!("q-{}", "${local.one}".repeat(7)),
            0,
        ),
        (
            "a doubling string",
            doubling,
            "arn:aws:sqs:r:1:q-x",
            "q-${local.l40}".to_string(),
            0,
        ),
        (
            "a name of 401 characters",
            String::new(),
            "arn:aws:sqs:r:1:x*",
            long,
            0,
        ),
    ];
    for (case, declarations, arn, name, expected) in cases {
        // Act: Analyze a queue of the name and a function that holds the ARN.
        let result = reached(&declarations, &name, &format!("\"{arn}\""));

        // Assert: The case says whether the queue is reached.
        assert_eq!(result.len(), expected, "{case}");
    }
}

// Summary: A `for` expression over more elements than the limit is unknown.
#[test]
fn large_loops_are_unknown() {
    let cases = [(256, 1), (257, 0)];
    for (count, expected) in cases {
        // Arrange: An ARN that takes the name of the queue from a loop over `count` elements.
        let elements = vec!["\"shop-orders\""; count].join(", ");
        let arn = format!("\"arn:aws:sqs:r:1:${{[for element in [{elements}] : element][0]}}\"");

        // Act: Analyze a function that holds the ARN.
        let result = reached("", "shop-orders", &arn);

        // Assert: Only the loop within the limit is evaluated.
        assert_eq!(result.len(), expected, "{count}");
    }
}

// Summary: Values that double in size at each step end the evaluation.
#[test]
fn doubling_values_end() {
    // Arrange: Forty lists and forty objects that each hold the one before twice.
    let lists = chain(40, r#"["x"]"#, |before| {
        format!("[local.l{before}, local.l{before}]")
    });
    let objects = chain(40, r#"{ a = "x" }"#, |before| {
        format!("merge({{ a = local.l{before} }}, {{ b = local.l{before} }})")
    });
    for locals in [lists, objects] {
        // Act: Analyze a function whose ARN holds the last one.
        let result = reached(&locals, "shop-orders", r#""arn:aws:sqs:r:1:${local.l40}""#);

        // Assert: The ARN matches nothing.
        assert_eq!(result, [""; 0]);
    }
}

// Summary: Once the work of an analysis is used up, later names are not evaluated.
#[test]
fn analysis_stops_evaluating_when_the_work_is_used_up() {
    // Arrange: A first function with three nested loops, and a second one with a written ARN.
    let names: Vec<String> = (0..200).map(|index| format!("\"n{index}\"")).collect();
    let main = format!(
        r#"locals {{
  n = [{}]
}}
resource "aws_lambda_function" "first" {{
  environment {{
    variables = {{
      A = "arn:aws:sqs:r:1:${{jsonencode([for a in local.n : [for b in local.n : [for c in local.n : "x"]]])}}"
    }}
  }}
}}
resource "aws_lambda_function" "second" {{
  environment {{
    variables = {{ QUEUE = "arn:aws:sqs:r:1:shop-orders" }}
  }}
}}
resource "aws_sqs_queue" "orders" {{
  name = "shop-orders"
}}
"#,
        names.join(", ")
    );

    // Act: Analyze the file.
    let result = analyze_files(&[("envs/dev/main.tf", &main)]);

    // Assert: The written ARN is no longer matched.
    assert_eq!(dependencies(&result), [""; 0]);
}
