//! Dependencies through the paths of SSM parameters, and the database guessed from them.

use std::path::Path;

use super::{analyze_files, dependencies};
use crate::{SourceFile, analyze_within};

const DATA: &str = r#"resource "aws_ssm_parameter" "queues" {
  for_each = {
    "/shop/orders_url" = aws_sqs_queue.orders.url
    "/shop/returns_url" = aws_sqs_queue.returns.url
  }
  name  = each.key
  value = each.value
}
resource "aws_sqs_queue" "orders" {}
resource "aws_sqs_queue" "returns" {}
"#;

const TO_ORDERS: &str = "-> envs/dev/data:aws_sqs_queue.orders |";

// Summary: Each form of a path leads to what the value of the parameter of its key refers to.
#[test]
fn parameter_path_reaches_the_value_of_its_key() {
    let definition = |secrets: &str| {
        format!(
            r#"{{
  "family": "api",
  "containerDefinitions": [
    {{
      {secrets}
    }}
  ]
}}"#
        )
    };
    let cases = [
        (
            "an ARN in valueFrom",
            definition(
                r#""secrets": [{ "name": "Q", "valueFrom": "arn:aws:ssm:r:{{ must_env `A` }}:parameter/shop/orders_url" }]"#,
            ),
        ),
        (
            "a path in valueFrom",
            definition(r#""secrets": [{ "name": "Q", "valueFrom": "/shop/orders_url" }]"#),
        ),
        (
            "an ssm call",
            definition(
                r#""environment": [{ "name": "Q", "value": "{{ ssm `/shop/orders_url` }}" }]"#,
            ),
        ),
        (
            "an ssm call with an ARN",
            definition(
                r#""environment": [{ "name": "Q", "value": "{{ ssm `arn:aws:ssm:r:1:parameter/shop/orders_url` }}" }]"#,
            ),
        ),
        (
            "an ssm call with printf",
            definition(
                r#""environment": [{ "name": "Q", "value": "{{ ssm (printf `/%s/orders_url` (must_env `S`)) }}" }]"#,
            ),
        ),
    ];
    for (name, task) in cases {
        // Act: Analyze the parameters and the task definition file.
        let result = analyze_files(&[
            ("envs/dev/data/main.tf", DATA),
            ("deploy/dev/taskdef.json", &task),
        ]);

        // Assert: The task depends on the queue of the key alone, on the line of the path.
        assert_eq!(
            dependencies(&result),
            [format!(
                "deploy/dev:taskdef.json {TO_ORDERS} Reference deploy/dev/taskdef.json:5"
            )],
            "{name}"
        );
    }
}

// Summary: A parameter data source leads to what the value or the insecure value refers to.
#[test]
fn parameter_data_source_is_followed() {
    // Arrange: A function in another root that reads two parameters.
    let plain = r#"resource "aws_ssm_parameter" "plain" {
  name           = "/shop/plain"
  insecure_value = aws_sqs_queue.audit.url
}
resource "aws_sqs_queue" "audit" {}
"#;
    let app = r#"data "aws_ssm_parameter" "orders" {
  name = "/shop/orders_url"
}
data "aws_ssm_parameter" "plain" {
  name = "/shop/plain"
}
resource "aws_lambda_function" "checkout" {
  environment {
    variables = {
      QUEUE = data.aws_ssm_parameter.orders.value
      AUDIT = data.aws_ssm_parameter.plain.value
    }
  }
}
"#;

    // Act: Analyze the three roots.
    let result = analyze_files(&[
        ("envs/dev/data/main.tf", DATA),
        ("envs/dev/plain/main.tf", plain),
        ("envs/dev/app/main.tf", app),
    ]);

    // Assert: The function depends on the queue of the key and that of the insecure value.
    assert_eq!(
        dependencies(&result),
        [
            format!(
                "envs/dev/app:aws_lambda_function.checkout {TO_ORDERS} \
                 Reference envs/dev/app/main.tf:10"
            ),
            "envs/dev/app:aws_lambda_function.checkout -> envs/dev/plain:aws_sqs_queue.audit \
             | Reference envs/dev/app/main.tf:11"
                .to_string(),
        ]
    );
}

