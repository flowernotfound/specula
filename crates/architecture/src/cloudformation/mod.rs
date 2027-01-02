//! Reads AWS SAM and CloudFormation templates, and writes each template with the parameter values
//! of one environment as the body of a Terraform root.

mod environments;
mod expression;
mod hcl;
mod rewrite;
mod samconfig;
mod serverless;
mod types;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

pub(crate) use environments::{ENVIRONMENT_VARIABLES, Known, Target};
pub(crate) use rewrite::ResourceNames;
pub(crate) use serverless::CONNECTOR_TYPE;

use crate::document::{self, Node};
use crate::model::{Location, Problem, SourceFile};
use crate::root;
use crate::source::File;

/// The parts of a template, and the values of its parameters, that all templates together can be
/// written from. A template over what is left is returned with its components only.
pub(crate) const MAX_WRITTEN: usize = 4_000_000;

const EXTENSIONS: [&str; 4] = ["json", "yml", "yaml", "template"];
const TEMPLATE_WORDS: [&str; 4] = ["template", "cloudformation", "cfn", "sam"];
const TEMPLATE_DIRECTORIES: [&str; 3] = ["cloudformation", "cfn", "sam"];
/// The templates that a `samconfig` without `template_file` is for, the first that exists.
const DEFAULT_TEMPLATES: [&str; 3] = ["template.yaml", "template.yml", "template.json"];
const UNREADABLE_TEMPLATE: &str = "the template could not be analyzed";

pub(crate) fn is_source(path: &Path) -> bool {
    is_samconfig(path) || is_template_name(path)
}

fn is_samconfig(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| samconfig::FILE_NAMES.iter().any(|found| name == *found))
}

fn is_template_name(path: &Path) -> bool {
    let has_extension = path
        .extension()
        .is_some_and(|extension| EXTENSIONS.iter().any(|wanted| extension == *wanted));
    let lower = |name: &std::ffi::OsStr| name.to_string_lossy().to_lowercase();
    let has_word = path.file_stem().is_some_and(|stem| {
        lower(stem)
            .split(['-', '_', '.'])
            .any(|word| TEMPLATE_WORDS.contains(&word))
    });
    let is_in_directory = path
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| TEMPLATE_DIRECTORIES.contains(&lower(name).as_str()));
    has_extension && (has_word || is_in_directory)
}

struct Template {
    path: PathBuf,
    root: Node,
}

/// The templates of a repository and the `samconfig` files next to them.
#[derive(Default)]
pub(crate) struct Templates {
    templates: Vec<Template>,
    /// By directory, then by environment.
    configurations: BTreeMap<PathBuf, BTreeMap<String, samconfig::Environment>>,
}

pub(crate) struct Planned<'t> {
    template: &'t Template,
    environment: Option<&'t samconfig::Environment>,
    pub(crate) target: Target,
}

pub(crate) struct Written<'t> {
    pub(crate) directory: &'t Path,
    pub(crate) file: File,
    pub(crate) identity: Identity,
    pub(crate) target: Target,
}

pub(crate) struct Identity {
    pub(crate) file_name: String,
    pub(crate) names: ResourceNames,
}

fn directory(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new(""))
}

fn is_template(root: &Node) -> bool {
    rewrite::resources(root).any(|(_, resource_type, _)| resource_type.starts_with("AWS::"))
}

