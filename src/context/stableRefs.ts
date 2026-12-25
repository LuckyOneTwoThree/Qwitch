import { deepEqual } from "./poolStore/helpers";

/**
 * 稳定数组与元素引用：IPC 快照每次反序列化都会产生全新对象，
 * 内容未变时复用旧引用，让下游 memo / useMemo 真正生效。
 */
export function stabilizeByKey<T>(
  prev: T[],
  next: T[],
  keyOf: (item: T) => string
): T[] {
  if (prev.length === 0) return next;
  const prevByKey = new Map<string, T>();
  for (const item of prev) prevByKey.set(keyOf(item), item);
  let changed = prev.length !== next.length;
  const result = next.map((item, index) => {
    const old = prevByKey.get(keyOf(item));
    if (old && deepEqual(old, item)) {
      if (prev[index] !== old) changed = true;
      return old;
    }
    changed = true;
    return item;
  });
  return changed ? result : prev;
}