// Summary: A policy follows a parameter ARN unless its path has a star.
#[test]
fn policy_path_with_a_star_is_not_followed() {
    let cases = [
        ("one path", "arn:aws:ssm:*:*:parameter/shop/orders_url", 1),
        ("a star", "arn:aws:ssm:*:*:parameter/shop/*", 0),
    ];
    for (name, resource, expected) in cases {
        // Arrange: A function whose role reads the parameter ARN.
        let app = format!(
            r#"resource "aws_lambda_function" "checkout" {{
  role = aws_iam_role.checkout.arn
}}
resource "aws_iam_role" "checkout" {{}}
resource "aws_iam_role_policy" "checkout" {{
  role   = aws_iam_role.checkout.id
  policy = jsonencode({{ Statement = [{{ Effect = "Allow", Action = "ssm:GetParameter", Resource = "{resource}" }}] }})
}}
"#
        );

        // Act: Analyze both roots.
        let result = analyze_files(&[
            ("envs/dev/data/main.tf", DATA),
            ("envs/dev/app/main.tf", &app),
        ]);

        // Assert: The case says how many dependencies there are.
        assert_eq!(dependencies(&result).len(), expected, "{name}");
    }
}

fn guessed(databases: &str, name: &str, value: &str, variable: &str) -> Vec<String> {
    let data = format!(
        r#"{databases}
resource "aws_ssm_parameter" "url" {{
  name  = "{name}"
  value = {value}
}}
resource "aws_sqs_queue" "jobs" {{}}
"#
    );
    let app = format!(
        r#"data "aws_ssm_parameter" "url" {{
  name = "{name}"
}}
resource "aws_lambda_function" "api" {{
  environment {{
    variables = {{
      {variable} = data.aws_ssm_parameter.url.value
    }}
  }}
}}
"#
    );
    let result = analyze_files(&[
        ("envs/dev/data/main.tf", &data),
        ("envs/dev/app/main.tf", &app),
    ]);
    dependencies(&result)
}

const CLUSTER: &str = r#"resource "aws_rds_cluster" "main" {}
resource "aws_dynamodb_table" "sessions" {}"#;

const GUESS: &str = "envs/dev/app:aws_lambda_function.api -> envs/dev/data:aws_rds_cluster.main \
                     | ParameterName envs/dev/app/main.tf:7";

