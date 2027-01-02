use std::path::Path;

use super::{analyze_files, diagram_dependencies};
use crate::{Architecture, MAX_WORK_PER_ANALYSIS, SourceFile, analyze_limited};

/// The dependencies of each diagram as "environment: dependency".
fn by_environment(result: &Architecture) -> Vec<String> {
    result
        .diagrams
        .iter()
        .flat_map(|diagram| {
            let environment = diagram.environment.as_deref().unwrap_or("-");
            diagram_dependencies(diagram)
                .into_iter()
                .map(move |dependency| format!("{environment}: {dependency}"))
        })
        .collect()
}

/// The environment of each diagram that has a component of `app/template.yaml`.
fn environments_of_template(result: &Architecture) -> Vec<&str> {
    result
        .diagrams
        .iter()
        .filter(|diagram| {
            diagram
                .components
                .iter()
                .any(|component| component.id.as_str().starts_with("app:template.yaml/"))
        })
        .map(|diagram| diagram.environment.as_deref().unwrap_or("-"))
        .collect()
}

fn terraform(short: &str) -> String {
    format!(
        r#"variable "env" {{
  default = "{short}"
}}
resource "aws_sqs_queue" "jobs" {{
  name = "shop-{short}-jobs"
}}
resource "aws_s3_bucket" "files" {{
  bucket = "shop-{short}-files"
}}
resource "aws_ssm_parameter" "jobs" {{
  name  = "/shop/{short}/jobs_arn"
  value = aws_sqs_queue.jobs.arn
}}
"#
    )
}

const WORKER: &str = "Parameters:
  Env:
    Type: String
    Default: dev
Resources:
  Worker:
    Type: AWS::Serverless::Function
    Properties:
      Policies:
        - S3ReadPolicy:
            BucketName: !Sub 'shop-${Env}-files'
      Events:
        Jobs:
          Type: SQS
          Properties:
            Queue: !Sub '{{resolve:ssm:/shop/${Env}/jobs_arn}}'
";

// Summary: The values of each samconfig environment connect to the resources of that
// environment.
#[test]
fn samconfig_values_connect_within_their_environment() {
    // Arrange: Two Terraform environments and a template with values for each.
    let samconfig = r#"version = 0.1
[default.deploy.parameters]
parameter_overrides = "Env=prd"
[staging.deploy.parameters]
parameter_overrides = "Env=stg"
[production.deploy.parameters]
parameter_overrides = ["ParameterKey=Env,ParameterValue=prd"]
"#;
    let (staging, production) = (terraform("stg"), terraform("prd"));

    // Act: Analyze them.
    let result = analyze_files(&[
        ("infra/envs/staging/main.tf", &staging),
        ("infra/envs/production/main.tf", &production),
        ("app/samconfig.toml", samconfig),
        ("app/template.yaml", WORKER),
    ]);

    // Assert: Each diagram has the queue and the bucket of its environment.
    let expected: Vec<String> = ["production", "staging"]
        .iter()
        .flat_map(|environment| {
            [
                format!(
                    "{environment}: infra/envs/{environment}:aws_sqs_queue.jobs -> \
                     app:template.yaml/Worker | Trigger app/template.yaml:16"
                ),
                format!(
                    "{environment}: app:template.yaml/Worker -> \
                     infra/envs/{environment}:aws_s3_bucket.files | IamPolicy app/template.yaml:11"
                ),
            ]
        })
        .collect();
    let mut found = by_environment(&result);
    found.sort();
    let mut expected = expected;
    expected.sort();
    assert_eq!(found, expected);
}

// Summary: A template is in the diagram that a value or the name in its samconfig chooses, and
// without a samconfig or a dependency in the one without an environment.
#[test]
fn a_template_is_put_into_the_diagrams_of_its_environments() {
    let pull_requests = (1..=6)
        .map(|number| {
            format!("[pr0{number}.deploy.parameters]\nparameter_overrides = \"Env=pr\"\n")
        })
        .collect::<String>();
    let table = "[qa.deploy.parameters.parameter_overrides]\nEnv = \"stg\"\n";
    let other = "[sandbox.deploy.parameters]\nparameter_overrides = \"Env=mine\"\n";
    let quoted = "[staging.global.parameters]\nparameter_overrides = \"Env=zz\"\n\
                  [staging.deploy.parameters]\nparameter_overrides = \"Env=\\\"stg\\\"\"\n";
    let cases: &[(&str, &str, Option<&str>, &[&str])] = &[
        (
            "names that share a value",
            "app/template.yaml",
            Some(&pull_requests),
            &["pullrequest"],
        ),
        (
            "a value of a variable default",
            "app/template.yaml",
            Some(table),
            &["staging"],
        ),
        (
            "a name of its own",
            "app/template.yaml",
            Some(other),
            &["sandbox"],
        ),
        (
            "deploy over global",
            "app/template.yaml",
            Some(quoted),
            &["staging"],
        ),
        (
            "no samconfig and no dependency",
            "app/template.yaml",
            None,
            &["-"],
        ),
    ];
    let (staging, pull_request) = (terraform("stg"), terraform("pr"));
    for &(name, path, samconfig, expected) in cases {
        // Arrange: Two Terraform environments, the template and the samconfig of the case.
        let mut files = vec![
            ("infra/envs/staging/main.tf", staging.as_str()),
            ("infra/envs/pullrequest/main.tf", pull_request.as_str()),
            (path, WORKER),
        ];
        files.extend(samconfig.map(|text| ("app/samconfig.toml", text)));

        // Act: Analyze them.
        let result = analyze_files(&files);

        // Assert: The template is in the diagrams of the case.
        assert_eq!(environments_of_template(&result), expected, "{name}");
    }
}

