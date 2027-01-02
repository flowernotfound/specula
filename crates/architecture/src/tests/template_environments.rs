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

// Summary: The diagrams of a template follow its samconfig, its path and then what it depends
// on.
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

    // Assert: The values are nowhere in the components, beyond what Terraform names.
    let template_components = format!(
        "{:?}",
        result.diagrams[0]
            .components
            .iter()
            .filter(|component| component.root == Path::new("app"))
            .collect::<Vec<_>>()
    );
    assert!(!template_components.contains("shop-stg"));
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

// Summary: Deeply nested, cyclic and large templates are analyzed to an end.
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
        "!Join ['', [".repeat(17),
        "]]".repeat(17)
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
        let found = super::dependencies(&analyze_files(&[("app/template.yaml", &text)]));

        // Assert: The dependency is there as the case says.
        assert_eq!(found.len(), expected, "{name}");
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

// Summary: A template is in a limited number of environments.
#[test]
fn a_template_is_in_a_limited_number_of_environments() {
    // Arrange: A samconfig with 100 environments.
    let samconfig: String = (100..200)
        .map(|number| format!("[e{number}.deploy.parameters]\n"))
        .collect();

    // Act: Analyze it with a template.
    let result = analyze_files(&[
        ("app/samconfig.toml", &samconfig),
        (
            "app/template.yaml",
            "Resources:\n  F:\n    Type: AWS::Serverless::Function\n",
        ),
    ]);

    // Assert: There are 64 diagrams.
    assert_eq!(result.diagrams.len(), 64);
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