// Summary: A database is guessed from a database word in the variable name or the path.
#[test]
fn database_is_guessed_from_the_name_or_the_path() {
    let cases = [
        ("the variable", "/shop/url", "DATABASE_URL"),
        ("the path", "/shop/aurora/url", "URL"),
        ("a lower case word", "/shop/url", "primary_db"),
        ("DB", "/shop/url", "DB_URL"),
        ("RDS", "/shop/url", "RDS_URL"),
        ("AURORA", "/shop/url", "AURORA_URL"),
        ("POSTGRES", "/shop/url", "POSTGRES_URL"),
        ("POSTGRESQL", "/shop/url", "POSTGRESQL_URL"),
        ("PGHOST", "/shop/url", "PGHOST"),
        ("MYSQL", "/shop/url", "MYSQL_URL"),
        ("MARIADB", "/shop/url", "MARIADB_URL"),
        ("DOCDB", "/shop/url", "DOCDB_URL"),
        ("MONGO", "/shop/url", "MONGO_URL"),
        ("MONGODB", "/shop/url", "MONGODB_URL"),
        ("JDBC", "/shop/url", "JDBC_URL"),
        ("split at a slash", "/shop/db/url", "URL"),
        ("split at a hyphen", "/shop/main-db", "URL"),
        ("split at a dot", "/shop/main.db", "URL"),
        (
            "split between the known parts of a path",
            "/shop/db${var.stage}url",
            "URL",
        ),
    ];
    for (name, path, variable) in cases {
        // Act: Analyze a function that reads a parameter with a written value.
        let result = guessed(CLUSTER, path, r#""initial""#, variable);

        // Assert: The function depends on the only database beside the parameter.
        assert_eq!(result, [GUESS], "{name}");
    }
}

// Summary: A word that only contains a database word gives no database guess.
#[test]
fn database_word_inside_a_word_is_not_counted() {
    // Arrange: Two variables on lines 7 and 8 (1-based) that read one parameter.
    let variables = "SANDBOX_URL = data.aws_ssm_parameter.url.value\n      DATABASE_URL";

    // Act: Analyze the function.
    let result = guessed(CLUSTER, "/shop/url", r#""initial""#, variables);

    // Assert: The evidence is the line of the second variable alone.
    assert_eq!(
        result,
        [
            "envs/dev/app:aws_lambda_function.api -> envs/dev/data:aws_rds_cluster.main \
             | ParameterName envs/dev/app/main.tf:8"
        ]
    );
}

// Summary: No database is guessed when one of the conditions is missing.
#[test]
fn database_guess_needs_every_condition() {
    let two = r#"resource "aws_rds_cluster" "main" {}
resource "aws_db_instance" "other" {}"#;
    let none = r#"resource "aws_dynamodb_table" "sessions" {}"#;
    let cases = [
        ("no database word", CLUSTER, r#""initial""#, "DEBUG_URL"),
        ("two databases", two, r#""initial""#, "DATABASE_URL"),
        ("only DynamoDB", none, r#""initial""#, "DATABASE_URL"),
    ];
    for (name, databases, value, variable) in cases {
        // Act: Analyze a function that reads the parameter.
        let result = guessed(databases, "/shop/url", value, variable);

        // Assert: There is no dependency.
        assert_eq!(result, [""; 0], "{name}");
    }

    // Act: Analyze a function whose parameter refers to a queue.
    let result = guessed(
        CLUSTER,
        "/shop/url",
        "aws_sqs_queue.jobs.url",
        "DATABASE_URL",
    );

    // Assert: The queue is the only dependency.
    assert_eq!(
        result,
        [
            "envs/dev/app:aws_lambda_function.api -> envs/dev/data:aws_sqs_queue.jobs \
             | Reference envs/dev/app/main.tf:7"
        ]
    );
}

// Summary: A parameter whose value holds anything but written characters gives no database guess.
#[test]
fn database_is_not_guessed_for_a_value_that_is_not_fixed() {
    let declarations = r#"variable "host" {}
variable "port" {
  default = "5432"
}
variable "flag" {}
variable "env" {}
variable "overrides" {}
data "aws_region" "here" {}
data "aws_sqs_queue" "found" {
  name = "shop-found"
}
locals {
  host = "db.${var.host}"
  urls = { dev = "a", prod = "b" }
}
resource "aws_sqs_queue" "jobs" {
  name = "shop-jobs"
}
resource "aws_rds_cluster" "main" {}"#;
    let cases = [
        ("a variable", r#""postgres://${var.host}/shop""#),
        ("a variable with a default", "var.port"),
        ("a local with a variable", "local.host"),
        ("a data source", "data.aws_region.here.name"),
        (
            "a data source that looks up a written name",
            "data.aws_sqs_queue.found.name",
        ),
        ("a condition", r#"var.flag ? "a" : "b""#),
        ("a function of a variable", r#"try(var.host, "initial")"#),
        ("a resource", "aws_sqs_queue.jobs.url"),
        ("a resource with a written name", "aws_sqs_queue.jobs.name"),
        ("a map read with an unknown key", "local.urls[var.env]"),
        (
            "a lookup with an unknown key",
            r#"lookup(local.urls, var.env, "c")"#,
        ),
        (
            "a lookup in a map with an unknown key",
            r#"lookup({ (var.env) = "other" }, "dev", "initial")"#,
        ),
        (
            "an index of a map with an unknown key",
            r#"{ dev = "initial", (var.env) = "other" }["dev"]"#,
        ),
        (
            "an attribute of a map with an unknown key",
            r#"{ dev = "initial", (var.env) = "other" }.dev"#,
        ),
        (
            "one of two maps with an unknown key",
            r#"lookup({ a = { (var.env) = "other" } }, "a", { dev = "initial" })["dev"]"#,
        ),
        (
            "a list read with an unknown index",
            r#"["initial"][var.env]"#,
        ),
        (
            "a coalesce past an empty string",
            r#"coalesce("", var.host)"#,
        ),
        (
            "a try of a whole resource",
            r#"try(aws_sqs_queue.jobs, { url = "initial" }).url"#,
        ),
        (
            "a try of a queue attribute",
            r#"try(aws_sqs_queue.jobs.url, "initial")"#,
        ),
        (
            "a try of an unsupported function",
            r#"try(jsondecode(var.overrides).url, "initial")"#,
        ),
        (
            "a merge with a variable",
            r#"merge(var.overrides, { url = "initial" })["url"]"#,
        ),
        (
            "a filtered loop",
            r#"[for v in ["initial"] : v if var.flag][0]"#,
        ),
        (
            "a concat with a variable",
            r#"concat(var.overrides, ["initial"])[1]"#,
        ),
    ];
    for (name, value) in cases {
        // Arrange: A function that reads the parameter of the case and one with a written value.
        let main = format!(
            r#"resource "aws_ssm_parameter" "url" {{
  name  = "/shop/url"
  value = {value}
}}
resource "aws_ssm_parameter" "fixed" {{
  name  = "/shop/fixed"
  value = "initial"
}}
data "aws_ssm_parameter" "url" {{
  name = "/shop/url"
}}
data "aws_ssm_parameter" "fixed" {{
  name = "/shop/fixed"
}}
resource "aws_lambda_function" "api" {{
  environment {{
    variables = {{
      DATABASE_FIXED = data.aws_ssm_parameter.fixed.value
      DATABASE_URL   = data.aws_ssm_parameter.url.value
    }}
  }}
}}
{declarations}
"#
        );

        // Act: Analyze the file.
        let result = analyze_files(&[("envs/dev/main.tf", &main)]);

        // Assert: The database is guessed from the line of the written value alone.
        let guesses: Vec<String> = dependencies(&result)
            .into_iter()
            .filter(|dependency| dependency.contains("ParameterName"))
            .collect();
        assert_eq!(
            guesses,
            [
                "envs/dev:aws_lambda_function.api -> envs/dev:aws_rds_cluster.main \
                 | ParameterName envs/dev/main.tf:18"
            ],
            "{name}"
        );
    }
}

// Summary: A value written through a local or a `for_each` gives the database guess.
#[test]
fn database_is_guessed_for_a_value_that_is_written_elsewhere() {
    let cases = [
        (
            "an insecure value",
            "",
            r#"name           = "/shop/url"
  insecure_value = "initial""#,
        ),
        (
            "a local",
            r#"locals {
  initial = "initial"
}"#,
            r#"name  = "/shop/url"
  value = local.initial"#,
        ),
        (
            "the items of a loop over a variable",
            r#"variable "stages" {}"#,
            r#"for_each = {
    for stage in var.stages : "/shop/url" => { value = "initial" }
  }
  name  = each.key
  value = each.value.value"#,
        ),
        (
            "a merge with null",
            "",
            r#"name  = "/shop/url"
  value = merge(null, { url = "initial" })["url"]"#,
        ),
        (
            "the default of a lookup of an absent key",
            "",
            r#"name  = "/shop/url"
  value = lookup({ other = "a" }, "url", "initial")"#,
        ),
        (
            "one item beside an item that refers to a queue",
            r#"resource "aws_sqs_queue" "jobs" {}"#,
            r#"for_each = {
    "/shop/jobs" = aws_sqs_queue.jobs.url
    "/shop/url"  = "initial"
  }
  name  = each.key
  value = each.value"#,
        ),
    ];
    for (case, declarations, parameter) in cases {
        // Arrange: A database, a parameter, and a function that reads it by path.
        let main = format!(
            r#"{declarations}
resource "aws_rds_cluster" "main" {{}}
resource "aws_ssm_parameter" "url" {{
  {parameter}
}}
data "aws_ssm_parameter" "url" {{
  name = "/shop/url"
}}
resource "aws_lambda_function" "api" {{
  environment {{
    variables = {{ DATABASE_URL = data.aws_ssm_parameter.url.value }}
  }}
}}
"#
        );

        // Act: Analyze the file.
        let result = analyze_files(&[("envs/dev/main.tf", &main)]);

        // Assert: The database is guessed.
        assert!(
            result.diagrams[0]
                .dependencies
                .iter()
                .any(|dependency| dependency.to.as_str().ends_with("aws_rds_cluster.main")),
            "{case}: {:?}",
            dependencies(&result)
        );
    }
}

// Summary: A reference to the ARN, name, ID or value of a parameter with a written value gives the
// database guess.
#[test]
fn database_is_guessed_for_a_direct_reference() {
    let cases = [
        ("the ARN", "aws_ssm_parameter.url.arn", true),
        ("the name", "aws_ssm_parameter.url.name", true),
        ("the ID", "aws_ssm_parameter.url.id", true),
        ("the value", "aws_ssm_parameter.url.value", true),
        (
            "the insecure value",
            "aws_ssm_parameter.url.insecure_value",
            true,
        ),
        ("through a local", "local.url", true),
        (
            "the ARN of one item",
            r#"aws_ssm_parameter.each["/shop/url"].arn"#,
            true,
        ),
        (
            "the ARN of an item with a variable",
            r#"aws_ssm_parameter.each["/shop/zone"].arn"#,
            false,
        ),
        (
            "the ARN of any item, one with a variable",
            "aws_ssm_parameter.each[var.host].arn",
            false,
        ),
        ("another attribute", "aws_ssm_parameter.url.version", false),
    ];
    for (name, reference, is_guessed) in cases {
        // Arrange: A function that takes the reference into a variable.
        let main = format!(
            r#"variable "host" {{}}
locals {{
  url = aws_ssm_parameter.url.arn
}}
resource "aws_rds_cluster" "main" {{}}
resource "aws_ssm_parameter" "url" {{
  name  = "/shop/url"
  value = "initial"
}}
resource "aws_ssm_parameter" "each" {{
  for_each = {{
    "/shop/url"   = "initial"
    "/shop/zone"  = var.host
  }}
  name  = each.key
  value = each.value
}}
resource "aws_lambda_function" "api" {{
  environment {{
    variables = {{
      DATABASE_URL = {reference}
    }}
  }}
}}
"#
        );

        // Act: Analyze the file.
        let result = analyze_files(&[("envs/dev/main.tf", &main)]);

        // Assert: The case says whether the database is guessed on the line of the reference.
        let expected: &[&str] = if is_guessed {
            &[
                "envs/dev:aws_lambda_function.api -> envs/dev:aws_rds_cluster.main \
               | ParameterName envs/dev/main.tf:21",
            ]
        } else {
            &[]
        };
        assert_eq!(dependencies(&result), expected, "{name}");
    }
}

// Summary: A parameter whose name is unknown still gives the database guess by a direct reference.
#[test]
fn database_is_guessed_for_a_parameter_with_an_unknown_name() {
    // Arrange: A function that takes the ARN of the only parameter, whose name is a variable.
    let main = r#"variable "name" {}
resource "aws_rds_cluster" "main" {}
resource "aws_ssm_parameter" "url" {
  name  = var.name
  value = "initial"
}
resource "aws_lambda_function" "api" {
  environment {
    variables = { DATABASE_URL = aws_ssm_parameter.url.arn }
  }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("envs/dev/main.tf", main)]);

    // Assert: The database is guessed.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev:aws_lambda_function.api -> envs/dev:aws_rds_cluster.main \
             | ParameterName envs/dev/main.tf:9"
        ]
    );
}

