//! Display tool wrappers without evaluating any code from a transcript.
//! Ported from agent-board `tool_summary.py`.

use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// Kind code of a tool run whose arguments cannot be shown (opaque wrapper code).
/// The UI supplies the label; no text is built here.
pub const TOOL_RUN: &str = "tool";

/// A quoted JS/Python string literal: "..." | '...' | `...`
const STRING: &str = r#"("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`)"#;

static CALL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\btools\.(exec_command|apply_patch|web__run|(?:mcp__\w+_)?web_run)\s*\(").unwrap()
});
static ANY_STRING: LazyLock<Regex> = LazyLock::new(|| Regex::new(STRING).unwrap());
static ANY_TOOL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\btools\b(\.\w+)?").unwrap());
static WEB_ACTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"["']?(search_query|literature_search_query|open|click|find)["']?\s*:\s*\["#)
        .unwrap()
});
static WEB_QUERY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r#"["']?q["']?\s*:\s*{STRING}"#)).unwrap());
static WEB_URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r#"["']?(?:ref_id|url)["']?\s*:\s*{STRING}"#)).unwrap());
static CMD_ARG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r#"(?s)["']?cmd["']?\s*:\s*{STRING}"#)).unwrap());
static PATCH_POSITIONAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?s)^\s*{STRING}")).unwrap());
static PATCH_ARG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r#"(?s)["']?(?:input|patch)["']?\s*:\s*{STRING}"#)).unwrap()
});
static PATCH_FILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\*\*\* (?:Update|Add|Delete) File: (.+)").unwrap());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallKind {
    Command,
    Diff,
    WebSearch,
    WebFetch,
}

/// Decode a quoted string literal by interpreting escape sequences only.
/// Nothing is ever evaluated; anything that is not a plain literal yields "".
pub fn literal(value: &str) -> String {
    let mut chars = value.chars();
    let (Some(quote), Some(last)) = (chars.next(), value.chars().next_back()) else {
        return String::new();
    };
    if value.chars().count() < 2 || quote != last {
        return String::new();
    }
    let inner = &value[quote.len_utf8()..value.len() - last.len_utf8()];
    if quote == '`' {
        return inner.replace("\\n", "\n").replace("\\`", "`");
    }
    if quote != '"' && quote != '\'' {
        return String::new();
    }
    // A raw line break inside a single/double quoted literal is a syntax error.
    if inner.contains('\n') {
        return String::new();
    }
    let mut out = String::with_capacity(inner.len());
    let mut it = inner.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some(esc) = it.next() else {
            return String::new();
        };
        match esc {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            '0' => out.push('\0'),
            'a' => out.push('\u{07}'),
            'b' => out.push('\u{08}'),
            'f' => out.push('\u{0c}'),
            'v' => out.push('\u{0b}'),
            '\\' | '\'' | '"' | '`' => out.push(esc),
            'x' | 'u' | 'U' => {
                let width = match esc {
                    'x' => 2,
                    'u' => 4,
                    _ => 8,
                };
                let hex: String = (0..width).filter_map(|_| it.next()).collect();
                match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    Some(decoded) if hex.len() == width => out.push(decoded),
                    _ => return String::new(),
                }
            }
            other => {
                out.push('\\');
                out.push(other);
            }
        }
    }
    out
}

/// Extract recognizable nested calls from a `functions.exec` code string, in source order.
pub fn wrapped_calls(code: &str) -> Vec<(CallKind, String)> {
    let mut calls = Vec::new();
    for found in CALL.captures_iter(code) {
        let whole = found.get(0).expect("match");
        let tail = &code[whole.end()..];
        let tail = delimited_body(tail, '(', ')');
        if &found[1] == "exec_command" {
            if let Some(command) = CMD_ARG.captures(tail) {
                calls.push((CallKind::Command, literal(&command[1])));
            }
        } else if &found[1] == "apply_patch" {
            let patch = PATCH_POSITIONAL
                .captures(tail)
                .or_else(|| PATCH_ARG.captures(tail));
            if let Some(patch) = patch {
                calls.push((CallKind::Diff, literal(&patch[1])));
            }
        } else {
            // Code-mode web calls can batch searches and page reads in one
            // invocation. Only extract literal arguments, never evaluate code.
            for action in WEB_ACTION.captures_iter(tail) {
                let body = delimited_body(&tail[action.get(0).unwrap().end()..], '[', ']');
                let (kind, arg) = if action[1].ends_with("search_query") {
                    (CallKind::WebSearch, &*WEB_QUERY)
                } else {
                    (CallKind::WebFetch, &*WEB_URL)
                };
                let start = calls.len();
                calls.extend(arg.captures_iter(body).map(|m| (kind, literal(&m[1]))));
                if calls.len() == start && !body.trim().is_empty() {
                    calls.push((kind, String::new()));
                }
            }
        }
    }
    calls
}

