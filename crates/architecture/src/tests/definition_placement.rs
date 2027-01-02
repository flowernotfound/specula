use super::{analyze_files, diagram_dependencies};

type Diagrams = Vec<(Option<String>, Vec<String>, Vec<String>)>;

fn diagrams(files: &[(&str, &str)]) -> Diagrams {
    analyze_files(files)
        .diagrams
        .iter()
        .map(|diagram| {
            let ids = diagram
                .components
                .iter()
                .map(|component| component.id.to_string())
                .collect();
            (
                crate::environment_of(diagram).map(String::from),
                ids,
                diagram_dependencies(diagram),
            )
        })
        .collect()
}

fn diagram(environment: Option<&str>, ids: &[&str], dependencies: &[&str]) -> Diagrams {
    let owned = |texts: &[&str]| texts.iter().map(ToString::to_string).collect();
    vec![(
        environment.map(str::to_string),
        owned(ids),
        owned(dependencies),
    )]
}

const QUEUE: &str = r#"resource "aws_sqs_queue" "jobs" {}
output "jobs" { value = aws_sqs_queue.jobs.url }"#;

const TOPIC: &str = r#"resource "aws_sns_topic" "news" {}
output "news" { value = aws_sns_topic.news.arn }"#;

const BOTH: &str = r#"resource "aws_s3_bucket" "files" {}
resource "aws_dynamodb_table" "items" {}
output "jobs" { value = aws_s3_bucket.files.arn }
output "news" { value = aws_dynamodb_table.items.arn }"#;

const USES_JOBS: &str = r#"{"containerDefinitions": ["{{ tfstate `output.jobs` }}"]}"#;

const USES_BOTH: &str =
    r#"{"containerDefinitions": ["{{ tfstate `output.jobs` }}", "{{ tfstate `output.news` }}"]}"#;

// Summary: A definition joins the root of its environment that has most of its addresses.
#[test]
fn the_root_with_most_addresses_is_chosen() {
    // Arrange: Two roots of one environment, the later with both outputs, and an unnamed root.
    let files = [
        ("a/stg/main.tf", QUEUE),
        ("b/stg/main.tf", BOTH),
        ("shared/main.tf", BOTH),
        ("ecs/task-def-stg.json", USES_BOTH),
    ];

    // Act: Analyze them.
    let result = diagrams(&files);

    // Assert: The definition depends on the two resources of the later root.
    assert_eq!(
        result[0].2,
        [
            "ecs:task-def-stg.json -> b/stg:aws_dynamodb_table.items | Reference ecs/task-def-stg.json:1",
            "ecs:task-def-stg.json -> b/stg:aws_s3_bucket.files | Reference ecs/task-def-stg.json:1",
        ]
    );

    // Assert: The root of the definition is that of Terraform.
    let roots: Vec<String> = analyze_files(&files)
        .diagrams
        .iter()
        .flat_map(|diagram| &diagram.components)
        .filter(|component| component.id.as_str() == "ecs:task-def-stg.json")
        .map(|component| component.root.as_ref().unwrap().display().to_string())
        .collect();
    assert_eq!(roots, ["b/stg"]);
}

// Summary: A root of the environment comes before a root without one that has more addresses.
#[test]
fn a_root_of_the_environment_comes_first() {
    // Arrange: A root of stg with one output and a root without an environment with both.
    let files = [
        ("stg/main.tf", QUEUE),
        ("shared/main.tf", BOTH),
        ("ecs/task-def-stg.json", USES_BOTH),
    ];

    // Act: Analyze them.
    let result = diagrams(&files);

    // Assert: The diagram of stg depends only on its own root, and the other root has no definition.
    let mut expected = diagram(
        None,
        &[
            "shared:aws_dynamodb_table.items",
            "shared:aws_s3_bucket.files",
        ],
        &[],
    );
    expected.extend(diagram(
        Some("stg"),
        &["ecs:task-def-stg.json", "stg:aws_sqs_queue.jobs"],
        &["ecs:task-def-stg.json -> stg:aws_sqs_queue.jobs | Reference ecs/task-def-stg.json:1"],
    ));
    assert_eq!(result, expected);
}

