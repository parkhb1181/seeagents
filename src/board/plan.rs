//! The step list an agent keeps while it works, from whichever tool it keeps it with.

use super::redact::redact;
use serde::Serialize;
use serde_json::{Map, Value};

/// A longer list or step is cut: it is shown in a small box.
const MAX_STEPS: usize = 40;
const MAX_STEP_CHARS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Step {
    /// Claude's task number, which later updates name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub text: String,
    pub status: &'static str,
}

/// One change of the list. The page folds them in order (`web/src/lib/plan.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PlanChange {
    /// The whole list.
    Set {
        steps: Vec<Step>,
    },
    Add {
        step: Step,
    },
    /// `status` is `removed` for a deleted task.
    Update {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        status: Option<&'static str>,
    },
    /// The running step is done and the next one begins.
    Advance,
    /// Steps by their place in the list, from 1.
    Mark {
        done: Vec<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        start: Option<u64>,
    },
}

fn status_of(value: Option<&Value>) -> &'static str {
    match value.and_then(Value::as_str) {
        Some("in_progress" | "inProgress" | "running") => "running",
        Some("completed" | "done" | "complete") => "done",
        Some("deleted" | "cancelled" | "canceled") => "removed",
        _ => "pending",
    }
}

pub(super) fn line(text: &str) -> String {
    // Masked before it is cut, so that no part of a secret stays.
    let text = redact(text);
    let mut out: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((at, _)) = out.char_indices().nth(MAX_STEP_CHARS) {
        out.truncate(at);
        out.push('…');
    }
    out
}

/// A list as Codex (`step`), Claude (`content`) or Antigravity (`title`) write it.
pub fn steps(list: &Value) -> Vec<Step> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let text = ["step", "content", "title", "text"]
                .iter()
                .find_map(|key| item.get(*key).and_then(Value::as_str))
                .map(line)
                .filter(|t| !t.is_empty())?;
            let status = status_of(item.get("status"));
            (status != "removed").then_some(Step {
                id: None,
                text,
                status,
            })
        })
        .take(MAX_STEPS)
        .collect()
}

fn id_of(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) if !s.is_empty() && s.len() <= 64 => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// The step list tools by the names their agents give them. Another MCP server's
/// `update_plan` is a command like any other.
fn tool(name: &str) -> Option<&'static str> {
    Some(match name.strip_prefix("functions.").unwrap_or(name) {
        "update_plan" | "mcp__ccd_turn__update_plan" => "update_plan",
        "update_steps" => "update_steps",
        "TodoWrite" => "TodoWrite",
        "TaskCreate" => "TaskCreate",
        "TaskUpdate" => "TaskUpdate",
        "TaskList" | "TaskGet" => "TaskList",
        _ => return None,
    })
}

/// Whether a call only keeps the list, so that it is no command to show.
pub fn is_plan_call(name: &str, args: &Map<String, Value>) -> bool {
    match tool(name) {
        Some("TaskCreate" | "TaskUpdate" | "TaskList") => true,
        Some(_) => change(name, args).is_some(),
        // Claude loads these tools before their first use.
        None if name == "ToolSearch" => args
            .get("query")
            .and_then(Value::as_str)
            .and_then(|q| q.strip_prefix("select:"))
            .is_some_and(|names| names.split(',').all(|n| tool(n.trim()).is_some())),
        None => false,
    }
}

/// The change a call makes. `TaskCreate` has none yet: its task gets a number only
/// with the result ([`from_result`]).
pub fn change(name: &str, args: &Map<String, Value>) -> Option<PlanChange> {
    match tool(name)? {
        "TaskUpdate" => {
            // A field left out can also be null.
            let text = args.get("subject").and_then(Value::as_str).map(line);
            let text = text.filter(|t| !t.is_empty());
            let status = args.get("status").filter(|s| s.is_string());
            let status = status.map(|s| status_of(Some(s)));
            (text.is_some() || status.is_some()).then_some(())?;
            Some(PlanChange::Update {
                id: id_of(args.get("taskId"))?,
                text,
                status,
            })
        }
        "update_plan" | "update_steps" | "TodoWrite" => {
            if let Some(list) = ["plan", "steps", "todos", "items"]
                .iter()
                .find_map(|key| args.get(*key))
            {
                let steps = steps(list);
                // An empty list clears the box; one that cannot be read does not.
                let cleared = list.as_array().is_some_and(Vec::is_empty);
                return (cleared || !steps.is_empty()).then_some(PlanChange::Set { steps });
            }
            if args.get("advance").and_then(Value::as_bool) == Some(true) {
                return Some(PlanChange::Advance);
            }
            let done: Vec<u64> = args
                .get("done")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .take(MAX_STEPS)
                .collect();
            let start = args.get("start").and_then(Value::as_u64);
            (!done.is_empty() || start.is_some()).then_some(PlanChange::Mark { done, start })
        }
        _ => None,
    }
}

/// What Claude's `toolUseResult` says a finished `TaskCreate` or `TaskUpdate` did.
/// Its shape is enough: the call can be above the part of the file that was read.
pub fn from_result(result: Option<&Value>) -> Option<PlanChange> {
    let result = result?;
    created(result).or_else(|| {
        Some(PlanChange::Update {
            id: id_of(result.get("taskId"))?,
            text: None,
            status: Some(status_of(Some(result.pointer("/statusChange/to")?))),
        })
    })
}

