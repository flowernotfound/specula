//! Analyzes Terraform (AWS) files and ECS task definition files into components and the
//! dependencies between them.

mod catalog;
mod document;
mod ecs;
mod eval;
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

use eval::{Budget, MAX_WORK_PER_ANALYSIS};
pub use model::{
    Architecture, Component, ComponentId, Dependency, Diagram, Evidence, Kind, Location, Problem,
    Rule, SourceFile,
};
use tree::{Node, NodeSource, Tree};

/// Returns whether `analyze` reads the file at `path`, a path relative to the repository root:
/// Terraform files, JSON and YAML files named like ECS definitions or ecspresso configurations,
/// and JSON and YAML files in a directory named like task definitions.
/// Files under `.terraform`, where Terraform downloads modules, are not sources.
pub fn is_source(path: &Path) -> bool {
    (source::is_terraform(path) || ecs::is_source(path))
        && !path
            .components()
            .any(|part| part.as_os_str() == ".terraform")
}

/// Analyzes the files for which `is_source` returns true and ignores the others.
/// The order of `files` does not change the result.
pub fn analyze(files: &[SourceFile<'_>]) -> Architecture {
    analyze_within(files, MAX_WORK_PER_ANALYSIS)
}

fn analyze_within(files: &[SourceFile<'_>], work: usize) -> Architecture {
    let sources = source::Sources::parse(files);
    let mut problems = BTreeSet::new();
    problems.extend(sources.syntax_problems());
    problems.extend(sources.unsupported_resources());
    let (definitions, definition_problems) = ecs::read(files);
    problems.extend(definition_problems);

    let modules = sources.modules();
    let no_module = source::Module::default();
    let mut expander = tree::Expander::new(&modules);
    let trees = expander.expand_roots();
    let placement = placement::place(&trees, &definitions);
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
        let root = tree.add_empty_root(&no_module, &definition.directory, has_environment);
        tree.nodes.push(Node {
            instance: root,
            source: NodeSource::Definition(definition),
        });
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
                environment,
                components: group.components,
                dependencies: group.dependencies,
            }
        })
        .collect();
    diagrams.sort_by(|a, b| {
        b.components
            .len()
            .cmp(&a.components.len())
            .then_with(|| a.environment.cmp(&b.environment))
    });
    Architecture {
        diagrams,
        problems: problems.into_iter().collect(),
    }
}

struct Group {
    components: Vec<Component>,
    dependencies: Vec<Dependency>,
    has_problem: bool,
}
