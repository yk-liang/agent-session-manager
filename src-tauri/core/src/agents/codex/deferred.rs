//! 展开工具卡片时才读取大块输入输出。令牌只引用已经读取过的日志行。
use super::*;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::os::unix::fs::MetadataExt;
use std::sync::{Mutex, OnceLock};

#[derive(Clone)]
struct Location {
    path: PathBuf,
    device: u64,
    inode: u64,
    /// 解压后的正文字节偏移；与压缩文件在磁盘上的长度无关。
    offset: u64,
    len: usize,
    hash: [u8; 32],
}
#[derive(Default)]
struct Locations {
    entries: HashMap<String, Location>,
    order: VecDeque<String>,
}
fn locations() -> &'static Mutex<Locations> {
    static STORE: OnceLock<Mutex<Locations>> = OnceLock::new();
    STORE.get_or_init(Mutex::default)
}
/// 一行可生成多个工具块（如命令的调用与结果）时共用一条位置记录，令牌以 `#下标` 区分块。
pub(super) fn register(path: &Path, identity: (u64, u64), offset: u64, line: &[u8]) -> String {
    let hash: [u8; 32] = Sha256::digest(line).into();
    let key = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(path, identity, offset, hash)).unwrap_or_default())
    );
    let mut state = locations().lock().unwrap_or_else(|e| e.into_inner());
    if !state.entries.contains_key(&key) {
        // 有界引用表不持有正文；旧令牌淘汰后可重新打开会话生成。
        while state.order.len() >= 32768 {
            if let Some(old) = state.order.pop_front() {
                state.entries.remove(&old);
            }
        }
        state.order.push_back(key.clone());
        state.entries.insert(
            key.clone(),
            Location {
                path: path.into(),
                device: identity.0,
                inode: identity.1,
                offset,
                len: line.len(),
                hash,
            },
        );
    }
    key
}
pub(super) fn read(token: &str) -> Option<Result<Value, String>> {
    let (key, block) = match token.split_once('#') {
        Some((key, block)) => (key, block.parse().ok()?),
        None => (token, 0),
    };
    (key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())).then(|| read_block(key, block))
}

fn read_block(key: &str, block: usize) -> Result<Value, String> {
    let location = locations()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .get(key)
        .cloned()
        .ok_or("内容引用已过期，请重新打开会话")?;
    let mut file = storage::Reader::open(&location.path)
        .map_err(|e| format!("无法读取工具内容：{e}"))?;
    let meta = file.metadata();
    // 允许 CLI 继续追加；原位改写、替换和截断必须重新验证。
    if (meta.dev(), meta.ino()) != (location.device, location.inode)
        || file
            .decoded_size_hint()
            .is_some_and(|size| location.offset.saturating_add(location.len as u64) > size)
    {
        return Err("会话文件已变化，请重新打开会话".into());
    }
    file.skip_prefix(location.offset)
        .map_err(|e| e.to_string())?;
    let mut bytes = vec![0; location.len];
    file.read_exact(&mut bytes).map_err(|e| e.to_string())?;
    if <[u8; 32]>::from(Sha256::digest(&bytes)) != location.hash {
        return Err("会话内容已变化，请重新打开会话".into());
    }
    let record: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let blocks = if record["type"] == "event_msg" {
        tools::blocks(&record["payload"]["item"], false)
    } else {
        let mut events = Vec::new();
        response::convert(&record["payload"], None, None, false, &mut events);
        events.iter().filter_map(|e| e.pointer("/message/content/0")).cloned().collect()
    };
    blocks.into_iter().nth(block).ok_or("工具内容不可用".into())
}
