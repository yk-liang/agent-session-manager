import { LoaderCircle } from "lucide-react";
import type { RemoteHostStatus } from "../types";
import Notice from "./Notice";
import UiIcon from "./UiIcon";

interface Props {
  /** 首次连接前占满内容区；连上过之后断线只在顶部显示横幅，保留已加载的内容。 */
  layout: "panel" | "banner";
  status: RemoteHostStatus;
  busy: boolean;
  onLogin: () => void;
  onCancelLogin: () => void;
  onRetry: () => void;
}

function describe({ status, busy, onLogin, onCancelLogin, onRetry }: Omit<Props, "layout">) {
  const { host, state, phase, error, reconnecting } = status;
  if (state === "idle" || state === "connecting") {
    const deploying = phase === "deploying";
    return {
      loading: true,
      panelText: deploying ? "首次连接，正在上传助手程序…" : `正在连接 ${host}…`,
      bannerText: deploying ? `正在为 ${host} 上传助手程序…`
        : reconnecting ? `与 ${host} 的连接已断开，正在重连…` : `正在连接 ${host}…`,
    };
  }
  if (state === "waitingLogin") {
    return {
      loading: true,
      panelText: "等待在终端中完成登录…",
      bannerText: `等待在终端中完成 ${host} 的登录…`,
      action: { label: "取消", onClick: onCancelLogin, disabled: busy },
    };
  }
  if (state === "needsLogin") {
    return {
      loading: false,
      panelText: `${host} 需要登录`,
      bannerText: `${host} 需要登录`,
      description: "这台主机需要输入密码或确认主机指纹。在终端里登录一次后，应用会自动继续连接。",
      error,
      action: { label: "在终端中登录", onClick: onLogin, disabled: busy, primary: true },
    };
  }
  return {
    loading: false,
    panelText: `无法连接 ${host}`,
    bannerText: `与 ${host} 的连接已断开`,
    error,
    action: { label: "重试", onClick: onRetry, disabled: busy, primary: true },
  };
}

export default function RemoteHostStatusPanel({ layout, ...rest }: Props) {
  if (rest.status.state === "connected") return null;
  const view = describe(rest);
  const spinner = <UiIcon icon={LoaderCircle} size={layout === "panel" ? 16 : undefined} className="spin" />;

  if (layout === "banner") {
    return (
      <Notice
        className="remote-disconnect-banner"
        tone={view.loading ? "warning" : "error"}
        icon={view.loading ? spinner : undefined}
        action={view.action}
      >
        {view.loading ? view.bannerText : <strong>{view.bannerText}</strong>}
        {view.error && <div className="remote-banner-error">{view.error}</div>}
      </Notice>
    );
  }

  return (
    <div className="remote-status-panel">
      <div className={view.loading ? "remote-status-content remote-status-centered" : "remote-status-content"}>
        {view.loading ? (
          <div className="remote-status-inline" role="status" aria-live="polite">
            {spinner}
            <span>{view.panelText}</span>
          </div>
        ) : (
          <>
            <h2 className="remote-status-title">{view.panelText}</h2>
            {view.description && <p className="remote-status-description">{view.description}</p>}
            {view.error && <pre className="remote-status-error">{view.error}</pre>}
          </>
        )}
        {view.action && (
          <div className="remote-status-actions">
            <button type="button" className={view.action.primary ? "primary" : undefined}
              disabled={view.action.disabled} onClick={view.action.onClick}>
              {view.action.label}
            </button>
          </div>
        )}
      </div>
    </div>
  );
}
