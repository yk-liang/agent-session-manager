//! asm-remote 的 stdio JSON-lines 协议。
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PROTOCOL_VERSION: u32 = 1;

/// 远端助手输出的第一条消息；客户端凭 `asm` 协议号从 shell 横幅中识别它。
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Handshake {
    pub asm: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing_digest: Option<String>,
}

/// 不带 id 的请求是通知，服务端不回包。
#[derive(Serialize, Deserialize)]
pub struct Request {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub enum ServerMessage {
    ResponseError { id: u64, error: String },
    Progress { id: u64, progress: Value },
    ResponseResult { id: u64, result: Value },
    Event { event: String, payload: Value },
}
