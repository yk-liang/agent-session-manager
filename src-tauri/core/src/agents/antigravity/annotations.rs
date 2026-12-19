//! 只读解析 Antigravity 的 `annotations/<session_id>.pbtxt`，提取用户归档状态。
use crate::agents::{diagnostics, read_dir_warned};
use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub(super) const DIR: &str = "annotations";
const EXTENSION: &str = ".pbtxt";

pub(super) fn dir(conversations_root: &Path) -> PathBuf {
    if conversations_root.ends_with("conversations") {
        if let Some(parent) = conversations_root.parent() {
            return parent.join(DIR);
        }
    }
    conversations_root.join(DIR)
}

pub(super) fn path(conversations_root: &Path, session_id: &str) -> PathBuf {
    dir(conversations_root).join(format!("{session_id}{EXTENSION}"))
}

pub(super) fn read_dir(conversations_root: &Path, warnings: &mut Vec<String>) -> HashMap<String, bool> {
    let root = dir(conversations_root);
    match fs::metadata(&root) {
        Err(error) if error.kind() == ErrorKind::NotFound => return HashMap::new(),
        _ => {}
    }
    let mut archived = HashMap::new();
    for entry in read_dir_warned(&root, warnings) {
        let name = entry.file_name();
        let Some(stem) = name.to_str().and_then(|name| name.strip_suffix(EXTENSION)) else {
            continue;
        };
        if stem.is_empty() {
            continue;
        }
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_file() => {}
            Ok(_) => continue,
            Err(error) => {
                warnings.push(diagnostics::io("catalog", "file_type", &path, &error));
                continue;
            }
        }
        match fs::read_to_string(&path) {
            Ok(content) => {
                archived.insert(stem.to_owned(), parse_archived(&content));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => warnings.push(diagnostics::io("catalog", "read", &path, &error)),
        }
    }
    archived
}

pub(super) fn read_one(
    conversations_root: &Path,
    session_id: &str,
    warnings: &mut Vec<String>,
) -> Option<bool> {
    if session_id.is_empty()
        || session_id == "."
        || session_id == ".."
        || session_id.contains(['/', '\\'])
    {
        return None;
    }
    let path = path(conversations_root, session_id);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return None,
        Err(error) if error.kind() == ErrorKind::NotFound => return None,
        Err(error) => {
            warnings.push(diagnostics::io("read_session", "file_type", &path, &error));
            return None;
        }
    }
    match fs::read_to_string(&path) {
        Ok(content) => Some(parse_archived(&content)),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => {
            warnings.push(diagnostics::io("read_session", "read", &path, &error));
            None
        }
    }
}

