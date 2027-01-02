use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use hcl_edit::Span;
use hcl_edit::expr::Expression;
use hcl_edit::structure::{Block, Body};

use crate::catalog::{self, Class};
use crate::cloudformation::Identity;
use crate::model::{Location, Problem, SourceFile};

pub(crate) struct File {
    path: PathBuf,
    line_starts: Vec<usize>,
    /// For a generated body, where each of its lines comes from.
    origins: Option<Vec<Location>>,
    pub(crate) body: Body,
}

impl File {
    fn new(
        path: &Path,
        text: &str,
        origins: Option<Vec<Location>>,
    ) -> Result<Self, hcl_edit::parser::Error> {
        Ok(Self {
            path: path.to_path_buf(),
            line_starts: std::iter::once(0)
                .chain(text.match_indices('\n').map(|(index, _)| index + 1))
                .collect(),
            origins,
            body: hcl_edit::parser::parse_body(text)?,
        })
    }

    /// `text` is HCL that was written from the task definition or the template at `path` and the
    /// files that go with it, one origin for each of its lines.
    pub(crate) fn generated(
        path: &Path,
        text: &str,
        origins: Vec<Location>,
    ) -> Result<Self, String> {
        Self::new(path, text, Some(origins)).map_err(|error| error.message().to_string())
    }

    pub(crate) fn location(&self, span: Option<std::ops::Range<usize>>) -> Location {
        let start = span.map_or(0, |span| span.start);
        let line = self.line_starts.partition_point(|&line| line <= start);
        let origin = self
            .origins
            .as_ref()
            .and_then(|origins| origins.get(line - 1));
        match origin {
            Some(origin) => origin.clone(),
            None => Location {
                path: self.path.clone(),
                line,
            },
        }
    }
}

pub(crate) fn is_terraform(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "tf")
}

#[derive(Default)]
pub(crate) struct Sources {
    directories: BTreeMap<PathBuf, Vec<File>>,
    syntax_errors: Vec<(PathBuf, Problem)>,
}

impl Sources {
    pub(crate) fn parse(files: &[SourceFile<'_>]) -> Self {
        let ordered: BTreeMap<&Path, &str> = files
            .iter()
            .filter(|file| crate::is_source(file.path) && is_terraform(file.path))
            .map(|file| (file.path, file.text))
            .collect();
        let mut sources = Self::default();
        for (path, text) in ordered {
            let text = text.strip_prefix('\u{feff}').unwrap_or(text);
            let directory = path.parent().unwrap_or(Path::new("")).to_path_buf();
            let parsed = sources.directories.entry(directory.clone()).or_default();
            match File::new(path, text, None) {
                Ok(file) => parsed.push(file),
                Err(error) => sources.syntax_errors.push((
                    directory,
                    Problem::Syntax {
                        location: Location {
                            path: path.to_path_buf(),
                            line: error.location().line(),
                        },
                        message: error.message().to_string(),
                    },
                )),
            }
        }
        sources
    }

    pub(crate) fn syntax_problems(&self) -> impl Iterator<Item = Problem> {
        self.syntax_errors
            .iter()
            .map(|(_, problem)| problem.clone())
    }

    pub(crate) fn unsupported_resources(&self) -> Vec<Problem> {
        let mut found: BTreeMap<&str, (usize, Location)> = BTreeMap::new();
        for file in self.directories.values().flatten() {
            for block in file.body.blocks() {
                let Some((resource_type, _)) = resource_labels(block, "resource") else {
                    continue;
                };
                if matches!(catalog::classify(resource_type), Class::Unsupported) {
                    let location = file.location(block.span());
                    let entry = found
                        .entry(resource_type)
                        .or_insert_with(|| (0, location.clone()));
                    entry.0 += 1;
                    entry.1 = entry.1.clone().min(location);
                }
            }
        }
        found
            .into_iter()
            .map(
                |(resource_type, (count, location))| Problem::UnsupportedResource {
                    resource_type: resource_type.to_string(),
                    count,
                    location,
                },
            )
            .collect()
    }

    pub(crate) fn modules(&self) -> BTreeMap<&Path, Module<'_>> {
        self.directories
            .iter()
            .map(|(directory, files)| {
                let mut module = Module::new(files);
                module.has_syntax_error = self
                    .syntax_errors
                    .iter()
                    .any(|(failed, _)| failed == directory);
                (directory.as_path(), module)
            })
            .collect()
    }
}

