use std::path::Path;

use super::{analyze_files, components, dependencies};
use crate::{Architecture, Location, Problem, is_source};

/// The dependencies with the logical IDs of `app/template.yaml` and the lines in it.
fn short(result: &Architecture) -> Vec<String> {
    dependencies(result)
        .iter()
        .map(|dependency| {
            dependency
                .replace("app:template.yaml/", "")
                .replace("app/template.yaml:", "")
        })
        .collect()
}

fn template(text: &str) -> Vec<String> {
    short(&analyze_files(&[("app/template.yaml", text)]))
}

// Summary: Each way of writing a use in a template is a dependency from its line.
#[test]
fn each_form_is_a_dependency() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            "Ref in an environment variable",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Environment:
        Variables:
          QUEUE: !Ref Q
  Q:
    Type: AWS::SQS::Queue
",
            &["F -> Q | Reference 7"],
        ),
        (
            "GetAtt as a string and as a list",
            "Resources:
  F:
    Type: AWS::Lambda::Function
    Properties:
      Environment:
        Variables:
          QUEUE: !GetAtt Q.Arn
          TOPIC:
            Fn::GetAtt: [T, TopicName]
  Q:
    Type: AWS::SQS::Queue
  T:
    Type: AWS::SNS::Topic
",
            &["F -> Q | Reference 7", "F -> T | Reference 9"],
        ),
        (
            "Sub with a name, an attribute and a map of variables",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Environment:
        Variables:
          QUEUE: !Sub 'url=${Q}'
          TOPIC: !Sub '${T.TopicName}'
          TABLE: !Sub
            - '${Name}-${!Q2}'
            - Name: !Ref D
  Q:
    Type: AWS::SQS::Queue
  Q2:
    Type: AWS::SQS::Queue
  T:
    Type: AWS::SNS::Topic
  D:
    Type: AWS::DynamoDB::Table
",
            &[
                "F -> D | Reference 9",
                "F -> Q | Reference 7",
                "F -> T | Reference 8",
            ],
        ),
        (
            "Join, If, Select and Split",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Environment:
        Variables:
          A: !Join ['-', [!Ref Q1, x]]
          B: !If [C, !Ref Q2, !Ref 'AWS::NoValue']
          C: !Select [1, !Split ['/', !GetAtt Q3.Arn]]
          E: !If [C, !Ref Q5, !Ref Q6]
  Q1: {Type: AWS::SQS::Queue}
  Q2: {Type: AWS::SQS::Queue}
  Q3: {Type: AWS::SQS::Queue}
  Q5: {Type: AWS::SQS::Queue}
  Q6: {Type: AWS::SQS::Queue}
",
            &[
                "F -> Q1 | Reference 7",
                "F -> Q2 | Reference 8",
                "F -> Q3 | Reference 9",
                "F -> Q5 | Reference 10",
                "F -> Q6 | Reference 10",
            ],
        ),
        (
            "FindInMap with a key that is not known",
            "Mappings:
  Names:
    us-east-1: {bucket: orders-east}
    us-west-2: {bucket: orders-west}
Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Policies:
        - S3ReadPolicy:
            BucketName: !FindInMap [Names, !Ref 'AWS::Region', bucket]
  East:
    Type: AWS::S3::Bucket
    Properties: {BucketName: orders-east}
  West:
    Type: AWS::S3::Bucket
    Properties: {BucketName: orders-west}
",
            &["F -> East | IamPolicy 11", "F -> West | IamPolicy 11"],
        ),
        (
            "SQS, Kinesis and DynamoDB events",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Events:
        A:
          Type: SQS
          Properties:
            Queue: !GetAtt Q.Arn
        B:
          Type: Kinesis
          Properties:
            Stream: !GetAtt K.Arn
        C:
          Type: DynamoDB
          Properties:
            Stream: !GetAtt D.StreamArn
  Q: {Type: AWS::SQS::Queue}
  K: {Type: AWS::Kinesis::Stream}
  D: {Type: AWS::Serverless::SimpleTable}
",
            &[
                "D -> F | Trigger 17",
                "K -> F | Trigger 13",
                "Q -> F | Trigger 9",
            ],
        ),
        (
            "SNS event with and without a queue",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Events:
        A:
          Type: SNS
          Properties:
            Topic: !Ref T1
        B:
          Type: SNS
          Properties:
            Topic: !Ref T2
            SqsSubscription: true
        C:
          Type: SNS
          Properties:
            Topic: !Ref T3
            SqsSubscription:
              QueueArn: !GetAtt Q.Arn
  T1: {Type: AWS::SNS::Topic}
  T2: {Type: AWS::SNS::Topic}
  T3: {Type: AWS::SNS::Topic}
  Q: {Type: AWS::SQS::Queue}
",
            &[
                "FBQueue -> F | Trigger 13",
                "Q -> F | Trigger 18",
                "T1 -> F | Trigger 9",
                "T2 -> FBQueue | Trigger 13",
                "T3 -> Q | Trigger 20",
            ],
        ),
        (
            "S3 and Cognito events",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Events:
        A:
          Type: S3
          Properties:
            Bucket: !Ref B
            Events: s3:ObjectCreated:*
        C:
          Type: Cognito
          Properties:
            UserPool: !Ref P
            Trigger: PreSignUp
  B: {Type: AWS::S3::Bucket}
  P: {Type: AWS::Cognito::UserPool}
",
            &["B -> F | Trigger 9", "P -> F | Reference 14"],
        ),
        (
            "Api and HttpApi events with and without an API",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Events:
        A:
          Type: Api
          Properties: {Path: /a, Method: get}
        B:
          Type: Api
          Properties:
            RestApiId: !Ref Own
        C:
          Type: HttpApi
        D:
          Type: HttpApi
          Properties:
            ApiId: !Ref OwnHttp
  Own: {Type: AWS::Serverless::Api}
  OwnHttp: {Type: AWS::Serverless::HttpApi}
",
            &[
                "Own -> F | Routing 12",
                "OwnHttp -> F | Routing 18",
                "ServerlessHttpApi -> F | Routing 13",
                "ServerlessRestApi -> F | Routing 6",
            ],
        ),
        (
            "schedule and rule events",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Events:
        Nightly:
          Type: Schedule
          Properties: {Schedule: rate(1 day)}
        Weekly:
          Type: ScheduleV2
        Order:
          Type: EventBridgeRule
          Properties:
            EventBusName: !Ref Bus
            Pattern: {source: [shop]}
  Bus: {Type: AWS::Events::EventBus}
",
            &[
                "Bus -> FOrder | Trigger 14",
                "FNightly -> F | Trigger 6",
                "FOrder -> F | Trigger 11",
                "FWeekly -> F | Reference 9",
            ],
        ),
        (
            "events of a state machine",
            "Resources:
  M:
    Type: AWS::Serverless::StateMachine
    Properties:
      Definition:
        States:
          A:
            Resource: !GetAtt F.Arn
      Events:
        Go:
          Type: Api
  F: {Type: AWS::Serverless::Function}
",
            &[
                "M -> F | Reference 8",
                "ServerlessRestApi -> M | Routing 10",
            ],
        ),
        (
            "inline policy and policy templates",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Policies:
        - Statement:
            - Effect: Allow
              Action: sns:Publish
              Resource: !Ref T
        - DynamoDBCrudPolicy:
            TableName: !Ref D
        - SQSPollerPolicy:
            QueueName: !GetAtt Q.QueueName
        - S3ReadPolicy:
            BucketName: orders-bucket
        - KinesisStreamReadPolicy:
            StreamName: !Ref K
  T: {Type: AWS::SNS::Topic}
  D: {Type: AWS::DynamoDB::Table}
  Q: {Type: AWS::SQS::Queue}
  B:
    Type: AWS::S3::Bucket
    Properties: {BucketName: orders-bucket}
  K: {Type: AWS::Kinesis::Stream}
",
            &[
                "F -> B | IamPolicy 15",
                "F -> D | IamPolicy 11",
                "F -> T | IamPolicy 9",
                "K -> F | IamPolicy 17",
                "Q -> F | IamPolicy 13",
            ],
        ),
        (
            "policies of a function with its own role",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Role: !GetAtt R.Arn
      Policies:
        - DynamoDBCrudPolicy:
            TableName: !Ref Unused
  R:
    Type: AWS::IAM::Role
    Properties:
      Policies:
        - PolicyName: inline
          PolicyDocument:
            Statement:
              - Effect: Allow
                Action: dynamodb:PutItem
                Resource: !GetAtt D.Arn
  P:
    Type: AWS::IAM::Policy
    Properties:
      Roles: [!Ref R]
      PolicyDocument:
        Statement:
          - Effect: Allow
            Action: sqs:SendMessage
            Resource: !GetAtt Q.Arn
  D: {Type: AWS::DynamoDB::Table}
  Q: {Type: AWS::SQS::Queue}
  Unused: {Type: AWS::DynamoDB::Table}
",
            &["F -> D | IamPolicy 18", "F -> Q | IamPolicy 27"],
        ),
        (
            "dead letter queue and destinations",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      DeadLetterQueue:
        Type: SQS
        TargetArn: !GetAtt Q.Arn
      EventInvokeConfig:
        DestinationConfig:
          OnSuccess:
            Destination: !Ref T
          OnFailure:
            Destination: !GetAtt Q2.Arn
  Q: {Type: AWS::SQS::Queue}
  Q2: {Type: AWS::SQS::Queue}
  T: {Type: AWS::SNS::Topic}
",
            &[
                "F -> Q | Reference 7",
                "F -> Q2 | Trigger 13",
                "F -> T | Trigger 11",
            ],
        ),
        (
            "connectors",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Connectors:
      Write:
        Properties:
          Destination:
            Id: D
          Permissions: [Write]
  C:
    Type: AWS::Serverless::Connector
    Properties:
      Source: {Id: Q}
      Destination: [{Id: F}]
      Permissions: [Read]
  D: {Type: AWS::DynamoDB::Table}
  Q: {Type: AWS::SQS::Queue}
",
            &["F -> D | IamPolicy 8", "Q -> F | IamPolicy 14"],
        ),
        (
            "resources of CloudFormation",
            "Resources:
  B:
    Type: AWS::S3::Bucket
    Properties:
      NotificationConfiguration:
        QueueConfigurations:
          - Queue: !GetAtt Q.Arn
  T:
    Type: AWS::SNS::Topic
    Properties:
      Subscription:
        - Protocol: sqs
          Endpoint: !GetAtt Q.Arn
  R:
    Type: AWS::Events::Rule
    Properties:
      Targets:
        - Arn: !GetAtt M.Arn
  M:
    Type: AWS::StepFunctions::StateMachine
    Properties:
      DefinitionString: !Sub '{\"Resource\": \"${F.Arn}\"}'
  Map:
    Type: AWS::Lambda::EventSourceMapping
    Properties:
      EventSourceArn: !GetAtt Q.Arn
      FunctionName: !Ref F
  F: {Type: AWS::Lambda::Function}
  Q: {Type: AWS::SQS::Queue}
",
            &[
                "B -> Q | Trigger 7",
                "M -> F | Reference 22",
                "Q -> F | Trigger 27",
                "R -> M | Trigger 18",
                "T -> Q | Trigger 13",
            ],
        ),
    ];
    for (name, text, expected) in cases {
        // Act: Analyze the template.
        let found = template(text);

        // Assert: The dependencies are those of the case.
        assert_eq!(found, *expected, "{name}");
    }
}

