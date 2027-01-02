//! Follows the references in expressions, and the names, ARNs and SSM parameter paths in them,
//! to the resources and external modules that they stand for.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use hcl_edit::Span;
use hcl_edit::expr::{Expression, ForExpr, FuncCall, Object, ObjectKey, TraversalOperator};
use hcl_edit::structure::{Block, Body};
use hcl_edit::template::{Directive, Element, Template};

use crate::eval::{Budget, Evaluator};
use crate::model::Location;
use crate::names::{self, Found};
use crate::pattern::{MAX_LENGTH, Pattern};
use crate::source::{File, Value};
use crate::tfstate::{self, Target};
use crate::tree::{Child, NodeId, NodeSource, Tree};

const MAX_PATH: usize = 16;
/// The function with which the body of a task definition writes an SSM parameter path.
pub(crate) const PARAMETER_PATH: &str = "definition_ssm_parameter";
pub(crate) const MAX_SITES: usize = 10_000;
pub(crate) const INTERPOLATION_PREFIX: &str = "__reference_";
const MAX_JSON_ARNS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Segment {
    Attribute(String),
    /// `None` stands for any element.
    Index(Option<String>),
    Keys,
}

impl Segment {
    pub(crate) fn key(&self) -> Option<&str> {
        match self {
            Segment::Attribute(key) => Some(key),
            Segment::Index(key) => key.as_deref(),
            Segment::Keys => None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Scope<'a> {
    pub(crate) instance: usize,
    binding: Option<Rc<Binding<'a>>>,
}

struct Binding<'a> {
    name: &'a str,
    collection: &'a Expression,
    outer: Scope<'a>,
    stands_for: StandsFor,
}

#[derive(Clone, Copy)]
pub(crate) enum StandsFor {
    Value,
    Key,
    Entry,
}

impl<'a> Scope<'a> {
    pub(crate) fn new(instance: usize) -> Self {
        Self {
            instance,
            binding: None,
        }
    }

    pub(crate) fn looping(
        &self,
        key: Option<&'a str>,
        value: &'a str,
        collection: &'a Expression,
    ) -> Self {
        let scope = self.with(value, collection, StandsFor::Value);
        match key {
            Some(key) => scope.with(key, collection, StandsFor::Key),
            None => scope,
        }
    }

    pub(crate) fn iterate(&self, name: &'a str, collection: &'a Expression) -> Self {
        self.with(name, collection, StandsFor::Entry)
    }

    pub(crate) fn inside(instance: usize, body: &'a Body) -> Self {
        let scope = Self::new(instance);
        match body.get_attribute("for_each") {
            Some(attribute) => scope.iterate("each", &attribute.value),
            None => scope,
        }
    }

    fn with(&self, name: &'a str, collection: &'a Expression, stands_for: StandsFor) -> Self {
        Self {
            instance: self.instance,
            binding: Some(Rc::new(Binding {
                name,
                collection,
                outer: self.clone(),
                stands_for,
            })),
        }
    }

