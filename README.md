<p align="right">
  <strong>English</strong> · <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <img src="docs/images/hero.svg" alt="Sessions from Qoder, Claude Code, Codex, OpenCode, Pi, and Antigravity flowing into Agent Session Manager">
</p>

<h1 align="center">Agent Session Manager</h1>

<p align="center">
  Browse local AI coding sessions, manage configuration profiles, and track usage on macOS.
</p>

<p align="center">
  <a href="https://github.com/yk-liang/agent-session-manager/releases/latest"><img src="docs/images/download.svg" alt="Download for macOS"></a>
</p>

- **Sessions (会话)** — Browse by project or search messages. Read conversations in Markdown, jump between prompts, or resume in your terminal. Choose a terminal from the macOS menu bar: **Agent Session Manager → 设置…** (⌘,).
- **Configuration (配置)** — Save profiles, preview changes before applying them, and restore backups.
- **Usage (用量)** — Compare token usage, request counts, and estimated costs. Inspect individual requests and set custom model prices.

![Session list and conversation view](docs/images/sessions.png)

<details>
<summary>Configuration and usage screenshots</summary>

![Configuration profiles and file preview](docs/images/configuration.png)

![Usage analysis](docs/images/usage.png)

![Request records](docs/images/requests.png)

</details>

## Install

