//! What one diagram shows: the components of a directory and those of other directories that they
//! are directly connected to, their labels and their dependencies.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use architecture::{Component, ComponentId, Detail, Diagram, Evidence, Rule};

use crate::directory_label;
use crate::texts::Texts;

const ID_SEPARATORS: [char; 3] = ['/', ':', '.'];

pub(crate) struct Node {
    pub(crate) id: ComponentId,
    pub(crate) name: String,
    pub(crate) detail: String,
    /// Not in the directory that the diagram shows, or in none.
    pub(crate) outside: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Edge {
    /// Indexes into `Graph::nodes`.
    pub(crate) from: usize,
    pub(crate) to: usize,
    pub(crate) policy_or_name_only: bool,
}

#[derive(Default)]
pub(crate) struct Graph {
    pub(crate) nodes: Vec<Node>,
    pub(crate) edges: Vec<Edge>,
}

impl Graph {
    pub(crate) fn is_near(&self, node: usize, selected: usize) -> bool {
        node == selected
            || self.edges.iter().any(|edge| {
                (edge.from == selected && edge.to == node)
                    || (edge.to == selected && edge.from == node)
            })
    }
}

fn is_policy_or_name_only(evidence: &[Evidence]) -> bool {
    evidence
        .iter()
        .all(|evidence| matches!(evidence.rule, Rule::IamPolicy | Rule::ParameterName))
}

pub(crate) fn directories(diagram: &Diagram) -> Vec<(PathBuf, usize)> {
    let mut found: BTreeMap<&Path, usize> = BTreeMap::new();
    for root in diagram
        .components
        .iter()
        .filter_map(|component| component.root.as_deref())
    {
        *found.entry(root).or_default() += 1;
    }
    found
        .into_iter()
        .map(|(root, count)| (root.to_path_buf(), count))
        .collect()
}

fn second_line(component: &Component, texts: &Texts) -> String {
    match component.detail {
        Detail::Service(service) => service.to_string(),
        Detail::Program { language, role } => (texts.program)(language, role),
        Detail::Used => (texts.kind)(component.kind).to_string(),
    }
}

pub(crate) fn build(diagram: &Diagram, directory: Option<&Path>, texts: &Texts) -> Graph {
    let inside: HashSet<&ComponentId> = diagram
        .components
        .iter()
        .filter(|component| {
            directory.is_none_or(|directory| component.root.as_deref() == Some(directory))
        })
        .map(|component| &component.id)
        .collect();
    let dependencies: Vec<_> = diagram
        .dependencies
        .iter()
        .filter(|dependency| inside.contains(&dependency.from) || inside.contains(&dependency.to))
        .collect();
    let connected: HashSet<&ComponentId> = dependencies
        .iter()
        .flat_map(|dependency| [&dependency.from, &dependency.to])
        .collect();
    let components: Vec<_> = diagram
        .components
        .iter()
        .filter(|component| inside.contains(&component.id) || connected.contains(&component.id))
        .collect();
    let outside: Vec<bool> = components
        .iter()
        .map(|component| !inside.contains(&component.id))
        .collect();
    let lines: Vec<String> = components
        .iter()
        .map(|component| second_line(component, texts))
        .collect();
    let shown_directory = |index: usize| {
        let root = components[index].root.as_deref();
        root.filter(|_| outside[index])
    };

    let mut same: BTreeMap<(&str, &str, Option<&Path>), Vec<usize>> = BTreeMap::new();
    for (index, component) in components.iter().enumerate() {
        same.entry((&component.name, &lines[index], shown_directory(index)))
            .or_default()
            .push(index);
    }
    let mut details: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(index, line)| match shown_directory(index) {
            Some(root) => format!("{line} · {}", directory_label(root)),
            None => line.clone(),
        })
        .collect();
    for members in same.values().filter(|members| members.len() > 1) {
        let ids: Vec<&str> = members
            .iter()
            .map(|&index| components[index].id.as_str())
            .collect();
        for (&index, distinction) in members.iter().zip(distinctions(&ids)) {
            details[index] = format!("{} · {distinction}", details[index]);
        }
    }

