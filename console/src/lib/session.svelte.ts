// Who is signed in. Authorization is the backend's; this only decides what to show.

import { ApiError, get, onSessionLost, send, setCsrf } from "./api";
import { clearDraft, draft } from "./draft.svelte";
import type { Role } from "./types";

export type SessionState = "loading" | "anonymous" | "setup" | "expired" | "authenticated" | "unavailable";

interface SessionAnswer {
  authenticated: boolean;
  setup_required?: boolean;
  /** Signed out: the single sign-on provider, when configured. Signed in: an SSO account. */
  sso?: { label: string } | boolean | null;
  /** Signed out: the running conduit's version, for the sign-in screen. */
  version?: string;
  /** Signed out: whether this client may sign in with a password (admin.management.password_login). */
  password_login?: boolean;
  name?: string;
  role?: Role;
  kind?: string;
  expires_at?: number | null;
  csrf_token?: string | null;
}

export const session = $state({
  state: "loading" as SessionState,
  name: "",
  role: "viewer" as Role,
  expiresAt: null as number | null,
  error: "",
  /** The provider to offer on the sign-in screen, if any. */
  ssoLabel: null as string | null,
  /** The signed-in account comes from the provider (no password here, role from there). */
  ssoAccount: false,
  /** The running conduit's version, as the signed-out answer states it. */
  version: "",
  /** The password form may be used from here; off when sign-in is single sign-on only. */
  passwordLogin: true,
  /**
   * ssoLabel and passwordLogin come from a signed-out answer. A console opened while signed in
   * never received one, so after the session ends they must be asked for again before the
   * sign-in screen offers anything.
   */
  signInKnown: false,
});

export function isAdmin(): boolean {
  return session.state === "authenticated" && session.role === "admin";
}

function apply(a: SessionAnswer): void {
  if (a.authenticated) {
    session.state = "authenticated";
    session.name = a.name ?? "";
    // A draft survives signing in again, but never reaches another account.
    if (draft.base !== null && draft.owner !== session.name) clearDraft();
    session.role = a.role ?? "viewer";
    session.expiresAt = a.expires_at ?? null;
    session.ssoAccount = a.sso === true;
    session.signInKnown = false;
    setCsrf(a.csrf_token ?? null);
  } else {
    session.state = a.setup_required ? "setup" : session.state === "expired" ? "expired" : "anonymous";
    session.ssoLabel = typeof a.sso === "object" && a.sso ? a.sso.label : null;
    session.version = a.version ?? "";
    session.passwordLogin = a.password_login ?? true;
    session.signInKnown = true;
    setCsrf(null);
  }
}

export async function refresh(): Promise<void> {
  try {
    apply(await get<SessionAnswer>("/api/v1/auth/session"));
    session.error = "";
  } catch (e) {
    session.state = "unavailable";
    session.error = e instanceof ApiError ? e.message : String(e);
  }
}

export async function login(username: string, password: string): Promise<void> {
  await send<SessionAnswer>("POST", "/api/v1/auth/login", { username, password });
  // The login answer carries the CSRF token but not the full identity: ask for it.
  session.state = "loading";
  await refresh();
}

export async function logout(): Promise<void> {
  let providerLogout: string | null = null;
  try {
    const r = await send<{ logout_url?: string | null }>("POST", "/api/v1/auth/logout", {});
    providerLogout = r?.logout_url ?? null;
  } catch {
    // Signed out locally either way; the server session ends by itself.
  } finally {
    setCsrf(null);
    clearDraft();
    session.state = "anonymous";
    session.ssoAccount = false;
  }
  // The provider's session too, when conduit is set up for it: it sends the browser back.
  if (providerLogout) location.assign(providerLogout);
  else await refresh();
}

// Any 401 after sign-in means the session ended (expiry, revocation, role change).
// Ask again how to sign in from here: the signed-in answer did not say (single sign-on label,
// password_login), and the defaults would offer a password form that this client may not use.
onSessionLost(() => {
  if (session.state === "authenticated") {
    session.state = "expired";
    session.signInKnown = false;
    setCsrf(null);
    void refresh();
  }
});
