//! Follows the references in expressions to the resources and external modules they name.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use hcl_edit::Span;
use hcl_edit::expr::{Expression, ForExpr, ObjectKey, TraversalOperator};
use hcl_edit::structure::Body;
use hcl_edit::template::{Directive, Element, Template};

use crate::model::Location;
use crate::source::{File, Value};
use crate::tree::{Child, NodeId, Tree};

const MAX_PATH: usize = 16;
const MAX_TERMS: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Segment {
    Attribute(String),
    /// `None` when the key is not a literal.
    Index(Option<String>),
}

impl Segment {
    fn key(&self) -> Option<&str> {
        match self {
            Segment::Attribute(key) => Some(key),
            Segment::Index(key) => key.as_deref(),
        }
    }
}

/// The names that are visible to an expression.
#[derive(Clone)]
pub(crate) struct Scope<'a> {
    pub(crate) instance: usize,
    binding: Option<Rc<Binding<'a>>>,
}

/// A name that stands for the elements of a collection.
struct Binding<'a> {
    name: &'a str,
    collection: &'a Expression,
    outer: Scope<'a>,
    /// `each` and the iterator of a `dynamic` block reach elements through `.value` and `.key`.
    is_iterator: bool,
}

impl<'a> Scope<'a> {
    pub(crate) fn new(instance: usize) -> Self {
        Self {
            instance,
            binding: None,
        }
    }

    pub(crate) fn bind(&self, name: &'a str, collection: &'a Expression) -> Self {
        self.with(name, collection, false)
    }

    pub(crate) fn iterate(&self, name: &'a str, collection: &'a Expression) -> Self {
        self.with(name, collection, true)
    }

    /// The scope inside a block, where `each` is visible when the block has `for_each`.
    pub(crate) fn inside(instance: usize, body: &'a Body) -> Self {
        let scope = Self::new(instance);
        match body.get_attribute("for_each") {
            Some(attribute) => scope.iterate("each", &attribute.value),
            None => scope,
        }
    }

    fn with(&self, name: &'a str, collection: &'a Expression, is_iterator: bool) -> Self {
        Self {
            instance: self.instance,
            binding: Some(Rc::new(Binding {
                name,
                collection,
                outer: self.clone(),
                is_iterator,
            })),
        }
    }

    fn lookup(&self, name: &str) -> Option<&Binding<'a>> {
        let mut binding = self.binding.as_deref();
        while let Some(found) = binding {
            if found.name == name {
                return Some(found);
            }
            binding = found.outer.binding.as_deref();
        }
        None
    }
}

/// An expression to read, narrowed to the value at `path`.
#[derive(Clone)]
pub(crate) struct Term<'a> {
    pub(crate) scope: Scope<'a>,
    pub(crate) expression: &'a Expression,
    pub(crate) file: &'a File,
    pub(crate) path: Vec<Segment>,
}

impl<'a> Term<'a> {
    pub(crate) fn new(scope: Scope<'a>, value: Value<'a>) -> Self {
        Self {
            scope,
            expression: value.expression,
            file: value.file,
            path: Vec::new(),
        }
    }

    pub(crate) fn child(&self, expression: &'a Expression) -> Self {
        Self {
            scope: self.scope.clone(),
            expression,
            file: self.file,
            path: Vec::new(),
        }
    }

    fn narrowed(&self, expression: &'a Expression, path: &[Segment]) -> Self {
        Self {
            path: path.to_vec(),
            ..self.child(expression)
        }
    }
}

/// A name that appears in an expression, with the attributes and indexes that follow it.
pub(crate) struct Site<'a> {
    pub(crate) head: &'a str,
    pub(crate) path: Vec<Segment>,
    scope: Scope<'a>,
    file: &'a File,
    offset: Option<std::ops::Range<usize>>,
}

impl Site<'_> {
    pub(crate) fn location(&self) -> Location {
        self.file.location(self.offset.clone())
    }
}

pub(crate) enum Step<'a> {
    Node(NodeId),
    Follow(Vec<Term<'a>>),
    End,
}

type CacheKey = (usize, String, Vec<Segment>);

pub(crate) struct Resolver<'t, 'a> {
    tree: &'t Tree<'a>,
    cache: RefCell<HashMap<CacheKey, Rc<BTreeSet<NodeId>>>>,
}

impl<'t, 'a> Resolver<'t, 'a> {
    pub(crate) fn new(tree: &'t Tree<'a>) -> Self {
        Self {
            tree,
            cache: RefCell::default(),
        }
    }