    let indexes: HashMap<&ComponentId, usize> = components
        .iter()
        .enumerate()
        .map(|(index, component)| (&component.id, index))
        .collect();
    let edges = dependencies
        .iter()
        .filter_map(|dependency| {
            let from = *indexes.get(&dependency.from)?;
            let to = *indexes.get(&dependency.to)?;
            (from != to).then(|| Edge {
                from,
                to,
                policy_or_name_only: is_policy_or_name_only(&dependency.evidence),
            })
        })
        .collect();
    let nodes = components
        .iter()
        .zip(details)
        .zip(outside)
        .map(|((component, detail), outside)| Node {
            id: component.id.clone(),
            name: component.name.clone(),
            detail,
            outside,
        })
        .collect();
    Graph { nodes, edges }
}

fn distinctions(ids: &[&str]) -> Vec<String> {
    let segments: Vec<Vec<(usize, &str)>> = ids.iter().map(|id| segments(id)).collect();
    let shortest = segments.iter().map(Vec::len).min().unwrap_or(0);
    let mut leading = (0..shortest)
        .take_while(|&index| {
            segments
                .iter()
                .all(|parts| parts[index].1 == segments[0][index].1)
        })
        .count();
    let from_end = |parts: &[(usize, &str)], index: usize| {
        parts[parts.len() - 1 - index].1 == segments[0][segments[0].len() - 1 - index].1
    };
    let mut trailing = (0..shortest - leading)
        .take_while(|&index| segments.iter().all(|parts| from_end(parts, index)))
        .count();
    while segments
        .iter()
        .any(|parts| parts.len() == leading + trailing)
    {
        if leading > 0 {
            leading -= 1;
        } else if trailing > 0 {
            trailing -= 1;
        } else {
            break;
        }
    }
    ids.iter()
        .zip(&segments)
        .map(|(id, parts)| {
            let (start, _) = parts[leading];
            let (last, text) = parts[parts.len() - 1 - trailing];
            id[start..last + text.len()].to_string()
        })
        .collect()
}

