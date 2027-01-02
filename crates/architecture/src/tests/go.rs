use super::analyze_files;
use crate::{Architecture, Detail, Diagram, Role, Rule, Scope, is_source};

/// The diagram of the code as a line for each component, then one for each dependency.
fn code(result: &Architecture) -> Vec<String> {
    let Some(diagram) = result.diagrams.first() else {
        return Vec::new();
    };
    assert_eq!(diagram.scope, Scope::Code);
    lines(diagram)
}

fn lines(diagram: &Diagram) -> Vec<String> {
    let components = diagram.components.iter().map(|component| {
        let detail = match component.detail {
            Detail::Program { language, role } => format!("{language:?} {role:?}"),
            Detail::Used => "used".to_string(),
            Detail::Service(service) => service.to_string(),
        };
        let root = component
            .root
            .as_ref()
            .map_or_else(|| "-".to_string(), |root| format!("[{}]", root.display()));
        format!(
            "{} {} {:?} {detail} {root} {}:{}",
            component.id,
            component.name,
            component.kind,
            component.location.path.display(),
            component.location.line
        )
    });
    let dependencies = diagram.dependencies.iter().map(|dependency| {
        let evidence: Vec<String> = dependency
            .evidence
            .iter()
            .map(|evidence| {
                assert_eq!(evidence.rule, Rule::Library);
                let location = &evidence.location;
                format!("{}:{}", location.path.display(), location.line)
            })
            .collect();
        format!(
            "{} -> {} | {}",
            dependency.from,
            dependency.to,
            evidence.join(", ")
        )
    });
    components.chain(dependencies).collect()
}

/// Each program as its directory, name and role.
fn roles(result: &Architecture) -> Vec<(String, String, Role)> {
    result
        .diagrams
        .iter()
        .flat_map(|diagram| &diagram.components)
        .filter_map(|component| match component.detail {
            Detail::Program { role, .. } => {
                let directory = component.id.as_str().trim_end_matches(":main");
                Some((directory.to_string(), component.name.clone(), role))
            }
            _ => None,
        })
        .collect()
}

const MAIN: &str = "package main\n\nfunc main() {}\n";

