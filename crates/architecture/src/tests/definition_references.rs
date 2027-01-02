use super::{analyze_files, components, dependencies};
use crate::document;
use crate::template::Templated;

const TERRAFORM: &str = r#"resource "aws_sqs_queue" "jobs" {}
resource "aws_dynamodb_table" "orders" {}
resource "aws_efs_file_system" "files" {}
resource "aws_iam_role" "task" {}
resource "aws_iam_role_policy" "task" {
  role = aws_iam_role.task.id
  policy = jsonencode({
    Statement = [{ Action = ["dynamodb:PutItem"], Resource = aws_dynamodb_table.orders.arn }]
  })
}
resource "aws_lb" "web" {}
resource "aws_lb_target_group" "api" {}
resource "aws_lb_listener" "web" {
  load_balancer_arn = aws_lb.web.arn
  default_action {
    target_group_arn = aws_lb_target_group.api.arn
  }
}
resource "aws_security_group" "app" {}
resource "aws_security_group" "db" {
  ingress {
    security_groups = [aws_security_group.app.id]
  }
}
resource "aws_db_instance" "main" {
  vpc_security_group_ids = [aws_security_group.db.id]
}
output "queue_url" { value = aws_sqs_queue.jobs.url }
output "role_arn" { value = aws_iam_role.task.arn }
output "files_id" { value = aws_efs_file_system.files.id }
output "target_group_arn" { value = aws_lb_target_group.api.arn }
output "app_sg_id" { value = aws_security_group.app.id }
"#;

fn found(task: &str, service: &str) -> Vec<String> {
    let configuration = "task_definition: task-def.json\nservice_definition: service-def.json\n";
    let result = analyze_files(&[
        ("main.tf", TERRAFORM),
        ("ecs/ecspresso.yml", configuration),
        ("ecs/task-def.json", task),
        ("ecs/service-def.json", service),
    ]);
    dependencies(&result)
        .into_iter()
        .filter(|dependency| dependency.contains("ecs:ecspresso.yml"))
        .collect()
}

// Summary: The values of a task definition give the dependencies that they give in Terraform.
#[test]
fn task_definition_values_give_dependencies() {
    let cases = [
        (
            "a reference of a container",
            r#"{"containerDefinitions": [{"environment": [
  {"name": "QUEUE", "value": "{{ tfstate `output.queue_url` }}"}]}]}"#,
            "ecs:ecspresso.yml -> aws_sqs_queue.jobs | Reference ecs/task-def.json:2",
        ),
        (
            "the policy of the task role",
            r#"{"taskRoleArn": "{{ tfstate `output.role_arn` }}", "containerDefinitions": []}"#,
            "ecs:ecspresso.yml -> aws_dynamodb_table.orders | IamPolicy main.tf:8",
        ),
        (
            "a volume",
            r#"{"containerDefinitions": [], "volumes": [{"efsVolumeConfiguration":
  {"fileSystemId": "{{ tfstate `output.files_id` }}"}}]}"#,
            "ecs:ecspresso.yml -> aws_efs_file_system.files | Reference ecs/task-def.json:2",
        ),
    ];
    for (name, task, expected) in cases {
        // Act: Analyze the task definition.
        let found = found(task, "{}");

        // Assert: There is the one dependency of the case.
        assert_eq!(found, [expected], "{name}");
    }
}

// Summary: Load balancers and security groups of a service definition give routing and ingress.
#[test]
fn service_definition_values_give_dependencies() {
    let cases = [
        (
            "a load balancer",
            r#"{"loadBalancers": [{"containerName": "app",
  "targetGroupArn": "{{ tfstate `output.target_group_arn` }}"}]}"#,
            "aws_lb.web -> ecs:ecspresso.yml | Routing ecs/service-def.json:2",
        ),
        (
            "a security group",
            r#"{"networkConfiguration": {"awsvpcConfiguration": {"securityGroups": [
  "{{ tfstate `output.app_sg_id` }}"]}}}"#,
            "ecs:ecspresso.yml -> aws_db_instance.main | SecurityGroup main.tf:22",
        ),
    ];
    for (name, service, expected) in cases {
        // Act: Analyze the service definition.
        let found = found(r#"{"containerDefinitions": []}"#, service);

        // Assert: There is the one dependency of the case.
        assert_eq!(found, [expected], "{name}");
    }
}

