//! Reads ECS task definitions, service definitions and ecspresso configurations, and writes each
//! definition as the body of an `aws_ecs_service`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};

use crate::document::{self, Node, Value};
use crate::model::{Component, ComponentId, Kind, Location, Problem, SourceFile};
use crate::resolve::Segment;
use crate::root;
use crate::source::File;
use crate::template::{self, Templated};
use crate::tfstate;

pub(crate) const KIND: Kind = Kind::Container;
pub(crate) const SERVICE: &str = "Amazon ECS";
/// Values nested deeper than this are written as one list of their references, because the HCL
/// parser limits the nesting.
const MAX_WRITTEN_DEPTH: usize = 32;

pub(crate) struct Definition {
    id: ComponentId,
    name: String,
    location: Location,
    pub(crate) directory: PathBuf,
    pub(crate) environment: Option<String>,
    /// Every tfstate address of the files of the definition.
    pub(crate) addresses: HashSet<Vec<Segment>>,
    /// One `resource` block, whose lines point into the files of the definition.
    pub(crate) file: File,
}

impl Definition {
    pub(crate) fn component(&self, root: &Path) -> Component {
        Component {
            id: self.id.clone(),
            name: self.name.clone(),
            kind: KIND,
            service: SERVICE,
            root: root.to_path_buf(),
            location: self.location.clone(),
        }
    }
}

/// Whether the name says that the file can be a definition or an ecspresso configuration.
pub(crate) fn is_source(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        ["json", "yml", "yaml"]
            .iter()
            .any(|wanted| extension == *wanted)
    }) && (is_configuration_name(path)
        || is_task_definition_name(path)
        || name_contains(path.file_name(), "servicedef"))
}

fn is_configuration_name(path: &Path) -> bool {
    name_contains(path.file_name(), "ecspresso")
}

fn is_task_definition_name(path: &Path) -> bool {
    name_contains(path.file_name(), "taskdef")
        || name_contains(path.parent().and_then(Path::file_name), "taskdef")
}

fn name_contains(name: Option<&std::ffi::OsStr>, word: &str) -> bool {
    name.is_some_and(|name| {
        name.to_string_lossy()
            .to_lowercase()
            .replace(['-', '_', '.'], "")
            .contains(word)
    })
}

struct Parsed<'p> {
    path: &'p Path,
    root: Node,
    templated: Templated,
}

impl Parsed<'_> {
    fn task_definition(&self) -> Option<&Node> {
        let node = self.root.get("taskDefinition").unwrap_or(&self.root);
        node.get("containerDefinitions").map(|_| node)
    }
}