// Summary: Without a samconfig, a template is in the environments where it depends on
// something, or in that of its path.
#[test]
fn a_template_without_a_samconfig_is_found() {
    // Arrange: A template that names the bucket of one environment, and one under a directory
    // of an environment.
    let reader = "Resources:
  Reader:
    Type: AWS::Serverless::Function
    Properties:
      Policies:
        - S3ReadPolicy:
            BucketName: shop-stg-files
";
    let alone = "Resources:
  Alone:
    Type: AWS::Serverless::Function
";
    let (staging, production) = (terraform("stg"), terraform("prd"));

    // Act: Analyze them.
    let result = analyze_files(&[
        ("infra/envs/staging/main.tf", &staging),
        ("infra/envs/production/main.tf", &production),
        ("app/template.yaml", reader),
        ("tools/envs/production/template.yaml", alone),
    ]);

    // Assert: The first is in staging only, and the second in production only.
    assert_eq!(environments_of_template(&result), ["staging"]);
    let alone: Vec<Option<&str>> = result
        .diagrams
        .iter()
        .filter(|diagram| {
            diagram
                .components
                .iter()
                .any(|component| component.name == "Alone")
        })
        .map(|diagram| diagram.environment.as_deref())
        .collect();
    assert_eq!(alone, [Some("production")]);
}

// Summary: Values of NoEcho parameters are not used, and no value of a samconfig is in the
// result.
#[test]
fn secret_values_stay_out() {
    // Arrange: A samconfig that gives the bucket name to a NoEcho parameter, and a value that
    // names a resource.
    let template = "Parameters:
  Secret:
    Type: String
    NoEcho: true
    Default: shop-stg-files
  Queue:
    Type: String
Resources:
  Worker:
    Type: AWS::Serverless::Function
    Properties:
      Policies:
        - S3ReadPolicy:
            BucketName: !Ref Secret
        - SQSSendMessagePolicy:
            QueueName: !Ref Queue
";
    let samconfig = r#"[staging.deploy.parameters]
parameter_overrides = "Secret=shop-stg-files Queue=shop-stg-jobs"
"#;
    let terraform = terraform("stg");

    // Act: Analyze them.
    let result = analyze_files(&[
        ("infra/envs/staging/main.tf", &terraform),
        ("app/template.yaml", template),
        ("app/samconfig.toml", samconfig),
    ]);

    // Assert: Only the queue is connected.
    assert_eq!(
        by_environment(&result),
        [
            "staging: app:template.yaml/Worker -> infra/envs/staging:aws_sqs_queue.jobs \
          | IamPolicy app/template.yaml:16"
        ]
    );

    // Assert: The values are nowhere in the result, and there is no problem.
    assert!(!format!("{result:?}").contains("shop-stg"));
    assert_eq!(result.problems, []);
}

// Summary: A rule for S3 events is started by the bucket that its pattern names, in Terraform
// and in a template.
#[test]
fn a_rule_for_s3_events_is_started_by_its_bucket() {
    let terraform_of = |pattern: &str| {
        format!(
            r#"resource "aws_s3_bucket" "files" {{
  bucket = "shop-files"
}}
resource "aws_cloudwatch_event_rule" "uploaded" {{
  event_pattern = {pattern}
}}
"#
        )
    };
    let encoded = terraform_of(
        "jsonencode({\n    source = [\"aws.s3\"]\n    \
         detail = { bucket = { name = [aws_s3_bucket.files.id] } }\n  })",
    );
    let heredoc = terraform_of(
        "<<EOT\n{\"source\": [\"aws.s3\"], \"detail\": {\"bucket\": {\"name\": [\"shop-files\"]}}}\nEOT",
    );
    let other = terraform_of(
        "jsonencode({\n    source = [\"shop\"]\n    \
         detail = { bucket = { name = [\"shop-files\"] } }\n  })",
    );
    let other_in_json = terraform_of(
        "<<EOT\n{\"source\": [\"shop\"], \"detail\": {\"bucket\": {\"name\": [\"shop-files\"]}}}\nEOT",
    );
    let interpolated = terraform_of(
        "<<EOT\n{\"source\": [\"aws.s3\"], \"detail\": {\"bucket\": {\"name\": [\"${aws_s3_bucket.files.id}\"]}}}\nEOT",
    );
    let named = terraform_of(
        "jsonencode({\n    source = [\"aws.s3\"]\n    \
         detail = { bucket = { name = [\"shop-files\"] } }\n  })",
    );
    let queue = format!(
        "{}resource \"aws_sqs_queue\" \"jobs\" {{}}\n",
        terraform_of(
            "jsonencode({\n    source = [\"aws.s3\"]\n    \
             detail = { bucket = { name = [aws_sqs_queue.jobs.name] } }\n  })",
        )
    );
    let event = "Resources:
  Worker:
    Type: AWS::Serverless::Function
    Properties:
      Events:
        Uploaded:
          Type: EventBridgeRule
          Properties:
            Pattern:
              source: [aws.s3]
              detail:
                bucket:
                  name: [!Ref Files]
  Files: {Type: AWS::S3::Bucket}