// Summary: The log configuration of a container gives no dependency.
#[test]
fn the_log_configuration_is_not_looked_at() {
    // Arrange: A queue that only the log configuration names.
    let task = r#"{"containerDefinitions": [{"logConfiguration":
  {"options": {"awslogs-group": "{{ tfstate `output.queue_url` }}"}}}]}"#;

    // Act: Analyze the task definition.
    let found = found(task, "{}");

    // Assert: There is no dependency.
    assert_eq!(found, [""; 0]);
}

// Summary: The evidence is at the line of the address, also after a template of several lines.
#[test]
fn evidence_is_at_the_line_of_the_address() {
    // Arrange: A template over three lines before three references in two values.
    let task = r#"{
  "cpu": "{{ env
    `CPU`
  }}",
  "containerDefinitions": [
    {
      "command": ["{{ tfstate `output.queue_url` }}",
        "a:{{ tfstate
          `output.files_id` }}:{{ tfstate `output.queue_url` }}"]
    }
  ]
}"#;

    // Act: Analyze the task definition.
    let found = found(task, "{}");

    // Assert: Each line is that of the address in the file.
    assert_eq!(
        found,
        [
            "ecs:ecspresso.yml -> aws_efs_file_system.files | Reference ecs/task-def.json:9",
            "ecs:ecspresso.yml -> aws_sqs_queue.jobs | Reference ecs/task-def.json:7, Reference ecs/task-def.json:9",
        ]
    );
}

const MODULES: &str = r#"module "api" {
  source = "./api"
  count  = 1
}
module "keyed" {
  source   = "./api"
  for_each = toset(["a"])
}
module "remote" {
  source = "terraform-aws-modules/sqs/aws"
}
resource "aws_sqs_queue" "jobs" {}
data "aws_sqs_queue" "jobs" {}
locals {
  queues = { orders = aws_sqs_queue.jobs.arn }
}
output "queues" { value = local.queues }
output "nested" { value = module.api.bucket }
"#;

const API: &str = r#"resource "aws_s3_bucket" "files" {}
output "bucket" { value = aws_s3_bucket.files.arn }
"#;

// Summary: Each form of address is followed to what it names.
#[test]
fn addresses_are_followed() {
    let cases = [
        ("a resource", "aws_sqs_queue.jobs.arn", "aws_sqs_queue.jobs"),
        (
            "a key of an output",
            "output.queues['orders']",
            "aws_sqs_queue.jobs",
        ),
        (
            "an output of an output",
            "output.nested",
            "module.api.aws_s3_bucket.files",
        ),
        (
            "a resource in a module",
            "module.api.aws_s3_bucket.files.arn",
            "module.api.aws_s3_bucket.files",
        ),
        (
            "a numbered module",
            "module.api[0].aws_s3_bucket.files.arn",
            "module.api.aws_s3_bucket.files",
        ),
        (
            "a keyed module",
            r#"module.keyed[\"a\"].aws_s3_bucket.files.arn"#,
            "module.keyed.aws_s3_bucket.files",
        ),
        (
            "an external module",
            "module.remote.aws_sqs_queue.this[0].arn",
            "module.remote",
        ),
        (
            "a data source with the name of a resource",
            "data.aws_sqs_queue.jobs.arn",
            "",
        ),
        ("an unknown output", "output.nothing", ""),
    ];
    for (name, address, target) in cases {
        // Arrange: A task definition with the address.
        let task = format!(
            r#"{{"containerDefinitions": [{{"image": "{{{{ tfstate "{address}" }}}}"}}]}}"#
        );

        // Act: Analyze it.
        let result = analyze_files(&[
            ("main.tf", MODULES),
            ("api/main.tf", API),
            ("task-def.json", &task),
        ]);
        let found: Vec<String> = dependencies(&result)
            .into_iter()
            .filter(|dependency| dependency.starts_with("task-def.json"))
            .collect();

        // Assert: The dependency is on the target of the case, if it has one.
        let expected: Vec<String> = (!target.is_empty())
            .then(|| format!("task-def.json -> {target} | Reference task-def.json:1"))
            .into_iter()
            .collect();
        assert_eq!(found, expected, "{name}");
    }
}

