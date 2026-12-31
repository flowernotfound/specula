mod environments;
mod modules;
mod problems;
mod references;
mod rules;

use std::path::Path;

use crate::{Architecture, Diagram, SourceFile, analyze};

fn analyze_files(files: &[(&str, &str)]) -> Architecture {
    let files: Vec<SourceFile<'_>> = files
        .iter()
        .map(|&(path, text)| SourceFile {
            path: Path::new(path),
            text,
        })
        .collect();
    analyze(&files)
}

/// Each component ID of every diagram, without the prefix of the repository root.
fn components(architecture: &Architecture) -> Vec<String> {
    architecture
        .diagrams
        .iter()
        .flat_map(|diagram| &diagram.components)
        .map(|component| component.id.as_str().replace(".:", ""))
        .collect()
}

/// Each dependency of every diagram as `from -> to | Rule path:line`.
fn dependencies(architecture: &Architecture) -> Vec<String> {
    architecture
        .diagrams
        .iter()
        .flat_map(diagram_dependencies)
        .collect()
}

fn diagram_dependencies(diagram: &Diagram) -> Vec<String> {
    diagram
        .dependencies
        .iter()
        .map(|dependency| {
            let evidence: Vec<String> = dependency
                .evidence
                .iter()
                .map(|evidence| {
                    format!(
                        "{:?} {}:{}",
                        evidence.rule,
                        evidence.location.path.display(),
                        evidence.location.line
                    )
                })
                .collect();
            format!(
                "{} -> {} | {}",
                dependency.from.as_str().replace(".:", ""),
                dependency.to.as_str().replace(".:", ""),
                evidence.join(", ")
            )
        })
        .collect()
}