/// 解析 Protobuf 文本格式（pbtxt）顶层 `archived` 布尔字段。
/// 跳过字符串字面量、注释和嵌套块，避免标题或子字段里的同名文本误判。
pub(super) fn parse_archived(text: &str) -> bool {
    let mut cursor = Cursor::new(text.as_bytes());
    let mut archived = false;
    while !cursor.eof() {
        cursor.skip_ws_comments_and_separators();
        if cursor.eof() {
            break;
        }
        let Some(field) = cursor.read_field_name() else {
            cursor.bump();
            continue;
        };
        cursor.skip_ws_and_comments();
        let has_colon = cursor.eat(b':');
        cursor.skip_ws_and_comments();
        match cursor.peek() {
            Some(b'{') => cursor.skip_balanced(b'{', b'}'),
            Some(b'<') => cursor.skip_balanced(b'<', b'>'),
            Some(b'[') => cursor.skip_balanced(b'[', b']'),
            Some(b'"' | b'\'') => cursor.skip_strings(),
            Some(_) if has_colon => {
                let value = cursor.read_scalar();
                if field == "archived" {
                    match value {
                        "true" | "True" | "t" | "1" => archived = true,
                        "false" | "False" | "f" | "0" => archived = false,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    archived
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.pos += 1;
        Some(byte)
    }

    fn eat(&mut self, expected: u8) -> bool {
        if self.peek() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            while self.peek().is_some_and(|b| b.is_ascii_whitespace()) {
                self.pos += 1;
            }
            if self.peek() == Some(b'#') {
                while let Some(byte) = self.bump() {
                    if byte == b'\n' {
                        break;
                    }
                }
                continue;
            }
            break;
        }
    }

    fn skip_ws_comments_and_separators(&mut self) {
        loop {
            self.skip_ws_and_comments();
            if matches!(self.peek(), Some(b',' | b';')) {
                self.pos += 1;
                continue;
            }
            break;
        }
    }

    fn read_field_name(&mut self) -> Option<&'a str> {
        let start = self.pos;
        if self.peek() == Some(b'[') {
            self.skip_balanced(b'[', b']');
            return std::str::from_utf8(&self.bytes[start..self.pos]).ok();
        }
        while self.peek().is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_') {
            self.pos += 1;
        }
        (self.pos > start).then(|| std::str::from_utf8(&self.bytes[start..self.pos]).unwrap_or_default())
    }

    fn read_scalar(&mut self) -> &'a str {
        let start = self.pos;
        while let Some(byte) = self.peek() {
            if byte.is_ascii_whitespace() || matches!(byte, b',' | b';' | b'#' | b'}' | b'>' | b']') {
                break;
            }
            self.pos += 1;
        }
        std::str::from_utf8(&self.bytes[start..self.pos]).unwrap_or_default()
    }

    fn skip_string(&mut self) {
        let Some(quote @ (b'"' | b'\'')) = self.bump() else {
            return;
        };
        while let Some(byte) = self.bump() {
            if byte == b'\\' {
                self.bump();
            } else if byte == quote {
                break;
            }
        }
    }

    fn skip_strings(&mut self) {
        while matches!(self.peek(), Some(b'"' | b'\'')) {
            self.skip_string();
            self.skip_ws_and_comments();
        }
    }

    fn skip_balanced(&mut self, open: u8, close: u8) {
        if !self.eat(open) {
            return;
        }
        let mut depth = 1usize;
        while let Some(byte) = self.peek() {
            match byte {
                b'"' | b'\'' => self.skip_string(),
                b'#' => self.skip_ws_and_comments(),
                b if b == open => {
                    depth += 1;
                    self.pos += 1;
                }
                b if b == close => {
                    depth -= 1;
                    self.pos += 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => self.pos += 1,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_top_level_archived_without_string_or_nested_false_positives() {
        assert!(parse_archived(
            r#"title:"Merge And Clean Branches"  archived:true  archival_status_timestamp:{seconds:1796716191  nanos:409690000}"#
        ));
        assert!(!parse_archived(
            r#"title:"Add Branch Icon For Side Chat"  last_user_view_time:{seconds:1796727326  nanos:363000000}"#
        ));
        assert!(!parse_archived(
            r#"title:"fix \"archived:true\" in title"  side_question_titles:{key:"k" value:"archived:true"}  nested:{archived:true}"#
        ));
        assert!(!parse_archived("# archived:true\ntitle: \"normal\""));
        assert!(!parse_archived("archived: true\narchived: false"));
        assert!(parse_archived("title: \"quote \\\" still string\" archived: 1"));
        assert!(parse_archived("tags: [\"a\", \"archived:true\"]\narchived: True"));
        assert!(!parse_archived("extra < archived: true >"));
    }

    #[test]
    fn resolves_annotations_dir_for_nested_and_flat_roots() {
        assert_eq!(
            dir(Path::new("/tmp/.gemini/antigravity/conversations")),
            PathBuf::from("/tmp/.gemini/antigravity/annotations")
        );
        assert_eq!(
            dir(Path::new("/tmp/custom-root")),
            PathBuf::from("/tmp/custom-root/annotations")
        );
    }
}
