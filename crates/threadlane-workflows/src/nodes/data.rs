//! Data-flow nodes: pattern matching, parsing, templating, branching.

use crate::error::{WorkflowError, WorkflowResult};
use crate::node::{required_param, NodeContext, NodeDescription, NodeOutcome, NodePayload, WorkflowNode};
use regex::Regex;
use serde_json::{json, Value};

// ── regex_match ─────────────────────────────────────────────────────────

pub struct RegexMatchNode;

#[async_trait::async_trait]
impl WorkflowNode for RegexMatchNode {
    fn kind(&self) -> &'static str {
        "regex_match"
    }

    fn describe(&self) -> NodeDescription {
        NodeDescription {
            kind: "regex_match",
            label: "Regex Match",
            summary: "Match a regex against the input text; emits capture groups.",
            inputs: &["input"],
            outputs: &["output", "match"],
            params: &[("pattern", "regex source")],
        }
    }

    async fn execute(&self, context: &mut NodeContext<'_>) -> WorkflowResult<NodeOutcome> {
        let pattern = required_param(context, "pattern")?;
        let input = context
            .inputs
            .get("input")
            .map(|value| match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default();
        let regex = Regex::new(&pattern).map_err(|error| WorkflowError::NodeFailed {
            workflow: context.workflow_id.to_string(),
            node: context.node.id.clone(),
            message: format!("invalid regex: {error}"),
        })?;
        let captures = regex.captures(&input);
        let matched = captures
            .as_ref()
            .and_then(|c| c.get(0))
            .map(|m| m.as_str().to_string())
            .unwrap_or_default();
        let groups: Vec<String> = captures
            .as_ref()
            .map(|c| {
                c.iter()
                    .skip(1)
                    .map(|g| g.map(|m| m.as_str().to_string()).unwrap_or_default())
                    .collect()
            })
            .unwrap_or_default();
        Ok(NodeOutcome::Emit(vec![
            NodePayload::output(json!({
                "matched": !matched.is_empty(),
                "match": matched,
                "groups": groups,
            })),
            NodePayload::on("match", Value::String(matched)),
        ]))
    }
}

// ── json_parse ──────────────────────────────────────────────────────────

pub struct JsonParseNode;

#[async_trait::async_trait]
impl WorkflowNode for JsonParseNode {
    fn kind(&self) -> &'static str {
        "json_parse"
    }

    fn describe(&self) -> NodeDescription {
        NodeDescription {
            kind: "json_parse",
            label: "JSON Parse",
            summary: "Parse a JSON string; emits structured JSON.",
            inputs: &["input"],
            outputs: &["output"],
            params: &[],
        }
    }

    async fn execute(&self, context: &mut NodeContext<'_>) -> WorkflowResult<NodeOutcome> {
        let input = context
            .inputs
            .get("input")
            .cloned()
            .unwrap_or(Value::Null);
        let text = match input {
            Value::String(text) => text,
            other => other.to_string(),
        };
        let parsed: Value = serde_json::from_str(&text).map_err(|error| WorkflowError::NodeFailed {
            workflow: context.workflow_id.to_string(),
            node: context.node.id.clone(),
            message: format!("invalid JSON: {error}"),
        })?;
        Ok(NodeOutcome::output(parsed))
    }
}

// ── template ────────────────────────────────────────────────────────────

pub struct TemplateNode;

/// Substitutes `{{key}}` placeholders from node inputs, run state, and
/// global state (lookup order: inputs, run, global).
#[async_trait::async_trait]
impl WorkflowNode for TemplateNode {
    fn kind(&self) -> &'static str {
        "template"
    }

    fn describe(&self) -> NodeDescription {
        NodeDescription {
            kind: "template",
            label: "Template",
            summary: "Render text with {{placeholders}} from inputs and state.",
            inputs: &["input"],
            outputs: &["output"],
            params: &[("template", "text with {{placeholders}}")],
        }
    }

    async fn execute(&self, context: &mut NodeContext<'_>) -> WorkflowResult<NodeOutcome> {
        let template = required_param(context, "template")?;
        let mut out = String::with_capacity(template.len());
        let mut rest: &str = &template;
        while let Some(start) = rest.find("{{") {
            let (before, after) = rest.split_at(start);
            out.push_str(before);
            let Some(end) = after.find("}}") else {
                out.push_str(after);
                rest = "";
                break;
            };
            let key = after[2..end].trim();
            let resolved = context
                .inputs
                .get(key)
                .cloned()
                .or_else(|| context.run_state.get(key))
                .or_else(|| context.services.state.get(key));
            match resolved {
                Some(Value::String(text)) => out.push_str(&text),
                Some(other) => out.push_str(&other.to_string()),
                None => out.push_str("{{"),
            }
            rest = &after[(end + 2).min(after.len())..];
        }
        out.push_str(rest);
        Ok(NodeOutcome::output(Value::String(out)))
    }
}

// ── if_else ─────────────────────────────────────────────────────────────

pub struct IfElseNode;

/// Boolean expression over the node input using a small, safe syntax:
/// `len(output) > 0`, `contains(text, 'x')`, `input == 'y'`, numeric
/// comparisons. Anything unparseable evaluates to `false` on the `else`
/// port — never a hard failure.
#[async_trait::async_trait]
impl WorkflowNode for IfElseNode {
    fn kind(&self) -> &'static str {
        "if_else"
    }

    fn describe(&self) -> NodeDescription {
        NodeDescription {
            kind: "if_else",
            label: "If / Else",
            summary: "Branch on a condition; emits on 'true' or 'false' port.",
            inputs: &["input"],
            outputs: &["true", "false"],
            params: &[("expression", "condition expression")],
        }
    }

    async fn execute(&self, context: &mut NodeContext<'_>) -> WorkflowResult<NodeOutcome> {
        let expression = required_param(context, "expression")?;
        let input = context.inputs.get("input").cloned().unwrap_or(Value::Null);
        let text = match &input {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        let branch = if evaluate_condition(&expression, &input, &text) {
            "true"
        } else {
            "false"
        };
        Ok(NodeOutcome::Emit(vec![NodePayload::on(
            branch,
            input.clone(),
        )]))
    }
}

