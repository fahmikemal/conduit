// Pages for long tables: the slice to show and the page numbers to offer.

export const PAGE_SIZES = [10, 25, 50, 100] as const;

export interface Paged<T> {
  rows: T[];
  /** 1-based, clamped into range. */
  page: number;
  pages: number;
  /** 1-based index of the first and last row shown (0 and 0 when empty). */
  from: number;
  to: number;
  total: number;
}

export function paged<T>(list: readonly T[], page: number, size: number): Paged<T> {
  const total = list.length;
  const pages = Math.max(1, Math.ceil(total / size));
  const p = Math.min(Math.max(1, Math.floor(page) || 1), pages);
  const start = (p - 1) * size;
  const rows = list.slice(start, start + size);
  return { rows, page: p, pages, from: total ? start + 1 : 0, to: start + rows.length, total };
}

/** Page numbers to offer: the first, the last, and the current one with its neighbours; null
 * marks a gap. */
export function pageList(page: number, pages: number): (number | null)[] {
  if (pages <= 7) return Array.from({ length: pages }, (_, i) => i + 1);
  const keep = new Set([1, pages, page - 1, page, page + 1]);
  if (page <= 3) [2, 3, 4].forEach((n) => keep.add(n));
  if (page >= pages - 2) [pages - 3, pages - 2, pages - 1].forEach((n) => keep.add(n));
  const out: (number | null)[] = [];
  let prev = 0;
  for (const n of [...keep].filter((n) => n >= 1 && n <= pages).sort((a, b) => a - b)) {
    if (n - prev > 1) out.push(null);
    out.push(n);
    prev = n;
  }
  return out;
}
