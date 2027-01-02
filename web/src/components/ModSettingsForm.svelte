<script lang="ts">
  import { api, errorMessage } from '../lib/api';
  import { suggestedModSettings } from '../lib/modFolders';
  import type { GameDetail } from '../lib/types';

  // Admins only: the folder all of the game's mods go into.
  let { game, onsaved, onclose }: { game: GameDetail; onsaved: (game: GameDetail) => void; onclose: () => void } = $props();

  // svelte-ignore state_referenced_locally
  const current = game.mod_settings;
  const unset = !current.folder && !current.own_folder && !current.nexus_domain;
  // svelte-ignore state_referenced_locally
  const suggested = unset ? suggestedModSettings(game.title) : null;
  const initial = suggested ?? current;

  let folder = $state(initial.folder);
  let ownFolder = $state(initial.own_folder);
  let nexusDomain = $state(initial.nexus_domain ?? '');
  let busy = $state(false);
  let error = $state('');

  const shown = $derived(folder.trim().replaceAll('\\', '/').replace(/^\/+|\/+$/g, ''));
  const example = $derived([shown, ownFolder ? '<mod name>' : ''].filter(Boolean).join('/') || 'the game folder itself');

  async function save(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    error = '';
    try {
      onsaved(
        await api<GameDetail>('PUT', `/admin/games/${game.id}/mod-settings`, {
          folder,
          own_folder: ownFolder,
          nexus_domain: nexusDomain.trim() || null,
        }),
      );
    } catch (e) {
      error = errorMessage(e);
    } finally {
      busy = false;
    }
  }
</script>

<form class="stack edit" onsubmit={save}>
  <h3>Mods folder</h3>
  {#if suggested}<p class="muted small">Filled in with the usual folder for this game. Check it and save.</p>{/if}
  <label class="field">
    Folder for this game's mods (inside the game folder)
    <input type="text" bind:value={folder} placeholder="e.g. extensions, Mods or Data" />
  </label>
  <label class="row small check">
    <input type="checkbox" bind:checked={ownFolder} />
    Every mod has its own folder in there
  </label>
  <p class="muted small">
    Mods go into <code>{example}</code>.
    {#if ownFolder}Archives that bring the mod's folder keep it; loose files get a folder named after the mod.{/if}
  </p>
  <label class="field">
    Name on Nexus Mods (optional)
    <input type="text" bind:value={nexusDomain} placeholder="the part after nexusmods.com/, e.g. x4foundations" />
  </label>
  {#if error}<div class="alert small">{error}</div>{/if}
  <div class="row">
    <button class="btn primary" type="submit" disabled={busy}>Save</button>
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

  .check {
    gap: 8px;
    cursor: pointer;
  }
</style>
