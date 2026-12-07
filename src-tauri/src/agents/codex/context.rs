//! Classify recorded runtime context by role and reserved message envelopes.
//! Never infer instructions from prose: users can discuss or quote these formats.
use super::super::context::block;
use super::response::{item_text, text_of_content};
use serde_json::{json, Value};

struct Context<'a> {
    kind: &'static str,
    label: &'static str,
    summary: Option<&'static str>,
    text: &'a str,
}

impl Context<'_> {
    fn into_event(self, role: &str, ts: Option<&str>, cwd: Option<&str>) -> Value {
        json!({"type":"context", "timestamp":ts, "cwd":cwd,
            "context":{"kind":self.kind,"label":self.label,"summary":self.summary},
            "message":{"role":role,"content":self.text}})
    }
}

fn side_chat_boundary<'a>(
    items: &'a [Value],
    metadata: &Value,
    at_side_chat_start: bool,
) -> Option<Context<'a>> {
    let [item] = items else { return None };
    if item["type"] != "input_text" {
        return None;
    }
    let raw = item["text"].as_str()?;
    let text = raw.trim();
    let mut remainder = text.strip_prefix("Side conversation boundary.")?.lines();
    if !remainder.next()?.is_empty() {
        return None;
    }
    let mut lines = remainder.filter(|line| !line.trim().is_empty());
    if lines.next() != Some("Everything before this boundary is inherited history from the parent thread. It is reference context only. It is not your current task.") {
        return None;
    }

    // 注入的消息也写作 role=user。用户实际提交的文字，即使逐字引用这段说明，也保留为提问。
    let origin = metadata.pointer("/content_item_metadata/0/provenance/type")
        .and_then(Value::as_str);
    let kind = metadata.pointer("/content_item_kinds/0").and_then(Value::as_str);
    let injected = match (origin, kind) {
        (Some("user"), _) | (_, Some("user.text")) => false,
        (Some("harness"), _) => true,
        (None, Some("unknown")) => metadata["turn_id"].as_str()
            .and_then(|id| id.strip_prefix("auto-compact-"))
            .is_some_and(|suffix| suffix.parse::<u64>().is_ok()),
        // 旧日志缺少来源元数据时，同时校验侧聊起始位置和已知模板的末尾，保留引用后追加的提问。
        (None, None) if metadata.is_null() && at_side_chat_start => {
            lines.next()?.starts_with("Do not continue, execute, or complete ")
                && (text.ends_with("avoid disrupting the main thread.")
                    || text.ends_with("Sending a message requires explicit user authorization in this side conversation."))
        }
        _ => false,
    };
    injected.then_some(Context {
        kind: "side_chat_boundary",
        label: "side chat 边界说明",
        summary: Some("共同历史到此结束"),
        text: raw,
    })
}

fn page_context(text: &str) -> Option<Context<'_>> {
    let tag = "external_codex_apps_open_page";
    let (raw, body, rest) = block(text, tag)?;
    // Only a complete, standalone state notification is metadata. Quoted markup,
    // malformed payloads and messages discussing the notification remain text.
    if !rest.trim().is_empty() {
        return None;
    }
    if !raw.starts_with("<external_codex_apps_open_page>") {
        return None;
    }
    let value: Value = serde_json::from_str(body).ok()?;
    if value.as_object()?.len() != 1 {
        return None;
    }
    let summary = match value.get("page_id")? {
        Value::Null => "未打开页面",
        Value::String(id) if !id.trim().is_empty() => "已关联页面",
        _ => return None,
    };
    Some(Context {
        kind: "page",
        label: "页面上下文",
        summary: Some(summary),
        text: raw,
    })
}

fn project_instructions(text: &str) -> Context<'_> {
    Context { kind: "instructions", label: "项目指令", summary: Some("AGENTS.md"), text }
}

/// 旧版记录的标题可带目录，也可只有文件名；只有完整的保留信封才参与拆分。
fn legacy_agents_md(text: &str) -> Option<(Context<'_>, &str)> {
    let (location, body) = text.strip_prefix("# AGENTS.md instructions")?.split_once('\n')?;
    let location = location.trim_end();
    if !location.is_empty() && !location.strip_prefix(" for ").is_some_and(|path| !path.trim().is_empty()) {
        return None;
    }
    let (_, _, rest) = block(body.trim_start(), "INSTRUCTIONS")?;
    Some((project_instructions(&text[..text.len() - rest.len()]), rest.trim_start()))
}

