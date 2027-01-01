//! Evaluates expressions into the strings that they can be, with the parts that are unknown.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use hcl_edit::expr::{Expression, ForExpr, FuncCall, ObjectKey, Traversal, TraversalOperator};
use hcl_edit::template::Element;

use crate::names::{self, Index};
use crate::pattern::{MAX_LENGTH, Origin, Pattern};
use crate::resolve::{Scope, StandsFor};
use crate::template;
use crate::tree::{Child, NodeId, NodeSource, Tree};

const MAX_CANDIDATES: usize = 64;
const MAX_ELEMENTS: usize = 256;
const MAX_DEPTH: usize = 48;
/// The strings, lists and objects in one value.
const MAX_VALUE_SIZE: usize = 10_000;
/// The work of all evaluations and name matches of one analysis.
pub(crate) const MAX_WORK: usize = 5_000_000;

/// What is left of `MAX_WORK`. Nothing is evaluated once it is used up.
pub(crate) struct Budget(Cell<usize>);

impl Budget {
    pub(crate) fn new(work: usize) -> Self {
        Self(Cell::new(work))
    }

    pub(crate) fn spend(&self, work: usize) -> bool {
        let left = self.0.get().checked_sub(work);
        self.0.set(left.unwrap_or(0));
        left.is_some()
    }
}

#[derive(Default)]
pub(crate) struct Text {
    pub(crate) pattern: Pattern,
    /// The resources that the string takes a value from.
    pub(crate) references: BTreeSet<NodeId>,
}

#[derive(Clone)]
pub(crate) enum Value {
    Null,
    Text(Rc<Text>),
    List(Rc<Composite<Vec<Value>>>),
    /// By `Pattern::key` of each key.
    Map(Rc<Composite<BTreeMap<String, Entry>>>),
    /// One of these.
    Any(Rc<Composite<Vec<Value>>>),
    /// A resource or an external module, and the index of the element of its `for_each`.
    Resource(NodeId, Option<usize>),
}

#[derive(Clone)]
pub(crate) struct Entry {
    key: Rc<Text>,
    value: Value,
}

pub(crate) struct Composite<T> {
    items: T,
    size: usize,
    depth: usize,
}

impl Value {
    fn size(&self) -> usize {
        match self {
            Value::Null | Value::Text(_) | Value::Resource(..) => 1,
            Value::List(list) | Value::Any(list) => list.size,
            Value::Map(map) => map.size,
        }
    }

    fn depth(&self) -> usize {
        match self {
            Value::Null | Value::Text(_) | Value::Resource(..) => 0,
            Value::List(list) | Value::Any(list) => list.depth,
            Value::Map(map) => map.depth,
        }
    }

    fn text(pattern: Pattern) -> Value {
        Value::Text(Rc::new(Text {
            pattern,
            references: BTreeSet::new(),
        }))
    }

    fn literal(text: &str) -> Value {
        if text.len() > MAX_LENGTH {
            return Value::unknown();
        }
        Value::text(Pattern::literal(text))
    }

    fn unknown() -> Value {
        Value::text(Pattern::unknown(Origin::Other))
    }

    fn unknown_from(references: BTreeSet<NodeId>) -> Value {
        Value::Text(Rc::new(Text {
            pattern: Pattern::unknown(Origin::Other),
            references,
        }))
    }

    fn as_literal(&self) -> Option<&str> {
        match self {
            Value::Text(text) => text.pattern.as_text(),
            _ => None,
        }
    }

    /// The values that this is one of.
    pub(crate) fn alternatives(&self) -> &[Value] {
        match self {
            Value::Any(any) => &any.items,
            other => std::slice::from_ref(other),
        }
    }
}

const TASK_KEY: &str = "TaskDefinition";

/// The names that are visible to an expression.
#[derive(Clone)]
pub(crate) struct Env<'a> {
    scope: Scope<'a>,
    /// Innermost last. These hide the names of `scope`.
    bound: Vec<(&'a str, Value)>,
}

impl<'a> Env<'a> {
    pub(crate) fn new(scope: Scope<'a>) -> Self {
        Self {
            scope,
            bound: Vec::new(),
        }
    }
}

type Memo<T> = RefCell<HashMap<(usize, String), T>>;
/// The keys and values of a `for_each`.
type Elements = Rc<Vec<(Value, Value)>>;