Requires **macOS 13 or later** on Apple silicon or Intel. Download the universal DMG, open it, and drag **Agent Session Manager** to **Applications**. [Releases](https://github.com/yk-liang/agent-session-manager/releases/latest)

The app supports **in-app updates**: when a new stable release is published on GitHub, an update icon appears in the bottom of the sidebar so you can review release notes, verify the signed update archive, replace the app, and relaunch directly in-app. You can also check manually via **Agent Session Manager → 检查更新…** or toggle automatic checks in **设置…** (⌘,). Installations on `v0.1.41` or earlier need one final manual update to a build with the updater enabled.

Apple has not notarized the release. If macOS blocks the first launch, verify the download source before allowing the app to open. [Apple’s instructions](https://support.apple.com/en-us/102445)
Because releases use ad-hoc signing, macOS permissions or endpoint security tools may ask you to re-allow access after an in-app update.

## Using the app

- Select an agent to browse its local sessions. Turn on **已归档 (Archived)** to see archived Codex, OpenCode, and Antigravity sessions. The app can archive and unarchive Codex sessions. Resuming in Terminal requires the agent’s command-line tool.
- Press **⌘F** to find text in the current session. Open a search result with a message snippet to see the query and match count automatically. Editing the query here leaves the session list unchanged. Press **Enter** or **⌘G** for the next match, hold **Shift** to go back, or press **Esc** to close. Both searches cover the session’s own user, assistant, and agent messages.
- **空会话 (Empty sessions)** appears when **全部会话 (All sessions)** or the selected project contains at least one empty session. Archived sessions count only while **已归档 (Archived)** is on. Search does not affect whether the checkbox appears, and it stays available while checked so you can turn it off.
- The Qoder session list includes both Qoder and Qoder CN. When both have sessions, a `CN` badge precedes the model on Qoder CN sessions. Each edition has its own configuration and usage records.
- In the Qoder session list, **清理空会话 (Clean up empty sessions)** previews verified empty sessions in the selected project, or in all projects under **全部会话 (All sessions)**. Sessions with only initialization logs or known state without a transcript can qualify. The list shows why each qualifies, along with its project and last modification time. Recently updated or unverifiable sessions are kept.
- Codex also supports **清理空会话 (Clean up empty sessions)** while clients are running. Only standalone sessions whose logs contain a single initialization record, whose index and relationships pass verification, and that have not changed in the last 24 hours qualify. Each session is rechecked before requesting native permanent deletion and is skipped if it changed or has a writer lock conflict.
- With an Antigravity CLI that supports `agy conversations clean`, the Antigravity session list also offers **清理空会话 (Clean up empty sessions)** for CLI-managed sessions. Only initialized, idle, standalone sessions that were never used and have not changed in the last 24 hours qualify. Sessions that are titled, annotated, archived, linked to another session, or unverifiable are kept. Each session is rechecked before `agy` permanently deletes it and is skipped if it changed or is in use.
- Below the message statistics, session cards show `branch` for a forked branch (Codex and Antigravity), `side chat` for a saved Codex side chat, and `side question` for a saved Antigravity side question alongside the child-session control and project path. Shared history starts collapsed. Click the dashed line in the conversation or outline to expand it. Enable Context to inspect `AGENTS.md` instructions loaded by Codex and fork or side-conversation boundary notices.
- Codex execution sessions appear alongside ordinary sessions. Subagent sessions nest under their parent. Click the child-session count on a card to expand them. Deleting a session also deletes its descendants. A subagent’s inherited context starts collapsed.
- Deleting a Codex, OpenCode, or Antigravity CLI session is permanent. Antigravity deletion requires `agy conversations clean` and only applies to sessions in its managed directory. Other deletable sessions go to the Trash.
- The app syncs usage while it is open. The first sync may take a few minutes. Synced usage remains available after a session is deleted.
- To work with sessions on a Linux server, give it a `Host` alias in `~/.ssh/config`, then turn it on under **远程主机 (Remote hosts)** in **设置… (Settings)**. A host switcher appears at the top of the sidebar. While the server is reachable, sessions, configuration, and usage work as they do locally; nothing from the server is stored on your Mac. On the first connection the app uploads a small helper to `~/.cache/com.liangyukun.agent-session-manager/` on the server. If the server needs a password or host-key confirmation, click **在终端中登录 (Log in in Terminal)** and log in once; the app then reuses that SSH connection. Remote costs use the model prices set on your Mac. Resuming a remote session opens `ssh` in your terminal.

### Ephemeral session usage

Track usage from ephemeral sessions on your Mac even while the app is closed. It syncs the next time you open the app. This is off by default. Turn each source on or off under **临时会话用量 (Ephemeral session usage)** in **设置… (Settings)**; your usual commands stay the same.

| Source | Supported runs | What gets installed |
| --- | --- | --- |
| Codex | `codex exec --ephemeral` | User hook |
| Claude Code | `claude -p --no-session-persistence` | User-level mod |
| Pi | `pi --no-session` | User extension |
| OpenCode v2 | Server started with `OPENCODE_DB=:memory:` | Global server plugin |

- **Taking effect:** Restart the affected client or server after enabling or removing a source. For Codex, also run `/hooks` and trust the new hook.
- **Privacy:** Only the model and provider, session and request IDs, time, token usage, and whether the request failed are recorded. Conversations, tool content, working directories, credentials, and error text are not.
- **Limits:** Remote hosts are not supported. Usage from before you enabled a source cannot be recovered, and nothing is recorded if the installed component is not loaded or is disabled, or if the client returns no usage.
- **Costs:** Special rates are estimated only from the fields the client returns.
- **Compatibility:** Verified with Codex 0.180.0, Claude Code 2.1.358, Pi 1.12.0, and OpenCode 2.6.7. These are not minimum versions.
- **Removal:** Recorded usage is kept. Before uninstalling Agent Session Manager, remove any installed components in Settings.

## Help and development

Include the app version, agent version, and steps to reproduce when reporting a problem. If you include diagnostics, review any local paths before sharing them. [Report an issue](https://github.com/yk-liang/agent-session-manager/issues)

For data locations, build instructions, and tests, see the [development guide](docs/DEVELOPMENT.md).

## License

[MIT](LICENSE). Agent Session Manager draws on work from [agent-session-cleaner](https://github.com/haowang02/agent-session-cleaner), [ccusage](https://github.com/ccusage/ccusage), and [agent-events](https://github.com/haowang02/agent-events). See the [third-party licenses](public/licenses).