pub(crate) fn read(files: &[SourceFile<'_>]) -> (Vec<Definition>, Vec<Problem>) {
    let sources: BTreeMap<&Path, &str> = files
        .iter()
        .filter(|file| crate::is_source(file.path) && is_source(file.path))
        .map(|file| (file.path, file.text))
        .collect();
    let mut problems = Vec::new();
    let mut parsed: BTreeMap<&Path, Parsed<'_>> = BTreeMap::new();
    for (&path, &text) in &sources {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        // A list is a part of a definition, often a template that only Terraform can read.
        if text.trim_start().starts_with('[') {
            continue;
        }
        let templated = Templated::new(text);
        match document::parse(&templated.text) {
            Ok(Some(root)) => {
                parsed.insert(
                    path,
                    Parsed {
                        path,
                        root,
                        templated,
                    },
                );
            }
            Ok(None) => {}
            Err(error) => problems.push(Problem::Syntax {
                location: location(path, error.line),
                message: error.message,
            }),
        }
    }

    let mut definitions = Vec::new();
    let mut referenced = BTreeSet::new();
    for configuration in parsed.values() {
        if !is_configuration_name(configuration.path) {
            continue;
        }
        let mut named = |key: &str| -> Option<PathBuf> {
            let node = configuration.root.get(key)?;
            let written = node.text()?;
            let directory = configuration.path.parent().unwrap_or(Path::new(""));
            let path = root::join(directory, written).filter(|path| sources.contains_key(&**path));
            if path.is_none() {
                problems.push(Problem::MissingDefinition {
                    location: location(configuration.path, node.line),
                    path: configuration.templated.restore(written),
                });
            }
            path
        };
        named("express_definition");
        let Some(task_path) = named("task_definition") else {
            continue;
        };
        let Some(task) = parsed.get(&*task_path) else {
            continue;
        };
        let service = configuration
            .root
            .get("service_definition")
            .and_then(Node::text)
            .and_then(|written| {
                let directory = configuration.path.parent().unwrap_or(Path::new(""));
                parsed.get(&*root::join(directory, written)?)
            });
        match define(Some(configuration), task, service) {
            Some(Ok(definition)) => {
                definitions.push(definition);
                referenced.insert(task_path);
            }
            Some(Err(problem)) => problems.push(problem),
            None => {}
        }
    }
    for task in parsed.values() {
        if !is_task_definition_name(task.path) || referenced.contains(task.path) {
            continue;
        }
        match define(None, task, None) {
            Some(Ok(definition)) => definitions.push(definition),
            Some(Err(problem)) => problems.push(problem),
            None => {}
        }
    }
    (definitions, problems)
}

fn location(path: &Path, line: usize) -> Location {
    Location {
        path: path.to_path_buf(),
        line,
    }
}

/// `None` when `task` holds no task definition.
fn define(
    configuration: Option<&Parsed<'_>>,
    task: &Parsed<'_>,
    service: Option<&Parsed<'_>>,
) -> Option<Result<Definition, Problem>> {
    let node = task.task_definition()?;
    let path = configuration.unwrap_or(task).path;
    let directory = path.parent().unwrap_or(Path::new("")).to_path_buf();
    let file_name = path.file_name()?.to_string_lossy();
    let name = [
        configuration.and_then(|configuration| configuration.root.get("service")?.text()),
        node.get("family").and_then(Node::text),
        directory.file_name().and_then(|name| name.to_str()),
    ]
    .into_iter()
    .flatten()
    .map(display_name)
    .find(|name| !name.is_empty())
    .unwrap_or_else(|| SERVICE.to_string());

    let addresses = std::iter::once(task)
        .chain(service)
        .flat_map(|parsed| parsed.templated.all_references())
        .map(|reference| reference.address.clone())
        .collect();
    let (text, origins) = write_service(task, node, service);
    let file = match File::generated(task.path, &text, origins) {
        Ok(file) => file,
        Err(message) => {
            return Some(Err(Problem::Syntax {
                location: location(task.path, node.line),
                message,
            }));
        }
    };
    Some(Ok(Definition {
        id: ComponentId::new(&directory, &file_name),
        name,
        location: location(task.path, node.line),
        environment: root::environment_of_file(path),
        directory,
        addresses,
        file,
    }))
}

fn display_name(written: &str) -> String {
    template::without_actions(written)
        .trim_matches(|character: char| {
            character.is_whitespace() || template::NAME_SEPARATORS.contains(&character)
        })
        .to_string()
}

fn write_service(
    task: &Parsed<'_>,
    node: &Node,
    service: Option<&Parsed<'_>>,
) -> (String, Vec<Location>) {
    let mut writer = Writer::default();
    let start = location(task.path, node.line);
    writer.line(
        "resource \"aws_ecs_service\" \"definition\" {",
        start.clone(),
    );
    for (key, attribute) in [
        ("taskRoleArn", "task_role_arn"),
        ("containerDefinitions", "container_definitions"),
        ("volumes", "volume"),
    ] {
        if let Some(value) = node.get(key) {
            writer.attribute(attribute, value, task);
        }
    }
    if let Some(service) = service {
        let balancers = service.root.get("loadBalancers").map(Node::items);
        for balancer in balancers.unwrap_or_default() {
            writer.block(
                "load_balancer",
                balancer,
                &[("targetGroupArn", "target_group_arn")],
                service,
            );
        }
        let network = service
            .root
            .get("networkConfiguration")
            .and_then(|network| network.get("awsvpcConfiguration"));
        if let Some(network) = network {
            writer.block(
                "network_configuration",
                network,
                &[("securityGroups", "security_groups")],
                service,
            );
        }
    }
    writer.line("}", start);
    (writer.text, writer.origins)
}

#[derive(Default)]
struct Writer {
    text: String,
    /// Where each line of `text` comes from.
    origins: Vec<Location>,
}

impl Writer {
    fn line(&mut self, line: &str, origin: Location) {
        self.text.push_str(line);
        self.text.push('\n');
        self.origins.push(origin);
    }

    fn attribute(&mut self, name: &str, value: &Node, source: &Parsed<'_>) {
        if holds_reference(value, source) {
            self.value(&format!("{name} = "), value, "", source, 0);
        }
    }

    fn block(&mut self, name: &str, node: &Node, keys: &[(&str, &str)], source: &Parsed<'_>) {
        let attributes: Vec<(&str, &Node)> = keys
            .iter()
            .filter_map(|&(key, attribute)| Some((attribute, node.get(key)?)))
            .filter(|(_, value)| holds_reference(value, source))
            .collect();
        if attributes.is_empty() {
            return;
        }
        let start = location(source.path, node.line);
        self.line(&format!("{name} {{"), start.clone());
        for (attribute, value) in attributes {
            self.attribute(attribute, value, source);
        }
        self.line("}", start);
    }

    /// Writes only the parts of `node` that hold references.
    fn value(&mut self, lead: &str, node: &Node, tail: &str, source: &Parsed<'_>, depth: usize) {
        let start = location(source.path, node.line);
        match &node.value {
            Value::Mapping(entries) if depth < MAX_WRITTEN_DEPTH => {
                self.line(&format!("{lead}{{"), start.clone());
                for (key, value) in entries {
                    if holds_reference(value, source) {
                        let lead = format!("{} = ", quoted(key));
                        self.value(&lead, value, ",", source, depth + 1);
                    }
                }
                self.line(&format!("}}{tail}"), start);
            }
            Value::Sequence(items) if depth < MAX_WRITTEN_DEPTH => {
                self.line(&format!("{lead}["), start.clone());
                for item in items {
                    if holds_reference(item, source) {
                        self.value("", item, ",", source, depth + 1);
                    }
                }
                self.line(&format!("]{tail}"), start);
            }
            _ => {
                let mut found = Vec::new();
                collect_references(node, source, &mut found);
                if let [(address, line)] = found.as_slice() {
                    let origin = location(source.path, *line);
                    self.line(&format!("{lead}{address}{tail}"), origin);
                    return;
                }
                self.line(&format!("{lead}["), start.clone());
                for (address, line) in found {
                    self.line(&format!("{address},"), location(source.path, line));
                }
                self.line(&format!("]{tail}"), start);
            }
        }
    }
}

fn holds_reference(node: &Node, source: &Parsed<'_>) -> bool {
    match &node.value {
        Value::Mapping(entries) => entries
            .iter()
            .any(|(_, value)| holds_reference(value, source)),
        Value::Sequence(items) => items.iter().any(|item| holds_reference(item, source)),
        Value::Scalar(text) => !source.templated.references(text).is_empty(),
        Value::Empty => false,
    }
}

/// The traversals of the references below `node`, each with its line.
fn collect_references(node: &Node, source: &Parsed<'_>, found: &mut Vec<(String, usize)>) {
    match &node.value {
        Value::Mapping(entries) => {
            for (_, value) in entries {
                collect_references(value, source, found);
            }
        }
        Value::Sequence(items) => {
            for item in items {
                collect_references(item, source, found);
            }
        }
        Value::Scalar(text) => {
            for reference in source.templated.references(text) {
                found.push((traversal(&reference.address), reference.line));
            }
        }
        Value::Empty => {}
    }
}

fn traversal(address: &[Segment]) -> String {
    let mut written = tfstate::HEAD.to_string();
    for segment in address {
        match segment {
            Segment::Attribute(name) if is_identifier(name) => {
                written.push('.');
                written.push_str(name);
            }
            Segment::Attribute(key) | Segment::Index(Some(key)) => {
                if !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_digit()) {
                    let _ = write!(written, "[{key}]");
                } else {
                    let _ = write!(written, "[{}]", quoted(key));
                }
            }
            Segment::Index(None) | Segment::Keys => written.push_str("[*]"),
        }
    }
    written
}

fn is_identifier(name: &str) -> bool {
    name.starts_with(|first: char| first.is_alphabetic() || first == '_')
        && name
            .chars()
            .all(|character| character.is_alphanumeric() || "_-".contains(character))
}

/// An HCL string literal without interpolations.
fn quoted(text: &str) -> String {
    let escaped: String = text
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace("${", "$${")
        .replace("%{", "%%{");
    format!("\"{escaped}\"")
}
