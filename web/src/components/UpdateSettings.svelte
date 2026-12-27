<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { errorMessage } from '../lib/api';
  import { session } from '../lib/session.svelte';
  import { downloadPercent, installUpdate, setAutoUpdate, updates } from '../lib/updates.svelte';

  let error = $state('');
  const status = $derived(updates.status);
  const busy = $derived(!!status && (status.checking || status.phase === 'downloading' || status.phase === 'installing'));
  const hasUpdate = $derived(!!status?.version);

  async function run(action: () => Promise<unknown>) {
    error = '';
    try {
      await action();
    } catch (e) {
      error = errorMessage(e);
    }
  }

  function toggle(box: HTMLInputElement) {
    run(async () => {
      try {
        await setAutoUpdate(box.checked);
      } finally {
        // Not saved: show what still applies.
        box.checked = updates.status?.auto ?? false;
      }
    });
  }
</script>

<div class="card stack">
  <h3>Updates</h3>
  {#if status && !status.supported}
    <p>Coffer {session.client?.version}</p>
    <p class="muted small">This is a development build. It doesn't update itself.</p>
  {:else if status}
    <p aria-live="polite">
      {#if status.phase === 'downloading'}
        Downloading Coffer {status.version}{downloadPercent(status)}
      {:else if status.phase === 'installing'}
        Installing Coffer {status.version}…
      {:else if status.phase === 'installed'}
        Coffer {status.version} is installed. Close Coffer and start it again to use it.
      {:else if status.phase === 'ready'}
        Coffer {status.version} is ready. It is installed when you restart or close Coffer.
      {:else if status.phase === 'available'}
        Coffer {status.version} is available. You have {session.client?.version}.
      {:else if status.phase === 'current'}
        Coffer {session.client?.version} is the newest version.
      {:else}
        Coffer {session.client?.version}
      {/if}
    </p>
    <div class="row">
      {#if hasUpdate}
        {#if status.phase !== 'installed'}
          <button class="btn primary" type="button" onclick={installUpdate} disabled={busy}>
            {status.phase === 'ready' ? 'Restart to update' : 'Update now'}
          </button>
        {/if}
        <button class="btn" type="button" onclick={() => run(() => invoke('open_release_page'))}>What's new</button>
      {/if}
      {#if status.phase !== 'installed'}
        <button class="btn" type="button" onclick={() => run(() => invoke('check_for_updates'))} disabled={busy}>
          {status.checking ? 'Checking…' : 'Check for updates'}
        </button>
      {/if}
    </div>
    <label class="row">
      <input type="checkbox" checked={status.auto} onchange={(e) => toggle(e.currentTarget)} />
      Install updates automatically
    </label>
    <p class="muted small">
      New versions download in the background and are installed when you close Coffer. When this is off, Coffer asks
      first. Either way it looks for new versions on GitHub when it starts and every few hours.
    </p>
    {#if status.system}
      <p class="muted small">
        Coffer is installed for everyone on this PC. Windows asks for an administrator to allow each update, also an
        automatic one, and everyone gets the new version.
      </p>
    {/if}
  {/if}
  {#if error}<div class="alert">{error}</div>{/if}
</div>

<style>
  p {
    margin: 0;
  }
</style>
