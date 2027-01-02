use super::analyze_files;
use crate::{Architecture, Detail, Diagram, Role, Rule, Scope, is_source};

fn code_lines(result: &Architecture) -> Vec<String> {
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

fn program_directories_names_roles(result: &Architecture) -> Vec<(String, String, Role)> {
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

fn analyze_program_calling_store(store: &str) -> Architecture {
    analyze_files(&[
        ("go.mod", "module example.com/shop\n"),
        (
            "main.go",
            "package main\n\nimport \"example.com/shop/store\"\n\nfunc main() { store.Save() }\n",
        ),
        ("store/store.go", store),
    ])
}

fn lines_of_program_using(uses: &[(&str, &str, &str, usize)]) -> Vec<String> {
    let program = ".:main shop Program Go Program [] main.go:5".to_string();
    let components = uses.iter().map(|(id, name, kind, line)| {
        format!("uses:{id} {name} {kind} used - store/store.go:{line}")
    });
    let dependencies = uses
        .iter()
        .map(|(id, _, _, line)| format!(".:main -> uses:{id} | store/store.go:{line}"));
    std::iter::once(program)
        .chain(components)
        .chain(dependencies)
        .collect()
}

// Summary: A `main` package with `func main` is a program that has the name and the ID of its
// directory, the position of `func main` and the directory of its module.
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
        code_lines(&result),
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
        code_lines(&result),
        ["cmd:main mailer Program Go Program [] cmd/main.go:3"]
    );

    // Act: Analyze a program at the root without a module.
    let result = analyze_files(&[("main.go", MAIN)]);

    // Assert: It is named `main`.
    assert_eq!(
        code_lines(&result),
        [".:main main Program Go Program [] main.go:3"]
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
        program_directories_names_roles(&result),
        ["linux", "not-integration", "one-of"].map(|name| (
            name.to_string(),
            name.to_string(),
            Role::Program
        ))
    );

    // Assert: A test file, the files under `vendor`, `testdata`, `.` and `_`, and the files whose
    // names start with `.` or `_` are not sources.
    for path in [
        "a/vendor/run/main.go",
        "a/testdata/run/main.go",
        "a/.hidden/run/main.go",
        "a/_old/run/main.go",
        "a/run/_main.go",
        "a/run/.main.go",
        "only_test/main_test.go",
        "vendor/x/go.mod",
    ] {
        assert!(!is_source(path.as_ref()), "{path}");
    }
}

// Summary: A program that starts a Lambda handler is a function, one that serves requests is a
// server, and another is a program.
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
        (
            "gin-RunTLS",
            "\"github.com/gin-gonic/gin\"",
            "r := gin.New()\nr.RunTLS()",
            Role::Server,
        ),
        (
            "gin-RunUnix",
            "\"github.com/gin-gonic/gin\"",
            "r := gin.New()\nr.RunUnix()",
            Role::Server,
        ),
        (
            "gin-RunListener",
            "\"github.com/gin-gonic/gin\"",
            "r := gin.New()\nr.RunListener()",
            Role::Server,
        ),
        (
            "gin-RunFd",
            "\"github.com/gin-gonic/gin\"",
            "r := gin.New()\nr.RunFd()",
            Role::Server,
        ),
        (
            "gin-RunQUIC",
            "\"github.com/gin-gonic/gin\"",
            "r := gin.New()\nr.RunQUIC()",
            Role::Server,
        ),
        (
            "echo-StartTLS",
            "\"github.com/labstack/echo/v4\"",
            "e := echo.New()\ne.StartTLS()",
            Role::Server,
        ),
        (
            "echo-StartAutoTLS",
            "\"github.com/labstack/echo/v4\"",
            "e := echo.New()\ne.StartAutoTLS()",
            Role::Server,
        ),
        (
            "echo-StartServer",
            "\"github.com/labstack/echo/v4\"",
            "e := echo.New()\ne.StartServer()",
            Role::Server,
        ),
        (
            "echo-StartH2CServer",
            "\"github.com/labstack/echo/v4\"",
            "e := echo.New()\ne.StartH2CServer()",
            Role::Server,
        ),
        (
            "fiber-ListenTLS",
            "\"github.com/gofiber/fiber/v2\"",
            "app := fiber.New()\napp.ListenTLS()",
            Role::Server,
        ),
        (
            "fiber-ListenTLSWithCertificate",
            "\"github.com/gofiber/fiber/v2\"",
            "app := fiber.New()\napp.ListenTLSWithCertificate()",
            Role::Server,
        ),
        (
            "fiber-ListenMutualTLS",
            "\"github.com/gofiber/fiber/v2\"",
            "app := fiber.New()\napp.ListenMutualTLS()",
            Role::Server,
        ),
        (
            "fiber-ListenMutualTLSWithCertificate",
            "\"github.com/gofiber/fiber/v2\"",
            "app := fiber.New()\napp.ListenMutualTLSWithCertificate()",
            Role::Server,
        ),
        (
            "fiber-Listener",
            "\"github.com/gofiber/fiber/v2\"",
            "app := fiber.New()\napp.Listener()",
            Role::Server,
        ),
        (
            "echo-unstarted",
            "\"github.com/labstack/echo/v4\"",
            "_ = echo.New()",
            Role::Program,
        ),
        (
            "fiber-unstarted",
            "\"github.com/gofiber/fiber/v2\"",
            "_ = fiber.New()",
            Role::Program,
        ),
        (
            "http-serve",
            "\"net/http\"",
            "var s http.Server\ns.Serve(nil)",
            Role::Server,
        ),
        (
            "server-method-plain",
            "\"net/http\"",
            "s := &http.Server{}\ns.ListenAndServe()",
            Role::Server,
        ),
        (
            "http-tls",
            "\"net/http\"",
            "http.ListenAndServeTLS(\":443\", \"\", \"\", nil)",
            Role::Server,
        ),
        (
            "http-serve-listener",
            "\"net/http\"",
            "http.Serve(nil, nil)",
            Role::Server,
        ),
        (
            "other-new",
            "(\n\"net\"\n\"github.com/aws/aws-sdk-go-v2/service/s3\"\n)",
            "_ = s3.New(s3.Options{})\nvar config net.ListenConfig\nconfig.Listen()",
            Role::Program,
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
            program_directories_names_roles(&result),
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
        code_lines(&result),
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
	sqs := sqs.NewFromConfig(nil)
	_ = sqs.Options()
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
        code_lines(&result),
        [
            ".:main shop Program Go Program [] main.go:5",
            "uses:sqs SQS Queue used - run/run.go:15",
            ".:main -> uses:sqs | run/run.go:15",
        ]
    );
}

// Summary: Uses are found through aliases, other modules, package names that differ from their
// paths, blank and dot imports, `init`, variables and called methods of reached types.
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
	r.Find()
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
        code_lines(&result),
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