pub(crate) fn read(files: &[SourceFile<'_>]) -> (Templates, Vec<Problem>) {
    let sources: BTreeMap<&Path, &str> = files
        .iter()
        .filter(|file| crate::is_source(file.path) && is_source(file.path))
        .map(|file| {
            let text = file.text.strip_prefix('\u{feff}').unwrap_or(file.text);
            (file.path, text)
        })
        .collect();
    let mut found = Templates::default();
    let mut problems = Vec::new();
    let mut syntax = |path: &Path, line: usize, message: String| {
        let location = Location {
            path: path.to_path_buf(),
            line,
        };
        problems.push(Problem::Syntax { location, message });
    };
    for name in samconfig::FILE_NAMES {
        for (&path, &text) in &sources {
            if path.file_name().is_none_or(|found| found != name)
                || found.configurations.contains_key(directory(path))
            {
                continue;
            }
            let environments = samconfig::parse(name, text).unwrap_or_else(|error| {
                syntax(path, error.line, error.message);
                BTreeMap::new()
            });
            found
                .configurations
                .insert(directory(path).to_path_buf(), environments);
        }
    }
    for (&path, &text) in &sources {
        if is_samconfig(path) || !text.contains("AWS::") {
            continue;
        }
        match document::parse(text) {
            Ok(Some(root)) if is_template(&root) => found.templates.push(Template {
                path: path.to_path_buf(),
                root,
            }),
            Ok(_) => {}
            Err(error) => syntax(path, error.line, error.message),
        }
    }
    problems.extend(found.unsupported_resources());
    (found, problems)
}

impl Templates {
    fn unsupported_resources(&self) -> Vec<Problem> {
        let mut found: BTreeMap<&str, (usize, Location)> = BTreeMap::new();
        for template in &self.templates {
            for (_, resource_type, resource) in rewrite::resources(&template.root) {
                if types::terraform_type(resource_type).is_some()
                    || types::is_supplementary(resource_type)
                {
                    continue;
                }
                let location = Location {
                    path: template.path.clone(),
                    line: resource.key_line,
                };
                let entry = found
                    .entry(resource_type)
                    .or_insert_with(|| (0, location.clone()));
                entry.0 += 1;
                entry.1 = entry.1.clone().min(location);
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

    pub(crate) fn plan(&self, known: &mut Known) -> Vec<Planned<'_>> {
        let mut paths = BTreeSet::new();
        paths.extend(
            self.templates
                .iter()
                .map(|template| template.path.as_path()),
        );
        let mut named: HashMap<PathBuf, Vec<(&Path, &str, &samconfig::Environment)>> =
            HashMap::new();
        for (own, configured) in &self.configurations {
            for (name, environment) in configured {
                let template = match &environment.template {
                    Some(written) => root::join(own, written),
                    None => DEFAULT_TEMPLATES
                        .iter()
                        .map(|name| own.join(name))
                        .find(|path| paths.contains(path.as_path())),
                };
                if let Some(template) = template {
                    let found = named.entry(template).or_default();
                    found.push((own, name, environment));
                }
            }
        }
        let mut planned = Vec::new();
        for template in &self.templates {
            let directory = directory(&template.path);
            let mut found = named.remove(&template.path).unwrap_or_default();
            found.sort_by_key(|&(own, ..)| own != directory);
            let mut environments = Vec::new();
            let mut default = None;
            for (_, name, environment) in found {
                if name == samconfig::DEFAULT_ENVIRONMENT {
                    default.get_or_insert(environment);
                } else {
                    environments.push((name, environment));
                }
            }
            let of_path = root::environment_of_file(&template.path);
            let secrets = template.root.get("Parameters").map(Node::entries);
            let secrets = secrets
                .unwrap_or_default()
                .iter()
                .filter(|(_, parameter)| expression::is_secret(parameter))
                .map(|(name, _)| name.as_str())
                .collect();
            let limit = environments::environment_limit(template.root.size());
            let placements =
                environments::place(known, &environments, default, of_path, &secrets, limit);
            planned.extend(placements.into_iter().map(|placement| Planned {
                template,
                environment: placement.environment,
                target: placement.target,
            }));
        }
        planned
    }
}

pub(crate) fn write<'t>(
    planned: Vec<Planned<'t>>,
    limit: usize,
) -> (Vec<Written<'t>>, Vec<Problem>) {
    let mut left = limit;
    let mut written = Vec::new();
    let mut problems = Vec::new();
    let no_values = BTreeMap::new();
    for Planned {
        template,
        environment,
        target,
    } in planned
    {
        let values = environment.map_or(&no_values, |environment| &environment.values);
        let rewritten = rewrite::rewrite(&template.root, &template.path, values, left);
        left = rewritten.writable_left;
        match File::generated(&template.path, &rewritten.text, rewritten.origins) {
            Ok(file) => written.push(Written {
                directory: directory(&template.path),
                file,
                identity: Identity {
                    file_name: template
                        .path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    names: rewritten.names,
                },
                target,
            }),
            // The message of the parser can hold a part of the generated code, and so a value.
            Err(_) => problems.push(Problem::Syntax {
                location: Location {
                    path: template.path.clone(),
                    line: 1,
                },
                message: UNREADABLE_TEMPLATE.to_string(),
            }),
        }
    }
    (written, problems)
}
