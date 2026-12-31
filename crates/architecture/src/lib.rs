//! Analyzes Terraform (AWS) files and ECS task definition files into components and the
//! dependencies between them.

mod catalog;
mod document;
mod ecs;
mod model;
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

pub use model::{
    Architecture, Component, ComponentId, Dependency, Diagram, Evidence, Kind, Location, Problem,
    Rule, SourceFile,
};
use tree::{Node, NodeSource};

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
    let sources = source::Sources::parse(files);
    let mut problems = BTreeSet::new();
    problems.extend(sources.syntax_problems());
    problems.extend(sources.unsupported_resources());
    let (definitions, definition_problems) = ecs::read(files);
    problems.extend(definition_problems);

    let modules = sources.modules();
    let mut expander = tree::Expander::new(&modules);
    let mut trees = expander.expand_roots();
    let placement = placement::place(&trees, &definitions);
    let mut groups: BTreeMap<Option<String>, Group> = BTreeMap::new();
    for ((environment, index), definitions) in placement.roots {
        let tree = &mut trees[index];
        let resources = tree.nodes.len();
        tree.nodes
            .extend(definitions.into_iter().map(|definition| Node {
                instance: 0,
                source: NodeSource::Definition(definition),
            }));
        let (components, dependencies) = rules::analyze(tree);
        tree.nodes.truncate(resources);
        let group = groups.entry(environment).or_default();
        group.has_problem |= tree.has_problem;
        group.components.extend(components);
        group.dependencies.extend(dependencies);
    }
    for (environment, definition) in placement.alone {
        let group = groups.entry(environment).or_default();
        group
            .components
            .push(definition.component(&definition.directory));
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

#[derive(Default)]
struct Group {
    components: Vec<Component>,
    dependencies: Vec<Dependency>,
    has_problem: bool,
}
