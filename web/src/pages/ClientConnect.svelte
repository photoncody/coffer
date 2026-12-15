<script lang="ts">
  import { onDestroy } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { errorMessage } from '../lib/api';
  import { loadSession, session } from '../lib/session.svelte';

  interface PairStart {
    user_code: string;
    verification_url: string;
    interval_secs: number;
    expires_in_secs: number;
  }

  let serverUrl = $state(session.client?.server_url ?? '');
  let deviceName = $state(session.client?.device_name ?? '');
  let pairing = $state<PairStart | null>(null);
  let busy = $state(false);
  let error = $state(session.error);
  let timer: ReturnType<typeof setTimeout> | undefined;

  onDestroy(() => clearTimeout(timer));

  async function connect(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    error = '';
    try {
      pairing = await invoke<PairStart>('pair_start', { serverUrl, deviceName });
      timer = setTimeout(poll, pairing.interval_secs * 1000);
    } catch (e) {
      error = errorMessage(e);
    } finally {
      busy = false;
    }
  }

  async function poll() {
    if (!pairing) return;
    try {
      const status = await invoke<string>('pair_poll');
      if (status === 'approved') {
        pairing = null;
        await loadSession();
        return;
      }
      if (status === 'denied' || status === 'expired') {
        error = status === 'denied' ? 'The connection was refused in the browser.' : 'The code expired. Try again.';
        pairing = null;
        return;
      }
      timer = setTimeout(poll, pairing.interval_secs * 1000);
    } catch (e) {
      error = errorMessage(e);
      pairing = null;
    }
  }

  function cancel() {
    clearTimeout(timer);
    pairing = null;
  }

  async function openBrowser() {
    if (pairing) await invoke('open_url', { url: pairing.verification_url });
  }
</script>

<div class="wrap">
  <div class="card stack">
    <div class="brand">
      <img src="./favicon.svg" alt="" width="44" height="44" />
      <div>
        <h1>Coffer</h1>
        <p class="muted small">Connect this computer to your Coffer server</p>
      </div>
    </div>

    {#if pairing}
      <p>Your browser opened a page on the server. Sign in there and confirm this code:</p>
      <div class="code" aria-label="Pairing code">{pairing.user_code}</div>
      <p class="muted small">
        Waiting for approval… The browser didn't open? <button class="link" type="button" onclick={openBrowser}>Open it again</button>
      </p>
      <button class="btn" type="button" onclick={cancel}>Cancel</button>
    {:else}
      <form class="stack" onsubmit={connect}>
        <label class="field">
          Server address
          <input type="url" bind:value={serverUrl} placeholder="https://coffer.example.com" required />
        </label>
        <label class="field">
          Name for this computer
          <input type="text" bind:value={deviceName} maxlength="64" required />
        </label>
        <button class="btn primary" type="submit" disabled={busy}>{busy ? 'Contacting the server…' : 'Connect'}</button>
      </form>
    {/if}

    {#if error}<div class="alert">{error}</div>{/if}
    {#if session.client}<p class="muted small center">Coffer client {session.client.version}</p>{/if}
  </div>
</div>

<style>
  .wrap {
    min-height: 100vh;
    display: grid;
    place-items: center;
    padding: 24px;
  }

  .card {
    width: min(440px, 100%);
    padding: 32px;
  }

  .brand {
    display: flex;
    gap: 14px;
    align-items: center;
  }

  .brand h1,
  .brand p {
    margin: 0;
  }

  .code {
    font-size: 2.2rem;
    font-weight: 700;
    letter-spacing: 0.15em;
    text-align: center;
    padding: 16px;
    border: 1px dashed var(--accent);
    border-radius: var(--radius);
    color: var(--accent-strong);
    font-family: 'Cascadia Code', Consolas, monospace;
  }

  .link {
    background: none;
    border: none;
    color: var(--accent-strong);
    font: inherit;
    cursor: pointer;
    padding: 0;
  }

  .center {
    text-align: center;
    margin: 0;
  }
</style>