const SHORT_TAGS: &str = "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Environment:
        Variables:
          A: !Ref Q
          B: !Sub '${T}'
          C: !GetAtt D.Arn
          E: !Join ['', [!Ref S]]
  Q: {Type: AWS::SQS::Queue}
  T: {Type: AWS::SNS::Topic}
  D: {Type: AWS::DynamoDB::Table}
  S: {Type: AWS::S3::Bucket}
";

// Summary: Short tags, long forms and JSON give the same dependencies.
#[test]
fn every_syntax_gives_the_same_result() {
    // Arrange: The long forms of `SHORT_TAGS` in YAML and in JSON with the same lines.
    let long = SHORT_TAGS
        .replace("!Ref Q", "{Ref: Q}")
        .replace("!Sub '${T}'", "{'Fn::Sub': '${T}'}")
        .replace("!GetAtt D.Arn", "{'Fn::GetAtt': [D, Arn]}")
        .replace("!Join ['', [!Ref S]]", "{'Fn::Join': ['', [{Ref: S}]]}");
    let json = r#"{"Resources": {
"F": {
"Type": "AWS::Serverless::Function",
"Properties": {
"Environment": {
"Variables": {
"A": {"Ref": "Q"},
"B": {"Fn::Sub": "${T}"},
"C": {"Fn::GetAtt": ["D", "Arn"]},
"E": {"Fn::Join": ["", [{"Ref": "S"}]]}}}}},
"Q": {"Type": "AWS::SQS::Queue"},
"T": {"Type": "AWS::SNS::Topic"},
"D": {"Type": "AWS::DynamoDB::Table"},
"S": {"Type": "AWS::S3::Bucket"}}}
"#
    .replace('\n', "\n\t");

    // Act: Analyze each.
    let found = [
        ("app/template.yaml", SHORT_TAGS),
        ("app/template.yaml", long.as_str()),
        ("app/template.json", json.as_str()),
    ]
    .map(|file| {
        dependencies(&analyze_files(&[file]))
            .join("\n")
            .replace("template.json", "template.yaml")
            .replace("app:template.yaml/", "")
            .replace("app/template.yaml:", "")
    });

    // Assert: All are the four references of the function on lines 7 to 10 (1-based).
    let expected = "F -> D | Reference 9\nF -> Q | Reference 7\n\
                    F -> S | Reference 10\nF -> T | Reference 8";
    assert_eq!(found, [expected; 3]);
}

