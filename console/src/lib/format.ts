// Figures and times, in the console's terse style: "today 14:20", "10 Nov 09:02", "9 d",
// "in 7 h", "1,284". Tabular numerals come from CSS.

const nf = new Intl.NumberFormat("en");
const nf1 = new Intl.NumberFormat("en", { maximumFractionDigits: 1 });
const time = new Intl.DateTimeFormat("en-GB", { hour: "2-digit", minute: "2-digit" });
const timeS = new Intl.DateTimeFormat("en-GB", { hour: "2-digit", minute: "2-digit", second: "2-digit" });
const dayMonth = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "short" });
const full = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "short", year: "numeric" });

type When = Date | string | number;

/** Unix seconds, an ISO string or a Date. */
export function toDate(d: When): Date {
  return typeof d === "number" ? new Date(d * 1000) : new Date(d);
}

function startOfDay(d: Date): number {
  return new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
}

/** "today 14:20", "yesterday 16:20", "10 Nov 09:02", "3 Feb 2025". */
export function when(d: When, now = new Date()): string {
  const v = toDate(d);
  if (Number.isNaN(v.getTime())) return "unknown";
  const days = Math.round((startOfDay(now) - startOfDay(v)) / 86_400_000);
  if (days === 0) return "today " + time.format(v);
  if (days === 1) return "yesterday " + time.format(v);
  if (v.getFullYear() !== now.getFullYear()) return full.format(v);
  return dayMonth.format(v) + " " + time.format(v);
}

/** Just the clock: "14:02". */
export function clock(d: When, seconds = false): string {
  const v = toDate(d);
  return Number.isNaN(v.getTime()) ? "unknown" : (seconds ? timeS : time).format(v);
}

/** "20 Nov 2026". */
export function date(d: When): string {
  const v = toDate(d);
  return Number.isNaN(v.getTime()) ? "unknown" : full.format(v);
}

/** A span: "4 s", "22 min", "7 h", "12 d". */
export function span(seconds: number): string {
  const s = Math.max(0, Math.round(seconds));
  if (s < 60) return `${s} s`;
  if (s < 3600) return `${Math.round(s / 60)} min`;
  if (s < 86_400 * 2) return `${Math.round(s / 3600)} h`;
  return `${Math.floor(s / 86_400)} d`;
}

/** Relative to now: "in 7 h", "4 s ago". */
export function relative(d: When, now = Date.now()): string {
  const diff = (toDate(d).getTime() - now) / 1000;
  if (Number.isNaN(diff)) return "unknown";
  return diff >= 0 ? `in ${span(diff)}` : `${span(-diff)} ago`;
}

/** A configured duration in seconds: "90 s", "10 m", "1 h", "500 ms". */
export function setting(seconds: number): string {
  if (seconds < 1) return `${Math.round(seconds * 1000)} ms`;
  if (seconds < 60 || seconds % 60) return `${nf1.format(seconds)} s`;
  if (seconds < 3600 || seconds % 3600) return `${seconds / 60} m`;
  if (seconds < 86_400 || seconds % 86_400) return `${seconds / 3600} h`;
  return `${seconds / 86_400} d`;
}

export function count(n: number): string {
  return nf.format(n);
}

export function decimal(n: number): string {
  return nf1.format(n);
}

/** [value, unit], so the unit can be set smaller: ["41.2", "MB"]. Units are 1024-based,
 *  as in the configuration (`64m` reads "64 MB"). */
export function bytesParts(n: number): [string, string] {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let v = n;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return [i === 0 || v >= 100 || Number.isInteger(v) ? String(Math.round(v)) : nf1.format(v), units[i] ?? "B"];
}

export function bytes(n: number): string {
  return bytesParts(n).join(" ");
}

/** Short hash for display. */
export function short(sha: string | null | undefined): string {
  return sha ? sha.slice(0, 8) : "";
}

export function plural(n: number, one: string, many = one + "s"): string {
  return `${count(n)} ${n === 1 ? one : many}`;
}
