//! Finding the programs of Go code and what each of them uses.

mod header;
mod package;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component as PathPart, Path, PathBuf};
use std::rc::Rc;

use tree_sitter::Parser;

use self::header::Header;
use self::package::{DirectoryId, Import, Package, Reference, Target};
use crate::code::{Program, Uses};
use crate::libraries::{self, is_within};
use crate::model::{Language, Location, Role, SourceFile};

const NOT_APPLICATION_DIRECTORIES: [&str; 10] = [
    "example", "examples", "sample", "samples", "test", "tests", "e2e", "hack", "tools", "scripts",
];

const CALLED_THROUGH_INTERFACES: [&str; 57] = [
    "Accept",
    "AfterCreate",
    "AfterDelete",
    "AfterFind",
    "AfterSave",
    "AfterUpdate",
    "As",
    "BeforeCreate",
    "BeforeDelete",
    "BeforeSave",
    "BeforeUpdate",
    "Cleanup",
    "Close",
    "ConsumeClaim",
    "Enabled",
    "Error",
    "Format",
    "Handle",
    "HandleMessage",
    "Is",
    "Len",
    "Less",
    "LogValue",
    "MarshalBinary",
    "MarshalJSON",
    "MarshalText",
    "MarshalXML",
    "MarshalYAML",
    "Middleware",
    "NextRetry",
    "Open",
    "Pop",
    "ProcessTask",
    "Push",
    "Read",
    "ReadFrom",
    "Reconcile",
    "RoundTrip",
    "Run",
    "Scan",
    "Seek",
    "ServeHTTP",
    "Setup",
    "String",
    "Swap",
    "Timeout",
    "UnmarshalBinary",
    "UnmarshalJSON",
    "UnmarshalText",
    "UnmarshalXML",
    "UnmarshalYAML",
    "Unwrap",
    "Value",
    "WithAttrs",
    "WithGroup",
    "Work",
    "Write",
];

const LAMBDA: &str = "github.com/aws/aws-lambda-go/lambda";
const NET_HTTP: &str = "net/http";
const GRPC: &str = "google.golang.org/grpc";
const GIN: &str = "github.com/gin-gonic/gin";
const ECHO: &str = "github.com/labstack/echo";
const FIBER: &str = "github.com/gofiber/fiber";

fn is_go(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "go")
}

fn is_module_file(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == "go.mod")
}

pub(crate) fn is_source(path: &Path) -> bool {
    let is_test = path
        .file_name()
        .is_some_and(|name| name.to_string_lossy().ends_with("_test.go"));
    let is_ignored_by_go = path
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with(['.', '_']));
    let is_left_out = path.parent().is_some_and(|directory| {
        directory.components().any(|part| {
            let PathPart::Normal(part) = part else {
                return false;
            };
            let part = part.to_string_lossy();
            part == "vendor" || part == "testdata" || part.starts_with(['.', '_'])
        })
    });
    (is_go(path) || is_module_file(path)) && !is_test && !is_ignored_by_go && !is_left_out
}

struct Module<'a> {
    directory: &'a Path,
    path: &'a str,
}

struct Directory<'a> {
    path: &'a Path,
    package_name: &'a str,
    files: Vec<(&'a Path, &'a str)>,
}

impl<'a> Directory<'a> {
    /// Of files with more than one package name, those of `main` are the package when one of
    /// them declares `func main` without a build constraint.
    fn new(path: &'a Path, files: &[(&'a Path, &'a str, Header<'a>)]) -> Self {
        let other = files
            .iter()
            .map(|(_, _, header)| header.package_name)
            .find(|&name| name != "main");
        let has_unconstrained_main = files.iter().any(|(_, text, header)| {
            header.package_name == "main"
                && !header.is_constrained
                && text.lines().any(|line| line.starts_with("func main()"))
        });
        let package_name = other.filter(|_| !has_unconstrained_main).unwrap_or("main");
        let files = files
            .iter()
            .filter(|(_, _, header)| header.package_name == package_name)
            .map(|&(path, text, _)| (path, text))
            .collect();
        Self {
            path,
            package_name,
            files,
        }
    }
}