// Summary: Maps of Globals are merged with those of the resource, which win.
#[test]
fn globals_are_merged() {
    // Arrange: A global environment with a variable that the function overrides.
    let text = "Globals:
  Function:
    DeadLetterQueue:
      TargetArn: !GetAtt Dlq.Arn
    Environment:
      Variables:
        SHARED: !Ref Shared
        OWN: !Ref Overridden
Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Environment:
        Variables:
          OWN: !Ref Own
  Dlq: {Type: AWS::SQS::Queue}
  Shared: {Type: AWS::SQS::Queue}
  Overridden: {Type: AWS::SQS::Queue}
  Own: {Type: AWS::SQS::Queue}
";

    // Act: Analyze the template.
    let found = template(text);

    // Assert: The function uses the global queues and its own, not the overridden one.
    assert_eq!(
        found,
        [
            "F -> Dlq | Reference 4",
            "F -> Own | Reference 15",
            "F -> Shared | Reference 7",
        ]
    );
}

// Summary: A component is the logical ID in its file, on the line of the ID.
#[test]
fn a_component_is_named_by_its_logical_id() {
    // Arrange: Two templates of one directory with the same logical ID.
    let text = "Resources:
  Worker:
    Type: AWS::Serverless::Function
";

    // Act: Analyze them.
    let result = analyze_files(&[("app/template.yaml", text), ("app/batch.cfn.yaml", text)]);

    // Assert: Each has its own ID.
    assert_eq!(
        components(&result),
        ["app:batch.cfn.yaml/Worker", "app:template.yaml/Worker"]
    );

    // Assert: The name, the root and the line are those of the logical ID.
    let component = &result.diagrams[0].components[1];
    assert_eq!(component.name, "Worker");
    assert_eq!(component.root, Path::new("app"));
    assert_eq!(component.location.line, 2);
}