";
    let cases: &[(&str, &str, &str, &[&str])] = &[
        (
            "jsonencode",
            "main.tf",
            &encoded,
            &["aws_s3_bucket.files -> aws_cloudwatch_event_rule.uploaded | Trigger main.tf:7"],
        ),
        (
            "heredoc",
            "main.tf",
            &heredoc,
            &["aws_s3_bucket.files -> aws_cloudwatch_event_rule.uploaded | Trigger main.tf:5"],
        ),
        ("another source", "main.tf", &other, &[]),
        (
            "another source in JSON text",
            "main.tf",
            &other_in_json,
            &[],
        ),
        (
            "an interpolation in JSON text",
            "main.tf",
            &interpolated,
            &["aws_s3_bucket.files -> aws_cloudwatch_event_rule.uploaded | Trigger main.tf:5"],
        ),
        (
            "a name written in an object",
            "main.tf",
            &named,
            &["aws_s3_bucket.files -> aws_cloudwatch_event_rule.uploaded | Trigger main.tf:7"],
        ),
        (
            "a queue in place of a bucket",
            "main.tf",
            &queue,
            &["aws_cloudwatch_event_rule.uploaded -> aws_sqs_queue.jobs | Reference main.tf:7"],
        ),
        (
            "template",
            "app/template.yaml",
            event,
            &[
                "app:template.yaml/Files -> app:template.yaml/WorkerUploaded \
                 | Trigger app/template.yaml:13",
                "app:template.yaml/WorkerUploaded -> app:template.yaml/Worker \
                 | Trigger app/template.yaml:6",
            ],
        ),
    ];
    for &(name, path, text, expected) in cases {
        // Act: Analyze the file.
        let found = super::dependencies(&analyze_files(&[(path, text)]));

        // Assert: The dependencies are those of the case.
        assert_eq!(found, expected, "{name}");
    }
}

// Summary: A variable whose value is the whole name of a parameter refers to what the value of
// the parameter refers to.
#[test]
fn a_variable_with_the_path_of_a_parameter_refers_through_it() {
    let lambda = |value: &str| {
        format!(
            r#"resource "aws_sqs_queue" "jobs" {{}}
resource "aws_ssm_parameter" "jobs" {{
  name  = "/shop/jobs_arn"
  value = aws_sqs_queue.jobs.arn
}}
resource "aws_lambda_function" "worker" {{
  environment {{
    variables = {{
      PATH_OF_JOBS = "{value}"
    }}
  }}
}}
"#
        )
    };
    let reference = "aws_lambda_function.worker -> aws_sqs_queue.jobs | Reference main.tf:9";
    let cases: &[(&str, &[&str])] = &[
        ("/shop/jobs_arn", &[reference]),
        ("shop/jobs_arn", &[]),
        ("/shop/jobs", &[]),
        ("/shop/jobs_arn/old", &[]),
        ("/shop/${var.other}", &[]),
        ("/shop/jobs_arn${var.other}", &[]),
    ];
    for &(value, expected) in cases {
        // Act: Analyze a function with the value.
        let found = super::dependencies(&analyze_files(&[("main.tf", &lambda(value))]));

        // Assert: Only the whole name is a reference.
        assert_eq!(found, expected, "{value}");
    }
}

// Summary: Templates over the limit of written parts are returned with their components only.
#[test]
fn templates_over_the_written_limit_keep_their_components() {
    // Arrange: A template with one reference.
    let file = SourceFile {
        path: Path::new("app/template.yaml"),
        text: "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Environment: {Variables: {QUEUE: !Ref Q}}
  Q: {Type: AWS::SQS::Queue}
",
    };

    // Act: Analyze it with room for almost nothing.
    let result = analyze_limited(std::slice::from_ref(&file), MAX_WORK_PER_ANALYSIS, 1);

    // Assert: The components are there without the dependency.
    assert_eq!(
        super::components(&result),
        ["app:template.yaml/F", "app:template.yaml/Q"]
    );
    assert_eq!(super::dependencies(&result), Vec::<String>::new());
}

// Summary: Deeply nested, aliased, cyclic and large templates are analyzed to an end.
#[test]
fn hostile_templates_end() {
    let function = "Resources:\n  F:\n    Type: AWS::Serverless::Function\n    Properties:\n      \
                    Environment:\n        Variables:\n";
    let deep = format!(
        "{function}          A: {}{}\n",
        "!If [c, x, ".repeat(5_000),
        "]".repeat(5_000)
    );
    let aliases = format!(
        "a: &a [x, x, x, x, x, x, x, x, x, x]\nb: &b [*a, *a, *a, *a, *a, *a, *a, *a, *a, *a]\n\
         c: &c [*b, *b, *b, *b, *b, *b, *b, *b, *b, *b]\n\
         d: &d [*c, *c, *c, *c, *c, *c, *c, *c, *c, *c]\n\
         e: &e [*d, *d, *d, *d, *d, *d, *d, *d, *d, *d]\n\
         {function}          A: !Join ['', *e]\n"
    );
    let cycle = format!(
        "{function}          A: !GetAtt P.Value\n  \
         P:\n    Type: AWS::SSM::Parameter\n    Properties:\n      Name: /p\n      \
         Value: '{{{{resolve:ssm:/p}}}}'\n"
    );
    let mut large = function.to_string();
    for number in 0..25_000 {
        large.push_str(&format!("          V{number}: !Sub 'x-${{F}}'\n"));
    }
    for (name, text) in [
        ("deep", deep),
        ("aliases", aliases),
        ("cycle", cycle),
        ("large", large),
    ] {
        // Act: Analyze the template.
        let result = analyze_files(&[("app/template.yaml", &text)]);

        // Assert: It ends with a result or with a problem.
        assert!(
            !result.diagrams.is_empty() || !result.problems.is_empty(),
            "{name}"
        );
    }
}