// Summary: Templates are read in and outside quotes and in each way of calling tfstate.
#[test]
fn forms_of_templates_are_read() {
    let cases = [
        (
            "outside quotes",
            "task-def.json",
            "{\"cpu\": {{ env `CPU` }},\n\"containerDefinitions\": [{{ tfstate `output.queue_url` }}]}",
        ),
        (
            "nested in a call",
            "task-def.json",
            "{\"containerDefinitions\": [\n\"{{ or (env `Q`) (tfstate `output.queue_url`) }}\"]}",
        ),
        (
            "a function prefix",
            "task-def.json",
            "{\"containerDefinitions\": [\n\"{{- first_tfstate `output.queue_url` -}}\"]}",
        ),
        (
            "a format with an index",
            "task-def.json",
            "{\"containerDefinitions\": [\n\"{{ tfstatef `output.queues['%s']` `orders` }}\"]}",
        ),
        (
            "control actions",
            "task-def.json",
            "{{/* a comment with }} and ' */}}\n{\"containerDefinitions\": [{{ if eq 1 1 }}\"{{ tfstate \"output.queue_url\" }}\"{{ end }}]}",
        ),
        (
            "tabs, CRLF, a byte order mark and JSON escapes",
            "task-def.json",
            "\u{feff}{\r\n\t\"containerDefinitions\": [{\"a\\/\\ud83d\\ude00\":\t\"{{ tfstate `output.queue_url` }}\"}]}",
        ),
        (
            "a block of YAML",
            "task-def.yml",
            "containerDefinitions:\n  - image: {{ tfstate `output.queue_url` }}\n",
        ),
    ];
    for (name, path, task) in cases {
        // Act: Analyze the task definition.
        let result = analyze_files(&[
            (
                "main.tf",
                r#"resource "aws_sqs_queue" "jobs" {}
output "queue_url" { value = aws_sqs_queue.jobs.url }
output "queues" { value = { orders = aws_sqs_queue.jobs.url } }"#,
            ),
            (path, task),
        ]);

        // Assert: The queue is found at line 2 (1-based).
        assert_eq!(
            dependencies(&result),
            [format!("{path} -> aws_sqs_queue.jobs | Reference {path}:2")],
            "{name}"
        );
        assert_eq!(result.problems, [], "{name}");
    }
}

// Summary: An index of an address selects one element of a map.
#[test]
fn an_index_selects_one_element() {
    const MAPS: &str = r#"resource "aws_sqs_queue" "jobs" {}
resource "aws_s3_bucket" "files" {}
output "queues" { value = { orders = aws_sqs_queue.jobs.url, files = aws_s3_bucket.files.arn } }
output "details" { value = { orders = { url = aws_sqs_queue.jobs.url, arn = aws_s3_bucket.files.arn } } }"#;
    let cases = [
        (
            "a key of tfstate",
            "{{ tfstate `output.queues['orders']` }}",
        ),
        (
            "a key of tfstatef",
            "{{ tfstatef `output.queues['orders']` }}",
        ),
        (
            "a formatted key before an attribute",
            "{{ tfstatef `output.details['%s'].url` `orders` }}",
        ),
    ];
    for (name, action) in cases {
        // Arrange: A task definition with the action.
        let task = format!(r#"{{"containerDefinitions": ["{action}"]}}"#);

        // Act: Analyze it.
        let result = analyze_files(&[("main.tf", MAPS), ("task-def.json", &task)]);

        // Assert: Only the queue is found.
        assert_eq!(
            dependencies(&result),
            ["task-def.json -> aws_sqs_queue.jobs | Reference task-def.json:1"],
            "{name}"
        );
    }
}

// Summary: A format verb outside an index and a call in a comment give no dependency.
#[test]
fn unreadable_and_commented_calls_give_nothing() {
    let cases = [
        (
            "a formatted output name",
            "{{ tfstatef `output.%s` `queue_url` }}",
        ),
        (
            "a formatted attribute",
            "{{ tfstatef `aws_sqs_queue.jobs.%s` `arn` }}",
        ),
        (
            "a call in a comment",
            "x{{/* tfstate \"output.queue_url\" */}}",
        ),
        (
            "a call in a comment of an action with output",
            "{{ env `X` /* tfstate `output.queue_url` */ }}",
        ),
    ];
    for (name, value) in cases {
        // Arrange: A task definition with the value.
        let task = format!(r#"{{"containerDefinitions": ["{value}"]}}"#);

        // Act: Analyze the task definition.
        let found = found(&task, "{}");

        // Assert: There is no dependency.
        assert_eq!(found, [""; 0], "{name}");
    }
}

// Summary: A reference in a block of text is at its own line.
#[test]
fn evidence_in_a_block_of_text_is_at_its_line() {
    // Arrange: A block whose second line has the reference.
    let task = "containerDefinitions:\n  - image: |\n      first\n      {{ tfstate `output.queue_url` }}\n";

    // Act: Analyze the task definition.
    let result = analyze_files(&[("main.tf", TERRAFORM), ("task-def.yml", task)]);
    let found: Vec<String> = dependencies(&result)
        .into_iter()
        .filter(|dependency| dependency.starts_with("task-def.yml"))
        .collect();

    // Assert: The evidence is at line 4 (1-based).
    assert_eq!(
        found,
        ["task-def.yml -> aws_sqs_queue.jobs | Reference task-def.yml:4"]
    );
}

// Summary: A value under a key with quotes and HCL template marks keeps its reference.
#[test]
fn a_key_with_marks_of_hcl_keeps_its_reference() {
    // Arrange: A label whose key has a quote, a backslash, an interpolation and a directive.
    let task = r#"{"containerDefinitions": [{"dockerLabels":
  {"a\"b\\ ${c} %{d}": "{{ tfstate `output.queue_url` }}"}}]}"#;

    // Act: Analyze the task definition.
    let found = found(task, "{}");

    // Assert: The queue is found.
    assert_eq!(
        found,
        ["ecs:ecspresso.yml -> aws_sqs_queue.jobs | Reference ecs/task-def.json:2"]
    );
}

