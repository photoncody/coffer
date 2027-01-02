<script lang="ts">
  import { untrack } from 'svelte';
  import { api, errorMessage } from '../lib/api';
  import { formatBytes, formatDate } from '../lib/format';
  import { fileMd5 } from '../lib/md5';
  import { basePath } from '../lib/router.svelte';
  import { session } from '../lib/session.svelte';
  import type { GameDetail, ModInfo, NexusMod } from '../lib/types';

  // Admins only: adds a mod, or edits `mod`.
  let { game, mod, onsaved, onclose }: { game: GameDetail; mod: ModInfo | null; onsaved: () => void; onclose: () => void } = $props();

  const settings = $derived(game.mod_settings);
  const hasModsFolder = $derived(!!settings.folder || settings.own_folder);
  const nexusOn = $derived(!!session.status?.nexus_enabled);

  const start = untrack(() => mod);
  // Set once the mod is on the server, so trying again after a failed upload
  // doesn't add it twice.
  let id = $state(start?.id ?? null);
  const f = $state({
    name: start?.name ?? '',
    version: start?.version ?? '',
    description: start?.description ?? '',
    author: start?.author ?? '',
    use_game_folder: start ? start.use_game_folder : untrack(() => hasModsFolder),
    target_dir: start && !start.use_game_folder ? start.target_dir : '',
    strip_top_folder: start ? start.strip_top_folder : true,
    launch_exe: start?.launch?.exe ?? '',
    launch_args: start?.launch?.args ?? '',
  });

  let nexus = $state(start?.nexus ?? null);
  let link = $state(start?.nexus_url ?? '');
  let found = $state<NexusMod | null>(null);
  /** The link `found` was looked up with. */
  let foundLink = '';
  /** The file to download from Nexus Mods; null to choose one here. */
  let fileId = $state<number | null>(null);

  let file = $state<File | null>(null);
  let picker = $state<HTMLInputElement>();
  let note = $state('');
  let error = $state('');
  let busy = $state(false);
  let looking = $state(false);
  let uploadPercent = $state<number | null>(null);
  /** Goes up with every lookup, so a slow earlier one is ignored. */
  let lookup = 0;

  type Detail = 'name' | 'version' | 'description' | 'author';
  let filled: Partial<Record<Detail, string>> = {};
  /** The details are those of the archive chosen last, not of a page that was looked up. */
  let fromArchive = false;

  /** Fills in what is empty or was filled in by an earlier lookup, never what was typed. */
  function fill(details: Record<Detail, string | null>, replace: Detail[] = []) {
    for (const key of Object.keys(details) as Detail[]) {
      const value = details[key];
      if (value && (!f[key].trim() || f[key] === filled[key] || replace.includes(key))) {
        f[key] = value;
        filled[key] = value;
      }
    }
  }

  function use(result: NexusMod, newArchive: boolean) {
    nexus = { domain: result.domain, mod_id: result.mod_id };
    link = result.url;
    fill(
      { name: result.name, version: result.version, description: result.summary, author: result.author },
      // A new archive has a new version, also when the old one was typed.
      newArchive && start ? ['version'] : [],
    );
  }

  /** Takes back what was filled in for an archive that is no longer chosen. */
  function forgetArchive() {
    if (!fromArchive) return;
    for (const key of Object.keys(filled) as Detail[]) {
      if (f[key] === filled[key]) f[key] = start?.[key] ?? '';
    }
    filled = {};
    nexus = start?.nexus ?? null;
    link = start?.nexus_url ?? '';
    fromArchive = false;
  }

  const ask = (body: { link?: string; file_name?: string; md5?: string }) =>
    api<NexusMod | null>('POST', `/admin/games/${game.id}/mod-lookup`, body);

  async function lookUpLink() {
    const mine = ++lookup;
    looking = true;
    error = note = '';
    try {
      const typed = link.trim();
      const result = await ask({ link: typed });
      if (mine !== lookup || !result) return;
      found = result;
      foundLink = typed;
      const wanted = result.files.find((x) => x.file_id === result.file_id);
      fileId = result.can_download && !file && wanted?.supported ? wanted.file_id : null;
      use(result, fileId !== null);
      fromArchive = false;
    } catch (e) {
      if (mine === lookup) error = errorMessage(e);
    } finally {
      if (mine === lookup) looking = false;
    }
  }

  function chooseNexusFile() {
    const chosen = found?.files.find((x) => x.file_id === fileId);
    if (!chosen) return;
    file = null;
    if (picker) picker.value = '';
    if (chosen.version) {
      f.version = chosen.version;
      filled.version = chosen.version;
    }
  }

  /** Finds out which mod an archive is: by its name, then by its contents. */
  async function choose(chosen: File | null) {
    const mine = ++lookup;
    file = chosen;
    looking = false;
    note = error = '';
    forgetArchive();
    if (!chosen) return;
    fileId = null;
    if (!nexusOn) return;
    if (!settings.nexus_domain) {
      note = "To fill in the details from Nexus Mods, set the game's name there under Mods folder, or look up the mod's page above.";
      return;
    }
    looking = true;
    try {
      note = 'Looking for this archive on Nexus Mods…';
      let result = await ask({ file_name: chosen.name });
      if (!result && mine === lookup) {
        const md5 = await fileMd5(
          chosen,
          (percent) => (note = `Reading the archive to find it on Nexus Mods… ${percent}%`),
          () => mine !== lookup,
        );
        if (md5) result = await ask({ md5 });
      }
      if (mine !== lookup) return;
      if (result) {
        found = null;
        use(result, true);
        fromArchive = true;
        note = `Recognized as ${result.name}${result.author ? ` by ${result.author}` : ''} on Nexus Mods. Check the details before saving.`;
      } else {
        note = 'Not found on Nexus Mods. Fill in the details yourself.';
      }
    } catch (e) {
      // Only a convenience: the mod can be added without it.
      if (mine === lookup) note = `Could not look up the archive: ${errorMessage(e)}`;
    } finally {
      if (mine === lookup) looking = false;
    }
  }

  function unlink() {
    nexus = null;
    found = null;
    fileId = null;
    link = '';
  }

  /** PUT the archive with upload progress (fetch can't report it). */
  function uploadFile(modId: number, archive: File): Promise<void> {
    return new Promise((resolve, reject) => {
      const xhr = new XMLHttpRequest();
      xhr.open('PUT', `${basePath}/api/v1/admin/games/${game.id}/mods/${modId}/file?file_name=${encodeURIComponent(archive.name)}`);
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
      xhr.send(archive);
    });
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (!start && !file && fileId === null) {
      error = 'Choose the mod archive (.zip, .7z or .rar).';
      return;
    }
    // Stops a lookup that is still running from changing what is saved.
    lookup++;
    looking = false;
    busy = true;
    error = '';
    const body = {
      name: f.name,
      version: f.version,
      description: f.description,
      author: f.author,
      use_game_folder: f.use_game_folder,
      target_dir: f.target_dir,
      strip_top_folder: f.strip_top_folder,
      launch: f.launch_exe.trim() ? { exe: f.launch_exe, args: f.launch_args, working_dir: '' } : null,
      nexus,
    };
    try {
      const path = `/admin/games/${game.id}/mods`;
      if (id === null) id = (await api<ModInfo>('POST', path, body)).id;
      else await api<ModInfo>('PUT', `${path}/${id}`, body);
      if (file) {
        uploadPercent = 0;
        await uploadFile(id, file);
      } else if (fileId !== null) {
        await api('POST', `${path}/${id}/nexus`, { file_id: fileId, link: foundLink });
      }
      onsaved();
    } catch (e) {
      error = errorMessage(e);
    } finally {
      busy = false;
      uploadPercent = null;
    }
  }
