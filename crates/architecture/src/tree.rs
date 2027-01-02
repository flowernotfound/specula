//! Expands each root module into its instances of modules, resources and external modules.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use hcl_edit::Span;

use crate::catalog::{self, ModuleClass};
use crate::ecs::Definition;
use crate::model::{Location, Problem};
use crate::root;
use crate::source::{Call, Module, Resource};

const MAX_DEPTH: usize = 16;
const MAX_EXPANSIONS: usize = 2000;

pub(crate) type NodeId = usize;

#[derive(Clone, Copy)]
pub(crate) enum Child {
    Local(usize),
    External(NodeId),
}

#[derive(Clone)]
pub(crate) struct Instance<'a> {
    pub(crate) module: &'a Module<'a>,
    directory: &'a Path,
    pub(crate) prefix: String,
    /// The instance of the root module that this one belongs to.
    pub(crate) root: usize,
    /// Whether the path of the root names an environment.
    pub(crate) has_environment: bool,
    pub(crate) name: Option<&'a str>,
    pub(crate) caller: Option<(usize, &'a Call<'a>)>,
    pub(crate) resources: HashMap<(&'a str, &'a str), NodeId>,
    pub(crate) children: HashMap<&'a str, Child>,
}

#[derive(Clone, Copy)]
pub(crate) enum NodeSource<'a> {
    Resource(&'a Resource<'a>),
    External(&'a Call<'a>, ModuleClass),
    Definition(&'a Definition),
}

#[derive(Clone, Copy)]
pub(crate) struct Node<'a> {
    pub(crate) instance: usize,
    pub(crate) source: NodeSource<'a>,
}

/// The instances and nodes of one or more root modules.
#[derive(Default)]
pub(crate) struct Tree<'a> {
    pub(crate) instances: Vec<Instance<'a>>,
    pub(crate) nodes: Vec<Node<'a>>,
    pub(crate) has_problem: bool,
}

impl<'a> Tree<'a> {
    pub(crate) fn first_root_directory(&self) -> &'a Path {
        self.instances[0].directory
    }

    pub(crate) fn root_directory(&self, instance: usize) -> &'a Path {
        self.instances[self.instances[instance].root].directory
    }

    /// Adds the instances and nodes of `other`, and returns the instance of its first root.
    pub(crate) fn include(&mut self, other: &Tree<'a>) -> usize {
        let instances = self.instances.len();
        let nodes = self.nodes.len();
        self.has_problem |= other.has_problem;
        self.instances
            .extend(other.instances.iter().map(|instance| {
                let mut instance = instance.clone();
                instance.root += instances;
                if let Some((caller, _)) = &mut instance.caller {
                    *caller += instances;
                }
                for node in instance.resources.values_mut() {
                    *node += nodes;
                }
                for child in instance.children.values_mut() {
                    match child {
                        Child::Local(instance) => *instance += instances,
                        Child::External(node) => *node += nodes,
                    }
                }
                instance
            }));
        self.nodes.extend(other.nodes.iter().map(|&node| Node {
            instance: node.instance + instances,
            ..node
        }));
        instances
    }

    /// Adds a root with the resources of `module` and without module calls.
    pub(crate) fn add_root(
        &mut self,
        module: &'a Module<'a>,
        directory: &'a Path,
        has_environment: bool,
    ) -> usize {
        let index = self.instances.len();
        self.instances.push(Instance {
            module,
            directory,
            prefix: String::new(),
            root: index,
            has_environment,
            name: None,
            caller: None,
            resources: HashMap::new(),
            children: HashMap::new(),
        });
        self.add_resources(index);
        index
    }

    fn add_resources(&mut self, index: usize) {
        for resource in &self.instances[index].module.resources {
            let key = (resource.resource_type, resource.name);
            if self.instances[index].resources.contains_key(&key) {
                continue;
            }
            let node = self.nodes.len();
            self.nodes.push(Node {
                instance: index,
                source: NodeSource::Resource(resource),
            });
            self.instances[index].resources.insert(key, node);
        }
    }
}

pub(crate) struct Expander<'a> {
    modules: &'a BTreeMap<&'a Path, Module<'a>>,
    expanded: BTreeSet<&'a Path>,
    expansions: usize,
    problems: BTreeSet<Problem>,
}

