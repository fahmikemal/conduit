// The configuration draft outlives the editor screen (leave and come back, it is still
// there) and an expired session (sign in again, it is still there), but not the page, a
// sign-out or another account: it may hold secrets typed in place of placeholders, so it
// lives in memory only and belongs to the account that started it.

import type { Validation } from "./types";

export const draft = $state({
  /** The account that started the draft. */
  owner: "",
  /** The revision the draft was started from, and its (redacted) document. */
  base: null as number | null,
  original: "",
  text: "",
  validation: null as Validation | null,
  /** The text the validation is for; editing invalidates it. */
  validatedText: "",
  /** One idempotency key per apply attempt of one text. */
  applyKey: "",
  applyText: "",
});

export function startDraft(owner: string, base: number, doc: string): void {
  draft.owner = owner;
  draft.base = base;
  draft.original = doc;
  draft.text = doc;
  draft.validation = null;
  draft.validatedText = "";
  draft.applyKey = "";
  draft.applyText = "";
}

export function clearDraft(): void {
  draft.base = null;
  draft.owner = draft.original = draft.text = draft.validatedText = draft.applyKey = draft.applyText = "";
  draft.validation = null;
}

export function dirty(): boolean {
  return draft.base !== null && draft.text !== draft.original;
}

addEventListener("beforeunload", (e) => {
  if (dirty()) e.preventDefault();
});