// Summary: The blank identifier refers to nothing, and a blank variable that only checks a type
// reaches nothing.
#[test]
fn the_blank_identifier_is_not_a_name() {
    // Arrange: A function that assigns to `_`, beside type checks and a function named `_`.
    let store = r#"package store

import (
	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/aws-sdk-go-v2/service/sns"
)

type Sink interface{ Put() }

type pointer struct{}

func (*pointer) Put() { _ = sns.Options{} }

type value struct{}

func (value) Put() { _ = sns.Options{} }

type address struct{}

func (address) Put() { _ = sns.Options{} }

type created struct{}

func (created) Put() { _ = sns.Options{} }

type converted int

func (converted) Put() { _ = sns.Options{} }

var _ Sink = (*pointer)(nil)

var _ Sink = value{}

var _ Sink = &address{}

var _ Sink = new(created)

var _ Sink = converted(0)

func _() { _ = sns.Options{} }

func Save() {
	_ = s3.Options{}
	_ = 1
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: Only what the function refers to is used.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[("s3", "S3", "Storage", 43)])
    );
}

// Summary: A blank variable whose value calls a function is run when its package is loaded.
#[test]
fn blank_variables_that_call_are_run() {
    // Arrange: Blank variables that call, beside an unused variable and a function that no call
    // runs.
    let store = r#"package store

import (
	"github.com/aws/aws-sdk-go-v2/service/dynamodb"
	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/aws-sdk-go-v2/service/ses"
	"github.com/aws/aws-sdk-go-v2/service/sns"
	"github.com/aws/aws-sdk-go-v2/service/sqs"
)

var _ = register()

func register() int {
	_ = sqs.Options{}
	return 0
}

type holder struct{ client int }

var _ = &holder{client: connect()}

func connect() int {
	_ = dynamodb.Options{}
	return 0
}

var _ = func() int {
	_ = ses.Options{}
	return 0
}()

var unused = register2()

func register2() int {
	_ = sns.Options{}
	return 0
}

var _ = func() { _ = sns.Options{} }

func Save() { _ = s3.Options{} }
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: What the calls reach is used.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[
            ("dynamodb", "DynamoDB", "Database", 23),
            ("s3", "S3", "Storage", 41),
            ("ses", "SES", "Email", 28),
            ("sqs", "SQS", "Queue", 14),
        ])
    );
}

// Summary: The parameter and result names of interface methods and function types refer to
// nothing.
#[test]
fn names_in_signatures_are_not_references() {
    // Arrange: Signatures that name a function and a variable of the package.
    let store = r#"package store

import (
	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/aws-sdk-go-v2/service/sns"
	"github.com/aws/aws-sdk-go-v2/service/sqs"
)

func topic() { _ = sns.Options{} }

var queue = sqs.Options{}

type Notifier interface {
	Notify(queue string) (topic error)
}

type Handler func(queue string) (topic error)

func Save() {
	var _ Notifier
	var _ Handler
	var _ func(queue, topic int)
	_ = s3.Options{}
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: Only what the function refers to is used.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[("s3", "S3", "Storage", 23)])
    );
}

// Summary: An import of a versioned API directory without an alias is named after the directory
// above it.
#[test]
fn api_version_directories_are_not_package_names() {
    // Arrange: Versioned Google API packages, one of which is not referred to.
    let store = r#"package store

import (
	"cloud.google.com/go/firestore/apiv1"
	"cloud.google.com/go/pubsub/v2/apiv1"
	"cloud.google.com/go/secretmanager/apiv1beta2"
	"cloud.google.com/go/spanner/apiv1"
)

func Save() {
	pubsub.NewClient(nil)
	secretmanager.NewClient(nil)
	spanner.NewClient(nil)
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: The three that are referred to are used.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[
            ("pubsub", "Pub/Sub", "Topic", 11),
            ("secret-manager", "Secret Manager", "CloudService", 12),
            ("spanner", "Spanner", "Database", 13),
        ])
    );
}

// Summary: The keys of map, array and slice literals are references, and the field names of
// struct literals are not.
#[test]
fn keys_of_maps_and_arrays_are_references() {
    // Arrange: A key of each literal type, and a field named like a variable that uses SNS.
    let store = r#"package store

import (
	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/aws-sdk-go-v2/service/ses"
	"github.com/aws/aws-sdk-go-v2/service/sns"
	"github.com/aws/aws-sdk-go-v2/service/sqs"
	"github.com/aws/aws-sdk-go-v2/service/kms"
	"github.com/aws/aws-sdk-go-v2/service/dynamodb"
	"github.com/aws/aws-sdk-go-v2/service/athena"
)

var mapKey = s3.Options{}

var arrayKey = sqs.Options{}

var sliceKey = ses.Options{}

var counted = kms.Options{}

var field = sns.Options{}

var innerKey = dynamodb.Options{}

var listedKey = athena.Options{}

type options struct{ field int }

func Save() {
	_ = map[string]int{mapKey: 1}
	_ = [2]int{arrayKey: 1}
	_ = []int{sliceKey: 1}
	_ = [...]int{counted: 1}
	_ = options{field: 1}
	_ = []options{{field: 1}}
	_ = map[string][]options{"a": {{field: 1}}}
	_ = map[string]map[string]int{"a": {innerKey: 1}}
	_ = [][]map[string]int{{{listedKey: 1}}}
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: The variables of the six keys are used.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[
            ("athena", "Athena", "DataProcessing", 25),
            ("dynamodb", "DynamoDB", "Database", 23),
            ("kms", "KMS", "CloudService", 19),
            ("s3", "S3", "Storage", 13),
            ("ses", "SES", "Email", 17),
            ("sqs", "SQS", "Queue", 15),
        ])
    );
}

// Summary: A constant without a type and a value takes those of the constant before it.
#[test]
fn constants_repeat_the_one_before() {
    // Arrange: Groups whose later constants are used, and one whose constants are not.
    let store = r#"package store

import (
	"github.com/aws/aws-sdk-go-v2/service/dynamodb"
	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/aws-sdk-go-v2/service/sns"
	"github.com/aws/aws-sdk-go-v2/service/sqs"
)

type Kind int

func (Kind) String() { _ = sqs.Options{} }

const (
	_ Kind = iota + Kind(len(s3.ServiceID))
	second
	third
)

const (
	first = len(dynamodb.ServiceID)
	other = 1
	last
)

const (
	unused = sns.ServiceID
	unusedToo
)

func Save() {
	println(third, last)
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: The type and the value of the constant before are reached.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[("s3", "S3", "Storage", 15), ("sqs", "SQS", "Queue", 12),])
    );
}