// Summary: Among roots with as many addresses, the first in path order is chosen.
#[test]
fn equal_roots_are_taken_in_path_order() {
    // Arrange: Two roots of one environment with the same output.
    let files = [
        ("b/stg/main.tf", QUEUE),
        ("a/stg/main.tf", QUEUE),
        ("ecs/task-def-stg.json", USES_JOBS),
    ];

    // Act: Analyze them.
    let result = diagrams(&files);

    // Assert: The dependency is on the queue of the first path.
    assert_eq!(
        result[0].2,
        ["ecs:task-def-stg.json -> a/stg:aws_sqs_queue.jobs | Reference ecs/task-def-stg.json:1"]
    );
}

// Summary: Spellings of one environment are matched, and the diagram keeps that of Terraform.
#[test]
fn spellings_of_an_environment_are_the_same() {
    let cases = [
        ("stg", "staging"),
        ("stage", "stg"),
        ("prd", "production"),
        ("prod", "prd"),
        ("develop", "dev"),
        ("development", "develop"),
    ];
    for (own, terraform) in cases {
        // Arrange: A root of one spelling and two definitions of the other, one without a match.
        let root = format!("{terraform}/main.tf");
        let task = format!("{own}/task-def.json");
        let unmatched = format!("{own}/other/task-def.json");

        // Act: Analyze them.
        let result = diagrams(&[
            (&root, QUEUE),
            (&task, USES_JOBS),
            (&unmatched, r#"{"containerDefinitions": []}"#),
        ]);

        // Assert: One diagram with the word of Terraform holds everything.
        let mut ids = [
            format!("{own}/other:task-def.json"),
            format!("{own}:task-def.json"),
            format!("{terraform}:aws_sqs_queue.jobs"),
        ];
        ids.sort();
        assert_eq!(
            result,
            diagram(
                Some(terraform),
                &ids.each_ref().map(String::as_str),
                &[&format!(
                    "{own}:task-def.json -> {terraform}:aws_sqs_queue.jobs | Reference {task}:1"
                )]
            ),
            "{own} {terraform}"
        );
    }
}

// Summary: A root without an environment is added again to the diagram of each definition.
#[test]
fn a_root_without_an_environment_joins_the_definition() {
    // Arrange: A root without an environment and definitions of prod and stg.
    let files = [
        ("infra/main.tf", QUEUE),
        ("ecs/task-def-prod.json", USES_JOBS),
        ("ecs/task-def-stg.json", USES_JOBS),
    ];

    // Act: Analyze them.
    let result = diagrams(&files);

    // Assert: Each environment has the root and its own definition, and the root keeps its diagram.
    let mut expected = diagram(
        Some("prod"),
        &["ecs:task-def-prod.json", "infra:aws_sqs_queue.jobs"],
        &[
            "ecs:task-def-prod.json -> infra:aws_sqs_queue.jobs | Reference ecs/task-def-prod.json:1",
        ],
    );
    expected.extend(diagram(
        Some("stg"),
        &["ecs:task-def-stg.json", "infra:aws_sqs_queue.jobs"],
        &["ecs:task-def-stg.json -> infra:aws_sqs_queue.jobs | Reference ecs/task-def-stg.json:1"],
    ));
    expected.extend(diagram(None, &["infra:aws_sqs_queue.jobs"], &[]));
    assert_eq!(result, expected);
}

// Summary: The environment of a configuration is that of its own path.
#[test]
fn a_configuration_names_the_environment() {
    // Arrange: A configuration of stg whose task definition names no environment.
    let files = [
        ("prod/main.tf", QUEUE),
        ("stg/main.tf", QUEUE),
        ("ecs/ecspresso-stg.yml", "task_definition: task-def.json\n"),
        ("ecs/task-def.json", USES_JOBS),
    ];

    // Act: Analyze them.
    let result = diagrams(&files);

    // Assert: Only the diagram of stg has the definition.
    let mut expected = diagram(
        Some("stg"),
        &["ecs:ecspresso-stg.yml", "stg:aws_sqs_queue.jobs"],
        &["ecs:ecspresso-stg.yml -> stg:aws_sqs_queue.jobs | Reference ecs/task-def.json:1"],
    );
    expected.extend(diagram(Some("prod"), &["prod:aws_sqs_queue.jobs"], &[]));
    assert_eq!(result, expected);
}

// Summary: A definition without an environment joins each environment that has its addresses.
#[test]
fn a_definition_without_an_environment_joins_each_that_has_it() {
    // Arrange: Two environments with the output, one without it and a root without an environment.
    let files = [
        ("envs/dev/main.tf", QUEUE),
        ("envs/prod/main.tf", QUEUE),
        ("envs/qa/main.tf", TOPIC),
        ("shared/main.tf", QUEUE),
        ("ecs/task-def.json", USES_JOBS),
    ];

    // Act: Analyze them.
    let found: Vec<(Option<String>, Vec<String>)> = diagrams(&files)
        .into_iter()
        .map(|(environment, _, dependencies)| (environment, dependencies))
        .filter(|(_, dependencies)| !dependencies.is_empty())
        .collect();

    // Assert: The diagrams of dev and prod have the dependency.
    let expected = ["dev", "prod"].map(|environment| {
        (
            Some(environment.to_string()),
            vec![format!(
                "ecs:task-def.json -> envs/{environment}:aws_sqs_queue.jobs | Reference ecs/task-def.json:1"
            )],
        )
    });
    assert_eq!(found, expected);
}

// Summary: A definition without an environment falls back to a root without one.
#[test]
fn a_definition_without_an_environment_joins_an_unnamed_root() {
    // Arrange: An environment without the output and a root without an environment with it.
    let files = [
        ("envs/qa/main.tf", TOPIC),
        ("shared/main.tf", QUEUE),
        ("ecs/task-def.json", USES_JOBS),
    ];

    // Act: Analyze them.
    let result = diagrams(&files);

    // Assert: The unnamed diagram has the dependency.
    let mut expected = diagram(
        None,
        &["ecs:task-def.json", "shared:aws_sqs_queue.jobs"],
        &["ecs:task-def.json -> shared:aws_sqs_queue.jobs | Reference ecs/task-def.json:1"],
    );
    expected.extend(diagram(Some("qa"), &["envs/qa:aws_sns_topic.news"], &[]));
    assert_eq!(result, expected);
}

// Summary: A definition that no root has is a component of the diagram of its environment.
#[test]
fn a_definition_that_no_root_has_stands_alone() {
    // Arrange: Definitions with and without an environment whose output no root has.
    let files = [
        ("main.tf", TOPIC),
        ("ecs/qa/task-def.json", USES_JOBS),
        ("job/task-def.json", USES_JOBS),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);
    let found = diagrams(&files);

    // Assert: Each is in its diagram without dependencies.
    let mut expected = diagram(None, &[".:aws_sns_topic.news", "job:task-def.json"], &[]);
    expected.extend(diagram(Some("qa"), &["ecs/qa:task-def.json"], &[]));
    assert_eq!(found, expected);

    // Assert: The root of each is its own directory.
    let roots: Vec<String> = result
        .diagrams
        .iter()
        .flat_map(|diagram| &diagram.components)
        .map(|component| component.root.as_ref().unwrap().display().to_string())
        .collect();
    assert_eq!(roots, ["", "job", "ecs/qa"]);
}

// Summary: The order of the files does not change the result with definitions.
#[test]
fn the_order_of_definition_files_does_not_matter() {
    // Arrange: Roots and definitions.
    let mut files = vec![
        ("envs/dev/main.tf", QUEUE),
        ("envs/prod/main.tf", BOTH),
        ("ecs/ecspresso.yml", "task_definition: task-def.json\n"),
        ("ecs/task-def.json", USES_BOTH),
        ("job/task-def.json", USES_JOBS),
    ];

    // Act: Analyze them in one order and in the reverse.
    let forward = analyze_files(&files);
    files.reverse();
    let backward = analyze_files(&files);

    // Assert: The results are the same.
    assert_eq!(forward, backward);
}

// Summary: Without a root of the environment, its spellings share the word of the first definition.
#[test]
fn spellings_without_a_root_share_one_diagram() {
    // Arrange: A configuration of staging and a lone task definition of stg.
    let mut files = [
        ("a/stg/task-def.json", r#"{"containerDefinitions": []}"#),
        (
            "b/staging/ecspresso.yml",
            "task_definition: task-def.json\n",
        ),
        ("b/staging/task-def.json", r#"{"containerDefinitions": []}"#),
    ];
    for _ in 0..2 {
        // Act: Analyze them in one order and in the reverse.
        files.reverse();
        let result = diagrams(&files);

        // Assert: One diagram has both, named as in the configuration.
        let expected = diagram(
            Some("staging"),
            &["a/stg:task-def.json", "b/staging:ecspresso.yml"],
            &[],
        );
        assert_eq!(result, expected);
    }
}
