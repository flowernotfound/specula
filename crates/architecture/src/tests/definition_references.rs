use super::{analyze_files, dependencies};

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

/// The dependencies that a configuration with these two definitions gives beside `TERRAFORM`,
/// without those inside Terraform.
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
    // Arrange: A template over three lines before two references in one value.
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
data "aws_ssm_parameter" "secret" {}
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
        ("a data source", "data.aws_ssm_parameter.secret.arn", ""),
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

// Summary: A format verb outside an index leaves the address unread.
#[test]
fn a_format_outside_an_index_is_not_resolved() {
    // Arrange: An output name that is formatted.
    let task = r#"{"containerDefinitions": ["{{ tfstatef `output.%s` `queue_url` }}"]}"#;

    // Act: Analyze the task definition.
    let found = found(task, "{}");

    // Assert: There is no dependency.
    assert_eq!(found, [""; 0]);
}

// Summary: A reference below the levels that are written as HCL is still found.
#[test]
fn deeply_placed_references_are_found() {
    // Arrange: A reference inside 50 lists.
    let task = format!(
        "{{\"containerDefinitions\": {}\"{{{{ tfstate `output.queue_url` }}}}\"{}}}",
        "[".repeat(50),
        "]".repeat(50)
    );

    // Act: Analyze the task definition.
    let found = found(&task, "{}");

    // Assert: The queue is found.
    assert_eq!(
        found,
        ["ecs:ecspresso.yml -> aws_sqs_queue.jobs | Reference ecs/task-def.json:1"]
    );
}

// Summary: Terraform cannot name a definition as if it were one of its resources.
#[test]
fn definitions_have_no_terraform_name() {
    // Arrange: A function that names the resource type and label of the converted body.
    let terraform = r#"resource "aws_lambda_function" "f" {
  environment {
    variables = { A = aws_ecs_service.definition.id }
  }
}"#;

    // Act: Analyze it beside a task definition.
    let result = analyze_files(&[
        ("main.tf", terraform),
        ("task-def.json", r#"{"containerDefinitions": []}"#),
    ]);

    // Assert: There is no dependency.
    assert_eq!(dependencies(&result), [""; 0]);
}
