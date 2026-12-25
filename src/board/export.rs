//! Stream records in order, spooling masked Markdown and web details to an
//! anonymous file. A late web update replaces the span at its first position.
use super::{
    ChatEvent, LogKind, Roots, antigravity, cached_session_path, format_title, handed_title,
    parse_session, prompt_title, provider_title, redact, renamed_title, transcript,
};
use crate::conversations::{
    MARKER, handed_over, load_all, marker_line, ordered_sources, slug, title_in,
};
use axum::body::Body;
use regex::Regex;
use serde_json::Value;
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    fmt::Write as _,
    fs::File,
    io::{self, SeekFrom, Write},
    path::Path,
    sync::LazyLock,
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

/// A UUID alone is also a valid project filename. Require the upload directory
/// or a composer marker before stripping a server-issued name.
pub(super) fn attachment_names(text: &str) -> Cow<'_, str> {
    static UPLOAD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?m)(?:(^\[Attached (?:file|image): )(?:[^\r\n\]]*[/\\])?|",
            r#"(^|[\s"'`(<=\[])"#,
            // Absolute paths can include spaces, e.g. macOS Application Support.
            r#"(?:(?:[A-Za-z]:|~)?[/\\]+(?:[^/\\:\r\n"<>\[\]]*[^/\\:\s"<>\[\]][/\\]+)*?"#,
            r#"|(?:[^\s/\\:"<>\[\]]+[/\\]+)*)attachments[/\\]+)"#,
            r"([a-f0-9-]{36}(?:--(?<label>[^\s/\\\]]+)|(?<ext>\.[\w.-]+)))",
        ))
        .unwrap()
    });
    if !text.contains("attachments") && !text.contains("[Attached ") {
        return Cow::Borrowed(text);
    }
    UPLOAD.replace_all(text, |c: &regex::Captures| {
        let rest = &text[c.get(0).unwrap().end()..];
        if rest.starts_with(['/', '\\'])
            || c.get(1).is_some() && !rest.lines().next().is_some_and(|line| line.ends_with(']'))
        {
            return c[0].to_owned();
        }
        let prefix = c.get(1).or_else(|| c.get(2)).unwrap().as_str();
        let name = &c[3];
        if crate::attachments::document_name(name) {
            format!("{prefix}{}", &c["label"])
        } else if crate::attachments::attachment_name(Path::new(name.trim_end_matches('.'))) {
            format!("{prefix}image{}", &c["ext"])
        } else {
            c[0].to_owned()
        }
    })
}

fn header(
    roots: &Roots,
    provider: &str,
    id: &str,
    path: &Path,
    agent: &str,
    segment: bool,
) -> (Option<String>, String) {
    let kind = match provider {
        antigravity::PROVIDER => None,
        "claude" => Some(LogKind::Claude),
        _ => Some(LogKind::Codex),
    };
    let parsed = match kind {
        Some(kind) => parse_session(kind, path),
        None => antigravity::export_metadata(roots, path, id).map(Into::into),
    }
    .unwrap_or_default();
    let field = |value: &str| {
        if value.is_empty() {
            "—".to_string()
        } else {
            redact(&attachment_names(value)).replace('\n', " ")
        }
    };
    if segment {
        return (None, format!("**{agent} · {}**\n\n", field(&parsed.model)));
    }
    let metadata = format!(
        "- Provider: {agent}\n- Model: {}\n- Folder: {}\n- Started: {}\n\n",
        field(&parsed.model),
        field(&parsed.cwd),
        field(&parsed.timestamp)
    );
    let kept = handed_title(&parsed.request);
    let native = match kind {
        Some(kind) => provider_title(roots, kind, path, id, kept),
        None => kept.or_else(|| antigravity::native_title(path, id)),
    };
    (native, metadata)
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
            .map(|s| format_title(&attachment_names(s)))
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
            // A summary whose link is gone stays, without its marker line.
            let text = handed_over(text).map_or(text.as_str(), |(_, brief)| brief);
            // SeeAgents composer attachment lines contain the local storage path.
            for line in text.split('\n') {
                if let Some(path) = line
                    .strip_prefix("[Attached file: ")
                    .or_else(|| line.strip_prefix("[Attached image: "))
                    .and_then(|s| s.strip_suffix(']'))
                {
                    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
                    writeln!(out, "[Attachment: {name}]").unwrap();
                } else {
                    writeln!(out, "{line}").unwrap();
                }
            }
            out.push('\n');
        }
        "assistant" => write!(out, "{text}\n\n").unwrap(),
        "interrupted" => out.push_str("_Interrupted_\n\n"),
        "command" | "result" | "tool" | "diff" => {
            let label = if event.tool.is_empty() {
                event.kind
            } else {
                &event.tool
            };
            tool_block(out, label, text, &event.file, event.failed);
        }
        _ => {}
    }
}