// Summary: References at the deepest level that is read are still found.
#[test]
fn deeply_placed_references_are_found() {
    let cases = [
        ("one reference", "{{ tfstate `output.queue_url` }}"),
        (
            "two references in one value",
            "{{ tfstate `output.queue_url` }}{{ tfstate `output.queue_url` }}",
        ),
    ];
    for (name, value) in cases {
        // Arrange: A value inside 63 lists, which makes 64 levels of nesting.
        let task = format!(
            "{{\"containerDefinitions\": {}\"{value}\"{}}}",
            "[".repeat(63),
            "]".repeat(63)
        );

        // Act: Analyze the task definition.
        let found = found(&task, "{}");

        // Assert: The queue is found.
        assert_eq!(
            found,
            ["ecs:ecspresso.yml -> aws_sqs_queue.jobs | Reference ecs/task-def.json:1"],
            "{name}"
        );
    }
}

// Summary: Terraform cannot name a definition as if it were one of its resources.
#[test]
fn definitions_have_no_terraform_name() {
    // Arrange: A function that names the converted body, beside an output that the body uses.
    let terraform = r#"resource "aws_sqs_queue" "jobs" {}
output "queue_url" { value = aws_sqs_queue.jobs.url }
resource "aws_lambda_function" "f" {
  environment {
    variables = { A = aws_ecs_service.definition.id }
  }
}"#;
    let task = r#"{"containerDefinitions": ["{{ tfstate `output.queue_url` }}"]}"#;

    // Act: Analyze them.
    let result = analyze_files(&[("main.tf", terraform), ("task-def.json", task)]);

    // Assert: The function does not depend on the definition.
    assert_eq!(
        dependencies(&result),
        ["task-def.json -> aws_sqs_queue.jobs | Reference task-def.json:1"]
    );
}

// Summary: An action over several lines in one quoted value gives each of its references once.
#[test]
fn an_action_of_several_lines_is_returned_once() {
    // Arrange: A value whose action has two references on two lines.
    let templated = Templated::new("\"{{ or (tfstate `output.a`)\n  (tfstate `output.b`)\n  }}\"");
    let node = document::parse(&templated.text).ok().flatten().unwrap();

    // Act: Ask for the references of the value.
    let found = templated.references(node.text().unwrap());

    // Assert: There are the two references, at lines 1 and 2 (1-based).
    let lines: Vec<usize> = found.iter().map(|reference| reference.line).collect();
    assert_eq!(lines, [1, 2]);
}

// Summary: A key that is written in both branches of a condition keeps both references.
#[test]
fn a_key_that_is_written_twice_keeps_both_references() {
    // Arrange: Two branches that write the same key.
    let task = r#"{"containerDefinitions": [{
  {{ if eq 1 1 }} "url": "{{ tfstate `output.queue_url` }}",
  {{ else }} "url": "{{ tfstate `output.files_id` }}" {{ end }}}]}"#;

    // Act: Analyze the task definition.
    let found = found(task, "{}");

    // Assert: There is a dependency for each branch.
    assert_eq!(
        found,
        [
            "ecs:ecspresso.yml -> aws_efs_file_system.files | Reference ecs/task-def.json:3",
            "ecs:ecspresso.yml -> aws_sqs_queue.jobs | Reference ecs/task-def.json:2",
        ]
    );
}

