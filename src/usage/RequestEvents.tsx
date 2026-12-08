import { useCallback, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ChevronFirst, ChevronLast, ChevronLeft, ChevronRight, LoaderCircle } from "lucide-react";
import { useDelayedBusy } from "../useDelayedBusy";
import type { AgentInfo, HostId } from "../types";
import type { EventQuery, RequestEvent, RequestFilters, RequestOutcome } from "./types";
import { formatCount } from "./format";
import { summaryQuery, type UsagePeriod } from "./range";
import { REQUEST_OUTCOMES, REQUEST_OUTCOME_IDS } from "./trend";
import { shortPath } from "../utils";
import UiIcon from "../components/UiIcon";
import { ModelIcon } from "../components/BrandIcon";
import Notice from "../components/Notice";
import Dropdown from "../components/Dropdown";
import { useRequestPage } from "./useRequestPage";
import RequestTable from "./RequestTable";
import RequestTimeline from "./RequestTimeline";
import OrphanCleanupDialog from "./OrphanCleanupDialog";
import { defaultRequestSelection, REQUEST_PAGE_SIZES, type RequestSelection } from "../uiPreferences";
import { useUiPreference } from "../useUiPreference";

interface Props {
  host: HostId;
  agents: AgentInfo[];
  period: UsagePeriod;
  now: Date;
  agent: string;
  revision: string;
  showToast: (message: string) => void;
  onOpenSession: (event: RequestEvent, signal: AbortSignal) => void;
  syncing?: boolean;
}

const pageSizeOptions = REQUEST_PAGE_SIZES.map(size => ({ id: String(size), name: `${size} 条/页` }));
const SEARCH_THRESHOLD = 8;
const EMPTY_FILTERS: RequestFilters = { models: {}, projects: {}, results: {} };

const allOption = "all";
const filterKey = (value: string | null) => value === null ? allOption : `value:${value}`;
const filterValue = (option: string) => option === allOption ? null : option.slice(6);

function filterOptions(
  counts: Record<string, number>,
  selected: string | null,
  allLabel: string,
  label: (id: string) => string = id => id,
  knownIds = Object.keys(counts),
) {
  const ids = new Set(knownIds);
  if (selected !== null) ids.add(selected);
  const entries = [...ids].sort((a, b) => (counts[b] ?? 0) - (counts[a] ?? 0) || label(a).localeCompare(label(b)));
  return [
    { id: allOption, name: allLabel, count: Object.values(counts).reduce((sum, count) => sum + count, 0) },
    ...entries.map(id => ({ id: filterKey(id), name: label(id), count: counts[id] ?? 0 })),
  ];
}

