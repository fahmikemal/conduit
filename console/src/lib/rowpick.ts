// Rows that open or select something: the row's first cell holds the control that does it (a
// `.rowbtn` button or an `a.rowlink` link), which keyboard and screen-reader users use as
// before. For a pointer, a click anywhere else in the row does the same, unless it lands on
// another control (Purge, Edit), selects text, or asks the browser for a new tab.

const OTHER = "a, button, input, select, textarea, label, summary, [role=button], [contenteditable]";

export function rowPick(node: HTMLElement): { destroy(): void } {
  node.classList.add("pick");
  const onClick = (e: MouseEvent) => {
    if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    const target = e.target as Element;
    if (target.closest(OTHER)) return;
    if (getSelection()?.toString()) return;
    const row = target.closest("tr");
    if (!row || !node.contains(row)) return;
    row.querySelector<HTMLElement>(".rowbtn, a.rowlink")?.click();
  };
  node.addEventListener("click", onClick);
  return { destroy: () => node.removeEventListener("click", onClick) };
}
