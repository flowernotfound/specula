use std::path::{Path, PathBuf};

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

// Summary: Each way of writing a use in a template is a dependency from its line, and what SAM
// ignores is none.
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
        (
            "a reference in a function without a conversion",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Environment:
        Variables:
          A: !Base64 {Ref: Q}
  Q: {Type: AWS::SQS::Queue}
",
            &["F -> Q | Reference 7"],
        ),
        (
            "an alias of a function and the API and role that SAM makes",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Events:
        A:
          Type: Api
  G:
    Type: AWS::Lambda::Function
    Properties:
      Environment:
        Variables:
          ALIAS: !Ref F.Alias
          API: !Ref ServerlessRestApi
  P:
    Type: AWS::IAM::Policy
    Properties:
      Roles: [!Ref FRole]
      PolicyDocument:
        Statement:
          - {Effect: Allow, Action: sqs:SendMessage, Resource: !GetAtt Q.Arn}
  Q: {Type: AWS::SQS::Queue}
",
            &[
                "F -> Q | IamPolicy 21",
                "G -> F | Reference 13",
                "G -> ServerlessRestApi | Reference 14",
                "ServerlessRestApi -> F | Routing 6",
            ],
        ),
        (
            "variables and definitions keep the case of their keys",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Environment:
        Variables:
          TargetGroupArn: !Ref Q
  M:
    Type: AWS::Serverless::StateMachine
    Properties:
      Definition:
        States:
          A:
            Parameters:
              TargetGroupArn: !GetAtt R.Arn
  Q: {Type: AWS::SQS::Queue}
  R: {Type: AWS::SQS::Queue}
",
            &["F -> Q | Reference 7", "M -> R | Reference 15"],
        ),
        (
            "DocumentDB and IoT rule events",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Events:
        A:
          Type: DocumentDB
          Properties:
            Cluster: !GetAtt C.Arn
        Sensor:
          Type: IoTRule
  C: {Type: AWS::DocDB::DBCluster}
",
            &["C -> F | Trigger 9", "FSensor -> F | Reference 10"],
        ),
        (
            "an SNS event that turns its queue off",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Events:
        A:
          Type: SNS
          Properties:
            Topic: !Ref T
            SqsSubscription: false
  T: {Type: AWS::SNS::Topic}
",
            &["T -> F | Trigger 9"],
        ),
        (
            "two functions of one user pool",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Events:
        A:
          Type: Cognito
          Properties: {UserPool: !Ref P, Trigger: PreSignUp}
  G:
    Type: AWS::Serverless::Function
    Properties:
      Events:
        A:
          Type: Cognito
          Properties: {UserPool: !Ref P, Trigger: PostConfirmation}
  P: {Type: AWS::Cognito::UserPool}
",
            &["P -> F | Reference 8", "P -> G | Reference 15"],
        ),
        (
            "policies as an ARN of the template and under a condition",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Policies:
        - !Ref Managed
        - !If
          - c
          - SQSSendMessagePolicy:
              QueueName: !GetAtt Q2.QueueName
          - SQSSendMessagePolicy:
              QueueName: !GetAtt Q3.QueueName
  Managed:
    Type: AWS::IAM::ManagedPolicy
    Properties:
      PolicyDocument:
        Statement:
          - {Effect: Allow, Action: sqs:SendMessage, Resource: !GetAtt Q1.Arn}
  Q1: {Type: AWS::SQS::Queue}
  Q2: {Type: AWS::SQS::Queue}
  Q3: {Type: AWS::SQS::Queue}
",
            &[
                "F -> Q1 | IamPolicy 18",
                "F -> Q2 | IamPolicy 10",
                "F -> Q3 | IamPolicy 12",
            ],
        ),
        (
            "policies that are one document",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Policies:
        Statement:
          - {Effect: Allow, Action: sqs:SendMessage, Resource: !GetAtt Q.Arn}
  Q: {Type: AWS::SQS::Queue}
",
            &["F -> Q | IamPolicy 7"],
        ),
        (
            "policies and roles of state machines",
            "Resources:
  M:
    Type: AWS::Serverless::StateMachine
    Properties:
      Policies:
        - SQSSendMessagePolicy:
            QueueName: !GetAtt Q.QueueName
  N:
    Type: AWS::Serverless::StateMachine
    Properties:
      Role: !GetAtt R.Arn
      Policies:
        - SQSSendMessagePolicy:
            QueueName: !GetAtt Q.QueueName
  R:
    Type: AWS::IAM::Role
    Properties:
      Policies:
        - PolicyName: inline
          PolicyDocument:
            Statement:
              - {Effect: Allow, Action: sns:Publish, Resource: !Ref T}
  Q: {Type: AWS::SQS::Queue}
  T: {Type: AWS::SNS::Topic}
",
            &["M -> Q | IamPolicy 7", "N -> T | IamPolicy 22"],
        ),
        (
            "networks of both kinds of function",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      VpcConfig:
        SecurityGroupIds: [!Ref SamGroup]
  G:
    Type: AWS::Lambda::Function
    Properties:
      VpcConfig:
        SecurityGroupIds: [!Ref PlainGroup]
  Db:
    Type: AWS::RDS::DBCluster
    Properties:
      VpcSecurityGroupIds: [!Ref DbGroup]
  DbGroup: {Type: AWS::EC2::SecurityGroup}
  FromSam:
    Type: AWS::EC2::SecurityGroupIngress
    Properties:
      GroupId: !Ref DbGroup
      SourceSecurityGroupId: !Ref SamGroup
  FromPlain:
    Type: AWS::EC2::SecurityGroupIngress
    Properties:
      GroupId: !Ref DbGroup
      SourceSecurityGroupId: !Ref PlainGroup
  SamGroup: {Type: AWS::EC2::SecurityGroup}
  PlainGroup: {Type: AWS::EC2::SecurityGroup}
",
            &["F -> Db | SecurityGroup 21", "G -> Db | SecurityGroup 26"],
        ),
        (
            "a connector to an ARN and a notification of a topic",
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Connectors:
      Write:
        Properties:
          Destination:
            Type: AWS::SQS::Queue
            Arn: !GetAtt Q.Arn
          Permissions: [Write]
  B:
    Type: AWS::S3::Bucket
    Properties:
      NotificationConfiguration:
        TopicConfigurations:
          - Topic: !Ref T
  Q: {Type: AWS::SQS::Queue}
  T: {Type: AWS::SNS::Topic}
",
            &["B -> T | Trigger 16", "F -> Q | IamPolicy 9"],
        ),
        (
            "code of a function is not read",
            "Resources:
  F:
    Type: AWS::Lambda::Function
    Properties:
      Code:
        ZipFile: !Sub 'send(${Unread})'
      Environment:
        Variables:
          A: !Ref Q
  Q: {Type: AWS::SQS::Queue}
  Unread: {Type: AWS::SQS::Queue}
",
            &["F -> Q | Reference 9"],
        ),
        (
            "methods of an API and a schedule",
            "Resources:
  Api: {Type: AWS::ApiGateway::RestApi}
  Call:
    Type: AWS::ApiGateway::Method
    Properties:
      RestApiId: !Ref Api
      Integration:
        Uri: !Sub 'arn:aws:apigateway:r:lambda:path/${F.Arn}/invocations'
  Start:
    Type: AWS::ApiGateway::Method
    Properties:
      RestApiId: !Ref Api
      Integration:
        RequestTemplates:
          application/json: !Sub '${M}'
  Nightly:
    Type: AWS::Scheduler::Schedule
    Properties:
      Target:
        Arn: !GetAtt F.Arn
  F: {Type: AWS::Lambda::Function}
  M: {Type: AWS::StepFunctions::StateMachine}
",
            &[
                "Api -> F | Routing 8",
                "Api -> M | Routing 15",
                "Nightly -> F | Reference 20",
            ],
        ),
        (
            "a managed policy that names its roles",
            "Resources:
  F:
    Type: AWS::Lambda::Function
    Properties:
      Role: !GetAtt R.Arn
  R: {Type: AWS::IAM::Role}
  P:
    Type: AWS::IAM::ManagedPolicy
    Properties:
      Roles: [!Ref R]
      PolicyDocument:
        Statement:
          - {Effect: Allow, Action: sqs:SendMessage, Resource: !GetAtt Q.Arn}
  Q: {Type: AWS::SQS::Queue}
",
            &["F -> Q | IamPolicy 13"],
        ),
        (
            "data sources of AppSync",
            "Resources:
  Api: {Type: AWS::AppSync::GraphQLApi}
  ByFunction:
    Type: AWS::AppSync::DataSource
    Properties:
      ApiId: !GetAtt Api.ApiId
      LambdaConfig:
        LambdaFunctionArn: !GetAtt F.Arn
  ByTable:
    Type: AWS::AppSync::DataSource
    Properties:
      ApiId: !Ref Api
      DynamoDBConfig:
        TableName: !Ref D
  F: {Type: AWS::Lambda::Function}
  D: {Type: AWS::DynamoDB::Table}
",
            &["Api -> D | Routing 14", "Api -> F | Routing 8"],
        ),
        (
            "a service of ECS behind a load balancer",
            "Resources:
  Balancer: {Type: AWS::ElasticLoadBalancingV2::LoadBalancer}
  Listener:
    Type: AWS::ElasticLoadBalancingV2::Listener
    Properties:
      LoadBalancerArn: !Ref Balancer
      DefaultActions:
        - TargetGroupArn: !Ref Group
  Group:
    Type: AWS::ElasticLoadBalancingV2::TargetGroup
    Properties:
      Targets:
        - Id: !Ref Server
  Server: {Type: AWS::EC2::Instance}
  Service:
    Type: AWS::ECS::Service
    Properties:
      TaskDefinition: !Ref Task
      LoadBalancers:
        - TargetGroupArn: !Ref Group
      NetworkConfiguration:
        AwsvpcConfiguration:
          SecurityGroups: [!Ref ServiceGroup]
  Task:
    Type: AWS::ECS::TaskDefinition
    Properties:
      ContainerDefinitions:
        - Name: app
          Secrets:
            - Name: QUEUE
              ValueFrom: !Ref Q
  Db:
    Type: AWS::RDS::DBCluster
    Properties:
      VpcSecurityGroupIds: [!Ref DbGroup]
  ServiceGroup: {Type: AWS::EC2::SecurityGroup}
  DbGroup:
    Type: AWS::EC2::SecurityGroup
    Properties:
      SecurityGroupIngress:
        - SourceSecurityGroupId: !Ref ServiceGroup
  Q: {Type: AWS::SQS::Queue}
",
            &[
                "Balancer -> Server | Routing 13",
                "Balancer -> Service | Routing 20",
                "Service -> Db | SecurityGroup 41",
                "Service -> Q | Reference 31",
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
    assert_eq!(component.root, Some(PathBuf::from("app")));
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

    // Assert: The one problem has the unknown type, its two uses and the line of the first.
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

// Summary: A file is a source by its extension, the words of its name or its directory, outside
// the directories of generated files.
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
        ("samconfig.yml", true),
        ("samconfig.json", false),
        ("app/template.txt", false),
        (".aws-sam/build/template.yaml", false),
        (".aws-sam/build/main.tf", false),
        (".aws-sam/build/taskdef.json", false),
        ("cdk.out/app.template.json", false),
        ("cdk.out/main.tf", false),
        ("cdk.out/ecs/taskdef.json", false),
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

// Summary: Globals and the resource merge their network, queue and destinations.
#[test]
fn globals_merge_the_network_and_the_destinations() {
    // Arrange: A function whose network, dead letter queue and destinations are in both places.
    let text = "Globals:
  Function:
    VpcConfig:
      SecurityGroupIds: [!Ref SharedGroup]
    DeadLetterQueue:
      Type: SQS
    EventInvokeConfig:
      DestinationConfig:
        OnSuccess:
          Type: SQS
          Destination: !GetAtt Done.Arn
Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      VpcConfig:
        SecurityGroupIds: [!Ref OwnGroup]
      DeadLetterQueue:
        TargetArn: !GetAtt Dead.Arn
      EventInvokeConfig:
        DestinationConfig:
          OnFailure:
            Type: SQS
            Destination: !GetAtt Failed.Arn
  Dead: {Type: AWS::SQS::Queue}
  Done: {Type: AWS::SQS::Queue}
  Failed: {Type: AWS::SQS::Queue}
  SharedGroup: {Type: AWS::EC2::SecurityGroup}
  OwnGroup: {Type: AWS::EC2::SecurityGroup}
  SharedDb:
    Type: AWS::RDS::DBCluster
    Properties:
      VpcSecurityGroupIds: [!Ref SharedDbGroup]
  OwnDb:
    Type: AWS::RDS::DBCluster
    Properties:
      VpcSecurityGroupIds: [!Ref OwnDbGroup]
  SharedDbGroup:
    Type: AWS::EC2::SecurityGroup
    Properties:
      SecurityGroupIngress:
        - SourceSecurityGroupId: !Ref SharedGroup
  OwnDbGroup:
    Type: AWS::EC2::SecurityGroup
    Properties:
      SecurityGroupIngress:
        - SourceSecurityGroupId: !Ref OwnGroup
";

    // Act: Analyze the template.
    let found = template(text);

    // Assert: The function has both groups, its own queue and both destinations.
    assert_eq!(
        found,
        [
            "F -> Dead | Reference 19",
            "F -> Done | Trigger 11",
            "F -> Failed | Trigger 24",
            "F -> OwnDb | SecurityGroup 47",
            "F -> SharedDb | SecurityGroup 42",
        ]
    );
}

// Summary: A dollar sign before an interpolation keeps the reference.
#[test]
fn dollar_signs_before_an_interpolation_keep_the_reference() {
    for sign in ["$", "$$"] {
        // Arrange: A variable with the sign before a name.
        let text = format!(
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Environment:
        Variables:
          A: !Sub '{sign}${{Q}}'
  Q: {{Type: AWS::SQS::Queue}}
"
        );

        // Act: Analyze the template.
        let found = template(&text);

        // Assert: The function refers to the queue.
        assert_eq!(found, ["F -> Q | Reference 7"], "{sign}");
    }
}

// Summary: An attribute that is not a name leaves the rest of the template as it is.
#[test]
fn an_attribute_that_is_no_name_keeps_the_template() {
    for attribute in ["", "1"] {
        // Arrange: A function with such an attribute and a reference.
        let text = format!(
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Environment:
        Variables:
          A: !GetAtt 'Q.{attribute}'
          B: !Ref R
  Q: {{Type: AWS::SQS::Queue}}
  R: {{Type: AWS::SQS::Queue}}
"
        );

        // Act: Analyze the template.
        let result = analyze_files(&[("app/template.yaml", &text)]);

        // Assert: The other reference is there without a problem.
        assert_eq!(result.problems, [], "{attribute}");
        assert_eq!(short(&result), ["F -> R | Reference 8"], "{attribute}");
    }
}

// Summary: Conditions nested in conditions keep the template.
#[test]
fn nested_conditions_keep_the_template() {
    for depth in 1..=56 {
        // Arrange: Conditions with a reference on each side, in each other.
        let text = format!(
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Environment:
        Variables:
          A: {}!Ref Q{}
  Q: {{Type: AWS::SQS::Queue}}
  R: {{Type: AWS::SQS::Queue}}
",
            "!If [c, !Ref R, ".repeat(depth),
            "]".repeat(depth)
        );

        // Act: Analyze the template.
        let result = analyze_files(&[("app/template.yaml", &text)]);

        // Assert: Both references are there without a problem.
        assert_eq!(result.problems, [], "{depth}");
        assert_eq!(
            short(&result),
            ["F -> Q | Reference 7", "F -> R | Reference 7"],
            "{depth}"
        );
    }
}

// Summary: The parameters of policy templates name the resources that they allow.
#[test]
fn policy_templates_name_what_they_allow() {
    let cases = [
        (
            "the function of a rotation",
            "AWSSecretsManagerRotationPolicy: {FunctionName: target}",
            "AWS::Lambda::Function\n    Properties: {FunctionName: target}",
            &[][..],
        ),
        (
            "a function",
            "LambdaInvokePolicy: {FunctionName: target}",
            "AWS::Lambda::Function\n    Properties: {FunctionName: target}",
            &["F -> T | IamPolicy 6"],
        ),
        (
            "a topic",
            "SNSPublishMessagePolicy: {TopicName: news}",
            "AWS::SNS::Topic\n    Properties: {TopicName: news}",
            &["F -> T | IamPolicy 6"],
        ),
        (
            "a state machine with a name",
            "StepFunctionsExecutionPolicy: {StateMachineName: flow}",
            "AWS::Serverless::StateMachine\n    Properties: {Name: flow}",
            &["F -> T | IamPolicy 6"],
        ),
        (
            "an event bus",
            "EventBridgePutEventsPolicy: {EventBusName: orders}",
            "AWS::Events::EventBus\n    Properties: {Name: orders}",
            &["F -> T | IamPolicy 6"],
        ),
        (
            "a delivery stream",
            "FirehoseWritePolicy: {DeliveryStreamName: audit}",
            "AWS::KinesisFirehose::DeliveryStream\n    Properties: {DeliveryStreamName: audit}",
            &["F -> T | IamPolicy 6"],
        ),
        (
            "a parameter",
            "SSMParameterReadPolicy: {ParameterName: settings}",
            "AWS::SQS::Queue\n  Held:\n    Type: AWS::SSM::Parameter\n    \
             Properties: {Name: settings, Value: !GetAtt T.Arn}",
            &["F -> T | IamPolicy 6"],
        ),
        (
            "a task definition",
            "EcsRunTaskPolicy: {TaskDefinition: job}",
            "AWS::ECS::TaskDefinition\n    Properties: {Family: job}",
            &["F -> T | IamPolicy 6"],
        ),
        (
            "a search domain",
            "ElasticsearchHttpPostPolicy: {DomainName: search}",
            "AWS::OpenSearchService::Domain\n    Properties: {DomainName: search}",
            &["F -> T | IamPolicy 6"],
        ),
        (
            "a stream to write to",
            "KinesisCrudPolicy: {StreamName: clicks}",
            "AWS::Kinesis::Stream\n    Properties: {Name: clicks}",
            &["F -> T | IamPolicy 6"],
        ),
        (
            "a queue to receive from",
            "SQSPollerPolicy: {QueueName: jobs}",
            "AWS::SQS::Queue\n    Properties: {QueueName: jobs}",
            &["T -> F | IamPolicy 6"],
        ),
        (
            "a stream to receive from",
            "KinesisStreamReadPolicy: {StreamName: clicks}",
            "AWS::Kinesis::Stream\n    Properties: {Name: clicks}",
            &["T -> F | IamPolicy 6"],
        ),
        (
            "the stream of a table",
            "DynamoDBStreamReadPolicy: {TableName: orders, StreamName: clicks}",
            "AWS::DynamoDB::Table\n    Properties: {TableName: orders}",
            &["T -> F | IamPolicy 6"],
        ),
        (
            "a stream of a table that has the name of a Kinesis stream",
            "DynamoDBStreamReadPolicy: {TableName: orders, StreamName: clicks}",
            "AWS::Kinesis::Stream\n    Properties: {Name: clicks}",
            &[],
        ),
        (
            "an identity of SES",
            "SESCrudPolicy: {IdentityName: shop.example.com}",
            "AWS::SES::EmailIdentity\n    Properties: {EmailIdentity: shop.example.com}",
            &["F -> T | IamPolicy 6"],
        ),
        (
            "a work group of Athena",
            "AthenaQueryPolicy: {WorkGroupName: reports}",
            "AWS::Athena::WorkGroup\n    Properties: {Name: reports}",
            &["F -> T | IamPolicy 6"],
        ),
    ];
    for (name, policy, target, expected) in cases {
        // Arrange: A function with the policy template and the resource that it names.
        let text = format!(
            "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Policies:
        - {policy}
  T:
    Type: {target}
"
        );

        // Act: Analyze the template.
        let found = template(&text);

        // Assert: The dependencies are those of the case.
        assert_eq!(found, expected, "{name}");
    }
}

// Summary: A list that closes at the indentation of its key is read, on the lines as written.
#[test]
fn a_closing_bracket_at_the_indentation_of_its_key_is_read() {
    // Arrange: A list and a map that close at the indentation of their keys, and a list on one line.
    let text = "Resources:
  Q:
    Type: AWS::SQS::Queue
    Properties:
      Tags: [
        \"a\"
      ]
      RedrivePolicy: {
        \"maxReceiveCount\": 1
      }
      DelaySeconds: 1
      Other: [b]
  F:
    Type: AWS::Serverless::Function
    Properties:
      Environment:
        Variables:
          QUEUE: !Ref Q
";

    // Act: Analyze the template.
    let result = analyze_files(&[("app/template.yaml", text)]);

    // Assert: The reference is on its line, without a problem.
    assert_eq!(result.problems, []);
    assert_eq!(short(&result), ["F -> Q | Reference 18"]);
}

// Summary: A text that stays broken with deeper closing brackets is reported on its first line
// with an error.
#[test]
fn a_broken_closing_bracket_is_reported_where_it_is() {
    // Arrange: A list that closes at the indentation of its key, before a list that never closes.
    let text = "Resources:
  Q:
    Type: AWS::SQS::Queue
    Properties:
      Tags: [
      ]
      Other: [
";

    // Act: Analyze the template.
    let result = analyze_files(&[("app/template.yaml", text)]);

    // Assert: The error is the one of the first closing bracket.
    assert!(
        matches!(
            result.problems.as_slice(),
            [Problem::Syntax { location, .. }] if location.line == 6
        ),
        "{:?}",
        result.problems
    );
}

// Summary: A function that starts from a consumer of a stream depends on the stream.
#[test]
fn a_consumer_of_a_stream_is_part_of_the_stream() {
    // Arrange: A stream, its consumer and a function with an event of the consumer.
    let text = "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Events:
        A:
          Type: Kinesis
          Properties:
            Stream: !GetAtt C.ConsumerARN
  K: {Type: AWS::Kinesis::Stream}
  C:
    Type: AWS::Kinesis::StreamConsumer
    Properties:
      StreamARN: !GetAtt K.Arn
";
    let terraform = r#"resource "aws_kinesis_stream" "events" {}
resource "aws_kinesis_stream_consumer" "fan" {
  stream_arn = aws_kinesis_stream.events.arn
}
resource "aws_lambda_function" "read" {}
resource "aws_lambda_event_source_mapping" "read" {
  event_source_arn = aws_kinesis_stream_consumer.fan.arn
  function_name    = aws_lambda_function.read.arn
}
"#;

    // Act: Analyze each.
    let from_template = analyze_files(&[("app/template.yaml", text)]);
    let from_terraform = analyze_files(&[("main.tf", terraform)]);

    // Assert: The stream starts the function, without a problem.
    assert_eq!(from_template.problems, []);
    assert_eq!(short(&from_template), ["K -> F | Trigger 9"]);
    assert_eq!(
        dependencies(&from_terraform),
        ["aws_kinesis_stream.events -> aws_lambda_function.read | Trigger main.tf:8"]
    );
}

// Summary: A value that a template composes names the resource that it writes, and a NoEcho value
// names none.
#[test]
fn composed_values_name_their_resource() {
    let cases = [
        (
            "Join with its delimiter",
            "!Join ['-', [orders, !Ref Env]]",
            "orders-stg",
            "ordersstg",
            &["Named"][..],
        ),
        (
            "Join without NoValue",
            "!Join ['-', [orders, !Ref 'AWS::NoValue', stg]]",
            "orders-stg",
            "orders-prd-stg",
            &["Named"],
        ),
        (
            "Select",
            "!Select [1, [a-files, b-files]]",
            "b-files",
            "a-files",
            &["Named"],
        ),
        (
            "Split",
            "!Select [1, !Split ['/', a-files/b-files]]",
            "b-files",
            "a-files",
            &["Named"],
        ),
        (
            "a list parameter with commas",
            "!Select [1, !Ref Commas]",
            "b-files",
            "a-files",
            &["Named"],
        ),
        (
            "a List type",
            "!Select [1, !Ref Typed]",
            "b-files",
            "a-files",
            &["Named"],
        ),
        (
            "the account",
            "!Sub 'shop-${AWS::AccountId}'",
            "!Sub 'shop-${AWS::AccountId}'",
            "!Sub 'shop-${AWS::Region}'",
            &["Named"],
        ),
        (
            "the region",
            "!Sub 'shop-${AWS::Region}'",
            "!Sub 'shop-${AWS::Region}'",
            "!Sub 'shop-${AWS::AccountId}'",
            &["Named"],
        ),
        (
            "a literal of Sub",
            "!Sub 'shop-${!Env}'",
            "'shop-${Env}'",
            "shop-stg",
            &["Named"],
        ),
        (
            "NoEcho written with a capital",
            "!Ref Secret",
            "a-files",
            "b-files",
            &[],
        ),
    ];
    for (name, value, named, other, expected) in cases {
        // Arrange: A function with a policy for the value, its resource and another bucket.
        let text = format!(
            "Parameters:
  Env: {{Type: String, Default: stg}}
  Commas: {{Type: CommaDelimitedList, Default: 'a-files,b-files'}}
  Typed: {{Type: 'List<String>', Default: 'a-files,b-files'}}
  Secret: {{Type: String, NoEcho: True, Default: a-files}}
Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Policies:
        - S3ReadPolicy:
            BucketName: {value}
  Named:
    Type: AWS::S3::Bucket
    Properties:
      BucketName: {named}
  Other:
    Type: AWS::S3::Bucket
    Properties:
      BucketName: {other}
"
        );

        // Act: Analyze the template.
        let found = template(&text);

        // Assert: The function depends on the buckets of the case.
        let expected: Vec<String> = expected
            .iter()
            .map(|bucket| format!("F -> {bucket} | IamPolicy 12"))
            .collect();
        assert_eq!(found, expected, "{name}");
    }
}

// Summary: The name of a queue from GetAtt is a part of a longer name.
#[test]
fn the_name_of_a_queue_composes_a_name() {
    // Arrange: A policy for a queue name with a suffix, that queue and a shorter name with the suffix.
    let text = "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Policies:
        - SQSSendMessagePolicy:
            QueueName: !Sub '${Q.QueueName}-dead'
  Q:
    Type: AWS::SQS::Queue
    Properties: {QueueName: jobs}
  Dead:
    Type: AWS::SQS::Queue
    Properties: {QueueName: jobs-dead}
  Short:
    Type: AWS::SQS::Queue
    Properties: {QueueName: x-dead}
";

    // Act: Analyze the template.
    let found = template(text);

    // Assert: The function depends on the queue with the suffix and on the one it names.
    assert_eq!(found, ["F -> Dead | IamPolicy 7", "F -> Q | IamPolicy 7"]);
}

// Summary: Parameters of SSM types and dynamic references of SSM lead through the parameter at
// their path, and references of other services lead nowhere.
#[test]
fn ssm_paths_of_a_template_lead_through_their_parameter() {
    let terraform = r#"resource "aws_sqs_queue" "jobs" {}
resource "aws_ssm_parameter" "jobs" {
  name  = "/shop/jobs_arn"
  value = aws_sqs_queue.jobs.arn
}
resource "aws_sqs_queue" "secret" {}
resource "aws_ssm_parameter" "secret" {
  name  = "secretsmanager:/shop/jobs_arn"
  value = aws_sqs_queue.secret.arn
}
"#;
    let started = &[
        "envs/staging:aws_sqs_queue.jobs -> app/envs/staging:template.yaml/F \
                     | Trigger app/envs/staging/template.yaml:11",
    ][..];
    let cases: &[(&str, &str, &[&str])] = &[
        ("a parameter of an SSM type", "!Ref Path", started),
        ("ssm", "'{{resolve:ssm:/shop/jobs_arn}}'", started),
        ("a version", "'{{resolve:ssm:/shop/jobs_arn:3}}'", started),
        (
            "ssm-secure",
            "'{{resolve:ssm-secure:/shop/jobs_arn}}'",
            started,
        ),
        (
            "another service",
            "'{{resolve:secretsmanager:/shop/jobs_arn}}'",
            &[],
        ),
    ];
    for &(name, queue, expected) in cases {
        // Arrange: A function with an event of the queue.
        let text = format!(
            "Parameters:
  Path:
    Type: AWS::SSM::Parameter::Value<String>
    Default: /shop/jobs_arn
Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Events:
        A: {{Type: SQS, Properties:
          {{Queue: {queue}}}}}
"
        );

        // Act: Analyze it with the parameters of its environment.
        let found = dependencies(&analyze_files(&[
            ("envs/staging/main.tf", terraform),
            ("app/envs/staging/template.yaml", &text),
        ]));

        // Assert: The dependencies are those of the case.
        assert_eq!(found, expected, "{name}");
    }
}

// Summary: A component has the logical ID, or the name of its event, on the line of its key, and a
// repeated ID is one component.
#[test]
fn components_have_their_names_and_lines() {
    // Arrange: An ID that starts with a digit, a schedule event and a repeated ID.
    let text = "Resources:
  1Queue:
    Type: AWS::SQS::Queue
  F:
    Type: AWS::Serverless::Function
    Properties:
      Environment:
        Variables:
          QUEUE: !Ref 1Queue
      Events:
        Nightly: {Type: Schedule}
  Twice:
    Type: AWS::SNS::Topic
  Twice:
    Type: AWS::SQS::Queue
";

    // Act: Analyze the template.
    let result = analyze_files(&[("app/template.yaml", text)]);

    // Assert: Each component has its ID, name and line.
    let found: Vec<(&str, &str, usize)> = result.diagrams[0]
        .components
        .iter()
        .map(|component| {
            (
                component.id.as_str(),
                component.name.as_str(),
                component.location.line,
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            ("app:template.yaml/1Queue", "1Queue", 2),
            ("app:template.yaml/F", "F", 4),
            ("app:template.yaml/FNightly", "Nightly", 11),
            ("app:template.yaml/Twice", "Twice", 12),
        ]
    );

    // Assert: The function refers to the queue and is started by the schedule.
    assert_eq!(
        short(&result),
        ["F -> 1Queue | Reference 9", "FNightly -> F | Trigger 11"]
    );
}

// Summary: The sections of Globals for APIs, tables and state machines apply to their resources.
#[test]
fn globals_apply_to_their_kinds_of_resource() {
    // Arrange: A reference in the section of each kind.
    let text = "Globals:
  Api:
    Variables:
      QUEUE: !Ref ForApi
  SimpleTable:
    SSESpecification:
      KMSMasterKeyId: !Ref ForTable
  StateMachine:
    DefinitionSubstitutions:
      queue: !Ref ForMachine
Resources:
  Api: {Type: AWS::Serverless::Api}
  Table: {Type: AWS::Serverless::SimpleTable}
  Machine: {Type: AWS::Serverless::StateMachine}
  ForApi: {Type: AWS::SQS::Queue}
  ForTable: {Type: AWS::SQS::Queue}
  ForMachine: {Type: AWS::SQS::Queue}
";

    // Act: Analyze the template.
    let found = template(text);

    // Assert: Each resource has the reference of its section.
    assert_eq!(
        found,
        [
            "Api -> ForApi | Reference 4",
            "Machine -> ForMachine | Reference 10",
            "Table -> ForTable | Reference 7",
        ]
    );
}

// Summary: The stack name of one template is not that of a template at another path.
#[test]
fn stack_names_of_templates_differ() {
    let sender = "Resources:
  F:
    Type: AWS::Serverless::Function
    Properties:
      Policies:
        - SQSSendMessagePolicy:
            QueueName: !Sub '${AWS::StackName}-q'
        - SNSPublishMessagePolicy:
            TopicName: news
";
    let receiver = "Resources:
  Q:
    Type: AWS::SQS::Queue
    Properties: {QueueName: !Sub '${AWS::StackName}-q'}
  T:
    Type: AWS::SNS::Topic
    Properties: {TopicName: news}
";
    for (first, second) in [("a", "b"), ("a-b", "a_b"), ("a/b", "a_b")] {
        // Arrange: A function and a queue of the same stack name expression, and a topic.
        let paths = [
            format!("{first}/template.yaml"),
            format!("{second}/template.yaml"),
        ];

        // Act: Analyze them.
        let found = dependencies(&analyze_files(&[
            (&paths[0], sender),
            (&paths[1], receiver),
        ]));

        // Assert: The function reaches the topic alone.
        assert_eq!(
            found,
            [format!(
                "{first}:template.yaml/F -> {second}:template.yaml/T \
                 | IamPolicy {first}/template.yaml:9"
            )],
            "{first} and {second}"
        );
    }
}
