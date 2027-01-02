//! Finds the components of one root and the dependencies between them.

mod database;
mod iam;
mod reference;
mod routing;
mod security_group;
mod trigger;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use hcl_edit::Span;
use hcl_edit::expr::Expression;
use hcl_edit::structure::Body;

use crate::catalog::{self, Class, ModuleClass};
use crate::ecs;
use crate::eval::Budget;
use crate::model::{Component, ComponentId, Dependency, Evidence, Kind, Location, Rule};
use crate::resolve::{
    self, MAX_SITES, Resolver, Scope, Segment, Step, Term, each_attribute, object_key,
};
use crate::source::{Declared, File};
use crate::tree::{NodeId, NodeSource, Tree};

const GENERIC_LABELS: [&str; 5] = ["this", "main", "default", "that", "self"];
const MAX_OWNER_DEPTH: usize = 4;

struct Connection {
    resource_type: &'static str,
    source_keys: &'static [&'static str],
    target_keys: &'static [&'static str],
}

#[derive(Clone)]
struct NodeBody<'a> {
    scope: Scope<'a>,
    body: &'a Body,
    file: &'a File,
    is_module: bool,
}

struct Graph<'t, 'a> {
    tree: &'t Tree<'a>,
    resolver: Resolver<'t, 'a>,
    services: HashMap<NodeId, BTreeSet<NodeId>>,
    absorbed: HashMap<NodeId, BTreeSet<NodeId>>,
    components: Vec<NodeId>,
    edges: BTreeMap<(NodeId, NodeId), BTreeSet<Evidence>>,
}

pub(crate) fn has_components(tree: &Tree<'_>) -> bool {
    tree.nodes
        .iter()
        .any(|node| component_class(node.source).is_some())
}

pub(crate) fn analyze(tree: &Tree<'_>, budget: &Budget) -> (Vec<Component>, Vec<Dependency>) {
    let mut graph = Graph::new(tree, budget);
    reference::find(&mut graph);
    trigger::find(&mut graph);
    routing::find(&mut graph);
    security_group::find(&mut graph);
    iam::find(&mut graph);
    database::find(&mut graph);
    graph.into_parts()
}

impl<'t, 'a> Graph<'t, 'a> {
    fn new(tree: &'t Tree<'a>, budget: &'t Budget) -> Self {
        let mut graph = Self {
            tree,
            resolver: Resolver::new(tree, budget),
            services: HashMap::new(),
            absorbed: HashMap::new(),
            components: Vec::new(),
            edges: BTreeMap::new(),
        };
        graph.absorb();
        graph.components = (0..tree.nodes.len())
            .filter(|&node| {
                graph.component_class(node).is_some() && !graph.services.contains_key(&node)
            })
            .collect();
        graph
    }

    fn absorb(&mut self) {
        for node in 0..self.tree.nodes.len() {
            let (key, target): (&str, &[&str]) = match self.resource_type(node) {
                Some("aws_ecs_service") => ("task_definition", &["aws_ecs_task_definition"]),
                Some("aws_autoscaling_group" | "aws_instance") => (
                    "launch_",
                    &["aws_launch_template", "aws_launch_configuration"],
                ),
                _ => continue,
            };
            let found: Vec<NodeId> = self
                .attributes(&[self.body(node)], |names| {
                    names.iter().any(|name| name.starts_with(key))
                })
                .iter()
                .flat_map(|term| self.resolver.nodes(term))
                .filter(|&found| {
                    self.resource_type(found)
                        .is_some_and(|found| target.contains(&found))
                })
                .collect();
            for found in found {
                self.absorbed.entry(node).or_default().insert(found);
                if self.resource_type(found) == Some("aws_ecs_task_definition") {
                    self.services.entry(found).or_default().insert(node);
                }
            }
        }
    }

    fn absorbs(&self, component: NodeId, node: NodeId) -> bool {
        self.absorbed
            .get(&component)
            .is_some_and(|absorbed| absorbed.contains(&node))
    }

    fn refer_from(&self, component: NodeId) {
        let absorbed = self.absorbed.get(&component).into_iter().flatten();
        let nodes = std::iter::once(component)
            .chain(absorbed.copied())
            .collect();
        self.resolver.evaluator.referrer.set(nodes);
    }