// Summary: A variable with the path of a database connection parameter gives the database.
#[test]
fn a_variable_with_the_path_of_a_connection_gives_the_database() {
    // Arrange: A database, a parameter that is filled outside Terraform, and a function of a
    // template that has its path.
    let terraform = r#"resource "aws_rds_cluster" "main" {}
resource "aws_ssm_parameter" "url" {
  name  = "/shop/database_url"
  type  = "SecureString"
  value = "initial"
}
"#;
    let template = "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Environment:
        Variables:
          DATABASE_URL_SSM_PATH: /shop/database_url
";

    // Act: Analyze them.
    let result = analyze_files(&[
        ("envs/staging/main.tf", terraform),
        ("app/samconfig.toml", "[staging.deploy.parameters]\n"),
        ("app/template.yaml", template),
    ]);

    // Assert: The function depends on the database.
    assert_eq!(
        by_environment(&result),
        [
            "staging: app:template.yaml/F -> envs/staging:aws_rds_cluster.main \
          | ParameterName app/template.yaml:7"
        ]
    );
}

// Summary: A reference nested deeper than the written limit is kept, and the entries of a map
// after the limit are not read.
#[test]
fn written_limits_apply_to_depth_and_entries() {
    let function = "Resources:
  Q: {Type: AWS::SQS::Queue}
  F:
    Type: AWS::Serverless::Function
    Properties:
      Environment:
        Variables:
";
    let deep = format!(
        "{function}          A: {}!Ref Q{}\n",
        "[".repeat(55),
        "]".repeat(55)
    );
    let entries = |before: usize| {
        let filler: String = (0..before)
            .map(|number| format!("          V{number}: x\n"))
            .collect();
        format!("{function}{filler}          A: !Ref Q\n")
    };
    let cases = [
        ("deep", deep, 1),
        ("last entry within the limit", entries(3_999), 1),
        ("first entry over the limit", entries(4_000), 0),
    ];
    for (name, text, expected) in cases {
        // Act: Analyze the template.
        let result = analyze_files(&[("app/template.yaml", &text)]);

        // Assert: The dependency is there as the case says, without a problem.
        assert_eq!(super::dependencies(&result).len(), expected, "{name}");
        assert_eq!(result.problems, [], "{name}");
    }
}

// Summary: An environment that another samconfig adds does not match by its name.
#[test]
fn an_environment_of_another_samconfig_does_not_match_by_name() {
    let first = "[pr01.deploy.parameters]\n";
    let second = "[pr01.deploy.parameters]\nparameter_overrides = \"Env=pr\"\n\
                  [pr02.deploy.parameters]\nparameter_overrides = \"Env=pr\"\n";
    let pull_request = terraform("pr");
    for (earlier, later) in [("a", "b"), ("b", "a")] {
        // Arrange: Two templates in either order, and one Terraform environment.
        let paths = [
            format!("{earlier}/samconfig.toml"),
            format!("{earlier}/template.yaml"),
            format!("{later}/samconfig.toml"),
            format!("{later}/template.yaml"),
        ];
        let function = "Resources:\n  F:\n    Type: AWS::Serverless::Function\n";

        // Act: Analyze them.
        let result = analyze_files(&[
            ("infra/envs/pullrequest/main.tf", &pull_request),
            (&paths[0], first),
            (&paths[1], function),
            (&paths[2], second),
            (&paths[3], function),
        ]);

        // Assert: The template with the values is in pullrequest only.
        let prefix = format!("{later}:");
        let found: Vec<Option<&str>> = result
            .diagrams
            .iter()
            .filter(|diagram| {
                diagram
                    .components
                    .iter()
                    .any(|component| component.id.as_str().starts_with(&prefix))
            })
            .map(|diagram| diagram.environment.as_deref())
            .collect();
        assert_eq!(found, [Some("pullrequest")], "{later}");
    }
}

// Summary: The value of a NoEcho parameter does not choose the environment.
#[test]
fn a_secret_value_does_not_choose_the_environment() {
    // Arrange: A NoEcho value that is the default of the environment variable of a root.
    let template = "Parameters:
  Secret: {Type: String, NoEcho: true}
Resources:
  F:
    Type: AWS::Serverless::Function
";
    let samconfig = "[sandbox.deploy.parameters]\nparameter_overrides = \"Secret=pr\"\n";
    let pull_request = terraform("pr");

    // Act: Analyze them.
    let result = analyze_files(&[
        ("infra/envs/pullrequest/main.tf", &pull_request),
        ("app/samconfig.toml", samconfig),
        ("app/template.yaml", template),
    ]);

    // Assert: The environment is the one of the samconfig.
    assert_eq!(environments_of_template(&result), ["sandbox"]);
}

