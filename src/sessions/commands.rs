//! Desktop CLI command search index. The interactive CLI owns its version-specific
//! menus and argument handling. Runtime-advertised commands take precedence.
//! Sources: OpenAI codex TUI slash_command.rs (0.169.1),
//! code.claude.com/docs/en/commands, antigravity.google/docs/cli/reference.
use super::{ProviderKind, SlashCommand};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub enum GoalCommand {
    Get,
    Set { objective: String },
    Pause,
    Resume,
    Clear,
}

impl GoalCommand {
    pub(super) fn validate(&self) -> Result<(), String> {
        if let Self::Set { objective } = self
            && (objective.trim().is_empty() || objective.len() > 32 * 1024)
        {
            return Err("Enter a goal between 1 and 32768 bytes".into());
        }
        Ok(())
    }

    pub(super) fn for_new_session(prompt: &str) -> Result<Option<Self>, String> {
        let (word, args) = prompt
            .trim()
            .split_once(char::is_whitespace)
            .unwrap_or((prompt.trim(), ""));
        if word != "/goal" {
            return Ok(None);
        }
        let args = args.trim();
        if matches!(args, "" | "pause" | "resume" | "clear" | "edit") {
            return Err("Start the session with /goal followed by an objective".into());
        }
        let command = Self::Set {
            objective: args.into(),
        };
        command.validate()?;
        Ok(Some(command))
    }
}

pub(super) fn interactive(provider: ProviderKind) -> impl Iterator<Item = SlashCommand> {
    let names = match provider {
        ProviderKind::Codex => "model presets daybreak ide permissions keymap vim setup-default-sandbox experimental approve
memories skills import hooks review rename new archive delete resume fork worktree app init
compact config recap plan voice goal agents side btw copy export raw tui diff mention status
daemon warnings cd pwd cwd usage title statusline theme pets pet mcp apps plugins logout quit
exit feedback ps stop clean clear subagents",
        ProviderKind::Claude => "access add-dir advisor agents artifact-capabilities artifact-diagramming artifacts auto-mode-setup autocompact autofix-pr background batch branch btw bug cd chrome claude-api claude-approvals claude-in-chrome clear code-review color compact config context copy cost dataviz
debug deep-research design design-login design-sync desktop diff doctor effort exit export
fast feedback fewer-permission-prompts focus fork goal heapdump help hooks ide import init
insights install-github-app install-slack-app keybindings list-agents login logout loop mcp
memory mobile model motion output-style passes permissions plan plugin plugin-authoring
powerup pr-comments privacy-settings radio rate-limit-options recap release-notes reload-plugins reload-skills remote-control remote-env rename restart resume review rewind run run-skill-generator sandbox schedule scroll-speed security-review setup-bedrock setup-vertex ship
ship:review simplify skill-doctor skills slides stats status statusline steward stickers stop
subtask tasks team-onboarding teleport terminal-setup theme tui ultraplan ultrareview update-config upgrade usage usage-credits verify vim voice web-setup whiteboard workflow-authoring
workflows",
        ProviderKind::Antigravity => "add-dir agents agy-customizations antigravity-guide artifact boost browser btw changelog clear
codesearch compact config context copy credits diff effort exit feedback fork goal grill-me
help hooks keybindings learn logout mcp model open permissions plan plugin rename remote-control resume rewind schedule skills statusline tasks swarm teamwork title usage voice",
    };
    names.split_whitespace().map(|name| SlashCommand {
        name: name.into(),
        kind: "native",
        scope: "cli",
        description: String::new(),
        insert: format!("/{name} "),
    })
}
