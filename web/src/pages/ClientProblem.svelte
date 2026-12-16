<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { ask } from '../lib/api';
  import { loadSession, session } from '../lib/session.svelte';

  let busy = $state(false);

  async function retry() {
    busy = true;
    await loadSession();
    busy = false;
  }

  async function disconnect() {
    if (!(await ask('Disconnect this computer from the server? You can connect it again later.', 'Disconnect'))) return;
    await invoke('disconnect');
    await loadSession();
  }
</script>

<div class="wrap">
  <div class="card stack">
    <div class="brand">
      <img src="./favicon.svg" alt="" width="44" height="44" />
      <div>
        <h1>Coffer</h1>
        <p class="muted small">{session.client?.server_url}</p>
      </div>
    </div>
    {#if session.status}
      <div class="alert">{session.error || 'This account cannot use Coffer right now.'}</div>
      <p class="muted small">Ask an administrator to enable your account, or connect this computer to another account.</p>
    {:else}
      <div class="alert">The server could not be reached.{session.error ? ` ${session.error}` : ''}</div>
      <p class="muted small">Check that the server is running and that this computer can reach it, then try again.</p>
    {/if}
    <div class="row">
      <button class="btn primary" type="button" disabled={busy} onclick={retry}>{busy ? 'Trying…' : 'Try again'}</button>
      <button class="btn" type="button" onclick={disconnect}>Disconnect</button>
    </div>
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

  .alert {
    word-break: break-word;
  }
</style>