fn evaluate_condition(expression: &str, input: &Value, text: &str) -> bool {
    let expression = expression.trim();
    if let Some(inner) = expression
        .strip_prefix("len(")
        .and_then(|rest| rest.strip_suffix(") > 0"))
    {
        let subject = inner.trim();
        return match subject {
            "input" | "output" => !text.trim().is_empty(),
            _ => context_len_lookup(subject, input, text) > 0,
        };
    }
    if let Some(rest) = expression.strip_prefix("contains(") {
        if let Some(args) = rest.strip_suffix(')') {
            let parts: Vec<&str> = args.splitn(2, ',').collect();
            if parts.len() == 2 {
                let haystack = parts[0].trim();
                let needle = parts[1].trim().trim_matches('\'').trim_matches('"');
                let hay = match haystack {
                    "input" | "output" => text.to_string(),
                    _ => lookup_text(haystack, input, text),
                };
                return hay.contains(needle);
            }
        }
    }
    if let Some((lhs, rhs)) = expression.split_once("==") {
        let normalize = |side: &str| {
            let side = side.trim().trim_matches('\'').trim_matches('"');
            match side {
                "input" | "output" => text.to_string(),
                other => lookup_text(other, input, text),
            }
        };
        return normalize(lhs) == normalize(rhs);
    }
    if let Some((lhs, rhs)) = expression.split_once(">=") {
        return numeric_compare(lhs, rhs, input, text, |a, b| a >= b);
    }
    if let Some((lhs, rhs)) = expression.split_once("<=") {
        return numeric_compare(lhs, rhs, input, text, |a, b| a <= b);
    }
    if let Some((lhs, rhs)) = expression.split_once('>') {
        return numeric_compare(lhs, rhs, input, text, |a, b| a > b);
    }
    if let Some((lhs, rhs)) = expression.split_once('<') {
        return numeric_compare(lhs, rhs, input, text, |a, b| a < b);
    }
    false
}

fn numeric_compare(
    lhs: &str,
    rhs: &str,
    input: &Value,
    text: &str,
    compare: impl Fn(f64, f64) -> bool,
) -> bool {
    let parse = |side: &str| -> Option<f64> {
        let side = side.trim().trim_matches('\'').trim_matches('"');
        match side {
            "input" | "output" => text.trim().parse::<f64>().ok(),
            other => lookup_text(other, input, text).trim().parse::<f64>().ok(),
        }
    };
    match (parse(lhs), parse(rhs)) {
        (Some(a), Some(b)) => compare(a, b),
        _ => false,
    }
}

fn lookup_text(key: &str, input: &Value, text: &str) -> String {
    match input.get(key) {
        Some(Value::String(value)) => value.clone(),
        Some(other) => other.to_string(),
        None => {
            if key == "input" || key == "output" {
                text.to_string()
            } else {
                String::new()
            }
        }
    }
}

fn context_len_lookup(_subject: &str, _input: &Value, _text: &str) -> usize {
    0
}

// ── noop ────────────────────────────────────────────────────────────────

pub struct NoopNode;

#[async_trait::async_trait]
impl WorkflowNode for NoopNode {
    fn kind(&self) -> &'static str {
        "noop"
    }

    fn describe(&self) -> NodeDescription {
        NodeDescription {
            kind: "noop",
            label: "No-op",
            summary: "Passes the input through unchanged.",
            inputs: &["input"],
            outputs: &["output"],
            params: &[],
        }
    }

    async fn execute(&self, context: &mut NodeContext<'_>) -> WorkflowResult<NodeOutcome> {
        Ok(NodeOutcome::output(
            context.inputs.get("input").cloned().unwrap_or(Value::Null),
        ))
    }
}

// ── manual_input ────────────────────────────────────────────────────────

pub struct ManualInputNode;

/// Source node for manual triggers: emits the run's input payload.
#[async_trait::async_trait]
impl WorkflowNode for ManualInputNode {
    fn kind(&self) -> &'static str {
        "manual_input"
    }

    fn describe(&self) -> NodeDescription {
        NodeDescription {
            kind: "manual_input",
            label: "Manual Input",
            summary: "Emits the payload the workflow was started with.",
            inputs: &[],
            outputs: &["output"],
            params: &[],
        }
    }

    async fn execute(&self, context: &mut NodeContext<'_>) -> WorkflowResult<NodeOutcome> {
        Ok(NodeOutcome::output(
            context
                .inputs
                .get("input")
                .cloned()
                .unwrap_or(Value::Null),
        ))
    }
}

// ── join ────────────────────────────────────────────────────────────────

pub struct JoinNode;

/// Emits only after all expected inputs arrived (engine guarantees this by
/// releasing a node only when its full indegree has data).
#[async_trait::async_trait]
impl WorkflowNode for JoinNode {
    fn kind(&self) -> &'static str {
        "join"
    }

    fn describe(&self) -> NodeDescription {
        NodeDescription {
            kind: "join",
            label: "Join",
            summary: "Waits for all incoming branches; emits a map of inputs.",
            inputs: &["input", "*"],
            outputs: &["output"],
            params: &[],
        }
    }

    async fn execute(&self, context: &mut NodeContext<'_>) -> WorkflowResult<NodeOutcome> {
        let map: serde_json::Map<String, Value> = context
            .inputs
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        Ok(NodeOutcome::output(Value::Object(map)))
    }
}