fn tool_block(out: &mut String, label: &str, text: &str, file: &str, failed: bool) {
    let mut block = label.to_owned();
    if failed {
        block.push_str(" (failed)");
    }
    if !file.is_empty() {
        write!(block, " {}", file).unwrap();
    }
    if !text.is_empty() && text != label {
        write!(block, "\n{text}").unwrap();
    }
    let longest = block.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(3.max(longest + 1));
    write!(out, "{fence}\n{block}\n{fence}\n\n").unwrap();
}

struct Page {
    offset: u64,
    len: usize,
    // Web details stay on disk. Only the label and final status are needed
    // to fence the query when this page is sent.
    web_tool: Option<String>,
    status: &'static str,
}

struct Spool {
    file: File,
    offset: u64,
    pages: Vec<Page>,
    mask: bool,
}

impl Spool {
    fn save(&mut self, mut text: String) -> io::Result<Page> {
        if self.mask && text.contains('@') {
            text = redact::mask_emails(&text);
        }
        self.file.write_all(text.as_bytes())?;
        let page = Page {
            offset: self.offset,
            len: text.len(),
            web_tool: None,
            status: "",
        };
        self.offset += page.len as u64;
        Ok(page)
    }

    fn append(&mut self, text: String) -> io::Result<()> {
        if !text.is_empty() {
            let page = self.save(text)?;
            self.pages.push(page);
        }
        Ok(())
    }

    fn segment(
        &mut self,
        path: &Path,
        agent: &str,
        seed: Option<&str>,
    ) -> io::Result<Option<String>> {
        let mut prompt = None;
        let mut web_ids: HashMap<String, HashMap<Option<usize>, usize>> = HashMap::new();
        let mut non_web_ids = HashSet::new();
        let mut pending: Vec<(usize, Option<u64>)> = Vec::new();
        let mut last_role = None;
        let mut buffer = String::new();
        let complete = transcript::export_events(path, |event| {
            if event.kind == "user" && seed.is_some_and(|s| event.text.starts_with(s)) {
                return Ok(());
            }
            // The metadata reader already shortened the first request. Derive
            // the fallback from the full, cleaned event before shortening it.
            if prompt.is_none() && event.kind == "user" {
                prompt = Some(prompt_title(&super::plain_request(&event.text)));
            }
            let new_turn = matches!(event.kind, "user" | "interrupted");
            // A wrapper can complete both web and non-web actions with one result.
            if new_turn {
                non_web_ids.clear();
            } else if event.web.is_none()
                && !event.tool_use_id.is_empty()
                && matches!(event.kind, "command" | "tool" | "diff")
            {
                non_web_ids.insert(event.tool_use_id.clone());
            }
            if new_turn || (event.step_index.is_some() && event.kind != "result") {
                pending.retain(|&(index, step)| {
                    let page = &mut self.pages[index];
                    if page.status == "running"
                        && (new_turn || (step.is_some() && step < event.step_index))
                    {
                        page.status = if event.kind == "interrupted" {
                            "failed"
                        } else {
                            "done"
                        };
                    }
                    page.status == "running"
                });
            }
            let non_web_result = event.kind == "result" && non_web_ids.remove(&event.tool_use_id);
            // As in buildBlocks, later snapshots update the original web action.
            if let Some(parts) = web_ids.get(&event.tool_use_id) {
                if let Some(web) = &event.web
                    && let Some(&index) = parts.get(&web.part)
                {
                    let page = &mut self.pages[index];
                    let terminal = page.status != "running" && web.status == "running";
                    if !terminal {
                        page.status = web.status;
                    }
                    if page.len == 0 || (!terminal && !event.text.trim().is_empty()) {
                        let update = self.save(event.text)?;
                        self.pages[index].offset = update.offset;
                        self.pages[index].len = update.len;
                    }
                    return Ok(());
                }
                if event.kind == "result" {
                    for &index in parts.values() {
                        self.pages[index].status = if event.failed { "failed" } else { "done" };
                    }
                    if !non_web_result {
                        return Ok(());
                    }
                }
            }
            if event.kind == "result" && event.text.is_empty() && !event.failed {
                return Ok(());
            }
            let role = if event.kind == "user" || event.tool_use_id.starts_with("bash-input:") {
                "User"
            } else {
                agent
            };
            if last_role != Some(role) {
                write!(buffer, "## {role}\n\n").unwrap();
                last_role = Some(role);
            }
            if let Some(web) = &event.web
                && !event.tool_use_id.is_empty()
            {
                self.append(std::mem::take(&mut buffer))?;
                web_ids
                    .entry(event.tool_use_id)
                    .or_default()
                    .insert(web.part, self.pages.len());
                let mut page = self.save(event.text)?;
                if web.status == "running" {
                    pending.push((self.pages.len(), event.step_index));
                }
                page.web_tool = Some(if self.mask {
                    redact::mask_emails(&event.tool)
                } else {
                    event.tool
                });
                page.status = web.status;
                self.pages.push(page);
            } else {
                render(&mut buffer, &event);
                if buffer.len() >= 64 * 1024 {
                    self.append(std::mem::take(&mut buffer))?;
                }
            }
            Ok(())
        })?;
        if !complete {
            buffer.push_str("> Part of this transcript could not be read.\n\n");
        }
        self.append(buffer)?;
        Ok(prompt)
    }
}

