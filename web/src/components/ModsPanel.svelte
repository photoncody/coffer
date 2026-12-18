<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { onMount } from 'svelte';
  import { api, ask, errorMessage, isTauri } from '../lib/api';
  import { local, refreshInstalled } from '../lib/client.svelte';
  import { formatBytes, formatDate } from '../lib/format';
  import { basePath, href } from '../lib/router.svelte';
  import { session } from '../lib/session.svelte';
  import type { GameDetail, ModInfo } from '../lib/types';

  let { game }: { game: GameDetail } = $props();

  let mods = $state<ModInfo[]>([]);
  let loaded = $state(false);
  let error = $state('');
  let busy = $state<number | null>(null);

  // Admin form, for a new mod (id null) or an existing one.
  let form = $state<{
    id: number | null;
    name: string;
    version: string;
    description: string;
    target_dir: string;
    strip_top_folder: boolean;
    launch_exe: string;
    launch_args: string;
  } | null>(null);
  let file = $state<File | null>(null);
  let uploadPercent = $state<number | null>(null);

  const installed = $derived(isTauri ? local.installed[game.id] : undefined);
  const isAdmin = $derived(!!session.me?.is_admin && !isTauri);

  async function load() {
    try {
      mods = await api<ModInfo[]>('GET', `/games/${game.id}/mods`);
    } catch (e) {
      error = errorMessage(e);
    } finally {
      loaded = true;
    }
  }

  onMount(load);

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

  async function remove(m: ModInfo) {
    if (!(await ask(`Remove ${m.name}? Its files are deleted and the game files it replaced are put back.`, 'Remove'))) return;
    run(m.id, () => invoke('remove_mod', { gameId: game.id, modId: m.id }));
  }

  // --- Admin ---
  function startNew() {
    form = { id: null, name: '', version: '', description: '', target_dir: '', strip_top_folder: true, launch_exe: '', launch_args: '' };
    file = null;
  }

  function startEdit(m: ModInfo) {
    form = {
      id: m.id,
      name: m.name,
      version: m.version ?? '',
      description: m.description ?? '',
      target_dir: m.target_dir,
      strip_top_folder: m.strip_top_folder,
      launch_exe: m.launch?.exe ?? '',
      launch_args: m.launch?.args ?? '',
    };
    file = null;
  }

  /** PUT the archive with upload progress (fetch can't report it). */
  function uploadFile(modId: number, f: File): Promise<void> {
    return new Promise((resolve, reject) => {
      const xhr = new XMLHttpRequest();
      xhr.open('PUT', `${basePath}/api/v1/admin/games/${game.id}/mods/${modId}/file?file_name=${encodeURIComponent(f.name)}`);
      xhr.setRequestHeader('x-coffer-csrf', '1');
      xhr.upload.onprogress = (e) => {
        if (e.lengthComputable) uploadPercent = Math.floor((e.loaded / e.total) * 100);
      };
      xhr.onload = () => {
        if (xhr.status >= 200 && xhr.status < 300) resolve();
        else {
          let message = `Upload failed (${xhr.status})`;
          try {
            message = JSON.parse(xhr.responseText).message ?? message;
          } catch {
            // keep the generic message
          }
          reject(new Error(message));
        }
      };
      xhr.onerror = () => reject(new Error('The upload was interrupted.'));
      xhr.send(f);
    });
  }

  async function saveForm(event: SubmitEvent) {
    event.preventDefault();
    if (!form) return;
    if (form.id === null && !file) {
      error = 'Choose the mod archive (.zip, .7z or .rar).';
      return;
    }
    const body = {
      name: form.name,
      version: form.version,
      description: form.description,
      target_dir: form.target_dir,
      strip_top_folder: form.strip_top_folder,
      launch: form.launch_exe.trim() ? { exe: form.launch_exe, args: form.launch_args, working_dir: '' } : null,
    };
    run(-1, async () => {
      const saved =
        form!.id === null
          ? await api<ModInfo>('POST', `/admin/games/${game.id}/mods`, body)
          : await api<ModInfo>('PUT', `/admin/games/${game.id}/mods/${form!.id}`, body);
      if (file) {
        uploadPercent = 0;
        try {
          await uploadFile(saved.id, file);
        } finally {
          uploadPercent = null;
        }
      }
      form = null;
      file = null;
      await load();
    });
  }

  async function deleteMod(m: ModInfo) {
    if (!(await ask(`Delete ${m.name} from the server? PCs that installed it keep it until they remove it.`, 'Delete'))) return;
    run(m.id, async () => {
      await api('DELETE', `/admin/games/${game.id}/mods/${m.id}`);
      await load();
    });
  }
