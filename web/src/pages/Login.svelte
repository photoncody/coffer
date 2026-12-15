<script lang="ts">
  import { api, errorMessage } from '../lib/api';
  import { basePath, href, router } from '../lib/router.svelte';
  import { loadSession, session } from '../lib/session.svelte';

  let { returnTo }: { returnTo: string } = $props();

  let username = $state('admin');
  let password = $state('');
  let busy = $state(false);
  let formError = $state('');

  const target = $derived(router.query.get('return_to') || returnTo);
  const ssoError = $derived(router.query.get('error'));
  const ssoUrl = $derived(`${basePath}/auth/oidc/login?return_to=${encodeURIComponent(target)}`);

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    formError = '';
    try {
      await api('POST', '/auth/login', { username, password });
      password = '';
      await loadSession();
    } catch (e) {
      formError = errorMessage(e);
    } finally {
      busy = false;
    }
  }
</script>

<div class="wrap">
  <div class="card login stack">
    <div class="brand">
      <img src="./favicon.svg" alt="" width="44" height="44" />
      <div>
        <h1>Coffer</h1>
        <p class="muted small">Your game library</p>
      </div>
    </div>

    {#if ssoError}
      <div class="alert">{ssoError}</div>
    {/if}
    {#if session.error}
      <div class="alert">{session.error}</div>
    {/if}

    {#snippet localForm()}
      <form class="stack" onsubmit={submit}>
        <label class="field">
          Username
          <input type="text" bind:value={username} autocomplete="username" required />
        </label>
        <label class="field">
          Password
          <input type="password" bind:value={password} autocomplete="current-password" required />
        </label>
        {#if formError}<div class="alert">{formError}</div>{/if}
        <button class="btn" class:primary={!session.status?.oidc_enabled} type="submit" disabled={busy}>
          {busy ? 'Signing in…' : 'Sign in'}
        </button>
      </form>
    {/snippet}

    {#if session.status?.oidc_enabled}
      <a class="btn primary large" href={ssoUrl} data-native>{session.status.oidc_button_label}</a>
      {#if session.status.local_login_enabled}
        <details>
          <summary class="muted small">Use the local admin account</summary>
          <div class="local">{@render localForm()}</div>
        </details>
      {/if}
    {:else if session.status?.local_login_enabled}
      {@render localForm()}
    {:else}
      <div class="alert">No sign-in method is configured on the server.</div>
    {/if}

    <p class="muted small center"><a href={href('/docs')}>Documentation</a></p>
  </div>
</div>

<style>
  .wrap {
    min-height: 100vh;
    display: grid;
    place-items: center;
    padding: 24px;
  }

  .login {
    width: min(400px, 100%);
    padding: 32px;
    box-shadow: var(--shadow);
  }

  .brand {
    display: flex;
    gap: 14px;
    align-items: center;
  }

  .brand h1 {
    margin: 0;
  }

  .brand p {
    margin: 0;
  }

  details summary {
    cursor: pointer;
  }

  .local {
    margin-top: 16px;
  }

  .center {
    text-align: center;
    margin-bottom: 0;
  }

  a.btn {
    width: 100%;
  }
</style>