struct Repository<'a> {
    modules: Vec<Module<'a>>,
    directories: Vec<Directory<'a>>,
    ids: BTreeMap<&'a Path, DirectoryId>,
    parsed: Vec<Option<Rc<Package>>>,
    parser: Parser,
}

impl<'a> Repository<'a> {
    fn new(files: &[SourceFile<'a>]) -> Option<Self> {
        let ordered: BTreeMap<&Path, &str> = files
            .iter()
            .filter(|file| crate::is_source(file.path) && is_source(file.path))
            .map(|file| (file.path, file.text))
            .collect();
        let mut modules = Vec::new();
        let mut found: BTreeMap<&Path, Vec<(&Path, &str, Header<'_>)>> = BTreeMap::new();
        for (path, text) in ordered {
            let directory = path.parent().unwrap_or(Path::new(""));
            if is_module_file(path) {
                if let Some(path) = header::module_path(text) {
                    modules.push(Module { directory, path });
                }
            } else if let Some(header) = header::header_unless_left_out(text) {
                found
                    .entry(directory)
                    .or_default()
                    .push((path, text, header));
            }
        }
        if found.is_empty() {
            return None;
        }
        let mut parser = Parser::new();
        parser.set_language(&tree_sitter_go::LANGUAGE.into()).ok()?;
        let directories: Vec<Directory<'_>> = found
            .into_iter()
            .map(|(path, files)| Directory::new(path, &files))
            .collect();
        let ids = directories
            .iter()
            .enumerate()
            .map(|(id, directory)| (directory.path, id))
            .collect();
        Some(Self {
            modules,
            parsed: vec![None; directories.len()],
            directories,
            ids,
            parser,
        })
    }

    fn nearest_module_of(&self, directory: &Path) -> Option<&Module<'a>> {
        self.modules
            .iter()
            .filter(|module| directory.starts_with(module.directory))
            .max_by_key(|module| module.directory.components().count())
    }

    fn resolve_import(&self, importer: &Path, path: &str) -> Import {
        let own = self
            .nearest_module_of(importer)
            .map(|module| module.directory);
        let local = self
            .modules
            .iter()
            .filter_map(|module| {
                let rest = path.strip_prefix(module.path)?;
                let rest = match rest.strip_prefix('/') {
                    Some(rest) => rest,
                    None if rest.is_empty() => rest,
                    None => return None,
                };
                let &id = self.ids.get(module.directory.join(rest).as_path())?;
                Some(((module.path.len(), Some(module.directory) == own), id))
            })
            .max_by_key(|&(rank, _)| rank);
        match local {
            Some((_, id)) => Import {
                unaliased_name: self.directories[id].package_name.to_string(),
                target: Target::Local(id),
            },
            None => Import {
                unaliased_name: default_package_name(path).to_string(),
                target: Target::External {
                    path: path.into(),
                    library: libraries::go(path).map(Rc::new),
                },
            },
        }
    }

    fn package(&mut self, id: DirectoryId) -> Rc<Package> {
        if let Some(package) = &self.parsed[id] {
            return package.clone();
        }
        let directory = self.directories[id].path;
        let files = self.directories[id].files.clone();
        let mut parser = std::mem::take(&mut self.parser);
        let mut package = Package::default();
        for (path, text) in files {
            package.add_file(&mut parser, path, text, |imported| {
                self.resolve_import(directory, imported)
            });
        }
        self.parser = parser;
        package.finish(|target| match target {
            Target::Local(_) => true,
            Target::External { path, library } => library.is_some() || member_can_change_role(path),
        });
        let package = Rc::new(package);
        self.parsed[id] = Some(package.clone());
        package
    }
}

fn default_package_name(path: &str) -> &str {
    match path {
        "github.com/anthropics/anthropic-sdk-go" => return "anthropic",
        "github.com/microsoft/go-mssqldb" => return "mssql",
        _ => {}
    }
    let mut parts = path.rsplit('/');
    let mut name = parts.next().unwrap_or(path);
    while is_major_version(name) || is_api_version(name) {
        let Some(parent) = parts.next() else {
            break;
        };
        name = parent;
    }
    if let Some((stem, version)) = name.rsplit_once('.')
        && is_major_version(version)
    {
        name = stem;
    }
    let name = name.strip_suffix(".go").unwrap_or(name);
    let name = name.strip_prefix("go-").unwrap_or(name);
    let name = name.strip_suffix("-go").unwrap_or(name);
    name.rsplit('-').next().unwrap_or(name)
}

fn is_major_version(part: &str) -> bool {
    part.strip_prefix('v').is_some_and(|number| {
        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
    })
}

fn is_api_version(part: &str) -> bool {
    part.strip_prefix("apiv")
        .is_some_and(|version| version.starts_with(|c: char| c.is_ascii_digit()))
}

fn member_can_change_role(path: &str) -> bool {
    [LAMBDA, NET_HTTP, GRPC, GIN].contains(&path) || is_within(path, ECHO) || is_within(path, FIBER)
}

#[derive(Default)]
struct Signals {
    lambda: bool,
    serves: bool,
    gin: bool,
    run: bool,
    echo: bool,
    start: bool,
    fiber: bool,
    listen: bool,
}

impl Signals {
    fn member(&mut self, path: &str, name: &str) {
        match name {
            _ if path == LAMBDA => self.lambda |= name.starts_with("Start"),
            "ListenAndServe" | "ListenAndServeTLS" | "Serve" | "ServeTLS" if path == NET_HTTP => {
                self.serves = true;
            }
            "NewServer" if path == GRPC => self.serves = true,
            "New" | "Default" if path == GIN => self.gin = true,
            "New" if is_within(path, ECHO) => self.echo = true,
            "New" if is_within(path, FIBER) => self.fiber = true,
            _ => {}
        }
    }