// Summary: The value of a type switch is read before its new name hides the outer one.
#[test]
fn a_type_switch_reads_the_outer_name() {
    // Arrange: Type switches that shadow a variable and an import.
    let store = r#"package store

import (
	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/aws-sdk-go-v2/service/sns"
	"github.com/aws/aws-sdk-go-v2/service/sqs"
)

var x any = sqs.Options{}

func Save() {
	switch x := x.(type) {
	case int:
		_ = x
	}
	switch s3 := s3.Value.(type) {
	case int:
		_ = s3.Options
	}
	switch sns := any(1).(type) {
	case int:
		_ = sns.Options
	}
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: The variable and the import on the right are used.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[("s3", "S3", "Storage", 16), ("sqs", "SQS", "Queue", 9),])
    );
}

// Summary: The names that `range`, `select`, a type switch and `var` declare hide the function of
// the same name.
#[test]
fn every_kind_of_local_name_hides_outer_names() {
    // Arrange: A local of each kind, named like a function that uses a service of its own.
    let store = r#"package store

import (
	"github.com/aws/aws-sdk-go-v2/service/kms"
	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/aws-sdk-go-v2/service/ses"
	"github.com/aws/aws-sdk-go-v2/service/sns"
	"github.com/aws/aws-sdk-go-v2/service/sqs"
)

func ranged() { _ = sns.Options{} }

func received() { _ = sqs.Options{} }

func switched() { _ = ses.Options{} }

func declared() { _ = kms.Options{} }

func Save(values []any, channel chan int) {
	for _, ranged := range values {
		_ = ranged
	}
	select {
	case received := <-channel:
		_ = received
	}
	switch switched := values[0].(type) {
	default:
		_ = switched
	}
	var declared int
	_ = declared
	_ = s3.Options{}
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: None of the functions is reached.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[("s3", "S3", "Storage", 33)])
    );
}

// Summary: A directory with more than one package name is a program when its `func main` has no
// build constraint, and is the other package when it has one.
#[test]
fn the_package_of_a_directory_with_several_names() {
    // Arrange: A generator beside a library, and a program beside a file of another package.
    let generator = r#"//go:build generate

package main

import "github.com/aws/aws-sdk-go-v2/service/sns"

func main() { _ = sns.Options{} }
"#;
    let store = r#"package store

import "github.com/aws/aws-sdk-go-v2/service/s3"

func Save() { _ = s3.Options{} }
"#;
    let tools = r#"package tools

import _ "github.com/aws/aws-sdk-go-v2/service/sqs"
"#;
    let files = [
        ("go.mod", "module example.com/shop\n"),
        (
            "main.go",
            "package main\n\nimport \"example.com/shop/store\"\n\nfunc main() { store.Save() }\n",
        ),
        ("store/gen.go", generator),
        ("store/store.go", store),
        ("tools.go", tools),
        ("constrained/lib.go", "package lib\n"),
        (
            "constrained/main.go",
            "//go:build linux\n\npackage main\n\nfunc main() {}\n",
        ),
        ("constrained/run.go", "package main\n"),
        ("named/lib.go", "package lib\n\nfunc main() {}\n"),
        (
            "named/main.go",
            "//go:build linux\n\npackage main\n\nfunc main() {}\n",
        ),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: One program, which uses the library.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[("s3", "S3", "Storage", 5)])
    );
}

// Summary: The module line can be written as a block.
#[test]
fn a_module_block_is_read() {
    let cases = [
        "module (\n\t// The shop.\n\t\"example.com/shop\" // comment\n)\n",
        "module(\n\texample.com/shop\n)\n",
    ];
    for module in cases {
        // Arrange: A `go.mod` whose `module` is a block.
        let files = [
            ("go.mod", module),
            (
                "main.go",
                "package main\n\nimport \"example.com/shop/store\"\n\nfunc main() { store.Save() }\n",
            ),
            (
                "store/store.go",
                "package store\n\nimport \"github.com/aws/aws-sdk-go-v2/service/s3\"\n\nfunc Save() { _ = s3.Options{} }\n",
            ),
        ];

        // Act: Analyze them.
        let result = analyze_files(&files);

        // Assert: The import leads to the package of the module.
        assert_eq!(
            code_lines(&result),
            lines_of_program_using(&[("s3", "S3", "Storage", 5)]),
            "{module}"
        );
    }
}

// Summary: A build constraint that cannot be read is taken as satisfied.
#[test]
fn an_unreadable_constraint_holds() {
    let cases = [
        ("leftover", "ignore linux"),
        ("unclosed", "(ignore"),
        ("unopened", "ignore)"),
        ("no-operand", "ignore &&"),
    ];
    for (name, constraint) in cases {
        // Arrange: A program with the constraint of the case.
        let main = format!("//go:build {constraint}\n\n{MAIN}");

        // Act: Analyze it.
        let result = analyze_files(&[("app/main.go", &main)]);

        // Assert: It is a program.
        assert_eq!(
            program_directories_names_roles(&result),
            [("app".to_string(), "app".to_string(), Role::Program)],
            "{name}"
        );
    }
}

// Summary: The module with the longest matching path is imported, and of the modules with the same
// path, that of the importing file.
#[test]
fn imports_are_matched_to_modules() {
    // Arrange: A nested module path beside a directory of the same path, and two modules of one
    // path.
    let main = |import: &str| {
        format!("package main\n\nimport \"{import}\"\n\nfunc main() {{ store.Save() }}\n")
    };
    let store = |service: &str| {
        format!(
            "package store\n\nimport \"github.com/aws/aws-sdk-go-v2/service/{service}\"\n\nfunc Save() {{ _ = {service}.Options{{}} }}\n"
        )
    };
    let files = [
        ("go.mod", "module example.com/shop\n".to_string()),
        ("main.go", main("example.com/shop/ext/store")),
        ("ext/store/store.go", store("sns")),
        ("libs/go.mod", "module example.com/shop/ext\n".to_string()),
        ("libs/store/store.go", store("s3")),
        ("a/go.mod", "module example.com/dup\n".to_string()),
        ("a/main.go", main("example.com/dup/store")),
        ("a/store/store.go", store("sqs")),
        ("b/go.mod", "module example.com/dup\n".to_string()),
        ("b/main.go", main("example.com/dup/store")),
        ("b/store/store.go", store("ses")),
    ];
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (*path, text.as_str()))
        .collect();

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: Each program uses the service of its own package.
    assert_eq!(
        code_lines(&result),
        [
            ".:main shop Program Go Program [] main.go:5",
            "a:main a Program Go Program [a] a/main.go:5",
            "b:main b Program Go Program [b] b/main.go:5",
            "uses:s3 S3 Storage used - libs/store/store.go:5",
            "uses:ses SES Email used - b/store/store.go:5",
            "uses:sqs SQS Queue used - a/store/store.go:5",
            ".:main -> uses:s3 | libs/store/store.go:5",
            "a:main -> uses:sqs | a/store/store.go:5",
            "b:main -> uses:ses | b/store/store.go:5",
        ]
    );
}

