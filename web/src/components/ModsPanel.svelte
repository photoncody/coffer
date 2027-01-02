<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { onDestroy, onMount } from 'svelte';
  import { api, ask, errorMessage, isTauri } from '../lib/api';
  import { local, refreshInstalled } from '../lib/client.svelte';
  import { formatBytes, formatDate } from '../lib/format';
  import { basePath, href } from '../lib/router.svelte';
  import { session } from '../lib/session.svelte';
  import type { GameDetail, ModImport, ModInfo } from '../lib/types';
  import ModForm from './ModForm.svelte';
  import ModSettingsForm from './ModSettingsForm.svelte';

  let { game, onsaved }: { game: GameDetail; onsaved: (game: GameDetail) => void } = $props();

  let mods = $state<ModInfo[]>([]);
  let loaded = $state(false);
  /** The server told which mods there are, so others are gone from it. */
  let listed = $state(false);
  let error = $state('');
  let busy = $state<number | null>(null);

  // Admins: what is being edited. A form is made anew for every `mod`.
  let form = $state<{ kind: 'mod'; mod: ModInfo | null } | { kind: 'settings' } | null>(null);
  let imports = $state<ModImport[]>([]);

  const installed = $derived(isTauri ? local.installed[game.id] : undefined);
  const isAdmin = $derived(!!session.me?.is_admin && !isTauri);
  /** Installed here, but the server doesn't have them (any more). */
  const orphans = $derived((installed?.mods ?? []).filter((i) => !mods.some((m) => m.id === i.mod_id)));
  const hasModsFolder = $derived(!!game.mod_settings?.folder || !!game.mod_settings?.own_folder);

  async function load() {
    try {
      mods = await api<ModInfo[]>('GET', `/games/${game.id}/mods`);
      listed = true;
    } catch (e) {
      error = errorMessage(e);
    } finally {
      loaded = true;
    }
  }

  let timer: ReturnType<typeof setTimeout> | undefined;
  let gone = false;

  /** Follows downloads from Nexus Mods until none is running. */
  async function watchImports() {
    clearTimeout(timer);
    try {
      const before = imports;
      imports = await api<ModImport[]>('GET', `/admin/games/${game.id}/mod-imports`);
      if (before.some((b) => !b.error && !imports.some((i) => i.mod_id === b.mod_id))) await load();
    } catch {
      // Tried again below while one is known to be running.
    }
    if (!gone && imports.some((i) => !i.error)) timer = setTimeout(watchImports, 1500);
  }

  onMount(() => {
    load();
    if (isAdmin) watchImports();
  });
  onDestroy(() => {
    gone = true;
    clearTimeout(timer);
  });

  function installedMod(id: number) {
    return installed?.mods.find((m) => m.mod_id === id);
  }

  function progress(id: number) {
    const p = local.mods[`${game.id}:${id}`];
    return p && ['downloading', 'installing', 'removing'].includes(p.phase) ? p : undefined;
  }

  async function run(id: number, action: () => Promise<unknown>) {
    busy = id;
    error = '';
    try {
      await action();
      if (isTauri) await refreshInstalled();
    } catch (e) {
      error = errorMessage(e);
    } finally {
      busy = null;
    }
  }

  const install = (m: ModInfo) => run(m.id, () => invoke('install_mod', { gameId: game.id, modId: m.id }));

  async function remove(id: number, name: string) {
    if (!(await ask(`Remove ${name}? Its files are deleted and the game files it replaced are put back.`, 'Remove'))) return;
    run(id, () => invoke('remove_mod', { gameId: game.id, modId: id }));
  }

  // --- Admin ---
  async function saved() {
    form = null;
    error = '';
    // In this order: a small download may be done already, and is loaded then.
    await watchImports();
    await load();
  }

  /** Loads too: saving may have failed after the mod was added. */
  function closeForm() {
    form = null;
    load();
  }

  async function settingsSaved(changed: GameDetail) {
    form = null;
    onsaved(changed);
    await load();
  }

  async function deleteMod(m: ModInfo) {
    if (!(await ask(`Delete ${m.name} from the server? PCs that installed it keep it until they remove it.`, 'Delete'))) return;
    run(m.id, async () => {
      await api('DELETE', `/admin/games/${game.id}/mods/${m.id}`);
      await load();
    });
  }
</script>