pub(crate) struct Evaluator<'t, 'a> {
    pub(crate) tree: &'t Tree<'a>,
    pub(crate) budget: &'t Budget,
    index: OnceCell<Index>,
    /// `local.` and `var.` values by instance.
    values: Memo<Value>,
    elements: RefCell<HashMap<NodeId, Elements>>,
    /// What is being evaluated, to end cycles.
    active: RefCell<HashSet<(usize, String)>>,
    depth: Cell<usize>,
    /// Whether variables, data sources and conditions are unknown, so that a value that is known
    /// is made of written characters alone.
    written_only: bool,
}

impl<'t, 'a> Evaluator<'t, 'a> {
    pub(crate) fn new(tree: &'t Tree<'a>, budget: &'t Budget) -> Self {
        Self {
            tree,
            budget,
            index: OnceCell::new(),
            values: RefCell::default(),
            elements: RefCell::default(),
            active: RefCell::default(),
            depth: Cell::new(0),
            written_only: false,
        }
    }

    /// An evaluator of what is written without variables, data sources and conditions.
    pub(crate) fn written(&self) -> Self {
        Self {
            written_only: true,
            ..Self::new(self.tree, self.budget)
        }
    }

    pub(crate) fn index(&self) -> &Index {
        self.index.get_or_init(|| {
            let index = Index::build(self);
            // What was evaluated without an index has no references from name lookups.
            self.values.borrow_mut().clear();
            self.elements.borrow_mut().clear();
            index
        })
    }

    /// The strings that `expression` can be.
    pub(crate) fn strings(&self, scope: &Scope<'a>, expression: &'a Expression) -> Vec<Rc<Text>> {
        self.index();
        self.texts(&self.eval(expression, &Env::new(scope.clone())))
    }

    /// Takes `work` from the budget of the analysis, and returns false when it was used up.
    pub(crate) fn spend(&self, work: usize) -> bool {
        self.budget.spend(work)
    }

    /// The `TaskDefinition` strings of the input of a schedule, written as an object or as JSON.
    pub(crate) fn task_definitions(
        &self,
        scope: &Scope<'a>,
        expression: &'a Expression,
    ) -> Vec<Rc<Text>> {
        self.index();
        let env = Env::new(scope.clone());
        // JSON text is longer than the strings that are evaluated, so its parts are joined here.
        let json = match expression {
            Expression::String(text) => Some(text.value().to_string()),
            Expression::StringTemplate(template) => self.json_text(template.into_iter(), &env),
            Expression::HeredocTemplate(heredoc) => self.json_text(heredoc.template.iter(), &env),
            _ => None,
        };
        if let Some(json) = json {
            return task_definition_of_json(&json).into_iter().collect();
        }
        let input = self.eval(expression, &env);
        let mut found = Vec::new();
        for input in input.alternatives() {
            match input {
                Value::Map(map) => {
                    if let Some(entry) = map.items.get(&Pattern::literal(TASK_KEY).key()) {
                        found.extend(self.texts(&entry.value));
                    }
                }
                Value::Text(text) => {
                    let json = text.pattern.as_text().and_then(task_definition_of_json);
                    found.extend(json);
                }
                _ => {}
            }
        }
        found
    }

    /// The text of a template, with a placeholder for each interpolation that is not one string.
    fn json_text(
        &self,
        elements: impl Iterator<Item = &'a Element>,
        env: &Env<'a>,
    ) -> Option<String> {
        let mut json = String::new();
        for element in elements {
            match element {
                Element::Literal(literal) => json.push_str(literal.value()),
                Element::Interpolation(interpolation) => {
                    match self.texts(&self.eval(&interpolation.expr, env)).as_slice() {
                        [text] => json.push_str(&text.pattern.with_placeholders()),
                        _ => json.push(template::PLACEHOLDER),
                    }
                }
                Element::Directive(_) => return None,
            }
        }
        Some(json)
    }

    pub(crate) fn eval(&self, expression: &'a Expression, env: &Env<'a>) -> Value {
        if self.depth.get() >= MAX_DEPTH || !self.budget.spend(1) {
            return Value::unknown();
        }
        self.depth.set(self.depth.get() + 1);
        let value = self.eval_expression(expression, env);
        self.depth.set(self.depth.get() - 1);
        value
    }

