//! Reads ECS task definitions, service definitions and ecspresso configurations, and writes each
//! definition as the body of an `aws_ecs_service`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};

use crate::document::{self, Node, Value};
use crate::model::{Component, ComponentId, Kind, Location, Problem, SourceFile};
use crate::resolve::{PARAMETER_PATH, Segment};
use crate::root;
use crate::source::File;
use crate::template::{self, Templated};
use crate::tfstate;

pub(crate) const KIND: Kind = Kind::Container;
pub(crate) const SERVICE: &str = "Amazon ECS";
/// Values nested deeper than this are written as one list of their references, because the HCL
/// parser limits the nesting.
const MAX_WRITTEN_DEPTH: usize = 32;
/// The references of all definitions together. A definition whose references do not fit in what
/// is left is returned without dependencies.
const MAX_WRITTEN_REFERENCES: usize = 100_000;
/// An index of more digits is written as a string.
const MAX_NUMBER_DIGITS: usize = 15;

pub(crate) struct Definition {
    id: ComponentId,
    /// As written, with placeholders where template actions are.
    pub(crate) family: Option<String>,
    /// The service of the ecspresso configuration, written as `family` is.
    pub(crate) service: Option<String>,
    name: String,
    location: Location,
    pub(crate) directory: PathBuf,
    pub(crate) environment: Option<String>,
    /// The tfstate addresses of the task definition and the service definition. Empty when the
    /// definition is over `MAX_WRITTEN_REFERENCES`.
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

/// Whether the name of the file or of its directory says that it can be a definition or an
/// ecspresso configuration.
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
        // An array for Terraform's `templatefile` holds `${…}`, so it is not JSON.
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
    let mut references_left = MAX_WRITTEN_REFERENCES;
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
        let task_path = named("task_definition");
        let service_path = named("service_definition");
        let Some(task_path) = task_path else {
            continue;
        };
        let Some(task) = parsed.get(&*task_path) else {
            continue;
        };
        let service = service_path.and_then(|path| parsed.get(&*path));
        match define(Some(configuration), task, service, &mut references_left) {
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
        match define(None, task, None, &mut references_left) {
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
    references_left: &mut usize,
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

    let references = || {
        std::iter::once(task)
            .chain(service)
            .flat_map(|parsed| parsed.templated.all_references())
    };
    let count = references().count();
    let is_within_limit = count <= *references_left;
    let addresses = if is_within_limit {
        *references_left -= count;
        references()
            .map(|reference| reference.address.clone())
            .collect()
    } else {
        HashSet::new()
    };
    let (text, origins) = write_service(task, node, service, is_within_limit);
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
        family: node.get("family").and_then(Node::text).map(str::to_string),
        service: configuration
            .and_then(|configuration| configuration.root.get("service")?.text())
            .map(str::to_string),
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
    with_references: bool,
) -> (String, Vec<Location>) {
    let mut writer = Writer::default();
    let start = location(task.path, node.line);
    writer.line(
        "resource \"aws_ecs_service\" \"definition\" {",
        start.clone(),
    );
    if with_references {
        writer.task_definition(node, task);
        if let Some(service) = service {
            writer.service_definition(service);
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

    fn task_definition(&mut self, node: &Node, source: &Parsed<'_>) {
        for (key, attribute) in [
            ("taskRoleArn", "task_role_arn"),
            ("containerDefinitions", "container_definitions"),
            ("volumes", "volume"),
        ] {
            if let Some(value) = node.get(key) {
                self.attribute(attribute, value, source);
            }
        }
    }

    fn service_definition(&mut self, service: &Parsed<'_>) {
        let balancers = service.root.get("loadBalancers").map(Node::items);
        for balancer in balancers.unwrap_or_default() {
            self.block(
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
            self.block(
                "network_configuration",
                network,
                &[("securityGroups", "security_groups")],
                service,
            );
        }
    }

    fn attribute(&mut self, name: &str, value: &Node, source: &Parsed<'_>) {
        if holds_reference(name, value, source) {
            self.referencing_value(&format!("{name} = "), name, value, "", source, 0);
        }
    }

    fn block(&mut self, name: &str, node: &Node, keys: &[(&str, &str)], source: &Parsed<'_>) {
        let attributes: Vec<(&str, &Node)> = keys
            .iter()
            .filter_map(|&(key, attribute)| Some((attribute, node.get(key)?)))
            .filter(|(attribute, value)| holds_reference(attribute, value, source))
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

    /// Writes what `node`, the value of `key`, reads from outside the file.
    fn referencing_value(
        &mut self,
        lead: &str,
        key: &str,
        node: &Node,
        tail: &str,
        source: &Parsed<'_>,
        depth: usize,
    ) {
        let start = location(source.path, node.line);
        match &node.value {
            Value::Mapping(entries) if depth < MAX_WRITTEN_DEPTH => {
                self.line(&format!("{lead}{{"), start.clone());
                // The HCL parser rejects a key that an object has twice.
                let mut values: BTreeMap<&str, Vec<&Node>> = BTreeMap::new();
                for (key, value) in entries {
                    if holds_reference(key, value, source) {
                        values.entry(key).or_default().push(value);
                    }
                }
                // The name of an environment variable or a secret says what its value is.
                let is_variable = values
                    .keys()
                    .any(|key| matches!(*key, "value" | "valueFrom"));
                if is_variable
                    && !values.contains_key("name")
                    && let Some(name) = node.get("name").and_then(Node::text)
                {
                    let line = format!("{} = {},", quoted("name"), quoted(name));
                    self.line(&line, start.clone());
                }
                for (key, values) in values {
                    let lead = format!("{} = ", quoted(key));
                    if let [value] = values.as_slice() {
                        self.referencing_value(&lead, key, value, ",", source, depth + 1);
                        continue;
                    }
                    self.line(&format!("{lead}["), start.clone());
                    for value in values {
                        self.referencing_value("", key, value, ",", source, depth + 2);
                    }
                    self.line("],", start.clone());
                }
                self.line(&format!("}}{tail}"), start);
            }
            Value::Sequence(items) if depth < MAX_WRITTEN_DEPTH => {
                self.line(&format!("{lead}["), start.clone());
                for item in items {
                    if holds_reference(key, item, source) {
                        self.referencing_value("", key, item, ",", source, depth + 1);
                    }
                }
                self.line(&format!("]{tail}"), start);
            }
            _ => {
                let mut found = Vec::new();
                collect_expressions(key, node, source, &mut found);
                if let [(expression, line)] = found.as_slice() {
                    let origin = location(source.path, *line);
                    self.line(&format!("{lead}{expression}{tail}"), origin);
                    return;
                }
                self.line(&format!("{lead}["), start.clone());
                for (expression, line) in found {
                    self.line(&format!("{expression},"), location(source.path, line));
                }
                self.line(&format!("]{tail}"), start);
            }
        }
    }
}

fn holds_reference(key: &str, node: &Node, source: &Parsed<'_>) -> bool {
    match &node.value {
        Value::Mapping(entries) => entries
            .iter()
            .any(|(key, value)| holds_reference(key, value, source)),
        Value::Sequence(items) => items.iter().any(|item| holds_reference(key, item, source)),
        Value::Scalar(text) => {
            !source.templated.references(text).is_empty()
                || !source.templated.parameters(text).is_empty()
                || text.starts_with("arn:")
                || (key == "valueFrom" && !text.is_empty())
        }
        Value::Empty => false,
    }
}

/// The HCL expressions for what `node`, the value of `key`, reads, each with its line: the
/// `tfstate` addresses and `ssm` paths of its template actions, or else the ARN or the parameter
/// path that it is.
fn collect_expressions(
    key: &str,
    node: &Node,
    source: &Parsed<'_>,
    found: &mut Vec<(String, usize)>,
) {
    match &node.value {
        Value::Mapping(entries) => {
            for (key, value) in entries {
                collect_expressions(key, value, source, found);
            }
        }
        Value::Sequence(items) => {
            for item in items {
                collect_expressions(key, item, source, found);
            }
        }
        Value::Scalar(text) => {
            let references = source.templated.references(text);
            let parameters = source.templated.parameters(text);
            let parameter = |path: &str| format!("{PARAMETER_PATH}({})", quoted(path));
            if !references.is_empty() || !parameters.is_empty() {
                for reference in references {
                    found.push((traversal(&reference.address), reference.line));
                }
                for path in parameters {
                    found.push((parameter(path), node.line));
                }
            } else if text.starts_with("arn:") {
                found.push((quoted(text), node.line));
            } else if key == "valueFrom" && !text.is_empty() {
                found.push((parameter(text), node.line));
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
                if is_number(key) {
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
    name.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_')
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "_-".contains(character))
}

/// Whether an HCL number of these digits names the same element as the string of them.
fn is_number(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_NUMBER_DIGITS
        && key.bytes().all(|byte| byte.is_ascii_digit())
        && (key == "0" || !key.starts_with('0'))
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
