import { useCallback, useLayoutEffect, useRef } from "react";

/** 引用不变、始终执行最新逻辑的事件处理函数，供 memo 组件使用；不能在渲染期间调用。 */
export function useStableCallback<Args extends unknown[], Result>(callback: (...args: Args) => Result) {
  const latest = useRef(callback);
  useLayoutEffect(() => { latest.current = callback; });
  return useCallback((...args: Args) => latest.current(...args), []);
}