// Summary: No database is guessed for a component that is not a container or a function.
#[test]
fn database_is_not_guessed_for_another_kind_of_component() {
    // Arrange: An Amplify app that takes the ARN of a parameter into a database variable.
    let main = r#"resource "aws_rds_cluster" "main" {}
resource "aws_ssm_parameter" "url" {
  name  = "/shop/url"
  value = "initial"
}
resource "aws_amplify_app" "web" {
  environment_variables = { DATABASE_URL = aws_ssm_parameter.url.arn }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("envs/dev/main.tf", main)]);

    // Assert: There is no dependency.
    assert_eq!(dependencies(&result), [""; 0]);
}

// Summary: An environment variable with a written URL gives no database guess.
#[test]
fn database_guess_needs_a_parameter() {
    // Arrange: A function with a written URL, beside a database and a parameter.
    let main = r#"resource "aws_rds_cluster" "main" {}
resource "aws_ssm_parameter" "url" {
  name  = "/shop/database_url"
  value = "initial"
}
resource "aws_lambda_function" "api" {
  environment {
    variables = {
      DATABASE_URL = "postgres://localhost"
    }
  }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("envs/dev/main.tf", main)]);

    // Assert: There is no dependency.
    assert_eq!(dependencies(&result), [""; 0]);
}