// Summary: A template is in a limited number of environments, those that match by name before
// the others, and then the first names.
#[test]
fn a_template_is_in_a_limited_number_of_environments() {
    // Arrange: A Terraform environment, and a samconfig with 100 other environments before it.
    let mut samconfig: String = (100..200)
        .map(|number| format!("[e{number}.deploy.parameters]\n"))
        .collect();
    samconfig.push_str("[staging.deploy.parameters]\n");
    let staging = terraform("stg");

    // Act: Analyze it with a template.
    let result = analyze_files(&[
        ("infra/envs/staging/main.tf", &staging),
        ("app/samconfig.toml", &samconfig),
        (
            "app/template.yaml",
            "Resources:\n  F:\n    Type: AWS::Serverless::Function\n",
        ),
    ]);

    // Assert: The template is in staging and in the first 63 of the others.
    let mut found = environments_of_template(&result);
    found.sort_unstable();
    let mut expected: Vec<String> = (100..163).map(|number| format!("e{number}")).collect();
    expected.push("staging".to_string());
    assert_eq!(found, expected);
}

// Summary: A large template is in fewer environments.
#[test]
fn a_large_template_is_in_fewer_environments() {
    // Arrange: A template of 10,000 mappings and a samconfig with 64 environments.
    let samconfig: String = (100..164)
        .map(|number| format!("[e{number}.deploy.parameters]\n"))
        .collect();
    let mappings: String = (0..10_000)
        .map(|number| format!("  M{number}: {{a: {{b: c}}}}\n"))
        .collect();
    let template =
        format!("Resources:\n  F:\n    Type: AWS::Serverless::Function\nMappings:\n{mappings}");

    // Act: Analyze them.
    let result = analyze_files(&[
        ("app/samconfig.toml", &samconfig),
        ("app/template.yaml", &template),
    ]);

    // Assert: There are fewer diagrams than environments, and at least one.
    assert!((1..10).contains(&result.diagrams.len()));
}

// Summary: The samconfig next to a template gives its default values before another one.
#[test]
fn the_samconfig_next_to_a_template_gives_its_default() {
    // Arrange: A samconfig next to the template and one elsewhere that names the template.
    let own = "[default.deploy.parameters]\nparameter_overrides = \"Env=stg\"\n";
    let other = "[default.deploy.parameters]\ntemplate_file = \"../app/template.yaml\"\n\
                 parameter_overrides = \"Env=prd\"\n";
    let staging = terraform("stg");
    for directory in ["tools", "aaa"] {
        // Act: Analyze them, with the other samconfig before and after the own one.
        let path = format!("{directory}/samconfig.toml");
        let result = analyze_files(&[
            ("infra/envs/staging/main.tf", &staging),
            ("app/samconfig.toml", own),
            (&path, other),
            ("app/template.yaml", WORKER),
        ]);

        // Assert: The template reads the bucket of the own values.
        assert_eq!(
            environments_of_template(&result),
            ["staging"],
            "{directory}"
        );
    }
}

/// A function that reads the bucket of the parameter `Bucket` and the second of `Buckets`.
const PICKER: &str = "Parameters:
  Env: {Type: String}
  Bucket: {Type: String}
  Buckets: {Type: CommaDelimitedList}
Resources:
  Reader:
    Type: AWS::Serverless::Function
    Properties:
      Policies:
        - S3ReadPolicy:
            BucketName: !Ref Bucket
        - S3ReadPolicy:
            BucketName: !Select [1, !Ref Buckets]
  A: {Type: AWS::S3::Bucket, Properties: {BucketName: a-files}}
  B: {Type: AWS::S3::Bucket, Properties: {BucketName: b-files}}
  Spaced: {Type: AWS::S3::Bucket, Properties: {BucketName: spaced files}}
";

/// The dependencies of the template of `directory` by environment, with its logical IDs and lines.
fn short_by_environment(result: &Architecture, directory: &str) -> Vec<String> {
    by_environment(result)
        .iter()
        .map(|dependency| {
            dependency
                .replace(&format!("{directory}:template.yaml/"), "")
                .replace(&format!("{directory}/template.yaml:"), "")
        })
        .collect()
}