/// Code-mode code that calls nothing but `update_plan`. Any other use of `tools` counts
/// as another call.
pub fn only_plan_calls(raw: &str) -> bool {
    // The steps themselves can be about "tools".
    let code = ANY_STRING.replace_all(raw, "''");
    let mut names = ANY_TOOL.captures_iter(&code).peekable();
    // A template can call a tool of its own.
    !raw.contains("${")
        && names.peek().is_some()
        && names.all(|c| c.get(1).is_some_and(|m| m.as_str() == ".update_plan"))
}

/// Stop at a matching closing delimiter, ignoring quoted literals.
fn delimited_body(tail: &str, open: char, close: char) -> &str {
    let mut depth = 1usize;
    let mut quote = None;
    let mut escaped = false;
    for (i, c) in tail.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
        } else if matches!(c, '"' | '\'' | '`') {
            quote = Some(c);
        } else if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return &tail[..i];
            }
        }
    }
    tail
}

/// The same batch tool can arrive as structured function arguments.
pub fn web_run_calls(args: &Value) -> Vec<(CallKind, String)> {
    let mut calls = Vec::new();
    for (key, kind, field) in [
        ("search_query", CallKind::WebSearch, "q"),
        ("literature_search_query", CallKind::WebSearch, "q"),
        ("open", CallKind::WebFetch, "ref_id"),
        ("click", CallKind::WebFetch, "ref_id"),
        ("find", CallKind::WebFetch, "ref_id"),
    ] {
        for item in args
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let text = item
                .get(field)
                .or_else(|| item.get("url"))
                .and_then(Value::as_str)
                .unwrap_or("");
            calls.push((kind, text.to_owned()));
        }
    }
    calls
}

/// Files touched by an `apply_patch` body.
pub fn patch_files(patch: &str) -> Vec<String> {
    PATCH_FILE
        .captures_iter(patch)
        .map(|c| c[1].trim_end_matches('\r').to_owned())
        .collect()
}

