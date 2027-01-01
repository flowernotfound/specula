//! Reads IAM policies, written as data sources, `jsonencode` or JSON text, into statements.

use std::collections::{BTreeSet, HashSet};

use hcl_edit::Span;
use hcl_edit::expr::{Expression, FuncCall};
use hcl_edit::structure::Body;
use hcl_edit::template::Element;
use serde_json::Value as Json;

use crate::model::Location;
use crate::pattern::{MAX_LENGTH, Pattern};
use crate::resolve::{self, Resolver, Scope, Segment, Step, Term, object_key};
use crate::source::Declared;
use crate::tree::{NodeId, NodeSource, Tree};

const PLACEHOLDER: &str = "__reference_";
const MAX_DEPTH: usize = 64;
const MAX_READS: usize = 100_000;
const MAX_ACTION_DEPTH: usize = 4;
const MAX_ACTION_READS: usize = 10_000;
const MAX_JSON_ARNS: usize = 64;

pub(crate) enum Action {
    Named(String),
    Unreadable,
}

#[derive(Default)]
pub(crate) struct AllowStatement {
    pub(crate) actions: Vec<Action>,
    pub(crate) resources: Vec<(NodeId, Location)>,
}

pub(crate) struct Reader<'r, 't, 'a> {
    tree: &'t Tree<'a>,
    resolver: &'r Resolver<'t, 'a>,
    seen: HashSet<(usize, *const Expression, Vec<Segment>)>,
    reads: usize,
    depth: usize,
    statements: Vec<AllowStatement>,
}

impl<'r, 't, 'a> Reader<'r, 't, 'a> {
    pub(crate) fn new(tree: &'t Tree<'a>, resolver: &'r Resolver<'t, 'a>) -> Self {
        Self {
            tree,
            resolver,
            seen: HashSet::new(),
            reads: 0,
            depth: 0,
            statements: Vec::new(),
        }
    }

    pub(crate) fn finish(self) -> Vec<AllowStatement> {
        self.statements
    }

