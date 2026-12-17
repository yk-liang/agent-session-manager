//! 按会话压缩的正文缓存，只保存在内存，容量按压缩后的字节数计。

use super::document::Document;
use super::{Scope, SessionRef};
use crate::agents::catalog_cache::{revisions, Revision};
use crate::agents::SessionMeta;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct DocumentKey {
    pub scope: Scope,
    pub session: SessionRef,
}

/// 会话全部源文件的路径与版本，SQLite 同时包含 WAL。
#[derive(Clone, PartialEq, Eq)]
pub(super) struct SourceVersion {
    files: Vec<PathBuf>,
    revisions: Vec<Revision>,
}

impl SourceVersion {
    /// 没有源文件或无法确认版本时返回 None，这类会话每次重新读取。
    pub fn of(meta: &SessionMeta) -> Option<Self> {
        let revisions = revisions(&meta.source_files).filter(|revisions| !revisions.is_empty())?;
        Some(Self { files: meta.source_files.clone(), revisions })
    }
}

/// 预热应对一条会话做的事。
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Upkeep {
    Nothing,
    Build,
    Rebuild,
}

struct Entry {
    version: SourceVersion,
    document: Arc<Document>,
    round: u64,
}

pub(super) struct DocumentCache {
    entries: HashMap<DocumentKey, Entry>,
    /// 预热读过却没能缓存的会话及读取前的版本（读取期间变化、读取失败或放不下）。
    /// 同版本不再预热，版本变化后走限速重建；成功缓存或会话移出目录时清除。
    /// 缓存超过 7/8 时，`entries` 里没有记录的会话，即使版本变了、有失败记录，也不预热。
    skipped: HashMap<DocumentKey, SourceVersion>,
    bytes: usize,
    limit: usize,
    round: u64,
}

impl DocumentCache {
    pub fn new(limit: usize) -> Self {
        Self { entries: HashMap::new(), skipped: HashMap::new(), bytes: 0, limit, round: 0 }
    }

    /// 开始一轮搜索。本轮范围内的缓存不会被淘汰，范围超出容量时保留已有部分，而不是逐个替换。
    pub fn begin_round<'a>(&mut self, keys: impl Iterator<Item = &'a DocumentKey>) {
        self.round += 1;
        for key in keys {
            if let Some(entry) = self.entries.get_mut(key) {
                entry.round = self.round;
            }
        }
    }

    pub fn get(&self, key: &DocumentKey, version: &SourceVersion) -> Option<Arc<Document>> {
        let entry = self.entries.get(key).filter(|entry| entry.version == *version)?;
        Some(entry.document.clone())
    }

    /// 不论版本是否仍有效，返回当前存放的文档。
    pub fn document(&self, key: &DocumentKey) -> Option<Arc<Document>> {
        self.entries.get(key).map(|entry| entry.document.clone())
    }

    /// 接近上限时只重建 `entries` 里已有记录的会话：替换旧正文占用基本不变，新增一份则净增占用。
    pub fn upkeep(&self, key: &DocumentKey, version: &SourceVersion) -> Upkeep {
        let cached = self.entries.get(key).map(|entry| &entry.version);
        if cached.is_none() && self.bytes >= self.limit / 8 * 7 {
            return Upkeep::Nothing;
        }
        // 重建失败时旧正文可能仍在缓存中，同一失败版本无需再次预热。
        let skipped = self.skipped.get(key);
        if skipped == Some(version) || cached == Some(version) {
            Upkeep::Nothing
        } else if skipped.is_some() || cached.is_some() {
            Upkeep::Rebuild
        } else {
            Upkeep::Build
        }
    }

    /// 存入搜索读到的正文，空间不足时淘汰本轮范围之外最久未用的缓存。
    pub fn insert(&mut self, key: DocumentKey, version: SourceVersion, document: Document) {
        self.remove(&key);
        let size = document.size();
        while size <= self.limit && !self.fits(size) {
            let idle = self.entries.iter()
                .filter(|(_, entry)| entry.round < self.round)
                .min_by_key(|(_, entry)| entry.round)
                .map(|(key, _)| key.clone());
            let Some(idle) = idle else { return };
            self.remove(&idle);
        }
        // 超过总预算的会话放不下，本次搜索仍使用已读到的正文。
        if self.fits(size) {
            self.store(key, version, document);
        }
    }

    /// 前台可能已在预热期间更新缓存，迟到的正文和失败记录都不能覆盖前台结果。
    pub fn finish_warmup(
        &mut self,
        previous: Option<&Arc<Document>>,
        key: DocumentKey,
        version: SourceVersion,
        document: Option<Document>,
    ) {
        let current = self.entries.get(&key).map(|entry| &entry.document);
        if current.map(Arc::as_ptr) != previous.map(Arc::as_ptr) {
            return;
        }
        if let Some(document) = document {
            self.remove(&key);
            if self.fits(document.size()) {
                self.store(key, version, document);
                return;
            }
        }
        // 只跳过读取前的版本，读取期间产生的新版本仍需重建。
        self.skipped.insert(key, version);
    }

    /// 调用方须先确认 `fits`。
    fn store(&mut self, key: DocumentKey, version: SourceVersion, document: Document) {
        self.bytes += document.size();
        self.skipped.remove(&key);
        self.entries.insert(key, Entry { version, document: Arc::new(document), round: self.round });
    }

    pub fn retain(&mut self, keep: impl Fn(&DocumentKey) -> bool) {
        self.entries.retain(|key, _| keep(key));
        self.skipped.retain(|key, _| keep(key));
        self.bytes = self.entries.values().map(|entry| entry.document.size()).sum();
    }

    fn fits(&self, size: usize) -> bool {
        size <= self.limit - self.bytes
    }

    fn remove(&mut self, key: &DocumentKey) {
        if let Some(entry) = self.entries.remove(key) {
            self.bytes -= entry.document.size();
        }
    }

    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    #[cfg(test)]
    pub fn skipped(&self) -> usize {
        self.skipped.len()
    }
}