// Summary: The environments of a samconfig, and the values that each uses, follow the names, the
// variable defaults and the path.
#[test]
fn the_environment_of_the_values_is_decided_in_order() {
    let staging = terraform("stg");
    let pull_request = terraform("pr");
    let shared = terraform("shared");
    let task = r#"{"family": "api", "containerDefinitions": []}"#;
    let staging_root = ("infra/envs/staging/main.tf", staging.as_str());
    let pull_request_root = ("infra/envs/pullrequest/main.tf", pull_request.as_str());
    let section = |name: &str, values: &str| {
        format!("[{name}.deploy.parameters]\nparameter_overrides = \"{values}\"\n")
    };
    let cases = [
        (
            "the first name of those that share a value",
            vec![pull_request_root],
            "app",
            section("pr02", "Env=pr Bucket=b-files") + &section("pr01", "Env=pr Bucket=a-files"),
            "pullrequest: Reader -> A | IamPolicy 11",
        ),
        (
            "a name before a value",
            vec![staging_root],
            "app",
            section("aaa", "Env=stg Bucket=a-files") + &section("staging", "Bucket=b-files"),
            "staging: Reader -> B | IamPolicy 11",
        ),
        (
            "stg for the staging of Terraform",
            vec![staging_root],
            "app",
            section("stg", "Bucket=a-files"),
            "staging: Reader -> A | IamPolicy 11",
        ),
        (
            "stg for the staging of a task definition",
            vec![("ecs/staging/taskdef.json", task)],
            "app",
            section("stg", "Bucket=a-files"),
            "staging: Reader -> A | IamPolicy 11",
        ),
        (
            "default beside another environment",
            vec![],
            "app",
            section("default", "Bucket=a-files") + &section("sandbox", "Bucket=b-files"),
            "sandbox: Reader -> B | IamPolicy 11",
        ),
        (
            "default alone",
            vec![],
            "app/envs/production",
            section("default", "Bucket=a-files"),
            "production: Reader -> A | IamPolicy 11",
        ),
        (
            "a samconfig before the path",
            vec![],
            "app/envs/production",
            section("sandbox", "Bucket=b-files"),
            "sandbox: Reader -> B | IamPolicy 11",
        ),
        (
            "a variable default of two environments",
            vec![
                ("infra/envs/staging/main.tf", shared.as_str()),
                ("infra/envs/production/main.tf", shared.as_str()),
            ],
            "app",
            section("sandbox", "Env=shared Bucket=a-files"),
            "sandbox: Reader -> A | IamPolicy 11",
        ),
    ];
    for (name, mut files, directory, samconfig, expected) in cases {
        // Arrange: The roots of the case, the template and its samconfig.
        let paths = [
            format!("{directory}/template.yaml"),
            format!("{directory}/samconfig.toml"),
        ];
        files.push((&paths[0], PICKER));
        files.push((&paths[1], &samconfig));

        // Act: Analyze them.
        let result = analyze_files(&files);

        // Assert: The one dependency is that of the values and the environment of the case.
        assert_eq!(
            short_by_environment(&result, directory),
            [expected],
            "{name}"
        );
    }
}

// Summary: Each way of writing a samconfig gives its values to the template that it is for.
#[test]
fn samconfig_values_are_read_as_written() {
    let deploy = |overrides: &str| {
        format!("[sandbox.deploy.parameters]\nparameter_overrides = {overrides}\n")
    };
    let global = "[sandbox.global.parameters]\nparameter_overrides = \"Bucket=a-files\"\n";
    let a = "sandbox: Reader -> A | IamPolicy 11";
    let b = "sandbox: Reader -> B | IamPolicy 11";
    let spaced = "sandbox: Reader -> Spaced | IamPolicy 11";
    let cases = [
        (
            "global beside an empty deploy",
            format!("{global}[sandbox.deploy.parameters]\n"),
            a,
        ),
        ("global alone", global.to_string(), a),
        (
            "deploy over global",
            format!("{global}{}", deploy("\"Bucket=b-files\"")),
            b,
        ),
        (
            "global beside other keys of deploy",
            format!("{global}[sandbox.deploy.parameters]\nregion = \"r\"\n"),
            a,
        ),
        ("a list", deploy("[\"Env=x\", \"Bucket=b-files\"]"), b),
        (
            "ParameterKey",
            deploy("\"ParameterKey=Bucket,ParameterValue=b-files\""),
            b,
        ),
        ("a table", deploy("{ Bucket = \"b-files\" }"), b),
        (
            "a list in a table",
            deploy("{ Buckets = [\"a-files\", \"b-files\"] }"),
            "sandbox: Reader -> B | IamPolicy 13",
        ),
        ("quotes", deploy("'Bucket=\"b-files\"'"), b),
        (
            "a space in quotes",
            deploy("'Bucket=\"spaced files\"'"),
            spaced,
        ),
        (
            "an escaped space",
            deploy("'Bucket=spaced\\ files'"),
            spaced,
        ),
    ];
    for (name, samconfig, expected) in cases {
        // Act: Analyze the template with the samconfig.
        let result = analyze_files(&[
            ("app/samconfig.toml", &samconfig),
            ("app/template.yaml", PICKER),
        ]);

        // Assert: The dependency is that of the value.
        assert_eq!(short_by_environment(&result, "app"), [expected], "{name}");
    }
}

// Summary: A file of values and a command other than deploy or global give nothing.
#[test]
fn values_that_are_not_for_deploy_are_not_read() {
    // Arrange: A file reference with a space before a pair, and a command of build.
    let template = PICKER.replace(
        "Bucket: {Type: String}",
        "Bucket: {Type: String, Default: a-files}",
    );
    let samconfig = "[sandbox.deploy.parameters]\n\
                     parameter_overrides = \"file://values of Bucket=b-files\"\n\
                     [other.build.parameters]\nparameter_overrides = \"Bucket=b-files\"\n";

    // Act: Analyze them.
    let result = analyze_files(&[
        ("app/samconfig.toml", samconfig),
        ("app/template.yaml", &template),
    ]);

    // Assert: There is the one environment of deploy, with the default.
    assert_eq!(
        short_by_environment(&result, "app"),
        ["sandbox: Reader -> A | IamPolicy 11"]
    );
    assert_eq!(environments_of_template(&result), ["sandbox"]);
}