    fn once(&mut self, term: &Term<'a>, read: impl Fn(&mut Self, &Term<'a>)) {
        self.reads += 1;
        let key = (
            term.scope.instance,
            std::ptr::from_ref(term.expression),
            term.path.clone(),
        );
        if self.reads <= MAX_READS && self.depth < MAX_DEPTH && self.seen.insert(key) {
            self.depth += 1;
            for part in resolve::select(term) {
                read(self, &part);
            }
            self.depth -= 1;
        }
    }

    pub(crate) fn policy(&mut self, term: &Term<'a>) {
        self.once(term, Self::read_policy);
    }

    fn read_policy(&mut self, term: &Term<'a>) {
        match term.expression {
            Expression::FuncCall(call) if is_jsonencode(call) => {
                if let Some(argument) = call.args.iter().next() {
                    self.objects(&term.child(argument));
                }
            }
            Expression::String(text) => {
                self.json(term, text.value(), &[]);
            }
            Expression::StringTemplate(template) => {
                self.template(term, &template.into_iter().collect::<Vec<_>>());
            }
            Expression::HeredocTemplate(heredoc) => {
                self.template(term, &heredoc.template.iter().collect::<Vec<_>>());
            }
            Expression::Conditional(conditional) => {
                self.policy(&term.child(&conditional.true_expr));
                self.policy(&term.child(&conditional.false_expr));
            }
            Expression::Parenthesis(parenthesis) => self.policy(&term.child(parenthesis.inner())),
            Expression::Array(array) => {
                for element in array.iter() {
                    self.policy(&term.child(element));
                }
            }
            Expression::Object(object) => {
                for (_, value) in object.iter() {
                    self.policy(&term.child(value.expr()));
                }
            }
            Expression::Variable(_) | Expression::Traversal(_) => self.reference(term),
            _ => self.opaque(term),
        }
    }

    fn reference(&mut self, term: &Term<'a>) {
        for site in resolve::sites(term) {
            let document = match (site.head, site.path.as_slice()) {
                ("data", [Segment::Attribute(data_type), Segment::Attribute(name), ..])
                    if data_type == "aws_iam_policy_document" =>
                {
                    Some(name.as_str())
                }
                _ => None,
            };
            if let Some(name) = document {
                let instance = term.scope.instance;
                let module = self.tree.instances[instance].module;
                if let Some(&declared) = module.data.get(&("aws_iam_policy_document", name)) {
                    self.document(instance, declared);
                }
                continue;
            }
            match self.resolver.step(&site) {
                Step::Follow(terms) => {
                    for term in terms {
                        self.policy(&term);
                    }
                }
                Step::Node(node) => self.managed_policy(node),
                Step::Found(_) | Step::End => {}
            }
        }
    }

    fn managed_policy(&mut self, node: NodeId) {
        let node = &self.tree.nodes[node];
        let NodeSource::Resource(resource) = node.source else {
            return;
        };
        if resource.resource_type != "aws_iam_policy" {
            return;
        }
        let Declared { block, file } = resource.declared;
        if let Some(attribute) = block.body.get_attribute("policy") {
            self.policy(&Term {
                scope: Scope::inside(node.instance, &block.body),
                expression: &attribute.value,
                file,
                path: Vec::new(),
            });
        }
    }

    fn opaque(&mut self, term: &Term<'a>) {
        let resources = self.resolver.references(term);
        self.statements.push(AllowStatement {
            actions: vec![Action::Unreadable],
            resources,
        });
    }

    fn template(&mut self, term: &Term<'a>, elements: &[&'a Element]) {
        let mut text = String::new();
        let mut interpolations = Vec::new();
        for element in elements {
            match element {
                Element::Literal(literal) => text.push_str(literal.value()),
                Element::Interpolation(interpolation) => {
                    text.push_str(&format!("{PLACEHOLDER}{}_", interpolations.len()));
                    interpolations.push(term.child(&interpolation.expr));
                }
                Element::Directive(_) => return self.opaque(term),
            }
        }
        if let [only] = interpolations.as_slice()
            && text.trim() == format!("{PLACEHOLDER}0_")
        {
            return self.policy(only);
        }
        if !self.json(term, &text, &interpolations) {
            self.opaque(term);
        }
    }

    fn json(&mut self, source: &Term<'a>, text: &str, interpolations: &[Term<'a>]) -> bool {
        match serde_json::from_str::<Json>(text.trim()) {
            Ok(value) => {
                self.json_value(source, &value, interpolations);
                true
            }
            Err(_) => false,
        }
    }

    fn json_value(&mut self, source: &Term<'a>, value: &Json, interpolations: &[Term<'a>]) {
        match value {
            Json::Array(values) => {
                for value in values {
                    self.json_value(source, value, interpolations);
                }
            }
            Json::Object(object) => {
                let field = |name: &str| {
                    object
                        .iter()
                        .find(|(key, _)| key.eq_ignore_ascii_case(name))
                        .map(|(_, value)| value)
                };
                let Some(resource) = field("resource") else {
                    for value in object.values() {
                        self.json_value(source, value, interpolations);
                    }
                    return;
                };
                if field("effect").and_then(Json::as_str) == Some("Deny") {
                    return;
                }
                let mut resources: Vec<(NodeId, Location)> = json_strings(resource)
                    .iter()
                    .flat_map(|text| {
                        text.split(PLACEHOLDER)
                            .skip(1)
                            .filter_map(|rest| rest.split('_').next()?.parse::<usize>().ok())
                    })
                    .filter_map(|index| interpolations.get(index))
                    .flat_map(|term| self.resolver.references(term))
                    .collect();
                let location = source.file.location(source.expression.span());
                for text in json_strings(resource) {
                    let named = self.named_by_json(source, text, interpolations);
                    resources.extend(named.into_iter().map(|node| (node, location.clone())));
                }
                self.statements.push(AllowStatement {
                    actions: field("action")
                        .map(json_strings)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|name| Action::Named(name.to_string()))
                        .collect(),
                    resources,
                });
            }
            Json::Null | Json::Bool(_) | Json::Number(_) | Json::String(_) => {}
        }
    }

    /// What an ARN in JSON text names, apart from what its interpolations refer to.
    fn named_by_json(
        &self,
        source: &Term<'a>,
        text: &str,
        interpolations: &[Term<'a>],
    ) -> Vec<NodeId> {
        let evaluator = &self.resolver.evaluator;
        if !text.starts_with("arn:") {
            return Vec::new();
        }
        let mut pieces = text.split(PLACEHOLDER);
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
                    if arn.len() > MAX_LENGTH {
                        return Vec::new();
                    }
                    joined.push(arn);
                }
            }
            arns = joined;
        }
        let mut found = Vec::new();
        for arn in &arns {
            let named = evaluator.find_arn(arn, source.scope.instance);
            found.extend(named.nodes);
            for (node, element) in named.parameters {
                found.extend(evaluator.parameter_references(node, element));
            }
        }
        found.retain(|node| !references.contains(node));
        found
    }

    pub(crate) fn objects(&mut self, term: &Term<'a>) {
        self.once(term, Self::read_objects);
    }

    fn read_objects(&mut self, term: &Term<'a>) {
        match term.expression {
            Expression::Object(object) => {
                let field = |names: &[&str]| {
                    object
                        .iter()
                        .find(|(key, _)| {
                            object_key(key).is_some_and(|key| {
                                names.iter().any(|name| key.eq_ignore_ascii_case(name))
                            })
                        })
                        .map(|(_, value)| value.expr())
                };
                match field(&["resource", "resources"]) {
                    Some(resource) => self.statement(
                        term,
                        field(&["effect"]),
                        field(&["action", "actions"]),
                        Some(resource),
                    ),
                    None => {
                        for (_, value) in object.iter() {
                            self.objects(&term.child(value.expr()));
                        }
                    }
                }
            }
            Expression::Array(array) => {
                for element in array.iter() {
                    self.objects(&term.child(element));
                }
            }
            Expression::FuncCall(call) => {
                for argument in call.args.iter() {
                    self.objects(&term.child(argument));
                }
            }
            Expression::Conditional(conditional) => {
                self.objects(&term.child(&conditional.true_expr));
                self.objects(&term.child(&conditional.false_expr));
            }
            Expression::Parenthesis(parenthesis) => self.objects(&term.child(parenthesis.inner())),
            Expression::ForExpr(for_expr) => {
                let intro = &for_expr.intro;
                let scope = term.scope.looping(
                    intro.key_var.as_ref().map(|key| key.value().as_str()),
                    intro.value_var.value().as_str(),
                    &intro.collection_expr,
                );
                self.objects(&Term {
                    scope,
                    ..term.child(&for_expr.value_expr)
                });
            }
            Expression::Variable(_) | Expression::Traversal(_) => {
                for site in resolve::sites(term) {
                    if let Step::Follow(terms) = self.resolver.step(&site) {
                        for term in terms {
                            self.objects(&term);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn statement(
        &mut self,
        term: &Term<'a>,
        effect: Option<&'a Expression>,
        actions: Option<&'a Expression>,
        resources: Option<&'a Expression>,
    ) {
        if effect.and_then(Expression::as_str) == Some("Deny") {
            return;
        }
        let mut statement = AllowStatement::default();
        if let Some(actions) = actions {
            let mut reads = 0;
            self.strings(&term.child(actions), 0, &mut reads, &mut statement.actions);
        }
        if let Some(resources) = resources {
            statement.resources = self.resolver.references(&term.child(resources));
        }
        self.statements.push(statement);
    }

    fn strings(&self, term: &Term<'a>, depth: usize, reads: &mut usize, found: &mut Vec<Action>) {
        *reads += 1;
        if *reads > MAX_ACTION_READS {
            found.push(Action::Unreadable);
            return;
        }
        for part in resolve::select(term) {
            match part.expression {
                Expression::String(text) => found.push(Action::Named(text.value().clone())),
                Expression::Array(array) => {
                    for element in array.iter() {
                        self.strings(&part.child(element), depth, reads, found);
                    }
                }
                Expression::Variable(_) if depth < MAX_ACTION_DEPTH => {
                    for site in resolve::sites(&part) {
                        match self.resolver.step(&site) {
                            Step::Follow(terms) => {
                                for term in terms {
                                    self.strings(&term, depth + 1, reads, found);
                                }
                            }
                            _ => found.push(Action::Unreadable),
                        }
                    }
                }
                _ => found.push(Action::Unreadable),
            }
        }
    }

    fn document(&mut self, instance: usize, declared: Declared<'a>) {
        let Declared { block, file } = declared;
        let scope = Scope::inside(instance, &block.body);
        let term = |scope: &Scope<'a>, expression: &'a Expression| Term {
            scope: scope.clone(),
            expression,
            file,
            path: Vec::new(),
        };
        for name in [
            "source_policy_documents",
            "override_policy_documents",
            "source_json",
            "override_json",
        ] {
            if let Some(attribute) = block.body.get_attribute(name) {
                self.policy(&term(&scope, &attribute.value));
            }
        }
        for (scope, body) in statement_blocks(&scope, &block.body) {
            let attribute = |name| body.get_attribute(name).map(|attribute| &attribute.value);
            let Some(resources) = attribute("resources") else {
                continue;
            };
            let base = term(&scope, resources);
            self.statement(
                &base,
                attribute("effect"),
                attribute("actions"),
                Some(resources),
            );
        }
    }
}

fn statement_blocks<'a>(scope: &Scope<'a>, body: &'a Body) -> Vec<(Scope<'a>, &'a Body)> {
    let mut found: Vec<(Scope<'a>, &'a Body)> = body
        .get_blocks("statement")
        .map(|block| (scope.clone(), &block.body))
        .collect();
    for block in body.get_blocks("dynamic") {
        let is_statement = block
            .labels
            .first()
            .is_some_and(|label| label.as_str() == "statement");
        let for_each = block.body.get_attribute("for_each");
        let content = block.body.get_blocks("content").next();
        if let (true, Some(for_each), Some(content)) = (is_statement, for_each, content) {
            let iterator = resolve::iterator_name(block, "statement");
            found.push((scope.iterate(iterator, &for_each.value), &content.body));
        }
    }
    found
}

fn is_jsonencode(call: &FuncCall) -> bool {
    call.name.name.value().as_str() == "jsonencode"
}

fn json_strings(value: &Json) -> Vec<&str> {
    match value {
        Json::String(text) => vec![text],
        Json::Array(values) => values.iter().filter_map(Json::as_str).collect(),
        _ => Vec::new(),
    }
}
