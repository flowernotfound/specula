//! Prints the analysis of a directory: `cargo run -p architecture --example dump -- <directory>`.

use std::path::PathBuf;
use std::time::Instant;

use architecture::{Detail, Problem, Scope, SourceFile};

fn main() {
    let Some(root) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("Usage: dump <directory>");
        std::process::exit(2);
    };
    let started = Instant::now();
    let texts: Vec<(PathBuf, String)> = project::list_files(&root)
        .into_iter()
        .filter(|path| architecture::is_source(path))
        .filter_map(|path| match std::fs::read_to_string(root.join(&path)) {
            Ok(text) => Some((path, text)),
            Err(error) => {
                eprintln!("{}: {error}", path.display());
                None
            }
        })
        .collect();
    let files: Vec<SourceFile<'_>> = texts
        .iter()
        .map(|(path, text)| SourceFile { path, text })
        .collect();
    let read = started.elapsed();
    let result = architecture::analyze(&files);
    let analyzed = started.elapsed() - read;

    for diagram in &result.diagrams {
        println!(
            "diagram {}: {} components, {} dependencies",
            match &diagram.scope {
                Scope::Code => "(code)",
                Scope::Environment(environment) => environment.as_deref().unwrap_or("(none)"),
            },
            diagram.components.len(),
            diagram.dependencies.len()
        );
        for component in &diagram.components {
            let detail = match component.detail {
                Detail::Service(service) => service.to_string(),
                Detail::Program { language, role } => format!("{language:?} {role:?}"),
                Detail::Used => "used".to_string(),
            };
            println!(
                "  component {} [{:?}, {}] {} ({}:{})",
                component.id,
                component.kind,
                detail,
                component.name,
                component.location.path.display(),
                component.location.line
            );
        }
        for dependency in &diagram.dependencies {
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
            println!(
                "  dependency {} -> {} | {}",
                dependency.from,
                dependency.to,
                evidence.join(", ")
            );
        }
    }
    for problem in &result.problems {
        match problem {
            Problem::Syntax { location, message } => println!(
                "problem syntax {}:{} {message}",
                location.path.display(),
                location.line
            ),
            Problem::UnresolvedModule { location, source } => println!(
                "problem module {}:{} {source}",
                location.path.display(),
                location.line
            ),
            Problem::MissingDefinition { location, path } => println!(
                "problem definition {}:{} {path}",
                location.path.display(),
                location.line
            ),
            Problem::UnsupportedResource {
                resource_type,
                count,
                location,
            } => println!(
                "problem resource {resource_type} x{count} {}:{}",
                location.path.display(),
                location.line
            ),
        }
    }
    eprintln!(
        "{} files, {} problems, read {read:?}, analyzed {analyzed:?}",
        files.len(),
        result.problems.len()
    );
}