// Summary: A samconfig is for the template that it names, or else for the first default template
// of its directory.
#[test]
fn a_samconfig_is_for_its_template() {
    let function = "Resources:\n  F:\n    Type: AWS::Serverless::Function\n";
    let named = |path: &str| format!("[sandbox.deploy.parameters]\ntemplate_file = \"{path}\"\n");
    let unnamed = "[sandbox.deploy.parameters]\n";
    let cases = [
        (
            "another file than the default",
            "app/samconfig.toml",
            named("other.template.yaml"),
            &["app/other.template.yaml", "app/template.yaml"][..],
            &[
                "sandbox: app:other.template.yaml/F",
                "-: app:template.yaml/F",
            ][..],
        ),
        (
            "a file of another directory",
            "deploy/samconfig.toml",
            named("../app/template.yaml"),
            &["app/template.yaml"],
            &["sandbox: app:template.yaml/F"],
        ),
        (
            "the first default",
            "app/samconfig.toml",
            unnamed.to_string(),
            &["app/template.yaml", "app/template.yml"],
            &["sandbox: app:template.yaml/F", "-: app:template.yml/F"],
        ),
        (
            "no file beside the default",
            "app/samconfig.toml",
            unnamed.to_string(),
            &["app/other.template.yaml", "app/template.yaml"],
            &[
                "-: app:other.template.yaml/F",
                "sandbox: app:template.yaml/F",
            ],
        ),
        (
            "template.yml",
            "app/samconfig.toml",
            unnamed.to_string(),
            &["app/template.yml"],
            &["sandbox: app:template.yml/F"],
        ),
    ];
    for (name, path, samconfig, templates, expected) in cases {
        // Arrange: The templates and the samconfig of the case.
        let mut files = vec![(path, samconfig.as_str())];
        files.extend(templates.iter().map(|&template| (template, function)));

        // Act: Analyze them.
        let result = analyze_files(&files);

        // Assert: Each template is in its environment.
        assert_eq!(components_by_environment(&result), expected, "{name}");
    }
}

fn components_by_environment(result: &Architecture) -> Vec<String> {
    let mut found: Vec<String> = result
        .diagrams
        .iter()
        .flat_map(|diagram| {
            let environment = diagram.environment.as_deref().unwrap_or("-");
            diagram
                .components
                .iter()
                .map(move |component| format!("{environment}: {}", component.id))
        })
        .collect();
    found.sort_by_key(|found| found.split_once(' ').map(|(_, id)| id.to_string()));
    found
}

// Summary: Of the samconfig files of one directory, the first of TOML, YAML and YML is read.
#[test]
fn one_samconfig_of_a_directory_is_read() {
    let toml = "[from_toml.deploy.parameters]\n";
    let yaml = "from_yaml:\n  deploy:\n    parameters: {}\n";
    let yml = "from_yml:\n  deploy:\n    parameters: {}\n";
    let cases: &[(&[(&str, &str)], &str)] = &[
        (
            &[
                ("app/samconfig.yml", yml),
                ("app/samconfig.yaml", yaml),
                ("app/samconfig.toml", toml),
            ],
            "from_toml",
        ),
        (
            &[("app/samconfig.yml", yml), ("app/samconfig.yaml", yaml)],
            "from_yaml",
        ),
        (&[("app/samconfig.yml", yml)], "from_yml"),
    ];
    for &(configurations, expected) in cases {
        // Arrange: A template and the files of the case.
        let mut files = configurations.to_vec();
        files.push((
            "app/template.yaml",
            "Resources:\n  F:\n    Type: AWS::Serverless::Function\n",
        ));

        // Act: Analyze them.
        let result = analyze_files(&files);

        // Assert: The environment is the one of the file that is read.
        assert_eq!(environments_of_template(&result), [expected], "{expected}");
    }
}

// Summary: Without a samconfig, only dependencies between a template and the rest choose its
// environments, in either direction and all of them.
#[test]
fn dependencies_with_the_rest_choose_the_environments() {
    let inside = "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Environment: {Variables: {QUEUE: !Ref Q}}
  Q: {Type: AWS::SQS::Queue}
";
    let called = "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties: {FunctionName: shop-worker}
";
    let reads_both = "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Policies:
        - S3ReadPolicy: {BucketName: shop-stg-files}
        - S3ReadPolicy: {BucketName: shop-prd-files}
";
    let caller = format!(
        r#"{}resource "aws_lambda_event_source_mapping" "worker" {{
  event_source_arn = aws_sqs_queue.jobs.arn
  function_name    = "arn:aws:lambda:ap-northeast-1:123456789012:function:shop-worker"
}}
"#,
        terraform("stg")
    );
    let (staging, production) = (terraform("stg"), terraform("prd"));
    let cases: &[(&str, &str, &str, &[&str])] = &[
        ("inside the template", inside, &staging, &["-"]),
        ("from outside", called, &caller, &["staging"]),
        (
            "with two environments",
            reads_both,
            &staging,
            &["production", "staging"],
        ),
    ];
    for &(name, template, staging, expected) in cases {
        // Act: Analyze the template with two environments.
        let result = analyze_files(&[
            ("infra/envs/staging/main.tf", staging),
            ("infra/envs/production/main.tf", &production),
            ("app/template.yaml", template),
        ]);

        // Assert: The template is in the diagrams of the case.
        let mut found = environments_of_template(&result);
        found.sort_unstable();
        assert_eq!(found, expected, "{name}");
    }
}