// Summary: The generated messages of Google APIs are not a use of the service.
#[test]
fn generated_messages_are_not_a_use() {
    // Arrange: A reference to messages beside a reference to a client.
    let store = r#"package store

import (
	"cloud.google.com/go/firestore/apiv1/firestorepb"
	"cloud.google.com/go/spanner"
)

func Save() {
	_ = firestorepb.Document{}
	spanner.NewClient(nil, "")
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: Only the client is used.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[("spanner", "Spanner", "Database", 10)])
    );
}

// Summary: The old and the control packages of an AWS service are the same component as the
// service.
#[test]
fn the_packages_of_one_service_are_one_component() {
    // Arrange: Two packages of each service.
    let store = r#"package store

import (
	"github.com/aws/aws-sdk-go/service/apigateway"
	"github.com/aws/aws-sdk-go-v2/service/apigatewayv2"
	"github.com/aws/aws-sdk-go-v2/service/appsync"
	"github.com/aws/aws-sdk-go-v2/service/bedrockagent"
	"github.com/aws/aws-sdk-go-v2/service/cloudwatchevents"
	"github.com/aws/aws-sdk-go-v2/service/sagemaker"
)

func Save() {
	_ = apigateway.Options{}
	_ = apigatewayv2.Options{}
	_ = appsync.Options{}
	_ = bedrockagent.Options{}
	_ = cloudwatchevents.Options{}
	_ = sagemaker.Options{}
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: Each service is one component.
    let dependencies = [
        ".:main -> uses:api-gateway | store/store.go:13, store/store.go:14",
        ".:main -> uses:appsync | store/store.go:15",
        ".:main -> uses:bedrock | store/store.go:16",
        ".:main -> uses:eventbridge | store/store.go:17",
        ".:main -> uses:sagemaker | store/store.go:18",
    ];
    let components = [
        ".:main shop Program Go Program [] main.go:5",
        "uses:api-gateway API Gateway Api used - store/store.go:13",
        "uses:appsync AppSync Api used - store/store.go:15",
        "uses:bedrock Bedrock Ai used - store/store.go:16",
        "uses:eventbridge EventBridge Event used - store/store.go:17",
        "uses:sagemaker SageMaker Ai used - store/store.go:18",
    ];
    assert_eq!(
        code_lines(&result),
        [&components[..], &dependencies[..]].concat()
    );
}

// Summary: A library is used where its function or variable is referred to or a value of its type
// is created, not where its type is only written.
#[test]
fn written_types_are_not_a_use() {
    // Arrange: Types of some services in fields, signatures and type checks, and values of others.
    let store = r#"package store

import (
	"github.com/aws/aws-sdk-go-v2/aws"
	"github.com/aws/aws-sdk-go-v2/service/dynamodb"
	"github.com/aws/aws-sdk-go-v2/service/ecs"
	"github.com/aws/aws-sdk-go-v2/service/eks"
	"github.com/aws/aws-sdk-go-v2/service/kms"
	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/aws-sdk-go-v2/service/ses"
	"github.com/aws/aws-sdk-go-v2/service/sns"
	"github.com/aws/aws-sdk-go-v2/service/sqs"
	"github.com/redis/go-redis/v9"
	"github.com/segmentio/kafka-go"
)

type Store struct {
	table  *dynamodb.Client
	topics []sns.Options
	queues map[string]sqs.Options
}

type Sender interface{ Send(*ses.Client) }

func Save(input kms.Options, value any) (*ecs.Client, error) {
	var store Store
	var sender Sender
	var client kms.Client
	_, _ = value.(*ses.Client)
	switch value.(type) {
	case sqs.Options:
	}
	_ = []sns.Options{}
	_ = s3.Options{}
	_ = &kafka.Writer{}
	_ = new(redis.Client)
	_ = []*eks.Options{{}}
	_ = aws.String("")
	return nil, nil
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: Only the services with values are used.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[
            ("eks", "EKS", "CloudService", 37),
            ("kafka", "Kafka", "Stream", 35),
            ("redis", "Redis", "Cache", 36),
            ("s3", "S3", "Storage", 34),
        ])
    );
}

// Summary: A method is reached when its type and a selection of its name are both reached, in
// either order.
#[test]
fn methods_need_their_type_and_their_name() {
    let cases = [
        ("the type first", "build()\n\tcall(nil)"),
        ("the name first", "call(nil)\n\tbuild()"),
    ];
    for (name, body) in cases {
        // Arrange: Methods that are called, taken as values, or never selected, and a selected
        // method of a type that is not reached.
        let store = format!(
            r#"package store

import (
	"github.com/aws/aws-sdk-go-v2/service/kms"
	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/aws-sdk-go-v2/service/ses"
	"github.com/aws/aws-sdk-go-v2/service/sns"
	"github.com/aws/aws-sdk-go-v2/service/sqs"
)

type repo struct{{}}

func (repo) Send() {{ _ = s3.Options{{}} }}

func (repo) Taken() {{ _ = sqs.Options{{}} }}

func (repo) Expressed() {{ _ = kms.Options{{}} }}

func (repo) Unselected() {{ _ = sns.Options{{}} }}

type other struct{{}}

func (other) Send() {{ _ = ses.Options{{}} }}

func build() {{ _ = repo{{}} }}

func call(value sender) {{
	value.Send()
	_ = value.Taken
	_ = (*holder).Expressed
}}

func Save() {{
	{body}
}}
"#
        );

        // Act: Analyze it.
        let result = analyze_program_calling_store(&store);

        // Assert: Only the selected methods of the reached type are used.
        assert_eq!(
            code_lines(&result),
            lines_of_program_using(&[
                ("kms", "KMS", "CloudService", 17),
                ("s3", "S3", "Storage", 13),
                ("sqs", "SQS", "Queue", 15),
            ]),
            "{name}"
        );
    }
}

// Summary: A method that libraries call through an interface is reached with its type, and so is
// every method of a gRPC server.
#[test]
fn methods_that_libraries_call_are_reached_with_their_types() {
    // Arrange: A type with methods of standard and library interfaces, and a gRPC server.
    let store = r#"package store

import (
	"github.com/aws/aws-sdk-go-v2/service/dynamodb"
	"github.com/aws/aws-sdk-go-v2/service/kms"
	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/aws-sdk-go-v2/service/ses"
	"github.com/aws/aws-sdk-go-v2/service/sns"
	"github.com/aws/aws-sdk-go-v2/service/sqs"
	"example.com/shop/pb"
)

type handler struct{}

func (handler) ServeHTTP() { _ = s3.Options{} }

func (handler) Close() { _ = sqs.Options{} }

func (handler) ConsumeClaim() { _ = kms.Options{} }

func (handler) Handler() { _ = sns.Options{} }

type server struct{ pb.UnimplementedGreeterServer }

func (server) SayHello() { _ = ses.Options{} }

type unreached struct{}

func (unreached) Close() { _ = dynamodb.Options{} }

func Save() {
	_ = handler{}
	_ = &server{}
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: The methods of the interfaces and of the server are used.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[
            ("kms", "KMS", "CloudService", 19),
            ("s3", "S3", "Storage", 15),
            ("ses", "SES", "Email", 25),
            ("sqs", "SQS", "Queue", 17),
        ])
    );
}

