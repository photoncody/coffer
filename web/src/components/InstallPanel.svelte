<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { onMount } from 'svelte';
  import { ask, errorMessage } from '../lib/api';
  import {
    addToSteam,
    isActive,
    local,
    phaseLabel,
    refreshInstalled,
    refreshSteam,
    removeFromSteam,
    type ClientSettings,
  } from '../lib/client.svelte';
  import { formatBytes, timeAgo } from '../lib/format';
  import { href } from '../lib/router.svelte';
  import type { GameDetail } from '../lib/types';

  let { game }: { game: GameDetail } = $props();

  const job = $derived(local.jobs[game.id]);
  const syncEvent = $derived(local.sync[game.id]);
  const syncing = $derived(!!syncEvent && ['checking', 'downloading', 'uploading'].includes(syncEvent.phase));
  const installed = $derived(local.installed[game.id]);
  const active = $derived(isActive(job));
  const percent = $derived(job && job.total > 0 ? Math.min(100, Math.floor((job.done / job.total) * 100)) : null);
  const inSteam = $derived(!!local.steam?.games.includes(game.id));
  const updateAvailable = $derived(
    !!installed && !!game.version && !!installed.version && installed.version !== game.version,
  );

  let settings = $state<ClientSettings | null>(null);
  let error = $state('');
  let busy = $state(false);

  // Launch options.
  let showLaunch = $state(false);
  let candidates = $state<string[]>([]);
  let exe = $state('');
  let args = $state('');

  onMount(async () => {
    settings = await invoke<ClientSettings>('client_settings').catch(() => null);
  });

  // When no program was found, open the launch options straight away.
  $effect(() => {
    if (installed && !installed.launch && !showLaunch) openLaunch();
  });

  async function run(action: () => Promise<unknown>) {
    busy = true;
    error = '';
    try {
      await action();
    } catch (e) {
      error = errorMessage(e);
    } finally {
      busy = false;
    }
  }

  const install = () => run(() => invoke('install_game', { gameId: game.id }));
  const cancel = () => run(() => invoke('cancel_install', { gameId: game.id }));
  const dismiss = () => run(async () => {
    await invoke('dismiss_install', { gameId: game.id });
    delete local.jobs[game.id];
  });
  const play = () => run(() => invoke('launch_game', { gameId: game.id }));
  const openFolder = () => run(() => invoke('open_game_folder', { gameId: game.id }));
  const toggleSteam = () => run(() => (inSteam ? removeFromSteam(game.id) : addToSteam([game.id])));

  async function uninstall() {
    if (!(await ask(`Uninstall ${game.title}? Its folder is deleted, including any saves stored inside it.`, 'Uninstall')))
      return;
    run(async () => {
      await invoke('uninstall_game', { gameId: game.id });
      await refreshInstalled();
      await refreshSteam();
      showLaunch = false;
    });
  }

  async function openLaunch() {
    showLaunch = true;
    exe = installed?.launch?.exe ?? '';
    args = installed?.launch?.args ?? '';
    candidates = await invoke<string[]>('game_executables', { gameId: game.id }).catch(() => []);
    if (!exe && candidates.length) exe = candidates[0]!;
  }

  const saveLaunch = () => run(async () => {
    await invoke('set_game_launch', { gameId: game.id, exe, args });
    await refreshInstalled();
    showLaunch = false;
  });
</script>