// Summary: No value of a samconfig is in the result, whether the file has a syntax error or not.
#[test]
fn values_of_a_samconfig_are_not_in_the_result() {
    let template = "Parameters:
  Secret: {Type: String, NoEcho: true}
  Name: {Type: String}
  Path: {Type: 'AWS::SSM::Parameter::Value<String>'}
  List: {Type: CommaDelimitedList}
Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      FunctionName: !Ref Name
      Environment:
        Variables:
          A: !Ref Secret
          B: !Ref Path
          C: !Sub '${Name}-{{resolve:ssm:${Name}}}'
          D: !Select [0, !Ref List]
";
    let values = "[sandbox.deploy.parameters]\n\
                  parameter_overrides = \"Secret=MARK1 Name=MARK2 Path=/MARK3 List=MARK4\"\n";
    let cases = [
        ("valid", values.to_string(), 0),
        (
            "an open string",
            "[sandbox.deploy.parameters]\nparameter_overrides = \"Secret=MARK1\n".to_string(),
            1,
        ),
        (
            "a repeated key",
            format!("{values}parameter_overrides = \"Secret=MARK1\"\n"),
            1,
        ),
        (
            "a broken line after the values",
            format!("{values}MARK2\n"),
            1,
        ),
    ];
    for (name, samconfig, problems) in cases {
        // Act: Analyze the template with the samconfig.
        let result = analyze_files(&[
            ("app/samconfig.toml", &samconfig),
            ("app/template.yaml", template),
        ]);

        // Assert: The result has the problems of the case and no value.
        assert_eq!(result.problems.len(), problems, "{name}");
        assert!(!format!("{result:?}").contains("MARK"), "{name}");
    }
}

// Summary: A template over the written limit has no dependencies, whether its resources, merges of
// Globals, events, connectors or the templates before it use up the limit.
#[test]
fn the_written_limit_counts_all_that_is_written() {
    let function = "Resources:
  Q: {Type: AWS::SQS::Queue}
  F:
    Type: AWS::Serverless::Function
    Properties:
      Environment: {Variables: {QUEUE: !Ref Q}}
      DeploymentPreference: {Type: AllAtOnce}
";
    let resource = format!(
        "{function}  R{}: {{Type: AWS::SQS::Queue}}\n",
        "r".repeat(800)
    );
    let preferences: String = (0..800).map(|number| format!("k{number}: x, ")).collect();
    let merged =
        format!("Globals: {{Function: {{DeploymentPreference: {{{preferences}}}}}}}\n{function}");
    let padded = format!("{function}      Description: {}\n", "d".repeat(400));
    let long = "e".repeat(800);
    let function_event = format!("{function}      Events: {{{long}: {{Type: Other}}}}\n");
    let machine_event = format!(
        "{function}  M:\n    Type: AWS::Serverless::StateMachine\n    \
         Properties: {{Events: {{{long}: {{Type: Other}}}}}}\n"
    );
    let connector = format!(
        "{function}    Connectors:\n      {long}: {{Properties: {{Destination: {{Id: Q}}}}}}\n"
    );
    let reference =
        |directory: &str| format!("{directory}:template.yaml/F -> {directory}:template.yaml/Q");
    let cases = [
        ("within the limit", vec![function], vec![reference("a")]),
        ("a resource", vec![resource.as_str()], vec![]),
        ("a merge of Globals", vec![merged.as_str()], vec![]),
        (
            "one long template",
            vec![padded.as_str()],
            vec![reference("a")],
        ),
        (
            "two long templates",
            vec![padded.as_str(), padded.as_str()],
            vec![reference("a")],
        ),
        (
            "an event of a function",
            vec![function_event.as_str()],
            vec![],
        ),
        (
            "an event of a state machine",
            vec![machine_event.as_str()],
            vec![],
        ),
        ("a connector", vec![connector.as_str()], vec![]),
    ];
    for (name, templates, expected) in cases {
        // Arrange: The templates of the case, in directories in order.
        let files: Vec<SourceFile<'_>> = ["a/template.yaml", "b/template.yaml"]
            .iter()
            .zip(&templates)
            .map(|(path, text)| SourceFile {
                path: Path::new(path),
                text,
            })
            .collect();

        // Act: Analyze them with room for one long template.
        let result = analyze_limited(&files, MAX_WORK_PER_ANALYSIS, 700);

        // Assert: The dependencies are those of the templates within the limit.
        let found: Vec<String> = super::dependencies(&result)
            .iter()
            .filter_map(|dependency| dependency.split(" | ").next().map(str::to_string))
            .collect();
        assert_eq!(found, expected, "{name}");
    }
}

// Summary: An environment of the path takes the spelling that Terraform has.
#[test]
fn an_environment_of_the_path_takes_the_spelling_of_terraform() {
    // Arrange: A Terraform environment of `staging` and a template under a directory of `stg`.
    let staging = terraform("stg");

    // Act: Analyze them.
    let result = analyze_files(&[
        ("infra/envs/staging/main.tf", &staging),
        (
            "app/envs/stg/template.yaml",
            "Resources:\n  F:\n    Type: AWS::Serverless::Function\n",
        ),
    ]);

    // Assert: There is one diagram, that of staging.
    let found: Vec<Option<&str>> = result
        .diagrams
        .iter()
        .map(|diagram| diagram.environment.as_deref())
        .collect();
    assert_eq!(found, [Some("staging")]);
}
