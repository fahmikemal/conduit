// One rows-per-page choice shared by every table, remembered in this browser (a per-viewer
// convenience; it falls back to 25 without storage).
import { PAGE_SIZES } from "./paging";

export { PAGE_SIZES, pageList, paged } from "./paging";
const KEY = "conduit.pageSize";

function stored(): number {
  try {
    const n = Number(localStorage.getItem(KEY));
    return (PAGE_SIZES as readonly number[]).includes(n) ? n : 25;
  } catch {
    return 25;
  }
}

export const pageSize = $state({ n: stored() });

export function setPageSize(n: number): void {
  pageSize.n = n;
  try {
    localStorage.setItem(KEY, String(n));
  } catch {
    // Private window or blocked storage: the choice lasts until the page reloads.
  }
}