{#if loaded && (mods.length || orphans.length || isAdmin)}
  <div class="card stack">
    <div class="row">
      <h3>Mods</h3>
      <div class="spacer"></div>
      {#if isAdmin && !form}
        <button class="btn small" type="button" onclick={() => (form = { kind: 'settings' })}>Mods folder</button>
        <button class="btn small" type="button" onclick={() => (form = { kind: 'mod', mod: null })}>Add a mod</button>
      {/if}
    </div>

    {#if isAdmin && !form}
      <p class="muted small">
        {#if hasModsFolder}
          Mods go into <code>{[game.mod_settings.folder, game.mod_settings.own_folder ? '<mod name>' : ''].filter(Boolean).join('/')}</code> unless a mod says otherwise.
        {:else}
          Choose a mods folder for this game, so you don't have to enter one for every mod.
        {/if}
      </p>
    {/if}

    {#if isTauri && !installed && mods.length}
      <p class="muted small">Install the game to add mods to it.</p>
    {/if}

    {#if mods.length}
      <ul class="mods">
        {#each mods as m (m.id)}
          {@const mine = installedMod(m.id)}
          {@const p = progress(m.id)}
          {@const fetching = imports.find((i) => i.mod_id === m.id)}
          <li>
            <div class="grow">
              <div>
                <strong>{m.name}</strong>
                {#if m.version}<span class="muted">v{m.version}</span>{/if}
                {#if m.author}<span class="muted">by {m.author}</span>{/if}
                {#if mine && mine.revision < m.revision}
                  <span class="badge accent">Update available</span>
                {:else if mine}
                  <span class="badge success">Installed</span>
                {/if}
                {#if !m.file_name}<span class="badge">No archive yet</span>{/if}
              </div>
              {#if m.description}<p class="muted small">{m.description}</p>{/if}
              <p class="muted small">
                {#if m.file_name}{`${formatBytes(m.size_bytes)} · `}{/if}into {#if m.target_dir}<code>{m.target_dir}</code>{:else}the game folder{/if}
                · updated {formatDate(m.updated_at)}
                {#if m.nexus_url}· <a href={m.nexus_url} target="_blank" rel="noreferrer">Nexus Mods</a>{/if}
              </p>
              {#if m.launch}
                <p class="muted small">
                  Starts the game with <code>{m.launch.exe}</code>{#if m.launch.args}&nbsp;<code>{m.launch.args}</code>{/if} while installed
                </p>
              {/if}
              {#if fetching?.error}
                <p class="small">Downloading from Nexus Mods failed: {fetching.error}</p>
              {:else if fetching}
                <p class="small">Downloading from Nexus Mods… {fetching.total ? Math.floor((fetching.done / fetching.total) * 100) : 0}%</p>
              {/if}
              {#if p}
                <p class="small">
                  {p.phase === 'downloading' ? `Downloading… ${p.total ? Math.floor((p.done / p.total) * 100) : 0}%` : p.phase === 'installing' ? 'Installing…' : 'Removing…'}
                </p>
              {/if}
            </div>
            <div class="row end">
              {#if installed && m.file_name}
                {#if !mine}
                  <button class="btn small" type="button" disabled={busy !== null || installed.running} onclick={() => install(m)}>Install</button>
                {:else}
                  {#if mine.revision < m.revision}
                    <button class="btn small primary" type="button" disabled={busy !== null || installed.running} onclick={() => install(m)}>Update</button>
                  {/if}
                  <button class="btn small danger" type="button" disabled={busy !== null || installed.running} onclick={() => remove(m.id, m.name)}>Remove</button>
                {/if}
              {:else if !isTauri && m.file_name}
                <a class="btn small" href={`${basePath}/api/v1/games/${game.id}/mods/${m.id}/download`} download>Download</a>
              {/if}
              {#if isAdmin}
                <button class="btn small" type="button" disabled={busy !== null || !!form || (!!fetching && !fetching.error)} onclick={() => (form = { kind: 'mod', mod: m })}>Edit</button>
                <button class="btn small danger" type="button" disabled={busy !== null} onclick={() => deleteMod(m)}>Delete</button>
              {/if}
            </div>
          </li>
        {/each}
      </ul>
    {:else if !form && isAdmin}
      <p class="muted small">No mods yet. Mods are installed from the Coffer client; see <a href={href('/docs/mods')}>Mods</a>.</p>
    {/if}

    {#if orphans.length}
      <ul class="mods">
        {#each orphans as m (m.mod_id)}
          {@const p = progress(m.mod_id)}
          <li>
            <div class="grow">
              <div>
                <strong>{m.name}</strong>
                {#if m.version}<span class="muted">v{m.version}</span>{/if}
                <span class="badge success">Installed</span>
              </div>
              {#if listed}<p class="muted small">No longer on the server. It stays here until you remove it.</p>{/if}
              {#if p}<p class="small">Removing…</p>{/if}
            </div>
            <div class="row end">
              <button class="btn small danger" type="button" disabled={busy !== null || installed?.running} onclick={() => remove(m.mod_id, m.name)}>Remove</button>
            </div>
          </li>
        {/each}
      </ul>
    {/if}

    {#if installed?.running}<p class="muted small">Close the game to change its mods.</p>{/if}

    {#if form?.kind === 'mod'}
      <ModForm {game} mod={form.mod} onsaved={saved} onclose={closeForm} />
    {:else if form?.kind === 'settings'}
      <ModSettingsForm {game} onsaved={settingsSaved} onclose={() => (form = null)} />
    {/if}

    {#if error}<div class="alert small">{error}</div>{/if}
  </div>
{/if}

<style>
  h3 {
    margin: 0;
  }

  p {
    margin: 2px 0 0;
  }

  .mods {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .mods li {
    display: flex;
    gap: 12px;
    align-items: center;
    padding: 10px 0;
    border-bottom: 1px solid var(--border);
  }

  .mods li:last-child {
    border-bottom: none;
  }

  .grow {
    flex: 1;
    min-width: 0;
  }

  .end {
    justify-content: flex-end;
    gap: 6px;
  }

  .badge {
    margin-left: 6px;
  }
</style>
