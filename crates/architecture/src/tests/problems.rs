use std::path::PathBuf;

use super::{analyze_files, components, dependencies};
use crate::{Location, Problem};

fn location(path: &str, line: usize) -> Location {
    Location {
        path: PathBuf::from(path),
        line,
    }
}

// Summary: What cannot be analyzed is reported while the rest is still returned.
#[test]
fn problems_are_reported_beside_the_result() {
    // Arrange: A broken file, an external module, a missing one and two resources of an unknown type.
    let main = r#"resource "aws_sqs_queue" "orders" {}
resource "aws_unheard_of" "b" {}
module "remote" {
  source = "example.com/store/queue"
}
module "missing" {
  source = "./nowhere"
}
resource "aws_unheard_of" "a" {}
resource "random_id" "suffix" {}
"#;
    let broken = "resource \"aws_sqs_queue\" \"lost\" {}\nresource {{{\n";

    // Act: Analyze the files.
    let result = analyze_files(&[("main.tf", main), ("broken.tf", broken)]);

    // Assert: The queue remains.
    assert_eq!(components(&result), ["aws_sqs_queue.orders"]);

    // Assert: Each problem has its place.
    let [
        Problem::Syntax {
            location: syntax, ..
        },
        rest @ ..,
    ] = result.problems.as_slice()
    else {
        panic!(
            "the first problem is not a syntax error: {:?}",
            result.problems
        );
    };
    assert_eq!(syntax, &location("broken.tf", 2));
    assert_eq!(
        rest,
        [
            Problem::UnresolvedModule {
                location: location("main.tf", 3),
                source: "example.com/store/queue".to_string()
            },
            Problem::UnresolvedModule {
                location: location("main.tf", 6),
                source: "./nowhere".to_string()
            },
            Problem::UnsupportedResource {
                resource_type: "aws_unheard_of".to_string(),
                count: 2,
                location: location("main.tf", 2)
            },
        ]
    );
}

// Summary: Modules that call each other end and are still part of a diagram.
#[test]
fn circular_modules_end() {
    // Arrange: Two directories that call each other and one that calls itself.
    let first = r#"resource "aws_sqs_queue" "first" {}
module "second" {
  source = "../second"
}
"#;
    let second = r#"resource "aws_sqs_queue" "second" {}
module "first" {
  source = "../first"
}
"#;
    let own = r#"resource "aws_sqs_queue" "own" {}
module "again" {
  source = "./"
}
"#;

    // Act: Analyze the directories.
    let result = analyze_files(&[
        ("first/main.tf", first),
        ("own/main.tf", own),
        ("second/main.tf", second),
    ]);

    // Assert: Each queue is there once.
    assert_eq!(
        components(&result),
        [
            "first:aws_sqs_queue.first",
            "first:module.second.aws_sqs_queue.second",
            "own:aws_sqs_queue.own",
        ]
    );

    // Assert: The calls that close a circle are reported.
    assert_eq!(
        result.problems,
        [
            Problem::UnresolvedModule {
                location: location("own/main.tf", 2),
                source: "./".to_string()
            },
            Problem::UnresolvedModule {
                location: location("second/main.tf", 2),
                source: "../first".to_string()
            },
        ]
    );
}

// Summary: A module source outside the repository is reported and its caller is still analyzed.
#[test]
fn source_outside_the_repository_is_unresolved() {
    // Arrange: A call above the repository root, beside a directory of the same name.
    let main = r#"resource "aws_lambda_function" "checkout" {
  environment {
    variables = { QUEUE = module.shared.url }
  }
}
module "shared" {
  source = "../../shared"
}
"#;
    let shared = r#"resource "aws_sqs_queue" "a" {}"#;

    // Act: Analyze the files.
    let result = analyze_files(&[("app/main.tf", main), ("shared/main.tf", shared)]);

    // Assert: Both directories are analyzed, no dependency joins them and the call is reported.
    assert_eq!(
        components(&result),
        ["app:aws_lambda_function.checkout", "shared:aws_sqs_queue.a"]
    );
    assert_eq!(dependencies(&result), Vec::<String>::new());
    assert_eq!(
        result.problems,
        [Problem::UnresolvedModule {
            location: location("app/main.tf", 6),
            source: "../../shared".to_string()
        }]
    );
}

// Summary: A chain of module calls is expanded to a depth of 16 and the rest is reported.
#[test]
fn expansion_stops_at_the_depth_limit() {
    // Arrange: A chain of 20 directories, each calling the next.
    let files: Vec<(String, String)> = (0..20)
        .map(|index| {
            let next = format!(
                "module \"next\" {{\n  source = \"../d{:02}\"\n}}\n",
                index + 1
            );
            let text = format!("resource \"aws_sqs_queue\" \"q\" {{}}\n{next}");
            (format!("d{index:02}/main.tf"), text)
        })
        .collect();
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();

    // Act: Analyze the chain.
    let result = analyze_files(&files);

    // Assert: The root and 16 levels below it are expanded, and d17 starts a tree of its own.
    assert_eq!(components(&result).len(), 20);
    assert!(components(&result).contains(&"d17:aws_sqs_queue.q".to_string()));
    assert_eq!(
        result.problems[0],
        Problem::UnresolvedModule {
            location: location("d16/main.tf", 2),
            source: "../d17".to_string()
        }
    );
}

// Summary: Module calls beyond 2,000 expansions are reported.
#[test]
fn expansion_stops_at_the_count_limit() {
    // Arrange: A root that calls an empty module 2,001 times.
    let main: String = (0..2001)
        .map(|index| format!("module \"m{index:04}\" {{ source = \"./child\" }}\n"))
        .collect();

    // Act: Analyze the two directories.
    let result = analyze_files(&[("main.tf", &main), ("child/main.tf", "")]);

    // Assert: Only the last call is unresolved.
    assert_eq!(
        result.problems,
        [Problem::UnresolvedModule {
            location: location("main.tf", 2001),
            source: "./child".to_string()
        }]
    );
}
