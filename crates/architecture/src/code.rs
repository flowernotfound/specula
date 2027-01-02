//! The diagram of the programs found in the code and what they use.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::libraries::Library;
use crate::model::{
    Component, ComponentId, Dependency, Detail, Diagram, Evidence, Kind, Language, Location, Role,
    Rule, Scope,
};

pub(crate) struct Program {
    pub(crate) directory: PathBuf,
    /// The directory of the module of the program.
    pub(crate) module: PathBuf,
    pub(crate) name: String,
    pub(crate) language: Language,
    pub(crate) role: Role,
    pub(crate) location: Location,
    pub(crate) uses: Uses,
}

/// What a program uses, by identifier, with the lines that refer to it.
#[derive(Default)]
pub(crate) struct Uses(BTreeMap<String, (Rc<Library>, BTreeSet<Location>)>);

impl Uses {
    pub(crate) fn add(&mut self, library: &Rc<Library>, path: &Path, line: usize) {
        let (_, locations) = self
            .0
            .entry(library.used_id.to_string())
            .or_insert_with(|| (library.clone(), BTreeSet::new()));
        locations.insert(Location {
            path: path.to_path_buf(),
            line,
        });
    }
}

/// `None` when there is no program.
pub(crate) fn diagram(programs: Vec<Program>) -> Option<Diagram> {
    if programs.is_empty() {
        return None;
    }
    let mut components = Vec::new();
    let mut dependencies = Vec::new();
    let mut used: BTreeMap<&str, (&Library, Location)> = BTreeMap::new();
    for program in &programs {
        let id = ComponentId::new(&program.directory, "main");
        components.push(Component {
            id: id.clone(),
            name: program.name.clone(),
            kind: match program.role {
                Role::LambdaFunction => Kind::Function,
                Role::Server => Kind::Server,
                Role::Program => Kind::Program,
            },
            detail: Detail::Program {
                language: program.language,
                role: program.role,
            },
            root: Some(program.module.clone()),
            location: program.location.clone(),
        });
        for (identifier, (library, locations)) in &program.uses.0 {
            let Some(first) = locations.first() else {
                continue;
            };
            let (_, location) = used
                .entry(identifier.as_str())
                .or_insert_with(|| (library, first.clone()));
            if first < location {
                *location = first.clone();
            }
            dependencies.push(Dependency {
                from: id.clone(),
                to: ComponentId::used(identifier),
                evidence: locations
                    .iter()
                    .map(|location| Evidence {
                        location: location.clone(),
                        rule: Rule::Library,
                    })
                    .collect(),
            });
        }
    }
    components.extend(
        used.into_iter()
            .map(|(identifier, (library, location))| Component {
                id: ComponentId::used(identifier),
                name: library.name.to_string(),
                kind: library.kind,
                detail: Detail::Used,
                root: None,
                location,
            }),
    );
    components.sort_by(|a, b| a.id.cmp(&b.id));
    dependencies.sort_by(|a, b| (&a.from, &a.to).cmp(&(&b.from, &b.to)));
    Some(Diagram {
        scope: Scope::Code,
        components,
        dependencies,
    })
}
