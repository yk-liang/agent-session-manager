<p align="right">
  <a href="README.md">English</a> · <strong>简体中文</strong>
</p>

<p align="center">
  <img src="docs/images/hero.svg" alt="Qoder、Claude Code、Codex、OpenCode、Pi 和 Antigravity 的会话数据汇入 Agent Session Manager">
</p>

<h1 align="center">Agent Session Manager</h1>

<p align="center">
  在 macOS 上浏览本地 AI 编程会话、管理配置方案、查看用量。
</p>

<p align="center">
  <a href="https://github.com/yk-liang/agent-session-manager/releases/latest"><img src="docs/images/download.zh-CN.svg" alt="下载 macOS 版"></a>
</p>

- **会话**可按项目浏览，也可搜索消息。支持 Markdown、对话导览和在终端恢复会话。
- **配置**可保存方案、预览应用方案后的变更、恢复备份。
- **用量**可比较 Token 用量、请求次数和估算费用，也可查看单次请求、设置自定义模型价格。

![会话列表和对话正文](docs/images/sessions.png)

<details>
<summary>配置和用量截图</summary>

![配置方案和文件预览](docs/images/configuration.png)

![用量统计分析](docs/images/usage.png)

![请求记录](docs/images/requests.png)

</details>

## 安装

支持 **macOS 13 或更高版本**，兼容 Apple 芯片和 Intel 芯片。下载并打开通用 DMG，将 **Agent Session Manager** 拖入「应用程序」。[发布页](https://github.com/yk-liang/agent-session-manager/releases/latest)

应用支持**应用内更新**：GitHub 发布新的正式版后，左侧栏底部会亮起可更新入口，点击即可在应用内查看更新说明、下载验签、替换应用并重启；也可以随时通过菜单栏「Agent Session Manager → 检查更新…」手动检查，或在「设置…（⌘,）」中开关自动检查更新。`v0.1.41` 及更早版本需先手动安装支持应用内更新的首个版本，之后即可在应用内完成升级。

安装包未经 Apple 公证。如果 macOS 阻止首次启动，请确认下载来源后再允许打开。[Apple 官方说明](https://support.apple.com/zh-cn/102445)
由于当前发行版采用本地签名，应用内更新重启后如系统权限或本机安全软件提示，请按引导重新允许。

## 使用说明

- 选择 Agent 查看本机会话。勾选「已归档」可查看 Codex、OpenCode 和 Antigravity 的归档会话。应用支持归档和取消归档 Codex 会话。在终端恢复会话需要对应的命令行工具；可以从 macOS 菜单栏的「Agent Session Manager → 设置…」（⌘,）选择终端。
- 在会话中按 **⌘F** 查找正文。打开列表中带正文摘要的搜索结果时，查找栏会自动带入关键词并显示匹配总数。在查找栏中改词不会影响列表。按 **Enter** 或 **⌘G** 跳到下一处，同时按住 **Shift** 返回上一处，按 **Esc** 关闭。查找范围与列表正文搜索一致，仅包含本会话的用户、助手和其他智能体消息。
- 「全部会话」或所选项目中有空会话时，列表上方会显示「空会话」复选框。归档会话仅在勾选「已归档」时计入。搜索不影响复选框是否显示，已勾选时会一直保留，方便随时取消。
- Qoder 会话列表同时展示国际版和 Qoder CN 的记录。两版都有会话时，国内版会话在模型标签前显示 `CN`。配置和用量按版本区分。
- 在 Qoder 会话列表点击 **清理空会话**，可预览当前项目中通过清理核验的空会话；选中 **全部会话** 时可清理所有项目。只有初始化日志或只有已知状态、没有对话日志的会话可清理。候选名单显示判空依据、所属项目和最后修改时间；最近 24 小时更新或未通过核验的会话会保留。
- Codex 也支持 **清理空会话**，清理时可以保持客户端打开。只有超过 24 小时未更新、日志只有一条初始化记录、并通过索引及关联核验的独立会话可清理。每条会话在发出原生永久删除请求前都会重新核验；发现变化或遇到该会话的写锁冲突时跳过该项。
- 安装支持 `agy conversations clean` 的 Antigravity CLI 后，可在 Antigravity 会话列表点击 **清理空会话**，清理由 CLI 管理的空会话。只有已初始化、处于空闲状态、从未使用且超过 24 小时未更新的独立会话可清理。有标题或标注、已归档、与其他会话关联或无法核验的会话会保留。每条会话在永久删除前都会重新核验，有变化或仍在使用时跳过该项。
- 会话列表用 `branch` 标记 Codex 与 Antigravity 的分支会话，用 `side chat` 标记已保存的 Codex 侧聊，用 `side question` 标记已保存的 Antigravity 侧问。标记位于消息统计下方，与子会话入口和项目路径同排。打开会话时共同历史默认收起，点击正文或对话导览中的分隔线即可展开。勾选「上下文」可以查看 Codex 自动加载的 `AGENTS.md` 项目指令，以及分支与侧聊边界说明。
- Codex 的执行会话和普通会话同级显示。各 Agent 的子智能体会话嵌套在父会话下，点击父会话卡片上的子会话数量可展开下一级。删除会话会一并删除其下的子会话。子智能体继承的上下文默认收起。
- Codex、OpenCode 和 Antigravity CLI 会话会永久删除。Antigravity 需要支持 `agy conversations clean` 的 CLI，只能删除其管理目录内的会话。其他可删除的会话会移入废纸篓。
- 应用打开期间会自动同步用量。首次同步可能需要几分钟。删除会话后，已同步的用量仍可查看。
- 要管理 Linux 服务器上的会话，先在 `~/.ssh/config` 中为它写一个 `Host` 别名，再到「设置…」的「远程主机」中勾选。侧栏顶部会出现主机切换。服务器可连接时，会话、配置和用量的用法与本机相同，服务器上的数据不会保存到本机。首次连接时，应用会把一个小助手程序上传到服务器的 `~/.cache/com.liangyukun.agent-session-manager/`。服务器需要密码或确认主机指纹时，点击「在终端中登录」登录一次，之后应用会复用这条 SSH 连接。远程用量按本机设置的模型价格计算。在终端恢复远程会话时会通过 `ssh` 打开。

### 临时会话用量

即使应用已退出，也能统计本机临时会话的用量，下次打开应用时会自动同步。此功能默认关闭，可在「设置…」的「临时会话用量」中按来源启用或移除，日常命令不变。

| 来源 | 支持的运行方式 | 启用时安装 |
| --- | --- | --- |
| Codex | `codex exec --ephemeral` | 用户级 Hook |
| Claude Code | `claude -p --no-session-persistence` | 用户级 Mod |
| Pi | `pi --no-session` | 用户级扩展 |
| OpenCode v2 | 服务端设置 `OPENCODE_DB=:memory:` | 全局服务端插件 |

- **生效**：启用或移除后，请重启相关客户端或服务。Codex 还需运行 `/hooks` 信任新增的 Hook。
- **隐私**：仅记录模型与提供商、会话与请求标识、时间、Token 用量和是否失败，不记录对话、工具内容、工作目录、凭证或错误原文。
- **限制**：不支持远程主机。无法补录启用前的用量，组件未加载、被禁用，或客户端未返回用量时也不会记录。
- **费用**：特殊费率仅按客户端返回的字段估算。
- **兼容性**：已在 Codex 0.180.0、Claude Code 2.1.358、Pi 1.12.0 和 OpenCode 2.6.7 上验证，这些并非最低版本要求。
- **移除**：已记录的用量会保留。卸载 Agent Session Manager 前，请先在设置中移除已安装的组件。

## 反馈与开发

反馈问题时请附上应用版本、Agent 版本和复现步骤。如果附上诊断详情，请先检查其中的本机路径。[反馈问题](https://github.com/yk-liang/agent-session-manager/issues)

数据目录、构建与测试说明见[开发文档](docs/DEVELOPMENT.md)。

## 许可证

[MIT](LICENSE)。本项目参考了 [agent-session-cleaner](https://github.com/haowang02/agent-session-cleaner)、[ccusage](https://github.com/ccusage/ccusage) 和 [agent-events](https://github.com/haowang02/agent-events)。其他许可见[第三方许可证](public/licenses)。