// Summary: Every method of a type is reached when a value written as a literal or `new` is passed
// to a call that leads out of the repository.
#[test]
fn values_passed_to_libraries_are_reached_with_every_method() {
    // Arrange: Values passed to a library, to a method and to functions of the repository, and one
    // that is not passed.
    let store = r#"package store

import (
	"github.com/aws/aws-sdk-go-v2/service/dynamodb"
	"github.com/aws/aws-sdk-go-v2/service/kms"
	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/aws-sdk-go-v2/service/ses"
	"github.com/aws/aws-sdk-go-v2/service/sns"
	"github.com/aws/aws-sdk-go-v2/service/sqs"
	"example.com/library/db"
	"example.com/shop/query"
)

type direct struct{}

func (direct) Build() { _ = s3.Options{} }

type named struct{}

func (named) Build() { _ = sqs.Options{} }

type created struct{}

func (created) Build() { _ = kms.Options{} }

type local struct{}

func (local) Build() { _ = sns.Options{} }

type kept struct{}

func (kept) Build() { _ = dynamodb.Options{} }

func run(value any) {}

func Save(client db.Client) {
	client.Query(&direct{})
	value := &named{}
	db.Run(value)
	client.Put(new(created))
	db.Run(query.List{})
	run(local{})
	query.Check(local{})
	_ = kept{}
}
"#;
    let query = r#"package query

import "github.com/aws/aws-sdk-go-v2/service/ses"

type List struct{}

func (List) Build() { _ = ses.Options{} }

func Check(value any) {}
"#;
    let files = [
        ("go.mod", "module example.com/shop\n"),
        (
            "main.go",
            "package main\n\nimport \"example.com/shop/store\"\n\nfunc main() { store.Save(nil) }\n",
        ),
        ("query/query.go", query),
        ("store/store.go", store),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: The methods of the values that leave the repository are used.
    assert_eq!(
        code_lines(&result),
        [
            ".:main shop Program Go Program [] main.go:5",
            "uses:kms KMS CloudService used - store/store.go:24",
            "uses:s3 S3 Storage used - store/store.go:16",
            "uses:ses SES Email used - query/query.go:7",
            "uses:sqs SQS Queue used - store/store.go:20",
            ".:main -> uses:kms | store/store.go:24",
            ".:main -> uses:s3 | store/store.go:16",
            ".:main -> uses:ses | query/query.go:7",
            ".:main -> uses:sqs | store/store.go:20",
        ]
    );
}

// Summary: A service of AWS, Azure or Google Cloud that has no name of its own is shown by the
// name in its path, and monitoring, credentials and helper packages are not.
#[test]
fn cloud_services_are_named_from_their_paths() {
    // Arrange: A reference to each package.
    let excluded = [
        "github.com/aws/aws-sdk-go-v2/service/cloudwatch",
        "github.com/aws/aws-sdk-go-v2/service/cloudwatchlogs",
        "github.com/aws/aws-sdk-go/service/xray",
        "github.com/aws/aws-sdk-go-v2/service/sts",
        "github.com/aws/aws-sdk-go-v2/service/sso",
        "github.com/aws/aws-sdk-go-v2/config",
        "github.com/Azure/azure-sdk-for-go/sdk/azcore",
        "github.com/Azure/azure-sdk-for-go/sdk/azidentity",
        "github.com/Azure/azure-sdk-for-go/sdk/monitor/azquery",
        "github.com/Azure/azure-sdk-for-go/sdk/resourcemanager/monitor/armmonitor",
        "github.com/Azure/azure-sdk-for-go/services/preview/monitor/mgmt/insights",
        "github.com/Azure/azure-sdk-for-go/version",
        "cloud.google.com/go/monitoring/apiv3",
        "cloud.google.com/go/logging",
        "cloud.google.com/go/compute/metadata",
        "cloud.google.com/go/longrunning",
        "cloud.google.com/go/iam",
        "google.golang.org/api/option",
        "google.golang.org/api/iterator",
        "google.golang.org/api/monitoring/v3",
        "google.golang.org/api/iamcredentials/v1",
    ];
    let used = [
        "github.com/aws/aws-sdk-go-v2/service/mediaconvert",
        "github.com/aws/aws-sdk-go/service/mediaconvert/mediaconvertiface",
        "github.com/Azure/azure-sdk-for-go/sdk/resourcemanager/compute/armcompute/v5",
        "github.com/Azure/azure-sdk-for-go/services/network/mgmt/2020-01-01/network",
        "github.com/Azure/azure-sdk-for-go/sdk/storage/azblob/service",
        "github.com/Azure/azure-sdk-for-go/sdk/data/azcosmos",
        "github.com/Azure/azure-sdk-for-go/sdk/security/keyvault/azsecrets",
        "cloud.google.com/go/dataflow/apiv1beta3",
        "cloud.google.com/go/compute/apiv1",
        "google.golang.org/api/youtube/v3",
        "google.golang.org/api/admin/directory/v1",
        "google.golang.org/api/storage/v1",
    ];
    let analyze_references = |packages: &[&str]| {
        let imports: String = packages
            .iter()
            .enumerate()
            .map(|(index, path)| format!("\tp{index} \"{path}\"\n"))
            .collect();
        let calls: String = (0..packages.len())
            .map(|index| format!("\tp{index}.New()\n"))
            .collect();
        analyze_program_calling_store(&format!(
            "package store\n\nimport (\n{imports})\n\nfunc Save() {{\n{calls}}}\n"
        ))
    };

    // Act: Analyze the excluded ones.
    let result = analyze_references(&excluded);

    // Assert: Nothing is used.
    assert_eq!(code_lines(&result), lines_of_program_using(&[]));

    // Act: Analyze the used ones.
    let result = analyze_references(&used);

    // Assert: The services of the packages are there.
    let names: Vec<String> = result.diagrams[0]
        .components
        .iter()
        .map(|component| format!("{} {} {:?}", component.id, component.name, component.kind))
        .collect();
    assert_eq!(
        names,
        [
            ".:main shop Program",
            "uses:aws-mediaconvert AWS mediaconvert CloudService",
            "uses:azure-blob-storage Azure Blob Storage Storage",
            "uses:azure-compute Azure compute CloudService",
            "uses:azure-cosmos-db Azure Cosmos DB Database",
            "uses:azure-key-vault Azure Key Vault CloudService",
            "uses:azure-network Azure network CloudService",
            "uses:cloud-storage Cloud Storage Storage",
            "uses:google-cloud-compute Google Cloud compute CloudService",
            "uses:google-cloud-dataflow Google Cloud dataflow CloudService",
            "uses:google-workspace Google Workspace ExternalService",
            "uses:google-youtube Google youtube ExternalService",
        ]
    );
}

// Summary: A selector that is read as a field does not select a method of that name.
#[test]
fn field_reads_do_not_select_methods() {
    // Arrange: Methods named like fields that are read in each way.
    let store = r#"package store

import (
	"github.com/aws/aws-sdk-go-v2/service/kms"
	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/aws-sdk-go-v2/service/sns"
)

type repo struct{}

func (repo) Grant() { _ = sns.Options{} }

func (repo) Count() { _ = kms.Options{} }

func (repo) Send() { _ = s3.Options{} }

func read(request *request) {
	_ = request.Grant.ID
	_ = request.Grant[0]
	_ = request.Grant[1:]
	_ = &request.Grant
	_ = *request.Grant
	_ = request.Count + 1
	request.Grant = nil
	request.Count++
	send(request.Send)
}

func Save() {
	_ = repo{}
	read(nil)
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: Only the method value that is passed on is used.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[("s3", "S3", "Storage", 15)])
    );
}

