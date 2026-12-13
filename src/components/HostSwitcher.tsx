import { Laptop, Server } from "lucide-react";
import type { HostId, RemoteHostStatus } from "../types";
import Dropdown, { type DropdownOption } from "./Dropdown";
import UiIcon from "./UiIcon";

const LOCAL_ID = "local";
const REMOTE_PREFIX = "remote:";

function hostStatus(status?: RemoteHostStatus): NonNullable<DropdownOption["status"]> {
  switch (status?.state) {
    case "connected":
      return { tone: "success", label: "已连接" };
    case "connecting":
      return {
        tone: "warning",
        label: status.phase === "deploying" ? "正在上传助手程序" : status.reconnecting ? "正在重连" : "连接中",
      };
    case "waitingLogin":
      return { tone: "warning", label: "等待登录" };
    case "needsLogin":
      return { tone: "error", label: "需要登录" };
    case "unreachable":
      return { tone: "error", label: "无法连接" };
    default:
      return { label: "未连接" };
  }
}

interface Props {
  hosts: string[];
  value: HostId;
  statuses: ReadonlyMap<string, RemoteHostStatus>;
  disabled: boolean;
  collapsed: boolean;
  onChange: (host: HostId) => void;
}

export default function HostSwitcher({ hosts, value, statuses, disabled, collapsed, onChange }: Props) {
  const options: DropdownOption[] = [
    { id: LOCAL_ID, name: "本机", icon: <UiIcon icon={Laptop} /> },
    ...hosts.map(host => ({
      id: `${REMOTE_PREFIX}${host}`,
      name: host,
      icon: <UiIcon icon={Server} />,
      status: hostStatus(statuses.get(host)),
    })),
  ];

  return (
    <Dropdown
      className="host-switcher"
      variant={collapsed ? "icon" : "title"}
      label="当前主机"
      value={value === null ? LOCAL_ID : `${REMOTE_PREFIX}${value}`}
      options={options}
      disabled={disabled}
      onChange={id => onChange(id === LOCAL_ID ? null : id.slice(REMOTE_PREFIX.length))}
    />
  );
}
