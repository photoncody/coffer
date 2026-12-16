<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { onMount } from 'svelte';
  import { api, ask, errorMessage, isTauri } from '../lib/api';
  import { local, refreshInstalled } from '../lib/client.svelte';
  import { formatBytes, formatDateTime, timeAgo } from '../lib/format';
  import { basePath, href } from '../lib/router.svelte';
  import { session } from '../lib/session.svelte';
  import type { GameDetail, SaveConfig, SaveList } from '../lib/types';

  let { game }: { game: GameDetail } = $props();

  let config = $state<SaveConfig | null>(null);
  let list = $state<SaveList | null>(null);
  let error = $state('');
  let notice = $state('');
  let busy = $state(false);

  // Admin: save locations.
  let editing = $state(false);
  let mode = $state<'auto' | 'none' | 'entry'>('auto');
  let entryName = $state('');
  let entryQuery = $state('');
  let entryResults = $state<string[]>([]);
  let customText = $state('');

  const installed = $derived(isTauri ? local.installed[game.id] : undefined);
  const syncEvent = $derived(local.sync[game.id]);
  const syncing = $derived(!!syncEvent && ['checking', 'downloading', 'uploading'].includes(syncEvent.phase));
  const paths = $derived(config ? Object.entries(config.files) : []);

  async function load() {
    try {
      [config, list] = await Promise.all([
        api<SaveConfig>('GET', `/games/${game.id}/saves/config`),
        api<SaveList>('GET', `/games/${game.id}/saves`),
      ]);
    } catch (e) {
      error = errorMessage(e);
    }
  }

  onMount(load);

  // Reload the version list when a sync in the client finishes.
  $effect(() => {
    if (syncEvent?.phase === 'done' || syncEvent?.phase === 'error') {
      if (syncEvent.message) notice = syncEvent.message;
      load();
    }
  });

  async function run(action: () => Promise<unknown>) {
    busy = true;
    error = '';
    notice = '';
    try {
      await action();
    } catch (e) {
      error = errorMessage(e);
    } finally {
      busy = false;
    }
  }

  const uploadNow = () =>
    run(async () => {
      notice = await invoke<string>('sync_saves_now', { gameId: game.id });
      await refreshInstalled();
      await load();
    });

  async function restore(id: number, when: number, device: string | null) {
    const message = `Replace the saves on this PC with the version from ${device ?? 'another device'} (${formatDateTime(when)})? This PC's current saves are backed up first.`;
    if (!(await ask(message, 'Restore'))) return;
    run(async () => {
      await invoke('restore_save_version', { gameId: game.id, snapshotId: id });
      await refreshInstalled();
    });
  }

  async function remove(id: number) {
    if (!(await ask('Delete this save version from the server? This cannot be undone.', 'Delete'))) return;
    run(async () => {
      await api('DELETE', `/games/${game.id}/saves/${id}`);
      await load();
    });
  }

  const toggleSync = (enabled: boolean) =>
    run(async () => {
      await invoke('set_save_sync', { gameId: game.id, enabled });
      await refreshInstalled();
    });

  const openBackups = () => run(() => invoke('open_save_backups', { gameId: game.id }));

  function startEditing() {
    if (!config) return;
    mode = config.manifest_override === null ? 'auto' : config.manifest_override === '' ? 'none' : 'entry';
    entryName = config.manifest_override ?? config.manifest_name ?? '';
    entryQuery = entryName;
    entryResults = [];
    customText = config.custom_paths.join('\n');
    editing = true;
  }

  async function searchEntries(event: SubmitEvent) {
    event.preventDefault();
    try {
      entryResults = await api<string[]>('GET', `/admin/saves/manifest/search?q=${encodeURIComponent(entryQuery)}`);
      if (!entryResults.length) error = 'No manifest entry matches that search.';
    } catch (e) {
      error = errorMessage(e);
    }
  }

  const saveSettings = () =>
    run(async () => {
      const manifest_name = mode === 'auto' ? null : mode === 'none' ? '' : entryName;
      const custom_paths = customText.split('\n').map((p) => p.trim()).filter(Boolean);
      config = await api<SaveConfig>('PUT', `/admin/games/${game.id}/saves`, { manifest_name, custom_paths });
      editing = false;
    });
</script>