    fn role(&self) -> Role {
        let started =
            (self.gin && self.run) || (self.echo && self.start) || (self.fiber && self.listen);
        if self.lambda {
            Role::LambdaFunction
        } else if self.serves || started {
            Role::Server
        } else {
            Role::Program
        }
    }
}

#[derive(Default)]
struct ProgramWalk {
    entered: HashSet<DirectoryId>,
    is_reached: HashMap<DirectoryId, Vec<bool>>,
    pending: Vec<(DirectoryId, usize)>,
    selected: HashSet<Rc<str>>,
    methods_awaiting_selection: HashMap<Rc<str>, Vec<(DirectoryId, usize)>>,
    uses: Uses,
    signals: Signals,
}

impl ProgramWalk {
    fn enter(&mut self, repository: &mut Repository<'_>, directory: DirectoryId) {
        let mut entering = vec![directory];
        while let Some(directory) = entering.pop() {
            if !self.entered.insert(directory) {
                continue;
            }
            let package = repository.package(directory);
            for &index in &package.inits {
                self.reach(&package, directory, index);
            }
            for blank in &package.blank_imports {
                match &blank.target {
                    Target::Local(imported) => entering.push(*imported),
                    Target::External { library, .. } => {
                        if let Some(library) = library {
                            self.uses.add(library, &blank.path, blank.line);
                        }
                    }
                }
            }
        }
    }

    fn reach(&mut self, package: &Package, directory: DirectoryId, index: usize) {
        let is_reached = self
            .is_reached
            .entry(directory)
            .or_insert_with(|| vec![false; package.declarations.len()]);
        if std::mem::replace(&mut is_reached[index], true) {
            return;
        }
        self.pending.push((directory, index));
        let declaration = &package.declarations[index];
        let methods = declaration
            .declared_type
            .as_ref()
            .and_then(|name| package.methods_by_receiver.get(name));
        for &method in methods.into_iter().flatten() {
            let Some(name) = &package.declarations[method].method_name else {
                continue;
            };
            if declaration.is_grpc_server
                || self.selected.contains(name)
                || CALLED_THROUGH_INTERFACES.contains(&&**name)
            {
                self.reach(package, directory, method);
            } else {
                self.methods_awaiting_selection
                    .entry(name.clone())
                    .or_default()
                    .push((directory, method));
            }
        }
    }

    fn select(&mut self, repository: &mut Repository<'_>, name: &Rc<str>) {
        if !self.selected.insert(name.clone()) {
            return;
        }
        for (directory, method) in self
            .methods_awaiting_selection
            .remove(name)
            .into_iter()
            .flatten()
        {
            let package = repository.package(directory);
            self.reach(&package, directory, method);
        }
    }

