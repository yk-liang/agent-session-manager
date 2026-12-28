const inbox = __ASM_INBOX__;
const tokenKeys = ['input_tokens', 'output_tokens', 'cache_read_input_tokens', 'cache_creation_input_tokens'];

export function register(on) {
  let persistedPath;

  on('turn.step', async function* ($, e, next) {
    const result = yield* next(e);
    try {
      const usage = Object.fromEntries(tokenKeys
        .map(key => [key, result?.usage?.[key]])
        .filter(([, value]) => Number.isFinite(value) && value >= 0));
      if (!Object.keys(usage).length) return result;

      const { transcriptPath, isHosted, isWorkspaceRemote } = await $.session.info();
      if (isHosted || isWorkspaceRemote || typeof transcriptPath !== 'string') return result;
      const session = await $.session.id();
      const at = await $.clock.now();

      // 不持久化时仍可能返回路径，只有文件确实不存在才采集；见过的文件即使随后被删除也不重计。
      if (transcriptPath) {
        if (transcriptPath === persistedPath) return result;
        try {
          await $.fs.stat(transcriptPath);
          persistedPath = transcriptPath;
          return result;
        } catch (error) {
          if (!String(error).endsWith('failed: ENOENT')) return result;
        }
      }

      const id = [e.turnId, e.agentId ?? '', e.index].join(':');
      const path = `${inbox}/${`${session}-${id}`.replace(/[^\w-]/g, '_')}`;
      await $.fs.write(`${path}.tmp`, JSON.stringify({
        v: 1, session, id, model: result.usage.model || 'unknown', at, usage,
      }));
      await $.fs.rename(`${path}.tmp`, `${path}.json`);
    } catch {
      // 计量失败不影响当前会话。
    }
    return result;
  });
}
