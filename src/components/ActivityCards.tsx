import { useContext, type ReactNode } from "react";
import { Brain, FileOutput, ListCollapse } from "lucide-react";
import { activityItems, browseSteps, errorSummary, pollOp, resultStatus, type ToolItem } from "../activity";
import type { SessionBlock } from "../sessionContent";
import { CommandCard, ScriptCard } from "./CommandCards";
import { ExecCard } from "./ExecCard";
import Collapsible from "./Collapsible";
import { DetailState } from "./DetailState";
import { browseTarget, BrowseCard, ChangeCard } from "./FileCards";
import { LongText } from "./MessageParts";
import { Status, TypeIcon } from "./OpCard";
import { GenericToolCard, semanticView, SemanticToolCard, SkillCard } from "./SemanticCards";
import { ToolOutput } from "./ToolSections";
import { WebFetchCard, WebSearchCard } from "./WebCards";

export function ActivityList({ parts }: { parts: SessionBlock[] }) {
  return <>{activityItems(parts).map(entry => {
    switch (entry.type) {
      case "thinking": return <ThinkingCard key={entry.key} part={entry.part} />;
      case "result": return <OrphanResult key={entry.key} part={entry.part} />;
      case "browse": return <BrowseGroup key={entry.key} id={entry.key} items={entry.items} />;
      case "poll": return <PollGroup key={entry.key} id={entry.key} items={entry.items} />;
      default: return <ToolCard key={entry.item.key} item={entry.item} />;
    }
  })}</>;
}

function ThinkingCard({ part }: { part: SessionBlock }) {
  const { markdown } = useContext(DetailState);
  const text = part.content.thinking ?? "";
  return <Collapsible id={part.key} className="thinking" head={<>
    <TypeIcon icon={Brain} label="思考过程" />
    <span className="collapsible-preview closed-only">{text.trim().replace(/\s+/g, " ").slice(0, 240)}</span>
  </>}>
    <LongText text={text} code markdown={markdown} />
  </Collapsible>;
}

/** 找不到调用的结果单独成卡。 */
function OrphanResult({ part }: { part: SessionBlock }) {
  const status = resultStatus(part.content);
  const failed = status === "error" || status === "denied";
  return <Collapsible id={part.key} className={`tool${failed ? " error" : ""}`} head={<>
    <TypeIcon icon={FileOutput} label="工具输出" />
    <span className="collapsible-status"><Status status={status}
      exit={part.content.exit_code} reason={failed || status === "cancelled" ? errorSummary(part.content) : undefined} /></span>
  </>}>
    <ToolOutput result={part.content} status={status} />
  </Collapsible>;
}

function ToolCard({ item }: { item: ToolItem }) {
  const { op } = item;
  if (!op) return <GenericToolCard item={item} />;
  switch (op.kind) {
    case "read": case "search": case "find": case "list": return <BrowseCard item={item} />;
    case "edit": case "write": case "delete": return <ChangeCard item={item} op={op} />;
    case "shell": return op.steps?.length ? <BrowseCard item={item} /> : <CommandCard item={item} op={op} />;
    case "script": return <ScriptCard item={item} op={op} />;
    case "exec": return <ExecCard item={item} op={op} />;
    case "skill": return <SkillCard item={item} op={op} />;
    case "web_search": return <WebSearchCard item={item} op={op} />;
    case "web_fetch": return <WebFetchCard item={item} op={op} />;
    default: return <SemanticToolCard item={item} op={op} />;
  }
}

/** 相邻的同类调用合成一张，展开后逐个查看。 */
function CallGroup({ id, items, title, children }: { id: string; items: ToolItem[]; title: string; children?: ReactNode }) {
  return <Collapsible id={id} className="tool call-group" head={<>
    <TypeIcon icon={ListCollapse} label={`合并了 ${items.length} 次调用`} tone="dim" />
    <span className="call-group-title">{title}</span>
    {children}
    <span className="collapsible-status">
      <span className="tool-tag">{items.length} 次调用</span>
    </span>
  </>}>
    {items.map(item => <ToolCard key={item.key} item={item} />)}
  </Collapsible>;
}

/** 对同一后台会话的连续轮询。 */
function PollGroup({ id, items }: { id: string; items: ToolItem[] }) {
  const { cwd } = useContext(DetailState);
  const { label, summary } = semanticView(pollOp(items[0].op)!, cwd);
  return <CallGroup id={id} items={items} title={`${label} ${summary}`} />;
}

/** 相邻的读取、搜索、查找、列目录：标题统计各类次数。 */
function BrowseGroup({ id, items }: { id: string; items: ToolItem[] }) {
  const { cwd } = useContext(DetailState);
  const steps = items.flatMap(item => browseSteps(item.op) ?? []);
  const count = (kind: string) => steps.filter(step => step.kind === kind).length;
  const files = new Set(steps.flatMap(step => step.kind === "read" ? [step.path] : [])).size;
  const title = [files && `读取 ${files} 个文件`, count("search") && `搜索 ${count("search")} 次`,
    count("find") && `查找 ${count("find")} 次`, count("list") && `列出 ${count("list")} 次`].filter(Boolean).join("，");
  const names = new Map<string, Set<string>>();
  for (const step of steps) {
    const target = browseTarget(step, cwd);
    const titles = names.get(target.name) ?? new Set();
    if (target.title) titles.add(target.title);
    if (target.dirTitle) titles.add(target.dirTitle);
    names.set(target.name, titles);
  }
  return <CallGroup id={id} items={items} title={title}>
    <span className="browse-names">
      {[...names].slice(0, 4).map(([name, titles]) => <code key={name} title={[...titles].join("\n") || undefined}>{name}</code>)}
      {names.size > 4 && <span>+{names.size - 4}</span>}
    </span>
  </CallGroup>;
}
