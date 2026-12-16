<script lang="ts">
  // The small window shown when Steam starts a game through Coffer: saves
  // are synced before the game starts and after it closes.
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { onMount } from 'svelte';
  import type { LaunchStatus } from '../lib/client.svelte';

  let status = $state<LaunchStatus>({ title: 'Coffer', message: 'Starting…', error: false });

  onMount(() => {
    const unlisten = listen<LaunchStatus>('steam-launch-status', (e) => (status = e.payload));
    invoke<LaunchStatus>('steam_launch_status').then((s) => (status = s));
    return () => {
      unlisten.then((stop) => stop());
    };
  });
</script>

<div class="launch">
  <img src="./favicon.svg" alt="" width="40" height="40" />
  <div class="text">
    <strong>{status.title}</strong>
    <span class:error={status.error} class="muted">
      {#if !status.error}<span class="spinner" aria-hidden="true"></span>{/if}
      {status.message}
    </span>
  </div>
</div>

<style>
  .launch {
    display: flex;
    align-items: center;
    gap: 16px;
    height: 100vh;
    padding: 0 24px;
    box-sizing: border-box;
  }

  .text {
    display: flex;
    flex-direction: column;
    gap: 6px;
    min-width: 0;
  }

  strong {
    font-size: 1.05rem;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .error {
    color: var(--danger, #e5484d);
  }

  .spinner {
    display: inline-block;
    width: 10px;
    height: 10px;
    margin-right: 6px;
    border: 2px solid var(--border);
    border-top-color: var(--accent);
    border-radius: 50%;
    animation: spin 0.8s linear infinite;
    vertical-align: -1px;
  }

  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
</style>