export default function RequestEvents({ host, agents, period, now, agent, revision, showToast, onOpenSession, syncing = false }: Props) {
  const [localRequestFilters, setLocalRequestFilters] = useUiPreference("requestFilters");
  const [remoteSelection, setRemoteSelection] = useState<RequestSelection>(defaultRequestSelection);
  const selection = host === null
    ? ((Object.prototype.hasOwnProperty.call(localRequestFilters, agent) ? localRequestFilters[agent] : undefined) ?? defaultRequestSelection)
    : remoteSelection;
  const onSelectionChange = (filters: RequestSelection) => {
    if (host === null) {
      setLocalRequestFilters(current => ({ ...current, [agent]: filters }));
      return;
    }
    setRemoteSelection(filters);
  };
  const { model, project, status } = selection;
  const [{ requestPageSize: pageSize }, setUsage] = useUiPreference("usage");
  const [copyError, setCopyError] = useState("");
  const [showCleanup, setShowCleanup] = useState(false);
  const sessionJump = useRef<AbortController | null>(null);
  useLayoutEffect(() => () => sessionJump.current?.abort(), [host, agent, period, model, project, status, pageSize]);
  const openSession = useCallback((event: RequestEvent) => {
    sessionJump.current?.abort();
    const jump = new AbortController();
    sessionJump.current = jump;
    onOpenSession(event, jump.signal);
  }, [onOpenSession]);
  const finishCleanup = (removed: number) => {
    setShowCleanup(false);
    showToast(removed ? `已清理 ${formatCount(removed)} 条孤儿记录` : "没有符合条件的孤儿记录");
  };
  const { from, to } = summaryQuery(period, now);
  const query: EventQuery = {
    agent: agent === "all" ? undefined : agent,
    model: model ?? undefined,
    project: project ?? undefined,
    status: status ?? undefined,
    from, to, limit: pageSize,
  };
  const { filters, page, pageCount, pageInput, pageInputRef, setPageInput, table, onTableScroll,
    loading, navigating, error, retryLoad, goToPage, expandedRequestId, setExpandedRequestId } = useRequestPage(host, query, revision);
  const showLoading = useDelayedBusy(navigating);
  const events = page?.events ?? [];
  const copyFeedback = useMemo(() => ({
    onCopied: () => setCopyError(""),
    onError: () => setCopyError("复制失败，请重试。"),
  }), []);
  const changePage = (target: number) => {
    sessionJump.current?.abort();
    setCopyError("");
    goToPage(target);
  };
  const { models, projects, results } = filters ?? EMPTY_FILTERS;
  const modelOptions = filterOptions(models, model, "全部模型")
    .map(option => ({ ...option, icon: option.id !== "all" ? <ModelIcon id={filterValue(option.id) ?? ""} /> : undefined }));
  const projectOptions = filterOptions(projects, project, "全部项目", id => shortPath(id) || "项目未记录");
  const resultOptions = filterOptions(results, status, "全部结果", id => REQUEST_OUTCOMES[id as RequestOutcome].label, REQUEST_OUTCOME_IDS);
  const filtered = model !== null || project !== null || status !== null;
  return <section className="usage-section request-events" aria-label="请求记录">
    <div className="request-heading">
      <h2>请求记录</h2>
      <div className="request-filters">
        <Dropdown label="模型" className="request-filter" fill value={filterKey(model)} options={modelOptions} countUnit="条请求记录"
          searchLabel={modelOptions.length > SEARCH_THRESHOLD ? "搜索模型" : undefined} onChange={model => onSelectionChange({ ...selection, model: filterValue(model) })} />
        <Dropdown label="项目" className="request-filter" fill value={filterKey(project)} options={projectOptions} countUnit="条请求记录"
          searchLabel={projectOptions.length > SEARCH_THRESHOLD ? "搜索项目" : undefined} onChange={project => onSelectionChange({ ...selection, project: filterValue(project) })} />
        <Dropdown label="请求结果" value={filterKey(status)} options={resultOptions} countUnit="条请求记录"
          onChange={status => onSelectionChange({ ...selection, status: filterValue(status) as RequestSelection["status"] })} />
        {filtered && <button type="button" className="btn-ghost btn-accent" onClick={() => onSelectionChange(defaultRequestSelection)}>清除筛选</button>}
        <button type="button" className="btn-ghost" onClick={() => setShowCleanup(true)} disabled={!agents.length}>清理孤儿记录</button>
      </div>
    </div>
    <div className="request-table-wrap" ref={table} onScroll={onTableScroll} tabIndex={0} role="region" aria-label="请求记录表" aria-busy={loading}>
      {page && events.length > 0 && <RequestTable page={page} agents={agents} expandedRequestId={expandedRequestId}
        onExpand={setExpandedRequestId} onOpenSession={openSession} copyFeedback={copyFeedback} />}
      {!events.length && !error && <div className="request-empty">{loading ? "正在读取请求记录…" : syncing ? "正在同步历史用量…" : filtered ? "未找到匹配的请求" : "所选范围暂无请求记录"}</div>}
    </div>
    {error && <Notice tone="error" action={{ label: "重试", onClick: () => {
      sessionJump.current?.abort();
      retryLoad();
    }, disabled: navigating }}>无法读取请求记录：{error}</Notice>}
    {copyError && <Notice tone="error">{copyError}</Notice>}
    <div className="request-footer">
      {page?.timeline && page.total > 0 && <RequestTimeline
        timeline={page.timeline}
        pageTimes={events.map(e => e.time).filter(t => t > 0)}
        pageSize={page.pageSize}
        page={page.page}
        now={Date.now()}
        onJump={changePage}
      />}
      <div className="request-footer-row">
        <span className="request-range" role="status">
          {showLoading && <UiIcon icon={LoaderCircle} className="usage-spin" />}
          {page && (!syncing || page.total > 0) && (page.total ? `第 ${formatCount((page.page - 1) * page.pageSize + 1)}–${formatCount((page.page - 1) * page.pageSize + events.length)} 条，共 ${formatCount(page.total)} 条` : "共 0 条")}
          {syncing && page && page.total > 0 && <small className="request-syncing">历史用量同步中</small>}
        </span>
        {page && <nav className="request-pagination" aria-label="请求记录分页">
          <Dropdown compact label="每页请求数" value={String(pageSize)} options={pageSizeOptions}
            disabled={navigating} onChange={id => {
              const requestPageSize = REQUEST_PAGE_SIZES.find(size => String(size) === id);
              if (requestPageSize !== undefined) setUsage(current => ({ ...current, requestPageSize }));
            }} />
          <div className="request-page-controls">
            <button type="button" className="btn-icon btn-sm" aria-label="首页" title="首页" disabled={navigating || page.page <= 1} onClick={() => changePage(1)}><UiIcon icon={ChevronFirst} /></button>
            <button type="button" className="btn-icon btn-sm" aria-label="上一页" title="上一页" disabled={navigating || page.page <= 1} onClick={() => changePage(page.page - 1)}><UiIcon icon={ChevronLeft} /></button>
            <span className="request-page-number">第 {formatCount(page.page)} / {formatCount(pageCount)} 页</span>
            <button type="button" className="btn-icon btn-sm" aria-label="下一页" title="下一页" disabled={navigating || page.page >= pageCount} onClick={() => changePage(page.page + 1)}><UiIcon icon={ChevronRight} /></button>
            <button type="button" className="btn-icon btn-sm" aria-label="末页" title="末页" disabled={navigating || page.page >= pageCount} onClick={() => changePage(pageCount)}><UiIcon icon={ChevronLast} /></button>
          </div>
          <form className="request-jump" noValidate onSubmit={e => { e.preventDefault(); changePage(pageInput.trim() ? Number(pageInput) : page.page); }}>
            <label>前往<input ref={pageInputRef} className="control-input input-sm" aria-label="请求页码" type="number" inputMode="numeric" min={1} max={pageCount} value={pageInput} disabled={navigating} onChange={e => setPageInput(e.target.value)} /></label>
            <button type="submit" className="btn-sm" disabled={navigating}>跳转</button>
          </form>
        </nav>}
      </div>
    </div>
    {showCleanup && <OrphanCleanupDialog host={host} agents={agents} agent={agent} onCancel={() => setShowCleanup(false)}
      onComplete={finishCleanup} />}
  </section>;
}
