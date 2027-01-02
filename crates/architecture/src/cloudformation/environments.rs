//! Chooses the diagrams that each template belongs to, and the parameter values of each.

use std::collections::BTreeMap;

use crate::root;

use super::samconfig;

/// The variables of a Terraform root whose default names the environment.
pub(crate) const ENVIRONMENT_VARIABLES: [&str; 5] = [
    "env",
    "environment",
    "environment_name",
    "env_name",
    "stage",
];

/// The environments that Terraform files and task definitions have.
#[derive(Default)]
pub(crate) struct Known {
    /// The spelling of each environment, by `root::canonical`.
    spellings: BTreeMap<String, String>,
    /// The environment whose root has the value as the default of an environment variable, or
    /// `None` when roots of several environments have it.
    by_value: BTreeMap<String, Option<String>>,
}

impl Known {
    pub(crate) fn add(&mut self, environment: &str) {
        self.spellings
            .entry(root::canonical(environment).to_string())
            .or_insert_with(|| environment.to_string());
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

    fn spelled(&self, environment: &str) -> Option<&String> {
        self.spellings.get(root::canonical(environment))
    }

    /// The spelling for `environment`, which becomes known.
    fn spelling(&mut self, environment: &str) -> String {
        self.add(environment);
        self.spellings[root::canonical(environment)].clone()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Environment(String),
    /// The environments whose components the template turns out to depend on, or else the
    /// diagram without an environment.
    Found,
}

pub(crate) struct Placement<'c> {
    pub(crate) target: Target,
    /// `None` leaves every parameter at its default.
    pub(super) environment: Option<&'c samconfig::Environment>,
}

/// `environments` are those of the `samconfig` that name this template.
pub(super) fn place<'c>(
    known: &mut Known,
    environments: &[(&'c str, &'c samconfig::Environment)],
    default: Option<&'c samconfig::Environment>,
    environment_of_path: Option<String>,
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
    // The rank of the reason and the name decide which of several is used.
    let mut chosen: BTreeMap<String, (u8, &str, String, &samconfig::Environment)> = BTreeMap::new();
    for &(name, environment) in environments {
        let named = known.spelled(name).cloned();
        let by_value = || {
            environment
                .values
                .values()
                .find_map(|value| known.by_value.get(value).cloned().flatten())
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
    chosen
        .into_values()
        .map(|(_, _, found, environment)| Placement {
            target: Target::Environment(known.spelling(&found)),
            environment: Some(environment),
        })
        .collect()
}