// Summary: Only types that are not in the table and not supplementary are problems.
#[test]
fn unknown_types_are_problems() {
    // Arrange: An unknown type twice, a supplementary type and a custom resource.
    let text = "Resources:
  A:
    Type: AWS::Nothing::Thing
  B:
    Type: AWS::Nothing::Thing
  C:
    Type: AWS::Logs::LogGroup
  D:
    Type: Custom::Thing
";

    // Act: Analyze the template.
    let result = analyze_files(&[("app/template.yaml", text)]);

    // Assert: The unknown type is counted as written, at its first use.
    assert_eq!(
        result.problems,
        [Problem::UnsupportedResource {
            resource_type: "AWS::Nothing::Thing".to_string(),
            count: 2,
            location: Location {
                path: "app/template.yaml".into(),
                line: 2,
            },
        }]
    );
}

// Summary: Templates are named like templates, and generated files are not sources.
#[test]
fn templates_and_configurations_are_sources_by_name() {
    let cases = [
        ("template.yaml", true),
        ("app/packaged-template.yml", true),
        ("app/sam.json", true),
        ("app/network.cfn.template", true),
        ("cloudformation/network.yaml", true),
        ("sam/api.json", true),
        ("samconfig.toml", true),
        ("app/samconfig.yaml", true),
        ("app/samples.yaml", false),
        ("app/openapi.yaml", false),
        ("samconfig.json", false),
        (".aws-sam/build/template.yaml", false),
        ("cdk.out/app.template.json", false),
    ];
    for (path, expected) in cases {
        // Act: Ask about the path.
        let found = is_source(Path::new(path));

        // Assert: The answer is that of the case.
        assert_eq!(found, expected, "{path}");
    }
}