// Summary: The secrets of a task definition file and of a container lead to a guessed database.
#[test]
fn database_is_guessed_for_container_secrets() {
    // Arrange: A task definition file and a task definition resource that read the same path.
    let data = r#"resource "aws_db_instance" "main" {}
resource "aws_ssm_parameter" "url" {
  name  = "/shop/url"
  value = "initial"
}
"#;
    let app = r#"resource "aws_ecs_task_definition" "worker" {
  container_definitions = jsonencode([{
    secrets = [{ name = "DB_URL", valueFrom = "arn:aws:ssm:r:1:parameter/shop/url" }]
  }])
}
"#;
    let task = r#"{
  "family": "api",
  "containerDefinitions": [
    { "secrets": [{ "name": "DB_URL", "valueFrom": "/shop/url" }] }
  ]
}"#;

    // Act: Analyze the files.
    let result = analyze_files(&[
        ("envs/dev/data/main.tf", data),
        ("envs/dev/app/main.tf", app),
        ("deploy/dev/taskdef.json", task),
    ]);

    // Assert: Both depend on the database, on the line of the path.
    assert_eq!(
        dependencies(&result),
        [
            "deploy/dev:taskdef.json -> envs/dev/data:aws_db_instance.main \
             | ParameterName deploy/dev/taskdef.json:4",
            "envs/dev/app:aws_ecs_task_definition.worker -> envs/dev/data:aws_db_instance.main \
             | ParameterName envs/dev/app/main.tf:3",
        ]
    );
}

