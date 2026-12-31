//! Expands each root module into its instances of modules, resources and external modules.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use hcl_edit::Span;

use crate::catalog::{self, ModuleClass};
use crate::model::{Location, Problem};
use crate::root;
use crate::source::{Call, Module, Resource};

const MAX_DEPTH: usize = 16;
const MAX_EXPANSIONS: usize = 2000;

pub(crate) type NodeId = usize;

pub(crate) enum Child {
    Local(usize),
    External(NodeId),
}

pub(crate) struct Instance<'a> {
    pub(crate) module: &'a Module<'a>,
    directory: &'a Path,
    /// The address prefix, such as `module.api.`.
    pub(crate) prefix: String,
    pub(crate) name: Option<&'a str>,
    pub(crate) caller: Option<(usize, &'a Call<'a>)>,
    pub(crate) resources: HashMap<(&'a str, &'a str), NodeId>,
    pub(crate) children: HashMap<&'a str, Child>,
}

pub(crate) enum NodeSource<'a> {
    Resource(&'a Resource<'a>),
    External(&'a Call<'a>, ModuleClass),
}

pub(crate) struct Node<'a> {
    pub(crate) instance: usize,
    pub(crate) source: NodeSource<'a>,
}

pub(crate) struct Tree<'a> {
    pub(crate) root: PathBuf,
    pub(crate) instances: Vec<Instance<'a>>,
    pub(crate) nodes: Vec<Node<'a>>,
    pub(crate) has_problem: bool,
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

    /// The directories that no other directory calls are roots. Directories that none of them
    /// reaches, such as modules that call each other, become roots one by one in path order.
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
        let mut tree = Tree {
            root: directory.to_path_buf(),
            instances: Vec::new(),
            nodes: Vec::new(),
            has_problem: false,
        };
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
            name: caller.map(|(_, call)| call.name),
            caller,
            resources: HashMap::new(),
            children: HashMap::new(),
        });
        tree.has_problem |= module.has_syntax_error;
        for resource in &module.resources {
            let key = (resource.resource_type, resource.name);
            if tree.instances[index].resources.contains_key(&key) {
                continue;
            }
            tree.has_problem |= matches!(
                catalog::classify(resource.resource_type),
                catalog::Class::Unsupported
            );
            let node = tree.nodes.len();
            tree.nodes.push(Node {
                instance: index,
                source: NodeSource::Resource(resource),
            });
            tree.instances[index].resources.insert(key, node);
        }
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