/// The list after a change (as `change` in `web/src/lib/plan.ts`).
pub fn apply(steps: &mut Vec<Step>, change: &PlanChange) {
    match change {
        PlanChange::Set { steps: new } => steps.clone_from(new),
        PlanChange::Add { step } => {
            steps.retain(|s| s.id != step.id);
            steps.push(step.clone());
        }
        PlanChange::Update {
            id,
            status: Some("removed"),
            ..
        } => steps.retain(|s| s.id.as_ref() != Some(id)),
        PlanChange::Update { id, text, status } => {
            for s in steps.iter_mut().filter(|s| s.id.as_ref() == Some(id)) {
                if let Some(text) = text {
                    s.text.clone_from(text);
                }
                s.status = status.unwrap_or(s.status);
            }
        }
        PlanChange::Advance => {
            let at = steps.iter().position(|s| s.status == "running");
            if let Some(at) = at {
                steps[at].status = "done";
            }
            if let Some(next) = steps
                .iter_mut()
                .skip(at.map_or(0, |at| at + 1))
                .find(|s| s.status == "pending")
            {
                next.status = "running";
            }
        }
        PlanChange::Mark { done, start } => {
            for (n, s) in (1u64..).zip(steps.iter_mut()) {
                if *start == Some(n) {
                    s.status = "running";
                } else if done.contains(&n) {
                    s.status = "done";
                }
            }
        }
    }
}

fn created(result: &Value) -> Option<PlanChange> {
    let task = result.get("task")?;
    // `TaskGet` answers with a task too, with its status.
    if task.get("status").is_some() {
        return None;
    }
    let text = line(task.get("subject")?.as_str()?);
    (!text.is_empty()).then_some(PlanChange::Add {
        step: Step {
            id: Some(id_of(task.get("id"))?),
            text,
            status: "pending",
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn of(name: &str, args: Value) -> Option<Value> {
        change(name, args.as_object().unwrap()).map(|c| serde_json::to_value(c).unwrap())
    }

    #[test]
    fn every_agents_list_reads_the_same() {
        let want = json!({"op":"set","steps":[
            {"text":"하나","status":"done"},{"text":"둘","status":"running"},{"text":"셋","status":"pending"}]});
        let codex = json!({"plan":[{"step":"하나","status":"completed"},{"step":"둘","status":"in_progress"},{"step":"셋","status":"pending"}]});
        let agy = json!({"steps":[{"title":"하나","status":"done"},{"title":"둘","status":"in_progress"},{"title":"셋","status":"pending"}]});
        let todo = json!({"todos":[{"content":"하나","status":"completed"},{"content":"둘","status":"in_progress"},{"content":"셋","status":"pending"}]});
        assert_eq!(of("functions.update_plan", codex), Some(want.clone()));
        assert_eq!(of("update_steps", agy), Some(want.clone()));
        assert_eq!(of("TodoWrite", todo), Some(want));
    }

    #[test]
    fn small_changes_and_other_tools() {
        let tool = "mcp__ccd_turn__update_plan";
        assert_eq!(
            of(tool, json!({"advance":true})),
            Some(json!({"op":"advance"}))
        );
        assert_eq!(
            of(tool, json!({"done":[1,2],"start":3})),
            Some(json!({"op":"mark","done":[1,2],"start":3}))
        );
        assert_eq!(
            of(tool, json!({"items":[]})),
            Some(json!({"op":"set","steps":[]}))
        );
        assert_eq!(of(tool, json!({"items":[{"x":1}]})), None);
        assert_eq!(
            of("TaskUpdate", json!({"taskId":"2","status":"deleted"})),
            Some(json!({"op":"update","id":"2","status":"removed"}))
        );
        let owner = json!({"taskId":"2","owner":"x","status":null,"subject":" "});
        assert_eq!(of("TaskUpdate", owner), None);
        let hidden = |name: &str, args: Value| is_plan_call(name, args.as_object().unwrap());
        assert!(!hidden(
            "mcp__jira__update_plan",
            json!({"plan":[{"step":"a"}]})
        ));
        assert!(!hidden("Task", json!({})));
        assert!(hidden(
            "ToolSearch",
            json!({"query":"select:TaskCreate,TaskUpdate"})
        ));
        assert!(!hidden(
            "ToolSearch",
            json!({"query":"select:TaskCreate,WebFetch"})
        ));
        assert_eq!(
            from_result(Some(
                &json!({"taskId":"7","statusChange":{"from":"pending","to":"in_progress"}})
            )),
            Some(PlanChange::Update {
                id: "7".into(),
                text: None,
                status: Some("running")
            })
        );
        assert_eq!(
            from_result(Some(&json!({"task":{"id":"7","subject":"a\n b"}}))),
            Some(PlanChange::Add {
                step: Step {
                    id: Some("7".into()),
                    text: "a b".into(),
                    status: "pending"
                }
            })
        );
        assert_eq!(
            from_result(Some(
                &json!({"task":{"id":"7","subject":"a","status":"pending"}})
            )),
            None
        );
    }
}
