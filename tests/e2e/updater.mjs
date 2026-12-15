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
    // 禁用 5 秒自动检查定时触发，避免与测试断言竞态。
    localStorage.setItem(
      'agent-session-manager.ui-preferences.v1',
      JSON.stringify({ updates: { autoCheck: false, skippedVersion: null } }),
    );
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

    const defaultEligibility = {
      canInAppUpdate: true,
      reason: 'writable',
      appPath: '/Applications/Agent Session Manager.app',
      message: null,
    };

    const makeInfo = (version, suffix = 'a') => ({
      artifactId: `${version}#${suffix}`,
      currentVersion: '0.1.41',
      version,
      pubDate: '2026-12-11T10:00:00Z',
      notes: `## v${version}\n\n- 支持应用内自动更新\n- ![示例图](https://csp-test.invalid/release.png)\n- [查看详情](https://github.com/yk-liang/agent-session-manager/releases/tag/v${version})`,
      releaseUrl: `https://github.com/yk-liang/agent-session-manager/releases/tag/v${version}`,
    });

    let seq = 0;
    let checkId = 0;
    let downloadTaskId = 0;

    const state = window.__UPDATE_TEST__ = {
      status: {
        seq: 0,
        currentVersion: '0.1.41',
        check: { id: 0, inFlight: false, source: null, checkedAt: null, outcome: { kind: 'idle' } },
        candidate: null,
        task: { kind: 'idle' },
      },
      remote: { version: '0.1.42', suffix: 'a', eligibility: defaultEligibility },
      failCheck: false,
      holdCheck: false,
      pendingCheck: null,
      pendingRejectCheck: null,
      failInstall: null,
      checkCalls: [],
      downloadCalls: [],
      cancelCalls: [],
      discardCalls: [],
      installCalls: [],
      relaunchCalls: [],
      openedUrls: [],
      emit,
      emitState: patch => {
        const next = { ...state.status, ...patch, seq: ++seq };
        if (next.check.id > checkId) checkId = next.check.id;
        state.status = next;
        emit('app-update-state', next);
        return next;
      },
      emitRawState: payload => emit('app-update-state', payload),
      triggerMenuCheck: () => emit('app-update-check-requested', null),
      triggerSettings: () => emit('app-settings-requested', null),
      setFocus: focused => emit('session-window-focus', focused),
      setRemote: (version, suffix = 'a', eligibility = defaultEligibility) => {
        state.remote = version ? { version, suffix, eligibility } : null;
      },
      pushAvailable: (version, suffix = 'a', eligibility = defaultEligibility) => {
        state.setRemote(version, suffix, eligibility);
        return state.emitState({
          check: {
            id: ++checkId,
            inFlight: false,
            source: 'auto',
            checkedAt: Date.now(),
            outcome: { kind: 'available' },
          },
          candidate: { info: makeInfo(version, suffix), eligibility },
        });
      },
      pushProgress: (downloadedBytes, totalBytes) => {
        const task = state.status.task;
        const info = task.kind === 'downloading' ? task.info : state.status.candidate.info;
        const taskId = task.kind === 'downloading' ? task.taskId : ++downloadTaskId;
        return state.emitState({
          task: { kind: 'downloading', taskId, info, downloadedBytes, totalBytes },
        });
      },
      pushReady: () => {
        const info = state.status.task.kind === 'downloading'
          ? state.status.task.info
          : state.status.candidate.info;
        return state.emitState({ task: { kind: 'ready', info } });
      },
      pushDownloadError: () => {
        const info = state.status.task.kind === 'downloading'
          ? state.status.task.info
          : state.status.candidate.info;
        return state.emitState({
          task: {
            kind: 'error',
            stage: 'download',
            info,
            message: '下载更新包失败，原有应用未受影响。',
          },
        });
      },
      pushInstalledPendingRestart: () => {
        const info = state.status.task.info ?? state.status.candidate?.info ?? makeInfo('0.1.44');
        return state.emitState({
          candidate: null,
          task: {
            kind: 'installedPendingRestart',
            info,
            message: '新版本已完成替换安装，但自动重启失败。',
          },
        });
      },
      resolveHeldCheck: () => {
        const finish = state.pendingCheck;
        state.pendingCheck = null;
        return finish?.();
      },
    };

    const completeCheck = source => {
      const checkedAt = Date.now();
      if (state.failCheck) {
        return state.emitState({
          check: {
            id: ++checkId,
            inFlight: false,
            source,
            checkedAt,
            outcome: {
              kind: 'error',
              message: '无法连接 GitHub 获取更新信息。',
              releaseUrl: 'https://github.com/yk-liang/agent-session-manager/releases/latest',
            },
          },
        });
      }
      if (!state.remote) {
        return state.emitState({
          check: {
            id: ++checkId,
            inFlight: false,
            source,
            checkedAt,
            outcome: { kind: 'upToDate' },
          },
          candidate: null,
          task: state.status.task.kind === 'error' ? { kind: 'idle' } : state.status.task,
        });
      }
      const candidate = {
        info: makeInfo(state.remote.version, state.remote.suffix),
        eligibility: state.remote.eligibility,
      };
      let nextTask = state.status.task;
      if (nextTask.kind === 'ready' && nextTask.info.artifactId === candidate.info.artifactId) {
        nextTask = { kind: 'ready', info: candidate.info };
      } else if (nextTask.kind === 'error' && nextTask.info.artifactId !== candidate.info.artifactId) {
        nextTask = { kind: 'idle' };
      }
      return state.emitState({
        check: {
          id: ++checkId,
          inFlight: false,
          source,
          checkedAt,
          outcome: { kind: 'available' },
        },
        candidate,
        task: nextTask,
      });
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
            const source = args.source ?? 'menu';
            state.checkCalls.push(source);
            if (state.pendingRejectCheck === 'defer') {
              return new Promise((_, reject) => {
                state.pendingRejectCheck = () => reject(new Error('stale IPC check rejection'));
              });
            }
            if (state.holdCheck) {
              state.emitState({ check: { ...state.status.check, inFlight: true, source } });
              return new Promise(resolve => {
                state.pendingCheck = () => resolve(completeCheck(source));
              });
            }
            return completeCheck(source);
          }
          case 'download_update': {
            const { artifactId, replaceReadyArtifactId = null } = args;
            if (state.status.task.kind === 'ready' && state.status.task.info.artifactId !== artifactId) {
              if (replaceReadyArtifactId !== state.status.task.info.artifactId) {
                throw new Error('已下载的安装包已变化，请确认后再决定是否替换。');
              }
            } else if (replaceReadyArtifactId !== null) {
              throw new Error('原已下载安装包不存在或已变化，请重新确认后再下载。');
            }
            if (!state.status.candidate || state.status.candidate.info.artifactId !== artifactId) {
              throw new Error('目标更新版本已变化，请确认最新信息后再下载。');
            }
            state.downloadCalls.push({ artifactId, replaceReadyArtifactId });
            return state.emitState({
              task: {
                kind: 'downloading',
                taskId: ++downloadTaskId,
                info: state.status.candidate.info,
                downloadedBytes: 0,
                totalBytes: 1000,
              },
            });
          }
          case 'cancel_update_download': {
            state.cancelCalls.push(args.taskId);
            if (state.status.task.kind !== 'downloading' || state.status.task.taskId !== args.taskId) {
              return state.status;
            }
            return state.emitState({ task: { kind: 'idle' } });
          }
          case 'discard_ready_update': {
            if (state.status.task.kind !== 'ready' || state.status.task.info.artifactId !== args.artifactId) {
              throw new Error('待放弃的安装包已变化，请确认后再操作。');
            }
            state.discardCalls.push(args.artifactId);
            return state.emitState({ task: { kind: 'idle' } });
          }
          case 'install_and_restart_update': {
            if (state.status.task.kind !== 'ready' || state.status.task.info.artifactId !== args.artifactId) {
              throw new Error('待安装的更新包已变化，请确认后再安装。');
            }
            state.installCalls.push({
              artifactId: args.artifactId,
              discardConfigDraft: Boolean(args.discardConfigDraft),
            });
            const info = state.status.task.info;
            state.emitState({ task: { kind: 'installing', info, stage: 'replacing' } });
            if (state.failInstall) {
              const message = state.failInstall;
              state.failInstall = null;
              return state.emitState({ task: { kind: 'error', stage: 'install', info, message } });
            }
            return state.status;
          }
          case 'relaunch_installed_update': {
            state.relaunchCalls.push({
              quitOnly: Boolean(args.quitOnly),
              discardConfigDraft: Boolean(args.discardConfigDraft),
            });
            return state.status;
          }
          default: return oldInvoke ? oldInvoke(command, args) : null;
        }
      },
    };
  });

  await page.goto(baseURL);
  await page.locator('.session-card-open').waitFor();

  // 1. 发现新版本打开详情；跳过仅隐藏主动提醒，菜单后台检查和设置内联仍可查看。
  await page.evaluate(() => window.__UPDATE_TEST__.pushAvailable('0.1.42'));
  const sidebarBtn = page.getByRole('button', { name: '发现新版本 v0.1.42' });
  await sidebarBtn.click();

  const dialog = page.getByRole('dialog');
  await dialog.getByText('v0.1.41 → v0.1.42').waitFor();
  await dialog.getByText('支持应用内自动更新').waitFor();
  assert.equal(await dialog.locator('img[src^="https://"]').count(), 0, 'remote markdown images must not auto-load');
  await dialog.getByRole('button', { name: '跳过此版本' }).click();
  await dialog.waitFor({ state: 'hidden' });
  assert.equal(await sidebarBtn.count(), 0);

  await page.evaluate(() => window.__UPDATE_TEST__.triggerMenuCheck());
  await page.locator('.toast').getByText('已跳过提醒', { exact: false }).waitFor();
  assert.equal(await page.getByRole('dialog').count(), 0, 'menu check must not open modals');

  await page.evaluate(() => window.__UPDATE_TEST__.triggerSettings());
  const settingsDialog = page.getByRole('dialog', { name: '设置' });
  await settingsDialog.getByText('发现新版本 v0.1.42（已跳过提醒）').waitFor();
  await settingsDialog.getByRole('button', { name: '查看更新' }).click();
  assert.equal(await settingsDialog.count(), 0, 'opening details closes settings');
  await dialog.getByText('v0.1.41 → v0.1.42').waitFor();
  await dialog.getByRole('button', { name: '稍后' }).click();
  assert.equal(await sidebarBtn.count(), 0);

  await page.evaluate(() => window.__UPDATE_TEST__.pushAvailable('0.1.43'));
  const v43Btn = page.getByRole('button', { name: '发现新版本 v0.1.43' });
  await v43Btn.waitFor();

  // 2. 查看 A（v0.1.43）期间更新为 B（v0.1.44）：等待新候选提示到达后，验证旧说明仍在且过期操作已禁用。
  await v43Btn.click();
  await dialog.getByText('v0.1.41 → v0.1.43').waitFor();
  await page.evaluate(() => window.__UPDATE_TEST__.pushAvailable('0.1.44'));
  const switchToV44 = dialog.getByRole('button', { name: '查看 v0.1.44' });
  await switchToV44.waitFor();
  await dialog.getByText('v0.1.41 → v0.1.43').waitFor();
  assert.equal(await dialog.getByRole('button', { name: '下载更新' }).isDisabled(), true);
  assert.equal(await dialog.getByRole('button', { name: '跳过此版本' }).isDisabled(), true);
  await switchToV44.click();
  await dialog.getByText('v0.1.41 → v0.1.44').waitFor();
  await dialog.getByRole('button', { name: '稍后' }).click();
  await dialog.waitFor({ state: 'hidden' });

  // 3. 下载直接转后台、关闭详情、不要求放弃草稿；侧栏与设置展示进度并带 taskId 取消；失败与就绪反馈正常。
  await page.getByRole('button', { name: '配置', exact: true }).click();
  const configFile = page.locator('.config-file[data-file-key="settings.json"]');
  await configFile.getByRole('button', { name: '编辑', exact: true }).click();
  await configFile.locator('textarea').fill('{"model":"draft-kept-during-download"}');

  await page.getByRole('button', { name: '发现新版本 v0.1.44' }).click();
  await dialog.getByRole('button', { name: '下载更新' }).click();
  await dialog.waitFor({ state: 'hidden' });
  await page.getByRole('button', { name: '正在下载更新 0%' }).waitFor();
  await page.evaluate(() => window.__UPDATE_TEST__.pushProgress(450, 1000));
  await page.getByRole('button', { name: '正在下载更新 45%' }).waitFor();

  await page.evaluate(() => window.__UPDATE_TEST__.triggerSettings());
  await settingsDialog.getByRole('progressbar').waitFor();
  await settingsDialog.getByRole('button', { name: '取消下载' }).click();
  await settingsDialog.getByRole('button', { name: '查看更新' }).waitFor();
  assert.equal((await page.evaluate(() => window.__UPDATE_TEST__.cancelCalls))[0], 1);
  await settingsDialog.getByRole('button', { name: '查看更新' }).click();
  await settingsDialog.waitFor({ state: 'hidden' });
  await dialog.getByRole('button', { name: '下载更新' }).click();
  await dialog.waitFor({ state: 'hidden' });
  await page.getByRole('button', { name: '正在下载更新 0%' }).waitFor();

  await page.evaluate(() => window.__UPDATE_TEST__.pushDownloadError());
  await page.locator('.toast.error').getByText('更新下载失败', { exact: false }).waitFor();
  await page.getByRole('button', { name: '更新失败，点击查看' }).click();
  await dialog.getByRole('button', { name: '前往 GitHub 下载' }).click();
  assert.deepEqual(await page.evaluate(() => window.__UPDATE_TEST__.openedUrls), [
    'https://github.com/yk-liang/agent-session-manager/releases/tag/v0.1.44',
  ]);
  await dialog.getByRole('button', { name: '重试' }).click();
  await dialog.waitFor({ state: 'hidden' });
  await page.getByRole('button', { name: '正在下载更新 0%' }).waitFor();

  // 下载完成后侧栏直接显示「安装并重启」，点击直接进入草稿保护（不弹中间就绪框）。
  await page.evaluate(() => window.__UPDATE_TEST__.pushReady());
  const installSidebarBtn = page.getByRole('button', { name: '安装并重启' });
  await installSidebarBtn.click();
  const confirmDialog = page.getByRole('dialog', { name: '放弃未保存的修改？' });
  await confirmDialog.waitFor();
  assert.equal(await page.getByRole('dialog').count(), 1);
  await confirmDialog.getByRole('button', { name: '取消', exact: true }).click();
  await confirmDialog.waitFor({ state: 'hidden' });
  assert.deepEqual(await page.evaluate(() => window.__UPDATE_TEST__.installCalls), []);

  // 4. 断网复查保留已下载包；同版重打、发现不同版（含新版）、无匹配均展示选项由用户决定。
  await page.evaluate(() => { window.__UPDATE_TEST__.failCheck = true; });
  await page.evaluate(() => window.__UPDATE_TEST__.triggerMenuCheck());
  await page.locator('.toast.error').getByText('仍可直接安装', { exact: false }).waitFor();
  await installSidebarBtn.waitFor();
  await page.evaluate(() => { window.__UPDATE_TEST__.failCheck = false; });

  await page.evaluate(() => window.__UPDATE_TEST__.pushAvailable('0.1.44', 'repack'));
  const choiceSidebarBtn = page.getByRole('button', { name: '查看更新选项' });
  await choiceSidebarBtn.click();
  await dialog.getByText('安装包已变化', { exact: false }).waitFor();
  await dialog.getByRole('button', { name: '放弃旧包并下载新包' }).waitFor();
  await dialog.getByRole('button', { name: '稍后' }).click();
  await dialog.waitFor({ state: 'hidden' });

  await page.evaluate(() => window.__UPDATE_TEST__.pushAvailable('0.1.45', 'a'));
  await choiceSidebarBtn.click();
  await dialog.getByText('当前提供的版本为 v0.1.45', { exact: false }).waitFor();
  await dialog.getByRole('button', { name: '放弃旧包并下载 v0.1.45' }).waitFor();

  // 5. 候选为 B 时安装 A 失败：传入 A 的 artifactId，错误框不提供错误重试，仅允许查看 B 或手动下载，且不重复 Toast。
  await page.evaluate(() => { window.__UPDATE_TEST__.failInstall = '未获得修改安装目录的权限，原有应用保持不变。'; });
  await dialog.getByRole('button', { name: '安装已下载的 v0.1.44' }).click();
  await confirmDialog.waitFor();
  assert.equal(await page.getByRole('dialog').count(), 1);
  await confirmDialog.getByRole('button', { name: '放弃修改' }).click();
  await dialog.getByText('未获得修改安装目录的权限', { exact: false }).waitFor();
  assert.deepEqual(await page.evaluate(() => window.__UPDATE_TEST__.installCalls), [
    { artifactId: '0.1.44#a', discardConfigDraft: true },
  ]);
  assert.equal(await dialog.getByRole('button', { name: '重试' }).count(), 0, 'must not retry B when install of A failed');
  await dialog.getByRole('button', { name: '查看 v0.1.45' }).waitFor();
  assert.equal(await page.locator('.toast.error', { hasText: '未获得修改安装目录的权限' }).count(), 0);
  await dialog.getByRole('button', { name: '稍后' }).click();
  await dialog.waitFor({ state: 'hidden' });

  // 6. 已替换待重启恢复：不重新下载，再次重启与退出遵守草稿保护且不堆叠弹窗。
  await page.evaluate(() => window.__UPDATE_TEST__.pushInstalledPendingRestart());
  const pendingBtn = page.getByRole('button', { name: '重新打开 v0.1.44' });
  await pendingBtn.click();
  await dialog.getByText('无需重新下载', { exact: false }).waitFor();
  const downloadsBeforeRelaunch = await page.evaluate(() => window.__UPDATE_TEST__.downloadCalls.length);
  await dialog.getByRole('button', { name: '再次尝试重启' }).click();
  await confirmDialog.waitFor();
  await confirmDialog.getByRole('button', { name: '放弃修改' }).click();
  await confirmDialog.waitFor({ state: 'hidden' });
  await pendingBtn.click();
  await dialog.getByRole('button', { name: '退出应用' }).click();
  await confirmDialog.waitFor();
  await confirmDialog.getByRole('button', { name: '放弃修改' }).click();
  await confirmDialog.waitFor({ state: 'hidden' });
  assert.deepEqual(await page.evaluate(() => window.__UPDATE_TEST__.relaunchCalls), [
    { quitOnly: false, discardConfigDraft: true },
    { quitOnly: true, discardConfigDraft: true },
  ]);
  assert.equal(await page.evaluate(() => window.__UPDATE_TEST__.downloadCalls.length), downloadsBeforeRelaunch);

  // 7. 设置内联检查不关闭设置、无重复 Toast，旧 seq 与过期 IPC 拒绝不能覆盖最新状态。
  await page.evaluate(() => {
    window.__UPDATE_TEST__.setRemote(null);
    window.__UPDATE_TEST__.emitState({
      check: { id: window.__UPDATE_TEST__.status.check.id, inFlight: false, source: null, checkedAt: null, outcome: { kind: 'idle' } },
      candidate: null,
      task: { kind: 'idle' },
    });
  });
  await page.locator('.toast').waitFor({ state: 'hidden' });
  await page.evaluate(() => window.__UPDATE_TEST__.triggerSettings());
  const autoCheck = settingsDialog.getByRole('checkbox', { name: '自动检查更新' });
  assert.equal(await autoCheck.isChecked(), false);
  await autoCheck.check();
  assert.equal(await autoCheck.isChecked(), true);
  await autoCheck.uncheck();

  await page.evaluate(() => { window.__UPDATE_TEST__.pendingRejectCheck = 'defer'; });
  await settingsDialog.getByRole('button', { name: '检查更新' }).click();
  const staleCheckingSeq = await page.evaluate(() => {
    const baseId = window.__UPDATE_TEST__.status.check.id;
    const first = window.__UPDATE_TEST__.emitState({
      check: { id: baseId, inFlight: true, source: 'settings', checkedAt: null, outcome: { kind: 'idle' } },
    });
    window.__UPDATE_TEST__.emitState({
      check: { id: baseId + 1, inFlight: false, source: 'settings', checkedAt: Date.now(), outcome: { kind: 'upToDate' } },
    });
    return first.seq;
  });
  await settingsDialog.getByText('当前已是最新版本').waitFor();
  await settingsDialog.getByText('最近检查：', { exact: false }).waitFor();
  assert.equal(await page.locator('.toast').count(), 0);
  await page.evaluate(seqValue => {
    window.__UPDATE_TEST__.emitRawState({
      seq: seqValue,
      currentVersion: '0.1.41',
      check: { id: 0, inFlight: true, source: 'settings', checkedAt: null, outcome: { kind: 'idle' } },
      candidate: null,
      task: { kind: 'idle' },
    });
    if (typeof window.__UPDATE_TEST__.pendingRejectCheck === 'function') {
      const rejectStale = window.__UPDATE_TEST__.pendingRejectCheck;
      window.__UPDATE_TEST__.pendingRejectCheck = null;
      rejectStale();
    }
  }, staleCheckingSeq);
  await page.waitForTimeout(50);
  await settingsDialog.getByText('当前已是最新版本').waitFor();
  await settingsDialog.getByRole('button', { name: '关闭', exact: true }).click();
  await settingsDialog.waitFor({ state: 'hidden' });

  // 8. 菜单后台检查：失焦后立即触发也不弹窗、不补弹；聚焦且超 1 秒显示非阻塞进度，完成后短 Toast。
  await page.evaluate(() => {
    window.__UPDATE_TEST__.setFocus(false);
    window.__UPDATE_TEST__.triggerMenuCheck();
  });
  await page.waitForTimeout(50);
  assert.equal(await page.locator('.toast').count(), 0);
  await page.evaluate(() => window.__UPDATE_TEST__.setFocus(true));
  await page.waitForTimeout(50);
  assert.equal(await page.locator('.toast').count(), 0);

  await page.evaluate(() => { window.__UPDATE_TEST__.holdCheck = true; });
  await page.evaluate(() => window.__UPDATE_TEST__.triggerMenuCheck());
  await page.waitForTimeout(200);
  assert.equal(await page.locator('.toast.toast-progress').count(), 0);
  await page.locator('.toast.toast-progress').getByText('正在检查更新…').waitFor({ timeout: 2500 });
  await page.evaluate(() => {
    window.__UPDATE_TEST__.holdCheck = false;
    window.__UPDATE_TEST__.resolveHeldCheck();
  });
  await page.locator('.toast').getByText('当前已是最新版本（v0.1.41）').waitFor();
  assert.equal(await page.getByRole('dialog').count(), 0);

  // 9. 只读 DMG 环境下引导手动下载。
  await page.evaluate(() => window.__UPDATE_TEST__.pushAvailable('0.1.46', 'a', {
    canInAppUpdate: false,
    reason: 'readOnlyVolume',
    appPath: '/Volumes/Agent Session Manager/Agent Session Manager.app',
    message: '当前应用运行在只读磁盘映像中，请先将其拖入「应用程序」文件夹后再使用应用内更新。',
  }));
  await page.getByRole('button', { name: '发现新版本 v0.1.46' }).click();
  await dialog.getByText('当前应用运行在只读磁盘映像中', { exact: false }).waitFor();
  assert.equal(await dialog.getByRole('button', { name: '下载更新' }).count(), 0);
  await dialog.getByRole('button', { name: '前往 GitHub 下载' }).waitFor();
  await dialog.getByRole('button', { name: '稍后' }).click();

  assert.deepEqual(errors, []);
  console.log(`PASS: refactored in-app updater flows (${engine})`);
} finally {
  await browser.close();
}
