//! Analyzes Go code, Terraform (AWS) files, ECS task definition files and AWS SAM and
//! CloudFormation templates into components and the dependencies between them.

mod catalog;
mod cloudformation;
mod code;
mod document;
mod ecs;
mod eval;
mod generated;
mod go;
mod libraries;
mod model;
mod names;
mod pattern;
mod placement;
mod policy;
mod resolve;
mod root;
mod rules;
mod source;
mod template;
#[cfg(test)]
mod tests;
mod tfstate;
mod tree;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use cloudformation::{Known, Target};
use eval::{Budget, MAX_WORK_PER_ANALYSIS};
pub use model::{
    Architecture, Component, ComponentId, Dependency, Detail, Diagram, Evidence, Kind, Language,
    Location, Problem, Role, Rule, Scope, SourceFile,
};
use tree::{Node, NodeSource, Tree};

const GENERATED_DIRECTORIES: [&str; 3] = [".terraform", ".aws-sam", "cdk.out"];

/// Returns whether `analyze` reads the file at `path`, a path relative to the repository root:
/// Terraform files, JSON and YAML files named like ECS definitions or ecspresso configurations,
/// JSON and YAML files in a directory named like task definitions, `samconfig` files, and files
/// named like templates or in a directory named like templates, `go.mod` files and Go files.
/// Go test files are not sources, nor are files whose names start with `.` or `_`, nor Go files
/// and `go.mod` files under `vendor`, `testdata` or a directory whose name starts with `.` or `_`.
/// Files in the directories that Terraform, `sam build` and the CDK write are not sources.
pub fn is_source(path: &Path) -> bool {
    (source::is_terraform(path)
        || ecs::is_source(path)
        || cloudformation::is_source(path)
        || go::is_source(path))
        && !path.components().any(|part| {
            GENERATED_DIRECTORIES
                .iter()
                .any(|directory| part.as_os_str() == *directory)
        })
}