    fn eval_expression(&self, expression: &'a Expression, env: &Env<'a>) -> Value {
        match expression {
            Expression::Null(_) => Value::Null,
            Expression::Bool(value) => Value::literal(&value.value().to_string()),
            Expression::Number(number) => Value::literal(&number.value().to_string()),
            Expression::String(text) => Value::literal(text.value()),
            Expression::Parenthesis(parenthesis) => self.eval(parenthesis.inner(), env),
            Expression::Array(array) => self.list(
                array
                    .iter()
                    .map(|element| self.eval(element, env))
                    .collect(),
            ),
            Expression::Object(object) => {
                let mut entries = Vec::new();
                for (key, value) in object.iter() {
                    let key = match key {
                        ObjectKey::Ident(name) => Value::literal(name.value()),
                        ObjectKey::Expression(Expression::Variable(name)) => {
                            Value::literal(name.value())
                        }
                        ObjectKey::Expression(key) => self.eval(key, env),
                    };
                    let value = self.eval(value.expr(), env);
                    entries.extend(self.texts(&key).into_iter().map(|key| (key, value.clone())));
                }
                self.map(entries)
            }
            Expression::StringTemplate(template) => self.template(template.into_iter(), env),
            Expression::HeredocTemplate(heredoc) => self.template(heredoc.template.iter(), env),
            // Which of the two it is depends on more than what is written.
            Expression::Conditional(_) if self.written_only => Value::unknown(),
            Expression::Conditional(conditional) => self.any(vec![
                self.eval(&conditional.true_expr, env),
                self.eval(&conditional.false_expr, env),
            ]),
            Expression::ForExpr(for_expr) => self.for_expression(for_expr, env),
            Expression::Variable(name) => self.variable(name.value().as_str(), env),
            Expression::Traversal(traversal) => self.traversal(traversal, env),
            Expression::FuncCall(call) => self.call(call, env),
            Expression::UnaryOp(_) | Expression::BinaryOp(_) => Value::unknown(),
        }
    }

    fn list(&self, items: Vec<Value>) -> Value {
        match self.measure(items.iter()) {
            Some((size, depth)) => Value::List(Rc::new(Composite { items, size, depth })),
            None => Value::unknown(),
        }
    }

    fn map(&self, entries: Vec<(Rc<Text>, Value)>) -> Value {
        let items: BTreeMap<String, Entry> = entries
            .into_iter()
            .map(|(key, value)| (key.pattern.key(), Entry { key, value }))
            .collect();
        match self.measure(items.values().map(|entry| &entry.value)) {
            Some((size, depth)) => Value::Map(Rc::new(Composite { items, size, depth })),
            None => Value::unknown(),
        }
    }

    fn any(&self, values: Vec<Value>) -> Value {
        let mut items: Vec<Value> = values
            .iter()
            .flat_map(Value::alternatives)
            .cloned()
            .collect();
        if items.len() > MAX_CANDIDATES {
            return Value::unknown();
        }
        if items.len() == 1 {
            return items.pop().expect("one item");
        }
        match self.measure(items.iter()) {
            Some((size, depth)) if !items.is_empty() => {
                Value::Any(Rc::new(Composite { items, size, depth }))
            }
            _ => Value::unknown(),
        }
    }

