use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use tiktoken_rs::cl100k_base_singleton;

pub const LONG_DESCRIPTION_CHARS: usize = 400;
pub const DEEP_SCHEMA_DEPTH: usize = 6;

/// Default heuristic: ~4 characters per token (OpenAI's rough English rule of thumb),
/// applied to the compact JSON serialization of each definition.
pub fn estimate_tokens(text: &str, exact: bool) -> usize {
    if exact {
        cl100k_base_singleton().lock().encode_ordinary(text).len()
    } else {
        chars_to_tokens(text.chars().count())
    }
}

pub fn chars_to_tokens(char_count: usize) -> usize {
    char_count.div_ceil(4)
}

pub fn serialized_tokens<'a, I>(items: I, exact: bool) -> usize
where
    I: IntoIterator<Item = &'a Value>,
{
    items
        .into_iter()
        .map(|item| {
            let s = serde_json::to_string(item).unwrap_or_default();
            estimate_tokens(&s, exact)
        })
        .sum()
}

/// Schema depth: root object = 1, each nested `properties` child or `items` adds 1.
pub fn max_schema_depth(schema: &Value) -> usize {
    if !schema.is_object() {
        return 0;
    }
    let mut max_child = 0;
    if let Some(props) = schema.get("properties").and_then(Value::as_object) {
        for child in props.values() {
            max_child = max_child.max(max_schema_depth(child));
        }
    }
    if let Some(items) = schema.get("items") {
        max_child = max_child.max(max_schema_depth(items));
    }
    for key in ["allOf", "anyOf", "oneOf"] {
        if let Some(variants) = schema.get(key).and_then(Value::as_array) {
            for v in variants {
                max_child = max_child.max(max_schema_depth(v));
            }
        }
    }
    1 + max_child
}

fn collect_param_descriptions(schema: &Value, out: &mut BTreeMap<String, usize>) {
    let mut seen_in_tool = BTreeSet::new();
    fn walk(v: &Value, seen: &mut BTreeSet<String>) {
        if let Some(props) = v.get("properties").and_then(Value::as_object) {
            for child in props.values() {
                if let Some(desc) = child.get("description").and_then(Value::as_str) {
                    if desc.len() > 30 {
                        seen.insert(desc.to_string());
                    }
                }
                walk(child, seen);
            }
        }
        if let Some(items) = v.get("items") {
            walk(items, seen);
        }
    }
    walk(schema, &mut seen_in_tool);
    for desc in seen_in_tool {
        *out.entry(desc).or_insert(0) += 1;
    }
}

pub fn analyze_warnings(tools: &[Value]) -> Vec<String> {
    let mut warnings = Vec::new();
    let long_count = tools
        .iter()
        .filter(|t| {
            t.get("description")
                .and_then(Value::as_str)
                .is_some_and(|d| d.chars().count() > LONG_DESCRIPTION_CHARS)
        })
        .count();
    if long_count > 0 {
        warnings.push(format!(
            "{long_count} long tool description(s) >{LONG_DESCRIPTION_CHARS} chars"
        ));
    }

    let deep_count = tools
        .iter()
        .filter(|t| {
            t.get("inputSchema")
                .is_some_and(|s| max_schema_depth(s) >= DEEP_SCHEMA_DEPTH)
        })
        .count();
    if deep_count > 0 {
        warnings.push(format!(
            "{deep_count} deeply nested schema(s) (depth >={DEEP_SCHEMA_DEPTH})"
        ));
    }

    let mut desc_counts = BTreeMap::new();
    for tool in tools {
        if let Some(schema) = tool.get("inputSchema") {
            collect_param_descriptions(schema, &mut desc_counts);
        }
    }
    let redundant: usize = desc_counts.values().filter(|&&n| n >= 3).sum();
    if redundant > 0 {
        warnings.push(format!(
            "{redundant} parameter description(s) repeated across 3+ tools"
        ));
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn heuristic_counts_four_chars_per_token_rounding_up() {
        assert_eq!(estimate_tokens("", false), 0);
        assert_eq!(estimate_tokens("abcd", false), 1);
        assert_eq!(estimate_tokens("abcde", false), 2);
        assert_eq!(estimate_tokens("abcdefghij", false), 3);
    }

    #[test]
    fn counts_non_ascii_by_characters_not_bytes() {
        // 4 unicode chars = 16 bytes in UTF-8, should still be 1 token in char heuristic
        assert_eq!(chars_to_tokens("éàüñ".chars().count()), 1);
    }

    #[test]
    fn schema_depth_and_warnings_detect_expensive_patterns() {
        let mut schema = json!({"type": "string", "description": "leaf"});
        for _ in 0..7 {
            schema = json!({"type": "object", "properties": {"nested": schema}});
        }
        let tools = vec![
            json!({
                "name": "huge",
                "description": "x".repeat(600),
                "inputSchema": schema
            }),
            json!({"name": "a", "inputSchema": {"properties": {"q": {"description": "A very specific repeated query parameter description"}}}}),
            json!({"name": "b", "inputSchema": {"properties": {"q": {"description": "A very specific repeated query parameter description"}}}}),
            json!({"name": "c", "inputSchema": {"properties": {"q": {"description": "A very specific repeated query parameter description"}}}}),
        ];
        assert!(max_schema_depth(&tools[0]["inputSchema"]) >= DEEP_SCHEMA_DEPTH);
        let w = analyze_warnings(&tools);
        assert!(
            w.iter().any(|x| x.contains("long tool description")),
            "{w:?}"
        );
        assert!(
            w.iter().any(|x| x.contains("deeply nested schema")),
            "{w:?}"
        );
        assert!(
            w.iter().any(|x| x.contains("repeated across 3+ tools")),
            "{w:?}"
        );
    }

    #[test]
    fn clean_tool_produces_no_warnings() {
        let tools =
            vec![json!({"name": "ping", "description": "Ping", "inputSchema": {"type": "object"}})];
        assert!(analyze_warnings(&tools).is_empty());
    }
}