pub(crate) fn session(
    roots: &Roots,
    dir: Option<&Path>,
    provider: &str,
    id: &str,
    mask: bool,
) -> io::Result<Option<Export>> {
    let Some(path) = cached_session_path(roots, provider, id) else {
        return Ok(None);
    };
    let redacting = redact::is_enabled();
    let mut spool = Spool {
        file: tempfile::tempfile()?,
        offset: 0,
        pages: Vec::new(),
        mask,
    };
    let mut links = dir
        .map(load_all)
        .transpose()
        .map_err(io::Error::other)?
        .unwrap_or_default();
    links.retain(|l| !l.pending);
    let incoming = |p: &str, sid: &str| {
        links
            .iter()
            .find(|l| slug(l.to.provider) == p && l.to.id == sid)
    };
    let link = incoming(provider, id);
    let mut chain = link
        .filter(|l| !links.iter().any(|next| next.from == l.to))
        .map(|l| ordered_sources(&l.to, &links, 128))
        .unwrap_or_default();
    let joined = chain.len() > 1;
    let mut title = renamed_title(roots, provider, id).or_else(|| {
        let kept = link.and_then(title_in)?;
        let own = (provider == "claude").then(|| super::titles::claude_titles(&path).custom);
        Some(own.filter(|t| !t.is_empty()).unwrap_or(kept))
    });
    if joined && links.iter().any(|l| l.to == chain[0]) {
        spool.append("> Part of this transcript could not be read.\n\n".to_owned())?;
    }
    chain.pop(); // The requested file was already resolved above.
    let earlier = chain.iter().map(|s| {
        let p = slug(s.provider);
        (p, s.id.as_str(), cached_session_path(roots, p, &s.id))
    });
    let mut prompt = None;
    let mut fallback = provider;
    for (p, sid, file) in earlier.chain([(provider, id, Some(path))]) {
        let agent = match p {
            "claude" => "Claude",
            "codex" => "Codex",
            _ => "Antigravity",
        };
        fallback = agent;
        let Some(segment_path) = file else {
            spool.append(format!(
                "**{agent} · —**\n\n> Earlier transcript file is missing.\n\n"
            ))?;
            continue;
        };
        let seed = incoming(p, sid).map(|l| format!("{}\n", marker_line(&l.marker)));
        let (native, metadata) = header(roots, p, sid, &segment_path, agent, joined);
        title = title.or(native);
        spool.append(metadata)?;
        prompt = prompt.or(spool.segment(&segment_path, agent, seed.as_deref())?);
    }
    // A saved handoff or provider title may itself be a clipped attachment line.
    let title = title
        .filter(|t| !t.starts_with(MARKER))
        .filter(|t| !(t.contains("[Attached ") && t.ends_with('…')))
        .or(prompt)
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| fallback.to_owned());
    let heading = spool.save(format!("# {}\n\n", format_title(&attachment_names(&title))))?;
    spool.pages.insert(0, heading);

    // Avoid sending pages prepared under a less restrictive privacy setting.
    if redacting != redact::is_enabled() || (!mask && crate::settings::current().privacy.mask) {
        return Err(io::Error::other("privacy settings changed during export"));
    }
    let file = tokio::fs::File::from_std(spool.file);
    let pages = spool.pages.into_iter();
    let stream =
        futures_util::stream::try_unfold((file, pages), |(mut file, mut pages)| async move {
            let Some(Page {
                offset,
                len,
                web_tool,
                status,
            }) = pages.next()
            else {
                return Ok::<_, io::Error>(None);
            };
            file.seek(SeekFrom::Start(offset)).await?;
            let mut page = vec![0; len];
            file.read_exact(&mut page).await?;
            if let Some(tool) = web_tool {
                let mut block = String::new();
                tool_block(
                    &mut block,
                    &tool,
                    &String::from_utf8_lossy(&page),
                    "",
                    status == "failed",
                );
                page = block.into_bytes();
            }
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
    use crate::board::EVENT_LIMIT;
    use crate::board::transcript::tests::{codex_rows, jsonl};
    use serde_json::json;

    async fn markdown(roots: &Roots, provider: &str) -> String {
        let export = session(
            roots,
            roots.claude_projects.as_deref(),
            provider,
            "demo",
            true,
        )
        .unwrap()
        .unwrap();
        let bytes = axum::body::to_bytes(export.body, 8 * 1024 * 1024)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    fn fixture() -> (tempfile::TempDir, Roots) {
        let dir = tempfile::tempdir().unwrap();
        // Apart: files written in the same instant are found in any order.
        let codex = dir.path().join("codex");
        std::fs::create_dir(&codex).unwrap();
        let roots = Roots {
            claude_projects: Some(dir.path().into()),
            codex_sessions: Some(codex),
            ..Default::default()
        };
        (dir, roots)
    }

    #[tokio::test]
    async fn only_upload_paths_and_composer_markers_lose_generated_names() {
        let (dir, roots) = fixture();
        let id = "002cbfcd-39dd-4f9e-85a9-92cb68069c80";
        let prose = format!(
            "![shot](screens/{id}.png) {id}--draft.txt {id}.jpg /work/myattachments/{id}.gif attachments/{id}.png.bak attachments/{}.png",
            id.replace("-4f9e-", "-7f9e-")
        );
        let image = dir.path().join(format!("attachments/{id}.png"));
        std::fs::write(dir.path().join("demo.jsonl"), jsonl(&[
            json!({"type":"user","message":{"content":format!("{prose}\n[Attached file: {id}--draft.txt]\n[Attached image: {id}.gif]")}}),
            json!({"type":"assistant","message":{"content":format!("See {} and attachments/{id}--notes.txt", image.display())}}),
        ])).unwrap();
        let md = markdown(&roots, "claude").await;
        assert!(md.contains(&prose), "{md}");
        assert!(md.contains("[Attachment: draft.txt]\n[Attachment: image.gif]"));
        assert!(md.contains("See image.png and notes.txt"));
    }

    #[tokio::test]
    async fn attachment_names_in_title_tools_results_and_diffs() {
        let (dir, roots) = fixture();
        let id = "002cbfcd-39dd-4f9e-85a9-92cb68069c80";
        let doc = format!(
            "/Users/alice/Library/Application Support/{}/seeagents/attachments/{id}--my notes.txt",
            "long-folder/".repeat(10)
        );
        let image = format!(r"C:\Users\alice\attachments\{id}.png");
        std::fs::write(dir.path().join("demo.jsonl"), jsonl(&[
            json!({"type":"user","message":{"content":format!("[Attached file: {doc}]\n[Attached image: {image}]")}}),
            json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"r","name":"Read","input":{"file_path":doc}},
                {"type":"tool_use","id":"w","name":"Write","input":{"file_path":doc,"content":"ok"}}]}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"r","content":format!("read {doc} and {image}")}]}}),
            json!({"type":"assistant","message":{"content":format!("See {doc} and /work/notes.txt\ncp /work/in {doc}")}}),
        ])).unwrap();
        let md = markdown(&roots, "claude").await;
        assert!(
            !md.contains("alice") && !md.contains(id) && !md.contains("attachments"),
            "{md}"
        );
        assert!(md.lines().next().unwrap().contains("my notes.txt"));
        assert!(md.contains("Read my notes.txt") && md.contains("Write my notes.txt"));
        assert!(md.contains("read my notes.txt and image.png"));
        assert!(md.contains("See my notes.txt and /work/notes.txt"));
        assert!(md.contains("cp /work/in my notes.txt"));
    }

    #[tokio::test]
    async fn only_the_head_includes_earlier_segments_and_skips_matching_seeds() {
        let (dir, roots) = fixture();
        let a = json!({"provider":"antigravity","id":"gone"});
        let b = json!({"provider":"claude","id":"demo"});
        let c = json!({"provider":"codex","id":"demo"});
        let link = |from: &Value, to: &Value, marker: &str, pending: bool| {
            json!({
                "from":from,"to":to,"marker":marker,"title":"My chat","started_at":1,"pending":pending,"source_id":from["id"]
            })
        };
        std::fs::write(
            dir.path().join("conversation-links.json"),
            json!([
                link(&b, &c, "bc", false),
                link(&a, &b, "ab", false),
                link(&c, &a, "ca", true)
            ])
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("demo.jsonl"),
            jsonl(&[
                json!({"type":"user","message":{"content":"[SeeAgents handoff ab]\nold seed"}}),
                json!({"type":"assistant","message":{"model":"sonnet","content":"early reply"}}),
            ]),
        )
        .unwrap();
        let mut rows = codex_rows("demo");
        rows.truncate(2);
        rows.extend([
            json!({"type":"event_msg","payload":{"type":"user_message","message":"[SeeAgents handoff bc]\nnew seed"}}),
            json!({"type":"event_msg","payload":{"type":"user_message","message":"[SeeAgents handoff other]\nkeep this"}}),
            json!({"type":"event_msg","payload":{"type":"agent_message","message":"late reply"}}),
        ]);
        std::fs::write(dir.path().join("codex/rollout-demo.jsonl"), jsonl(&rows)).unwrap();
        let md = markdown(&roots, "codex").await;
        let mut rest = md.as_str();
        for part in [
            "Antigravity",
            "file is missing",
            "Claude · sonnet",
            "early reply",
            "Codex · gpt-6-astra",
            "keep this",
            "late reply",
        ] {
            rest = rest
                .split_once(part)
                .unwrap_or_else(|| panic!("missing {part} in {md}"))
                .1;
        }
        assert!(
            !md.contains("seed") && !md.contains("SeeAgents handoff"),
            "{md}"
        );
        let old = markdown(&roots, "claude").await;
        assert!(
            old.contains("early reply")
                && !old.contains("late reply")
                && !old.contains("Antigravity")
        );
        let cycle = [
            link(&a, &b, "ab", false),
            link(&b, &c, "bc", false),
            link(&c, &a, "ca", false),
        ];
        std::fs::write(
            dir.path().join("conversation-links.json"),
            json!(cycle).to_string(),
        )
        .unwrap();
        let links = load_all(dir.path()).unwrap();
        assert_eq!(ordered_sources(&links[1].to, &links, 128).len(), 3);
        assert_eq!(ordered_sources(&links[1].to, &links, 2).len(), 2);
        assert!(!markdown(&roots, "codex").await.contains("early reply"));
    }

    #[tokio::test]
    async fn question_answer_begins_a_new_window() {
        let (dir, roots) = fixture();
        let mut data = jsonl(&[json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","id":"q","name":"AskUserQuestion","input":{}}]}})]);
        let mut tail = jsonl(&[json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":"q","content":"User has answered your questions: \"Color?\"=\"Blue\"."}]}})]);
        tail.extend(jsonl(&vec![
            json!({"type":"assistant","message":{"content":"reply"}});
            EVENT_LIMIT - 1
        ]));
        tail.extend(b"{}");
        tail.resize(2 * 1024 * 1024 - 1, b' ');
        tail.push(b'\n');
        data.extend(tail);
        std::fs::write(dir.path().join("demo.jsonl"), data).unwrap();
        let md = markdown(&roots, "claude").await;
        assert!(md.contains("## User\n\nBlue\n\n## Claude"));
        assert!(!md.contains("answered your questions") && !md.contains("could not be read"));
    }

    #[tokio::test]
    async fn composer_shell_command_and_output_belong_to_the_user() {
        let (dir, roots) = fixture();
        std::fs::write(dir.path().join("demo.jsonl"), jsonl(&[
            json!({"type":"user","message":{"content":"<bash-input>pwd</bash-input>\n<bash-stdout>/work</bash-stdout>\n\nReview"}}),
        ])).unwrap();
        let md = markdown(&roots, "claude").await;
        assert!(
            md.contains("## User\n\n```\nBash\npwd") && md.contains("/work\n```\n\nReview"),
            "{md}"
        );
        assert!(!md.contains("## Claude"));
    }

    #[tokio::test]
    async fn mixed_web_calls_keep_their_non_web_result_once() {
        let (dir, roots) = fixture();
        let mut rows = codex_rows("demo");
        let code = r#"text(await tools.web__run({search_query:[{q:"Rust docs"}]})); text(await tools.exec_command({cmd:"pwd"}));"#;
        rows.extend([
            json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"functions.exec","call_id":"batch","input":code}}),
            json!({"type":"response_item","payload":{"type":"function_call","name":"web.run","call_id":"web","arguments":{"search_query":[{"q":"other query"}]}}}),
            json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"web","output":"web only"}}),
            json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"batch","output":"finished"}}),
            json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"functions.exec","call_id":"patch","input":r#"text(await tools.apply_patch("change")); text(await tools.web__run({search_query:[{q:"check"}]}));"#}}),
            json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"patch","output":{"exit_code":1,"output":"patch failed"}}}),
        ]);
        std::fs::write(dir.path().join("codex/rollout-demo.jsonl"), jsonl(&rows)).unwrap();
        let md = markdown(&roots, "codex").await;
        assert!(
            md.contains("Rust docs") && md.contains("pwd") && !md.contains("web only"),
            "{md}"
        );
        assert_eq!(md.matches("finished").count(), 1, "{md}");
        assert!(
            md.contains("functions.exec (failed)\ncheck") && md.contains("patch failed"),
            "{md}"
        );
    }

    #[tokio::test]
    async fn web_updates_merge_at_first_position_across_pages_by_id_and_part() {
        let (dir, roots) = fixture();
        let mut rows = codex_rows("demo");
        rows.push(json!({"type":"event_msg","payload":{"type":"web_search_begin","call_id":"s"}}));
        rows.extend(vec![
            json!({"type":"event_msg","payload":{"type":"agent_message","message":"checking"}});
            EVENT_LIMIT
        ]);
        rows.extend([
            json!({"type":"response_item","payload":{"type":"web_search_call","id":"s","status":"in_progress","action":{"query":"Rust docs"}}}),
            json!({"type":"event_msg","payload":{"type":"web_search_end","call_id":"s","action":{"query":"Rust docs"}}}),
            json!({"type":"response_item","payload":{"type":"web_search_call","id":"s","status":"completed","action":{"query":"Rust docs"}}}),
            json!({"type":"event_msg","payload":{"type":"web_search_begin","call_id":"s","query":"stale"}}),
            json!({"type":"event_msg","payload":{"type":"web_search_begin","call_id":"f","query":"keep detail"}}),
            json!({"type":"event_msg","payload":{"type":"web_search_end","call_id":"f","status":"failed"}}),
            json!({"type":"event_msg","payload":{"type":"web_search_begin","call_id":"i","query":"interrupted query"}}),
            json!({"type":"event_msg","payload":{"type":"turn_aborted"}}),
            json!({"type":"event_msg","payload":{"type":"web_search_begin","call_id":"i","query":"stale"}}),
            json!({"type":"response_item","payload":{"type":"function_call","name":"web.run","call_id":"batch","arguments":{"search_query":[{"q":"first query"},{"q":"second query"}]}}}),
        ]);
        std::fs::write(dir.path().join("codex/rollout-demo.jsonl"), jsonl(&rows)).unwrap();
        let md = markdown(&roots, "codex").await;
        assert_eq!(md.matches("web_search\n").count(), 1);
        assert!(md.find("Rust docs").unwrap() < md.find("checking").unwrap());
        assert!(!md.contains("stale") && md.contains("first query") && md.contains("second query"));
        assert!(md.contains("web_search (failed)\nkeep detail"));
        assert!(md.contains("web_search (failed)\ninterrupted query"));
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