    /// The nodes that `term` refers to, each with the line of the reference in `term` itself.
    pub(crate) fn references(&self, term: &Term<'a>) -> Vec<(NodeId, Location)> {
        let mut found = Vec::new();
        for site in sites(term) {
            for &node in self.follow(&site).iter() {
                found.push((node, site.location()));
            }
        }
        found
    }

    pub(crate) fn nodes(&self, term: &Term<'a>) -> BTreeSet<NodeId> {
        self.references(term)
            .into_iter()
            .map(|(node, _)| node)
            .collect()
    }

    fn follow(&self, site: &Site<'a>) -> Rc<BTreeSet<NodeId>> {
        let cacheable = matches!(site.head, "local" | "module" | "var");
        let key = (
            site.scope.instance,
            site.head.to_string(),
            site.path.clone(),
        );
        if cacheable && let Some(found) = self.cache.borrow().get(&key) {
            return found.clone();
        }
        let mut found = BTreeSet::new();
        let mut seen = HashSet::new();
        let mut queue = Vec::new();
        let mut step = self.step(site);
        loop {
            match step {
                Step::Node(node) => {
                    found.insert(node);
                }
                Step::Follow(terms) => {
                    for term in terms {
                        let visit = (
                            term.scope.instance,
                            std::ptr::from_ref(term.expression),
                            term.path.clone(),
                        );
                        if seen.len() < MAX_TERMS && seen.insert(visit) {
                            queue.extend(sites(&term));
                        }
                    }
                }
                Step::End => {}
            }
            let Some(next) = queue.pop() else {
                break;
            };
            step = self.step(&next);
        }
        let found = Rc::new(found);
        if cacheable {
            self.cache.borrow_mut().insert(key, found.clone());
        }
        found
    }

    pub(crate) fn step(&self, site: &Site<'a>) -> Step<'a> {
        let path = site.path.as_slice();
        if let Some(binding) = site.scope.lookup(site.head) {
            let rest = match path.first() {
                Some(Segment::Attribute(name))
                    if binding.is_iterator && (name == "value" || name == "key") =>
                {
                    &path[1..]
                }
                _ => path,
            };
            let elements = if path.is_empty() {
                Vec::new()
            } else {
                std::iter::once(Segment::Index(None))
                    .chain(rest.iter().cloned())
                    .take(MAX_PATH)
                    .collect()
            };
            return Step::Follow(vec![Term {
                scope: binding.outer.clone(),
                expression: binding.collection,
                file: site.file,
                path: elements,
            }]);
        }
        let instance = &self.tree.instances[site.scope.instance];
        let Some(first) = path.first().and_then(Segment::key) else {
            return Step::End;
        };
        let rest = &path[1..];
        let follow = |instance: usize, value: Value<'a>, path: &[Segment]| Term {
            path: path.to_vec(),
            ..Term::new(Scope::new(instance), value)
        };
        match site.head {
            "var" => {
                let Some((parent, call)) = instance.caller else {
                    return Step::End;
                };
                let Some(argument) = call.declared.block.body.get_attribute(first) else {
                    return Step::End;
                };
                Step::Follow(vec![Term {
                    scope: Scope::inside(parent, &call.declared.block.body),
                    expression: &argument.value,
                    file: call.declared.file,
                    path: rest.to_vec(),
                }])
            }
            "local" => match instance.module.locals.get(first) {
                Some(&value) => Step::Follow(vec![follow(site.scope.instance, value, rest)]),
                None => Step::End,
            },
            "module" => match instance.children.get(first) {
                Some(&Child::External(node)) => Step::Node(node),
                Some(&Child::Local(child)) => {
                    let outputs = &self.tree.instances[child].module.outputs;
                    let mut rest = rest;
                    while let Some(Segment::Index(_)) = rest.first() {
                        rest = &rest[1..];
                    }
                    Step::Follow(match rest.first().and_then(Segment::key) {
                        Some(output) => outputs
                            .get(output)
                            .map(|&value| follow(child, value, &rest[1..]))
                            .into_iter()
                            .collect(),
                        None => outputs
                            .values()
                            .map(|&value| follow(child, value, &[]))
                            .collect(),
                    })
                }
                None => Step::End,
            },
            "data" => {
                let document = rest
                    .first()
                    .and_then(Segment::key)
                    .filter(|_| first == "aws_iam_policy_document")
                    .and_then(|name| instance.module.policy_documents.get(name));
                match document {
                    Some(document) => {
                        let mut terms = Vec::new();
                        each_attribute(
                            Scope::inside(site.scope.instance, &document.block.body),
                            &document.block.body,
                            &mut Vec::new(),
                            &mut |_, scope, expression| {
                                terms.push(Term {
                                    scope: scope.clone(),
                                    expression,
                                    file: document.file,
                                    path: Vec::new(),
                                });
                            },
                        );
                        Step::Follow(terms)
                    }
                    None => Step::End,
                }
            }
            resource_type => match instance.resources.get(&(resource_type, first)) {
                Some(&node) => Step::Node(node),
                None => Step::End,
            },
        }
    }
}

