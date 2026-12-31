<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { onMount, untrack } from 'svelte';
  import { ask, errorMessage } from '../lib/api';
  import {
    addToSteam,
    isActive,
    local,
    phaseLabel,
    refreshInstalled,
    refreshSteam,
    removeFromSteam,
    type CachedArchive,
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
  let cachedArchive = $state<CachedArchive | null>(null);
  let error = $state('');
  let busy = $state(false);

  // Launch options.
  let showLaunch = $state(false);
  let candidates = $state<string[]>([]);
  let exe = $state('');
  let args = $state('');

  const sourceLabel = $derived.by(() => {
    switch (installed?.launch_source) {
      case 'user':
        return 'your choice';
      case 'mod':
        return `from the mod ${installed.launch_mod ?? ''}`.trim();
      case 'admin':
        return 'set by the library';
      case 'detected':
        return 'found automatically';
      default:
        return '';
    }
  });

  async function refreshCachedArchive() {
    cachedArchive = await invoke<CachedArchive | null>('cached_archive_info', {
      gameId: game.id,
      fileName: game.file_name,
      format: game.format,
    }).catch(() => null);
  }

  onMount(async () => {
    settings = await invoke<ClientSettings>('client_settings').catch(() => null);
    await refreshCachedArchive();
  });

  // Refresh cached archive indicator when an install finishes, fails, or is cancelled.
  $effect(() => {
    const phase = job?.phase;
    if (!phase || ['done', 'failed', 'cancelled'].includes(phase)) {
      refreshCachedArchive();
    }
  });

  // Pick up launch choices made on the server or another PC, and again
  // when an admin changes the library's choice on this page. Offline,
  // the ones last heard of stay.
  $effect(() => {
    const gameId = game.id;
    JSON.stringify(game.launch_override);
    // Untracked: refreshing changes the record, which must not re-run this.
    if (!untrack(() => local.installed[gameId])) return;
    invoke('refresh_game_launch', { gameId })
      .then(refreshInstalled)
      .catch(() => {});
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
  const locate = () =>
    run(async () => {
      const added = await invoke<boolean>('locate_installed_game', { gameId: game.id });
      if (added) await refreshInstalled();
    });
  const deleteCached = () =>
    run(async () => {
      if (!(await ask('Delete the cached installer archive for this game?', 'Delete archive'))) return;
      await invoke('delete_cached_archive', { gameId: game.id, fileName: game.file_name, format: game.format });
      await refreshCachedArchive();
    });
  const cancel = () => run(() => invoke('cancel_install', { gameId: game.id }));
  const dismiss = () => run(async () => {
    await invoke('dismiss_install', { gameId: game.id });
    delete local.jobs[game.id];
  });
  const play = () => run(() => invoke('launch_game', { gameId: game.id }));
  const openFolder = () => run(() => invoke('open_game_folder', { gameId: game.id }));
  const toggleSteam = () => run(() => (inSteam ? removeFromSteam(game.id) : addToSteam([game.id])));

  async function uninstall() {
    const isExternal = !!installed?.external;
    const modCount = installed?.mods.length ?? 0;
    const modNote =
      isExternal && modCount > 0
        ? ` The ${modCount} ${modCount === 1 ? 'mod' : 'mods'} installed through Coffer will be removed first to restore the original files.`
        : '';
    const prompt = isExternal
      ? `Remove ${game.title} from Coffer? Its files in ${installed?.install_dir} will not be deleted.${modNote}`
      : `Uninstall ${game.title}? Its folder is deleted, including any saves stored inside it.`;
    const label = isExternal ? 'Remove from Coffer' : 'Uninstall';
    if (!(await ask(prompt, label))) return;
    run(async () => {
      await invoke('uninstall_game', { gameId: game.id });
      await refreshInstalled();
      await refreshSteam();
      await refreshCachedArchive();
      showLaunch = false;
    });
  }

  async function openLaunch() {
    showLaunch = true;
    const current = installed?.user_launch ?? installed?.launch;
    exe = current?.exe ?? '';
    args = current?.args ?? '';
    candidates = await invoke<string[]>('game_executables', { gameId: game.id }).catch(() => []);
    if (!exe && candidates.length) exe = candidates[0]!;
  }

  /** Any program in the game's folder, such as a mod's loader the list leaves out. */
  const browse = () => run(async () => {
    const picked = await invoke<string | null>('browse_game_executable', { gameId: game.id });
    if (picked) exe = picked;
  });

  const saveLaunch = () => run(async () => {
    await invoke('set_game_launch', { gameId: game.id, exe, args });
    await refreshInstalled();
    showLaunch = false;
  });

  async function resetLaunch() {
    if (!(await ask('Forget your choice? The game starts the way the library or its mods set up again, on every PC.', 'Reset')))
      return;
    run(async () => {
      await invoke('reset_game_launch', { gameId: game.id });
      await refreshInstalled();
      showLaunch = false;
    });
  }
</script>

<div class="panel stack">
  {#if active && job}
    <div class="row">
      <strong>{phaseLabel[job.phase]}</strong>
      {#if (job.phase === 'downloading' || job.phase === 'verifying') && job.total}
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
      {#if installed.external}
        <button class="btn" type="button" onclick={uninstall} disabled={busy || syncing || installed.running}>
          Remove from Coffer
        </button>
      {:else}
        <button class="btn danger" type="button" onclick={uninstall} disabled={busy || syncing || installed.running}>
          Uninstall
        </button>
      {/if}
    </div>
    <p class="muted small">
      {installed.external ? 'Located in' : 'Installed in'} <code>{installed.install_dir}</code>
      {#if installed.external}(added manually){/if} · {formatBytes(installed.size_bytes)}
      {#if installed.last_played_at}· last played {timeAgo(installed.last_played_at)}{/if}
      {#if installed.play_seconds >= 60}· {Math.round(installed.play_seconds / 3600 * 10) / 10} h played{/if}
    </p>
    {#if updateAvailable}
      <div class="alert info small">
        Version {game.version} is available (you have {installed.version}). Uninstall and install again to update.
      </div>
    {/if}
    {#if installed.setup_problem}
      <div class="alert small">
        {installed.setup_problem} The game itself is installed; to try again, uninstall it and install it again.
      </div>
    {/if}
    {#if installed.setup_steps.length > 1 || installed.setup_skipped.length}
      <p class="muted small">
        Installed with
        {#each installed.setup_steps as step, i (i)}{i ? ', then ' : ''}<code>{step}</code>{/each}.
        {#if installed.setup_skipped.length}
          Also in the archive, but not run:
          {#each installed.setup_skipped as other, i (i)}{i ? ', ' : ''}<code>{other}</code>{/each}.
          An admin can add them under <strong>Install and launch</strong> on this page.
        {/if}
      </p>
    {/if}
    {#if !installed.launch}
      <div class="alert small">Coffer couldn't tell which program starts this game. Choose it below.</div>
    {:else if installed.launch_skipped.length}
      <div class="alert small">
        {installed.launch_skipped.join(', ')} {installed.launch_skipped.length === 1 ? 'is' : 'are'} missing, so the
        game starts with <code>{installed.launch.exe}</code> instead.
      </div>
    {/if}
    {#if showLaunch}
      <div class="launch stack">
        <div class="row pick">
          <label class="field grow">
            Program that starts the game
            <select bind:value={exe}>
              {#each candidates as c (c)}<option value={c}>{c}</option>{/each}
              {#if exe && !candidates.includes(exe)}<option value={exe}>{exe}</option>{/if}
            </select>
          </label>
          <button class="btn" type="button" onclick={browse} disabled={busy} title="Choose any program in the game's folder">Browse…</button>
        </div>
        <label class="field">
          Arguments (optional)
          <input type="text" bind:value={args} placeholder="-windowed" maxlength="1000" />
        </label>
        <p class="muted small">Your choice is saved on the server, so it is used on every PC you play on.</p>
        <div class="row">
          <button class="btn" type="button" onclick={saveLaunch} disabled={busy || !exe}>Save</button>
          {#if installed.user_launch}
            <button class="btn" type="button" onclick={resetLaunch} disabled={busy}>Reset to default</button>
          {/if}
          {#if installed.launch}<button class="btn" type="button" onclick={() => (showLaunch = false)}>Close</button>{/if}
        </div>
      </div>
    {:else}
      <p class="muted small">
        {#if installed.launch}
          Starts with <code>{installed.launch.exe}</code>{#if installed.launch.args}&nbsp;<code>{installed.launch.args}</code>{/if}
          ({sourceLabel}) ·
        {/if}
        <button class="link small" type="button" onclick={openLaunch}>Launch options</button>
      </p>
    {/if}
  {:else}
    <div class="row">
      <button class="btn primary large" type="button" data-controller-default onclick={install} disabled={busy || !game.present}>Install</button>
      <button
        class="btn"
        type="button"
        onclick={locate}
        disabled={busy}
        title="Point Coffer at a folder where this game is already installed"
      >
        Already installed…
      </button>
      <span class="muted">{formatBytes(game.size_bytes)} download</span>
    </div>
    {#if cachedArchive}
      <p class="muted small">
        {cachedArchive.kept ? 'A kept installer archive' : 'An installer archive'}
        ({formatBytes(cachedArchive.size_bytes)}) is on this PC — Install will verify and reuse it without downloading
        again. · <button class="link small" type="button" onclick={deleteCached} disabled={busy}>Delete archive</button>
      </p>
    {/if}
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

  .pick {
    align-items: flex-end;
  }

  .grow {
    flex: 1;
    min-width: 0;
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
