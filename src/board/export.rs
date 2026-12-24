//! Render the same session as /events. Pages arrive newest first, so spool only
//! rendered Markdown to an anonymous file and stream its pages in reverse order.
use super::{
    ChatEvent, EVENT_LIMIT, LogKind, Roots, antigravity, cached_session_path, format_title,
    parse_session, provider_title, redact, renamed_title, transcript, transcript_title,
};
use axum::body::Body;
use serde_json::Value;
use std::{
    fmt::Write as _,
    fs::File,
    io::{self, SeekFrom, Write},
    path::Path,
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

pub(crate) struct Export {
    pub filename: String,
    pub body: Body,
}

fn filename(provider: &str, id: &str) -> String {
    // No prompt text in download history. The prefix also avoids device names.
    let safe = |s: &str| {
        redact(s)
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .take(128)
            .collect::<String>()
    };
    format!("seeagents-{}-{}.md", safe(provider), safe(id))
}

fn header(roots: &Roots, provider: &str, id: &str, path: &Path, agent: &str) -> String {
    let (parsed, native) = if provider == antigravity::PROVIDER {
        (
            antigravity::export_metadata(roots, path, id),
            antigravity::native_title(path, id),
        )
    } else {
        let kind = if provider == "claude" {
            LogKind::Claude
        } else {
            LogKind::Codex
        };
        (
            parse_session(kind, path),
            provider_title(roots, kind, path, id),
        )
    };
    let parsed = parsed.unwrap_or_default();
    let title = renamed_title(roots, provider, id)
        .or(native)
        .unwrap_or_else(|| transcript_title(&parsed));
    let field = |value: &str| {
        if value.is_empty() {
            "—".to_string()
        } else {
            redact(value).replace('\n', " ")
        }
    };
    format!(
        "# {}\n\n- Provider: {agent}\n- Model: {}\n- Folder: {}\n- Started: {}\n\n",
        format_title(if title.is_empty() { agent } else { &title }),
        field(&parsed.model),
        field(&parsed.cwd),
        field(&parsed.timestamp)
    )
}

/// Native content blocks carry binary data or URLs. Keep only a display name.
pub(super) fn attachments(blocks: &Value) -> Option<String> {
    let mut labels = Vec::new();
    for block in blocks.as_array()? {
        let kind = match block["type"].as_str() {
            Some("image" | "input_image" | "output_image") => "Image",
            Some("file" | "input_file" | "document") => "Attachment",
            _ => continue,
        };
        let name = ["filename", "name", "title"]
            .iter()
            .find_map(|key| block[*key].as_str())
            .map(format_title)
            .unwrap_or_default();
        let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
        labels.push(if name.is_empty() {
            format!("[{kind}]")
        } else {
            format!("[{kind}: {name}]")
        });
    }
    (!labels.is_empty()).then(|| labels.join("\n"))
}

fn render(out: &mut String, event: &ChatEvent) {
    let text = &event.text;
    match event.kind {
        "user" => {
            // SeeAgents composer attachment lines contain the local storage path.
            for line in text.split('\n') {
                if let Some(path) = line
                    .strip_prefix("[Attached file: ")
                    .or_else(|| line.strip_prefix("[Attached image: "))
                    .and_then(|s| s.strip_suffix(']'))
                {
                    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
                    let name = name
                        .split_once("--")
                        .filter(|(id, _)| uuid::Uuid::parse_str(id).is_ok())
                        .map_or(name, |(_, name)| name);
                    writeln!(out, "[Attachment: {name}]").unwrap();
                } else {
                    writeln!(out, "{line}").unwrap();
                }
            }
            out.push('\n');
        }
        "assistant" => write!(out, "{text}\n\n").unwrap(),
        "interrupted" => out.push_str("_Interrupted_\n\n"),
        "result" if text.is_empty() && !event.failed => {}
        "command" | "result" | "tool" | "diff" => {
            let label = if event.tool.is_empty() {
                event.kind
            } else {
                &event.tool
            };
            let mut block = label.to_owned();
            if event.failed {
                block.push_str(" (failed)");
            }
            if !event.file.is_empty() {
                write!(block, " {}", event.file).unwrap();
            }
            if !text.is_empty() && text != label {
                write!(block, "\n{text}").unwrap();
            }
            let longest = block.split(|c| c != '`').map(str::len).max().unwrap_or(0);
            let fence = "`".repeat(3.max(longest + 1));
            write!(out, "{fence}\n{block}\n{fence}\n\n").unwrap();
        }
        _ => {}
    }
}

pub(crate) fn session(
    roots: &Roots,
    provider: &str,
    id: &str,
    mask: bool,
) -> io::Result<Option<Export>> {
    let Some(path) = cached_session_path(roots, provider, id) else {
        return Ok(None);
    };
    let agent = match provider {
        "claude" => "Claude",
        "codex" => "Codex",
        _ => "Antigravity",
    };
    let redacting = redact::is_enabled();
    let mut header = header(roots, provider, id, &path, agent);
    let mut spool = tempfile::tempfile()?;
    let mut pages = Vec::new();
    let mut offset = 0;
    let mut save = |mut page: String| -> io::Result<()> {
        if mask && page.contains('@') {
            page = redact::mask_emails(&page);
        }
        spool.write_all(page.as_bytes())?;
        pages.push((offset, page.len()));
        offset += page.len() as u64;
        Ok(())
    };
    let mut file = File::open(path).ok();
    let mut before = None;
    let mut first_role = None;
    let mut incomplete = file.is_none();
    let role = |event: &ChatEvent| if event.kind == "user" { "User" } else { agent };
    while let Some(file) = file.as_mut() {
        let Ok(((events, older, cursor), skipped)) =
            transcript::read_page(file, true, EVENT_LIMIT, before, transcript::Mode::Export)
        else {
            incomplete = true;
            break;
        };
        incomplete |= skipped;
        // Defer the first heading until we know whether this turn began on
        // the preceding page. Tool calls and their results belong to the agent.
        let mut page = String::new();
        let mut last = None;
        for event in &events {
            let role = role(event);
            if last.is_some() && last != Some(role) {
                write!(page, "## {role}\n\n").unwrap();
            }
            last = Some(role);
            render(&mut page, event);
        }
        if let Some(first) = events.first() {
            if let Some(role) = first_role
                && last != first_role
            {
                write!(page, "## {role}\n\n").unwrap();
            }
            first_role = Some(role(first));
            save(page)?;
        }
        if !older {
            break;
        }
        let Some(next) = cursor.filter(|&n| before.is_none_or(|end| n < end)) else {
            incomplete = true;
            break;
        };
        before = Some(next);
    }
    if incomplete {
        header.push_str("> Part of this transcript could not be read.\n\n");
    }
    if let Some(role) = first_role {
        write!(header, "## {role}\n\n").unwrap();
    }
    save(header)?;

    // Avoid sending pages prepared under a less restrictive privacy setting.
    if redacting != redact::is_enabled() || (!mask && crate::settings::current().privacy.mask) {
        return Err(io::Error::other("privacy settings changed during export"));
    }
    let file = tokio::fs::File::from_std(spool);
    let stream =
        futures_util::stream::try_unfold((file, pages), |(mut file, mut pages)| async move {
            let Some((offset, len)) = pages.pop() else {
                return Ok::<_, io::Error>(None);
            };
            file.seek(SeekFrom::Start(offset)).await?;
            let mut page = vec![0; len];
            file.read_exact(&mut page).await?;
            Ok(Some((page, (file, pages))))
        });
    Ok(Some(Export {
        filename: filename(provider, id),
        body: Body::from_stream(stream),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::transcript::tests::{codex_rows, jsonl};
    use serde_json::json;

    async fn markdown(roots: &Roots, provider: &str) -> String {
        let export = session(roots, provider, "demo", true).unwrap().unwrap();
        let bytes = axum::body::to_bytes(export.body, 8 * 1024 * 1024)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[test]
    fn filename_is_bounded_ascii_without_paths_or_header_delimiters() {
        assert_eq!(filename("codex", "a-b_1"), "seeagents-codex-a-b_1.md");
        assert_eq!(
            filename("claude", "../a\\b\";\r\nX:문"),
            "seeagents-claude-abX.md"
        );
        assert!(filename("antigravity", &"a".repeat(300)).len() < 160);
    }

    #[tokio::test]
    async fn whole_turns_across_pages_are_redacted_once_and_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let roots = Roots {
            claude_projects: Some(dir.path().into()),
            ..Default::default()
        };
        let mut rows = vec![
            json!({"type":"custom-title","customTitle":"Test password=hunter2"}),
            json!({"type":"user","cwd":"/work/example","timestamp":"2026-01-01T00:00:00Z",
                "message":{"content":[{"type":"text","text":"**hello** password=hunter2"},
                {"type":"image","name":"demo.png","source":{"data":"hidden-image"}}]}}),
        ];
        let mut expected = Vec::new();
        for i in 0..(EVENT_LIMIT + 7) {
            let user = format!("message {i}");
            let first = format!("first {i}");
            let last = format!("last {i}");
            rows.push(json!({"type":"user","message":{"content":user}}));
            rows.push(
                json!({"type":"assistant","message":{"model":"sonnet","content":[
                {"type":"text","text":first},{"type":"thinking","thinking":"private thought"},
                {"type":"text","text":last}]}}),
            );
            expected.extend([user, first, last]);
        }
        rows.push(json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","id":"t","name":"Bash","input":{"command":"echo ````"}}]}}));
        rows.push(json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":"t","content":"one\n```\npassword=hunter2"}]}}));
        std::fs::write(dir.path().join("demo.jsonl"), jsonl(&rows)).unwrap();
        let md = markdown(&roots, "claude").await;
        assert!(md.starts_with("# Test password=[REDACTED]"));
        assert!(
            md.contains("Model: sonnet\n- Folder: /work/example\n- Started: 2026-01-01T00:00:00Z")
        );
        assert!(md.contains("## User\n\n**hello** password=[REDACTED]\n[Image: demo.png]"));
        assert!(
            !md.contains("hunter2")
                && !md.contains("private thought")
                && !md.contains("hidden-image")
        );
        assert!(!md.contains("could not be read"));
        assert_eq!(md.matches("## Claude\n").count(), EVENT_LIMIT + 7);
        assert_eq!(
            md.lines()
                .filter(|s| s.starts_with("message ")
                    || s.starts_with("first ")
                    || s.starts_with("last "))
                .collect::<Vec<_>>(),
            expected
        );
        assert!(md.contains("`````\nBash\necho ````\n`````"));
        assert!(md.contains("````\nresult\none\n```\npassword=[REDACTED]\n````"));
    }

    #[tokio::test]
    async fn codex_mirrors_and_unreadable_lines() {
        let dir = tempfile::tempdir().unwrap();
        let roots = Roots {
            codex_sessions: Some(dir.path().into()),
            ..Default::default()
        };
        let mut data = jsonl(&codex_rows("demo"));
        data.extend_from_slice(b"broken\n");
        data.extend(jsonl(&[
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
                {"type":"input_text","text":"inspect this"},{"type":"input_image","image_url":"hidden-image"}]}}),
            json!({"type":"event_msg","payload":{"type":"user_message","message":"inspect this"}}),
            json!({"type":"event_msg","payload":{"type":"agent_message","message":"git@example.com:org/repo"}}),
        ]));
        std::fs::write(dir.path().join("rollout-demo.jsonl"), data).unwrap();
        let md = markdown(&roots, "codex").await;
        assert!(md.contains("could not be read") && md.contains("## Codex"));
        assert_eq!(md.matches("inspect this").count(), 1);
        assert!(md.contains("[Image]") && !md.contains("hidden-image"));
        assert!(!md.contains("synthetic@example.com"));
        // Secret redaction alone preserves Git remotes. Email masking is independent.
        assert!(md.contains("[REDACTED]:org/repo"));
    }

    #[tokio::test]
    async fn antigravity_includes_the_full_reply_and_attachment_name() {
        let dir = tempfile::tempdir().unwrap();
        let roots = Roots {
            antigravity: vec![dir.path().into()],
            ..Default::default()
        };
        let path = antigravity::transcript_path(dir.path(), "demo");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let reply = format!("{}end", "한".repeat(66_000));
        std::fs::write(path, jsonl(&[
            json!({"step_index":0,"type":"USER_INPUT","content":"read\n[Attached file: /tmp/attachments/002cbfcd-39dd-4f9e-85a9-92cb68069c80--notes.txt]"}),
            json!({"step_index":1,"type":"PLANNER_RESPONSE","model":"gemini","content":reply}),
        ])).unwrap();
        let md = markdown(&roots, "antigravity").await;
        assert!(md.contains("Model: gemini") && md.contains("## Antigravity"));
        assert!(md.contains("[Attachment: notes.txt]") && !md.contains("/tmp/attachments"));
        assert!(md.contains(&reply));
    }
}
