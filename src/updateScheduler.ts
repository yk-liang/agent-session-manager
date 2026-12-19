export const INITIAL_CHECK_DELAY_MS = 5_000;
export const PERIODIC_CHECK_INTERVAL_MS = 6 * 60 * 60 * 1000;
export const FOCUS_COOLDOWN_MS = 60 * 60 * 1000;

export interface SchedulerClock {
  now: () => number;
  later: (callback: () => void, delayMs: number) => number;
  cancel: (id: number) => void;
}

const defaultClock: SchedulerClock = {
  now: () => Date.now(),
  later: (callback, delayMs) => window.setTimeout(callback, delayMs),
  cancel: id => window.clearTimeout(id),
};

/** 静默检查调度：启动延迟 5 秒、周期 6 小时、切回前台冷却 1 小时，始终单飞互斥。 */
export class UpdateCheckScheduler {
  private readonly check: () => Promise<void>;
  private readonly clock: SchedulerClock;
  private enabled = false;
  private disposed = false;
  private inFlight = false;
  private initialDone = false;
  private lastCompletedAt: number | null = null;
  private timer: number | null = null;

  constructor(check: () => Promise<void>, clock: SchedulerClock = defaultClock) {
    this.check = check;
    this.clock = clock;
  }

  setEnabled(enabled: boolean) {
    if (this.disposed || this.enabled === enabled) return;
    this.enabled = enabled;
    if (!enabled) {
      this.clearTimer();
      return;
    }
    this.scheduleNext();
  }

  notifyFocus() {
    if (this.disposed || !this.enabled || this.inFlight || !this.initialDone) return;
    if (this.lastCompletedAt !== null && this.clock.now() - this.lastCompletedAt < FOCUS_COOLDOWN_MS) return;
    void this.runCheck();
  }

  recordManualCheckFinished() {
    if (this.disposed) return;
    this.initialDone = true;
    this.lastCompletedAt = this.clock.now();
    if (this.enabled && !this.inFlight) this.scheduleNext();
  }

  dispose() {
    this.disposed = true;
    this.enabled = false;
    this.clearTimer();
  }

  private clearTimer() {
    if (this.timer !== null) {
      this.clock.cancel(this.timer);
      this.timer = null;
    }
  }

  private scheduleNext() {
    this.clearTimer();
    if (this.disposed || !this.enabled || this.inFlight) return;
    let delay = INITIAL_CHECK_DELAY_MS;
    if (this.initialDone) {
      const elapsed = this.lastCompletedAt === null ? 0 : Math.max(0, this.clock.now() - this.lastCompletedAt);
      delay = Math.max(0, PERIODIC_CHECK_INTERVAL_MS - elapsed);
    }
    this.timer = this.clock.later(() => {
      this.timer = null;
      void this.runCheck();
    }, delay);
  }

  private async runCheck() {
    if (this.disposed || !this.enabled || this.inFlight) return;
    this.clearTimer();
    this.inFlight = true;
    try {
      await this.check();
    } catch {
      // 静默检查的异常由调用方吞掉，仍推进冷却时间避免失败风暴。
    } finally {
      this.inFlight = false;
      this.initialDone = true;
      this.lastCompletedAt = this.clock.now();
      if (!this.disposed && this.enabled) this.scheduleNext();
    }
  }
}
