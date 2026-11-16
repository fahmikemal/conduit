<script lang="ts">
  import { ApiError } from "../lib/api";
  import { login, refresh, session } from "../lib/session.svelte";

  // A failed single sign-on comes back as ?sso_error=…: say what happened, once.
  const ssoFailures: Record<string, [string, string]> = {
    expired: ["That sign-in expired", "It took too long, was used already or was started in another browser; start it again"],
    denied: ["The provider did not sign you in", "The sign-in was cancelled or refused there"],
    no_role: ["Your account has no role in conduit", "Ask an administrator to add you to an admin or viewer group at the provider"],
    assurance: ["A second factor is required", "Sign in at the provider again with multi-factor authentication"],
    provider: ["The provider cannot be reached", "Try again later"],
    invalid: ["The provider's answer could not be verified", "Nothing was signed in; the attempt is in the audit log"],
    disabled: ["This account is disabled in conduit", "Ask an administrator to enable it"],
    unavailable: ["Management storage is unavailable", "Try again in a moment"],
  };
  const params = new URLSearchParams(location.search);
  const ssoCode = params.get("sso_error");
  const ssoFailure = ssoCode ? (ssoFailures[ssoCode] ?? ["Single sign-on failed", ssoCode]) : null;
  if (ssoCode) {
    params.delete("sso_error");
    const q = params.toString();
    history.replaceState(history.state, "", location.pathname + (q ? `?${q}` : "") + location.hash);
  }
  // Where single sign-on returns to: this page.
  const ssoHref = $derived(`/api/v1/auth/oidc/start?return=${encodeURIComponent(location.pathname.startsWith("/console/") ? location.pathname + location.search : "/console/")}`);

  let username = $state("");
  let password = $state("");
  let busy = $state(false);
  let error = $state("");
  let wait = $state(0);
  let userEl = $state<HTMLInputElement>();
  let passEl = $state<HTMLInputElement>();

  $effect(() => {
    if (wait <= 0) return;
    const t = setInterval(() => (wait = Math.max(0, wait - 1)), 1000);
    return () => clearInterval(t);
  });

  $effect(() => {
    if ((session.state === "anonymous" || session.state === "expired") && session.passwordLogin) userEl?.focus();
  });

  async function submit(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    if (busy || wait > 0) return;
    if (!username.trim()) {
      error = "Enter your username";
      userEl?.focus();
      return;
    }
    if (!password) {
      error = "Enter your password";
      passEl?.focus();
      return;
    }
    busy = true;
    error = "";
    try {
      await login(username.trim(), password);
      password = "";
    } catch (e) {
      password = "";
      if (e instanceof ApiError && e.status === 429) {
        wait = e.retryAfter ?? 30;
        error = "Too many attempts";
      } else if (e instanceof ApiError && e.status === 401) {
        error = "Wrong username or password";
      } else if (e instanceof ApiError && (e.code === "setup_required" || e.code === "password_login_disabled")) {
        // The answer about this client changed (setup, or password sign-in turned off): show it.
        await refresh();
      } else if (e instanceof ApiError && e.status === 0) {
        error = "conduit cannot be reached";
      } else if (e instanceof ApiError && e.status === 503) {
        error = "Management storage is unavailable";
      } else {
        error = e instanceof Error ? e.message : String(e);
      }
      passEl?.focus();
    } finally {
      busy = false;
    }
  }
</script>

<main class="center">
  <div class="brand-lg">
    <svg viewBox="6 6 88 88" width="40" height="40" role="img" aria-label="conduit"
      ><path d="M90 10H50A40 40 0 0 0 50 90H90"></path><path d="M80 24H50A26 26 0 0 0 50 76H80"></path><path class="lane-in" d="M70 38H50A12 12 0 0 0 50 62H70"></path></svg
    >
    <span aria-hidden="true">conduit</span>
  </div>

  <div class="box card">
    <div class="box-b roomy">
      <div class="card-h">
        <h1 class="h2-like">Sign in</h1>
        {#if session.version}<span class="chip">v<b>{session.version}</b></span>{/if}
      </div>

      {#if session.state === "setup"}
        <div class="notice n-ember" role="status">
          <div>
            <span class="strong">No account yet</span>
            <span class="small">Create the first administrator on the host:</span>
            <span class="id small wrap-any">conduit manage -c CONFIG user add NAME --role admin</span>
          </div>
        </div>
        <button class="btn block" type="button" onclick={() => refresh()}>Check again</button>
      {:else if session.state === "unavailable"}
        <div class="notice n-bad" role="alert">
          <div>
            <span class="strong c-bad">conduit cannot be reached</span>
            <span class="small">{session.error}</span>
          </div>
        </div>
        <button class="btn block" type="button" onclick={() => refresh()}>Retry</button>
      {:else}
        {#if session.state === "expired"}
          <div class="notice n-warn" role="status">
            <div><span class="hl c-warn"><span class="g g-warn"></span>Session ended</span><span class="small">Sign in again to continue</span></div>
          </div>
        {/if}
        {#if !session.signInKnown}
          <p class="small muted" role="status"><span class="spin" aria-hidden="true"></span>Checking how to sign in</p>
        {:else}
        {#if ssoFailure}
          <div class="notice n-bad" role="alert">
            <div><span class="strong c-bad">{ssoFailure[0]}</span><span class="small">{ssoFailure[1]}</span></div>
          </div>
        {/if}
        {#if session.passwordLogin}
        <form class="form" onsubmit={submit} novalidate>
          <div class="field">
            <label for="si-user">Username</label>
            <input bind:this={userEl} bind:value={username} class="in lg" id="si-user" name="username" type="text" autocomplete="username" autocapitalize="none" spellcheck="false" aria-invalid={error === "Enter your username"} />
          </div>
          <div class="field">
            <label for="si-pass">Password</label>
            <input bind:this={passEl} bind:value={password} class="in lg" id="si-pass" name="password" type="password" autocomplete="current-password" aria-invalid={!!error && error !== "Enter your username"} aria-describedby={error ? "si-err" : undefined} />
          </div>
          {#if error}
            <p id="si-err" class="hl c-bad" role="alert"><span class="g g-bad"></span>{error}{#if wait > 0}<span class="muted"> · try again in {wait} s</span>{/if}</p>
          {/if}
          <button class="btn pri block" type="submit" disabled={busy || wait > 0} aria-busy={busy}>
            {#if busy}<span class="spin" aria-hidden="true"></span>Signing in{:else}Sign in{/if}
          </button>
          {#if session.ssoLabel}
            <div class="rule">or</div>
            <a class="btn block" href={ssoHref}>Sign in with {session.ssoLabel}</a>
          {/if}
        </form>
        {:else if session.ssoLabel}
          <!-- Single sign-on only (admin.management.password_login). -->
          <a class="btn pri block" href={ssoHref}>Sign in with {session.ssoLabel}</a>
          {#if ssoFailure?.[0] === "The provider cannot be reached"}
            <p class="small muted">Until it is back, an administrator can work on the host with <span class="id">conduit manage</span>, or allow password sign-in there (<span class="id">admin.management.password_login</span>).</p>
          {/if}
        {:else}
          <div class="notice n-mute" role="status">
            <div>
              <span class="strong">Password sign-in is only available on the host</span>
              <span class="small">Open the console through an SSH tunnel, for example <span class="id wrap-any">ssh -L 9180:127.0.0.1:9180 HOST</span>, then sign in at http://127.0.0.1:9180/console/.</span>
            </div>
          </div>
        {/if}
        {/if}
      {/if}
    </div>
  </div>
</main>
