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
#[derive(PartialEq, Eq)]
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
    bytes: usize,
    limit: usize,
    round: u64,
}

impl DocumentCache {
    pub fn new(limit: usize) -> Self {
        Self { entries: HashMap::new(), bytes: 0, limit, round: 0 }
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

    /// 接近上限时不再预热新会话，避免反复读取放不下的正文。
    pub fn upkeep(&self, key: &DocumentKey, version: &SourceVersion) -> Upkeep {
        match self.entries.get(key) {
            Some(entry) if entry.version == *version => Upkeep::Nothing,
            Some(_) => Upkeep::Rebuild,
            None if self.bytes >= self.limit / 8 * 7 => Upkeep::Nothing,
            None => Upkeep::Build,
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
        self.store(key, version, document);
    }

    /// 存入预热结果。构建期间搜索可能已写入更新的正文，此时放弃较早的结果；预热不淘汰其他缓存。
    pub fn replace_if_unchanged(
        &mut self,
        previous: Option<&Arc<Document>>,
        key: DocumentKey,
        version: SourceVersion,
        document: Document,
    ) {
        let current = self.entries.get(&key).map(|entry| &entry.document);
        if current.map(Arc::as_ptr) == previous.map(Arc::as_ptr) {
            self.remove(&key);
            self.store(key, version, document);
        }
    }

    fn store(&mut self, key: DocumentKey, version: SourceVersion, document: Document) {
        if self.fits(document.size()) {
            self.bytes += document.size();
            self.entries.insert(key, Entry { version, document: Arc::new(document), round: self.round });
        }
    }

    pub fn retain(&mut self, keep: impl Fn(&DocumentKey) -> bool) {
        self.entries.retain(|key, _| keep(key));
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
}