/// Calls `visit` for every attribute of `body` and of its nested blocks with the names of the
/// enclosing blocks and the attribute. A `dynamic` block counts as the block it generates.
pub(crate) fn each_attribute<'a>(
    scope: Scope<'a>,
    body: &'a Body,
    names: &mut Vec<&'a str>,
    visit: &mut impl FnMut(&[&'a str], &Scope<'a>, &'a Expression),
) {
    for attribute in body.attributes() {
        names.push(attribute.key.value().as_str());
        visit(names, &scope, &attribute.value);
        names.pop();
    }
    for block in body.blocks() {
        let keyword = block.ident.value().as_str();
        match (keyword, block.labels.first()) {
            ("dynamic", Some(label)) => {
                let (Some(for_each), Some(content)) = (
                    block.body.get_attribute("for_each"),
                    block.body.get_blocks("content").next(),
                ) else {
                    continue;
                };
                let iterator = block
                    .body
                    .get_attribute("iterator")
                    .and_then(|attribute| attribute.value.as_variable())
                    .map_or(label.as_str(), |name| name.as_str());
                let inner = scope.iterate(iterator, &for_each.value);
                names.push(label.as_str());
                each_attribute(inner, &content.body, names, visit);
                names.pop();
            }
            _ => {
                names.push(keyword);
                each_attribute(scope.clone(), &block.body, names, visit);
                names.pop();
            }
        }
    }
}

/// The names that `term` mentions in the part of its value that `path` selects.
pub(crate) fn sites<'a>(term: &Term<'a>) -> Vec<Site<'a>> {
    let mut found = Vec::new();
    collect(term, &mut found);
    found
}

fn collect<'a>(term: &Term<'a>, found: &mut Vec<Site<'a>>) {
    let path = term.path.as_slice();
    let mut visit = |expression: &'a Expression, path: &[Segment]| {
        collect(&term.narrowed(expression, path), found);
    };
    match term.expression {
        Expression::Variable(variable) => found.push(Site {
            head: variable.value().as_str(),
            path: path.to_vec(),
            scope: term.scope.clone(),
            file: term.file,
            offset: term.expression.span(),
        }),
        Expression::Traversal(traversal) => {
            let full: Vec<Segment> = traversal
                .operators
                .iter()
                .map(|operator| segment(operator.value()))
                .chain(path.iter().cloned())
                .take(MAX_PATH)
                .collect();
            visit(&traversal.expr, &full);
        }
        Expression::Parenthesis(parenthesis) => visit(parenthesis.inner(), path),
        Expression::Conditional(conditional) => {
            visit(&conditional.true_expr, path);
            visit(&conditional.false_expr, path);
        }
        Expression::FuncCall(call) => {
            let mut arguments = call.args.iter();
            if call.name.name.value().as_str() == "lookup"
                && let (Some(map), Some(key)) = (arguments.next(), arguments.next())
            {
                let key = Segment::Index(key.as_str().map(str::to_string));
                let narrowed: Vec<Segment> =
                    std::iter::once(key).chain(path.iter().cloned()).collect();
                visit(map, &narrowed);
            }
            for argument in arguments {
                visit(argument, path);
            }
        }
        Expression::UnaryOp(operation) => visit(&operation.expr, &[]),
        Expression::BinaryOp(operation) => {
            visit(&operation.lhs_expr, &[]);
            visit(&operation.rhs_expr, &[]);
        }
        Expression::Array(array) => {
            let element = path
                .first()
                .and_then(Segment::key)
                .and_then(|key| key.parse::<usize>().ok())
                .and_then(|index| array.get(index));
            match (element, path.first()) {
                (Some(element), _) => visit(element, &path[1..]),
                (None, Some(Segment::Index(_))) => {
                    for element in array.iter() {
                        visit(element, &path[1..]);
                    }
                }
                _ => {
                    for element in array.iter() {
                        visit(element, path);
                    }
                }
            }
        }
        Expression::Object(object) => {
            let key = path.first().and_then(Segment::key);
            let selected = key.and_then(|key| {
                object
                    .iter()
                    .find(|(candidate, _)| object_key(candidate) == Some(key))
            });
            let is_absent_attribute = matches!(path.first(), Some(Segment::Attribute(_)))
                && object.iter().all(|(key, _)| object_key(key).is_some());
            if let Some((_, value)) = selected {
                visit(value.expr(), &path[1..]);
            } else if !is_absent_attribute {
                let rest = match path.first() {
                    Some(Segment::Index(None)) => &path[1..],
                    _ => &[],
                };
                for (key, value) in object.iter() {
                    if object_key(key).is_some_and(is_ignored_key) {
                        continue;
                    }
                    if let (ObjectKey::Expression(expression), true) = (key, path.is_empty()) {
                        visit(expression, &[]);
                    }
                    visit(value.expr(), rest);
                }
            }
        }
        Expression::ForExpr(for_expr) => collect_for(term, for_expr, found),
        Expression::StringTemplate(template) => {
            for element in template {
                collect_element(term, element, found);
            }
        }
        Expression::HeredocTemplate(heredoc) => collect_template(term, &heredoc.template, found),
        Expression::Null(_)
        | Expression::Bool(_)
        | Expression::Number(_)
        | Expression::String(_) => {}
    }
}