/// Analyzes the files for which `is_source` returns true and ignores the others.
/// The order of `files` does not change the result.
pub fn analyze(files: &[SourceFile<'_>]) -> Architecture {
    analyze_within(files, MAX_WORK_PER_ANALYSIS)
}

fn analyze_within(files: &[SourceFile<'_>], work: usize) -> Architecture {
    analyze_limited(files, work, cloudformation::MAX_WRITTEN)
}

fn analyze_limited(files: &[SourceFile<'_>], work: usize, written: usize) -> Architecture {
    let sources = source::Sources::parse(files);
    let mut problems = BTreeSet::new();
    problems.extend(sources.syntax_problems());
    problems.extend(sources.unsupported_resources());
    let (definitions, definition_problems) = ecs::read(files);
    problems.extend(definition_problems);
    let (templates, template_problems) = cloudformation::read(files);
    problems.extend(template_problems);

    let modules = sources.modules();
    let no_module = source::Module::default();
    let mut expander = tree::Expander::new(&modules);
    let trees = expander.expand_roots();
    let placement = placement::place(&trees, &definitions);

    let mut known = known_environments(&trees);
    let environments_of_definitions = placement
        .roots
        .keys()
        .map(|(environment, _)| environment)
        .chain(placement.alone.iter().map(|(environment, _)| environment));
    for environment in environments_of_definitions.flatten() {
        known.add(environment);
    }
    let (written, written_problems) = cloudformation::write(templates.plan(&mut known), written);
    problems.extend(written_problems);
    let template_modules: Vec<source::Module<'_>> = written
        .iter()
        .map(|template| {
            let mut module = source::Module::new(std::slice::from_ref(&template.file));
            module.template = Some(&template.identity);
            module
        })
        .collect();

    let mut environments: BTreeMap<Option<String>, Tree<'_>> = BTreeMap::new();
    for ((environment, index), definitions) in placement.roots {
        let tree = environments.entry(environment).or_default();
        let root = tree.include(&trees[index]);
        tree.nodes
            .extend(definitions.into_iter().map(|definition| Node {
                instance: root,
                source: NodeSource::Definition(definition),
            }));
    }
    for (environment, definition) in placement.alone {
        let has_environment = environment.is_some();
        let tree = environments.entry(environment).or_default();
        let root = tree.add_root(&no_module, &definition.directory, has_environment);
        tree.nodes.push(Node {
            instance: root,
            source: NodeSource::Definition(definition),
        });
    }
    let mut found = Vec::new();
    for (template, module) in written.iter().zip(&template_modules) {
        match &template.target {
            Target::Environment(environment) => {
                let tree = environments.entry(Some(environment.clone())).or_default();
                tree.add_root(module, template.directory, true);
            }
            Target::Found => found.push((template, module)),
        }
    }
    let chosen = environments_by_dependencies(&environments, &found, work);
    for ((template, module), chosen) in found.into_iter().zip(chosen) {
        let has_environment = !chosen.is_empty();
        let chosen = if has_environment {
            chosen.into_iter().map(Some).collect()
        } else {
            vec![None]
        };
        for environment in chosen {
            let tree = environments.entry(environment).or_default();
            tree.add_root(module, template.directory, has_environment);
        }
    }
    let budget = Budget::new(work);
    let mut groups: BTreeMap<Option<String>, Group> = BTreeMap::new();
    for (environment, tree) in &environments {
        let (components, dependencies) = rules::analyze(tree, &budget);
        groups.insert(
            environment.clone(),
            Group {
                components,
                dependencies,
                has_problem: tree.has_problem,
            },
        );
    }
    problems.extend(expander.into_problems());

    let mut diagrams: Vec<Diagram> = groups
        .into_iter()
        .filter(|(_, group)| group.has_problem || !group.components.is_empty())
        .map(|(environment, mut group)| {
            group.components.sort_by(|a, b| a.id.cmp(&b.id));
            group
                .dependencies
                .sort_by(|a, b| (&a.from, &a.to).cmp(&(&b.from, &b.to)));
            Diagram {
                scope: Scope::Environment(environment),
                components: group.components,
                dependencies: group.dependencies,
            }
        })
        .collect();
    diagrams.sort_by(|a, b| {
        b.components
            .len()
            .cmp(&a.components.len())
            .then_with(|| environment_of(a).cmp(&environment_of(b)))
    });
    if let Some(diagram) = code::diagram(go::programs(files)) {
        diagrams.insert(0, diagram);
    }
    Architecture {
        diagrams,
        problems: problems.into_iter().collect(),
    }
}

fn environment_of(diagram: &Diagram) -> Option<&str> {
    match &diagram.scope {
        Scope::Environment(environment) => environment.as_deref(),
        Scope::Code => None,
    }
}

fn known_environments(trees: &[Tree<'_>]) -> Known {
    let mut known = Known::default();
    for tree in trees {
        let Some(environment) = root::environment(tree.first_root_directory()) else {
            continue;
        };
        known.add(&environment);
        let defaults = &tree.instances[0].module.variable_defaults;
        for name in cloudformation::ENVIRONMENT_VARIABLES {
            let default = defaults.get(name);
            if let Some(value) = default.and_then(|default| default.expression.as_str()) {
                known.add_variable_default(&environment, value);
            }
        }
    }
    known
}

/// For each of `templates`, the environments in which one of its components depends on a
/// component that is not of `templates`, or the other way around.
fn environments_by_dependencies<'a>(
    environments: &BTreeMap<Option<String>, Tree<'a>>,
    templates: &[(&cloudformation::Written<'a>, &'a source::Module<'a>)],
    work: usize,
) -> Vec<Vec<String>> {
    let mut chosen: Vec<Vec<String>> = templates.iter().map(|_| Vec::new()).collect();
    if templates.is_empty() {
        return chosen;
    }
    let prefixes: Vec<String> = templates
        .iter()
        .map(|(template, _)| {
            let file = format!("{}/", template.identity.file_name);
            ComponentId::new(template.directory, &file).to_string()
        })
        .collect();
    let position = |id: &ComponentId| {
        prefixes
            .iter()
            .position(|prefix| id.as_str().starts_with(prefix.as_str()))
    };
    let budget = Budget::new(work);
    for (environment, tree) in environments {
        let Some(environment) = environment else {
            continue;
        };
        if !rules::has_components(tree) {
            continue;
        }
        let mut trial = Tree::default();
        trial.include(tree);
        for &(template, module) in templates {
            trial.add_root(module, template.directory, true);
        }
        let (_, dependencies) = rules::analyze(&trial, &budget);
        let mut found = BTreeSet::new();
        for dependency in &dependencies {
            match (position(&dependency.from), position(&dependency.to)) {
                (Some(template), None) | (None, Some(template)) => {
                    found.insert(template);
                }
                _ => {}
            }
        }
        for template in found {
            chosen[template].push(environment.clone());
        }
    }
    chosen
}

struct Group {
    components: Vec<Component>,
    dependencies: Vec<Dependency>,
    has_problem: bool,
}
