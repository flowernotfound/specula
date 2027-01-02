use std::fmt;
use std::path::{Path, PathBuf};

/// `path` is relative to the repository root.
#[derive(Debug, Clone, Copy)]
pub struct SourceFile<'a> {
    pub path: &'a Path,
    pub text: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Architecture {
    /// The diagram of the code, if the code has a program, then one diagram per environment, the
    /// one with the most components first. An environment with neither components nor problems has
    /// no diagram.
    pub diagrams: Vec<Diagram>,
    pub problems: Vec<Problem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagram {
    pub scope: Scope,
    pub components: Vec<Component>,
    pub dependencies: Vec<Dependency>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// The programs of the code and what they use.
    Code,
    /// `None` holds what names no environment and joins none. A task definition without one in its
    /// path joins those with its addresses. A template joins those of its `samconfig`, or else
    /// that of its path, or else those with what it depends on.
    Environment(Option<String>),
}

/// The root directory and the resource address, such as
/// `infra/envs/stg:module.api.aws_lambda_function.this`, or the directory and the name of the file
/// that defines an ECS task, such as `ecs/api:ecspresso.yml`, or the directory, the name of the file
/// and the logical ID of a resource of a template, such as `api:template.yaml/Worker`. The
/// repository root is written as `.`. A program is its directory and `main`, such as
/// `cmd/api:main`, and what programs use is `uses:` and an identifier, such as `uses:postgresql`.
/// An ID is unique within a `Diagram`, and can appear in more than one diagram.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ComponentId(String);

impl ComponentId {
    pub(crate) fn new(root: &Path, address: &str) -> Self {
        if root.as_os_str().is_empty() {
            Self(format!(".:{address}"))
        } else {
            Self(format!("{}:{address}", root.display()))
        }
    }

    pub(crate) fn used(identifier: &str) -> Self {
        Self(format!("uses:{identifier}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ComponentId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Component {
    pub id: ComponentId,
    /// The display name. It is not unique.
    pub name: String,
    pub kind: Kind,
    pub detail: Detail,
    /// The directory in which Terraform runs, empty for the repository root. For a task definition
    /// that is analyzed with no Terraform root, the directory of its ID. For a resource of a
    /// template, the directory of the template. For a program, the directory of its module, empty
    /// when no `go.mod` is at or above it. `None` for what programs use.
    pub root: Option<PathBuf>,
    /// For a program, its `func main`. For what programs use, the first line that refers to it.
    pub location: Location,
}

/// What a component is, beside its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    /// The name of the service of a resource, a product name that is not translated.
    Service(&'static str),
    Program {
        language: Language,
        role: Role,
    },
    /// Something that programs use, described by its `Kind`.
    Used,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Go,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    LambdaFunction,
    Server,
    Program,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Function,
    Container,
    Server,
    Database,
    Cache,
    Search,
    Storage,
    Queue,
    Topic,
    Stream,
    Broker,
    Event,
    Workflow,
    Api,
    LoadBalancer,
    Cdn,
    Auth,
    Email,
    DataProcessing,
    Ai,
    CloudService,
    ExternalService,
    Program,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    pub from: ComponentId,
    pub to: ComponentId,
    /// At least one, sorted by location.
    pub evidence: Vec<Evidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Evidence {
    pub location: Location,
    pub rule: Rule,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rule {
    Reference,
    IamPolicy,
    Trigger,
    Routing,
    SecurityGroup,
    ParameterName,
    /// A reference to a library of a database or a service.
    Library,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Location {
    pub path: PathBuf,
    /// 1-based.
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Problem {
    /// A file that could not be parsed. Nothing in it is part of the result.
    Syntax { location: Location, message: String },
    /// A module call that is not expanded.
    UnresolvedModule { location: Location, source: String },
    /// A `task_definition`, `service_definition` or `express_definition` of an ecspresso
    /// configuration that names no source file. `path` is as written, except that an action that
    /// writes nothing is spaces.
    MissingDefinition { location: Location, path: String },
    /// A resource type that is not in the table of types.
    UnsupportedResource {
        resource_type: String,
        count: usize,
        /// The first declaration in path order.
        location: Location,
    },
}
