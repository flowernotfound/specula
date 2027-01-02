use hcl_edit::Span;

use super::Graph;
use crate::model::Rule;
use crate::names;

const IGNORED: [&str; 31] = [
    "access_log_settings",
    "access_logs",
    "alternate_target_group_arn",
    "cloudwatch_logging_options",
    "connection",
    "connection_logs",
    "count",
    "depends_on",
    "elb_name",
    "final_snapshot_identifier",
    "for_each",
    "lifecycle",
    "load_balancers",
    "log_configuration",
    "log_destination",
    "log_publishing_options",
    "logging",
    "logging_config",
    "logging_configuration",
    "production_listener_rule",
    "provider",
    "providers",
    "provisioner",
    "source",
    "tags",
    "tags_all",
    "target_group_arn",
    "target_group_arns",
    "test_listener_rule",
    "timeouts",
    "version",
];

fn is_label(resource_type: Option<&str>, names: &[&str]) -> bool {
    let &[name] = names else {
        return false;
    };
    match name {
        "name" | "name_prefix" | "description" => true,
        "bucket" => resource_type == Some("aws_s3_bucket"),
        "function_name" => resource_type == Some("aws_lambda_function"),
        "identifier" => resource_type == Some("aws_db_instance"),
        _ => false,
    }
}

fn is_ignored(resource_type: Option<&str>, name: &str) -> bool {
    let of_type = match resource_type {
        Some("aws_lambda_function") => matches!(
            name,
            "s3_bucket" | "s3_key" | "s3_object_version" | "filename" | "source_code_hash"
        ),
        Some("aws_cloudwatch_event_rule") => name == "event_bus_name",
        None => matches!(
            name,
            "s3_existing_package"
                | "store_on_s3"
                | "event_source_mapping"
                | "allowed_triggers"
                | "allowed_security_groups"
                | "allowed_security_group_ids"
        ),
        _ => false,
    };
    of_type
        || IGNORED.contains(&name)
        || name.contains("security_group")
        || name.contains("iam_role_statements")
        || name.contains("policy_statements")
        || (name.contains("polic") && name != "redrive_policy")
        || name == "redrive_allow_policy"
}

pub(super) fn find(graph: &mut Graph) {
    find_scheduled_tasks(graph);
    for component in graph.components.clone() {
        let resource_type = graph.resource_type(component);
        let terms = graph.attributes(&graph.bodies(component), |names| {
            !names.iter().any(|name| is_ignored(resource_type, name))
                && !is_label(resource_type, names)
                && !(resource_type == Some("aws_cloudwatch_event_rule")
                    && names == ["event_pattern"])
        });
        graph.refer_from(component);
        for term in terms {
            for (target, location) in graph.resolver.references(&term) {
                if graph.absorbs(component, target) {
                    continue;
                }
                graph.connect(component, target, Rule::Reference, &location);
            }
        }
    }
    graph.resolver.evaluator.referrer.clear();
}

/// A schedule that calls `runTask` names the task definition in the JSON of its input.
fn find_scheduled_tasks(graph: &mut Graph) {
    for component in graph.components.clone() {
        if graph.resource_type(component) != Some("aws_scheduler_schedule") {
            continue;
        }
        let inputs = graph.attributes(&[graph.body(component)], |names| {
            names == ["target", "input"]
        });
        for input in inputs {
            let location = input.file.location(input.expression.span());
            let evaluator = &graph.resolver.evaluator;
            let mut found = Vec::new();
            for task in evaluator.task_definitions(&input.scope, input.expression) {
                let text = &task.text;
                let instance = input.scope.instance;
                let named = if !text.pattern.starts_with("arn:") {
                    // A revision can follow the family.
                    let family = text.pattern.split(&[':']).swap_remove(0);
                    evaluator.find(names::TASK_DEFINITION, &family, instance)
                } else if task.arn_is_followed_as_reference {
                    continue;
                } else {
                    evaluator.find_arn(&text.pattern, instance)
                };
                found.extend(
                    named
                        .nodes
                        .into_iter()
                        .filter(|node| !text.references.contains(node)),
                );
            }
            for task in found {
                graph.connect(component, task, Rule::Reference, &location);
            }
        }
    }
}