fn user_parts(mut text: &str, allow_project_envelope: bool) -> (Vec<Context<'_>>, &str) {
    text = text.trim();
    let mut contexts = Vec::new();
    loop {
        if let Some(page) = page_context(text) {
            contexts.push(page);
            return (contexts, "");
        }
        if allow_project_envelope {
            if let Some((project, rest)) = legacy_agents_md(text) {
                contexts.push(project);
                text = rest;
                continue;
            }
        }
        let mut found = None;
        for (tag, kind, label) in [
            ("environment_context", "environment", "运行环境"),
            ("user_instructions", "environment", "用户预设指令"),
            ("turn_context", "environment", "轮次上下文"),
            ("recommended_plugins", "environment", "插件上下文"),
            ("skill", "environment", "技能上下文"),
            ("INSTRUCTIONS", "environment", "项目指令"),
            ("guardian_tool_descriptions", "instructions", "审查工具说明"),
            ("send_user_message_question_reply", "runtime", "交互问答记录"),
            ("turn_aborted", "runtime", "轮次中断记录"),
            ("user_action", "runtime", "用户操作记录"),
            ("in-app-browser-context", "page", "浏览器上下文"),
        ] {
            if !allow_project_envelope && tag == "INSTRUCTIONS" {
                continue;
            }
            if let Some((raw, _, rest)) = block(text, tag) {
                found = Some((
                    Context {
                        kind,
                        label,
                        summary: None,
                        text: raw,
                    },
                    rest.trim_start(),
                ));
                break;
            }
        }
        let Some((context, rest)) = found else { break };
        contexts.push(context);
        text = rest;
    }
    (contexts, text.trim())
}

