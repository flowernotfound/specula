//! Chooses the diagrams that each template belongs to, and the parameter values of each.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::root;

use super::samconfig;

pub(crate) const ENVIRONMENT_VARIABLES: [&str; 5] = [
    "env",
    "environment",
    "environment_name",
    "env_name",
    "stage",
];

const MAX_ENVIRONMENTS: usize = 64;
const MAX_NODES_OF_ENVIRONMENTS: usize = 200_000;

pub(super) fn environment_limit(nodes: usize) -> usize {
    (MAX_NODES_OF_ENVIRONMENTS / nodes.max(1)).clamp(1, MAX_ENVIRONMENTS)
}

#[derive(Default)]
pub(crate) struct Known {
    /// The environments that Terraform files and task definitions have, by `root::canonical`.
    declared: BTreeSet<String>,
    /// The spelling of each environment, by `root::canonical`.
    spellings: BTreeMap<String, String>,
    /// By the default of a variable that names the environment. `None` when roots of different
    /// environments have the default.
    by_value: BTreeMap<String, Option<String>>,
}

impl Known {
    pub(crate) fn add(&mut self, environment: &str) {
        self.declared
            .insert(root::canonical(environment).to_string());
        self.spelling(environment);
    }

    pub(crate) fn add_variable_default(&mut self, environment: &str, value: &str) {
        let found = self
            .by_value
            .entry(value.to_string())
            .or_insert_with(|| Some(environment.to_string()));
        let differs = found
            .as_deref()
            .is_some_and(|found| root::canonical(found) != root::canonical(environment));
        if differs {
            *found = None;
        }
    }

    /// The spelling of the declared environment that `name` is.
    fn declared_as(&self, name: &str) -> Option<&String> {
        let canonical = root::canonical(name);
        self.declared
            .contains(canonical)
            .then(|| &self.spellings[canonical])
    }

    /// The spelling for `environment`, which is the one that was seen first.
    fn spelling(&mut self, environment: &str) -> String {
        self.spellings
            .entry(root::canonical(environment).to_string())
            .or_insert_with(|| environment.to_string())
            .clone()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Environment(String),
    /// The environments in which the template and the rest turn out to depend on each other, or
    /// else the diagram without an environment.
    Found,
}

pub(crate) struct Placement<'c> {
    pub(crate) target: Target,
    /// `None` leaves every parameter at its default.
    pub(super) environment: Option<&'c samconfig::Environment>,
}

pub(super) fn place<'c>(
    known: &mut Known,
    environments: &[(&'c str, &'c samconfig::Environment)],
    default: Option<&'c samconfig::Environment>,
    environment_of_path: Option<String>,
    secrets: &HashSet<&str>,
    limit: usize,
) -> Vec<Placement<'c>> {
    if environments.is_empty() {
        let target = match environment_of_path {
            Some(found) => Target::Environment(known.spelling(&found)),
            None => Target::Found,
        };
        return vec![Placement {
            target,
            environment: default,
        }];
    }
    let mut chosen: BTreeMap<String, (u8, &str, String, &samconfig::Environment)> = BTreeMap::new();
    for &(name, environment) in environments {
        let named = known.declared_as(name).cloned();
        let by_value = || {
            let values = environment.values.iter();
            let mut usable = values.filter(|(name, _)| !secrets.contains(name.as_str()));
            usable.find_map(|(_, value)| known.by_value.get(value).cloned().flatten())
        };
        let (rank, found) = match named {
            Some(found) => (0, found),
            None => match by_value() {
                Some(found) => (1, found),
                None => (2, name.to_string()),
            },
        };
        let key = root::canonical(&found).to_string();
        let candidate = (rank, name, found, environment);
        match chosen.get(&key) {
            Some((rank, name, ..)) if (*rank, *name) <= (candidate.0, candidate.1) => {}
            _ => {
                chosen.insert(key, candidate);
            }
        }
    }
    let mut chosen: Vec<_> = chosen.into_values().collect();
    chosen.sort_by_key(|&(rank, name, ..)| (rank, name));
    chosen.truncate(limit);
    chosen
        .into_iter()
        .map(|(_, _, found, environment)| Placement {
            target: Target::Environment(known.spelling(&found)),
            environment: Some(environment),
        })
        .collect()
}
