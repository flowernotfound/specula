//! Chooses the diagrams and the Terraform roots that each task definition belongs to.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use crate::ecs::Definition;
use crate::root;
use crate::tfstate::{self, Target};
use crate::tree::Tree;

type Environment = Option<String>;

#[derive(Default)]
pub(crate) struct Placement<'d> {
    /// The roots of each diagram, by index, with the definitions that are analyzed with them.
    pub(crate) roots: BTreeMap<(Environment, usize), Vec<&'d Definition>>,
    /// The definitions that are analyzed with no Terraform root.
    pub(crate) alone: Vec<(Environment, &'d Definition)>,
}

pub(crate) fn place<'d>(trees: &[Tree<'_>], definitions: &'d [Definition]) -> Placement<'d> {
    let environments: Vec<Environment> = trees
        .iter()
        .map(|tree| root::environment(tree.first_root_directory()))
        .collect();
    let mut placement = Placement::default();
    for (index, environment) in environments.iter().enumerate() {
        placement
            .roots
            .entry((environment.clone(), index))
            .or_default();
    }
    let mut words: BTreeMap<&str, &str> = BTreeMap::new();
    for word in definitions
        .iter()
        .filter_map(|definition| definition.environment.as_deref())
    {
        words.entry(root::canonical(word)).or_insert(word);
    }
    for definition in definitions {
        let root_with_most_addresses = |wanted: &dyn Fn(&Environment) -> bool| -> Option<usize> {
            (0..trees.len())
                .filter(|&index| wanted(&environments[index]))
                .map(|index| (found(&trees[index], definition), index))
                .filter(|&(count, _)| count > 0)
                .max_by_key(|&(count, index)| (count, Reverse(trees[index].first_root_directory())))
                .map(|(_, index)| index)
        };
        let chosen: Vec<(Environment, usize)> = match &definition.environment {
            Some(own) => {
                let same = |environment: &Environment| {
                    environment.as_deref().map(root::canonical) == Some(root::canonical(own))
                };
                match root_with_most_addresses(&same) {
                    Some(index) => vec![(environments[index].clone(), index)],
                    None => {
                        let environment = (0..trees.len())
                            .filter(|&index| same(&environments[index]))
                            .min_by_key(|&index| trees[index].first_root_directory())
                            .map_or_else(
                                || Some(words[root::canonical(own)].to_string()),
                                |index| environments[index].clone(),
                            );
                        match root_with_most_addresses(&Option::is_none) {
                            Some(index) => vec![(environment, index)],
                            None => {
                                placement.alone.push((environment, definition));
                                continue;
                            }
                        }
                    }
                }
            }
            None => {
                let named: BTreeSet<&Environment> = environments
                    .iter()
                    .filter(|environment| environment.is_some())
                    .collect();
                let mut chosen: Vec<(Environment, usize)> = named
                    .into_iter()
                    .filter_map(|named| {
                        let index = root_with_most_addresses(&|environment| environment == named)?;
                        Some((named.clone(), index))
                    })
                    .collect();
                if chosen.is_empty() {
                    chosen.extend(
                        root_with_most_addresses(&Option::is_none).map(|index| (None, index)),
                    );
                }
                if chosen.is_empty() {
                    placement.alone.push((None, definition));
                }
                chosen
            }
        };
        for key in chosen {
            placement.roots.entry(key).or_default().push(definition);
        }
    }
    placement
}

fn found(tree: &Tree<'_>, definition: &Definition) -> usize {
    definition
        .addresses
        .iter()
        .filter(|address| !matches!(tfstate::find(tree, 0, address), Target::Missing))
        .count()
}
