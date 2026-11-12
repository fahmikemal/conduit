// How revisions read in lists: who made them and how.

import type { Revision } from "./types";

export function revisionWho(r: Revision): string {
  switch (r.source) {
    case "external":
      return "File edit";
    case "startup":
      return "Process start";
    default:
      return actorName(r.actor) || r.source;
  }
}

/** `user:root` → `root`, `token:deploy` → `deploy`, `system:conduit` → `conduit`. */
export function actorName(label: string): string {
  return label.replace(/^(user|token|system|cli):/, "");
}

export function revisionHow(r: Revision): string {
  return r.source === "rollback" ? "rollback" : r.source;
}
