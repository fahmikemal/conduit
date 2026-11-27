<script lang="ts">
  import Pager from "../components/Pager.svelte";
  import { paged, pageSize } from "../lib/paging.svelte";
  import Confirm from "../components/Confirm.svelte";
  import Icon from "../components/Icon.svelte";
  import Loadable from "../components/Loadable.svelte";
  import Select from "../components/Select.svelte";
  import StateWord from "../components/StateWord.svelte";
  import { failure } from "../lib/actions";
  import { ApiError, get, send } from "../lib/api";
  import { relative, when } from "../lib/format";
  import { session } from "../lib/session.svelte";
  import { toast } from "../lib/ui.svelte";
  import type { Role, Token, User } from "../lib/types";

  let users = $state<User[] | null>(null);
  let tokens = $state<Token[] | null>(null);
  let error = $state<ApiError | null>(null);
  let loading = $state(true);

  async function load(): Promise<void> {
    try {
      const [u, t] = await Promise.all([get<{ users: User[] }>("/api/v1/users"), get<{ tokens: Token[] }>("/api/v1/tokens")]);
      users = u.users;
      // Revoked tokens stay in the audit log; the list shows the ones that still exist.
      tokens = t.tokens.filter((x) => !x.revoked_at).sort((a, b) => b.created_at - a.created_at);
      error = null;
    } catch (e) {
      error = e instanceof ApiError ? e : new ApiError(0, "network", String(e));
    } finally {
      loading = false;
    }
  }
  void load();

  let usersPage = $state(1);
  let tokensPage = $state(1);
  const enabledAdmins = $derived((users ?? []).filter((u) => u.role === "admin" && !u.disabled).length);
  const liveTokens = $derived((tokens ?? []).filter((t) => !t.revoked_at && !(t.expires_at && t.expires_at * 1000 <= Date.now())).length);

  async function patch(u: User, body: Record<string, unknown>, done: string): Promise<void> {
    try {
      await send("PATCH", `/api/v1/users/${u.id}`, body);
      toast("ok", done);
    } catch (e) {
      toast("bad", `Could not update ${u.username}`, failure(e));
    } finally {
      await load();
    }
  }

  // Add a user.
  let adding = $state(false);
  let nu = $state({ username: "", role: "viewer" as Role, password: "" });
  let addBusy = $state(false);
  let addError = $state("");
  const pwBytes = $derived(new TextEncoder().encode(nu.password).length);

  async function addUser(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    if (!nu.username.trim()) return void (addError = "Enter a username");
    if (pwBytes < 12 || pwBytes > 256) return void (addError = "Passwords are 12 to 256 bytes");
    addBusy = true;
    addError = "";
    try {
      await send("POST", "/api/v1/users", { username: nu.username.trim(), role: nu.role, password: nu.password });
      toast("ok", `Added ${nu.username.trim()}`, `Role ${nu.role}`);
      nu = { username: "", role: "viewer", password: "" };
      adding = false;
      await load();
    } catch (err) {
      addError = failure(err);
    } finally {
      addBusy = false;
    }
  }

  // Create a token; its secret is shown once.
  let creating = $state(false);
  let nt = $state({ name: "", role: "viewer" as Role, expires: "90d" });
  let createBusy = $state(false);
  let createError = $state("");
  let fresh = $state<{ name: string; token: string; id: number } | null>(null);
  let copied = $state(false);

  async function createToken(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    if (!nt.name.trim()) return void (createError = "Enter a name");
    createBusy = true;
    createError = "";
    try {
      const body: Record<string, unknown> = { name: nt.name.trim(), role: nt.role };
      if (nt.expires) body["expires_in"] = nt.expires;
      const r = await send<{ token: string; metadata: Token }>("POST", "/api/v1/tokens", body);
      fresh = { name: r.metadata.name, token: r.token, id: r.metadata.id };
      copied = false;
      nt = { name: "", role: "viewer", expires: "90d" };
      creating = false;
      await load();
    } catch (err) {
      createError = failure(err);
    } finally {
      createBusy = false;
    }
  }

  async function copy(): Promise<void> {
    if (!fresh) return;
    try {
      await navigator.clipboard.writeText(fresh.token);
      copied = true;
    } catch {
      toast("warn", "Copy is blocked here", "Select the token and copy it by hand");
    }
  }

  async function revoke(t: Token): Promise<void> {
    try {
      await send("DELETE", `/api/v1/tokens/${t.id}`, undefined);
      toast("ok", `Revoked ${t.name}`, "Requests with it are refused from now on");
      if (fresh?.id === t.id) fresh = null;
    } catch (e) {
      toast("bad", `Could not revoke ${t.name}`, failure(e));
    } finally {
      await load();
    }
  }

  function tokenState(t: Token): { cls: string; text: string } {
    if (t.revoked_at) return { cls: "t-mute", text: "Revoked" };
    if (!t.expires_at) return { cls: "t-mute", text: "Never" };
    const days = Math.floor((t.expires_at * 1000 - Date.now()) / 86_400_000);
    if (days < 0) return { cls: "t-mute", text: "Expired" };
    return { cls: days <= 30 ? "t-warn" : "t-ok", text: `${days} d` };
  }