<div class="card stack">
  <div class="row">
    <h3>Saves</h3>
    {#if config && !config.enabled}
      <span class="badge">Not synced</span>
    {/if}
    <div class="spacer"></div>
    {#if installed && config?.enabled}
      <label class="toggle small">
        <input type="checkbox" checked={installed.save_sync.enabled} onchange={(e) => toggleSync(e.currentTarget.checked)} />
        Sync on this PC
      </label>
    {/if}
  </div>

  {#if config && !config.enabled}
    <p class="muted small">
      Coffer doesn't know where this game keeps its saves{config.manifest_name ? '' : ' (no match in the Ludusavi manifest)'}.
      {#if session.me?.is_admin}Add its save folder under <em>Save locations</em> below.{:else}An administrator can add it.{/if}
    </p>
  {:else if config}
    {#if installed}
      <div class="row small">
        {#if syncing}
          <span class="muted">{syncEvent?.phase === 'checking' ? 'Checking saves…' : syncEvent?.phase === 'downloading' ? 'Downloading saves…' : 'Uploading saves…'}</span>
        {:else if installed.save_sync.last_synced_at}
          <span class="muted">Last synced {timeAgo(installed.save_sync.last_synced_at)}.</span>
        {:else}
          <span class="muted">Not synced from this PC yet. Saves sync when you play.</span>
        {/if}
        <div class="spacer"></div>
        <button class="btn small" type="button" onclick={uploadNow} disabled={busy || syncing || installed.running}>Upload now</button>
        <button class="btn small" type="button" onclick={openBackups}>Backups</button>
      </div>
    {:else if !isTauri}
      <p class="muted small">Saves sync automatically when you play from the Coffer client. Every version is kept here.</p>
    {/if}
  {/if}

  {#if notice}<div class="alert info small">{notice}</div>{/if}
  {#if error}<div class="alert small">{error}</div>{/if}

  {#if list && list.snapshots.length}
    <div class="table-wrap">
      <table class="versions">
        <thead><tr><th>Saved</th><th>From</th><th>Files</th><th></th></tr></thead>
        <tbody>
          {#each list.snapshots as s (s.id)}
            <tr>
              <td>
                {formatDateTime(s.created_at)}
                {#if s.id === list.head?.id}<span class="badge accent">newest</span>{/if}
                {#if installed && s.id === installed.save_sync.last_snapshot_id}<span class="badge">on this PC</span>{/if}
              </td>
              <td class="muted">{s.device_name ?? '—'}</td>
              <td class="muted">{s.file_count} · {formatBytes(s.size_bytes)}</td>
              <td class="right">
                <div class="row end">
                  {#if installed}
                    <button class="btn small" type="button" disabled={busy || syncing || installed.running} onclick={() => restore(s.id, s.created_at, s.device_name)}>Restore</button>
                  {:else if !isTauri}
                    <a class="btn small" href={`${basePath}/api/v1/games/${game.id}/saves/${s.id}`} download>Download</a>
                  {/if}
                  <button class="btn small danger" type="button" disabled={busy} onclick={() => remove(s.id)}>Delete</button>
                </div>
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {:else if list && config?.enabled}
    <p class="muted small">No saves stored yet.</p>
  {/if}

  {#if session.me?.is_admin && config}
    <details
      open={editing}
      ontoggle={(e) => {
        const open = e.currentTarget.open;
        if (open && !editing) startEditing();
        else if (!open) editing = false;
      }}
    >
      <summary class="small">Save locations</summary>
      <div class="stack locations">
        <p class="muted small">
          {#if config.manifest_name}
            From the Ludusavi manifest entry <strong>{config.manifest_name}</strong>{config.manifest_override === null ? ' (matched automatically)' : ''}.
          {:else}
            No Ludusavi manifest entry is used.
          {/if}
          Only save files are synced, not settings.
        </p>
        {#if paths.length}
          <ul class="paths small">
            {#each paths as [path, rule] (path)}
              <li>
                <code>{path}</code>
                {#if rule.tags.length}<span class="muted">{rule.tags.join(', ')}</span>{/if}
                {#if rule.when.length}<span class="muted">· {rule.when.map((w) => [w.os, w.store].filter(Boolean).join('/')).join(', ')}</span>{/if}
              </li>
            {/each}
          </ul>
        {/if}
        <fieldset class="stack">
          <label class="row small"><input type="radio" bind:group={mode} value="auto" /> Match the manifest automatically</label>
          <label class="row small"><input type="radio" bind:group={mode} value="entry" /> Use this manifest entry:</label>
          {#if mode === 'entry'}
            <form class="row" onsubmit={searchEntries}>
              <input type="search" bind:value={entryQuery} placeholder="Search the manifest" aria-label="Search the manifest" />
              <button class="btn small" type="submit">Search</button>
              {#if entryName}<span class="small">Chosen: <strong>{entryName}</strong></span>{/if}
            </form>
            {#if entryResults.length}
              <ul class="results small">
                {#each entryResults as name (name)}
                  <li><button class="link" type="button" onclick={() => { entryName = name; entryResults = []; }}>{name}</button></li>
                {/each}
              </ul>
            {/if}
          {/if}
          <label class="row small"><input type="radio" bind:group={mode} value="none" /> Don't use the manifest</label>
        </fieldset>
        <label class="field small">
          Extra save folders or files, one per line
          <textarea rows="3" bind:value={customText} placeholder={'<winDocuments>/My Games/Example\n<base>/saves'}></textarea>
        </label>
        <p class="muted small">
          Start each with <code>&lt;base&gt;</code> (the game's install folder), <code>&lt;winAppData&gt;</code>,
          <code>&lt;winLocalAppData&gt;</code>, <code>&lt;winLocalAppDataLow&gt;</code>, <code>&lt;winDocuments&gt;</code> or
          <code>&lt;home&gt;</code>. <code>*</code> matches any name. See <a href={href('/docs/saves')}>Save sync</a>.
        </p>
        <div class="row">
          <button class="btn" type="button" onclick={saveSettings} disabled={busy || (mode === 'entry' && !entryName)}>Save</button>
        </div>
      </div>
    </details>
  {/if}
</div>

<style>
  h3 {
    margin: 0;
  }

  p {
    margin: 0;
  }

  .toggle {
    display: flex;
    gap: 6px;
    align-items: center;
    cursor: pointer;
  }

  .versions th,
  .versions td {
    padding: 8px 10px;
  }

  .right {
    text-align: right;
  }

  .end {
    justify-content: flex-end;
    gap: 6px;
  }

  .versions .badge {
    margin-left: 6px;
  }

  summary {
    cursor: pointer;
    color: var(--text-muted);
  }

  .locations {
    margin-top: 12px;
  }

  .paths,
  .results {
    margin: 0;
    padding-left: 18px;
  }

  .paths code {
    word-break: break-all;
  }

  fieldset {
    border: none;
    padding: 0;
    margin: 0;
  }

  textarea {
    font: inherit;
    font-family: 'Cascadia Code', Consolas, monospace;
    font-size: 0.85rem;
    color: var(--text);
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 8px 12px;
    font-weight: normal;
  }

  .link {
    background: none;
    border: none;
    color: var(--accent-strong);
    font: inherit;
    cursor: pointer;
    padding: 0;
  }
</style>