fn is_ignored_key(key: &str) -> bool {
    matches!(
        key,
        "tags" | "logConfiguration" | "depends_on" | "target_group_arn"
    )
}

pub(crate) fn object_key(key: &ObjectKey) -> Option<&str> {
    match key {
        ObjectKey::Ident(ident) => Some(ident.value().as_str()),
        ObjectKey::Expression(Expression::Variable(variable)) => Some(variable.value().as_str()),
        ObjectKey::Expression(expression) => expression.as_str(),
    }
}

fn segment(operator: &TraversalOperator) -> Segment {
    match operator {
        TraversalOperator::GetAttr(name) => Segment::Attribute(name.value().as_str().to_string()),
        TraversalOperator::Index(index) => Segment::Index(
            index
                .as_str()
                .map(str::to_string)
                .or_else(|| index.as_number().map(ToString::to_string)),
        ),
        TraversalOperator::LegacyIndex(index) => Segment::Index(Some(index.value().to_string())),
        TraversalOperator::AttrSplat(_) | TraversalOperator::FullSplat(_) => Segment::Index(None),
    }
}

fn collect_for<'a>(term: &Term<'a>, for_expr: &'a ForExpr, found: &mut Vec<Site<'a>>) {
    let intro = &for_expr.intro;
    let mut scope = term
        .scope
        .bind(intro.value_var.value().as_str(), &intro.collection_expr);
    if let Some(key) = &intro.key_var {
        scope = scope.bind(key.value().as_str(), &intro.collection_expr);
    }
    let path = term.path.get(1..).unwrap_or_default();
    for expression in for_expr
        .key_expr
        .iter()
        .chain(std::iter::once(&for_expr.value_expr))
    {
        collect(
            &Term {
                scope: scope.clone(),
                ..term.narrowed(expression, path)
            },
            found,
        );
    }
}

fn collect_template<'a>(term: &Term<'a>, template: &'a Template, found: &mut Vec<Site<'a>>) {
    for element in template {
        collect_element(term, element, found);
    }
}

fn collect_element<'a>(term: &Term<'a>, element: &'a Element, found: &mut Vec<Site<'a>>) {
    match element {
        Element::Literal(_) => {}
        Element::Interpolation(interpolation) => {
            collect(&term.child(&interpolation.expr), found);
        }
        Element::Directive(directive) => match directive.as_ref() {
            Directive::If(condition) => {
                collect_template(term, &condition.if_expr.template, found);
                if let Some(otherwise) = &condition.else_expr {
                    collect_template(term, &otherwise.template, found);
                }
            }
            Directive::For(repeat) => {
                let repeat = &repeat.for_expr;
                let mut scope = term
                    .scope
                    .bind(repeat.value_var.value().as_str(), &repeat.collection_expr);
                if let Some(key) = &repeat.key_var {
                    scope = scope.bind(key.value().as_str(), &repeat.collection_expr);
                }
                let inner = Term {
                    scope,
                    ..term.clone()
                };
                collect_template(&inner, &repeat.template, found);
            }
        },
    }
}