// Summary: Other YAML and JSON files give no components and no problems.
#[test]
fn other_files_give_nothing() {
    // Arrange: A scaffold with actions, Helm values, an OpenAPI file, a workflow and a file
    // that names AWS types without a resource of one.
    let files = [
        ("scaffold/template.yml", "name: {{ name }}\n  - [\n"),
        ("chart/template-values.yaml", "replicas: 1\nResources: {}\n"),
        ("api/sam/openapi.yaml", "openapi: 3.0.0\npaths: {}\n"),
        (
            "ci/cloudformation/deploy.yml",
            "on: push\njobs:\n  deploy:\n    runs-on: AWS::ubuntu\n",
        ),
        (
            "doc/template.json",
            r#"{"Resources": {"A": {"Type": "Other::Thing"}}, "note": "AWS::"}"#,
        ),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: The result is empty.
    assert_eq!(result.diagrams, []);
    assert_eq!(result.problems, []);
}

// Summary: A syntax error is a problem of a file that names AWS types and of a samconfig.
#[test]
fn syntax_errors_of_templates_are_problems() {
    // Arrange: A broken template and a broken samconfig.
    let files = [
        (
            "app/template.yaml",
            "Resources:\n  A: {Type: AWS::SQS::Queue\n",
        ),
        ("app/samconfig.toml", "[stg.deploy.parameters\n"),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: Each is reported in its file.
    let paths: Vec<&Path> = result
        .problems
        .iter()
        .filter_map(|problem| match problem {
            Problem::Syntax { location, .. } => Some(location.path.as_path()),
            _ => None,
        })
        .collect();
    assert_eq!(
        paths,
        [
            Path::new("app/samconfig.toml"),
            Path::new("app/template.yaml")
        ]
    );
}
