import { downloadPercent, formatBytes } from "../updateModel";

export default function UpdateProgress({
  downloadedBytes,
  totalBytes,
  compact = false,
}: {
  downloadedBytes: number;
  totalBytes: number | null;
  compact?: boolean;
}) {
  const percent = downloadPercent(downloadedBytes, totalBytes);
  return (
    <div
      className={compact ? "update-progress-wrap compact" : "update-progress-wrap"}
      role="status"
      aria-live="polite"
    >
      <div
        className="update-progress-track"
        role="progressbar"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={percent ?? undefined}
      >
        <div
          className={`update-progress-fill${percent === null ? " indeterminate" : ""}`}
          style={percent !== null ? { width: `${percent}%` } : undefined}
        />
      </div>
      <div className="update-progress-meta">
        <span>
          {totalBytes && totalBytes > 0
            ? `${formatBytes(downloadedBytes)} / ${formatBytes(totalBytes)}`
            : `已下载 ${formatBytes(downloadedBytes)}`}
        </span>
        {percent !== null && <span>{percent}%</span>}
      </div>
    </div>
  );
}
