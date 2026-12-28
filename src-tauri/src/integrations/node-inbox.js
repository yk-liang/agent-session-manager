import { randomUUID } from 'node:crypto';
import { renameSync, rmSync, writeFileSync } from 'node:fs';

const inbox = __ASM_INBOX__;

/** 计量失败不影响当前会话，仅以返回值告知是否写入成功。 */
function enqueue(record) {
  const path = `${inbox}/${randomUUID()}`;
  try {
    writeFileSync(`${path}.tmp`, JSON.stringify(record), { flag: 'wx', mode: 0o600 });
    renameSync(`${path}.tmp`, `${path}.json`);
    return true;
  } catch (error) {
    // EEXIST 表示临时文件不是本次创建的，不能删除。
    if (error.code !== 'EEXIST') {
      try { rmSync(`${path}.tmp`, { force: true }); } catch {}
    }
    return false;
  }
}

function pickNumbers(source, keys) {
  return Object.fromEntries(keys
    .map(key => [key, source?.[key]])
    .filter(([, value]) => Number.isFinite(value) && value >= 0));
}

function firstText(...values) {
  return values.find(value => typeof value === 'string' && value.trim());
}