fn segments(id: &str) -> Vec<(usize, &str)> {
    let mut start = 0;
    id.split(ID_SEPARATORS)
        .map(|part| {
            let segment = (start, part);
            start += part.len() + 1;
            segment
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use architecture::SourceFile;
    use ui::settings::Language;

    use super::*;
    use crate::tests::depend;
    use crate::texts::texts_for;

    fn analyze(files: &[(&str, &str)]) -> Vec<Diagram> {
        let files: Vec<SourceFile> = files
            .iter()
            .map(|(path, text)| SourceFile {
                path: Path::new(path),
                text,
            })
            .collect();
        architecture::analyze(&files).diagrams
    }

    fn build(diagram: &Diagram, directory: Option<&Path>) -> Graph {
        super::build(diagram, directory, texts_for(Language::En))
    }

    const FUNCTION_AND_TABLE: &str = r#"
resource "aws_dynamodb_table" "orders" {}
resource "aws_sqs_queue" "jobs" {}
resource "aws_s3_bucket" "files" {}
resource "aws_iam_role" "worker" {}
resource "aws_iam_role_policy" "worker" {
  role = aws_iam_role.worker.id
  policy = jsonencode({
    Statement = [
      { Action = ["dynamodb:PutItem"], Resource = aws_dynamodb_table.orders.arn },
      { Action = ["sqs:SendMessage"], Resource = aws_sqs_queue.jobs.arn },
    ]
  })
}
resource "aws_lambda_function" "worker" {
  role = aws_iam_role.worker.arn
  environment {
    variables = {
      QUEUE  = aws_sqs_queue.jobs.url
      BUCKET = aws_s3_bucket.files.bucket
    }
  }
}
"#;

    // Summary: A dependency with a policy as its only evidence is marked, and one with a reference
    // is not.
    #[test]
    fn only_dependencies_without_other_evidence_are_marked() {
        // Arrange: A function with a policy only, a policy and a reference, and a reference only.
        let diagrams = analyze(&[("main.tf", FUNCTION_AND_TABLE)]);

        // Act: Build the graph.
        let graph = build(&diagrams[0], None);

        // Assert: Only the dependency on the table is marked.
        let mut found: Vec<(&str, bool)> = graph
            .edges
            .iter()
            .map(|edge| {
                let name = graph.nodes[edge.to].name.as_str();
                (name, edge.policy_or_name_only)
            })
            .collect();
        found.sort();
        assert_eq!(found, [("files", false), ("jobs", false), ("orders", true)]);
    }

    // Summary: A dependency is marked only when each of its evidences is an IAM policy or a name.
    #[test]
    fn policies_and_names_are_marked() {
        let cases: [(&str, &[Rule], bool); 4] = [
            ("name", &[Rule::ParameterName], true),
            (
                "policy and name",
                &[Rule::IamPolicy, Rule::ParameterName],
                true,
            ),
            (
                "name and reference",
                &[Rule::ParameterName, Rule::Reference],
                false,
            ),
            (
                "policy and trigger",
                &[Rule::IamPolicy, Rule::Trigger],
                false,
            ),
        ];
        for (name, rules, expected) in cases {
            // Arrange: Two queues with a dependency of the rules of the case.
            let mut diagrams = analyze(&[(
                "main.tf",
                r#"resource "aws_sqs_queue" "a" {}
resource "aws_sqs_queue" "b" {}"#,
            )]);
            depend(
                &mut diagrams[0],
                ".:aws_sqs_queue.a",
                ".:aws_sqs_queue.b",
                rules,
            );

            // Act: Build the graph.
            let graph = build(&diagrams[0], None);

            // Assert: The dependency is marked as the case says.
            assert_eq!(graph.edges[0].policy_or_name_only, expected, "{name}");
        }
    }

    fn shown(graph: &Graph) -> Vec<(&str, &str, bool)> {
        graph
            .nodes
            .iter()
            .map(|node| (node.id.as_str(), node.detail.as_str(), node.outside))
            .collect()
    }

    fn connections(graph: &Graph) -> Vec<(&str, &str)> {
        let mut found: Vec<(&str, &str)> = graph
            .edges
            .iter()
            .map(|edge| {
                let id = |index: usize| graph.nodes[index].id.as_str();
                (id(edge.from), id(edge.to))
            })
            .collect();
        found.sort();
        found
    }

    // Summary: A directory also shows what its components depend on or are depended on by in other
    // directories, without the dependencies between those.
    #[test]
    fn a_directory_shows_its_direct_neighbors() {
        // Arrange: Dependencies out of and into the queue of `api`, and two that do not touch it.
        let queue = r#"resource "aws_sqs_queue" "jobs" {}"#;
        let two = r#"resource "aws_sqs_queue" "jobs" {}
resource "aws_s3_bucket" "files" {}"#;
        let mut diagrams = analyze(&[
            ("api/main.tf", queue),
            ("batch/main.tf", two),
            ("web/main.tf", two),
        ]);
        let api = "api:aws_sqs_queue.jobs";
        let batch = "batch:aws_sqs_queue.jobs";
        let web = "web:aws_sqs_queue.jobs";
        for (from, to) in [
            (api, batch),
            (web, api),
            (batch, web),
            ("web:aws_s3_bucket.files", web),
        ] {
            depend(&mut diagrams[0], from, to, &[Rule::Reference]);
        }

        // Act: Build the graph of `api`.
        let graph = build(&diagrams[0], Some(Path::new("api")));

        // Assert: The two neighbors are outside and show their directories.
        assert_eq!(
            shown(&graph),
            [
                (api, "Amazon SQS", false),
                (batch, "Amazon SQS · batch", true),
                (web, "Amazon SQS · web", true),
            ]
        );

        // Assert: Only the dependencies of the queue of `api` are there.
        assert_eq!(connections(&graph), [(api, batch), (web, api)]);
    }

    // Summary: Neighbors of one name, service and directory show what differs in their IDs, and
    // the folder itself is written as a dot.
    #[test]
    fn neighbors_are_told_apart() {
        // Arrange: A function in `app` that uses two queues of one name at the folder itself.
        let modules = r#"module "orders" { source = "./modules/queue" }
module "carts" { source = "./modules/queue" }"#;
        let mut diagrams = analyze(&[
            ("main.tf", modules),
            (
                "modules/queue/main.tf",
                r#"resource "aws_sqs_queue" "jobs" {}"#,
            ),
            ("app/main.tf", r#"resource "aws_lambda_function" "api" {}"#),
        ]);
        let function = "app:aws_lambda_function.api";
        let carts = ".:module.carts.aws_sqs_queue.jobs";
        let orders = ".:module.orders.aws_sqs_queue.jobs";
        for queue in [carts, orders] {
            depend(&mut diagrams[0], function, queue, &[Rule::Reference]);
        }

        // Act: Build the graph of `app`.
        let graph = build(&diagrams[0], Some(Path::new("app")));

        // Assert: The queues show the folder and their modules.
        let mut found = shown(&graph);
        found.sort();
        assert_eq!(
            found,
            [
                (carts, "Amazon SQS · . · carts", true),
                (orders, "Amazon SQS · . · orders", true),
                (function, "AWS Lambda", false),
            ]
        );
    }

    // Summary: A directory without neighbors keeps only its components.
    #[test]
    fn a_directory_keeps_its_own_components() {
        // Arrange: Two roots of one environment.
        let queue = r#"resource "aws_sqs_queue" "jobs" {}"#;
        let diagrams = analyze(&[
            ("api/main.tf", FUNCTION_AND_TABLE),
            ("batch/main.tf", queue),
        ]);

        // Act: Build the graph of one directory and list the directories.
        let graph = build(&diagrams[0], Some(Path::new("batch")));
        let listed = directories(&diagrams[0]);

        // Assert: The graph holds the one queue and no dependency.
        let ids: Vec<&str> = graph.nodes.iter().map(|node| node.id.as_str()).collect();
        assert_eq!(ids, ["batch:aws_sqs_queue.jobs"]);
        assert!(graph.edges.is_empty());

        // Assert: Both directories are listed with their counts.
        assert_eq!(
            listed,
            [(PathBuf::from("api"), 4), (PathBuf::from("batch"), 1)]
        );
    }

    // Summary: Components of the same name and service show what differs in their IDs, and a
    // name used by two services shows the service only.
    #[test]
    fn same_names_are_told_apart() {
        // Arrange: Two roots that both define a queue, and a bucket of the same name in one.
        let queue = r#"resource "aws_sqs_queue" "jobs" {}"#;
        let both = r#"resource "aws_sqs_queue" "jobs" {}
resource "aws_s3_bucket" "jobs" {}"#;
        let diagrams = analyze(&[("app/ecs/main.tf", both), ("app/eks/main.tf", queue)]);

        // Act: Build the graph.
        let graph = build(&diagrams[0], None);

        // Assert: The queues show their directory and the bucket shows its service.
        let details: Vec<&str> = graph
            .nodes
            .iter()
            .map(|node| node.detail.as_str())
            .collect();
        assert_eq!(
            details,
            ["Amazon S3", "Amazon SQS · ecs", "Amazon SQS · eks"]
        );
    }

    // Summary: The distinction drops the shared leading and trailing segments, but keeps enough of
    // them that no ID is left empty.
    #[test]
    fn distinctions_drop_the_shared_segments() {
        let cases: [(&str, &[&str], &[&str]); 4] = [
            (
                "directories",
                &[
                    "terraform/ecs/default:module.catalog_rds",
                    "terraform/eks/default:module.catalog_rds",
                ],
                &["ecs", "eks"],
            ),
            (
                "modules",
                &[
                    "infra:module.orders.aws_sqs_queue.this",
                    "infra:module.carts.aws_sqs_queue.this",
                ],
                &["orders", "carts"],
            ),
            (
                "three",
                &["a/x:q", "b/x:q", "c/y:q"],
                &["a/x", "b/x", "c/y"],
            ),
            ("one inside the other", &["a:q", "a/b:q"], &["a", "a/b"]),
        ];
        for (name, ids, expected) in cases {
            // Act: Take the distinctions.
            let found = distinctions(ids);

            // Assert: They are those of the case.
            assert_eq!(found, expected, "{name}");
        }
    }
}
