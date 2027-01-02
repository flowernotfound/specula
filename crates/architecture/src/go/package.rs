//! The declarations of a package and what each of them refers to, read from syntax trees.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use tree_sitter::{Node, Parser, TreeCursor};

use crate::libraries::Library;

pub(super) type DirectoryId = usize;

#[derive(Clone)]
pub(super) enum Target {
    Local(DirectoryId),
    External {
        path: Rc<str>,
        library: Option<Rc<Library>>,
    },
}

pub(super) struct Import {
    pub(super) unaliased_name: String,
    pub(super) target: Target,
}

pub(super) enum Reference {
    Unqualified(Rc<str>),
    Member {
        target: Target,
        name: Rc<str>,
        path: Rc<Path>,
        line: usize,
        is_use: bool,
    },
}

#[derive(Default, Clone, Copy)]
pub(super) struct StartingMethodCalls {
    pub(super) serve: bool,
    pub(super) run: bool,
    pub(super) start: bool,
    pub(super) listen: bool,
}

#[derive(Default)]
pub(super) struct Declaration {
    pub(super) declared_type: Option<Rc<str>>,
    pub(super) method_name: Option<Rc<str>>,
    pub(super) selected: Vec<Rc<str>>,
    /// Whether the type embeds the base of a gRPC server, whose methods gRPC calls.
    pub(super) is_grpc_server: bool,
    /// The types of the repository whose values are passed to calls that lead out of it, each with
    /// its directory. `None` is the directory of the declaration.
    pub(super) passed_types: Vec<(Option<DirectoryId>, Rc<str>)>,
    pub(super) references: Vec<Reference>,
    pub(super) calls: StartingMethodCalls,
    pub(super) dot_imports: Rc<[DirectoryId]>,
}

pub(super) struct BlankImport {
    pub(super) target: Target,
    pub(super) path: Rc<Path>,
    pub(super) line: usize,
}

#[derive(Default)]
pub(super) struct Package {
    pub(super) declarations: Vec<Declaration>,
    pub(super) package_level: HashMap<Rc<str>, Vec<usize>>,
    pub(super) methods_by_receiver: HashMap<Rc<str>, Vec<usize>>,
    /// The `init` functions and the blank variables that call a function.
    pub(super) inits: Vec<usize>,
    pub(super) blank_imports: Vec<BlankImport>,
    pub(super) main_function: Option<(Rc<Path>, usize)>,
    types: HashSet<Rc<str>>,
    blank_variables: Vec<(usize, Vec<Callee>)>,
    /// The type aliases of types of other packages.
    type_aliases: HashMap<Rc<str>, (Target, Rc<str>)>,
    /// The values created of types named in the package, by declaration.
    created_values: Vec<(usize, CreatedValue)>,
}

struct CreatedValue {
    type_name: Rc<str>,
    path: Rc<Path>,
    line: usize,
}

enum Callee {
    Function,
    /// A conversion when the name is a type of the package.
    Unqualified(Rc<str>),
}

#[derive(Default)]
struct Imports {
    names: HashMap<String, Target>,
    dots: Rc<[DirectoryId]>,
    net: bool,
}