fn result_value(value: &Value, depth: usize) -> String {
    if depth > 8 {
        return String::new();
    }
    match value {
        Value::String(s) => result_str(s, depth),
        Value::Array(items) => items
            .iter()
            .map(|v| result_value(v, depth + 1))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(map) => ["text", "content", "output"]
            .iter()
            .find_map(|key| map.get(*key))
            .map(|inner| result_value(inner, depth + 1))
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn result_str(value: &str, depth: usize) -> String {
    if depth > 8 {
        return String::new();
    }
    let stripped = value.trim();
    if stripped.starts_with('[') || stripped.starts_with('{') {
        return match serde_json::from_str::<Value>(stripped) {
            Ok(parsed) => result_value(&parsed, depth + 1),
            Err(_) => String::new(), // Never display partial protocol JSON.
        };
    }
    value.to_owned()
}

/// Human-readable text of a tool result that may be wrapped in protocol JSON.
pub fn result_text(value: &str) -> String {
    result_str(value, 0)
}

/// Same as [`result_text`] for an already parsed JSON value.
pub fn result_text_value(value: &Value) -> String {
    result_value(value, 0)
}

/// Normalize a single activity line, including the non-running card fallback.
pub fn activity_text(value: &str) -> String {
    let calls = wrapped_calls(value);
    if !calls.is_empty() {
        let mut descriptions = Vec::new();
        for (kind, text) in calls {
            match kind {
                CallKind::Command => {
                    if let Some(first) = text.trim().lines().next().filter(|l| !l.is_empty()) {
                        descriptions.push(format!("$ {first}"));
                    }
                }
                CallKind::Diff => {
                    descriptions.extend(patch_files(&text));
                }
                CallKind::WebSearch | CallKind::WebFetch => {
                    if let Some(first) = text.lines().next().filter(|l| !l.is_empty()) {
                        descriptions.push(first.to_owned());
                    }
                }
            }
        }
        return if descriptions.is_empty() {
            TOOL_RUN.to_owned()
        } else {
            descriptions.join(" · ")
        };
    }
    if CALL.is_match(value) {
        return TOOL_RUN.to_owned(); // Incomplete/nonliteral code must not become card text.
    }
    result_text(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Ported from agent-board tests/test_tool_summary.py
    #[test]
    fn wrapped_commands_and_patches_are_extracted_in_order() {
        let code = r#"text(await tools.exec_command({cmd:"pytest -q"})); text(await tools.apply_patch("*** Begin Patch\n*** Update File: main.py\n@@\n-old\n+new\n*** End Patch"));"#;
        let calls = wrapped_calls(code);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0], (CallKind::Command, "pytest -q".to_owned()));
        assert_eq!(calls[1].0, CallKind::Diff);
        assert_eq!(
            calls[1].1,
            "*** Begin Patch\n*** Update File: main.py\n@@\n-old\n+new\n*** End Patch"
        );
        assert_eq!(patch_files(&calls[1].1), vec!["main.py"]);
        assert_eq!(activity_text(code), "$ pytest -q · main.py");
    }

    #[test]
    fn js_strings_are_decoded_not_evaluated() {
        let code = "text(await tools.exec_command({'cmd': 'echo \\'hello\\''})); await tools.exec_command({cmd: `pwd`})";
        let calls = wrapped_calls(code);
        assert_eq!(
            calls,
            vec![
                (CallKind::Command, "echo 'hello'".to_owned()),
                (CallKind::Command, "pwd".to_owned())
            ]
        );
        // Template interpolation / concatenation is never computed.
        let dynamic = "await tools.exec_command({cmd: 'rm ' + target})";
        assert_eq!(
            wrapped_calls(dynamic),
            vec![(CallKind::Command, "rm ".to_owned())]
        );
        assert_eq!(
            activity_text("await tools.exec_command({cmd: buildCommand()})"),
            TOOL_RUN
        );
        assert_eq!(
            activity_text("await tools.apply_patch(patchVariable)"),
            TOOL_RUN
        );
    }

    #[test]
    fn literal_handles_escapes_and_rejects_non_literals() {
        assert_eq!(literal(r#""a\tb\u00e9\x41""#), "a\tbéA");
        assert_eq!(literal(r#""keep \q unknown""#), "keep \\q unknown");
        assert_eq!(literal("`line\\nnext`"), "line\nnext");
        assert_eq!(literal("\"raw\nbreak\""), "");
        assert_eq!(literal("noquotes"), "");
        assert_eq!(literal("\"bad \\u12\""), "");
    }

    #[test]
    fn nested_results_are_unwrapped() {
        let nested =
            json!({"content": [{"type": "input_text", "text": "{\"output\":\"3 passed\"}"}]});
        assert_eq!(result_text_value(&nested), "3 passed");
        assert_eq!(result_text("{\"incomplete\":"), "");
        assert_eq!(result_text_value(&json!({"opaque": "private"})), "");
        assert_eq!(
            result_text(
                "[{\"type\":\"input_text\",\"text\":\"Script completed\\nOutput: 3 passed\"}]"
            ),
            "Script completed\nOutput: 3 passed"
        );
        assert_eq!(result_text("plain output"), "plain output");
    }

    #[test]
    fn variable_argument_does_not_steal_later_call_literal() {
        let calls = wrapped_calls(
            r#"tools.exec_command({cmd: variable}); tools.exec_command({cmd: "echo hi"})"#,
        );
        assert_eq!(calls, vec![(CallKind::Command, "echo hi".to_owned())]);
    }
}
