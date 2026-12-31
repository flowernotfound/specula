use super::Graph;
use crate::model::Rule;

/// Attributes and blocks whose references do not express a dependency, or that another rule reads.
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

/// Arguments that give the resource its own name or a note, when they are not inside a block.
fn is_label(resource_type: Option<&str>, name: &str) -> bool {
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
    for component in graph.components.clone() {
        let resource_type = graph.resource_type(component);
        let is_pipe = resource_type == Some("aws_pipes_pipe");
        let terms = graph.attributes(&graph.bodies(component), |names| {
            !names.iter().any(|name| is_ignored(resource_type, name))
                && !matches!(names, [name] if is_label(resource_type, name))
                && !(is_pipe && names.first() == Some(&"source"))
        });
        for term in terms {
            for (target, location) in graph.resolver.references(&term) {
                if graph.absorbs(component, target) {
                    continue;
                }
                graph.connect(component, target, Rule::Reference, &location);
            }
        }
    }
}
