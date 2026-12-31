//! Finds the components of one root and the dependencies between them.

mod iam;
mod reference;
mod routing;
mod security_group;
mod trigger;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use hcl_edit::Span;
use hcl_edit::expr::Expression;
use hcl_edit::structure::Body;

use crate::catalog::{self, Class, ModuleClass};
use crate::model::{Component, ComponentId, Dependency, Evidence, Kind, Location, Rule};
use crate::resolve::{Resolver, Scope, Term, each_attribute, object_key};
use crate::source::{Declared, File};
use crate::tree::{NodeId, NodeSource, Tree};

const GENERIC_LABELS: [&str; 5] = ["this", "main", "default", "that", "self"];
const MAX_OWNER_DEPTH: usize = 4;

#[derive(Clone)]
struct NodeBody<'a> {
    scope: Scope<'a>,
    body: &'a Body,
    file: &'a File,
}

struct Graph<'t, 'a> {
    tree: &'t Tree<'a>,
    resolver: Resolver<'t, 'a>,
    /// The ECS services that run each task definition.
    services: HashMap<NodeId, BTreeSet<NodeId>>,
    /// The task definitions and launch templates whose arguments count as a component's own.
    absorbed: HashMap<NodeId, BTreeSet<NodeId>>,
    components: Vec<NodeId>,
    edges: BTreeMap<(NodeId, NodeId), BTreeSet<Evidence>>,
}

pub(crate) fn analyze(tree: &Tree<'_>) -> (Vec<Component>, Vec<Dependency>) {
    let mut graph = Graph::new(tree);
    reference::find(&mut graph);
    trigger::find(&mut graph);
    routing::find(&mut graph);
    security_group::find(&mut graph);
    iam::find(&mut graph);
    graph.into_parts()
}

impl<'t, 'a> Graph<'t, 'a> {
    fn new(tree: &'t Tree<'a>) -> Self {
        let mut graph = Self {
            tree,
            resolver: Resolver::new(tree),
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
                Some("aws_autoscaling_group" | "aws_instance" | "aws_eks_node_group") => (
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

    fn resource_type(&self, node: NodeId) -> Option<&'a str> {
        match self.tree.nodes[node].source {
            NodeSource::Resource(resource) => Some(resource.resource_type),
            NodeSource::External(..) => None,
        }
    }

    fn module_class(&self, node: NodeId) -> Option<ModuleClass> {
        match self.tree.nodes[node].source {
            NodeSource::Resource(_) => None,
            NodeSource::External(_, class) => Some(class),
        }
    }

    fn component_class(&self, node: NodeId) -> Option<(Kind, &'static str)> {
        match self.tree.nodes[node].source {
            NodeSource::Resource(resource) => match catalog::classify(resource.resource_type) {
                Class::Component(kind, service) => Some((kind, service)),
                _ => None,
            },
            NodeSource::External(_, ModuleClass::Component(kind, service)) => Some((kind, service)),
            NodeSource::External(..) => None,
        }
    }

    fn declared(&self, node: NodeId) -> Declared<'a> {
        match self.tree.nodes[node].source {
            NodeSource::Resource(resource) => resource.declared,
            NodeSource::External(call, _) => call.declared,
        }
    }

    fn body(&self, node: NodeId) -> NodeBody<'a> {
        let Declared { block, file } = self.declared(node);
        NodeBody {
            scope: Scope::inside(self.tree.nodes[node].instance, &block.body),
            body: &block.body,
            file,
        }
    }

    /// The node's own body and those of the nodes it absorbs.
    fn bodies(&self, node: NodeId) -> Vec<NodeBody<'a>> {
        std::iter::once(node)
            .chain(self.absorbed.get(&node).into_iter().flatten().copied())
            .map(|node| self.body(node))
            .collect()
    }

    /// The attributes of the bodies whose enclosing names satisfy `wanted`.
    fn attributes(
        &self,
        bodies: &[NodeBody<'a>],
        wanted: impl Fn(&[&'a str]) -> bool,
    ) -> Vec<Term<'a>> {
        let mut found = Vec::new();
        for NodeBody { scope, body, file } in bodies {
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

    /// The values given to any of `keys`, as an attribute, a block or an object key at any depth.
    fn values(&self, bodies: &[NodeBody<'a>], keys: &[&str]) -> Vec<Term<'a>> {
        let mut found = Vec::new();
        for NodeBody { scope, body, file } in bodies {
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
                        search(&term, keys, &mut found);
                    }
                },
            );
        }
        found
    }

    /// The components that a reference to `node` stands for.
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

    fn component(&self, node: NodeId) -> Option<Component> {
        let (kind, service) = self.component_class(node)?;
        let instance = &self.tree.instances[self.tree.nodes[node].instance];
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
        };
        let name = [Some(label), instance.name]
            .into_iter()
            .flatten()
            .find(|name| !GENERIC_LABELS.contains(name))
            .unwrap_or(service);
        let Declared { block, file } = self.declared(node);
        Some(Component {
            id: ComponentId::new(&self.tree.root, &address),
            name: name.to_string(),
            kind,
            service,
            root: self.tree.root.clone(),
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

fn search<'a>(term: &Term<'a>, keys: &[&str], found: &mut Vec<Term<'a>>) {
    match term.expression {
        Expression::Object(object) => {
            for (key, value) in object.iter() {
                let value = term.child(value.expr());
                if object_key(key).is_some_and(|key| keys.contains(&key)) {
                    found.push(value);
                } else {
                    search(&value, keys, found);
                }
            }
        }
        Expression::Array(array) => {
            for element in array.iter() {
                search(&term.child(element), keys, found);
            }
        }
        Expression::FuncCall(call) => {
            for argument in call.args.iter() {
                search(&term.child(argument), keys, found);
            }
        }
        Expression::Conditional(conditional) => {
            search(&term.child(&conditional.true_expr), keys, found);
            search(&term.child(&conditional.false_expr), keys, found);
        }
        Expression::Parenthesis(parenthesis) => {
            search(&term.child(parenthesis.inner()), keys, found);
        }
        Expression::ForExpr(for_expr) => {
            let intro = &for_expr.intro;
            let scope = term
                .scope
                .bind(intro.value_var.value().as_str(), &intro.collection_expr);
            let value = Term {
                scope,
                ..term.child(&for_expr.value_expr)
            };
            search(&value, keys, found);
        }
        _ => {}
    }
}