    /// The collection that `name` goes through, and the scope in which it is written.
    pub(crate) fn binding(&self, name: &str) -> Option<(&'a Expression, StandsFor, &Scope<'a>)> {
        self.lookup(name)
            .map(|found| (found.collection, found.stands_for, &found.outer))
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

pub(crate) enum Written<'a> {
    Reference { head: &'a str, path: Vec<Segment> },
    Arn(&'a Expression),
    ParameterPath(&'a Expression),
    Json(&'a Template),
}

pub(crate) struct Site<'a> {
    pub(crate) written: Written<'a>,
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
    Found(Found),
    End,
}

type CacheKey = (usize, String, Vec<Segment>);

#[derive(Default)]
struct Followed {
    nodes: BTreeSet<NodeId>,
    deciding: BTreeSet<NodeId>,
}

pub(crate) struct Resolver<'t, 'a> {
    tree: &'t Tree<'a>,
    cache: RefCell<HashMap<CacheKey, Rc<Followed>>>,
    pub(crate) evaluator: Evaluator<'t, 'a>,
}

impl<'t, 'a> Resolver<'t, 'a> {
    pub(crate) fn new(tree: &'t Tree<'a>, budget: &'t Budget) -> Self {
        Self {
            tree,
            cache: RefCell::default(),
            evaluator: Evaluator::new(tree, budget),
        }
    }

    /// The nodes that `term` refers to, each with the line of the reference in `term` itself.
    pub(crate) fn references(&self, term: &Term<'a>) -> Vec<(NodeId, Location)> {
        let mut found = Vec::new();
        for site in sites(term) {
            for &node in &self.follow(&site).nodes {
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

    fn follow(&self, site: &Site<'a>) -> Rc<Followed> {
        let key = match &site.written {
            Written::Reference { head, path }
                if matches!(*head, "local" | "module" | "var" | tfstate::HEAD) =>
            {
                Some((site.scope.instance, head.to_string(), path.clone()))
            }
            _ => None,
        };
        let referrer = &self.evaluator.referrer;
        if let Some(key) = &key
            && let Some(found) = self.cache.borrow().get(key)
            && !referrer.is_any_of(&found.deciding)
        {
            referrer.add_deciding(found.deciding.iter().copied());
            return found.clone();
        }
        let outer = referrer.take_deciding();
        let mut nodes = BTreeSet::new();
        self.walk(site, |_, step| match step {
            Step::Node(node) => {
                nodes.insert(node);
            }
            Step::Found(named) => {
                nodes.extend(named.nodes);
                for (node, element) in named.parameters {
                    nodes.extend(self.evaluator.parameter_references(node, element));
                }
            }
            Step::Follow(_) | Step::End => {}
        });
        let deciding = referrer.take_deciding();
        referrer.add_deciding(outer.into_iter().chain(deciding.iter().copied()));
        let found = Rc::new(Followed { nodes, deciding });
        if let Some(key) = key
            && !referrer.is_any_of(&found.deciding)
        {
            self.cache.borrow_mut().insert(key, found.clone());
        }
        found
    }

    /// Takes the steps from `site` to where its references end, and calls `visit` for each end.
    /// Returns the number of sites that were queued.
    fn walk(&self, site: &Site<'a>, mut visit: impl FnMut(&Site<'a>, Step<'a>)) -> usize {
        let mut seen = HashSet::new();
        let mut queue = Vec::new();
        let mut queued = 0;
        let mut step = self.step(site);
        let mut current = None;
        loop {
            match step {
                Step::Follow(terms) => {
                    for term in terms {
                        let key = (
                            term.scope.instance,
                            std::ptr::from_ref(term.expression),
                            term.path.clone(),
                        );
                        if queued < MAX_SITES && seen.insert(key) {
                            let next = sites(&term);
                            queued += next.len();
                            queue.extend(next);
                        }
                    }
                }
                end => visit(current.as_ref().unwrap_or(site), end),
            }
            let Some(next) = queue.pop() else {
                break;
            };
            step = self.step(&next);
            current = Some(next);
        }
        queued
    }

    pub(crate) fn parameters(&self, term: &Term<'a>) -> BTreeSet<(NodeId, Option<usize>)> {
        let mut found = BTreeSet::new();
        for site in sites(term) {
            let queued = self.walk(&site, |end, step| match step {
                Step::Found(named) => found.extend(named.parameters),
                Step::Node(node) => found.extend(self.referred_parameter(end, node)),
                Step::Follow(_) | Step::End => {}
            });
            if !self.evaluator.spend(queued) {
                break;
            }
        }
        found
    }

    /// The parameters whose name is the whole of a value of `term` that starts with `/`.
    pub(crate) fn parameters_of_path(&self, term: &Term<'a>) -> BTreeSet<(NodeId, Option<usize>)> {
        let mut found = BTreeSet::new();
        for text in self.evaluator.strings(&term.scope, term.expression) {
            let parameters = self
                .evaluator
                .find_parameter_path(&text.pattern, term.scope.instance);
            found.extend(parameters);
        }
        found
    }

    /// The parameter and its element when `end`, which leads to `node`, takes the ARN or the name
    /// of an SSM parameter.
    fn referred_parameter(&self, end: &Site<'a>, node: NodeId) -> Option<(NodeId, Option<usize>)> {
        let NodeSource::Resource(resource) = self.tree.nodes[node].source else {
            return None;
        };
        let Written::Reference { path, .. } = &end.written else {
            return None;
        };
        if resource.resource_type != names::PARAMETER
            || !matches!(
                path.last()?.key()?,
                "arn" | "name" | "value" | "id" | "insecure_value"
            )
        {
            return None;
        }
        let element = path.iter().find_map(|segment| match segment {
            Segment::Index(Some(key)) => self.evaluator.element_of(node, key),
            _ => None,
        });
        Some((node, element))
    }

    /// Calls `visit` for the objects that `term` can be or holds, following locals, variables and
    /// outputs. The values of an object are searched when `visit` returns true.
    pub(crate) fn objects(
        &self,
        term: &Term<'a>,
        mut visit: impl FnMut(&Term<'a>, &'a Object) -> bool,
    ) {
        let mut seen = HashSet::new();
        let mut pending = vec![term.clone()];
        let mut selections_with_repeats = 0;
        while let Some(next) = pending.pop() {
            let key = (
                next.scope.instance,
                std::ptr::from_ref(next.expression),
                next.path.clone(),
            );
            if selections_with_repeats >= MAX_SITES || !seen.insert(key) {
                continue;
            }
            let added = pending.len();
            let parts = select(&next);
            selections_with_repeats += parts.len().max(1);
            if !self.evaluator.spend(parts.len()) {
                break;
            }
            for part in parts {
                match part.expression {
                    Expression::Object(object) => {
                        if visit(&part, object) {
                            pending
                                .extend(object.iter().map(|(_, value)| part.child(value.expr())));
                        }
                    }
                    Expression::Array(array) => {
                        pending.extend(array.iter().map(|element| part.child(element)));
                    }
                    Expression::FuncCall(call) => {
                        pending.extend(call.args.iter().map(|argument| part.child(argument)));
                    }
                    Expression::ForExpr(for_expr) => pending.push(Term {
                        scope: for_scope(&part, for_expr),
                        ..part.child(&for_expr.value_expr)
                    }),
                    Expression::Variable(_) => {
                        for site in sites(&part) {
                            if let Step::Follow(terms) = self.step(&site) {
                                pending.extend(terms);
                            }
                        }
                    }
                    _ => {}
                }
            }
            pending[added..].reverse();
        }
    }

    fn data(&self, site: &Site<'a>, data_type: &str, name: &str) -> Found {
        let instance = site.scope.instance;
        let module = self.tree.instances[instance].module;
        match module.data.get_key_value(&(data_type, name)) {
            Some((&(data_type, name), _)) => self.evaluator.data_targets(instance, data_type, name),
            None => Found::default(),
        }
    }

    fn arn(&self, site: &Site<'a>, expression: &'a Expression) -> Found {
        let mut found = Found::default();
        for text in self.evaluator.strings(&site.scope, expression) {
            let mut named = self.evaluator.find_arn(&text.pattern, site.scope.instance);
            named.drop_nodes(&text.references);
            found.extend(named);
        }
        found
    }

    fn json_arns(&self, site: &Site<'a>, template: &'a Template) -> Found {
        let interpolated = |expression| Term {
            scope: site.scope.clone(),
            expression,
            file: site.file,
            path: Vec::new(),
        };
        let mut found = Found::default();
        let Some((text, interpolations)) = json_template(template, interpolated) else {
            return found;
        };
        let Ok(json) = serde_json::from_str::<serde_json::Value>(text.trim()) else {
            return found;
        };
        let mut pending = vec![&json];
        while let Some(value) = pending.pop() {
            match value {
                serde_json::Value::String(text) => found.nodes.extend(self.named_by_json_arn(
                    site.scope.instance,
                    text,
                    &interpolations,
                )),
                serde_json::Value::Array(values) => pending.extend(values),
                serde_json::Value::Object(object) => pending.extend(
                    object
                        .iter()
                        .filter(|(key, _)| !is_ignored_key(key))
                        .map(|(_, value)| value),
                ),
                _ => {}
            }
        }
        found
    }

    pub(crate) fn named_by_json_arn(
        &self,
        instance: usize,
        text: &str,
        interpolations: &[Term<'a>],
    ) -> Vec<NodeId> {
        let evaluator = &self.evaluator;
        if !text.starts_with("arn:") {
            return Vec::new();
        }
        let mut pieces = text.split(INTERPOLATION_PREFIX);
        let mut arns = vec![Pattern::literal(pieces.next().unwrap_or_default())];
        let mut references = BTreeSet::new();
        for piece in pieces {
            let Some((index, literal)) = piece.split_once('_') else {
                return Vec::new();
            };
            let Some(term) = index
                .parse::<usize>()
                .ok()
                .and_then(|index| interpolations.get(index))
            else {
                return Vec::new();
            };
            let values = evaluator.strings(&term.scope, term.expression);
            if arns.len() * values.len() > MAX_JSON_ARNS {
                return Vec::new();
            }
            let mut joined = Vec::new();
            for arn in &arns {
                for value in &values {
                    references.extend(value.references.iter().copied());
                    let mut arn = arn.clone();
                    arn.append(&value.pattern);
                    arn.append(&Pattern::literal(literal));
                    if arn.len() > MAX_LENGTH || !evaluator.spend(1 + arn.len() / 16) {
                        return Vec::new();
                    }
                    joined.push(arn);
                }
            }
            arns = joined;
        }
        let mut found = Vec::new();
        for arn in &arns {
            let named = evaluator.find_arn(arn, instance);
            found.extend(named.nodes);
            for (node, element) in named.parameters {
                found.extend(evaluator.parameter_references(node, element));
            }
        }
        found.retain(|node| !references.contains(node));
        found
    }

    fn parameter_path(&self, site: &Site<'a>, expression: &'a Expression) -> Found {
        let mut found = Found::default();
        for text in self.evaluator.strings(&site.scope, expression) {
            let named = if text.pattern.starts_with("arn:") {
                self.evaluator.find_arn(&text.pattern, site.scope.instance)
            } else {
                self.evaluator
                    .find(names::PARAMETER, &text.pattern, site.scope.instance)
            };
            found.extend(named);
        }
        found
    }

    pub(crate) fn step(&self, site: &Site<'a>) -> Step<'a> {
        let (head, path) = match &site.written {
            Written::Reference { head, path } => (*head, path.as_slice()),
            Written::Arn(expression) => return Step::Found(self.arn(site, expression)),
            Written::ParameterPath(expression) => {
                return Step::Found(self.parameter_path(site, expression));
            }
            Written::Json(template) => return Step::Found(self.json_arns(site, template)),
        };
        if let Some(binding) = site.scope.lookup(head) {
            let (part, rest) = match (binding.stands_for, path.first()) {
                (StandsFor::Entry, Some(Segment::Attribute(name))) if name == "key" => {
                    (Some(Segment::Keys), &path[1..])
                }
                (StandsFor::Entry, Some(Segment::Attribute(name))) if name == "value" => {
                    (Some(Segment::Index(None)), &path[1..])
                }
                (StandsFor::Entry, None) => (None, path),
                (StandsFor::Key, _) => (Some(Segment::Keys), path),
                (StandsFor::Value, None) => (None, path),
                (StandsFor::Value | StandsFor::Entry, Some(_)) => {
                    (Some(Segment::Index(None)), path)
                }
            };
            return Step::Follow(vec![Term {
                scope: binding.outer.clone(),
                expression: binding.collection,
                file: site.file,
                path: part
                    .into_iter()
                    .chain(rest.iter().cloned())
                    .take(MAX_PATH)
                    .collect(),
            }]);
        }
        let instance = &self.tree.instances[site.scope.instance];
        let Some(first) = path.first().and_then(Segment::key) else {
            return Step::End;
        };
        let rest = &path[1..];
        let asks_for_keys = rest.contains(&Segment::Keys);
        let follow = |instance: usize, value: Value<'a>, path: &[Segment]| Term {
            path: path.to_vec(),
            ..Term::new(Scope::new(instance), value)
        };
        match head {
            tfstate::HEAD => match tfstate::find(self.tree, instance.root, path) {
                Target::Node(node) => Step::Node(node),
                Target::Output {
                    instance,
                    value,
                    rest,
                } => Step::Follow(vec![follow(instance, value, rest)]),
                Target::Missing => Step::End,
            },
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
                Some(&Child::External(_)) if asks_for_keys => Step::End,
                Some(&Child::External(node)) => Step::Node(node),
                Some(&Child::Local(child)) => {
                    let outputs = &self.tree.instances[child].module.outputs;
                    let mut rest = rest;
                    while let Some(Segment::Index(_)) = rest.first() {
                        rest = &rest[1..];
                    }
                    Step::Follow(match rest.first().and_then(Segment::key) {
                        None if asks_for_keys => Vec::new(),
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
                    .filter(|_| first == "aws_iam_policy_document" && !asks_for_keys)
                    .and_then(|name| instance.module.data.get(&(first, name)));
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
                    None if !asks_for_keys => {
                        let name = rest.first().and_then(Segment::key);
                        match name {
                            Some(name) => Step::Found(self.data(site, first, name)),
                            None => Step::End,
                        }
                    }
                    None => Step::End,
                }
            }
            _ if asks_for_keys => Step::End,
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
                let iterator = iterator_name(block, label.as_str());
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

pub(crate) fn iterator_name<'a>(block: &'a Block, label: &'a str) -> &'a str {
    block
        .body
        .get_attribute("iterator")
        .and_then(|attribute| attribute.value.as_variable())
        .map_or(label, |name| name.as_str())
}

pub(crate) fn sites<'a>(term: &Term<'a>) -> Vec<Site<'a>> {
    let mut found = Vec::new();
    collect(term, &mut found);
    found
}

pub(crate) fn select<'a>(term: &Term<'a>) -> Vec<Term<'a>> {
    match narrow(term) {
        Some(parts) => parts.iter().flat_map(select).collect(),
        None => vec![term.clone()],
    }
}

/// `None` when the whole expression is what `term` stands for.
fn narrow<'a>(term: &Term<'a>) -> Option<Vec<Term<'a>>> {
    let path = term.path.as_slice();
    let part = |expression, path: &[Segment]| term.narrowed(expression, path);
    Some(match term.expression {
        Expression::Traversal(traversal) => {
            let full: Vec<Segment> = traversal
                .operators
                .iter()
                .map(|operator| segment(operator.value()))
                .chain(path.iter().cloned())
                .take(MAX_PATH)
                .collect();
            vec![part(&traversal.expr, &full)]
        }
        Expression::Parenthesis(parenthesis) => vec![part(parenthesis.inner(), path)],
        Expression::Conditional(conditional) => vec![
            part(&conditional.true_expr, path),
            part(&conditional.false_expr, path),
        ],
        Expression::FuncCall(call) if call.name.name.value().as_str() == "lookup" => {
            let mut arguments = call.args.iter();
            let mut parts = Vec::new();
            if let (Some(map), Some(key)) = (arguments.next(), arguments.next()) {
                let key = Segment::Index(key.as_str().map(str::to_string));
                let narrowed: Vec<Segment> =
                    std::iter::once(key).chain(path.iter().cloned()).collect();
                parts.push(part(map, &narrowed));
            }
            parts.extend(arguments.map(|argument| part(argument, path)));
            parts
        }
        Expression::Variable(_) => return None,
        _ if path.first() == Some(&Segment::Keys) => keys(term),
        _ if path.is_empty() => return None,
        Expression::FuncCall(call) => call
            .args
            .iter()
            .map(|argument| part(argument, path))
            .collect(),
        Expression::Array(array) => {
            let element = path
                .first()
                .and_then(Segment::key)
                .and_then(|key| key.parse::<usize>().ok())
                .and_then(|index| array.get(index));
            match (element, path.first()) {
                (Some(element), _) => vec![part(element, &path[1..])],
                (None, Some(Segment::Index(_))) => array
                    .iter()
                    .map(|element| part(element, &path[1..]))
                    .collect(),
                _ => array.iter().map(|element| part(element, path)).collect(),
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
            match selected {
                Some((_, value)) => vec![part(value.expr(), &path[1..])],
                None if is_absent_attribute => Vec::new(),
                None => {
                    let rest = match path.first() {
                        Some(Segment::Index(None)) => &path[1..],
                        _ => &[],
                    };
                    object
                        .iter()
                        .filter(|(key, _)| !object_key(key).is_some_and(is_ignored_key))
                        .map(|(_, value)| part(value.expr(), rest))
                        .collect()
                }
            }
        }
        Expression::ForExpr(for_expr) => for_results(term, for_expr, path.get(1..)),
        _ => return None,
    })
}

fn keys<'a>(term: &Term<'a>) -> Vec<Term<'a>> {
    let rest = &term.path[1..];
    match term.expression {
        Expression::Object(object) => object
            .iter()
            .filter_map(|(key, _)| match key {
                ObjectKey::Expression(Expression::Variable(_)) | ObjectKey::Ident(_) => None,
                ObjectKey::Expression(expression) => Some(term.narrowed(expression, rest)),
            })
            .collect(),
        Expression::ForExpr(for_expr) => for_expr
            .key_expr
            .iter()
            .map(|key| Term {
                scope: for_scope(term, for_expr),
                ..term.narrowed(key, rest)
            })
            .collect(),
        Expression::FuncCall(call) => {
            let path = match call.name.name.value().as_str() {
                "toset" => rest,
                "tomap" | "merge" => &term.path,
                _ => return Vec::new(),
            };
            call.args
                .iter()
                .map(|argument| term.narrowed(argument, path))
                .collect()
        }
        _ => Vec::new(),
    }
}

fn for_scope<'a>(term: &Term<'a>, for_expr: &'a ForExpr) -> Scope<'a> {
    let intro = &for_expr.intro;
    term.scope.looping(
        intro.key_var.as_ref().map(|key| key.value().as_str()),
        intro.value_var.value().as_str(),
        &intro.collection_expr,
    )
}

fn for_results<'a>(
    term: &Term<'a>,
    for_expr: &'a ForExpr,
    path: Option<&[Segment]>,
) -> Vec<Term<'a>> {
    let scope = for_scope(term, for_expr);
    for_expr
        .key_expr
        .iter()
        .chain(std::iter::once(&for_expr.value_expr))
        .map(|expression| Term {
            scope: scope.clone(),
            ..term.narrowed(expression, path.unwrap_or_default())
        })
        .collect()
}

fn collect<'a>(term: &Term<'a>, found: &mut Vec<Site<'a>>) {
    if let Some(parts) = narrow(term) {
        for part in &parts {
            collect(part, found);
        }
        return;
    }
    let mut visit = |expression: &'a Expression| collect(&term.child(expression), found);
    match term.expression {
        Expression::Variable(variable) => found.push(site(
            term,
            Written::Reference {
                head: variable.value().as_str(),
                path: term.path.clone(),
            },
        )),
        Expression::FuncCall(call) => {
            if let Some(path) = parameter_path_of(call) {
                found.push(site(term, Written::ParameterPath(path)));
                return;
            }
            for argument in call.args.iter() {
                visit(argument);
            }
            if is_arn_format(call) {
                found.push(site(term, Written::Arn(term.expression)));
            }
        }
        Expression::UnaryOp(operation) => visit(&operation.expr),
        Expression::BinaryOp(operation) => {
            visit(&operation.lhs_expr);
            visit(&operation.rhs_expr);
        }
        Expression::Array(array) => {
            for element in array.iter() {
                visit(element);
            }
        }
        Expression::Object(object) => {
            for (key, value) in object.iter() {
                if object_key(key).is_some_and(is_ignored_key) {
                    continue;
                }
                if let ObjectKey::Expression(expression) = key {
                    visit(expression);
                }
                visit(value.expr());
            }
        }
        Expression::ForExpr(for_expr) => {
            for result in for_results(term, for_expr, None) {
                collect(&result, found);
            }
        }
        Expression::String(text) => {
            if text.starts_with("arn:") {
                found.push(site(term, Written::Arn(term.expression)));
            }
        }
        Expression::StringTemplate(template) => {
            for element in template {
                collect_element(term, element, found);
            }
            let starts_as_arn = matches!(
                template.into_iter().next(),
                Some(Element::Literal(literal)) if literal.starts_with("arn:")
            );
            if starts_as_arn {
                found.push(site(term, Written::Arn(term.expression)));
            }
        }
        Expression::HeredocTemplate(heredoc) => {
            collect_template(term, &heredoc.template, found);
            let opens_json = matches!(
                heredoc.template.iter().next(),
                Some(Element::Literal(literal))
                    if literal.trim_start().starts_with(['{', '['])
            );
            if opens_json {
                found.push(site(term, Written::Json(&heredoc.template)));
            }
        }
        Expression::Null(_)
        | Expression::Bool(_)
        | Expression::Number(_)
        | Expression::Traversal(_)
        | Expression::Parenthesis(_)
        | Expression::Conditional(_) => {}
    }
}

fn site<'a>(term: &Term<'a>, written: Written<'a>) -> Site<'a> {
    Site {
        written,
        scope: term.scope.clone(),
        file: term.file,
        offset: term.expression.span(),
    }
}

fn parameter_path_of(call: &FuncCall) -> Option<&Expression> {
    (call.name.name.value().as_str() == PARAMETER_PATH)
        .then(|| call.args.iter().next())
        .flatten()
}

fn is_arn_format(call: &FuncCall) -> bool {
    call.name.name.value().as_str() == "format"
        && call
            .args
            .iter()
            .next()
            .and_then(Expression::as_str)
            .is_some_and(|format| format.starts_with("arn:"))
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

/// `None` when the template has a directive.
pub(crate) fn json_template<'a>(
    template: impl IntoIterator<Item = &'a Element>,
    interpolated: impl Fn(&'a Expression) -> Term<'a>,
) -> Option<(String, Vec<Term<'a>>)> {
    let mut text = String::new();
    let mut interpolations = Vec::new();
    for element in template {
        match element {
            Element::Literal(literal) => text.push_str(literal.value()),
            Element::Interpolation(interpolation) => {
                text.push_str(&format!("{INTERPOLATION_PREFIX}{}_", interpolations.len()));
                interpolations.push(interpolated(&interpolation.expr));
            }
            Element::Directive(_) => return None,
        }
    }
    Some((text, interpolations))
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
                let scope = term.scope.looping(
                    repeat.key_var.as_ref().map(|key| key.value().as_str()),
                    repeat.value_var.value().as_str(),
                    &repeat.collection_expr,
                );
                let inner = Term {
                    scope,
                    ..term.clone()
                };
                collect_template(&inner, &repeat.template, found);
            }
        },
    }
}
