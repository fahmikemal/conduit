<script lang="ts">
  import Pager from "../components/Pager.svelte";
  import { paged, pageSize } from "../lib/paging.svelte";
  import Ask from "../components/Ask.svelte";
  import Confirm from "../components/Confirm.svelte";
  import Icon from "../components/Icon.svelte";
  import Loadable from "../components/Loadable.svelte";
  import { failure } from "../lib/actions";
  import { ApiError, get, send } from "../lib/api";
  import { relative, when } from "../lib/format";
  import { logout, session } from "../lib/session.svelte";
  import { toast } from "../lib/ui.svelte";
  import type { SessionInfo } from "../lib/types";

  let leaving = $state(false);
  let sessionsPage = $state(1);
  let current = $state("");
  let next = $state("");
  let busy = $state(false);
  let error = $state("");
  const nextBytes = $derived(new TextEncoder().encode(next).length);

  async function change(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    if (!current) return void (error = "Enter your current password");
    if (nextBytes < 12 || nextBytes > 256) return void (error = "The new password must be 12 to 256 bytes");
    if (next === current) return void (error = "The new password is the same as the current one");
    busy = true;
    error = "";
    try {
      await send("POST", "/api/v1/auth/password", { current_password: current, new_password: next });
      current = next = "";
      toast("ok", "Password changed", "Your other sessions ended");
      await load();
    } catch (err) {
      error = err instanceof ApiError && err.status === 401 ? "The current password is wrong" : failure(err);
    } finally {
      busy = false;
    }
  }

  let sessions = $state<SessionInfo[] | null>(null);
  let sError = $state<ApiError | null>(null);
  let sLoading = $state(true);
  async function load(): Promise<void> {
    try {
      sessions = (await get<{ sessions: SessionInfo[] }>("/api/v1/auth/sessions")).sessions;
      sError = null;
    } catch (e) {
      sError = e instanceof ApiError ? e : new ApiError(0, "network", String(e));
    } finally {
      sLoading = false;
    }
  }
  void load();

  async function revoke(s: SessionInfo): Promise<void> {
    try {
      await send("DELETE", `/api/v1/auth/sessions/${s.id}`, undefined);
      toast("ok", `Ended the session from ${s.client_ip}`);
    } catch (e) {
      toast("bad", "Could not end the session", failure(e));
    } finally {
      await load();
    }
  }

  function device(ua: string): string {
    const browser = /Firefox\//.test(ua) ? "Firefox" : /Edg\//.test(ua) ? "Edge" : /Chrome\//.test(ua) ? "Chrome" : /Safari\//.test(ua) ? "Safari" : /curl\//.test(ua) ? "curl" : "";
    const os = /Windows/.test(ua) ? "Windows" : /Mac OS X/.test(ua) ? "macOS" : /Android/.test(ua) ? "Android" : /iPhone|iPad/.test(ua) ? "iOS" : /Linux/.test(ua) ? "Linux" : "";
    return [browser, os].filter(Boolean).join(" · ");
  }
</script>

<div class="head">
  <div class="head-t">
    <h1 tabindex="-1">Account</h1>
    <div class="chips"><span class="chip id">{session.name}</span><span class="chip">{session.role}</span></div>
  </div>
  <button class="btn" type="button" aria-haspopup="dialog" onclick={() => (leaving = true)}><Icon name="signout" />Sign out</button>
</div>

<Ask bind:open={leaving} title="Sign out?" confirm="Sign out" run={logout}>
  <p>
    You will need to sign in again to use the console in this browser. Your other sessions stay signed in.
  </p>
</Ask>

<div class="cols rev">
  <section class="box" aria-labelledby="h-pass">
    <div class="box-h"><h2 id="h-pass">Password</h2></div>
    {#if session.ssoAccount}
      <div class="box-b">
        <span class="small">This account signs in through single sign-on. Its password, second factor and role are managed at the provider.</span>
      </div>
    {:else}
    <form class="box-b" onsubmit={change} novalidate>
      <input type="text" class="vh" name="username" autocomplete="username" value={session.name} readonly tabindex="-1" aria-hidden="true" />
      <div class="field">
        <label for="pw-now">Current</label>
        <input class="in" id="pw-now" name="current_password" type="password" autocomplete="current-password" bind:value={current} aria-invalid={error.startsWith("The current") || error.startsWith("Enter")} />
      </div>
      <div class="field">
        <label for="pw-new">New</label>
        <input class="in" id="pw-new" name="new_password" type="password" autocomplete="new-password" bind:value={next} aria-describedby="pw-hint" aria-invalid={error.startsWith("The new")} />
        <span class="hint" id="pw-hint">12 to 256 bytes{next ? ` · ${nextBytes} now` : ""}</span>
      </div>
      {#if error}<p class="hl c-bad" role="alert"><span class="g g-bad"></span>{error}</p>{/if}
      <div class="acts">
        <button class="btn pri" type="submit" disabled={busy} aria-busy={busy}>{#if busy}<span class="spin" aria-hidden="true"></span>{/if}Change password</button>
      </div>
      <span class="xs muted">Your other sessions end</span>
    </form>
    {/if}
  </section>

  <section class="box" aria-labelledby="h-sess">
    <div class="box-h">
      <h2 id="h-sess">Sessions</h2>
      {#if sessions}<span class="xs muted">{sessions.length} active</span>{/if}
    </div>
    <Loadable data={sessions} error={sError} loading={sLoading} retry={load} empty={sessions?.length === 0} emptyText="Signed in with a token: no sessions">
      {#snippet children(list)}
        <table class="tbl">
          <thead>
            <tr><th scope="col">Address</th><th scope="col">Started</th><th scope="col">Expires</th><th scope="col" class="num">Session</th></tr>
          </thead>
          <tbody>
            {#each paged(list, sessionsPage, pageSize.n).rows as s (s.id)}
              {@const d = device(s.user_agent)}
              <tr class:sel={s.current}>
                <td><span class="id strong">{s.client_ip}</span>{#if d}{" "}<span class="xs muted">{d}</span>{/if}</td>
                <td class="small muted c1">{when(s.created_at)}</td>
                <td class="small muted c2">{relative(s.expires_at)}</td>
                <td class="st num">{#if s.current}<span class="tag t-ember">This one</span>{:else}<Confirm sm label="Revoke" confirm="End {s.client_ip}" run={() => revoke(s)} />{/if}</td>
              </tr>
            {/each}
          </tbody>
        </table>
        <Pager bind:page={sessionsPage} total={list.length} noun="sessions" />
      {/snippet}
    </Loadable>
  </section>
</div>
