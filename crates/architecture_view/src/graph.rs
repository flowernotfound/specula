//! What one diagram shows: the components of a directory, their labels and their dependencies.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use architecture::{ComponentId, Diagram, Evidence, Rule};

const ID_SEPARATORS: [char; 3] = ['/', ':', '.'];

pub(crate) struct Node {
    pub(crate) id: ComponentId,
    pub(crate) name: String,
    pub(crate) detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Edge {
    /// Indexes into `Graph::nodes`.
    pub(crate) from: usize,
    pub(crate) to: usize,
    pub(crate) iam_only: bool,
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

fn is_iam_only(evidence: &[Evidence]) -> bool {
    evidence
        .iter()
        .all(|evidence| evidence.rule == Rule::IamPolicy)
}

pub(crate) fn directories(diagram: &Diagram) -> Vec<(PathBuf, usize)> {
    let mut found: BTreeMap<&Path, usize> = BTreeMap::new();
    for component in &diagram.components {
        *found.entry(&component.root).or_default() += 1;
    }
    found
        .into_iter()
        .map(|(root, count)| (root.to_path_buf(), count))
        .collect()
}

pub(crate) fn build(diagram: &Diagram, directory: Option<&Path>) -> Graph {
    let components: Vec<_> = diagram
        .components
        .iter()
        .filter(|component| directory.is_none_or(|directory| component.root == directory))
        .collect();

    let mut same: BTreeMap<(&str, &str), Vec<usize>> = BTreeMap::new();
    for (index, component) in components.iter().enumerate() {
        same.entry((&component.name, component.service))
            .or_default()
            .push(index);
    }
    let mut details: Vec<String> = components
        .iter()
        .map(|component| component.service.to_string())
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
    let edges = diagram
        .dependencies
        .iter()
        .filter_map(|dependency| {
            let from = *indexes.get(&dependency.from)?;
            let to = *indexes.get(&dependency.to)?;
            (from != to).then(|| Edge {
                from,
                to,
                iam_only: is_iam_only(&dependency.evidence),
            })
        })
        .collect();
    let nodes = components
        .iter()
        .zip(details)
        .map(|(component, detail)| Node {
            id: component.id.clone(),
            name: component.name.clone(),
            detail,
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

    use super::*;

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

    // Summary: Only a dependency whose evidence is all IAM policies is marked as IAM only.
    #[test]
    fn only_dependencies_without_other_evidence_are_iam_only() {
        // Arrange: A function with a policy only, a policy and a reference, and a reference only.
        let diagrams = analyze(&[("main.tf", FUNCTION_AND_TABLE)]);

        // Act: Build the graph.
        let graph = build(&diagrams[0], None);

        // Assert: Only the dependency on the table is IAM only.
        let mut found: Vec<(&str, bool)> = graph
            .edges
            .iter()
            .map(|edge| (graph.nodes[edge.to].name.as_str(), edge.iam_only))
            .collect();
        found.sort();
        assert_eq!(found, [("files", false), ("jobs", false), ("orders", true)]);
    }

    // Summary: A directory keeps only its components and the dependencies between them.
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