// Summary: A name that HCL does not take as an identifier leaves the definition readable.
#[test]
fn a_name_that_is_not_an_identifier_keeps_the_definition() {
    // Arrange: An output name with a superscript two beside a known one.
    let task = r#"{"containerDefinitions": ["{{ tfstate `output.a²` }}",
  "{{ tfstate `output.queue_url` }}"]}"#;

    // Act: Analyze the task definition.
    let found = found(task, "{}");

    // Assert: The known output is followed.
    assert_eq!(
        found,
        ["ecs:ecspresso.yml -> aws_sqs_queue.jobs | Reference ecs/task-def.json:2"]
    );
}

// Summary: References over the 100,000 of all definitions leave a component without dependencies.
#[test]
fn definitions_over_the_reference_limit_have_no_dependencies() {
    // Arrange: Task definitions with 100,001, 100,000 and 1 references, in path order.
    let task = |references: usize| {
        let values = vec![r#""{{tfstate `output.queue_url`}}""#; references];
        format!(r#"{{"containerDefinitions": [{}]}}"#, values.join(","))
    };

    // Act: Analyze them.
    let result = analyze_files(&[
        ("main.tf", TERRAFORM),
        ("a/task-def.json", &task(100_001)),
        ("b/task-def.json", &task(100_000)),
        ("c/task-def.json", &task(1)),
    ]);
    let roots: Vec<String> = result
        .diagrams
        .iter()
        .flat_map(|diagram| &diagram.components)
        .filter(|component| component.id.as_str().ends_with("task-def.json"))
        .map(|component| component.root.as_ref().unwrap().display().to_string())
        .collect();

    // Assert: Each is a component.
    let definitions: Vec<String> = components(&result)
        .into_iter()
        .filter(|id| id.ends_with("task-def.json"))
        .collect();
    assert_eq!(
        definitions,
        ["a:task-def.json", "b:task-def.json", "c:task-def.json"]
    );

    // Assert: Only the definition that fits has a dependency.
    let found: Vec<String> = dependencies(&result)
        .into_iter()
        .filter(|dependency| dependency.contains("task-def.json"))
        .collect();
    assert_eq!(
        found,
        ["b:task-def.json -> aws_sqs_queue.jobs | Reference b/task-def.json:1"]
    );

    // Assert: Only the definition that fits is in the root of Terraform.
    assert_eq!(roots, ["a", "", "c"]);
}

// Summary: An index of digits selects its element, and an index of no element selects all of them.
#[test]
fn an_index_of_digits_selects_the_element_as_written() {
    const COLLECTIONS: &str = r#"resource "aws_sqs_queue" "jobs" {}
resource "aws_s3_bucket" "files" {}
output "map" { value = { "1" = aws_s3_bucket.files.arn, "01" = aws_sqs_queue.jobs.url } }
output "list" { value = [aws_s3_bucket.files.arn, aws_sqs_queue.jobs.url] }"#;
    let queue = ["task-def.json -> aws_sqs_queue.jobs | Reference task-def.json:2"];
    let both = [
        "task-def.json -> aws_s3_bucket.files | Reference task-def.json:2",
        "task-def.json -> aws_sqs_queue.jobs | Reference task-def.json:2",
    ];
    let long = format!("output.map['{}']", "9".repeat(400));
    let cases: [(&str, &str, &[&str]); 4] = [
        ("a key with a leading zero", "output.map['01']", &queue),
        ("a number of a list", "output.list[1]", &queue),
        ("a number after a dot", "output.list.1", &queue),
        ("400 digits", &long, &both),
    ];
    for (name, address, expected) in cases {
        // Arrange: A task definition with the address.
        let task = format!("{{\"containerDefinitions\": [\n\"{{{{ tfstate `{address}` }}}}\"]}}");

        // Act: Analyze it.
        let result = analyze_files(&[("main.tf", COLLECTIONS), ("task-def.json", &task)]);

        // Assert: The dependencies are those of the case, without a problem.
        assert_eq!(dependencies(&result), expected, "{name}");
        assert_eq!(result.problems, [], "{name}");
    }
}

// Summary: An interpolation in a key is not read as an expression.
#[test]
fn a_key_is_not_read_as_an_expression() {
    // Arrange: A label whose key names the bucket and whose value names the queue.
    let terraform = r#"resource "aws_sqs_queue" "jobs" {}
resource "aws_s3_bucket" "files" {}
output "queue_url" { value = aws_sqs_queue.jobs.url }"#;
    let task = r#"{"containerDefinitions": [{"dockerLabels":
  {"${aws_s3_bucket.files.arn}": "{{ tfstate `output.queue_url` }}"}}]}"#;

    // Act: Analyze them.
    let result = analyze_files(&[("main.tf", terraform), ("task-def.json", task)]);

    // Assert: Only the reference of the value gives a dependency.
    assert_eq!(
        dependencies(&result),
        ["task-def.json -> aws_sqs_queue.jobs | Reference task-def.json:2"]
    );
}

