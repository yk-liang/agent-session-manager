const tokenKeys = ['input', 'output', 'cacheRead', 'cacheWrite', 'cacheWrite1h', 'totalTokens', 'reasoning'];

function usageSource(entry) {
  if (entry.type === 'message') {
    return ['assistant', 'toolResult'].includes(entry.message?.role) ? entry.message : undefined;
  }
  return ['usage', 'compaction', 'branch_summary'].includes(entry.type) ? entry : undefined;
}

function toRecord(entry, session, current) {
  const source = usageSource(entry);
  const usage = pickNumbers(source?.usage, tokenKeys);
  const id = firstText(source?.responseId, entry.id);
  if (!id || !Object.keys(usage).length) return;

  const provider = firstText(source.provider, entry.provider, current?.provider);
  const failed = source.role === 'assistant' && ['error', 'aborted'].includes(source.stopReason);
  return {
    v: 1,
    session,
    id,
    model: firstText(source.responseModel, source.modelId, source.model, current?.id) ?? 'unknown',
    at: new Date(source.timestamp ?? entry.timestamp).getTime() || Date.now(),
    usage,
    ...(failed && { failed }),
    ...(provider && { provider }),
  };
}

export default function (pi) {
  let session;
  let offset = 0;

  // 会话启动时已有的条目来自恢复、分叉或重载，不属于本次新增请求。
  const start = (_event, { sessionManager }) => {
    if (sessionManager.getSessionFile()) return;
    session = sessionManager.getSessionId();
    offset = sessionManager.getEntries().length;
  };

  const collect = (event, ctx) => {
    try {
      const { sessionManager } = ctx;
      if (sessionManager.getSessionFile()) return;
      const id = sessionManager.getSessionId();
      if (id !== session) return start(event, ctx);
      const entries = sessionManager.getEntries();
      // 写入成功后才前移，失败的条目留待下次事件重试。
      for (; offset < entries.length; offset++) {
        const record = toRecord(entries[offset], id, ctx.model);
        if (record && !enqueue(record)) return;
      }
    } catch {
      // 计量失败不影响当前会话。
    }
  };

  pi.on('session_start', start);
  for (const event of ['turn_end', 'session_compact', 'session_tree', 'session_shutdown']) {
    pi.on(event, collect);
  }
}
