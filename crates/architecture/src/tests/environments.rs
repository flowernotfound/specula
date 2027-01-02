use std::path::Path;

use super::analyze_files;
use crate::is_source;

fn diagrams(files: &[(&str, &str)]) -> Vec<(Option<String>, Vec<String>)> {
    analyze_files(files)
        .diagrams
        .into_iter()
        .map(|diagram| {
            let ids = diagram
                .components
                .iter()
                .map(|component| component.id.to_string())
                .collect();
            (crate::environment_of(&diagram).map(String::from), ids)
        })
        .collect()
}

const QUEUE: &str = r#"resource "aws_sqs_queue" "orders" {}"#;

// Summary: The first path part that names an environment gives the environment of a root.
#[test]
fn environment_comes_from_the_path() {
    let cases = [
        ("a word", "infra/prod", Some("prod")),
        ("a word among others", "store-STG.tokyo", Some("stg")),
        ("a child of envs", "envs/tokyo", Some("tokyo")),
        (
            "a child of environments",
            "environments/osaka/app",
            Some("osaka"),
        ),
        ("a word inside env", "env/dev-a", Some("dev")),
        ("no word", "infra/products", None),
        ("the repository root", "", None),
        ("two environment words", "prod/dev", Some("prod")),
    ];
    for (name, directory, expected) in cases {
        // Arrange: One file in the directory.
        let path = Path::new(directory).join("main.tf");

        // Act: Analyze it.
        let result = analyze_files(&[(path.to_str().unwrap(), QUEUE)]);

        // Assert: The diagram has the environment of the case.
        assert_eq!(
            crate::environment_of(&result.diagrams[0]),
            expected,
            "{name}"
        );
    }
}

// Summary: Roots of one environment share a diagram, and no root is left out.
#[test]
fn every_component_is_in_one_diagram() {
    // Arrange: Two roots of one environment, one of another and one without a name.
    let files = [
        ("envs/prod/app/main.tf", QUEUE),
        ("envs/dev/main.tf", QUEUE),
        ("envs/prod/data/main.tf", QUEUE),
        ("shared/main.tf", QUEUE),
    ];

    // Act: Analyze them.
    let result = diagrams(&files);

    // Assert: The largest diagram is first, and the others follow by name with the unnamed one first.
    assert_eq!(
        result,
        [
            (
                Some("prod".to_string()),
                vec![
                    "envs/prod/app:aws_sqs_queue.orders".to_string(),
                    "envs/prod/data:aws_sqs_queue.orders".to_string(),
                ]
            ),
            (None, vec!["shared:aws_sqs_queue.orders".to_string()]),
            (
                Some("dev".to_string()),
                vec!["envs/dev:aws_sqs_queue.orders".to_string()]
            ),
        ]
    );
}

// Summary: A root with neither components nor problems has no diagram.
#[test]
fn empty_root_has_no_diagram() {
    // Arrange: A root that only declares a role, and one whose resource type is unknown.
    let files = [
        ("envs/dev/main.tf", r#"resource "aws_iam_role" "a" {}"#),
        ("envs/qa/main.tf", r#"resource "aws_unheard_of" "a" {}"#),
    ];

    // Act: Analyze them.
    let result = diagrams(&files);

    // Assert: Only the root with a problem has a diagram.
    assert_eq!(result, [(Some("qa".to_string()), vec![])]);
}

// Summary: Only Terraform files outside the download directory are sources.
#[test]
fn source_files_are_terraform_files() {
    let cases = [
        ("infra/main.tf", true),
        ("infra/terraform.tfvars", false),
        ("infra/main.tf.json", false),
        ("infra/.terraform/modules/a/main.tf", false),
    ];
    for (path, expected) in cases {
        // Act & Assert: The path is a source as the case says.
        assert_eq!(is_source(Path::new(path)), expected, "{path}");
    }
}

// Summary: A root whose only content is a problem still has a diagram.
#[test]
fn root_with_only_a_problem_has_a_diagram() {
    // Arrange: A root with a syntax error and a root that calls an unknown module.
    let files = [
        ("envs/dev/main.tf", "resource {{{"),
        (
            "envs/qa/main.tf",
            r#"module "a" { source = "example.com/a" }"#,
        ),
    ];

    // Act: Analyze them.
    let result = diagrams(&files);

    // Assert: Both environments have an empty diagram.
    assert_eq!(
        result,
        [
            (Some("dev".to_string()), vec![]),
            (Some("qa".to_string()), vec![])
        ]
    );
}