    fn resource_type(&self, node: NodeId) -> Option<&'a str> {
        match self.tree.nodes[node].source {
            NodeSource::Resource(resource) => Some(resource.resource_type),
            NodeSource::Definition(_) => Some("aws_ecs_service"),
            NodeSource::External(..) => None,
        }
    }

    fn module_class(&self, node: NodeId) -> Option<ModuleClass> {
        match self.tree.nodes[node].source {
            NodeSource::Resource(_) | NodeSource::Definition(_) => None,
            NodeSource::External(_, class) => Some(class),
        }
    }

    fn component_class(&self, node: NodeId) -> Option<(Kind, &'static str)> {
        component_class(self.tree.nodes[node].source)
    }

    fn declared(&self, node: NodeId) -> Declared<'a> {
        match self.tree.nodes[node].source {
            NodeSource::Resource(resource) => resource.declared,
            NodeSource::External(call, _) => call.declared,
            NodeSource::Definition(definition) => Declared {
                block: definition
                    .file
                    .body
                    .blocks()
                    .next()
                    .expect("the generated body holds one block"),
                file: &definition.file,
            },
        }
    }

    fn body(&self, node: NodeId) -> NodeBody<'a> {
        let Declared { block, file } = self.declared(node);
        NodeBody {
            scope: Scope::inside(self.tree.nodes[node].instance, &block.body),
            body: &block.body,
            file,
            is_module: self.module_class(node).is_some(),
        }
    }

    fn bodies(&self, node: NodeId) -> Vec<NodeBody<'a>> {
        std::iter::once(node)
            .chain(self.absorbed.get(&node).into_iter().flatten().copied())
            .map(|node| self.body(node))
            .collect()
    }

    fn attributes(
        &self,
        bodies: &[NodeBody<'a>],
        wanted: impl Fn(&[&'a str]) -> bool,
    ) -> Vec<Term<'a>> {
        let mut found = Vec::new();
        for NodeBody {
            scope, body, file, ..
        } in bodies
        {
            each_attribute(
                scope.clone(),
                body,
                &mut Vec::new(),
                &mut |names, scope, expression| {
                    if wanted(names) {
                        found.push(Term {
                            scope: scope.clone(),
                            expression,
                            file,
                            path: Vec::new(),
                        });
                    }
                },
            );
        }
        found
    }

    fn values(&self, bodies: &[NodeBody<'a>], keys: &[&str]) -> Vec<Term<'a>> {
        let mut found = Vec::new();
        for &NodeBody {
            ref scope,
            body,
            file,
            is_module,
        } in bodies
        {
            let resolver = is_module.then_some(&self.resolver);
            let mut search = Search::new(keys, resolver);
            each_attribute(
                scope.clone(),
                body,
                &mut Vec::new(),
                &mut |names, scope, expression| {
                    let term = Term {
                        scope: scope.clone(),
                        expression,
                        file,
                        path: Vec::new(),
                    };
                    if names.iter().any(|name| keys.contains(name)) {
                        found.push(term);
                    } else {
                        search.visit(&term, &mut found);
                    }
                },
            );
        }
        found
    }

    fn owners(&self, node: NodeId) -> BTreeSet<NodeId> {
        let mut found = BTreeSet::new();
        self.add_owners(node, 0, &mut found);
        found
    }

    fn add_owners(&self, node: NodeId, depth: usize, found: &mut BTreeSet<NodeId>) {
        if let Some(services) = self.services.get(&node) {
            found.extend(services);
        } else if self.component_class(node).is_some() {
            found.insert(node);
        } else if let Some(Class::Part(owner)) = self.resource_type(node).map(catalog::classify)
            && depth < MAX_OWNER_DEPTH
        {
            let body = self.body(node);
            for term in self.attributes(&[body], |names| names == [owner]) {
                for owner in self.resolver.nodes(&term) {
                    self.add_owners(owner, depth + 1, found);
                }
            }
        }
    }

    fn event_components_with_targets(&self) -> BTreeSet<NodeId> {
        self.edges
            .keys()
            .map(|&(from, _)| from)
            .filter(|&from| matches!(self.component_class(from), Some((Kind::Event, _))))
            .collect()
    }

    fn connect(&mut self, from: NodeId, to: NodeId, rule: Rule, location: &Location) {
        for from in self.owners(from) {
            for to in self.owners(to) {
                if from != to {
                    self.edges.entry((from, to)).or_default().insert(Evidence {
                        location: location.clone(),
                        rule,
                    });
                }
            }
        }
    }

    /// Removes the `Reference` evidence at `location` from the dependency of `from` on `to`.
    fn disconnect_reference(&mut self, from: NodeId, to: NodeId, location: &Location) {
        for from in self.owners(from) {
            for to in self.owners(to) {
                if let Some(evidence) = self.edges.get_mut(&(from, to)) {
                    evidence.remove(&Evidence {
                        location: location.clone(),
                        rule: Rule::Reference,
                    });
                    if evidence.is_empty() {
                        self.edges.remove(&(from, to));
                    }
                }
            }
        }
    }

    fn component(&self, node: NodeId) -> Option<Component> {
        let (kind, service) = self.component_class(node)?;
        let instance = &self.tree.instances[self.tree.nodes[node].instance];
        let root = self.tree.root_directory(self.tree.nodes[node].instance);
        if let (NodeSource::Resource(resource), Some(template)) =
            (self.tree.nodes[node].source, instance.module.template)
        {
            let (id, name) = template.names.get(resource.resource_type, resource.name);
            let Declared { block, file } = resource.declared;
            return Some(Component {
                id: ComponentId::new(root, &format!("{}/{id}", template.file_name)),
                name: name.to_string(),
                kind,
                service,
                root: root.to_path_buf(),
                location: file.location(block.span()),
            });
        }
        let (address, label) = match self.tree.nodes[node].source {
            NodeSource::Resource(resource) => (
                format!(
                    "{}{}.{}",
                    instance.prefix, resource.resource_type, resource.name
                ),
                resource.name,
            ),
            NodeSource::External(call, _) => (
                format!("{}module.{}", instance.prefix, call.name),
                call.name,
            ),
            NodeSource::Definition(definition) => {
                return Some(definition.component(root));
            }
        };
        let name = [Some(label), instance.name]
            .into_iter()
            .flatten()
            .find(|name| !GENERIC_LABELS.contains(name))
            .unwrap_or(service);
        let Declared { block, file } = self.declared(node);
        Some(Component {
            id: ComponentId::new(root, &address),
            name: name.to_string(),
            kind,
            service,
            root: root.to_path_buf(),
            location: file.location(block.span()),
        })
    }

    fn into_parts(self) -> (Vec<Component>, Vec<Dependency>) {
        let components: BTreeMap<NodeId, Component> = self
            .components
            .iter()
            .filter_map(|&node| Some((node, self.component(node)?)))
            .collect();
        let dependencies = self
            .edges
            .into_iter()
            .filter_map(|((from, to), evidence)| {
                Some(Dependency {
                    from: components.get(&from)?.id.clone(),
                    to: components.get(&to)?.id.clone(),
                    evidence: evidence.into_iter().collect(),
                })
            })
            .collect();
        (components.into_values().collect(), dependencies)
    }
}

fn component_class(source: NodeSource<'_>) -> Option<(Kind, &'static str)> {
    match source {
        NodeSource::Resource(resource) => match catalog::classify(resource.resource_type) {
            Class::Component(kind, service) => Some((kind, service)),
            _ => None,
        },
        NodeSource::External(_, ModuleClass::Component(kind, service)) => Some((kind, service)),
        NodeSource::External(..) => None,
        NodeSource::Definition(_) => Some((ecs::KIND, ecs::SERVICE)),
    }
}

struct Search<'s, 't, 'a> {
    keys: &'s [&'s str],
    /// `None` leaves names unfollowed.
    resolver: Option<&'s Resolver<'t, 'a>>,
    followed: HashSet<(usize, *const Expression, Vec<Segment>)>,
    sites: usize,
}

impl<'s, 't, 'a> Search<'s, 't, 'a> {
    fn new(keys: &'s [&'s str], resolver: Option<&'s Resolver<'t, 'a>>) -> Self {
        Self {
            keys,
            resolver,
            followed: HashSet::new(),
            sites: 0,
        }
    }

    fn visit(&mut self, term: &Term<'a>, found: &mut Vec<Term<'a>>) {
        let mut pending = vec![Pending::Unselected(term.clone())];
        while let Some(next) = pending.pop() {
            let added = pending.len();
            match next {
                Pending::Found(term) => found.push(term),
                Pending::Named(term) => {
                    if self.claim(&term) {
                        pending.push(Pending::Unselected(term));
                    }
                }
                Pending::Unselected(term) => {
                    pending.extend(resolve::select(&term).into_iter().map(Pending::Selected));
                }
                Pending::Selected(term) => self.expand(&term, &mut pending),
            }
            pending[added..].reverse();
        }
    }

    fn expand(&self, term: &Term<'a>, pending: &mut Vec<Pending<'a>>) {
        let whole = |expression| Pending::Unselected(term.child(expression));
        match term.expression {
            Expression::Object(object) => {
                for (key, value) in object.iter() {
                    let value = term.child(value.expr());
                    pending.push(
                        if object_key(key).is_some_and(|key| self.keys.contains(&key)) {
                            Pending::Found(value)
                        } else {
                            Pending::Unselected(value)
                        },
                    );
                }
            }
            Expression::Array(array) => pending.extend(array.iter().map(whole)),
            Expression::FuncCall(call) => pending.extend(call.args.iter().map(whole)),
            Expression::ForExpr(for_expr) => {
                let intro = &for_expr.intro;
                let scope = term.scope.looping(
                    intro.key_var.as_ref().map(|key| key.value().as_str()),
                    intro.value_var.value().as_str(),
                    &intro.collection_expr,
                );
                pending.push(Pending::Unselected(Term {
                    scope,
                    ..term.child(&for_expr.value_expr)
                }));
            }
            Expression::Variable(_) => self.follow(term, pending),
            _ => {}
        }
    }

    fn follow(&self, term: &Term<'a>, pending: &mut Vec<Pending<'a>>) {
        let Some(resolver) = self.resolver else {
            return;
        };
        for site in resolve::sites(term) {
            if let Step::Follow(terms) = resolver.step(&site) {
                pending.extend(terms.into_iter().map(Pending::Named));
            }
        }
    }

    fn claim(&mut self, term: &Term<'a>) -> bool {
        let visit = (
            term.scope.instance,
            std::ptr::from_ref(term.expression),
            term.path.clone(),
        );
        let claimed = self.sites < MAX_SITES && self.followed.insert(visit);
        if claimed {
            self.sites += resolve::sites(term).len();
        }
        claimed
    }
}

enum Pending<'a> {
    Found(Term<'a>),
    Named(Term<'a>),
    Unselected(Term<'a>),
    Selected(Term<'a>),
}
