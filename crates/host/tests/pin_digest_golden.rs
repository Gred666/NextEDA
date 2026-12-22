//! The `mcp-pins.json` digest is stored on users' machines, so its recipe must never drift:
//! a change here re-prompts every user who pinned a plugin. This fixes the recipe to a literal.

use nexteda_host::plugins::{McpToolDescriptor, compute_tool_pin_sha256};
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