// Summary: A `main` package with `func main` is a program that has the name, the ID and the
// position of its directory and the root of its module.
#[test]
fn programs_are_named_after_their_directories() {
    // Arrange: Programs at and below two modules, and a `main` package without `func main`, a
    // method named `main` and a `func main` of another package.
    let files = [
        ("go.mod", "module example.com/acme/shop/v2\n"),
        ("main.go", MAIN),
        (
            "cmd/api/main.go",
            "// Command api.\npackage main\n\nimport \"fmt\"\n\nfunc main() { fmt.Println() }\n",
        ),
        ("jobs/cmd/main.go", MAIN),
        (
            "services/billing/go.mod",
            "module example.com/acme/billing // comment\n",
        ),
        ("services/billing/cmd/main.go", MAIN),
        ("services/billing/worker/main.go", MAIN),
        ("empty/main.go", "package main\n\nfunc run() {}\n"),
        (
            "method/main.go",
            "package main\n\ntype app struct{}\n\nfunc (app) main() {}\n",
        ),
        ("library/main.go", "package library\n\nfunc main() {}\n"),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: The five programs are there.
    assert_eq!(
        code(&result),
        [
            ".:main shop Program Go Program [] main.go:3",
            "cmd/api:main api Program Go Program [] cmd/api/main.go:6",
            "jobs/cmd:main jobs Program Go Program [] jobs/cmd/main.go:3",
            "services/billing/cmd:main billing Program Go Program [services/billing] services/billing/cmd/main.go:3",
            "services/billing/worker:main worker Program Go Program [services/billing] services/billing/worker/main.go:3",
        ]
    );
}

// Summary: A `cmd` directory at the repository root is named after the module.
#[test]
fn a_root_cmd_is_named_after_the_module() {
    // Arrange: A module at the root with its program in `cmd`.
    let files = [
        ("go.mod", "module example.com/acme/mailer\n"),
        ("cmd/main.go", MAIN),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: The name is the last part of the module path.
    assert_eq!(
        code(&result),
        ["cmd:main mailer Program Go Program [] cmd/main.go:3"]
    );
}

// Summary: Tests, examples, tools and files that a build tag leaves out give no program.
#[test]
fn left_out_files_give_no_program() {
    // Arrange: A program in each left out place, beside files whose constraints can hold.
    let tagged = |constraint: &str| format!("//go:build {constraint}\n\n{MAIN}");
    let left_out = [
        "example", "examples", "sample", "samples", "test", "tests", "e2e", "hack", "tools",
        "scripts", "vendor", "testdata", ".hidden", "_old",
    ];
    let mut files: Vec<(String, String)> = left_out
        .iter()
        .map(|directory| (format!("a/{directory}/run/main.go"), MAIN.to_string()))
        .collect();
    files.push(("only_test/main_test.go".to_string(), MAIN.to_string()));
    for (name, constraint) in [
        ("ignored", "ignore"),
        ("tool", "tools"),
        ("integration", "integration && linux"),
        ("end", "(e2e)"),
        ("either", "ignore || tools"),
    ] {
        files.push((format!("{name}/main.go"), tagged(constraint)));
    }
    for (name, constraint) in [
        ("linux", "linux && amd64"),
        ("not-integration", "!integration"),
        ("one-of", "integration || windows"),
    ] {
        files.push((format!("{name}/main.go"), tagged(constraint)));
    }
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: Only the three whose constraints can hold are programs.
    assert_eq!(
        roles(&result),
        ["linux", "not-integration", "one-of"].map(|name| (
            name.to_string(),
            name.to_string(),
            Role::Program
        ))
    );

    // Assert: The files of the left out directories are not sources.
    for path in [
        "a/vendor/run/main.go",
        "a/testdata/run/main.go",
        "a/.hidden/run/main.go",
        "a/_old/run/main.go",
        "only_test/main_test.go",
        "vendor/x/go.mod",
    ] {
        assert!(!is_source(path.as_ref()), "{path}");
    }
}

// Summary: A program that starts a Lambda handler is a function, one that listens for HTTP or
// gRPC is a server, and another is a program.
#[test]
fn the_role_comes_from_the_calls() {
    let cases = [
        (
            "lambda",
            "\"github.com/aws/aws-lambda-go/lambda\"",
            "lambda.Start(nil)",
            Role::LambdaFunction,
        ),
        (
            "lambda-options",
            "\"github.com/aws/aws-lambda-go/lambda\"",
            "lambda.StartWithOptions(nil)",
            Role::LambdaFunction,
        ),
        (
            "lambda-first",
            "(\n\"net/http\"\n\"github.com/aws/aws-lambda-go/lambda\"\n)",
            "go http.ListenAndServe(\":80\", nil)\nlambda.Start(nil)",
            Role::LambdaFunction,
        ),
        (
            "http",
            "\"net/http\"",
            "http.ListenAndServe(\":80\", nil)",
            Role::Server,
        ),
        (
            "server-method",
            "\"net/http\"",
            "s := &http.Server{}\ns.ListenAndServeTLS(\"\", \"\")",
            Role::Server,
        ),
        (
            "listener",
            "\"net\"",
            "var s server\nl, _ := net.Listen(\"tcp\", \":80\")\ns.Serve(l)",
            Role::Server,
        ),
        (
            "grpc",
            "\"google.golang.org/grpc\"",
            "_ = grpc.NewServer()",
            Role::Server,
        ),
        (
            "gin",
            "\"github.com/gin-gonic/gin\"",
            "r := gin.Default()\nr.Run()",
            Role::Server,
        ),
        (
            "echo",
            "\"github.com/labstack/echo/v4\"",
            "e := echo.New()\ne.Start(\":80\")",
            Role::Server,
        ),
        (
            "fiber",
            "\"github.com/gofiber/fiber/v2\"",
            "app := fiber.New()\napp.Listen(\":80\")",
            Role::Server,
        ),
        ("client", "\"net/http\"", "http.Get(\"\")", Role::Program),
        (
            "gin-unstarted",
            "\"github.com/gin-gonic/gin\"",
            "_ = gin.New()",
            Role::Program,
        ),
        (
            "other-run",
            "\"os/exec\"",
            "exec.Command(\"ls\").Run()",
            Role::Program,
        ),
        (
            "other-serve",
            "\"fmt\"",
            "var s server\ns.Serve(nil)\ns.Start()\ns.Listen()",
            Role::Program,
        ),
        (
            "grpc-dial",
            "\"google.golang.org/grpc\"",
            "grpc.NewClient(\"\")",
            Role::Program,
        ),
    ];
    for (name, imports, body, expected) in cases {
        // Arrange: A program with the calls of the case.
        let main = format!("package main\n\nimport {imports}\n\nfunc main() {{\n{body}\n}}\n");

        // Act: Analyze it.
        let result = analyze_files(&[("app/main.go", &main)]);

        // Assert: It has the role of the case.
        assert_eq!(
            roles(&result),
            [("app".to_string(), "app".to_string(), expected)],
            "{name}"
        );
    }
}

// Summary: A program uses the libraries that the declarations it reaches refer to, at the lines
// that refer to them.
#[test]
fn only_reached_declarations_are_used() {
    // Arrange: A program that calls one function of a package, which has unused declarations, and
    // refers to a types package, monitoring libraries and STS.
    let main = r#"package main

import (
	"example.com/shop/store"
)

func main() {
	store.Save()
}
"#;
    let store = r#"package store

import (
	sqstypes "github.com/aws/aws-sdk-go-v2/service/sqs/types"
	"github.com/aws/aws-sdk-go-v2/service/cloudwatch"
	"github.com/aws/aws-sdk-go-v2/service/cloudwatchlogs"
	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/aws-sdk-go-v2/service/sns"
	"github.com/aws/aws-sdk-go-v2/service/sts"
	"github.com/getsentry/sentry-go"
	"github.com/jackc/pgx/v5/pgtype"
	"gopkg.in/DataDog/dd-trace-go.v1/ddtrace/tracer"
)

var bucket = s3.Options{}

var unused = sns.Options{}

func Save() {
	_ = sqstypes.Message{}
	_ = cloudwatch.Options{}
	_ = cloudwatchlogs.Options{}
	_ = sts.Options{}
	_ = pgtype.Text{}
	sentry.Flush(0)
	tracer.Start()
	_ = bucket
}

func Unused() {
	_ = sns.New(sns.Options{})
}
"#;
    let files = [
        ("go.mod", "module example.com/shop\n"),
        ("main.go", main),
        ("store/store.go", store),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: Only S3 is used, at the line of the reached variable.
    assert_eq!(
        code(&result),
        [
            ".:main shop Program Go Program [] main.go:7",
            "uses:s3 S3 Storage used - store/store.go:15",
            ".:main -> uses:s3 | store/store.go:15",
        ]
    );
}

// Summary: A local name hides the package and the function of the same name.
#[test]
fn local_names_hide_outer_names() {
    // Arrange: Locals and parameters named like a function that uses SNS, and like an import of SQS.
    let main = r#"package main

import "example.com/shop/run"

func main() {
	run.Run(nil)
}
"#;
    let run = r#"package run

import (
	"github.com/aws/aws-sdk-go-v2/service/sns"
	"github.com/aws/aws-sdk-go-v2/service/sqs"
)

func notify() { _ = sns.Options{} }

type options struct{ notify int }

func Run(notify func()) {
	notify()
	_ = options{notify: 1}
	sqs := sqs.Options{}
	_ = sqs.Region
}
"#;
    let files = [
        ("go.mod", "module example.com/shop\n"),
        ("main.go", main),
        ("run/run.go", run),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: Only the reference that creates the local uses SQS.
    assert_eq!(
        code(&result),
        [
            ".:main shop Program Go Program [] main.go:5",
            "uses:sqs SQS Queue used - run/run.go:15",
            ".:main -> uses:sqs | run/run.go:15",
        ]
    );
}

// Summary: Uses are found through aliases, other modules, package names that differ from their
// paths, blank and dot imports, `init`, variables and the methods of reached types.
#[test]
fn indirect_references_are_followed() {
    // Arrange: A program in one module and packages in another that it reaches in each way.
    let main = r#"package main

import (
	"example.com/shared/queue-client"
	store "example.com/shared/repo"
	. "example.com/shared/dot"
	_ "example.com/shared/side"
	_ "github.com/lib/pq"
)

func main() {
	queue.Send()
	r := store.New()
	r.Close()
	Sweep()
}
"#;
    let queue = r#"package queue

import sqsapi "github.com/aws/aws-sdk-go/service/sqs"

func Send() { sqsapi.New(nil) }
"#;
    let repo = r#"package repo

import (
	"github.com/aws/aws-sdk-go-v2/service/dynamodb"
	"gopkg.in/gomail.v2"
	"github.com/redis/go-redis/v9"
)

type Repo struct{}

func New() *Repo { return &Repo{} }

func (r *Repo) Close() {}

func (r Repo) Find() { _ = dynamodb.Options{} }

var client = redis.NewClient(nil)

var mailer = gomail.NewDialer("", 25, "", "")

func init() { _ = client }
"#;
    let side = r#"package side

import "github.com/stripe/stripe-go/v81"

func init() { stripe.Key = "" }
"#;
    let dot = r#"package dot

import "github.com/slack-go/slack"

func Sweep() { slack.New("") }

func Other() {}
"#;
    let files = [
        ("app/go.mod", "module example.com/app\n"),
        ("app/main.go", main),
        ("shared/go.mod", "module example.com/shared\n"),
        ("shared/queue-client/send.go", queue),
        ("shared/repo/repo.go", repo),
        ("shared/side/side.go", side),
        ("shared/dot/dot.go", dot),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: Everything but the unused mailer is used, and the driver at its import line.
    assert_eq!(
        code(&result),
        [
            "app:main app Program Go Program [app] app/main.go:11",
            "uses:dynamodb DynamoDB Database used - shared/repo/repo.go:15",
            "uses:postgresql PostgreSQL Database used - app/main.go:8",
            "uses:redis Redis Cache used - shared/repo/repo.go:17",
            "uses:slack Slack ExternalService used - shared/dot/dot.go:5",
            "uses:sqs SQS Queue used - shared/queue-client/send.go:5",
            "uses:stripe Stripe ExternalService used - shared/side/side.go:5",
            "app:main -> uses:dynamodb | shared/repo/repo.go:15",
            "app:main -> uses:postgresql | app/main.go:8",
            "app:main -> uses:redis | shared/repo/repo.go:17",
            "app:main -> uses:slack | shared/dot/dot.go:5",
            "app:main -> uses:sqs | shared/queue-client/send.go:5",
            "app:main -> uses:stripe | shared/side/side.go:5",
        ]
    );
}

// Summary: Programs share one component for what they use, at its first line, and each depends on
// it with its own lines.
#[test]
fn programs_share_what_they_use() {
    // Arrange: Two programs that use one database through their own lines and a shared package.
    let db = r#"package db

import "github.com/jackc/pgx/v5"

func Open() { pgx.Connect(nil, "") }
"#;
    let api = r#"package main

import "example.com/shop/db"

func main() { db.Open() }
"#;
    let batch = r#"package main

import "github.com/jackc/pgx/v5/pgxpool"

func main() {
	pgxpool.New(nil, "")
}
"#;
    let files = [
        ("go.mod", "module example.com/shop\n"),
        ("db/db.go", db),
        ("cmd/api/main.go", api),
        ("cmd/batch/main.go", batch),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: One database, and each program with its lines.
    assert_eq!(
        code(&result),
        [
            "cmd/api:main api Program Go Program [] cmd/api/main.go:5",
            "cmd/batch:main batch Program Go Program [] cmd/batch/main.go:5",
            "uses:postgresql PostgreSQL Database used - cmd/batch/main.go:6",
            "cmd/api:main -> uses:postgresql | db/db.go:5",
            "cmd/batch:main -> uses:postgresql | cmd/batch/main.go:6",
        ]
    );
}

// Summary: The diagram of the code comes before a larger diagram of an environment.
#[test]
fn the_code_comes_first() {
    // Arrange: One program beside two queues of `prod`.
    let files = [
        (
            "infra/prod/main.tf",
            "resource \"aws_sqs_queue\" \"a\" {}\nresource \"aws_sqs_queue\" \"b\" {}\n",
        ),
        ("app/main.go", MAIN),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: The code is first, then the environment with its two queues.
    let found: Vec<(Scope, usize)> = result
        .diagrams
        .iter()
        .map(|diagram| (diagram.scope.clone(), diagram.components.len()))
        .collect();
    assert_eq!(
        found,
        [
            (Scope::Code, 1),
            (Scope::Environment(Some("prod".to_string())), 2)
        ]
    );
}

// Summary: Go files without a program give no diagram of the code.
#[test]
fn no_program_gives_no_diagram() {
    // Arrange: A library that uses S3 and a program among the examples.
    let library = "package store\n\nimport \"github.com/aws/aws-sdk-go-v2/service/s3\"\n\nvar c = s3.Options{}\n";
    let files = [("store/store.go", library), ("examples/run/main.go", MAIN)];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: There is no diagram.
    assert_eq!(result.diagrams, []);
}
