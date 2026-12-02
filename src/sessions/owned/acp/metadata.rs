//! Optional metadata advertised by ACP session/update. Never infer context size
//! from cumulative transcript totals or start another process for discovery.
use crate::{board::tokens::ContextUse, sessions::SlashCommand};
use serde_json::Value;

#[derive(Default)]
pub(super) struct SessionMetadata {
    id: String,
    commands: Vec<SlashCommand>,
    context: Option<ContextUse>,
}

impl SessionMetadata {
    pub(super) fn update(&mut self, id: &str, update: &Value) {
        let kind = update.get("sessionUpdate").and_then(Value::as_str);
        if !matches!(kind, Some("available_commands_update" | "usage_update")) {
            return;
        }
        if self.id != id {
            *self = Self {
                id: id.to_owned(),
                ..Self::default()
            };
        }
        match kind {
            Some("available_commands_update") => {
                let Some(commands) = update.get("availableCommands").and_then(Value::as_array)
                else {
                    return;
                };
                let mut seen = std::collections::HashSet::new();
                self.commands = commands
                    .iter()
                    .filter_map(|c| {
                        let name = c.get("name")?.as_str()?;
                        if name.is_empty()
                            || name.len() > 128
                            || name
                                .chars()
                                .any(|c| c.is_whitespace() || c.is_control() || c == '/')
                            || !seen.insert(name)
                        {
                            return None;
                        }
                        Some(SlashCommand {
                            name: name.to_owned(),
                            description: crate::board::redact::summary(
                                c.get("description").and_then(Value::as_str).unwrap_or(""),
                                160,
                            ),
                            kind: "command",
                            scope: "session",
                            insert: format!("/{name} "),
                        })
                    })
                    .take(300)
                    .collect();
            }
            Some("usage_update") => {
                let used = update.get("used").and_then(Value::as_u64);
                let window = update.get("size").and_then(Value::as_u64);
                if let (Some(used), Some(window)) = (used, window)
                    && window > 0
                {
                    self.context = Some(ContextUse { used, window });
                }
            }
            _ => {}
        }
    }

    pub(super) fn context(&self, id: &str) -> Option<ContextUse> {
        (self.id == id).then_some(self.context).flatten()
    }

    pub(super) fn commands(&self, id: &str) -> Vec<SlashCommand> {
        if self.id == id {
            self.commands.clone()
        } else {
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn metadata_is_session_scoped_and_updates_replace_previous_values() {
        let mut m = SessionMetadata::default();
        m.update(
            "one",
            &json!({"sessionUpdate":"available_commands_update","availableCommands":[
                {"name":"inspect","description":"Inspect the project"},
                {"name":"inspect"}, {"name":"two words"}
            ]}),
        );
        m.update(
            "one",
            &json!({"sessionUpdate":"usage_update","used":100,"size":1000}),
        );
        assert_eq!(m.commands("one").len(), 1);
        assert_eq!(m.commands("one")[0].insert, "/inspect ");
        assert!(m.commands("two").is_empty());
        assert_eq!(
            m.context("one"),
            Some(ContextUse {
                used: 100,
                window: 1000
            })
        );
        assert_eq!(m.context("two"), None);
        m.update(
            "one",
            &json!({"sessionUpdate":"available_commands_update","availableCommands":[]}),
        );
        m.update(
            "one",
            &json!({"sessionUpdate":"usage_update","used":25,"size":1000}),
        );
        assert!(m.commands("one").is_empty());
        assert_eq!(m.context("one").unwrap().used, 25);
        m.update(
            "two",
            &json!({"sessionUpdate":"usage_update","used":0,"size":0}),
        );
        assert_eq!(m.context("two"), None);
        assert_eq!(m.context("one"), None);
    }
}
