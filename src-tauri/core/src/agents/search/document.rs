//! 会话的可见正文。折叠文本、原文、事件 ID 和消息位置依次连成一段再压缩；
//! 匹配直接在折叠文本上进行，命中后才解读消息位置并生成片段。

use super::{SearchHit, SessionRef};
use memchr::memmem::Finder;
use serde_json::Value;
use std::ops::Range;
use zstd::bulk::{Compressor, Decompressor};

const COMPRESSION_LEVEL: i32 = 1;
const ROLES: [&str; 3] = ["user", "assistant", "agent"];
const FIELD_BYTES: usize = 8;
/// 事件下标、角色，以及折叠文本、原文和事件 ID 的长度。
const LOCATION_BYTES: usize = 5 * FIELD_BYTES;

/// 各分段的起点。折叠文本始终在开头，与原文相同时两者共用一段。
#[derive(Clone, Copy, Default)]
struct Layout {
    folded_len: usize,
    text: usize,
    ids: usize,
    locations: usize,
    len: usize,
}

struct Message {
    event_index: usize,
    role: &'static str,
    folded: Range<usize>,
    text: Range<usize>,
    id: Range<usize>,
}

pub(super) struct Document {
    packed: Box<[u8]>,
    layout: Layout,
}

impl Document {
    pub fn size(&self) -> usize {
        self.packed.len()
    }
}

/// 每次展开一个会话的正文；zstd 上下文和缓冲在整轮搜索或预热中复用。
pub(super) struct DocumentReader {
    compressor: Compressor<'static>,
    decompressor: Decompressor<'static>,
    body: Vec<u8>,
    layout: Layout,
}

impl DocumentReader {
    pub fn new() -> Result<Self, String> {
        let codec = Compressor::new(COMPRESSION_LEVEL)
            .and_then(|compressor| Ok((compressor, Decompressor::new()?)));
        let (compressor, decompressor) = codec.map_err(|error| format!("无法初始化正文搜索：{error}"))?;
        Ok(Self { compressor, decompressor, body: Vec::new(), layout: Layout::default() })
    }

    pub fn index(&mut self, events: &[Value]) {
        let (mut folded, mut text, mut ids) = (String::new(), String::new(), String::new());
        let mut locations = Vec::new();
        for (event_index, event) in events.iter().enumerate() {
            let Some(role) = ROLES.iter().position(|role| event["type"] == *role) else {
                continue;
            };
            if event["type"] == "user" && event["isMeta"] == true {
                continue;
            }
            let id = event["uuid"].as_str().unwrap_or_default();
            for visible in visible_texts(&event["message"]["content"]) {
                let folded_start = folded.len();
                folded.extend(fold_case(visible));
                text.push_str(visible);
                ids.push_str(id);
                for field in [event_index, role, folded.len() - folded_start, visible.len(), id.len()] {
                    locations.extend_from_slice(&(field as u64).to_le_bytes());
                }
            }
        }

        self.body.clear();
        let mut section = |bytes: &[u8]| {
            let start = self.body.len();
            self.body.extend_from_slice(bytes);
            start
        };
        section(folded.as_bytes());
        let text = if folded == text { 0 } else { section(text.as_bytes()) };
        let ids = section(ids.as_bytes());
        let locations = section(&locations);
        self.layout = Layout { folded_len: folded.len(), text, ids, locations, len: self.body.len() };
    }

    pub fn pack(&mut self) -> Result<Document, String> {
        let packed = self.compressor.compress(&self.body)
            .map_err(|error| format!("无法压缩会话正文：{error}"))?;
        Ok(Document { packed: packed.into_boxed_slice(), layout: self.layout })
    }

    pub fn unpack(&mut self, document: &Document) -> Result<(), String> {
        self.body.clear();
        self.body.reserve(document.layout.len);
        self.decompressor.decompress_to_buffer(&document.packed, &mut self.body)
            .map_err(|error| format!("无法解压会话正文：{error}"))?;
        self.layout = document.layout;
        Ok(())
    }