</script>

{#if loaded && (mods.length || isAdmin)}
  <div class="card stack">
    <div class="row">
      <h3>Mods</h3>
      <div class="spacer"></div>
      {#if isAdmin && !form}<button class="btn small" type="button" onclick={startNew}>Add a mod</button>{/if}
    </div>

    {#if isTauri && !installed && mods.length}
      <p class="muted small">Install the game to add mods to it.</p>
    {/if}

    {#if mods.length}
      <ul class="mods">
        {#each mods as m (m.id)}
          {@const mine = installedMod(m.id)}
          {@const p = progress(m.id)}
          <li>
            <div class="grow">
              <div>
                <strong>{m.name}</strong>
                {#if m.version}<span class="muted">v{m.version}</span>{/if}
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
              </p>
              {#if m.launch}
                <p class="muted small">
                  Starts the game with <code>{m.launch.exe}</code>{#if m.launch.args}&nbsp;<code>{m.launch.args}</code>{/if} while installed
                </p>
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
                  <button class="btn small danger" type="button" disabled={busy !== null || installed.running} onclick={() => remove(m)}>Remove</button>
                {/if}
              {:else if !isTauri && m.file_name}
                <a class="btn small" href={`${basePath}/api/v1/games/${game.id}/mods/${m.id}/download`} download>Download</a>
              {/if}
              {#if isAdmin}
                <button class="btn small" type="button" disabled={busy !== null} onclick={() => startEdit(m)}>Edit</button>
                <button class="btn small danger" type="button" disabled={busy !== null} onclick={() => deleteMod(m)}>Delete</button>
              {/if}
            </div>
          </li>
        {/each}
      </ul>
    {:else if !form}
      <p class="muted small">No mods yet. Mods are installed from the Coffer client; see <a href={href('/docs/mods')}>Mods</a>.</p>
    {/if}

    {#if installed?.running}<p class="muted small">Close the game to change its mods.</p>{/if}

    {#if form}
      <form class="stack edit" onsubmit={saveForm}>
        <h3>{form.id === null ? 'Add a mod' : `Edit ${form.name}`}</h3>
        <div class="grid">
          <label class="field">Name <input type="text" bind:value={form.name} required maxlength="200" /></label>
          <label class="field">Version <input type="text" bind:value={form.version} placeholder="1.0" /></label>
        </div>
        <label class="field">Description <input type="text" bind:value={form.description} placeholder="What it changes, where it comes from" /></label>
        <label class="field">
          Unpack into (folder inside the game folder)
          <input type="text" bind:value={form.target_dir} placeholder="empty = the game folder, e.g. Data or BepInEx/plugins" />
        </label>
        <label class="row small check">
          <input type="checkbox" bind:checked={form.strip_top_folder} />
          Drop the archive's top folder when it has only one (common for downloaded mods)
        </label>
        <div class="grid">
          <label class="field">
            Starts the game with (optional, inside the game folder)
            <input type="text" bind:value={form.launch_exe} placeholder="e.g. skse64_loader.exe" />
          </label>
          <label class="field">
            Its arguments
            <input type="text" bind:value={form.launch_args} maxlength="1000" disabled={!form.launch_exe.trim()} />
          </label>
        </div>
        <p class="muted small">For script extenders and mod loaders: while the mod is installed, the game starts with this program instead.</p>
        <label class="field">
          {form.id === null ? 'Archive' : 'New archive (optional; clients will be offered an update)'}
          <input type="file" accept=".zip,.7z,.rar" onchange={(e) => (file = e.currentTarget.files?.[0] ?? null)} />
        </label>
        {#if uploadPercent !== null}
          <div class="bar"><div style="width: {uploadPercent}%"></div></div>
          <p class="muted small">Uploading… {uploadPercent}%</p>
        {/if}
        <div class="row">
          <button class="btn primary" type="submit" disabled={busy !== null}>{form.id === null ? 'Add mod' : 'Save'}</button>
          <button class="btn" type="button" disabled={busy !== null} onclick={() => (form = null)}>Cancel</button>
        </div>
      </form>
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

  .edit {
    border-top: 1px solid var(--border);
    padding-top: 16px;
  }

  .grid {
    display: grid;
    grid-template-columns: 2fr 1fr;
    gap: 12px;
  }

  .check {
    gap: 8px;
    cursor: pointer;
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
  }
</style>