    /// The size and depth of a value of these items, or `None` when it is too large.
    fn measure<'v>(&self, items: impl Iterator<Item = &'v Value>) -> Option<(usize, usize)> {
        let mut size = 1_usize;
        let mut depth = 1;
        for item in items {
            size = size.saturating_add(item.size());
            depth = depth.max(item.depth() + 1);
            if !self.budget.spend(1) {
                return None;
            }
        }
        (size <= MAX_VALUE_SIZE && depth <= MAX_DEPTH).then_some((size, depth))
    }

    /// The strings that `value` can be.
    pub(crate) fn texts(&self, value: &Value) -> Vec<Rc<Text>> {
        let mut found = Vec::new();
        for value in value.alternatives() {
            match value {
                Value::Null => {}
                Value::Text(text) => found.push(text.clone()),
                other => {
                    let references = self.references(other);
                    found.push(Rc::new(Text {
                        pattern: Pattern::unknown(Origin::Other),
                        references,
                    }));
                }
            }
        }
        found.truncate(MAX_CANDIDATES);
        found
    }

    /// The resources in `value`.
    pub(crate) fn references(&self, value: &Value) -> BTreeSet<NodeId> {
        let mut found = BTreeSet::new();
        let mut pending = vec![value];
        while let Some(value) = pending.pop() {
            if !self.budget.spend(1) {
                break;
            }
            match value {
                Value::Null => {}
                Value::Text(text) => found.extend(&text.references),
                Value::List(list) | Value::Any(list) => pending.extend(&list.items),
                Value::Map(map) => pending.extend(map.items.values().map(|entry| &entry.value)),
                &Value::Resource(node, _) => {
                    found.insert(node);
                }
            }
        }
        found
    }

    /// Every way to take one string of each of `pieces` and join them.
    fn concatenate(&self, pieces: Vec<Vec<Rc<Text>>>) -> Value {
        let mut candidates = vec![Text::default()];
        for piece in &pieces {
            if candidates.len() * piece.len().max(1) > MAX_CANDIDATES {
                return Value::unknown_from(all_references(&pieces));
            }
            let mut next = Vec::new();
            for candidate in &candidates {
                for text in piece {
                    let mut pattern = candidate.pattern.clone();
                    pattern.append(&text.pattern);
                    let mut references = candidate.references.clone();
                    references.extend(&text.references);
                    if pattern.len() > MAX_LENGTH
                        || !self.budget.spend(1 + pattern.len() / 16 + references.len())
                    {
                        return Value::unknown_from(all_references(&pieces));
                    }
                    next.push(Text {
                        pattern,
                        references,
                    });
                }
            }
            if !piece.is_empty() {
                candidates = next;
            }
        }
        self.any(
            candidates
                .into_iter()
                .map(|text| Value::Text(Rc::new(text)))
                .collect(),
        )
    }

    fn template(&self, elements: impl Iterator<Item = &'a Element>, env: &Env<'a>) -> Value {
        let pieces = elements
            .map(|element| match element {
                Element::Literal(literal) => self.texts(&Value::literal(literal.value())),
                Element::Interpolation(interpolation) => {
                    self.texts(&self.eval(&interpolation.expr, env))
                }
                Element::Directive(_) => self.texts(&Value::unknown()),
            })
            .collect();
        self.concatenate(pieces)
    }

    fn for_expression(&self, for_expr: &'a ForExpr, env: &Env<'a>) -> Value {
        let intro = &for_expr.intro;
        let collection = self.eval(&intro.collection_expr, env);
        let mut list = Vec::new();
        let mut entries: Vec<(Rc<Text>, Value)> = Vec::new();
        for (key, value) in self.entries(&collection) {
            let mut inner = env.clone();
            if let Some(name) = &intro.key_var {
                inner.bound.push((name.value().as_str(), key));
            }
            inner.bound.push((intro.value_var.value().as_str(), value));
            let value = self.eval(&for_expr.value_expr, &inner);
            match &for_expr.key_expr {
                Some(key) => {
                    let keys = self.texts(&self.eval(key, &inner));
                    entries.extend(keys.into_iter().map(|key| (key, value.clone())));
                }
                None => list.push(value),
            }
        }
        if for_expr.key_expr.is_none() {
            return self.list(list);
        }
        if !for_expr.grouping {
            return self.map(entries);
        }
        let mut groups: BTreeMap<String, (Rc<Text>, Vec<Value>)> = BTreeMap::new();
        for (key, value) in entries {
            groups
                .entry(key.pattern.key())
                .or_insert_with(|| (key, Vec::new()))
                .1
                .push(value);
        }
        let groups = groups
            .into_values()
            .map(|(key, values)| (key, self.list(values)))
            .collect();
        self.map(groups)
    }

    /// The keys and values that a `for` expression goes through.
    fn entries(&self, value: &Value) -> Vec<(Value, Value)> {
        let too_many = |references| vec![(Value::unknown(), Value::unknown_from(references))];
        if !self.budget.spend(value.size()) {
            return too_many(BTreeSet::new());
        }
        let mut found = Vec::new();
        for value in value.alternatives() {
            match value {
                Value::Null => {}
                Value::Map(map) => found.extend(
                    map.items
                        .values()
                        .map(|entry| (Value::Text(entry.key.clone()), entry.value.clone())),
                ),
                Value::List(list) | Value::Any(list) => found.extend(
                    list.items
                        .iter()
                        .enumerate()
                        .map(|(index, item)| (Value::literal(&index.to_string()), item.clone())),
                ),
                &Value::Resource(node, None) if self.has_for_each(node) => {
                    found.extend(self.elements(node).iter().enumerate().map(
                        |(element, (key, _))| (key.clone(), Value::Resource(node, Some(element))),
                    ));
                }
                Value::Resource(..) => found.push((Value::unknown(), value.clone())),
                // A string with unknown parts can be a collection of one unknown element.
                Value::Text(text) if text.pattern.as_text().is_none() => {
                    found.push((Value::unknown(), value.clone()));
                }
                Value::Text(_) => {}
            }
        }
        if found.len() > MAX_ELEMENTS {
            return too_many(self.references(value));
        }
        found
    }

    fn has_for_each(&self, node: NodeId) -> bool {
        match self.tree.nodes[node].source {
            NodeSource::Resource(resource) => resource
                .declared
                .block
                .body
                .get_attribute("for_each")
                .is_some(),
            NodeSource::External(..) | NodeSource::Definition(_) => false,
        }
    }

    /// The keys and values of the `for_each` of the resource `node`.
    pub(crate) fn elements(&self, node: NodeId) -> Elements {
        if let Some(found) = self.elements.borrow().get(&node) {
            return found.clone();
        }
        let NodeSource::Resource(resource) = self.tree.nodes[node].source else {
            return Rc::default();
        };
        let Some(for_each) = resource.declared.block.body.get_attribute("for_each") else {
            return Rc::default();
        };
        let guard = (node, "for_each".to_string());
        if !self.active.borrow_mut().insert(guard.clone()) {
            return Rc::default();
        }
        let env = Env::new(Scope::new(self.tree.nodes[node].instance));
        let collection = self.eval(&for_each.value, &env);
        let elements = match &collection {
            // Each element of a set is its own key.
            Value::List(list) => list
                .items
                .iter()
                .map(|item| (item.clone(), item.clone()))
                .collect(),
            other => self.entries(other),
        };
        let elements = Rc::new(elements);
        self.active.borrow_mut().remove(&guard);
        self.elements.borrow_mut().insert(node, elements.clone());
        elements
    }

    /// The names inside the block of the resource `node`, for one element of its `for_each`, or
    /// for any of them when `element` is `None`.
    pub(crate) fn inside(&self, node: NodeId, element: Option<usize>) -> Env<'a> {
        let mut env = Env::new(Scope::new(self.tree.nodes[node].instance));
        if self.has_for_each(node) {
            let elements = self.elements(node);
            let (key, value) = match element.and_then(|element| elements.get(element)) {
                Some(found) => found.clone(),
                None => (
                    self.any(elements.iter().map(|(key, _)| key.clone()).collect()),
                    self.any(elements.iter().map(|(_, value)| value.clone()).collect()),
                ),
            };
            env.bound.push(("each", self.pair(key, value)));
        }
        env
    }

    fn pair(&self, key: Value, value: Value) -> Value {
        let name = |name: &str| {
            Rc::new(Text {
                pattern: Pattern::literal(name),
                references: BTreeSet::new(),
            })
        };
        self.map(vec![(name("key"), key), (name("value"), value)])
    }

    fn variable(&self, name: &str, env: &Env<'a>) -> Value {
        if let Some((_, value)) = env.bound.iter().rev().find(|(bound, _)| *bound == name) {
            return value.clone();
        }
        let Some((collection, stands_for, outer)) = env.scope.binding(name) else {
            return Value::unknown();
        };
        let collection = self.eval(collection, &Env::new(outer.clone()));
        let (keys, values): (Vec<Value>, Vec<Value>) =
            self.entries(&collection).into_iter().unzip();
        match stands_for {
            StandsFor::Value => self.any(values),
            StandsFor::Key => self.any(keys),
            StandsFor::Entry => {
                // A set has no keys of its own.
                let keys = match &collection {
                    Value::List(_) => values.clone(),
                    _ => keys,
                };
                self.pair(self.any(keys), self.any(values))
            }
        }
    }

    fn traversal(&self, traversal: &'a Traversal, env: &Env<'a>) -> Value {
        let mut operators: &[_] = &traversal.operators;
        let mut next_name = || {
            let TraversalOperator::GetAttr(name) = operators.first()?.value() else {
                return None;
            };
            operators = &operators[1..];
            Some(name.value().as_str())
        };
        let value = match &traversal.expr {
            Expression::Variable(head) => {
                let head = head.value().as_str();
                let is_bound = env.bound.iter().any(|(name, _)| *name == head)
                    || env.scope.binding(head).is_some();
                let instance = env.scope.instance;
                match head {
                    _ if is_bound => self.variable(head, env),
                    "var" => next_name()
                        .map_or_else(Value::unknown, |name| self.input_variable(instance, name)),
                    "local" => {
                        next_name().map_or_else(Value::unknown, |name| self.local(instance, name))
                    }
                    "module" => {
                        let child = next_name()
                            .and_then(|name| self.tree.instances[instance].children.get(name));
                        while matches!(
                            operators.first().map(|operator| operator.value()),
                            Some(
                                TraversalOperator::Index(_)
                                    | TraversalOperator::FullSplat(_)
                                    | TraversalOperator::LegacyIndex(_)
                            )
                        ) {
                            operators = &operators[1..];
                        }
                        match child {
                            Some(&Child::External(node)) => Value::Resource(node, None),
                            Some(&Child::Local(child)) => {
                                let output = match operators.first().map(|first| first.value()) {
                                    Some(TraversalOperator::GetAttr(name)) => self.tree.instances
                                        [child]
                                        .module
                                        .outputs
                                        .get(name.value().as_str()),
                                    _ => None,
                                };
                                match output {
                                    Some(output) => {
                                        operators = &operators[1..];
                                        let env = Env::new(Scope::new(child));
                                        self.eval(output.expression, &env)
                                    }
                                    None => Value::unknown(),
                                }
                            }
                            None => Value::unknown(),
                        }
                    }
                    "data" => {
                        let (Some(data_type), Some(name)) = (next_name(), next_name()) else {
                            return Value::unknown();
                        };
                        let attribute = next_name();
                        self.data(instance, data_type, name, attribute)
                    }
                    resource_type => {
                        let node = next_name().and_then(|name| {
                            self.tree.instances[instance]
                                .resources
                                .get(&(resource_type, name))
                        });
                        match node {
                            Some(&node) => Value::Resource(node, None),
                            None => Value::unknown(),
                        }
                    }
                }
            }
            other => self.eval(other, env),
        };
        self.apply(
            value,
            operators.iter().map(|operator| operator.value()),
            env,
        )
    }

    fn apply<'o>(
        &self,
        mut value: Value,
        mut operators: impl Iterator<Item = &'a TraversalOperator> + Clone + 'o,
        env: &Env<'a>,
    ) -> Value
    where
        'a: 'o,
    {
        while let Some(operator) = operators.next() {
            value = match operator {
                TraversalOperator::GetAttr(name) => self.get(&value, name.value().as_str()),
                TraversalOperator::LegacyIndex(index) => {
                    self.index_into(&value, &Value::literal(&index.value().to_string()))
                }
                TraversalOperator::Index(index) => self.index_into(&value, &self.eval(index, env)),
                TraversalOperator::AttrSplat(_) | TraversalOperator::FullSplat(_) => {
                    let elements = self.entries(&value);
                    let rest: Vec<&TraversalOperator> = operators.collect();
                    let items = elements
                        .into_iter()
                        .map(|(_, element)| self.apply(element, rest.iter().copied(), env))
                        .collect();
                    return self.list(items);
                }
            };
        }
        value
    }

    fn get(&self, value: &Value, name: &str) -> Value {
        let found = value
            .alternatives()
            .iter()
            .map(|value| match value {
                Value::Map(map) => map
                    .items
                    .get(&Pattern::literal(name).key())
                    .map_or_else(Value::unknown, |entry| entry.value.clone()),
                &Value::Resource(node, element) => self.attribute(node, element, name),
                Value::Text(text) => {
                    let origin = text
                        .pattern
                        .as_unknown()
                        .map_or(Origin::Other, |origin| origin.attribute(name));
                    Value::Text(Rc::new(Text {
                        pattern: Pattern::unknown(origin),
                        references: text.references.clone(),
                    }))
                }
                Value::Null | Value::List(_) | Value::Any(_) => Value::unknown(),
            })
            .collect();
        self.any(found)
    }

    fn index_into(&self, value: &Value, index: &Value) -> Value {
        if !self.budget.spend(value.size()) {
            return Value::unknown();
        }
        let key = index.as_literal();
        let found = value
            .alternatives()
            .iter()
            .map(|value| match (value, key) {
                (Value::Map(map), Some(key)) => map
                    .items
                    .get(&Pattern::literal(key).key())
                    .map_or_else(Value::unknown, |entry| entry.value.clone()),
                (Value::Map(map), None) => self.any(
                    map.items
                        .values()
                        .map(|entry| entry.value.clone())
                        .collect(),
                ),
                (Value::List(list), key) => match key.and_then(|key| key.parse::<usize>().ok()) {
                    Some(index) => list
                        .items
                        .get(index)
                        .cloned()
                        .unwrap_or_else(Value::unknown),
                    None => self.any(list.items.clone()),
                },
                (&Value::Resource(node, None), Some(key)) if self.has_for_each(node) => {
                    let element = self
                        .elements(node)
                        .iter()
                        .position(|(candidate, _)| candidate.as_literal() == Some(key));
                    Value::Resource(node, element)
                }
                (Value::Resource(..), _) => value.clone(),
                _ => Value::unknown_from(self.references(value)),
            })
            .collect();
        self.any(found)
    }

    /// The name attributes of a resource are its names. Any other attribute is unknown.
    fn attribute(&self, node: NodeId, element: Option<usize>, name: &str) -> Value {
        let unknown = || Value::unknown_from(BTreeSet::from([node]));
        let NodeSource::Resource(resource) = self.tree.nodes[node].source else {
            return unknown();
        };
        let Some(written) = names::name_attribute(resource.resource_type, name)
            .and_then(|name| resource.declared.block.body.get_attribute(name))
        else {
            return unknown();
        };
        let guard = (node, format!("{element:?}.{name}"));
        if !self.active.borrow_mut().insert(guard.clone()) {
            return unknown();
        }
        let value = self.eval(&written.value, &self.inside(node, element));
        self.active.borrow_mut().remove(&guard);
        let named = self
            .texts(&value)
            .into_iter()
            .map(|text| {
                let mut references = text.references.clone();
                references.insert(node);
                Value::Text(Rc::new(Text {
                    pattern: text.pattern.clone(),
                    references,
                }))
            })
            .collect();
        self.any(named)
    }

    fn input_variable(&self, instance: usize, name: &str) -> Value {
        if self.written_only {
            // Not `Origin::Other`, which `try` and `coalesce` pass over.
            return Value::text(Pattern::unknown(Origin::Variable(name.into())));
        }
        self.memoized(instance, format!("var.{name}"), || {
            let found = &self.tree.instances[instance];
            if let Some((parent, call)) = found.caller
                && let Some(argument) = call.declared.block.body.get_attribute(name)
            {
                let env = Env::new(Scope::inside(parent, &call.declared.block.body));
                return self.eval(&argument.value, &env);
            }
            match found.module.variable_defaults.get(name) {
                Some(default) => self.eval(default.expression, &Env::new(Scope::new(instance))),
                None => Value::text(Pattern::unknown(Origin::Variable(name.into()))),
            }
        })
    }

    fn local(&self, instance: usize, name: &str) -> Value {
        self.memoized(instance, format!("local.{name}"), || {
            match self.tree.instances[instance].module.locals.get(name) {
                Some(local) => self.eval(local.expression, &Env::new(Scope::new(instance))),
                None => Value::unknown(),
            }
        })
    }

    fn memoized(&self, instance: usize, name: String, eval: impl FnOnce() -> Value) -> Value {
        let key = (instance, name);
        if let Some(value) = self.values.borrow().get(&key) {
            return value.clone();
        }
        if !self.active.borrow_mut().insert(key.clone()) {
            return Value::unknown();
        }
        let value = eval();
        self.active.borrow_mut().remove(&key);
        self.values.borrow_mut().insert(key, value.clone());
        value
    }

    fn data(
        &self,
        instance: usize,
        data_type: &'a str,
        name: &'a str,
        attribute: Option<&str>,
    ) -> Value {
        if self.written_only {
            return Value::text(Pattern::unknown(Origin::Data(data_type.into())));
        }
        if matches!(
            data_type,
            "aws_caller_identity" | "aws_region" | "aws_partition"
        ) {
            let origin = Origin::Data(data_type.into());
            let origin = attribute.map_or_else(|| origin.clone(), |name| origin.attribute(name));
            return Value::text(Pattern::unknown(origin));
        }
        if let Some((written, scope)) = self.query(instance, data_type, name)
            && attribute.is_some_and(|attribute| names::is_query(data_type, attribute))
        {
            return self.eval(written, &Env::new(scope));
        }
        if self.index.get().is_none() {
            return Value::unknown();
        }
        let guard = (instance, format!("data.{data_type}.{name}"));
        if !self.active.borrow_mut().insert(guard.clone()) {
            return Value::unknown();
        }
        let found = self.data_targets(instance, data_type, name);
        let mut references: BTreeSet<NodeId> = found.nodes.into_iter().collect();
        for (node, element) in found.parameters {
            references.extend(self.parameter_references(node, element));
        }
        self.active.borrow_mut().remove(&guard);
        Value::unknown_from(references)
    }

    /// The name that a data source is looked up by, and the scope in which it is written.
    pub(crate) fn query(
        &self,
        instance: usize,
        data_type: &'a str,
        name: &'a str,
    ) -> Option<(&'a Expression, Scope<'a>)> {
        let module = self.tree.instances[instance].module;
        let declared = module.data.get(&(data_type, name))?;
        let attribute = declared
            .block
            .body
            .get_attribute(names::query_attribute(data_type)?)?;
        let scope = Scope::inside(instance, &declared.block.body);
        Some((&attribute.value, scope))
    }

    fn call(&self, call: &'a FuncCall, env: &Env<'a>) -> Value {
        let mut arguments: Vec<Value> = call
            .args
            .iter()
            .map(|argument| self.eval(argument, env))
            .collect();
        if call.args.expand_final()
            && let Some(last) = arguments.pop()
        {
            arguments.extend(self.entries(&last).into_iter().map(|(_, value)| value));
        }
        self.function(call.name.name.value().as_str(), &arguments)
    }

    fn function(&self, name: &str, arguments: &[Value]) -> Value {
        let unknown = || {
            let references = arguments
                .iter()
                .flat_map(|argument| self.references(argument))
                .collect();
            Value::unknown_from(references)
        };
        let Some(first) = arguments.first() else {
            return Value::unknown();
        };
        let literal = |index: usize| arguments.get(index).and_then(Value::as_literal);
        match name {
            "jsonencode" | "toset" | "sort" | "nonsensitive" => first.clone(),
            "merge" => {
                let mut entries = Vec::new();
                for argument in arguments.iter().flat_map(Value::alternatives) {
                    if let Value::Map(map) = argument {
                        if !self.budget.spend(map.size) {
                            return unknown();
                        }
                        entries.extend(
                            map.items
                                .values()
                                .map(|entry| (entry.key.clone(), entry.value.clone())),
                        );
                    }
                }
                self.map(entries)
            }
            "concat" => {
                let mut items = Vec::new();
                for value in arguments.iter().flat_map(Value::alternatives) {
                    match value {
                        Value::List(list) => items.extend(list.items.iter().cloned()),
                        other => items.push(other.clone()),
                    }
                    if items.len() > MAX_ELEMENTS {
                        return unknown();
                    }
                }
                self.list(items)
            }
            "keys" => self.list(
                self.entries(first)
                    .into_iter()
                    .map(|(key, _)| key)
                    .collect(),
            ),
            "try" | "coalesce" => arguments
                .iter()
                .find(|argument| match argument {
                    Value::Null => false,
                    Value::Text(text) => {
                        text.pattern.as_unknown() != Some(&Origin::Other)
                            && text.pattern.as_text() != Some("")
                    }
                    _ => true,
                })
                .unwrap_or(first)
                .clone(),
            "lower" => {
                let lowered = self
                    .texts(first)
                    .into_iter()
                    .map(|text| {
                        Value::Text(Rc::new(Text {
                            pattern: text.pattern.map_text(str::to_lowercase),
                            references: text.references.clone(),
                        }))
                    })
                    .collect();
                self.any(lowered)
            }
            "replace" => match (literal(1), literal(2)) {
                // A search string between slashes is a regular expression.
                (Some(from), Some(to)) if !from.is_empty() && !from.starts_with('/') => {
                    let replaced = self
                        .texts(first)
                        .into_iter()
                        .map(|text| {
                            let pattern = text.pattern.map_text(|known| known.replace(from, to));
                            if pattern.len() > MAX_LENGTH {
                                return unknown();
                            }
                            Value::Text(Rc::new(Text {
                                pattern,
                                references: text.references.clone(),
                            }))
                        })
                        .collect();
                    self.any(replaced)
                }
                _ => unknown(),
            },
            "format" => match first.as_literal() {
                Some(format) => {
                    let mut pieces = Vec::new();
                    let mut values = arguments[1..].iter();
                    let mut rest = format;
                    while let Some((before, after)) = rest.split_once('%') {
                        pieces.push(self.texts(&Value::literal(before)));
                        let end = after
                            .find(|character: char| {
                                character.is_ascii_alphabetic() || character == '%'
                            })
                            .map_or(after.len(), |end| end + 1);
                        pieces.push(if &after[..end] == "%" {
                            self.texts(&Value::literal("%"))
                        } else {
                            self.texts(values.next().unwrap_or(&Value::unknown()))
                        });
                        rest = &after[end..];
                    }
                    pieces.push(self.texts(&Value::literal(rest)));
                    self.concatenate(pieces)
                }
                None => unknown(),
            },
            "join" => match (first.as_literal(), arguments.get(1)) {
                (Some(separator), Some(Value::List(list))) => {
                    let mut pieces = Vec::new();
                    for (index, item) in list.items.iter().enumerate() {
                        if index > 0 {
                            pieces.push(self.texts(&Value::literal(separator)));
                        }
                        pieces.push(self.texts(item));
                    }
                    self.concatenate(pieces)
                }
                _ => unknown(),
            },
            _ => unknown(),
        }
    }
}

fn task_definition_of_json(json: &str) -> Option<Rc<Text>> {
    let json: serde_json::Value = serde_json::from_str(json.trim()).ok()?;
    let task = json.get(TASK_KEY)?.as_str()?;
    (task.len() <= MAX_LENGTH).then(|| {
        Rc::new(Text {
            pattern: Pattern::literal(task),
            references: BTreeSet::new(),
        })
    })
}

fn all_references(pieces: &[Vec<Rc<Text>>]) -> BTreeSet<NodeId> {
    pieces
        .iter()
        .flatten()
        .flat_map(|text| text.references.iter().copied())
        .collect()
}
