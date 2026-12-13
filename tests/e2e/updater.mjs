import assert from 'node:assert/strict';
import { chromium, webkit } from 'playwright';
import { baseURL, engine } from '../helpers/browser.mjs';
import { configFixtures, configMockBootstrap } from '../fixtures/config.mjs';

const browser = engine === 'webkit' ? await webkit.launch() : await chromium.launch({ channel: 'chrome' });
try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 860 } });
  page.setDefaultTimeout(5000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));

  await page.addInitScript(configMockBootstrap, configFixtures);
  await page.addInitScript(() => {
    window.isTauri = true;
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
    const oldInvoke = window.__TAURI_INTERNALS__?.invoke;
    const callbacks = new Map();
    const listeners = new Map();
    let id = 0;

    const emit = (name, payload) => {
      for (const [eventId, { event, handler }] of listeners) {
        if (event === name) callbacks.get(handler)({ event, id: eventId, payload });
      }
    };

    const makeInfo = version => ({
      currentVersion: '0.1.41',
      version,
      pubDate: '2026-12-11T10:00:00Z',
      notes: `## v${version}\n\n- 支持应用内自动更新\n- ![示例图](https://csp-test.invalid/release.png)\n- [查看详情](https://github.com/yk-liang/agent-session-manager/releases/tag/v${version})`,
      releaseUrl: `https://github.com/yk-liang/agent-session-manager/releases/tag/v${version}`,
    });

    let seq = 0;
    const stamp = next => ({ ...next, seq: next.seq ?? ++seq });

    const state = window.__UPDATE_TEST__ = {
      status: { seq: 0, currentVersion: '0.1.41', phase: 'idle' },
      remoteVersion: '0.1.42',
      failCheck: false,
      pendingRejectCheck: null,
      eligibility: { canInAppUpdate: true, reason: 'writable', appPath: '/Applications/Agent Session Manager.app', message: null },
      checkCalls: [],
      downloadCalls: 0,
      cancelCalls: 0,
      installCalls: [],
      relaunchCalls: [],
      openedUrls: [],
      currentSeq: () => seq,
      emitState: next => {
        const stamped = stamp(next);
        state.status = stamped;
        emit('app-update-state', stamped);
        return stamped;
      },
      emitRawState: payload => {
        emit('app-update-state', payload);
      },
      triggerMenuCheck: () => emit('app-update-check-requested', null),
      triggerSettings: () => emit('app-settings-requested', null),
      pushAvailable: (version = state.remoteVersion, eligibility = state.eligibility) => {
        state.remoteVersion = version;
        state.eligibility = eligibility;
        state.emitState({ currentVersion: '0.1.41', phase: 'available', info: makeInfo(version), eligibility });
      },
      pushProgress: (downloadedBytes, totalBytes) => {
        state.emitState({ currentVersion: '0.1.41', phase: 'downloading', info: makeInfo(state.remoteVersion), downloadedBytes, totalBytes });
      },
      pushReady: () => {
        state.emitState({ currentVersion: '0.1.41', phase: 'readyToInstall', info: makeInfo(state.remoteVersion) });
      },
      pushDownloadError: () => {
        const info = makeInfo(state.remoteVersion);
        state.emitState({
          currentVersion: '0.1.41',
          phase: 'error',
          manual: true,
          stage: 'download',
          message: '下载更新包失败，原有应用未受影响。',
          info,
          releaseUrl: info.releaseUrl,
          readyInfo: null,
        });
      },
      pushInstalledPendingRestart: () => {
        state.emitState({
          currentVersion: '0.1.41',
          phase: 'installedPendingRestart',
          info: makeInfo(state.remoteVersion),
          message: '新版本已完成替换安装，但自动重启失败。',
        });
      },
    };

    const session = {
      sessionId: 'updater-fixture', projectDir: 'fixture', cwd: '/tmp/fixture', title: '测试会话',
      realUserCount: 1, userCount: 1, assistantTextCount: 1, assistantCount: 1, hasTranscript: true,
    };

    window.__TAURI_INTERNALS__ = {
      transformCallback: callback => { callbacks.set(++id, callback); return id; },
      invoke: async (command, args = {}) => {
        switch (command) {
          case 'plugin:event|listen': listeners.set(++id, args); return id;
          case 'plugin:event|unlisten': listeners.delete(args.eventId); return null;
          case 'plugin:opener|open_url': state.openedUrls.push(args.url); return null;
          case 'list_agents': return [{ id: 'qoder', displayName: 'Qoder', installed: true, supportsFork: true, deletePolicy: 'trash' }];
          case 'catalog': return { sessions: [session], projects: [], warnings: [] };
          case 'read_session': return { meta: session, events: [{ type: 'user', message: { content: 'Hello' } }] };
          case 'terminal_options': return { available: ['terminal'], automatic: 'terminal' };
          case 'get_update_state': return state.status;
          case 'check_for_update': {
            state.checkCalls.push(Boolean(args.manual));
            if (state.pendingRejectCheck === 'defer') {
              return new Promise((_, reject) => {
                state.pendingRejectCheck = () => reject(new Error('stale IPC check rejection'));
              });
            }
            if (state.failCheck) {
              const readyInfo = state.status.phase === 'readyToInstall' ? state.status.info : null;
              return state.emitState({
                currentVersion: '0.1.41',
                phase: 'error',
                manual: Boolean(args.manual),
                stage: 'check',
                message: '无法连接 GitHub 获取更新信息。',
                info: null,
                releaseUrl: 'https://github.com/yk-liang/agent-session-manager/releases/latest',
                readyInfo,
              });
            }
            if (!state.remoteVersion) {
              return state.emitState({ currentVersion: '0.1.41', phase: args.manual ? 'upToDate' : 'idle', manual: Boolean(args.manual) });
            }
            return state.emitState({
              currentVersion: '0.1.41',
              phase: 'available',
              info: makeInfo(state.remoteVersion),
              eligibility: state.eligibility,
            });
          }
          case 'download_update': {
            state.downloadCalls++;
            return state.emitState({
              currentVersion: '0.1.41',
              phase: 'downloading',
              info: makeInfo(state.remoteVersion),
              downloadedBytes: 0,
              totalBytes: 1000,
            });
          }
          case 'cancel_update_download': {
            state.cancelCalls++;
            return state.emitState({
              currentVersion: '0.1.41',
              phase: 'available',
              info: makeInfo(state.remoteVersion),
              eligibility: state.eligibility,
            });
          }
          case 'install_and_restart_update': {
            state.installCalls.push(Boolean(args.discardConfigDraft));
            state.emitState({ currentVersion: '0.1.41', phase: 'installing', info: makeInfo(state.remoteVersion), stage: 'replacing' });
            return null;
          }
          case 'relaunch_installed_update': {
            state.relaunchCalls.push({
              quitOnly: Boolean(args.quitOnly),
              discardConfigDraft: Boolean(args.discardConfigDraft),
            });
            return null;
          }
          default: return oldInvoke ? oldInvoke(command, args) : null;
        }
      },
    };
  });

  await page.goto(baseURL);
  await page.locator('.session-card-open').waitFor();

  // 1. 发现新版本后，侧栏底部出现可更新入口；弹窗安全渲染 Markdown 且不加载外链图片。
  await page.evaluate(() => window.__UPDATE_TEST__.pushAvailable('0.1.42'));
  const sidebarBtn = page.getByRole('button', { name: '发现新版本 v0.1.42' });
  await sidebarBtn.waitFor();
  await sidebarBtn.click();

  const dialog = page.getByRole('dialog');
  await dialog.getByText('v0.1.41 → v0.1.42').waitFor();
  await dialog.getByText('支持应用内自动更新').waitFor();
  assert.equal(await dialog.locator('img[src^="https://"]').count(), 0, 'remote markdown images must not auto-load');
  await dialog.getByText('当前版本采用本地签名', { exact: false }).waitFor();

  // 2. 跳过此版本隐藏侧栏图标，但手动菜单检查仍会展示该版本；发布更高版本则自动恢复提示。
  await dialog.getByRole('button', { name: '跳过此版本' }).click();
  assert.equal(await sidebarBtn.count(), 0);
  await page.evaluate(() => window.__UPDATE_TEST__.triggerMenuCheck());
  await dialog.getByText('v0.1.41 → v0.1.42').waitFor();
  await dialog.getByRole('button', { name: '稍后提醒' }).click();
  assert.equal(await sidebarBtn.count(), 0, 'remind later does not clear skipped version');

  await page.evaluate(() => window.__UPDATE_TEST__.pushAvailable('0.1.43'));
  const newerBtn = page.getByRole('button', { name: '发现新版本 v0.1.43' });
  await newerBtn.waitFor();

  // 3. 后台下载失败（U09）必须给出错误提示并保留侧栏入口，且点击手动下载传出有效 URL（U03）。
  await newerBtn.click();
  await dialog.getByRole('button', { name: '立即更新并重启' }).click();
  await dialog.getByRole('progressbar').waitFor();
  await page.evaluate(() => window.__UPDATE_TEST__.pushProgress(450, 1000));
  await dialog.getByText('450 B / 1000 B').waitFor();
  await dialog.getByText('45%').waitFor();
  await dialog.getByRole('button', { name: '后台下载' }).click();
  await page.getByRole('button', { name: '正在下载更新 45%' }).waitFor();

  await page.evaluate(() => window.__UPDATE_TEST__.pushDownloadError());
  await page.locator('.toast.error').getByText('更新下载失败', { exact: false }).waitFor();
  const errorSidebarBtn = page.getByRole('button', { name: '更新失败，点击查看' });
  await errorSidebarBtn.waitFor();
  await errorSidebarBtn.click();
  await dialog.getByRole('button', { name: '前往 GitHub 手动下载' }).click();
  assert.deepEqual(await page.evaluate(() => window.__UPDATE_TEST__.openedUrls), [
    'https://github.com/yk-liang/agent-session-manager/releases/tag/v0.1.43',
  ]);
  await dialog.getByRole('button', { name: '重试' }).click();
  await dialog.getByRole('progressbar').waitFor();
  await dialog.getByRole('button', { name: '后台下载' }).click();

  // 4. 后台下载完成后不擅自重启，停留在「待重启就绪」态；此时手动复检断网（U08）仍保留离线安装入口。
  await page.evaluate(() => window.__UPDATE_TEST__.pushReady());
  await page.getByRole('button', { name: '重启以更新 v0.1.43' }).waitFor();
  assert.deepEqual(await page.evaluate(() => window.__UPDATE_TEST__.installCalls), []);

  await page.evaluate(() => { window.__UPDATE_TEST__.failCheck = true; });
  await page.evaluate(() => window.__UPDATE_TEST__.triggerMenuCheck());
  await dialog.getByText('无法连接 GitHub 获取更新信息。').waitFor();
  await dialog.getByRole('button', { name: '安装已下载的 v0.1.43' }).click();
  await dialog.getByText('正在替换本地应用，请勿关闭窗口…').waitFor();
  assert.deepEqual(await page.evaluate(() => window.__UPDATE_TEST__.installCalls), [false]);
  await page.evaluate(() => { window.__UPDATE_TEST__.failCheck = false; });

  // 5. 替换已成功但重启失败（U10）进入 InstalledPendingRestart：不重新下载，直接调用 relaunch_installed_update。
  await page.evaluate(() => window.__UPDATE_TEST__.pushInstalledPendingRestart());
  await dialog.getByText('无需重新下载', { exact: false }).waitFor();
  const downloadsBeforeRelaunch = await page.evaluate(() => window.__UPDATE_TEST__.downloadCalls);
  await dialog.getByRole('button', { name: '再次尝试重启' }).click();
  await dialog.getByRole('button', { name: '退出应用' }).click();
  assert.deepEqual(await page.evaluate(() => window.__UPDATE_TEST__.relaunchCalls), [
    { quitOnly: false, discardConfigDraft: false },
    { quitOnly: true, discardConfigDraft: false },
  ]);
  assert.equal(await page.evaluate(() => window.__UPDATE_TEST__.downloadCalls), downloadsBeforeRelaunch);

  // 6. 静默与手动检查异常落回 idle 时（U07）不会卡在“正在连接”，且迟到的旧 seq Checking 与过期 IPC 拒绝均不能覆盖较新的 UpToDate。
  await page.evaluate(() => window.__UPDATE_TEST__.emitState({ currentVersion: '0.1.41', phase: 'idle' }));
  await dialog.getByText('尚未发现新的正式版', { exact: false }).waitFor();
  await page.evaluate(() => { window.__UPDATE_TEST__.pendingRejectCheck = 'defer'; });
  await dialog.getByRole('button', { name: '立即检查更新' }).click();
  const staleCheckingSeq = await page.evaluate(() => {
    const first = window.__UPDATE_TEST__.emitState({ currentVersion: '0.1.41', phase: 'checking', manual: true });
    window.__UPDATE_TEST__.emitState({ currentVersion: '0.1.41', phase: 'upToDate', manual: true });
    return first.seq;
  });
  await dialog.getByText('当前已是最新版本（v0.1.41）', { exact: false }).waitFor();
  await page.evaluate(seqValue => {
    window.__UPDATE_TEST__.emitRawState({ seq: seqValue, currentVersion: '0.1.41', phase: 'checking', manual: true });
    if (typeof window.__UPDATE_TEST__.pendingRejectCheck === 'function') {
      const rejectStale = window.__UPDATE_TEST__.pendingRejectCheck;
      window.__UPDATE_TEST__.pendingRejectCheck = null;
      rejectStale();
    }
  }, staleCheckingSeq);
  await page.waitForTimeout(50);
  await dialog.getByText('当前已是最新版本（v0.1.41）', { exact: false }).waitFor();
  await dialog.locator('.modal-actions').getByRole('button', { name: '好' }).click();

  // 7. 配置草稿 A 确认放弃 → 后台下载 → 继续编辑出新草稿 B（持续 dirty=true）→ 点击安装必须再次确认（U02）！
  await page.evaluate(() => window.__UPDATE_TEST__.pushAvailable('0.1.44'));
  await page.getByRole('button', { name: '配置', exact: true }).click();
  const configFile = page.locator('.config-file[data-file-key="settings.json"]');
  await configFile.getByRole('button', { name: '编辑', exact: true }).click();
  await configFile.locator('textarea').fill('{"model":"draft-A"}');
  await page.getByRole('button', { name: '发现新版本 v0.1.44' }).click();
  await dialog.getByRole('button', { name: '立即更新并重启' }).click();
  await page.getByRole('dialog', { name: '放弃未保存的修改？' }).getByRole('button', { name: '放弃修改' }).click();
  await page.getByRole('progressbar').waitFor();
  // 转入后台下载，并继续修改为草稿 B（dirty 始终为 true）。
  await page.getByRole('button', { name: '后台下载' }).click();
  await configFile.locator('textarea').fill('{"model":"draft-B-must-not-be-lost"}');
  await page.evaluate(() => window.__UPDATE_TEST__.pushReady());
  await page.getByRole('button', { name: '重启以更新 v0.1.44' }).click();
  await dialog.getByRole('button', { name: '重启并安装' }).click();
  // 必须再次弹出「放弃未保存的修改？」而不是直接安装！
  const secondConfirm = page.getByRole('dialog', { name: '放弃未保存的修改？' });
  await secondConfirm.waitFor();
  assert.deepEqual(await page.evaluate(() => window.__UPDATE_TEST__.installCalls), [false], 'must NOT install before second draft confirmation');
  await secondConfirm.getByRole('button', { name: '放弃修改' }).click();
  await page.getByText('正在替换本地应用，请勿关闭窗口…').waitFor();
  assert.deepEqual(await page.evaluate(() => window.__UPDATE_TEST__.installCalls), [false, true]);

  // 7b. 重启失败进入 InstalledPendingRestart 后收起弹窗并产生新草稿：点击「再次尝试重启」与「退出应用」均必须先确认草稿保护！
  await page.evaluate(() => window.__UPDATE_TEST__.pushInstalledPendingRestart());
  await dialog.getByText('无需重新下载', { exact: false }).waitFor();
  await dialog.getByRole('button', { name: '关闭' }).click();
  await configFile.locator('textarea').fill('{"model":"draft-C-after-relaunch-fail"}');
  await page.getByRole('button', { name: '重新打开以启用 v0.1.44' }).click();
  await dialog.getByRole('button', { name: '再次尝试重启' }).click();
  const relaunchConfirm = page.getByRole('dialog', { name: '放弃未保存的修改？' });
  await relaunchConfirm.waitFor();
  assert.equal((await page.evaluate(() => window.__UPDATE_TEST__.relaunchCalls)).length, 2, 'must NOT relaunch before draft confirm');
  await relaunchConfirm.getByRole('button', { name: '放弃修改' }).click();
  assert.deepEqual((await page.evaluate(() => window.__UPDATE_TEST__.relaunchCalls))[2], { quitOnly: false, discardConfigDraft: true });

  await page.getByRole('button', { name: '重新打开以启用 v0.1.44' }).click();
  await dialog.getByRole('button', { name: '退出应用' }).click();
  const quitConfirm = page.getByRole('dialog', { name: '放弃未保存的修改？' });
  await quitConfirm.waitFor();
  assert.equal((await page.evaluate(() => window.__UPDATE_TEST__.relaunchCalls)).length, 3, 'must NOT quit before draft confirm');
  await quitConfirm.getByRole('button', { name: '放弃修改' }).click();
  assert.deepEqual((await page.evaluate(() => window.__UPDATE_TEST__.relaunchCalls))[3], { quitOnly: true, discardConfigDraft: true });

  // 8. 只读 DMG / App Translocation 环境下禁用一键替换，给出清晰引导。
  await page.evaluate(() => window.__UPDATE_TEST__.pushAvailable('0.1.45', {
    canInAppUpdate: false,
    reason: 'readOnlyVolume',
    appPath: '/Volumes/Agent Session Manager/Agent Session Manager.app',
    message: '当前应用运行在只读磁盘映像中，请先将其拖入「应用程序」文件夹后再使用应用内更新。',
  }));
  await page.getByRole('button', { name: '发现新版本 v0.1.45' }).click();
  await dialog.getByText('当前应用运行在只读磁盘映像中', { exact: false }).waitFor();
  assert.equal(await dialog.getByRole('button', { name: '立即更新并重启' }).count(), 0);
  await dialog.getByRole('button', { name: '稍后提醒' }).click();

  // 9. 「设置」弹窗内集成自动检查开关与「立即检查更新」按钮。
  await page.evaluate(() => { window.__UPDATE_TEST__.remoteVersion = null; });
  await page.evaluate(() => window.__UPDATE_TEST__.emitState({ currentVersion: '0.1.41', phase: 'idle' }));
  await page.evaluate(() => window.__UPDATE_TEST__.triggerSettings());
  const settingsDialog = page.getByRole('dialog', { name: '设置' });
  const autoCheck = settingsDialog.getByRole('checkbox', { name: '自动检查更新' });
  assert.equal(await autoCheck.isChecked(), true);
  await autoCheck.uncheck();
  assert.equal(await autoCheck.isChecked(), false);
  await settingsDialog.getByRole('button', { name: '立即检查更新' }).click();
  await page.getByText('当前已是最新版本（v0.1.41）', { exact: false }).waitFor();

  assert.deepEqual(errors, []);
  console.log(`PASS: in-app updater flows including U02-U10 regressions (${engine})`);
} finally {
  await browser.close();
}