fn resource_labels<'a>(block: &'a Block, keyword: &str) -> Option<(&'a str, &'a str)> {
    match block.labels.as_slice() {
        [resource_type, name] if block.ident.value().as_str() == keyword => {
            Some((resource_type.as_str(), name.as_str()))
        }
        _ => None,
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Declared<'s> {
    pub(crate) block: &'s Block,
    pub(crate) file: &'s File,
}

#[derive(Clone, Copy)]
pub(crate) struct Value<'s> {
    pub(crate) expression: &'s Expression,
    pub(crate) file: &'s File,
}

pub(crate) struct Resource<'s> {
    pub(crate) resource_type: &'s str,
    pub(crate) name: &'s str,
    pub(crate) declared: Declared<'s>,
}

pub(crate) struct Call<'s> {
    pub(crate) name: &'s str,
    pub(crate) source: &'s str,
    pub(crate) declared: Declared<'s>,
}

#[derive(Default)]
pub(crate) struct Module<'s> {
    pub(crate) resources: Vec<Resource<'s>>,
    pub(crate) data: HashMap<(&'s str, &'s str), Declared<'s>>,
    pub(crate) variable_defaults: HashMap<&'s str, Value<'s>>,
    pub(crate) locals: HashMap<&'s str, Value<'s>>,
    pub(crate) outputs: BTreeMap<&'s str, Value<'s>>,
    pub(crate) calls: Vec<Call<'s>>,
    pub(crate) has_syntax_error: bool,
    /// For a module that is written from a template.
    pub(crate) template: Option<&'s Identity>,
}

impl<'s> Module<'s> {
    pub(crate) fn new(files: &'s [File]) -> Self {
        let mut module = Self::default();
        for file in files {
            for block in file.body.blocks() {
                module.declare(Declared { block, file });
            }
        }
        module
    }

    fn declare(&mut self, declared: Declared<'s>) {
        let Declared { block, file } = declared;
        let label = block.labels.first().map(|label| label.as_str());
        match block.ident.value().as_str() {
            "resource" => {
                if let Some((resource_type, name)) = resource_labels(block, "resource") {
                    self.resources.push(Resource {
                        resource_type,
                        name,
                        declared,
                    });
                }
            }
            "data" => {
                if let Some(labels) = resource_labels(block, "data") {
                    self.data.insert(labels, declared);
                }
            }
            "variable" => {
                if let (Some(name), Some(attribute)) = (label, block.body.get_attribute("default"))
                {
                    let value = Value {
                        expression: &attribute.value,
                        file,
                    };
                    self.variable_defaults.insert(name, value);
                }
            }
            "locals" => {
                for attribute in block.body.attributes() {
                    let value = Value {
                        expression: &attribute.value,
                        file,
                    };
                    self.locals.insert(attribute.key.value().as_str(), value);
                }
            }
            "output" => {
                if let (Some(name), Some(attribute)) = (label, block.body.get_attribute("value")) {
                    let value = Value {
                        expression: &attribute.value,
                        file,
                    };
                    self.outputs.insert(name, value);
                }
            }
            "module" => {
                if let Some(name) = label {
                    let source = block
                        .body
                        .get_attribute("source")
                        .and_then(|attribute| attribute.value.as_str())
                        .unwrap_or_default();
                    self.calls.push(Call {
                        name,
                        source,
                        declared,
                    });
                }
            }
            _ => {}
        }
    }
}
