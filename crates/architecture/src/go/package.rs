//! The declarations of a package and what each of them refers to, read from syntax trees.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use tree_sitter::{Node, Parser, TreeCursor};

use crate::libraries::Library;

/// The index of a directory of the repository that has Go files.
pub(super) type DirectoryId = usize;

/// What an import path leads to.
#[derive(Clone)]
pub(super) enum Target {
    /// A package of the repository.
    Local(DirectoryId),
    External {
        path: Rc<str>,
        library: Option<&'static Library>,
    },
}

pub(super) struct Import {
    /// The name that refers to the package in a file that gives it no other name.
    pub(super) name: String,
    pub(super) target: Target,
}

pub(super) enum Reference {
    /// A name of the package itself, or of a package imported with `.`.
    Name(Rc<str>),
    /// `name` of an imported package.
    Member {
        target: Target,
        name: Rc<str>,
        path: Rc<Path>,
        line: usize,
    },
}

/// The method calls that start a server, whatever their receivers are.
#[derive(Default, Clone, Copy)]
pub(super) struct Calls {
    /// `ListenAndServe`, or `Serve` in a file that imports `net` or `net/http`.
    pub(super) serve: bool,
    pub(super) run: bool,
    pub(super) start: bool,
    pub(super) listen: bool,
}

#[derive(Default)]
pub(super) struct Declaration {
    /// The name of the type that the declaration declares.
    pub(super) type_name: Option<Rc<str>>,
    pub(super) references: Vec<Reference>,
    pub(super) calls: Calls,
    /// The packages that its file imports with `.`.
    pub(super) dot_imports: Rc<[DirectoryId]>,
}

/// An `import _`.
pub(super) struct Blank {
    pub(super) target: Target,
    pub(super) path: Rc<Path>,
    pub(super) line: usize,
}

#[derive(Default)]
pub(super) struct Package {
    pub(super) declarations: Vec<Declaration>,
    /// The functions, types, variables and constants by name.
    pub(super) named: HashMap<Rc<str>, Vec<usize>>,
    /// The methods by the name of the type of their receivers.
    pub(super) methods: HashMap<Rc<str>, Vec<usize>>,
    pub(super) inits: Vec<usize>,
    pub(super) blanks: Vec<Blank>,
    /// The path and the line of `func main`.
    pub(super) main: Option<(Rc<Path>, usize)>,
}

#[derive(Default)]
struct Imports {
    names: HashMap<String, Target>,
    dots: Rc<[DirectoryId]>,
    net: bool,
}

impl Package {
    /// Drops the references that lead nowhere: names that the package does not declare, unless it
    /// imports with `.`, and members of external packages that `matters` rejects.
    pub(super) fn prune(&mut self, matters: impl Fn(&Target) -> bool) {
        for declaration in &mut self.declarations {
            let has_dot_imports = !declaration.dot_imports.is_empty();
            declaration.references.retain(|reference| match reference {
                Reference::Name(name) => has_dot_imports || self.named.contains_key(name),
                Reference::Member { target, .. } => matters(target),
            });
        }
    }

