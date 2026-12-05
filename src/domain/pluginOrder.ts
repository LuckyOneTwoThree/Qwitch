/**
 * 在「已启用」子序列内上移/下移一个插件，返回该方向的完整顺序。
 *
 * 停用插件仍保留在原顺序里：移动时只交换两个已启用插件的位置，
 * 其余（含停用项）保持不动，避免重新启用后位置漂移。
 */
/** 把 `from` 位置的插件移动到 `to` 位置，返回新数组。 */
export function reorderIds(
  ids: ReadonlyArray<string>,
  from: number,
  to: number
): string[] {
  if (
    from === to ||
    from < 0 ||
    to < 0 ||
    from >= ids.length ||
    to >= ids.length
  ) {
    return [...ids];
  }
  const next = [...ids];
  const [moved] = next.splice(from, 1);
  next.splice(to, 0, moved);
  return next;
}

export function moveWithinEnabled(
  orderedIds: ReadonlyArray<string>,
  enabledIds: ReadonlySet<string>,
  pluginId: string,
  delta: -1 | 1
): string[] {
  const currentIndex = orderedIds.indexOf(pluginId);
  if (currentIndex < 0) return [...orderedIds];

  const enabledPositions = orderedIds
    .map((id, index) => (enabledIds.has(id) ? index : -1))
    .filter((index) => index >= 0);
  const at = enabledPositions.indexOf(currentIndex);
  const target = at + delta;
  if (at < 0 || target < 0 || target >= enabledPositions.length) {
    return [...orderedIds];
  }

  const next = [...orderedIds];
  const swapIndex = enabledPositions[target];
  [next[currentIndex], next[swapIndex]] = [next[swapIndex], next[currentIndex]];
  return next;
}