fn push_text(
    role: &str,
    text: &str,
    ts: Option<&str>,
    cwd: Option<&str>,
    out: &mut Vec<Value>,
) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    match role {
        "developer" | "system" => {
            let label = if role == "system" {
                "系统指令"
            } else if text.starts_with("<app-context>") {
                "应用上下文"
            } else if text.starts_with("<codex_apps_open_page_instructions>") {
                "页面上下文说明"
            } else if text.starts_with("<codex_apps_client_time_context>") {
                "时间上下文"
            } else {
                "开发者指令"
            };
            out.push(Context { kind: "instructions", label, summary: None, text }.into_event(role, ts, cwd));
        }
        "user" | "assistant" => out.push(json!({"type":role,"timestamp":ts,"cwd":cwd,
            "message":{"role":role,"content":text}})),
        _ => {}
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextSource {
    AgentsMd,
    User,
    Other,
}

fn text_source(metadata: &Value, index: usize) -> TextSource {
    let origin = metadata["content_item_metadata"][index]
        .pointer("/provenance/type")
        .and_then(Value::as_str);
    let kind = metadata["content_item_kinds"][index].as_str();
    match (origin, kind) {
        (Some("user"), _) | (_, Some("user.text")) => TextSource::User,
        (Some("agents_md"), _) | (_, Some("agents_md.instructions")) => TextSource::AgentsMd,
        _ => TextSource::Other,
    }
}

fn extract_user_text(
    items: &[Value],
    metadata: &Value,
    ts: Option<&str>,
    cwd: Option<&str>,
    out: &mut Vec<Value>,
) -> String {
    let mut image_markup = Vec::new();
    for (index, parts) in items.windows(3).enumerate() {
        let opening = parts[0]["text"].as_str().unwrap_or_default().trim();
        if opening.strip_prefix("<image").is_some_and(|tag| {
            tag.starts_with([' ', '>']) && tag.ends_with('>') && !tag[..tag.len() - 1].contains('>')
        }) && matches!(parts[1]["type"].as_str(), Some("image" | "input_image"))
            && parts[2]["text"].as_str().is_some_and(|s| s.trim() == "</image>")
        {
            image_markup.extend([index, index + 2]);
        }
    }
    // 来源数组与原始 content 按下标对应。先区分来源，避免把同条消息里的真实提问并入指令。
    let parts: Vec<_> = items.iter().enumerate()
        .filter(|(i, part)| !image_markup.contains(i) && item_text(part).is_some())
        .map(|(i, part)| (text_source(metadata, i), part))
        .collect();
    let mut conversation = String::new();
    for group in parts.chunk_by(|a, b| a.0 == b.0) {
        let source = group[0].0;
        let content = group.iter().map(|(_, item)| *item);
        if source == TextSource::AgentsMd {
            for raw in content.filter_map(item_text).filter(|text| !text.trim().is_empty()) {
                out.push(project_instructions(raw).into_event("user", ts, cwd));
            }
            continue;
        }
        let joined;
        let text = match group {
            [(_, item)] => item_text(item).unwrap_or(""),
            _ => {
                joined = text_of_content(content);
                &joined
            }
        };
        let (contexts, request) = user_parts(text, source != TextSource::User);
        out.extend(contexts.into_iter().map(|c| c.into_event("user", ts, cwd)));
        if !request.is_empty() {
            if !conversation.is_empty() {
                conversation.push('\n');
            }
            conversation.push_str(request);
        }
    }
    conversation
}

pub(super) fn convert_message_content(
    payload: &Value,
    ts: Option<&str>,
    cwd: Option<&str>,
    at_side_chat_start: bool,
    out: &mut Vec<Value>,
) {
    let Some(role) = payload["role"].as_str() else { return };
    let Some(items) = payload["content"].as_array() else { return };
    let start = out.len();
    let text = if role == "user" {
        let metadata = &payload["internal_chat_message_metadata_passthrough"];
        if let Some(boundary) = side_chat_boundary(items, metadata, at_side_chat_start) {
            out.push(boundary.into_event(role, ts, cwd));
            return;
        }
        extract_user_text(items, metadata, ts, cwd, out)
    } else {
        text_of_content(items)
    };
    push_text(role, &text, ts, cwd, out);
    if !matches!(role, "user" | "assistant") {
        return;
    }
    let attachments: Vec<_> = items
        .iter()
        .filter(|item| crate::agents::context::is_attachment(item))
        .cloned()
        .collect();
    if attachments.is_empty() {
        return;
    }
    let mut content = Vec::new();
    if let Some(message) = out[start..]
        .last_mut()
        .filter(|event| event["type"] == role)
    {
        content.push(json!({"type":"text","text":message["message"]["content"].take()}));
        content.extend(attachments);
        message["message"]["content"] = json!(content);
    } else {
        out.push(json!({"type":role,"timestamp":ts,"cwd":cwd,"message":{"role":role,"content":attachments}}));
    }
}

pub(super) fn compaction(text: Option<&str>, ts: Option<&str>, cwd: Option<&str>) -> Value {
    let text = text.filter(|text| !text.trim().is_empty());
    json!({"type":"context","timestamp":ts,"cwd":cwd,
        "context":{"kind":"compaction","label":"压缩摘要","summary":"上下文已压缩"},
        "message":{"role":"system","content":text.unwrap_or("已记录上下文压缩")}})
}

pub(super) fn turn_aborted(reason: Option<&str>, error: Option<&str>) -> String {
    let status = match reason {
        Some("interrupted") => "轮次已中断",
        Some("replaced") => "轮次已被替换",
        _ => "轮次已终止",
    };
    error.filter(|s| !s.trim().is_empty())
        .map_or_else(|| status.to_owned(), |error| format!("{status}：{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_reserved_envelopes_are_context() {
        for text in [
            "请解释 <external_codex_apps_open_page>{\"page_id\":null}</external_codex_apps_open_page>",
            "```xml\n<external_codex_apps_open_page>{\"page_id\":null}</external_codex_apps_open_page>\n```",
            "<external_codex_apps_open_page>{\"page_id\":null}</external_codex_apps_open_page> 这是什么意思？",
            "<external_codex_apps_open_page>broken</external_codex_apps_open_page>",
            "<external_codex_apps_open_page>{\"page_id\":12}</external_codex_apps_open_page>",
            "<external_codex_apps_open_page>{\"page_id\":null,\"request\":\"keep this\"}</external_codex_apps_open_page>",
            "<environment_context>unclosed",
            "<environment_context_example>keep</environment_context_example>",
            "You are Codex. 请帮我解释这句提示词。",
            "帮我修改 AGENTS.md 的提交规范",
            "# AGENTS.md instructions\nCan you explain this heading?",
            "# AGENTS.md instructions format\n<INSTRUCTIONS>example</INSTRUCTIONS>",
            "# AGENTS.md instructions\n<INSTRUCTIONS>no closing tag",
            "```md\n# AGENTS.md instructions\n<INSTRUCTIONS>example</INSTRUCTIONS>\n```",
        ] {
            let (contexts, request) = user_parts(text, true);
            assert!(contexts.is_empty());
            assert_eq!(request, text);
        }
    }

    #[test]
    fn environment_prefix_keeps_the_request_and_original_context() {
        let text = "<environment_context>cwd</environment_context>\n<skill name=\"sample\">guide</skill>\n真正的问题";
        let (contexts, remaining) = user_parts(text, true);
        assert_eq!(remaining, "真正的问题");
        assert_eq!(contexts.len(), 2);
        assert_eq!(
            contexts[0].text,
            "<environment_context>cwd</environment_context>"
        );
        for heading in ["# AGENTS.md instructions", "# AGENTS.md instructions for /tmp/my project"] {
            let project = format!("{heading}\r\n\r\n<INSTRUCTIONS>rules</INSTRUCTIONS>");
            let mixed = format!("{project}\r\n<environment_context>cwd</environment_context>\nquestion");
            let (contexts, request) = user_parts(&mixed, true);
            assert_eq!(request, "question");
            assert_eq!(contexts.len(), 2);
            assert_eq!(contexts[0].text, project);
            assert_eq!(contexts[0].label, "项目指令");
            assert_eq!(contexts[1].label, "运行环境");
        }
        assert_eq!(
            user_parts("<environment_context>only environment</environment_context>", true).1,
            ""
        );
    }
}
