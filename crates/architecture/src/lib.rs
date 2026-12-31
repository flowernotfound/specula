//! Analyzes Terraform (AWS) files into components and the dependencies between them.

mod catalog;
mod model;
mod policy;
mod resolve;
mod root;
mod rules;
mod source;
#[cfg(test)]
mod tests;
mod tree;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub use model::{
    Architecture, Component, ComponentId, Dependency, Diagram, Evidence, Kind, Location, Problem,
    Rule, SourceFile,
};

/// Returns whether `analyze` reads the file at `path`, a path relative to the repository root.
/// Files under `.terraform`, where Terraform downloads modules, are not sources.
pub fn is_source(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "tf")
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

    let modules = sources.modules();
    let mut expander = tree::Expander::new(&modules);
    let mut groups: BTreeMap<Option<String>, Group> = BTreeMap::new();
    for tree in expander.expand_roots() {
        let (components, dependencies) = rules::analyze(&tree);
        let group = groups.entry(root::environment(&tree.root)).or_default();
        group.has_problem |= tree.has_problem;
        group.components.extend(components);
        group.dependencies.extend(dependencies);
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