</script>

<div class="head">
  <div class="head-t">
    <h1 tabindex="-1">Access</h1>
    {#if users && tokens}
      <div class="chips"><span class="chip"><b>{users.length}</b> users</span><span class="chip"><b>{liveTokens}</b> tokens</span></div>
    {/if}
  </div>
</div>

{#if fresh}
  <div class="notice n-ember" role="status">
    <div>
      <span class="strong">Token <span class="id">{fresh.name}</span> · shown once</span>
      <span class="id wrap-any">{fresh.token}</span>
    </div>
    <div class="acts">
      <button class="btn pri" type="button" onclick={copy}><Icon name="copy" />{copied ? "Copied" : "Copy"}</button>
      <button class="btn" type="button" onclick={() => (fresh = null)}>Done</button>
    </div>
  </div>
{/if}

<section class="box" aria-labelledby="h-users">
  <div class="box-h">
    <h2 id="h-users">Users</h2>
    <button class="btn sm" type="button" aria-expanded={adding} onclick={() => ((adding = !adding), (addError = ""))}><Icon name={adding ? "close" : "plus"} />{adding ? "Cancel" : "Add"}</button>
  </div>
  {#if adding}
    <form class="inline-form" onsubmit={addUser} novalidate>
      <div class="field"><label for="nu-name">Username</label><input class="in" id="nu-name" bind:value={nu.username} autocomplete="off" autocapitalize="none" spellcheck="false" /></div>
      <div class="field narrow">
        <label for="nu-role">Role</label>
        <Select full id="nu-role" bind:value={nu.role} options={[{ value: "viewer", label: "Viewer" }, { value: "admin", label: "Admin" }]} />
      </div>
      <div class="field">
        <label for="nu-pass">Password</label><input class="in" id="nu-pass" type="password" bind:value={nu.password} autocomplete="new-password" aria-describedby="nu-hint" />
      </div>
      <div class="acts"><button class="btn pri" type="submit" disabled={addBusy} aria-busy={addBusy}>{#if addBusy}<span class="spin" aria-hidden="true"></span>{/if}Add user</button></div>
      <span class="xs muted" id="nu-hint">{addError ? "" : "12 to 256 bytes"}</span>
      {#if addError}<span class="xs c-bad" role="alert">{addError}</span>{/if}
    </form>
  {/if}
  <Loadable data={users} {error} {loading} retry={load}>
    {#snippet children(list)}
      <table class="tbl">
        <thead>
          <tr><th scope="col">User</th><th scope="col">Role</th><th scope="col" class="num">Sessions</th><th scope="col">Last sign-in</th><th scope="col">State</th><th scope="col">Actions</th></tr>
        </thead>
        <tbody>
          {#each paged(list, usersPage, pageSize.n).rows as u (u.id)}
            {@const me = u.username === session.name}
            {@const lastAdmin = u.role === "admin" && !u.disabled && enabledAdmins <= 1}
            <tr>
              <td><span class="id strong">{u.username}</span>{#if u.kind === "oidc"}{" "}<span class="tag t-mute">SSO</span>{/if}{#if me}{" "}<span class="tag t-ember">you</span>{/if}</td>
              <td class="c1">{u.role === "admin" ? "Admin" : "Viewer"}</td>
              <td class="num hide-s">{u.sessions}</td>
              <td class="small muted c2">{u.last_sign_in ? when(u.last_sign_in) : "never"}</td>
              <td class="st">{#if u.disabled}<StateWord tone="off" word="Disabled" />{:else}<StateWord tone="ok" word="Enabled" />{/if}</td>
              <td>
                {#if lastAdmin}
                  <span class="xs muted">Last admin, locked</span>
                {:else if me}
                  <span class="xs muted">Change yourself in Account</span>
                {:else if u.disabled}
                  <span class="acts"><button class="btn sm" type="button" onclick={() => patch(u, { disabled: false }, `Enabled ${u.username}`)}>Enable</button></span>
                {:else}
                  <span class="acts">
                    {#if u.kind !== "oidc"}
                      <button class="btn sm" type="button" onclick={() => patch(u, { role: u.role === "admin" ? "viewer" : "admin" }, `${u.username} is now ${u.role === "admin" ? "a viewer" : "an admin"}`)}
                        >{u.role === "admin" ? "Make viewer" : "Make admin"}</button
                      >
                    {/if}
                    {#if u.sessions}<button class="btn sm" type="button" onclick={() => patch(u, { revoke_sessions: true }, `Signed out ${u.username} everywhere`)}>Sign out</button>{/if}
                    <Confirm sm label="Disable" confirm="Disable {u.username}" run={() => patch(u, { disabled: true }, `Disabled ${u.username}`)} />
                  </span>
                {/if}
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
      <Pager bind:page={usersPage} total={list.length} noun="users" />
    {/snippet}
  </Loadable>
</section>

<section class="box" aria-labelledby="h-tokens">
  <div class="box-h">
    <h2 id="h-tokens">API tokens</h2>
    <button class="btn sm" type="button" aria-expanded={creating} onclick={() => ((creating = !creating), (createError = ""))}><Icon name={creating ? "close" : "plus"} />{creating ? "Cancel" : "Create"}</button>
  </div>
  {#if creating}
    <form class="inline-form" onsubmit={createToken} novalidate>
      <div class="field"><label for="nt-name">Name</label><input class="in" id="nt-name" bind:value={nt.name} placeholder="prometheus" autocomplete="off" spellcheck="false" /></div>
      <div class="field narrow">
        <label for="nt-role">Role</label>
        <Select full id="nt-role" bind:value={nt.role} options={[{ value: "viewer", label: "Viewer" }, { value: "admin", label: "Admin" }]} />
      </div>
      <div class="field narrow">
        <label for="nt-exp">Expires</label>
        <Select full id="nt-exp" bind:value={nt.expires} options={[{ value: "30d", label: "30 days" }, { value: "90d", label: "90 days" }, { value: "365d", label: "1 year" }, { value: "", label: "Never" }]} />
      </div>
      <div class="acts"><button class="btn pri" type="submit" disabled={createBusy} aria-busy={createBusy}>{#if createBusy}<span class="spin" aria-hidden="true"></span>{/if}Create token</button></div>
      {#if createError}<span class="xs c-bad" role="alert">{createError}</span>{/if}
    </form>
  {/if}
  <Loadable data={tokens} {error} {loading} retry={load} empty={tokens?.length === 0} emptyText="No API tokens">
    {#snippet children(list)}
      <table class="tbl">
        <thead>
          <tr><th scope="col">Name</th><th scope="col">Role</th><th scope="col">Last used</th><th scope="col">Expires</th><th scope="col">Actions</th></tr>
        </thead>
        <tbody>
          {#each paged(list, tokensPage, pageSize.n).rows as t (t.id)}
            {@const st = tokenState(t)}
            <tr class:sel={fresh?.id === t.id}>
              <td><span class="id strong" class:muted={!!t.revoked_at}>{t.name}</span></td>
              <td class="c1">{t.role === "admin" ? "Admin" : "Viewer"}</td>
              <td class="small muted c2">{t.last_used_at ? when(t.last_used_at) : "never"}</td>
              <td class="st"><span class="tag {st.cls}" title={t.expires_at ? relative(t.expires_at) : undefined}>{st.text}</span></td>
              <td>{#if !t.revoked_at}<Confirm sm label="Revoke" confirm="Revoke {t.name}" run={() => revoke(t)} />{/if}</td>
            </tr>
          {/each}
        </tbody>
      </table>
      <Pager bind:page={tokensPage} total={list.length} noun="tokens" />
    {/snippet}
  </Loadable>
</section>