impl Package {
    pub(super) fn finish(&mut self, matters: impl Fn(&Target) -> bool) {
        for (index, value) in std::mem::take(&mut self.created_values) {
            if let Some((target, name)) = self.type_aliases.get(&value.type_name) {
                self.declarations[index].references.push(Reference::Member {
                    target: target.clone(),
                    name: name.clone(),
                    path: value.path,
                    line: value.line,
                    is_use: true,
                });
            }
        }
        for declaration in &mut self.declarations {
            let has_dot_imports = !declaration.dot_imports.is_empty();
            declaration.references.retain(|reference| match reference {
                Reference::Unqualified(name) => {
                    has_dot_imports || self.package_level.contains_key(name)
                }
                Reference::Member { target, .. } => matters(target),
            });
        }
        for (index, callees) in std::mem::take(&mut self.blank_variables) {
            let calls_a_function = callees.iter().any(|callee| match callee {
                Callee::Function => true,
                Callee::Unqualified(name) => !self.types.contains(name),
            });
            if calls_a_function {
                self.inits.push(index);
            }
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
                    Some("_") => self.blank_imports.push(BlankImport {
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
                        imports.names.insert(found.unaliased_name, found.target);
                    }
                }
            }
        }
        imports.dots = dots.into();
        for node in root.named_children(&mut cursor) {
            let mut typed_or_valued = None;
            match node.kind() {
                "function_declaration" => {
                    let Some(name) = name_of(node, text) else {
                        continue;
                    };
                    let index = self.declare(&[node], text, &path, &imports, None);
                    match &*name {
                        "init" => self.inits.push(index),
                        "main" => {
                            self.main_function = Some((path.clone(), line_of(node)));
                            self.package_level.entry(name).or_default().push(index);
                        }
                        "_" => {}
                        _ => self.package_level.entry(name).or_default().push(index),
                    }
                }
                "method_declaration" => {
                    let index = self.declare(&[node], text, &path, &imports, None);
                    let name = name_of(node, text).filter(|name| &**name != "_");
                    if let Some(receiver) = receiver_type(node, text)
                        && name.is_some()
                    {
                        self.declarations[index].method_name = name;
                        self.methods_by_receiver
                            .entry(receiver)
                            .or_default()
                            .push(index);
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
                        let declared_type = names
                            .first()
                            .filter(|name| is_type && &***name != "_")
                            .cloned();
                        let mut nodes = vec![spec];
                        if node.kind() == "const_declaration" {
                            let is_repeated = spec.child_by_field_name("value").is_none();
                            if is_repeated {
                                nodes.extend(typed_or_valued);
                            } else {
                                typed_or_valued = Some(spec);
                            }
                        }
                        let index =
                            self.declare(&nodes, text, &path, &imports, declared_type.clone());
                        if spec.kind() == "type_alias"
                            && let (Some(name), Some(aliased)) =
                                (&declared_type, aliased_type(spec, text, &imports))
                        {
                            self.type_aliases.insert(name.clone(), aliased);
                        }
                        self.types.extend(declared_type);
                        if is_type {
                            self.declarations[index].is_grpc_server =
                                embeds_grpc_server(spec, text);
                        }
                        let is_blank_variable = node.kind() == "var_declaration"
                            && names.iter().all(|name| &**name == "_");
                        if is_blank_variable && let Some(value) = spec.child_by_field_name("value")
                        {
                            self.blank_variables.push((index, callees(value, text)));
                        }
                        for name in names {
                            if &*name != "_" {
                                self.package_level.entry(name).or_default().push(index);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn declare(
        &mut self,
        nodes: &[Node<'_>],
        text: &str,
        path: &Rc<Path>,
        imports: &Imports,
        declared_type: Option<Rc<str>>,
    ) -> usize {
        let mut declaration = Declaration {
            declared_type,
            dot_imports: imports.dots.clone(),
            ..Declaration::default()
        };
        let mut collector = ReferenceCollector {
            text,
            path,
            imports,
            declaration: &mut declaration,
            names: HashSet::new(),
            definitions: HashSet::new(),
            selected: HashSet::new(),
            map_and_array_keys: HashSet::new(),
            created_types: HashSet::new(),
            created_values: Vec::new(),
            locals: HashMap::new(),
            open: Vec::new(),
        };
        for &node in nodes {
            collector.read(node);
        }
        let index = self.declarations.len();
        let created = collector.created_values.into_iter();
        self.created_values
            .extend(created.map(|value| (index, value)));
        self.declarations.push(declaration);
        self.declarations.len() - 1
    }
}

const BUILTIN_CALLS: [&str; 38] = [
    "any",
    "append",
    "bool",
    "byte",
    "cap",
    "clear",
    "comparable",
    "complex",
    "complex64",
    "complex128",
    "copy",
    "delete",
    "error",
    "float32",
    "float64",
    "imag",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "len",
    "make",
    "max",
    "min",
    "new",
    "panic",
    "print",
    "println",
    "real",
    "recover",
    "rune",
    "string",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
];

/// The functions that evaluating the expression may call. Calls in a function literal that is not
/// called are left out.
fn callees(value: Node<'_>, text: &str) -> Vec<Callee> {
    let mut found = Vec::new();
    let mut pending = vec![value];
    while let Some(node) = pending.pop() {
        if node.kind() == "func_literal" {
            continue;
        }
        if node.kind() == "call_expression"
            && let Some(mut function) = node.child_by_field_name("function")
        {
            while matches!(
                function.kind(),
                "parenthesized_expression" | "index_expression"
            ) {
                let inner = function
                    .child_by_field_name("operand")
                    .or_else(|| function.named_child(0));
                let Some(inner) = inner else {
                    break;
                };
                function = inner;
            }
            match function.kind() {
                "identifier" => {
                    let name = text_of(function, text);
                    if !BUILTIN_CALLS.contains(&name) {
                        found.push(Callee::Unqualified(name.into()));
                    }
                }
                "selector_expression" | "func_literal" | "call_expression" => {
                    found.push(Callee::Function);
                }
                _ => {}
            }
        }
        let mut cursor = node.walk();
        pending.extend(node.named_children(&mut cursor));
    }
    found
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

fn embeds_grpc_server(spec: Node<'_>, text: &str) -> bool {
    let Some(fields) = spec
        .child_by_field_name("type")
        .and_then(|written| written.named_child(0))
    else {
        return false;
    };
    let mut cursor = fields.walk();
    fields.named_children(&mut cursor).any(|field| {
        field.child_by_field_name("name").is_none()
            && field.child_by_field_name("type").is_some_and(|embedded| {
                let name = embedded.child_by_field_name("name").unwrap_or(embedded);
                let name = text_of(name, text);
                name.starts_with("Unimplemented") && name.ends_with("Server")
            })
    })
}

fn aliased_type(spec: Node<'_>, text: &str, imports: &Imports) -> Option<(Target, Rc<str>)> {
    let written = spec.child_by_field_name("type")?;
    let package = written.child_by_field_name("package")?;
    let name = written.child_by_field_name("name")?;
    let target = imports.names.get(text_of(package, text))?;
    Some((target.clone(), text_of(name, text).into()))
}

/// The field that has the type of the elements of a map, array or slice type.
fn element_field(written: Node<'_>) -> Option<&'static str> {
    match written.kind() {
        "slice_type" | "array_type" | "implicit_length_array_type" => Some("element"),
        "map_type" => Some("value"),
        _ => None,
    }
}

fn has_elided_literal(body: Node<'_>) -> bool {
    let mut cursor = body.walk();
    body.named_children(&mut cursor).any(|element| {
        let value = match element.kind() {
            "keyed_element" => element.child_by_field_name("value"),
            _ => Some(element),
        };
        value
            .and_then(|value| value.named_child(0))
            .is_some_and(|value| value.kind() == "literal_value")
    })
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

/// A range of bytes in which a local name hides the same name outside.
struct Local<'a> {
    from: usize,
    to: usize,
    /// The type of the literal or `new` that the name is bound to.
    written_type: Option<Node<'a>>,
}

/// The walk does not recurse, so deeply nested code cannot overflow the stack.
struct ReferenceCollector<'a, 'b> {
    text: &'a str,
    path: &'b Rc<Path>,
    imports: &'b Imports,
    declaration: &'b mut Declaration,
    names: HashSet<&'a str>,
    /// The identifiers that define a local name.
    definitions: HashSet<usize>,
    selected: HashSet<&'a str>,
    map_and_array_keys: HashSet<usize>,
    created_types: HashSet<usize>,
    created_values: Vec<CreatedValue>,
    locals: HashMap<&'a str, Vec<Local<'a>>>,
    open: Vec<Open<'a>>,
}

impl<'a> ReferenceCollector<'a, '_> {
    fn read(&mut self, root: Node<'a>) {
        let mut cursor = root.walk();
        loop {
            if self.visit_and_should_descend(&cursor) {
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

    fn visit_and_should_descend(&mut self, cursor: &TreeCursor<'a>) -> bool {
        let node = cursor.node();
        match node.kind() {
            "identifier" => {
                let is_key = cursor.field_name().is_none()
                    && self.open.last().is_some_and(|parent| {
                        parent.kind == "literal_element" && parent.field == Some("key")
                    });
                let is_field_name = is_key && !self.map_and_array_keys.contains(&node.id());
                if !is_field_name && !self.definitions.contains(&node.id()) {
                    let name = text_of(node, self.text);
                    if !self.is_local(name, node.start_byte()) {
                        self.refer(name);
                    }
                }
            }
            "type_identifier" => self.refer(text_of(node, self.text)),
            "composite_literal" => {
                self.collect_value_keys(node);
                self.collect_created_types(node);
            }
            "call_expression" => {
                self.collect_type_given_to_new(node);
                self.collect_passed_types(node);
            }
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
                        self.member(target.clone(), field, node, true);
                        return false;
                    }
                    if !self.is_read_as_field(cursor) {
                        self.select(text_of(field, self.text));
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
                    let is_use = self.created_types.contains(&node.id());
                    self.member(target.clone(), name, node, is_use);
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
                let end = self.scope_end_in_function();
                self.bind_field(node, "name", end);
            }
            "short_var_declaration" | "range_clause" | "receive_statement" => {
                let declares = node.kind() == "short_var_declaration" || {
                    let mut cursor = node.walk();
                    node.children(&mut cursor).any(|child| child.kind() == ":=")
                };
                if declares && let Some(left) = node.child_by_field_name("left") {
                    let end = self.scope_end_in_function();
                    let mut cursor = left.walk();
                    for name in left.named_children(&mut cursor) {
                        self.bind(name, node.end_byte(), end);
                    }
                    self.remember_types(node, left);
                }
            }
            "type_switch_statement" => {
                if let Some(alias) = node.child_by_field_name("alias") {
                    let value = node.child_by_field_name("value").unwrap_or(alias);
                    let mut cursor = alias.walk();
                    for name in alias.named_children(&mut cursor) {
                        self.bind(name, value.end_byte(), Some(node.end_byte()));
                    }
                }
            }
            _ => {}
        }
        true
    }

    fn is_local(&self, name: &str, at: usize) -> bool {
        self.locals_at(name, at).next().is_some()
    }

    fn locals_at(&self, name: &str, at: usize) -> impl Iterator<Item = &Local<'a>> {
        let named = self.locals.get(name).into_iter().flatten();
        named.filter(move |local| (local.from..local.to).contains(&at))
    }

    /// The type of the local of the innermost scope. A name that is declared again in its scope
    /// stays the same variable, so a binding without a written type keeps the one before.
    fn written_type_of_local(&self, name: &str, at: usize) -> Option<Node<'a>> {
        let innermost = self.locals_at(name, at).map(|local| local.to).min()?;
        self.locals_at(name, at)
            .filter(|local| local.to == innermost)
            .filter_map(|local| local.written_type)
            .last()
    }

    fn collect_value_keys(&mut self, literal: Node<'a>) {
        let (Some(written), Some(body)) = (
            literal.child_by_field_name("type"),
            literal.child_by_field_name("body"),
        ) else {
            return;
        };
        let mut pending = vec![(written, body)];
        while let Some((written, body)) = pending.pop() {
            let Some(field) = element_field(written) else {
                continue;
            };
            let element_type = written.child_by_field_name(field);
            let mut cursor = body.walk();
            for element in body.named_children(&mut cursor) {
                let key = element
                    .child_by_field_name("key")
                    .and_then(|key| key.named_child(0));
                self.map_and_array_keys.extend(key.map(|key| key.id()));
                let value = match element.kind() {
                    "keyed_element" => element.child_by_field_name("value"),
                    _ => Some(element),
                };
                let inner = value
                    .and_then(|value| value.named_child(0))
                    .filter(|value| value.kind() == "literal_value");
                pending.extend(element_type.zip(inner));
            }
        }
    }

    /// A literal of a slice, an array or a map creates values of its element type only where an
    /// element is written without its type.
    fn collect_created_types(&mut self, literal: Node<'a>) {
        let Some(mut written) = literal.child_by_field_name("type") else {
            return;
        };
        if let Some(field) = element_field(written) {
            let body = literal.child_by_field_name("body");
            if !body.is_some_and(has_elided_literal) {
                return;
            }
            let Some(element) = written.child_by_field_name(field) else {
                return;
            };
            written = element;
        }
        self.create(written);
    }

    fn remember_types(&mut self, declaration: Node<'a>, left: Node<'a>) {
        let Some(right) = declaration.child_by_field_name("right") else {
            return;
        };
        let mut names = left.walk();
        let mut values = right.walk();
        let pairs = left
            .named_children(&mut names)
            .zip(right.named_children(&mut values));
        for (name, value) in pairs {
            if let Some(written) = self.written_type_of(value)
                && let Some(local) = self
                    .locals
                    .get_mut(text_of(name, self.text))
                    .and_then(|locals| locals.last_mut())
            {
                local.written_type = Some(written);
            }
        }
    }

    fn written_type_of(&self, mut value: Node<'a>) -> Option<Node<'a>> {
        if value.kind() == "unary_expression" {
            value = value.child_by_field_name("operand")?;
        }
        match value.kind() {
            "composite_literal" => value.child_by_field_name("type"),
            "call_expression" => {
                let function = value.child_by_field_name("function")?;
                let arguments = value.child_by_field_name("arguments")?;
                (text_of(function, self.text) == "new").then(|| arguments.named_child(0))?
            }
            _ => None,
        }
    }

    fn collect_passed_types(&mut self, call: Node<'a>) {
        let Some(function) = call
            .child_by_field_name("function")
            .filter(|function| function.kind() == "selector_expression")
        else {
            return;
        };
        let package = function
            .child_by_field_name("operand")
            .and_then(|operand| self.imports.names.get(text_of(operand, self.text)));
        if matches!(package, Some(Target::Local(_))) {
            return;
        }
        let Some(arguments) = call.child_by_field_name("arguments") else {
            return;
        };
        let mut cursor = arguments.walk();
        for argument in arguments.named_children(&mut cursor) {
            let named = match argument.kind() {
                "unary_expression" => argument.child_by_field_name("operand"),
                _ => Some(argument),
            };
            let written = self.written_type_of(argument).or_else(|| {
                let name = named.filter(|named| named.kind() == "identifier")?;
                self.written_type_of_local(text_of(name, self.text), name.start_byte())
            });
            if let Some(written) = written {
                self.pass(written);
            }
        }
    }

    fn pass(&mut self, written: Node<'a>) {
        match written.kind() {
            "type_identifier" | "identifier" => {
                let name = text_of(written, self.text).into();
                self.declaration.passed_types.push((None, name));
            }
            "qualified_type" => {
                let package = written.named_child(0);
                let name = written.named_child(1);
                if let (Some(package), Some(name)) = (package, name)
                    && let Some(&Target::Local(directory)) =
                        self.imports.names.get(text_of(package, self.text))
                {
                    let name = text_of(name, self.text).into();
                    self.declaration.passed_types.push((Some(directory), name));
                }
            }
            _ => {}
        }
    }

    fn collect_type_given_to_new(&mut self, call: Node<'a>) {
        let is_new = call
            .child_by_field_name("function")
            .is_some_and(|function| text_of(function, self.text) == "new");
        let argument = call
            .child_by_field_name("arguments")
            .and_then(|arguments| arguments.named_child(0));
        if is_new && let Some(argument) = argument {
            self.create(argument);
        }
    }

    fn create(&mut self, mut written: Node<'a>) {
        while matches!(written.kind(), "pointer_type" | "generic_type") {
            let inner = written
                .child_by_field_name("type")
                .or_else(|| written.named_child(0));
            let Some(inner) = inner else {
                return;
            };
            written = inner;
        }
        self.created_types.insert(written.id());
        if written.kind() == "type_identifier" {
            self.created_values.push(CreatedValue {
                type_name: text_of(written, self.text).into(),
                path: self.path.clone(),
                line: line_of(written),
            });
        }
    }

    fn scope_end_in_function(&self) -> Option<usize> {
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
        if name.kind() != "identifier" {
            return;
        }
        self.definitions.insert(name.id());
        if let Some(to) = to
            && let Some(name) = self.text.get(name.byte_range())
        {
            self.locals.entry(name).or_default().push(Local {
                from,
                to,
                written_type: None,
            });
        }
    }

    fn refer(&mut self, name: &'a str) {
        if name != "_" && self.names.insert(name) {
            self.declaration
                .references
                .push(Reference::Unqualified(name.into()));
        }
    }

    /// Whether the selector stands where Go allows a field and not a method value.
    fn is_read_as_field(&self, cursor: &TreeCursor<'a>) -> bool {
        let Some(parent) = self.open.last() else {
            return false;
        };
        match parent.kind {
            "selector_expression" | "index_expression" | "slice_expression" => {
                cursor.field_name() == Some("operand")
            }
            "unary_expression" | "binary_expression" | "inc_statement" | "dec_statement" => true,
            "expression_list" => parent.field == Some("left"),
            _ => false,
        }
    }

    fn select(&mut self, name: &'a str) {
        if self.selected.insert(name) {
            self.declaration.selected.push(name.into());
        }
    }

    fn member(&mut self, target: Target, name: Node<'_>, at: Node<'_>, is_use: bool) {
        self.declaration.references.push(Reference::Member {
            target,
            name: text_of(name, self.text).into(),
            path: self.path.clone(),
            line: line_of(at),
            is_use,
        });
    }

    fn call(&mut self, method: &str) {
        let calls = &mut self.declaration.calls;
        match method {
            "ListenAndServe" | "ListenAndServeTLS" => calls.serve = true,
            "Serve" | "ServeTLS" => calls.serve |= self.imports.net,
            "Run" | "RunTLS" | "RunUnix" | "RunListener" | "RunFd" | "RunQUIC" => calls.run = true,
            "Start" | "StartTLS" | "StartAutoTLS" | "StartServer" | "StartH2CServer" => {
                calls.start = true;
            }
            "Listen"
            | "ListenTLS"
            | "ListenTLSWithCertificate"
            | "ListenMutualTLS"
            | "ListenMutualTLSWithCertificate"
            | "Listener" => calls.listen = true,
            _ => {}
        }
    }
}