    fn reach_every_method(
        &mut self,
        repository: &mut Repository<'_>,
        directory: DirectoryId,
        type_name: &str,
    ) {
        let package = repository.package(directory);
        for &method in package
            .methods_by_receiver
            .get(type_name)
            .into_iter()
            .flatten()
        {
            self.reach(&package, directory, method);
        }
    }

    fn reach_named(&mut self, package: &Package, directory: DirectoryId, name: &str) {
        for &index in package.package_level.get(name).into_iter().flatten() {
            self.reach(package, directory, index);
        }
    }

    fn follow(&mut self, repository: &mut Repository<'_>) {
        while let Some((directory, index)) = self.pending.pop() {
            let package = repository.package(directory);
            let declaration = &package.declarations[index];
            let calls = declaration.calls;
            self.signals.serves |= calls.serve;
            self.signals.run |= calls.run;
            self.signals.start |= calls.start;
            self.signals.listen |= calls.listen;
            for (declared_in, name) in &declaration.passed_types {
                let declared_in = declared_in.unwrap_or(directory);
                self.reach_every_method(repository, declared_in, name);
            }
            for name in &declaration.selected {
                self.select(repository, name);
            }
            for reference in &declaration.references {
                match reference {
                    Reference::Unqualified(name) => {
                        self.reach_named(&package, directory, name);
                        if package.package_level.contains_key(name) {
                            continue;
                        }
                        for &imported in declaration.dot_imports.iter() {
                            self.enter(repository, imported);
                            let imported_package = repository.package(imported);
                            self.reach_named(&imported_package, imported, name);
                        }
                    }
                    Reference::Member {
                        target: Target::Local(imported),
                        name,
                        ..
                    } => {
                        self.enter(repository, *imported);
                        let imported_package = repository.package(*imported);
                        self.reach_named(&imported_package, *imported, name);
                    }
                    Reference::Member {
                        target:
                            Target::External {
                                path: imported,
                                library,
                            },
                        name,
                        path,
                        line,
                        is_use,
                    } => {
                        self.signals.member(imported, name);
                        if let Some(library) = library
                            && (*is_use || libraries::is_go_sql_driver(imported))
                        {
                            self.uses.add(library, path, *line);
                        }
                    }
                }
            }
        }
    }
}

fn program_name(directory: &Path, module: Option<&Module<'_>>) -> String {
    let named = match directory.file_name() {
        Some(name) if name == "cmd" => directory.parent().unwrap_or(directory),
        _ => directory,
    };
    if let Some(name) = named.file_name() {
        return name.to_string_lossy().into_owned();
    }
    let parts = module.map(|module| module.path.rsplit('/'));
    parts
        .and_then(|mut parts| parts.find(|part| !is_major_version(part)))
        .unwrap_or("main")
        .to_string()
}

fn is_left_out_program(directory: &Path) -> bool {
    directory.components().any(|part| {
        let part = part.as_os_str().to_string_lossy();
        NOT_APPLICATION_DIRECTORIES.contains(&&*part)
    })
}

pub(crate) fn programs(files: &[SourceFile<'_>]) -> Vec<Program> {
    let Some(mut repository) = Repository::new(files) else {
        return Vec::new();
    };
    let candidates: Vec<DirectoryId> = (0..repository.directories.len())
        .filter(|&id| {
            let directory = &repository.directories[id];
            directory.package_name == "main" && !is_left_out_program(directory.path)
        })
        .collect();
    let mut programs = Vec::new();
    for id in candidates {
        let package = repository.package(id);
        let Some((path, line)) = &package.main_function else {
            continue;
        };
        let mut walk = ProgramWalk::default();
        walk.enter(&mut repository, id);
        for index in 0..package.declarations.len() {
            walk.reach(&package, id, index);
        }
        walk.follow(&mut repository);
        let directory = repository.directories[id].path;
        let module = repository.nearest_module_of(directory);
        programs.push(Program {
            directory: directory.to_path_buf(),
            module: module.map_or_else(PathBuf::new, |module| module.directory.to_path_buf()),
            name: program_name(directory, module),
            language: Language::Go,
            role: walk.signals.role(),
            location: Location {
                path: path.to_path_buf(),
                line: *line,
            },
            uses: walk.uses,
        });
    }
    programs
}