<div class="panel stack">
  {#if active && job}
    <div class="row">
      <strong>{phaseLabel[job.phase]}</strong>
      {#if job.phase === 'downloading' && job.total}
        <span class="muted">{formatBytes(job.done)} of {formatBytes(job.total)}</span>
      {/if}
      <div class="spacer"></div>
      {#if job.phase !== 'installing' && job.phase !== 'finishing'}
        <button class="btn small" type="button" onclick={cancel} disabled={busy}>Cancel</button>
      {/if}
    </div>
    <div class="bar" class:indeterminate={percent === null}>
      <div style="width: {percent ?? 100}%"></div>
    </div>
    {#if job.message}<p class="muted small">{job.message}</p>{/if}
  {:else if installed}
    <div class="row">
      <button class="btn primary large" type="button" data-controller-default onclick={play} disabled={busy || syncing || installed.running || !installed.launch}>
        {syncing ? 'Syncing saves…' : installed.running ? 'Running' : 'Play'}
      </button>
      <button class="btn" type="button" onclick={openFolder}>Open folder</button>
      {#if local.steam?.found}
        <button
          class="btn"
          type="button"
          onclick={toggleSteam}
          disabled={busy || (!inSteam && !installed.launch)}
          title={inSteam
            ? 'Remove the shortcut that starts this game through Coffer from Steam'
            : 'Add a shortcut to Steam that starts this game through Coffer, with Steam Input and save sync'}
        >
          {inSteam ? 'Remove from Steam' : 'Add to Steam'}
        </button>
      {/if}
      <button class="btn danger" type="button" onclick={uninstall} disabled={busy || syncing || installed.running}>Uninstall</button>
    </div>
    <p class="muted small">
      Installed in <code>{installed.install_dir}</code> · {formatBytes(installed.size_bytes)}
      {#if installed.last_played_at}· last played {timeAgo(installed.last_played_at)}{/if}
      {#if installed.play_seconds >= 60}· {Math.round(installed.play_seconds / 3600 * 10) / 10} h played{/if}
    </p>
    {#if updateAvailable}
      <div class="alert info small">
        Version {game.version} is available (you have {installed.version}). Uninstall and install again to update.
      </div>
    {/if}
    {#if !installed.launch}
      <div class="alert small">Coffer couldn't tell which program starts this game. Choose it below.</div>
    {/if}
    {#if showLaunch}
      <div class="launch stack">
        <label class="field">
          Program that starts the game
          <select bind:value={exe}>
            {#each candidates as c (c)}<option value={c}>{c}</option>{/each}
            {#if exe && !candidates.includes(exe)}<option value={exe}>{exe}</option>{/if}
          </select>
        </label>
        <label class="field">
          Arguments (optional)
          <input type="text" bind:value={args} placeholder="-windowed" />
        </label>
        <div class="row">
          <button class="btn" type="button" onclick={saveLaunch} disabled={busy || !exe}>Save</button>
          {#if installed.launch}<button class="btn" type="button" onclick={() => (showLaunch = false)}>Close</button>{/if}
        </div>
      </div>
    {:else}
      <button class="link small" type="button" onclick={openLaunch}>Launch options</button>
    {/if}
  {:else}
    <div class="row">
      <button class="btn primary large" type="button" data-controller-default onclick={install} disabled={busy || !game.present}>Install</button>
      <span class="muted">{formatBytes(game.size_bytes)} download</span>
    </div>
    {#if settings}
      <p class="muted small">
        Installs into <code>{settings.install_dir}</code>
        {#if settings.free_bytes !== null}({formatBytes(settings.free_bytes)} free){/if} ·
        <a href={href('/settings')}>change</a>
      </p>
    {/if}
    {#if game.kind !== 'windows_portable'}
      <p class="muted small">Windows may ask for permission when the game's installer starts.</p>
    {/if}
  {/if}

  {#if job && (job.phase === 'failed' || job.phase === 'cancelled') && !active}
    <div class="alert">
      {job.phase === 'failed' ? `The install failed: ${job.message ?? 'unknown error'}` : 'The install was cancelled.'}
      <button class="link" type="button" onclick={dismiss}>Dismiss</button>
    </div>
  {/if}
  {#if error}<div class="alert">{error}</div>{/if}
</div>

<style>
  .panel {
    max-width: 640px;
  }

  .bar {
    height: 8px;
    border-radius: 999px;
    background: var(--bg-hover);
    overflow: hidden;
  }

  .bar div {
    height: 100%;
    background: var(--accent);
    transition: width 0.3s;
  }

  .bar.indeterminate div {
    animation: pulse 1.4s ease-in-out infinite;
  }

  @keyframes pulse {
    0%,
    100% {
      opacity: 0.35;
    }
    50% {
      opacity: 1;
    }
  }

  .launch {
    padding: 16px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
  }

  .link {
    background: none;
    border: none;
    color: var(--accent-strong);
    font: inherit;
    cursor: pointer;
    padding: 0;
    align-self: flex-start;
  }

  code {
    word-break: break-all;
  }

  p {
    margin: 0;
  }
</style>