// Summary: A parameter whose value reads another parameter leads to what that one refers to.
#[test]
fn parameter_value_follows_a_parameter_data_source() {
    // Arrange: A parameter that copies the value of another, and a function that reads the copy.
    let alias = r#"data "aws_ssm_parameter" "orders" {
  name = "/shop/orders_url"
}
resource "aws_ssm_parameter" "alias" {
  name  = "/shop/alias"
  value = data.aws_ssm_parameter.orders.value
}
"#;
    let app = r#"data "aws_ssm_parameter" "alias" {
  name = "/shop/alias"
}
resource "aws_lambda_function" "checkout" {
  environment {
    variables = { QUEUE = data.aws_ssm_parameter.alias.value }
  }
}
"#;

    // Act: Analyze the three roots.
    let result = analyze_files(&[
        ("envs/dev/data/main.tf", DATA),
        ("envs/dev/alias/main.tf", alias),
        ("envs/dev/app/main.tf", app),
    ]);

    // Assert: The function depends on the queue.
    assert_eq!(
        dependencies(&result),
        [format!(
            "envs/dev/app:aws_lambda_function.checkout {TO_ORDERS} Reference envs/dev/app/main.tf:6"
        )]
    );
}

// Summary: Only the path of the item that is read decides whether the database is guessed.
#[test]
fn database_word_of_another_item_is_not_counted() {
    // Arrange: Two items of one parameter, one of which has a database word in its path.
    let main = r#"resource "aws_rds_cluster" "main" {}
resource "aws_ssm_parameter" "urls" {
  for_each = {
    "/shop/url"    = "initial"
    "/shop/db_url" = "initial"
  }
  name  = each.key
  value = each.value
}
data "aws_ssm_parameter" "plain" {
  name = "/shop/url"
}
data "aws_ssm_parameter" "database" {
  name = "/shop/db_url"
}
resource "aws_lambda_function" "api" {
  environment {
    variables = {
      FIRST  = data.aws_ssm_parameter.plain.value
      SECOND = data.aws_ssm_parameter.database.value
    }
  }
}
"#;

    // Act: Analyze the file.
    let result = analyze_files(&[("envs/dev/main.tf", main)]);

    // Assert: The evidence is the line that reads the item with the word.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev:aws_lambda_function.api -> envs/dev:aws_rds_cluster.main \
             | ParameterName envs/dev/main.tf:20"
        ]
    );
}