    /// 释放正文缓冲，常驻的预热线程不长期占用最大会话的内存。
    pub fn release(&mut self) {
        self.body = Vec::new();
        self.layout = Layout::default();
    }

    /// 首条匹配的消息，片段取自原文。
    pub fn find(&self, session: &SessionRef, needle: &Finder<'_>) -> Option<SearchHit> {
        let folded = &self.body[..self.layout.folded_len];
        let mut messages = self.messages();
        let mut message = messages.next()?;
        let mut from = 0;
        loop {
            let start = from + needle.find(&folded[from..])?;
            let end = start + needle.needle().len();
            while message.folded.end <= start {
                message = messages.next()?;
            }
            // 各消息首尾相连，跨越两条消息的匹配无效。
            if end <= message.folded.end {
                let text = self.text(message.text);
                let (start, end) = source_range(text, start - message.folded.start, end - message.folded.start);
                return Some(SearchHit {
                    session: session.clone(),
                    event_index: message.event_index,
                    event_id: (!message.id.is_empty()).then(|| self.text(message.id).to_owned()),
                    role: message.role,
                    snippet: snippet(text, start, end),
                });
            }
            from = start + 1;
        }
    }

    fn messages(&self) -> impl Iterator<Item = Message> + '_ {
        let Layout { text, ids, locations, .. } = self.layout;
        let mut ends = [0, text, ids];
        self.body[locations..].chunks_exact(LOCATION_BYTES).map(move |location| {
            let field = |index: usize| {
                let bytes: [u8; FIELD_BYTES] = location[index * FIELD_BYTES..][..FIELD_BYTES].try_into().unwrap();
                u64::from_le_bytes(bytes) as usize
            };
            let [folded, text, id] = [0, 1, 2].map(|section| {
                let start = ends[section];
                ends[section] += field(section + 2);
                start..ends[section]
            });
            Message { event_index: field(0), role: ROLES[field(1)], folded, text, id }
        })
    }

    fn text(&self, range: Range<usize>) -> &str {
        std::str::from_utf8(&self.body[range]).expect("indexed sections hold UTF-8 text")
    }
}

/// 逐字符折叠大小写，结果不受相邻字符影响。
pub(super) fn fold_case(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars().flat_map(char::to_lowercase)
}

fn visible_texts(content: &Value) -> impl Iterator<Item = &str> {
    let texts: Vec<&str> = match content {
        Value::String(text) => vec![text],
        Value::Array(parts) => parts
            .iter()
            .filter(|part| part["type"] == "text")
            .filter_map(|part| part["text"].as_str())
            .collect(),
        _ => Vec::new(),
    };
    texts.into_iter().map(str::trim).filter(|text| !text.is_empty())
}

/// 折叠后的 UTF-8 下标映射回原文，兼容大小写转换改变长度的字符及 emoji。
fn source_range(text: &str, start: usize, end: usize) -> (usize, usize) {
    let mut folded = 0;
    let mut original_start = None;
    for (offset, ch) in text.char_indices() {
        folded += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        if original_start.is_none() && start < folded {
            original_start = Some(offset);
        }
        if end <= folded {
            return (original_start.unwrap_or(offset), offset + ch.len_utf8());
        }
    }
    (original_start.unwrap_or(0), text.len())
}

fn snippet(text: &str, start: usize, end: usize) -> String {
    let begin = text[..start]
        .char_indices()
        .rev()
        .nth(12)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let finish = text[end..]
        .char_indices()
        .nth(60)
        .map(|(i, _)| end + i)
        .unwrap_or(text.len());
    format!(
        "{}{}{}",
        if begin > 0 { "…" } else { "" },
        &text[begin..finish],
        if finish < text.len() { "…" } else { "" }
    )
}
