<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { onMount } from 'svelte';
  import { errorMessage } from '../lib/api';
  import type { ClientSettings } from '../lib/client.svelte';
  import { formatBytes } from '../lib/format';
  import { session } from '../lib/session.svelte';

  let settings = $state<ClientSettings | null>(null);
  let error = $state('');

  onMount(async () => {
    try {
      settings = await invoke<ClientSettings>('client_settings');
    } catch (e) {
      error = errorMessage(e);
    }
  });

  async function choose() {
    error = '';
    try {
      settings = await invoke<ClientSettings>('choose_install_dir');
    } catch (e) {
      error = errorMessage(e);
    }
  }
</script>

<div class="stack narrow">
  <h1>Settings</h1>
  <div class="card stack">
    <h3>Install folder</h3>
    {#if settings}
      <p>
        <code>{settings.install_dir}</code>
        {#if settings.free_bytes !== null}<span class="muted"> · {formatBytes(settings.free_bytes)} free</span>{/if}
      </p>
      <p class="muted small">New games are installed here, each in its own folder. Games already installed stay where they are.</p>
      <div><button class="btn" type="button" onclick={choose}>Change…</button></div>
    {/if}
  </div>
  <div class="card stack">
    <h3>Server</h3>
    <p><code>{session.client?.server_url}</code> as <strong>{session.client?.device_name}</strong></p>
    <p class="muted small">Coffer client {session.client?.version}. To connect to another server, choose Disconnect at the top right.</p>
  </div>
  {#if error}<div class="alert">{error}</div>{/if}
</div>

<style>
  .narrow {
    max-width: 720px;
  }

  p {
    margin: 0;
  }
</style>
