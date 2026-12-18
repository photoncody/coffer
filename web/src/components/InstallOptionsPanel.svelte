<script lang="ts">
  import { api, errorMessage } from '../lib/api';
  import type { GameDetail, InstallerMode, InstallerType } from '../lib/types';

  // Admins only: how the client installs the game and which program starts it.
  let { game, onsaved }: { game: GameDetail; onsaved: (game: GameDetail) => void } = $props();

  let editing = $state(false);
  let busy = $state(false);
  let error = $state('');

  let mode = $state<InstallerMode>('auto');
  let path = $state('');
  let type = $state<InstallerType>('auto');
  let installerArgs = $state('');
  let exe = $state('');
  let launchArgs = $state('');
  let workingDir = $state('');

  const modeLabel: Record<InstallerMode, string> = {
    auto: 'Detect automatically',
    portable: 'No installer: copy the files (portable)',
    file: 'Run this file',
  };
  const typeLabel: Record<InstallerType, string> = {
    auto: 'Detect from the file',
    inno: 'Inno Setup (GOG)',
    nsis: 'NSIS (Nullsoft)',
    msi: 'Windows Installer (.msi)',
    interactive: 'Other: show its window, the user follows it',
  };

  const customized = $derived(
    game.installer.mode !== 'auto' || game.installer.type !== 'auto' || !!game.installer.args || !!game.launch_override,
  );

  function start() {
    mode = game.installer.mode;
    path = game.installer.path ?? '';
    type = game.installer.type;
    installerArgs = game.installer.args ?? '';
    exe = game.launch_override?.exe ?? '';
    launchArgs = game.launch_override?.args ?? '';
    workingDir = game.launch_override?.working_dir ?? '';
    error = '';
    editing = true;
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    error = '';
    try {
      onsaved(
        await api<GameDetail>('PUT', `/admin/games/${game.id}/install-options`, {
          installer: { mode, path: mode === 'file' ? path : null, type, args: installerArgs || null },
          launch: exe.trim() ? { exe, args: launchArgs, working_dir: workingDir } : null,
        }),
      );
      editing = false;
    } catch (e) {
      error = errorMessage(e);
    } finally {
      busy = false;
    }
  }

  function clearAll() {
    mode = 'auto';
    path = '';
    type = 'auto';
    installerArgs = '';
    exe = '';
    launchArgs = '';
    workingDir = '';
  }
</script>

<div class="card stack">
  <div class="row">
    <h3>Install and launch</h3>
    {#if customized}<span class="badge">Set by hand</span>{/if}
    <div class="spacer"></div>
    <button class="btn small" type="button" onclick={() => (editing ? (editing = false) : start())}>{editing ? 'Close' : 'Change'}</button>
  </div>

  {#if !editing}
    <table class="facts">
      <tbody>
        <tr>
          <th>Installer</th>
          <td>
            {modeLabel[game.installer.mode]}{#if game.installer.mode === 'file'}: <code>{game.installer.path}</code>{/if}
            {#if game.installer.mode !== 'portable' && game.installer.type !== 'auto'}· {typeLabel[game.installer.type]}{/if}
            {#if game.installer.args}· arguments <code>{game.installer.args}</code>{/if}
          </td>
        </tr>
        <tr>
          <th>Starts with</th>
          <td>
            {#if game.launch_override}
              <code>{game.launch_override.exe}</code>
              {#if game.launch_override.args}<code>{game.launch_override.args}</code>{/if}
              {#if game.launch_override.working_dir === '.'}in the game's folder{:else if game.launch_override.working_dir}in <code>{game.launch_override.working_dir}</code>{/if}
            {:else}
              Detected by each PC
            {/if}
          </td>
        </tr>
      </tbody>
    </table>
    <p class="muted small">Players can still choose their own program, and mods can bring one; those come first.</p>
  {:else}
    <form class="stack" onsubmit={save}>
      <label class="field">
        Installer
        <select bind:value={mode}>
          {#each Object.entries(modeLabel) as [value, label] (value)}<option {value}>{label}</option>{/each}
        </select>
      </label>
      {#if mode === 'file'}
        <label class="field">
          Path inside the archive
          <input type="text" bind:value={path} required placeholder="e.g. Game/install_game.exe" />
        </label>
      {/if}
      {#if mode !== 'portable'}
        <div class="grid">
          <label class="field">
            Installer type
            <select bind:value={type}>
              {#each Object.entries(typeLabel) as [value, label] (value)}<option {value}>{label}</option>{/each}
            </select>
          </label>
          <label class="field">
            Arguments (optional, replace Coffer's)
            <input type="text" bind:value={installerArgs} maxlength="1000" placeholder={'e.g. /S /D={dir}'} />
          </label>
        </div>
        <p class="muted small">
          <code>{'{dir}'}</code> is replaced by the game's install folder. For an .msi, Coffer still passes
          <code>/i "package"</code> first.
        </p>
      {/if}

      <label class="field">
        Program that starts the game (inside the install folder; empty = detect)
        <input type="text" bind:value={exe} placeholder="e.g. bin/x64/game.exe" />
      </label>
      {#if exe.trim()}
        <div class="grid">
          <label class="field">
            Arguments (optional)
            <input type="text" bind:value={launchArgs} maxlength="1000" placeholder="-windowed" />
          </label>
          <label class="field">
            Working folder (optional)
            <input type="text" bind:value={workingDir} placeholder="empty = the program's folder, . = the game's folder" />
          </label>
        </div>
      {/if}
      <p class="muted small">
        A new installer applies to the next install. The program applies to every PC the next time the game is opened
        or started.
      </p>

      <div class="row">
        <button class="btn primary" type="submit" disabled={busy}>Save</button>
        <button class="btn" type="button" disabled={busy} onclick={clearAll}>Back to automatic</button>
        <button class="btn" type="button" disabled={busy} onclick={() => (editing = false)}>Cancel</button>
      </div>
    </form>
  {/if}

  {#if error}<div class="alert small">{error}</div>{/if}
</div>

<style>
  h3 {
    margin: 0;
  }

  p {
    margin: 0;
  }

  .facts th {
    width: 120px;
    text-transform: none;
    letter-spacing: 0;
    font-size: 0.9rem;
  }

  .facts td {
    word-break: break-word;
  }

  .facts tr:last-child th,
  .facts tr:last-child td {
    border-bottom: none;
  }

  .grid {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 12px;
  }

  @media (max-width: 560px) {
    .grid {
      grid-template-columns: 1fr;
    }
  }
</style>
