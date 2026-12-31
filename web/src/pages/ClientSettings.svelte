<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { onMount } from 'svelte';
  import UpdateSettings from '../components/UpdateSettings.svelte';
  import { errorMessage } from '../lib/api';
  import { addToSteam, local, refreshSteam, type ClientSettings } from '../lib/client.svelte';
  import { controllerEnabled, setControllerEnabled } from '../lib/controller.svelte';
  import { formatBytes } from '../lib/format';
  import { session } from '../lib/session.svelte';

  let settings = $state<ClientSettings | null>(null);
  let error = $state('');
  let busy = $state(false);

  const notInSteam = $derived(
    Object.values(local.installed)
      .filter((g) => g.launch && !local.steam?.games.includes(g.game_id))
      .map((g) => g.game_id),
  );
  const installedCount = $derived(Object.keys(local.installed).length);
  // Steam may still list games uninstalled while it was open; count only installed ones.
  const inSteamCount = $derived(
    Object.values(local.installed).filter((g) => local.steam?.games.includes(g.game_id)).length,
  );
  const withoutProgram = $derived(
    Object.values(local.installed).filter((g) => !g.launch && !local.steam?.games.includes(g.game_id)).length,
  );

  onMount(async () => {
    refreshSteam();
    try {
      settings = await invoke<ClientSettings>('client_settings');
    } catch (e) {
      error = errorMessage(e);
    }
  });

  async function addAll() {
    busy = true;
    error = '';
    try {
      await addToSteam(notInSteam);
    } catch (e) {
      error = errorMessage(e);
    } finally {
      busy = false;
    }
  }

  let controllerOn = $state(controllerEnabled());

  function toggleController(on: boolean) {
    controllerOn = on;
    setControllerEnabled(on);
  }

  async function choose() {
    error = '';
    try {
      settings = await invoke<ClientSettings>('choose_install_dir');
    } catch (e) {
      error = errorMessage(e);
    }
  }

  async function toggleKeepArchives(keep: boolean) {
    error = '';
    try {
      settings = await invoke<ClientSettings>('set_keep_archives', { keep });
    } catch (e) {
      error = errorMessage(e);
    }
  }

  async function openArchivesFolder() {
    error = '';
    try {
      await invoke('open_archives_folder');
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
    <h3>Installer archives</h3>
    {#if settings}
      <label class="row">
        <input
          type="checkbox"
          checked={settings.keep_archives}
          onchange={(e) => toggleKeepArchives(e.currentTarget.checked)}
        />
        Keep installer archives after installing
      </label>
      <p class="muted small">
        Downloaded archives are verified with SHA-256 against the server. Verified archives are always kept if an
        install fails so retrying doesn't download them again. Turn this on to keep them after a successful install too,
        in <code>{settings.archives_dir}</code>.
      </p>
      <div><button class="btn" type="button" onclick={openArchivesFolder}>Open archives folder</button></div>
    {/if}
  </div>
  <div class="card stack">
    <h3>Steam</h3>
    {#if !local.steam}
      <p class="muted">Looking for Steam…</p>
    {:else if !local.steam.found}
      <p class="muted">Steam isn't installed on this PC.</p>
    {:else if !local.steam.account}
      <p class="muted">Sign in to Steam on this PC once to add games to it.</p>
    {:else}
      <p>
        {inSteamCount} of {installedCount} installed {installedCount === 1 ? 'game is' : 'games are'} in
        Steam for <strong>{local.steam.account}</strong>.
      </p>
      <p class="muted small">
        Games added to Steam start through Coffer, so their saves still sync, and get Steam Input and the overlay. If
        Steam is open, Coffer closes it while adding them and starts it again.
      </p>
      <div>
        <button class="btn" type="button" onclick={addAll} disabled={busy || notInSteam.length === 0}>
          {notInSteam.length
            ? `Add ${notInSteam.length} installed ${notInSteam.length === 1 ? 'game' : 'games'} to Steam`
            : installedCount > 0 && inSteamCount === installedCount
              ? 'All installed games are in Steam'
              : 'No games to add'}
        </button>
      </div>
      {#if withoutProgram}
        <p class="muted small">
          {withoutProgram} installed {withoutProgram === 1 ? "game isn't" : "games aren't"} added until you choose the
          program to start on {withoutProgram === 1 ? 'its' : 'their'} page.
        </p>
      {/if}
    {/if}
  </div>
  <div class="card stack">
    <h3>Controller</h3>
    <label class="row">
      <input type="checkbox" checked={controllerOn} onchange={(e) => toggleController(e.currentTarget.checked)} />
      Use Coffer with a game controller
    </label>
    <p class="muted small">
      D-pad or left stick: move · A: select · B: back · LB and RB: switch sections · right stick: scroll. Works with
      Xbox controllers and most others, while the Coffer window is in front. Typing still needs a keyboard.
    </p>
  </div>
  <UpdateSettings />
  <div class="card stack">
    <h3>Server</h3>
    <p><code>{session.client?.server_url}</code> as <strong>{session.client?.device_name}</strong></p>
    <p class="muted small">To connect to another server, choose Disconnect at the top right.</p>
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