// Summary: Repeated keys nested in each other keep the definition.
#[test]
fn deeply_nested_repeated_keys_keep_the_definition() {
    // Arrange: 62 mappings that each write one key twice, around the last reference.
    let reference = r#""{{ tfstate `output.queue_url` }}""#;
    let mut value = reference.to_string();
    for _ in 0..62 {
        value = format!(r#"{{"a": {reference}, "a": {value}}}"#);
    }
    let task = format!(r#"{{"containerDefinitions": [{value}]}}"#);

    // Act: Analyze the task definition.
    let result = analyze_files(&[("main.tf", TERRAFORM), ("task-def.json", &task)]);
    let found: Vec<String> = dependencies(&result)
        .into_iter()
        .filter(|dependency| dependency.starts_with("task-def.json"))
        .collect();

    // Assert: The queue is found, without a problem.
    assert_eq!(
        found,
        ["task-def.json -> aws_sqs_queue.jobs | Reference task-def.json:1"]
    );
    assert_eq!(result.problems, []);
}

// Summary: A part of an address that starts with a digit is followed.
#[test]
fn a_name_that_starts_with_a_digit_is_followed() {
    // Arrange: An output with a map whose key starts with a digit.
    let terraform = r#"resource "aws_sqs_queue" "jobs" {}
resource "aws_s3_bucket" "files" {}
output "q" { value = { "1st" = aws_sqs_queue.jobs.url, "2nd" = aws_s3_bucket.files.arn } }"#;
    let task = r#"{"containerDefinitions": ["{{ tfstate `output.q.1st` }}"]}"#;

    // Act: Analyze them.
    let result = analyze_files(&[("main.tf", terraform), ("task-def.json", task)]);

    // Assert: Only the queue of that key is found, without a problem.
    assert_eq!(
        dependencies(&result),
        ["task-def.json -> aws_sqs_queue.jobs | Reference task-def.json:1"]
    );
    assert_eq!(result.problems, []);
}

// Summary: An address that only another root of the environment has leads nowhere.
#[test]
fn address_of_another_root_is_not_followed() {
    // Arrange: A definition that reads two queues of one root and one queue of another root.
    let chosen = r#"resource "aws_sqs_queue" "orders" {}
resource "aws_sqs_queue" "mail" {}"#;
    let other = r#"resource "aws_sqs_queue" "returns" {}"#;
    let task = r#"{ "containerDefinitions": [{ "environment": [
  { "name": "ORDERS", "value": "{{ tfstate `aws_sqs_queue.orders.url` }}" },
  { "name": "MAIL", "value": "{{ tfstate `aws_sqs_queue.mail.url` }}" },
  { "name": "RETURNS", "value": "{{ tfstate `aws_sqs_queue.returns.url` }}" }] }] }"#;

    // Act: Analyze the files.
    let result = analyze_files(&[
        ("envs/dev/a/main.tf", chosen),
        ("envs/dev/b/main.tf", other),
        ("deploy/dev/taskdef.json", task),
    ]);

    // Assert: The definition depends on the queues of the root with most addresses alone.
    assert_eq!(
        dependencies(&result),
        [
            "deploy/dev:taskdef.json -> envs/dev/a:aws_sqs_queue.mail \
             | Reference deploy/dev/taskdef.json:3",
            "deploy/dev:taskdef.json -> envs/dev/a:aws_sqs_queue.orders \
             | Reference deploy/dev/taskdef.json:2",
        ]
    );
}
