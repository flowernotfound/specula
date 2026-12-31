use std::path::{Path, PathBuf};

use super::{analyze_files, components, dependencies};
use crate::{Location, Problem, is_source};

fn location(path: &str, line: usize) -> Location {
    Location {
        path: PathBuf::from(path),
        line,
    }
}

fn names(files: &[(&str, &str)]) -> Vec<(String, String)> {
    analyze_files(files)
        .diagrams
        .iter()
        .flat_map(|diagram| &diagram.components)
        .map(|component| (component.id.to_string(), component.name.clone()))
        .collect()
}

const TASK: &str = r#"{"family": "api", "containerDefinitions": []}"#;

// Summary: Terraform files and files named like definitions or configurations are sources.
#[test]
fn definition_files_are_sources_by_name() {
    let cases = [
        ("main.tf", true),
        ("ecspresso.yml", true),
        ("deploy/ecspresso-stg.yaml", true),
        ("Ecs_Task-Def.JSON.json", true),
        ("ecs/task.definition.json", true),
        ("taskdef/api.json", true),
        ("task-definitions/api.yaml", true),
        ("taskdef/nested/api.json", false),
        ("ecs-service-def.json", true),
        ("servicedef/api.json", false),
        ("ecs-task-def.jsonnet", false),
        ("package.json", false),
        (".terraform/modules/x/task-def.json", false),
    ];
    for (path, expected) in cases {
        // Act: Ask about the path.
        let found = is_source(Path::new(path));

        // Assert: The answer is that of the case.
        assert_eq!(found, expected, "{path}");
    }
}

// Summary: A configuration and a task definition on its own are one component each.
#[test]
fn configurations_and_lone_task_definitions_are_components() {
    // Arrange: Two configurations of one task definition and a task definition without one.
    let configuration = "service: web\ntask_definition: ecs-task-def.json\n";
    let files = [
        ("api/ecspresso.yml", configuration),
        (
            "api/ecspresso-batch.yml",
            "task_definition: ./ecs-task-def.json\n",
        ),
        ("api/ecs-task-def.json", TASK),
        ("worker/taskdef.json", TASK),
    ];

    // Act: Analyze them.
    let found = names(&files);

    // Assert: The task definition of the configurations is not a component of its own.
    let expected = [
        ("api:ecspresso-batch.yml", "api"),
        ("api:ecspresso.yml", "web"),
        ("worker:taskdef.json", "api"),
    ]
    .map(|(id, name)| (id.to_string(), name.to_string()));
    assert_eq!(found, expected);
}