</script>

<form class="stack edit" onsubmit={save}>
  <h3>{start ? `Edit ${start.name}` : 'Add a mod'}</h3>

  {#if nexusOn}
    <label class="field">
      Nexus Mods page (optional)
      <span class="row">
        <input
          type="text"
          class="grow"
          bind:value={link}
          placeholder="https://www.nexusmods.com/{settings.nexus_domain ?? 'x4foundations'}/mods/…"
          onkeydown={(e) => {
            if (e.key === 'Enter') {
              e.preventDefault();
              if (link.trim() && !looking) lookUpLink();
            }
          }}
        />
        <button class="btn" type="button" disabled={looking || busy || !link.trim()} onclick={lookUpLink}>Look up</button>
      </span>
    </label>
    {#if found}
      {#if found.can_download}
        <label class="field">
          File
          <select bind:value={fileId} onchange={chooseNexusFile}>
            {#each found.files as x (x.file_id)}
              <option value={x.file_id} disabled={!x.supported}>
                {[x.name, x.version && `v${x.version}`, x.category?.toLowerCase().replaceAll('_', ' '), formatBytes(x.size_bytes), formatDate(x.uploaded_at)]
                  .filter(Boolean)
                  .join(' · ')}{x.supported ? '' : ' (not an archive)'}
              </option>
            {/each}
            <option value={null}>{start ? 'Keep the archive, or choose one below' : 'Choose the archive below'}</option>
          </select>
        </label>
      {:else}
        <p class="muted small">
          Coffer can only download from Nexus Mods with a Premium account. <a href="{found.url}?tab=files" target="_blank" rel="noreferrer">Download the file</a>
          and choose it below.
        </p>
      {/if}
    {/if}
  {/if}
  {#if nexus}
    <p class="muted small">
      Linked to <a href="https://www.nexusmods.com/{nexus.domain}/mods/{nexus.mod_id}" target="_blank" rel="noreferrer">{nexus.domain}/mods/{nexus.mod_id}</a>.
      <button class="link" type="button" onclick={unlink}>Unlink</button>
    </p>
  {/if}

  {#if fileId === null}
    <label class="field">
      {start ? 'New archive (optional; clients will be offered an update)' : 'Archive'}
      <input type="file" accept=".zip,.7z,.rar" bind:this={picker} disabled={busy} onchange={(e) => choose(e.currentTarget.files?.[0] ?? null)} />
    </label>
  {/if}
  {#if note}<p class="muted small" role="status">{note}</p>{/if}

  <div class="grid">
    <label class="field">Name <input type="text" bind:value={f.name} required maxlength="200" /></label>
    <label class="field">Version <input type="text" bind:value={f.version} placeholder="1.0" /></label>
  </div>
  <label class="field">Description <input type="text" bind:value={f.description} placeholder="What it changes, where it comes from" /></label>
  <label class="field">Author <input type="text" bind:value={f.author} /></label>

  <label class="field">
    Goes into
    <select bind:value={f.use_game_folder}>
      <option value={true}>
        The game's mods folder ({settings.folder || 'the game folder'}{settings.own_folder ? ', in its own folder' : ''})
      </option>
      <option value={false}>Another folder</option>
    </select>
  </label>
  {#if !f.use_game_folder}
    <label class="field">
      Folder inside the game folder
      <input type="text" bind:value={f.target_dir} placeholder="empty = the game folder, e.g. Data or BepInEx/plugins" />
    </label>
  {/if}
  {#if !f.use_game_folder || !settings.own_folder}
    <label class="row small check">
      <input type="checkbox" bind:checked={f.strip_top_folder} />
      Drop the archive's top folder when it has only one (common for downloaded mods)
    </label>
  {/if}

  <div class="grid">
    <label class="field">
      Starts the game with (optional, inside the game folder)
      <input type="text" bind:value={f.launch_exe} placeholder="e.g. skse64_loader.exe" />
    </label>
    <label class="field">
      Its arguments
      <input type="text" bind:value={f.launch_args} maxlength="1000" disabled={!f.launch_exe.trim()} />
    </label>
  </div>
  <p class="muted small">For script extenders and mod loaders: while the mod is installed, the game starts with this program instead.</p>

  {#if uploadPercent !== null}
    <div class="bar"><div style="width: {uploadPercent}%"></div></div>
    <p class="muted small">Uploading… {uploadPercent}%</p>
  {/if}
  {#if error}<div class="alert small">{error}</div>{/if}
  <div class="row">
    <button class="btn primary" type="submit" disabled={busy}>{start ? 'Save' : 'Add mod'}</button>
    <button class="btn" type="button" disabled={busy} onclick={onclose}>Cancel</button>
  </div>
</form>

<style>
  h3,
  p {
    margin: 0;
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

  .grow {
    flex: 1;
    min-width: 0;
  }

  .check {
    gap: 8px;
    cursor: pointer;
  }

  .link {
    padding: 0;
    border: none;
    background: none;
    color: var(--accent);
    font: inherit;
    cursor: pointer;
    text-decoration: underline;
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