impl<'a> Expander<'a> {
    pub(crate) fn new(modules: &'a BTreeMap<&'a Path, Module<'a>>) -> Self {
        Self {
            modules,
            expanded: BTreeSet::new(),
            expansions: 0,
            problems: BTreeSet::new(),
        }
    }

    pub(crate) fn into_problems(self) -> BTreeSet<Problem> {
        self.problems
    }

    pub(crate) fn expand_roots(&mut self) -> Vec<Tree<'a>> {
        let modules = self.modules;
        let called: BTreeSet<PathBuf> = modules
            .iter()
            .flat_map(|(directory, module)| {
                module
                    .calls
                    .iter()
                    .filter(|call| root::is_local_source(call.source))
                    .filter_map(|call| root::join(directory, call.source))
                    .filter(move |target| target != *directory)
            })
            .collect();
        let mut trees: Vec<Tree<'a>> = modules
            .keys()
            .filter(|directory| !called.contains(**directory))
            .map(|directory| self.expand(directory))
            .collect();
        for directory in modules.keys() {
            if !self.expanded.contains(directory) {
                trees.push(self.expand(directory));
            }
        }
        trees
    }

    fn expand(&mut self, directory: &'a Path) -> Tree<'a> {
        let mut tree = Tree::default();
        self.instantiate(&mut tree, directory, String::new(), None, &mut Vec::new());
        tree
    }

    fn instantiate(
        &mut self,
        tree: &mut Tree<'a>,
        directory: &'a Path,
        prefix: String,
        caller: Option<(usize, &'a Call<'a>)>,
        ancestors: &mut Vec<&'a Path>,
    ) -> usize {
        let module = &self.modules[directory];
        self.expanded.insert(directory);
        let index = tree.instances.len();
        tree.instances.push(Instance {
            module,
            directory,
            prefix,
            root: 0,
            has_environment: root::environment(
                tree.instances
                    .first()
                    .map_or(directory, |root| root.directory),
            )
            .is_some(),
            name: caller.map(|(_, call)| call.name),
            caller,
            resources: HashMap::new(),
            children: HashMap::new(),
        });
        tree.has_problem |= module.has_syntax_error;
        tree.has_problem |= module.resources.iter().any(|resource| {
            matches!(
                catalog::classify(resource.resource_type),
                catalog::Class::Unsupported
            )
        });
        tree.add_resources(index);
        ancestors.push(directory);
        for call in &module.calls {
            if tree.instances[index].children.contains_key(call.name) {
                continue;
            }
            if let Some(child) = self.call(tree, index, call, ancestors) {
                tree.instances[index].children.insert(call.name, child);
            }
        }
        ancestors.pop();
        index
    }

    fn call(
        &mut self,
        tree: &mut Tree<'a>,
        parent: usize,
        call: &'a Call<'a>,
        ancestors: &mut Vec<&'a Path>,
    ) -> Option<Child> {
        if root::is_local_source(call.source) {
            let target = root::join(tree.instances[parent].directory, call.source)
                .and_then(|target| self.modules.get_key_value(target.as_path()))
                .map(|(target, _)| *target)
                .filter(|target| !ancestors.contains(target));
            if let Some(target) = target
                && ancestors.len() <= MAX_DEPTH
                && self.expansions < MAX_EXPANSIONS
            {
                self.expansions += 1;
                let prefix = format!("{}module.{}.", tree.instances[parent].prefix, call.name);
                let child = self.instantiate(tree, target, prefix, Some((parent, call)), ancestors);
                return Some(Child::Local(child));
            }
        } else {
            let class = catalog::classify_module(call.source);
            if class != ModuleClass::Unknown {
                let node = tree.nodes.len();
                tree.nodes.push(Node {
                    instance: parent,
                    source: NodeSource::External(call, class),
                });
                return Some(Child::External(node));
            }
        }
        tree.has_problem = true;
        let location: Location = call.declared.file.location(call.declared.block.span());
        self.problems.insert(Problem::UnresolvedModule {
            location,
            source: call.source.to_string(),
        });
        None
    }
}
