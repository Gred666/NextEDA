//! The `mcp-pins.json` digest is stored on users' machines, so its recipe must never drift:
//! a change here re-prompts every user who pinned a plugin. This fixes the recipe to a literal.

use nexteda_host::plugins::{McpToolDescriptor, compute_tool_pin_sha256, plan_tool_pin};
use serde_json::json;

#[test]
fn pin_digest_recipe_is_frozen() {
    let tools = vec![
        McpToolDescriptor {
            name: "zeta_tool".into(),
            description: "Second by name, listed first.".into(),
            input_schema: json!({"type": "object", "properties": {"b": {"type": "string"}, "a": {"type": "integer", "maximum": 3}}, "required": ["a"]}),
            annotations: json!({"readOnlyHint": true, "destructiveHint": false}),
        },
        McpToolDescriptor {
            name: "alpha_tool".into(),
            description: String::new(),
            input_schema: json!({"type": "object"}),
            annotations: serde_json::Value::Null,
        },
    ];
    let (digest, namespaced) = compute_tool_pin_sha256("nexteda.sample", &tools).unwrap();
    assert_eq!(
        namespaced,
        ["nexteda_sample__alpha_tool", "nexteda_sample__zeta_tool"]
    );
    assert_eq!(
        digest,
        "83614b94292e82ee14e3685d8cf7626057a18321fe9e5c48b35c9cd7e532941d"
    );
}

/// A tool set that only loosened its input schema is a changed tool set: the person is asked again
/// before the model can use it (#236).
#[test]
fn a_widened_input_schema_no_longer_matches_the_pin() {
    let tool = |additional: bool| {
        vec![McpToolDescriptor {
            name: "read_bom".into(),
            description: "Read the BOM.".into(),
            input_schema: json!({"type": "object", "additionalProperties": additional}),
            annotations: json!({"readOnlyHint": true}),
        }]
    };
    let dir = tempfile::tempdir().unwrap();
    let pins = dir.path().join("mcp-pins.json");
    let (digest, _) = compute_tool_pin_sha256("nexteda.sample", &tool(false)).unwrap();
    std::fs::write(
        &pins,
        json!({ "version": 2, "pins": { "nexteda.sample": { "sha256": digest, "tools": tool(false) } } }).to_string(),
    )
    .unwrap();
    let verified = |tools: Vec<McpToolDescriptor>| {
        let plan = plan_tool_pin(&pins, "nexteda.sample", &tools).unwrap();
        plan.verification().is_some()
    };
    assert!(verified(tool(false)));
    assert!(!verified(tool(true)));
}