// Summary: A component is a container of Amazon ECS at the mapping that holds the containers.
#[test]
fn a_component_points_at_the_task_definition() {
    // Arrange: A configuration whose task definition is wrapped in taskDefinition.
    let task = "{\n  \"taskDefinition\":\n  {\n    \"containerDefinitions\": []\n  }\n}\n";
    let files = [
        ("api/ecspresso.yml", "task_definition: task-def.json\n"),
        ("api/task-def.json", task),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: The location is the line of the inner mapping, and the root is the directory.
    let component = &result.diagrams[0].components[0];
    assert_eq!(component.location, location("api/task-def.json", 3));
    assert_eq!(component.root, PathBuf::from("api"));
    assert_eq!(component.service, "Amazon ECS");
}

// Summary: The name is the service, the family or the directory, without templates.
#[test]
fn the_name_is_the_first_that_is_left_after_templates() {
    let cases = [
        (
            "the service",
            "api",
            "service: '{{ must_env `E` }}-web-{{ env `F` }}'\n",
            "family: batch\n",
            "web",
        ),
        (
            "the family",
            "api",
            "service: '{{ must_env `E` }}'\n",
            "family: batch_{{ env `F` }}\n",
            "batch",
        ),
        (
            "the directory",
            "api",
            "service: ~\n",
            "family: '{{ env `F` }}'\n",
            "api",
        ),
        ("the repository root", "", "", "cpu: 1\n", "Amazon ECS"),
    ];
    for (name, directory, service, family, expected) in cases {
        // Arrange: A configuration and its task definition in the directory.
        let configuration = format!("{service}task_definition: task-def.yml\n");
        let task = format!("{family}containerDefinitions: []\n");
        let configuration_path = Path::new(directory).join("ecspresso.yml");
        let task_path = Path::new(directory).join("task-def.yml");

        // Act: Analyze them.
        let found = names(&[
            (configuration_path.to_str().unwrap(), &configuration),
            (task_path.to_str().unwrap(), &task),
        ]);

        // Assert: The name is that of the case.
        assert_eq!(found[0].1, expected, "{name}");
    }
}

// Summary: Equal separators around a removed template become one, and written ones are kept.
#[test]
fn separators_around_a_template_are_joined() {
    let cases = [
        ("shop-{{ must_env `ENV` }}-app", "shop-app"),
        ("shop_{{ env `E` }}_app", "shop_app"),
        ("shop/{{ env `E` }}/app", "shop/app"),
        ("shop-{{ env `E` }}{{ env `F` }}-app", "shop-app"),
        ("shop-{{ env `E` }}-{{ env `F` }}-app", "shop-app"),
        ("shop-{{ env `E` }}_app", "shop-_app"),
        ("shop-{{ env `E` }}app", "shop-app"),
        ("shop--app-{{ env `E` }}", "shop--app"),
        ("shop--app", "shop--app"),
    ];
    for (service, expected) in cases {
        // Arrange: A configuration with this service.
        let configuration = format!("service: '{service}'\ntask_definition: task-def.json\n");

        // Act: Analyze it.
        let found = names(&[("ecspresso.yml", &configuration), ("task-def.json", TASK)]);

        // Assert: The name is that of the case.
        assert_eq!(found[0].1, expected, "{service}");
    }
}

// Summary: Actions that write nothing leave a readable definition outside quotes.
#[test]
fn actions_without_output_are_blanked() {
    let cases = [
        ("a declaration", "{{ $cpu := 256 }}"),
        ("a declaration without spaces", "{{- $cpu:=256 -}}"),
        ("an assignment", "{{ $cpu = 512 }}"),
        ("a definition", "{{ define \"a\" }}{{ end }}"),
        (
            "break and continue",
            "{{ range 1 }}{{ break }}{{ continue }}{{ end }}",
        ),
    ];
    for (name, actions) in cases {
        // Arrange: A task definition with the actions before its first key.
        let task = format!("{{\n{actions}\n\"containerDefinitions\": []}}");

        // Act: Analyze it.
        let result = analyze_files(&[("task-def.json", &task)]);

        // Assert: The component is returned without a problem.
        assert_eq!(components(&result), ["task-def.json"], "{name}");
        assert_eq!(result.problems, [], "{name}");
    }
}

// Summary: Actions that write a value stand as a value outside quotes.
#[test]
fn actions_with_output_are_values() {
    let cases = [
        ("a variable", "{{ $cpu }}"),
        ("a comparison of a variable", "{{ eq $cpu \"a=b\" }}"),
        ("a template", "{{ template \"a\" }}"),
        ("a block", "{{ block \"a\" . }}{{ end }}"),
    ];
    for (name, action) in cases {
        // Arrange: A task definition whose value is the action.
        let task = format!("{{\"cpu\": {action}, \"containerDefinitions\": []}}");

        // Act: Analyze it.
        let result = analyze_files(&[("task-def.json", &task)]);

        // Assert: The component is returned without a problem.
        assert_eq!(components(&result), ["task-def.json"], "{name}");
        assert_eq!(result.problems, [], "{name}");
    }
}

// Summary: Files that are not task definitions give neither components nor problems.
#[test]
fn other_files_with_such_names_are_left_alone() {
    // Arrange: A list for templatefile, a schema and a workflow.
    let files = [
        ("taskdef/containers.json", "  [\n  {\"cpu\": ${cpu}}\n]\n"),
        (
            "taskdef/schema.json",
            r#"{"properties": {"containerDefinitions": {}}}"#,
        ),
        (
            ".github/workflows/ecspresso.yml",
            "on: push\njobs:\n  deploy:\n    if: ${{ github.ref }}\n",
        ),
        ("empty/task-def.json", ""),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: Nothing is returned.
    assert_eq!(components(&result), [""; 0]);
    assert_eq!(result.problems, []);
}

// Summary: A syntax error and a definition that is not among the sources are reported.
#[test]
fn unreadable_definitions_are_problems() {
    // Arrange: Missing definitions of three forms and a broken task definition.
    let configuration = "task_definition: ecs-task-def.jsonnet\nexpress_definition: express.json\n";
    let templated = "task_definition: task-def-{{ must_env `E` }}.json\n";
    let files = [
        ("a/ecspresso.yml", configuration),
        ("b/ecspresso.yml", templated),
        ("c/ecspresso.yml", "task_definition: ../../task-def.json\n"),
        ("d/task-def.json", "{\n  \"containerDefinitions\": [}\n"),
        ("e/task-def.json", TASK),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: The other definition remains.
    assert_eq!(components(&result), ["e:task-def.json"]);

    // Assert: Each problem has its place.
    let [syntax, missing @ ..] = result.problems.as_slice() else {
        panic!("there is no problem");
    };
    assert!(
        matches!(syntax, Problem::Syntax { location: found, .. } if *found == location("d/task-def.json", 2)),
        "{syntax:?}"
    );
    let expected = [
        ("a/ecspresso.yml", 1, "ecs-task-def.jsonnet"),
        ("a/ecspresso.yml", 2, "express.json"),
        ("b/ecspresso.yml", 1, "task-def-{{ must_env `E` }}.json"),
        ("c/ecspresso.yml", 1, "../../task-def.json"),
    ]
    .map(|(path, line, written)| Problem::MissingDefinition {
        location: location(path, line),
        path: written.to_string(),
    });
    assert_eq!(missing, expected);
}

fn nested(levels: usize) -> String {
    format!(
        "{{\"containerDefinitions\": {}{}}}",
        "[".repeat(levels - 1),
        "]".repeat(levels - 1)
    )
}

// Summary: Nesting of up to 64 levels is read, and deeper input ends with a syntax error.
#[test]
fn deep_nesting_is_a_syntax_error() {
    let cases = [(64, 1, 0), (65, 0, 1), (100_000, 0, 1)];
    for (levels, expected_components, expected_problems) in cases {
        // Arrange: A task definition with this many levels.
        let task = nested(levels);

        // Act: Analyze it on a thread with a 2 MiB stack.
        let result = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || analyze_files(&[("task-def.json", &task)]))
            .unwrap()
            .join()
            .unwrap();

        // Assert: The case gives a component or a problem.
        assert_eq!(components(&result).len(), expected_components, "{levels}");
        assert_eq!(result.problems.len(), expected_problems, "{levels}");
    }
}

// Summary: Aliases that would expand to billions of values are not expanded.
#[test]
fn aliases_are_not_expanded() {
    // Arrange: Twelve lists, each with ten aliases of the one before.
    let mut task = "a0: &a0 [x, x, x, x, x, x, x, x, x, x]\n".to_string();
    for level in 1..12 {
        let aliases = vec![format!("*a{}", level - 1); 10].join(", ");
        task.push_str(&format!("a{level}: &a{level} [{aliases}]\n"));
    }
    task.push_str("containerDefinitions: *a11\n");

    // Act: Analyze it.
    let result = analyze_files(&[("task-def.yml", &task)]);

    // Assert: The component is returned without dependencies.
    assert_eq!(components(&result), ["task-def.yml"]);
    assert_eq!(dependencies(&result), [""; 0]);
}