// Summary: A type of a `database/sql` driver is a use of its database, because importing the
// driver registers it.
#[test]
fn a_type_of_a_driver_is_a_use() {
    // Arrange: A type of a driver beside a type of a client library.
    let store = r#"package store

import (
	"github.com/lib/pq"
	"github.com/redis/go-redis/v9"
)

func Save(err error, client *redis.Client) {
	_, _ = err.(*pq.Error)
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: Only the database of the driver is used.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[("postgresql", "PostgreSQL", "Database", 9)])
    );
}

// Summary: Of the Pebble module, only the root package is a use of the database.
#[test]
fn only_the_root_package_of_pebble_is_the_database() {
    // Arrange: The root packages of both versions beside a package that reads the file format.
    let store = r#"package store

import (
	"github.com/cockroachdb/pebble/v2/sstable"
	"github.com/cockroachdb/pebble/v2"
	v1 "github.com/cockroachdb/pebble"
)

func Save() {
	sstable.NewReader()
	pebble.Open()
	v1.Open()
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: The database is used where the root packages are.
    assert_eq!(
        code_lines(&result),
        [
            ".:main shop Program Go Program [] main.go:5",
            "uses:pebble Pebble Database used - store/store.go:11",
            ".:main -> uses:pebble | store/store.go:11, store/store.go:12",
        ]
    );
}

// Summary: Without a `//go:build` line, the `// +build` lines before the blank line above `package`
// leave files out.
#[test]
fn old_build_lines_are_read() {
    let cases = [
        ("tag", "// +build ignore\n\n", false),
        ("and", "// +build linux,tools\n\n", false),
        ("or", "// +build tools linux\n\n", true),
        ("negated", "// +build !integration\n\n", true),
        ("lines", "// +build linux\n// +build tools\n\n", false),
        ("no-space", "//+build e2e\n\n", false),
        ("invalid", "// +build !!linux\n\n", false),
        ("bare-negation", "// +build !\n\n", false),
        ("negated-invalid", "// +build !go-fuzz\n\n", true),
        (
            "other-comments",
            "// Notice.\n\n// +build tools\n\n// Package main.\n",
            false,
        ),
        (
            "new-line-wins",
            "//go:build linux\n// +build ignore\n\n",
            true,
        ),
        ("no-blank-line", "// +build ignore\n", true),
        (
            "documentation",
            "// Notice.\n\n// +build ignore\n// Package main.\n",
            true,
        ),
        (
            "after-package",
            "package main\n\n// +build ignore\n\n",
            true,
        ),
    ];
    for (name, header, is_program) in cases {
        // Arrange: A program with the header of the case.
        let main = if header.starts_with("package") {
            format!("{header}func main() {{}}\n")
        } else {
            format!("{header}{MAIN}")
        };

        // Act: Analyze it.
        let result = analyze_files(&[("app/main.go", &main)]);

        // Assert: It is a program or not.
        assert_eq!(
            !program_directories_names_roles(&result).is_empty(),
            is_program,
            "{name}"
        );
    }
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

import "example.com/shop/a/db"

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
        ("a/db/db.go", db),
        ("cmd/api/main.go", api),
        ("cmd/batch/main.go", batch),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: One database, and each program with its lines.
    assert_eq!(
        code_lines(&result),
        [
            "cmd/api:main api Program Go Program [] cmd/api/main.go:5",
            "cmd/batch:main batch Program Go Program [] cmd/batch/main.go:5",
            "uses:postgresql PostgreSQL Database used - a/db/db.go:5",
            "cmd/api:main -> uses:postgresql | a/db/db.go:5",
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

// Summary: A Google API client of a cloud product is the same component as the Cloud client of it,
// and IAM is left out in both.
#[test]
fn google_api_clients_of_cloud_products_are_the_cloud_components() {
    let cases = [
        (
            "compute/v1",
            "compute/apiv1",
            "google-cloud-compute",
            "Google Cloud compute",
            "CloudService",
        ),
        (
            "run/v2",
            "run/apiv2",
            "google-cloud-run",
            "Google Cloud run",
            "CloudService",
        ),
        (
            "container/v1",
            "container/apiv1",
            "google-cloud-container",
            "Google Cloud container",
            "CloudService",
        ),
        (
            "cloudfunctions/v2",
            "functions/apiv2",
            "google-cloud-functions",
            "Google Cloud functions",
            "CloudService",
        ),
        (
            "cloudkms/v1",
            "kms/apiv1",
            "google-cloud-kms",
            "Google Cloud kms",
            "CloudService",
        ),
        (
            "cloudscheduler/v1",
            "scheduler/apiv1",
            "google-cloud-scheduler",
            "Google Cloud scheduler",
            "CloudService",
        ),
        (
            "cloudresourcemanager/v3",
            "resourcemanager/apiv3",
            "google-cloud-resourcemanager",
            "Google Cloud resourcemanager",
            "CloudService",
        ),
        (
            "sqladmin/v1",
            "sql/apiv1",
            "cloud-sql",
            "Cloud SQL",
            "Database",
        ),
        (
            "datastore/v1",
            "datastore",
            "datastore",
            "Datastore",
            "Database",
        ),
        (
            "bigtableadmin/v2",
            "bigtable",
            "bigtable",
            "Bigtable",
            "Database",
        ),
        (
            "storage/v1",
            "storage",
            "cloud-storage",
            "Cloud Storage",
            "Storage",
        ),
        (
            "cloudasset/v1",
            "asset/apiv1",
            "google-cloud-asset",
            "Google Cloud asset",
            "CloudService",
        ),
        (
            "cloudbilling/v1",
            "billing/apiv1",
            "google-cloud-billing",
            "Google Cloud billing",
            "CloudService",
        ),
        (
            "clouddeploy/v1",
            "deploy/apiv1",
            "google-cloud-deploy",
            "Google Cloud deploy",
            "CloudService",
        ),
        (
            "cloudshell/v1",
            "shell/apiv1",
            "google-cloud-shell",
            "Google Cloud shell",
            "CloudService",
        ),
        (
            "file/v1",
            "filestore/apiv1",
            "google-cloud-filestore",
            "Google Cloud filestore",
            "CloudService",
        ),
        (
            "workflowexecutions/v1",
            "workflows/executions/apiv1",
            "google-cloud-workflows",
            "Google Cloud workflows",
            "CloudService",
        ),
        (
            "bigqueryconnection/v1",
            "bigquery/connection/apiv1",
            "bigquery",
            "BigQuery",
            "Database",
        ),
        (
            "bigquerydatatransfer/v1",
            "bigquery/datatransfer/apiv1",
            "bigquery",
            "BigQuery",
            "Database",
        ),
    ];
    for (api, cloud, id, name, kind) in cases {
        // Arrange: Both clients of the product, beside both clients of IAM.
        let store = format!(
            r#"package store

import (
	api "google.golang.org/api/{api}"
	cloud "cloud.google.com/go/{cloud}"
	apiIam "google.golang.org/api/iam/v1"
	cloudIam "cloud.google.com/go/iam/admin/apiv1"
)

func Save() {{
	api.NewService()
	cloud.NewClient()
	apiIam.NewService()
	cloudIam.NewClient()
}}
"#
        );

        // Act: Analyze it.
        let result = analyze_program_calling_store(&store);

        // Assert: The product is one component with both lines.
        assert_eq!(
            code_lines(&result),
            [
                ".:main shop Program Go Program [] main.go:5".to_string(),
                format!("uses:{id} {name} {kind} used - store/store.go:11"),
                format!(".:main -> uses:{id} | store/store.go:11, store/store.go:12"),
            ],
            "{api}"
        );
    }
}

// Summary: Of the etcd module paths, only the clients are a use of etcd.
#[test]
fn only_the_etcd_clients_are_etcd() {
    // Arrange: The three clients beside a helper package of the client directory.
    let store = r#"package store

import (
	"go.etcd.io/etcd/client/pkg/v3/transport"
	"go.etcd.io/etcd/client/v2"
	v3 "go.etcd.io/etcd/client/v3"
	"go.etcd.io/etcd/clientv3"
)

func Save() {
	transport.NewTransport()
	client.New()
	v3.New()
	clientv3.New()
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: The database is used where the clients are.
    assert_eq!(
        code_lines(&result),
        [
            ".:main shop Program Go Program [] main.go:5",
            "uses:etcd etcd Database used - store/store.go:12",
            ".:main -> uses:etcd | store/store.go:12, store/store.go:13, store/store.go:14",
        ]
    );
}

// Summary: The type of a value that is passed on is that of the local of the scope, not of a local
// of the same name in another scope.
#[test]
fn passed_locals_have_the_type_of_their_scope() {
    // Arrange: A name bound again in another block, one shadowed in a block, and a local that is
    // passed from a nested block after its name is declared again.
    let store = r#"package store

import (
	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/aws-sdk-go-v2/service/sns"
	"github.com/aws/aws-sdk-go-v2/service/sqs"
	"example.com/library/db"
)

type kept struct{}

func (kept) Build() { _ = sns.Options{} }

type shadowed struct{}

func (shadowed) Build() { _ = sqs.Options{} }

type passed struct{}

func (passed) Build() { _ = s3.Options{} }

func Save() {
	{
		value := &kept{}
		_ = value
	}
	{
		value := db.Open()
		db.Run(value)
	}
	hidden := &shadowed{}
	_ = hidden
	if true {
		hidden := db.Open()
		db.Run(hidden)
	}
	value := &passed{}
	value, err := db.Next()
	if err == nil {
		db.Run(value)
	}
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: Only the methods of the passed type are used.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[("s3", "S3", "Storage", 20)])
    );
}

// Summary: A value that is created through a type alias, or in a literal without its type, uses the
// library of the type, and an alias that only converts uses nothing.
#[test]
fn values_of_aliases_and_elided_literals_are_a_use() {
    // Arrange: Aliases of a service type and of a built-in type, and elided literals.
    let store = r#"package store

import (
	"github.com/aws/aws-sdk-go-v2/service/athena"
	"github.com/aws/aws-sdk-go-v2/service/glue"
	"github.com/aws/aws-sdk-go-v2/service/sns"
	"github.com/aws/aws-sdk-go-v2/service/sqs"
)

type Options = sqs.Options

type Unmade = sns.Options

type Number = int

var _ = Number(len(sns.ServiceID))

func Save(value Unmade) {
	_ = Options{}
	_ = map[string]athena.Options{"a": {}}
	_ = []glue.Options{0: {}}
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: The services of the created values are used.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[
            ("athena", "Athena", "DataProcessing", 20),
            ("glue", "Glue", "DataProcessing", 21),
            ("sqs", "SQS", "Queue", 19),
        ])
    );
}

// Summary: A local name hides the outer one only to the end of its scope.
#[test]
fn local_names_end_with_their_scopes() {
    // Arrange: Functions that are called after a local of the same name goes out of scope.
    let store = r#"package store

import (
	"github.com/aws/aws-sdk-go-v2/service/kms"
	"github.com/aws/aws-sdk-go-v2/service/ses"
	"github.com/aws/aws-sdk-go-v2/service/sns"
	"github.com/aws/aws-sdk-go-v2/service/sqs"
)

func blocked() { _ = sns.Options{} }

func tested() { _ = sqs.Options{} }

func cased() { _ = ses.Options{} }

func received() { _ = kms.Options{} }

func Save(first, second chan int) {
	{
		blocked := 1
		_ = blocked
	}
	blocked()
	if tested := 1; tested > 0 {
	}
	tested()
	switch {
	case true:
		cased := 1
		_ = cased
	case false:
		cased()
	}
	select {
	case <-first:
		received := 1
		_ = received
	case <-second:
		received()
	}
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: Each function is reached.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[
            ("kms", "KMS", "CloudService", 16),
            ("ses", "SES", "Email", 14),
            ("sns", "SNS", "Topic", 10),
            ("sqs", "SQS", "Queue", 12),
        ])
    );
}

// Summary: A pointer receiver, a value of a struct literal and a grouped `var` are references.
#[test]
fn references_are_found_in_each_way_of_writing() {
    // Arrange: One use behind each of them.
    let store = r#"package store

import (
	"github.com/aws/aws-sdk-go-v2/service/dynamodb"
	"github.com/aws/aws-sdk-go-v2/service/sns"
	"github.com/aws/aws-sdk-go-v2/service/sqs"
)

type Repo struct{}

func (r *Repo) Put() { _ = sqs.Options{} }

func notify() { _ = sns.Options{} }

var (
	client = dynamodb.New(dynamodb.Options{})
)

type options struct{ send func() }

func Save() {
	r := &Repo{}
	r.Put()
	_ = options{send: notify}
	_ = client
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: The three services are used.
    assert_eq!(
        code_lines(&result),
        [
            ".:main shop Program Go Program [] main.go:5",
            "uses:dynamodb DynamoDB Database used - store/store.go:16",
            "uses:sns SNS Topic used - store/store.go:13",
            "uses:sqs SQS Queue used - store/store.go:11",
            ".:main -> uses:dynamodb | store/store.go:16",
            ".:main -> uses:sns | store/store.go:13",
            ".:main -> uses:sqs | store/store.go:11",
        ]
    );
}

// Summary: Parameters of methods, qualified types and embedded fields that are not the base of a
// gRPC server reach nothing of the same name.
#[test]
fn names_that_only_look_like_those_of_the_package_reach_nothing() {
    // Arrange: A method parameter, a type of another package and an embedded server.
    let store = r#"package store

import (
	"net/http"

	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/aws-sdk-go-v2/service/sns"
	"github.com/aws/aws-sdk-go-v2/service/sqs"
)

func notify() { _ = sns.Options{} }

type Client struct{}

func (Client) Send() { _ = sns.Options{} }

type worker struct{}

func (worker) Work(notify int) { _ = notify }

type embedding struct{ *http.Server }

func (embedding) Extra() { _ = sqs.Options{} }

func Save() {
	var client sqs.Client
	client.Send()
	_ = worker{}
	_ = embedding{}
	_ = s3.Options{}
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: Only what the function refers to is used.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[("s3", "S3", "Storage", 30)])
    );
}

// Summary: Every declaration of the `main` package of a program is reached.
#[test]
fn every_declaration_of_the_main_package_is_reached() {
    // Arrange: A function of the `main` package that nothing calls.
    let handler = r#"package main

import "github.com/aws/aws-sdk-go-v2/service/sqs"

func handler() { _ = sqs.Options{} }
"#;

    // Act: Analyze it.
    let result = analyze_files(&[("app/h.go", handler), ("app/main.go", MAIN)]);

    // Assert: It uses SQS.
    assert_eq!(
        code_lines(&result),
        [
            "app:main app Program Go Program [] app/main.go:3",
            "uses:sqs SQS Queue used - app/h.go:5",
            "app:main -> uses:sqs | app/h.go:5",
        ]
    );
}

// Summary: The package at the root of a module is imported by the module path, and a path that
// only starts with the same letters is not of the module.
#[test]
fn the_module_path_leads_to_the_package_at_its_root() {
    // Arrange: Imports of the module path and of a longer name.
    let shop = r#"package shop

import "github.com/aws/aws-sdk-go-v2/service/sqs"

func Save() { _ = sqs.Options{} }
"#;
    let other = r#"package store

import "github.com/aws/aws-sdk-go-v2/service/sns"

func Save() { _ = sns.Options{} }
"#;
    let main = r#"package main

import (
	"example.com/shop"
	"example.com/shopx/store"
)

func main() {
	shop.Save()
	store.Save()
}
"#;
    let files = [
        ("go.mod", "module example.com/shop\n"),
        ("shop.go", shop),
        ("x/store/store.go", other),
        ("cmd/api/main.go", main),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: Only the package at the root is reached.
    assert_eq!(
        code_lines(&result),
        [
            "cmd/api:main api Program Go Program [] cmd/api/main.go:8",
            "uses:sqs SQS Queue used - shop.go:5",
            "cmd/api:main -> uses:sqs | shop.go:5",
        ]
    );
}

// Summary: The comments above the package clause are read as Go reads them.
#[test]
fn the_lines_above_the_package_clause_are_read() {
    let cases = [
        ("block comment", "/* Copyright */\n"),
        ("byte order mark", "\u{feff}"),
        (
            "constraint in a block comment",
            "/*\n//go:build ignore\n*/\n\n",
        ),
        ("unclosed with more", "//go:build (ignore x\n\n"),
    ];
    for (name, header) in cases {
        // Arrange: A program with the header of the case.
        let main = format!("{header}{MAIN}");

        // Act: Analyze it.
        let result = analyze_files(&[("app/main.go", &main)]);

        // Assert: It is a program.
        assert_eq!(
            program_directories_names_roles(&result),
            [("app".to_string(), "app".to_string(), Role::Program)],
            "{name}"
        );
    }

    // Arrange: A constraint without spaces, and one below the package clause.
    let files = [
        (
            "joined/main.go",
            "//go:build integration&&linux\n\npackage main\n\nfunc main() {}\n",
        ),
        (
            "below/main.go",
            "package main\n\n//go:build ignore\n\nfunc main() {}\n",
        ),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: Only the second is a program.
    assert_eq!(
        program_directories_names_roles(&result),
        [("below".to_string(), "below".to_string(), Role::Program)]
    );
}

// Summary: The kind of a program follows its role.
#[test]
fn the_kind_of_a_program_follows_its_role() {
    // Arrange: A function, a server and another program.
    let files = [
        (
            "function/main.go",
            "package main\n\nimport \"github.com/aws/aws-lambda-go/lambda\"\n\nfunc main() { lambda.Start(nil) }\n",
        ),
        (
            "server/main.go",
            "package main\n\nimport \"net/http\"\n\nfunc main() { http.ListenAndServe(\":80\", nil) }\n",
        ),
        ("tool/main.go", MAIN),
    ];

    // Act: Analyze them.
    let result = analyze_files(&files);

    // Assert: Each has the kind of its role.
    assert_eq!(
        code_lines(&result),
        [
            "function:main function Function Go LambdaFunction [] function/main.go:5",
            "server:main server Server Go Server [] server/main.go:5",
            "tool:main tool Program Go Program [] tool/main.go:3",
        ]
    );
}

// Summary: An import without an alias has the name of the package, and a library path matches only
// whole elements.
#[test]
fn imports_without_an_alias_are_named_as_their_packages() {
    // Arrange: Paths whose names differ from their last elements, beside paths that only start
    // like those of libraries.
    let store = r#"package store

import (
	"github.com/anthropics/anthropic-sdk-go"
	"github.com/go-redis/redis_rate/v10"
	"github.com/lib/pqueue"
	"github.com/nats-io/nats.go"
	"gopkg.in/gomail.v2"
)

func Save() {
	anthropic.NewClient()
	redis_rate.NewLimiter()
	pqueue.New()
	nats.Connect("")
	gomail.NewMessage()
}
"#;

    // Act: Analyze it.
    let result = analyze_program_calling_store(store);

    // Assert: The three libraries are used.
    assert_eq!(
        code_lines(&result),
        lines_of_program_using(&[
            ("anthropic", "Anthropic", "Ai", 12),
            ("nats", "NATS", "Broker", 15),
            ("smtp", "SMTP", "Email", 16),
        ])
    );
}