    pub(super) fn add_file(
        &mut self,
        parser: &mut Parser,
        path: &Path,
        text: &str,
        import: impl Fn(&str) -> Import,
    ) {
        let Some(tree) = parser.parse(text, None) else {
            return;
        };
        let path: Rc<Path> = path.into();
        let root = tree.root_node();
        let mut cursor = root.walk();
        let mut imports = Imports::default();
        let mut dots = Vec::new();
        for declaration in root.named_children(&mut cursor) {
            if declaration.kind() != "import_declaration" {
                continue;
            }
            for spec in import_specs(declaration) {
                let Some(written) = spec.child_by_field_name("path") else {
                    continue;
                };
                let written = text_of(written, text).trim_matches(['"', '`']);
                imports.net |= written == "net" || written == "net/http";
                let found = import(written);
                let alias = spec.child_by_field_name("name");
                match alias.map(|alias| text_of(alias, text)) {
                    Some("_") => self.blanks.push(Blank {
                        target: found.target,
                        path: path.clone(),
                        line: line_of(spec),
                    }),
                    Some(".") => {
                        if let Target::Local(directory) = found.target {
                            dots.push(directory);
                        }
                    }
                    Some(alias) => {
                        imports.names.insert(alias.to_string(), found.target);
                    }
                    None => {
                        imports.names.insert(found.name, found.target);
                    }
                }
            }
        }
        imports.dots = dots.into();
        for node in root.named_children(&mut cursor) {
            match node.kind() {
                "function_declaration" => {
                    let Some(name) = name_of(node, text) else {
                        continue;
                    };
                    let index = self.declare(node, text, &path, &imports, None);
                    match &*name {
                        "init" => self.inits.push(index),
                        "main" => {
                            self.main = Some((path.clone(), line_of(node)));
                            self.named.entry(name).or_default().push(index);
                        }
                        _ => self.named.entry(name).or_default().push(index),
                    }
                }
                "method_declaration" => {
                    let index = self.declare(node, text, &path, &imports, None);
                    if let Some(receiver) = receiver_type(node, text) {
                        self.methods.entry(receiver).or_default().push(index);
                    }
                }
                "type_declaration" | "var_declaration" | "const_declaration" => {
                    for spec in specs(node) {
                        let is_type = node.kind() == "type_declaration";
                        let mut names = spec.walk();
                        let names: Vec<Rc<str>> = spec
                            .children_by_field_name("name", &mut names)
                            .filter(Node::is_named)
                            .map(|name| text_of(name, text).into())
                            .collect();
                        let type_name = names.first().filter(|_| is_type).cloned();
                        let index = self.declare(spec, text, &path, &imports, type_name);
                        for name in names {
                            self.named.entry(name).or_default().push(index);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn declare(
        &mut self,
        node: Node<'_>,
        text: &str,
        path: &Rc<Path>,
        imports: &Imports,
        type_name: Option<Rc<str>>,
    ) -> usize {
        let mut declaration = Declaration {
            type_name,
            dot_imports: imports.dots.clone(),
            ..Declaration::default()
        };
        References {
            text,
            path,
            imports,
            declaration: &mut declaration,
            names: HashSet::new(),
            definitions: HashSet::new(),
            locals: HashMap::new(),
            open: Vec::new(),
        }
        .read(node);
        self.declarations.push(declaration);
        self.declarations.len() - 1
    }
}

fn import_specs(declaration: Node<'_>) -> Vec<Node<'_>> {
    let mut found = Vec::new();
    let mut cursor = declaration.walk();
    for child in declaration.named_children(&mut cursor) {
        match child.kind() {
            "import_spec" => found.push(child),
            "import_spec_list" => {
                let mut cursor = child.walk();
                found.extend(
                    child
                        .named_children(&mut cursor)
                        .filter(|spec| spec.kind() == "import_spec"),
                );
            }
            _ => {}
        }
    }
    found
}

fn specs(declaration: Node<'_>) -> Vec<Node<'_>> {
    let mut found = Vec::new();
    let mut cursor = declaration.walk();
    for child in declaration.named_children(&mut cursor) {
        match child.kind() {
            "type_spec" | "type_alias" | "var_spec" | "const_spec" => found.push(child),
            "var_spec_list" => {
                let mut cursor = child.walk();
                found.extend(
                    child
                        .named_children(&mut cursor)
                        .filter(|spec| spec.kind() == "var_spec"),
                );
            }
            _ => {}
        }
    }
    found
}

fn text_of<'a>(node: Node<'_>, text: &'a str) -> &'a str {
    text.get(node.byte_range()).unwrap_or_default()
}

fn line_of(node: Node<'_>) -> usize {
    node.start_position().row + 1
}

fn name_of(node: Node<'_>, text: &str) -> Option<Rc<str>> {
    node.child_by_field_name("name")
        .map(|name| text_of(name, text).into())
}

fn receiver_type(method: Node<'_>, text: &str) -> Option<Rc<str>> {
    let receiver = method.child_by_field_name("receiver")?;
    let mut node = receiver.named_child(0)?.child_by_field_name("type")?;
    loop {
        node = match node.kind() {
            "type_identifier" => return Some(text_of(node, text).into()),
            "generic_type" => node.child_by_field_name("type")?,
            _ => node.named_child(0)?,
        };
    }
}

struct Open<'a> {
    kind: &'a str,
    field: Option<&'a str>,
    end: usize,
}

/// Walks a declaration without recursion and collects its references.
struct References<'a> {
    text: &'a str,
    path: &'a Rc<Path>,
    imports: &'a Imports,
    declaration: &'a mut Declaration,
    names: HashSet<&'a str>,
    /// The identifiers that define a local name.
    definitions: HashSet<usize>,
    /// The ranges of bytes in which a local name hides the same name outside.
    locals: HashMap<&'a str, Vec<(usize, usize)>>,
    open: Vec<Open<'a>>,
}

impl<'a> References<'a> {
    fn read(mut self, root: Node<'a>) {
        let mut cursor = root.walk();
        loop {
            if self.visit(&cursor) {
                let open = Open {
                    kind: cursor.node().kind(),
                    field: cursor.field_name(),
                    end: cursor.node().end_byte(),
                };
                if cursor.goto_first_child() {
                    self.open.push(open);
                    continue;
                }
            }
            loop {
                if cursor.node() == root {
                    return;
                }
                if cursor.goto_next_sibling() {
                    break;
                }
                cursor.goto_parent();
                self.open.pop();
            }
        }
    }

    /// Returns whether the children of the node have to be visited.
    fn visit(&mut self, cursor: &TreeCursor<'a>) -> bool {
        let node = cursor.node();
        match node.kind() {
            "identifier" => {
                let is_key = cursor.field_name().is_none()
                    && self.open.last().is_some_and(|parent| {
                        parent.kind == "literal_element" && parent.field == Some("key")
                    });
                if !is_key && !self.definitions.contains(&node.id()) {
                    let name = text_of(node, self.text);
                    if !self.is_local(name, node.start_byte()) {
                        self.refer(name);
                    }
                }
            }
            "type_identifier" => self.refer(text_of(node, self.text)),
            "selector_expression" => {
                if let (Some(operand), Some(field)) = (
                    node.child_by_field_name("operand"),
                    node.child_by_field_name("field"),
                ) {
                    let name = text_of(operand, self.text);
                    if operand.kind() == "identifier"
                        && !self.is_local(name, operand.start_byte())
                        && let Some(target) = self.imports.names.get(name)
                    {
                        self.member(target.clone(), field, node);
                        return false;
                    }
                    let is_called = self
                        .open
                        .last()
                        .is_some_and(|parent| parent.kind == "call_expression")
                        && cursor.field_name() == Some("function");
                    if is_called {
                        self.call(text_of(field, self.text));
                    }
                }
            }
            "qualified_type" => {
                if let (Some(package), Some(name)) = (
                    node.child_by_field_name("package"),
                    node.child_by_field_name("name"),
                ) && let Some(target) = self.imports.names.get(text_of(package, self.text))
                {
                    self.member(target.clone(), name, node);
                }
                return false;
            }
            "parameter_declaration" | "variadic_parameter_declaration" => {
                let function = self.open.iter().rev().nth(1).filter(|open| {
                    matches!(
                        open.kind,
                        "function_declaration" | "method_declaration" | "func_literal"
                    )
                });
                let end = function.map(|function| function.end);
                self.bind_field(node, "name", end);
            }
            "var_spec" | "const_spec" => {
                let end = self.scope_in_function();
                self.bind_field(node, "name", end);
            }
            "short_var_declaration" | "range_clause" | "receive_statement" => {
                let declares = node.kind() == "short_var_declaration" || {
                    let mut cursor = node.walk();
                    node.children(&mut cursor).any(|child| child.kind() == ":=")
                };
                if declares && let Some(left) = node.child_by_field_name("left") {
                    let end = self.scope_in_function();
                    let mut cursor = left.walk();
                    for name in left.named_children(&mut cursor) {
                        self.bind(name, node.end_byte(), end);
                    }
                }
            }
            "type_switch_statement" => {
                if let Some(alias) = node.child_by_field_name("alias") {
                    let mut cursor = alias.walk();
                    for name in alias.named_children(&mut cursor) {
                        self.bind(name, alias.end_byte(), Some(node.end_byte()));
                    }
                }
            }
            _ => {}
        }
        true
    }

    fn is_local(&self, name: &str, at: usize) -> bool {
        self.locals
            .get(name)
            .is_some_and(|ranges| ranges.iter().any(|&(from, to)| (from..to).contains(&at)))
    }

    /// The end of the innermost scope, unless the node is outside of every function.
    fn scope_in_function(&self) -> Option<usize> {
        let scope = self.open.iter().rev().find(|open| {
            matches!(
                open.kind,
                "block"
                    | "if_statement"
                    | "for_statement"
                    | "expression_switch_statement"
                    | "type_switch_statement"
                    | "expression_case"
                    | "default_case"
                    | "type_case"
                    | "communication_case"
            )
        });
        scope.map(|scope| scope.end)
    }

    fn bind_field(&mut self, node: Node<'a>, field: &str, end: Option<usize>) {
        let mut cursor = node.walk();
        for name in node.children_by_field_name(field, &mut cursor) {
            if name.is_named() {
                self.bind(name, node.end_byte(), end);
            }
        }
    }

    fn bind(&mut self, name: Node<'a>, from: usize, to: Option<usize>) {
        let Some(to) = to else {
            return;
        };
        if name.kind() != "identifier" {
            return;
        }
        self.definitions.insert(name.id());
        if let Some(name) = self.text.get(name.byte_range()) {
            self.locals.entry(name).or_default().push((from, to));
        }
    }

    fn refer(&mut self, name: &'a str) {
        if self.names.insert(name) {
            self.declaration
                .references
                .push(Reference::Name(name.into()));
        }
    }

    fn member(&mut self, target: Target, name: Node<'_>, at: Node<'_>) {
        self.declaration.references.push(Reference::Member {
            target,
            name: text_of(name, self.text).into(),
            path: self.path.clone(),
            line: line_of(at),
        });
    }

    fn call(&mut self, method: &str) {
        let calls = &mut self.declaration.calls;
        match method {
            "ListenAndServe" | "ListenAndServeTLS" => calls.serve = true,
            "Serve" | "ServeTLS" => calls.serve |= self.imports.net,
            "Run" | "RunTLS" => calls.run = true,
            "Start" | "StartTLS" | "StartAutoTLS" | "StartServer" => calls.start = true,
            "Listen" | "ListenTLS" => calls.listen = true,
            _ => {}
        }
    }
}