// Summary: The guessed database is the one in the root of the parameter.
#[test]
fn database_is_guessed_in_the_root_of_the_parameter() {
    // Arrange: Two roots with a database and a parameter, and a root with a parameter alone.
    let root = |database: &str, path: &str| {
        format!(
            r#"{database}
resource "aws_ssm_parameter" "url" {{
  name  = "{path}"
  value = "initial"
}}
"#
        )
    };
    let cluster = root(r#"resource "aws_rds_cluster" "main" {}"#, "/cluster/url");
    let store = root(r#"resource "aws_db_instance" "main" {}"#, "/store/url");
    let bare = root("", "/bare/url");
    let app = r#"data "aws_ssm_parameter" "cluster" {
  name = "/cluster/url"
}
data "aws_ssm_parameter" "store" {
  name = "/store/url"
}
data "aws_ssm_parameter" "bare" {
  name = "/bare/url"
}
resource "aws_lambda_function" "api" {
  environment {
    variables = {
      DB_CLUSTER = data.aws_ssm_parameter.cluster.value
      DB_STORE   = data.aws_ssm_parameter.store.value
      DB_BARE    = data.aws_ssm_parameter.bare.value
    }
  }
}
"#;

    // Act: Analyze the four roots.
    let result = analyze_files(&[
        ("envs/dev/cluster/main.tf", &cluster),
        ("envs/dev/store/main.tf", &store),
        ("envs/dev/bare/main.tf", &bare),
        ("envs/dev/app/main.tf", app),
    ]);

    // Assert: Each database is guessed from its own parameter, and none from the bare one.
    assert_eq!(
        dependencies(&result),
        [
            "envs/dev/app:aws_lambda_function.api -> envs/dev/cluster:aws_rds_cluster.main \
             | ParameterName envs/dev/app/main.tf:13",
            "envs/dev/app:aws_lambda_function.api -> envs/dev/store:aws_db_instance.main \
             | ParameterName envs/dev/app/main.tf:14",
        ]
    );
}

// Summary: Each way to write a variable of a container or a function gives the database guess.
#[test]
fn database_is_guessed_for_each_way_to_write_a_variable() {
    let cases = [
        (
            "an environment block",
            r#"  environment {
    name  = "DB_URL"
    value = aws_ssm_parameter.url.arn
  }"#,
            5,
        ),
        (
            "a secret block with value_from",
            r#"  secret {
    name       = "DB_URL"
    value_from = aws_ssm_parameter.url.arn
  }"#,
            5,
        ),
        (
            "an environment_variables map",
            r#"  environment_variables = {
    DB_URL = aws_ssm_parameter.url.arn
  }"#,
            4,
        ),
        (
            "an object with value",
            r#"  settings = [{
    name  = "DB_URL"
    value = aws_ssm_parameter.url.arn
  }]"#,
            5,
        ),
        (
            "an object with value_from",
            r#"  settings = [{
    name       = "DB_URL"
    value_from = aws_ssm_parameter.url.arn
  }]"#,
            5,
        ),
        (
            "a map inside an object",
            r#"  definitions = { app = { environment_variables = {
    DB_URL = aws_ssm_parameter.url.arn
  } } }"#,
            4,
        ),
    ];
    for (name, arguments, line) in cases {
        // Arrange: A function with the arguments, beside a database and a parameter.
        let main = format!(
            r#"resource "aws_rds_cluster" "main" {{}}
resource "aws_lambda_function" "api" {{
{arguments}
}}
resource "aws_ssm_parameter" "url" {{
  name  = "/shop/url"
  value = "initial"
}}
"#
        );

        // Act: Analyze the file.
        let result = analyze_files(&[("envs/dev/main.tf", &main)]);

        // Assert: The function depends on the database, on the line of the value.
        assert_eq!(
            dependencies(&result),
            [format!(
                "envs/dev:aws_lambda_function.api -> envs/dev:aws_rds_cluster.main \
                 | ParameterName envs/dev/main.tf:{line}"
            )],
            "{name}"
        );
    }
}

// Summary: Looking up the paths of variables leaves the work for the later lookups.
#[test]
fn a_path_of_a_variable_is_looked_up_as_a_whole() {
    // Arrange: Many parameters with unknown names, many paths that name none of them, and a path
    // that names a parameter.
    let parameters: String = (0..100)
        .map(|number| {
            format!(
                "resource \"aws_ssm_parameter\" \"p{number}\" {{\n  \
                 name = \"/${{var.x}}/p{number}/${{var.y}}\"\n}}\n"
            )
        })
        .collect();
    let variables: String = (0..100)
        .map(|number| format!("      V{number} = \"/shop/other/setting-{number}\"\n"))
        .collect();
    let main = format!(
        r#"variable "x" {{}}
variable "y" {{}}
{parameters}resource "aws_sqs_queue" "jobs" {{}}
resource "aws_ssm_parameter" "jobs" {{
  name  = "/shop/jobs"
  value = aws_sqs_queue.jobs.arn
}}
resource "aws_lambda_function" "f" {{
  environment {{
    variables = {{
{variables}      JOBS = "/shop/jobs"
    }}
  }}
}}
"#
    );
    let files = [SourceFile {
        path: Path::new("main.tf"),
        text: &main,
    }];

    // Act: Analyze with less work than a comparison of every path with every name takes.
    let result = analyze_within(&files, 100_000);

    // Assert: The function refers to the queue of the parameter.
    assert_eq!(dependencies(&result).len(), 1);
}
