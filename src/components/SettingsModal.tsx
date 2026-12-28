import { useEffect, useId, useMemo, useState } from "react";
import * as api from "../api";
import { terminalNames, terminalPreferences, type TerminalOptions } from "../terminal";
import { useUiPreference } from "../useUiPreference";
import { Checkbox, CheckboxField } from "./Checkbox";
import Dropdown from "./Dropdown";
import Modal from "./Modal";
import Notice from "./Notice";
import UsageIntegrations from "./UsageIntegrations";

export interface RemoteHostSettings {
  sshHosts: string[] | null;
  sshHostsError: string | null;
  enabledHosts: string[];
  refresh: () => Promise<void>;
  setEnabled: (host: string, enabled: boolean) => void;
}

export default function SettingsModal({
  onClose,
  remoteHosts,
  currentVersion,
  onCheckUpdates,
}: {
  onClose: () => void;
  remoteHosts: RemoteHostSettings;
  currentVersion: string;
  onCheckUpdates: () => void;
}) {
  const { sshHosts, sshHostsError, enabledHosts, refresh, setEnabled } = remoteHosts;
  const remoteHeadingId = useId();
  const updatesHeadingId = useId();
  const [preference, setPreference] = useUiPreference("terminal");
  const [updates, setUpdates] = useUiPreference("updates");
  const [options, setOptions] = useState<TerminalOptions>();
  const [queryFailed, setQueryFailed] = useState(false);

  useEffect(() => {
    let active = true;
    void api.terminalOptions().then(
      result => { if (active) setOptions(result); },
      () => { if (active) setQueryFailed(true); },
    );
    void refresh();
    return () => { active = false; };
  }, [refresh]);

  const enabledSet = useMemo(() => new Set(enabledHosts), [enabledHosts]);
  const displayHosts = useMemo(() => {
    if (sshHosts === null) return null;
    const sshSet = new Set(sshHosts);
    return [...sshHosts, ...enabledHosts.filter(host => !sshSet.has(host))];
  }, [sshHosts, enabledHosts]);

  const unavailable = options && preference !== "auto" && !options.available.includes(preference);
  const automatic = options?.automatic ? `自动（当前：${terminalNames[options.automatic]}）` : "自动";
  const available = options?.available.map(id => ({ id, name: terminalNames[id] })) ?? [];

  return (
    <Modal title="设置" className="settings-modal" onClose={onClose}>
      <section className="settings-section settings-terminal" aria-label="终端">
        <div className="settings-field">
          <span>恢复会话使用的终端</span>
          <Dropdown
            label="恢复会话使用的终端"
            value={!options || unavailable ? null : preference}
            options={[{ id: "auto", name: automatic }, ...available]}
            disabled={!options}
            placeholder={options || queryFailed ? "选择终端" : "正在查询…"}
            onChange={id => {
              const next = terminalPreferences.find(choice => choice === id);
              if (next) setPreference(next);
            }}
          />
        </div>
        {queryFailed && <Notice tone="error">无法查询终端</Notice>}
        {unavailable && <Notice>{terminalNames[preference]} 不可用</Notice>}
      </section>

      <section className="settings-section settings-remote" aria-labelledby={remoteHeadingId}>
        <h3 className="settings-section-title" id={remoteHeadingId}>远程主机</h3>
        <p className="settings-description">读取自 <code>~/.ssh/config</code>。勾选的主机会出现在侧栏。</p>
        {displayHosts === null ? (
          <p className="settings-empty" role="status">正在读取主机列表…</p>
        ) : sshHostsError ? (
          <Notice tone="error">{sshHostsError}</Notice>
        ) : displayHosts.length === 0 ? (
          <p className="settings-empty">未在 <code>~/.ssh/config</code> 中找到可用的 Host 别名。</p>
        ) : (
          <div className="settings-host-list" role="group" aria-label="远程主机列表">
            {displayHosts.map(host => (
              <label key={host} className="checkbox-label settings-host-item" title={host}>
                <Checkbox checked={enabledSet.has(host)} onChange={checked => setEnabled(host, checked)} />
                <span className="settings-host-name">{host}</span>
              </label>
            ))}
          </div>
        )}
        <p className="settings-footnote">要添加其他主机，请先在 <code>~/.ssh/config</code> 中为它写一个 Host 别名。</p>
      </section>

      <section className="settings-section settings-updates" aria-labelledby={updatesHeadingId}>
        <h3 className="settings-section-title" id={updatesHeadingId}>应用更新</h3>
        <div className="settings-field">
          <CheckboxField
            label="自动检查更新"
            checked={updates.autoCheck}
            onChange={autoCheck => setUpdates(current => ({ ...current, autoCheck }))}
          />
          <div className="settings-update-actions">
            {currentVersion && <span className="settings-version">v{currentVersion}</span>}
            <button
              type="button"
              className="btn-sm"
              onClick={() => {
                onClose();
                onCheckUpdates();
              }}
            >
              立即检查更新
            </button>
          </div>
        </div>
      </section>

      <UsageIntegrations />
    </Modal>
  );
}
