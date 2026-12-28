const eventTypes = [
  'session.step.started', 'session.step.ended', 'session.step.failed',
  'session.text.ended', 'session.reasoning.ended', 'session.tool.called',
];

async function collect(ctx, signal) {
  const steps = new Map();
  for await (const { type, data } of ctx.event.subscribe({ types: eventTypes, signal })) {
    if (!eventTypes.includes(type)) continue;
    const session = firstText(data?.sessionID);
    const id = firstText(data?.assistantMessageID);
    if (!session || !id) continue;
    const key = `${session}:${id}`;
    if (type === 'session.step.started') {
      steps.set(key, {
        model: firstText(data.model?.id),
        provider: firstText(data.model?.providerID),
        at: Date.now(),
      });
      continue;
    }

    const step = steps.get(key);
    // Claude 会自行保存这类请求，后端凭原生会话 ID 去重。
    if (step?.provider === 'claude-agent') step.nativeSession ??= firstText(data.native?.sessionID);
    if (!type.startsWith('session.step.')) continue;

    steps.delete(key);
    const usage = pickNumbers(data.tokens, ['input', 'output', 'reasoning', 'total']);
    if (!Object.keys(usage).length) continue;
    const cache = pickNumbers(data.tokens.cache, ['read', 'write']);
    if (Object.keys(cache).length) usage.cache = cache;
    enqueue({
      v: 1,
      session,
      id,
      model: step?.model ?? 'unknown',
      at: step?.at ?? Date.now(),
      usage,
      ...(type === 'session.step.failed' && { failed: true }),
      ...(step?.provider && { provider: step.provider }),
      ...(step?.nativeSession && { nativeSession: step.nativeSession }),
    });
  }
}

export default {
  id: 'asm-ephemeral',
  setup(ctx) {
    if (process.env.OPENCODE_DB !== ':memory:') return;
    const controller = new AbortController();
    // 后台订阅，不能阻塞插件初始化。
    collect(ctx, controller.signal).catch(() => {});
    return () => controller.abort();
  },
};
