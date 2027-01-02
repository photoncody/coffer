<script lang="ts">
  import { api, errorMessage } from '../lib/api';
  import type { GameDetail, InstallerMode, InstallerStep, InstallerType } from '../lib/types';

  // Admins only: how the client installs the game and which program starts it.
  let { game, onsaved }: { game: GameDetail; onsaved: (game: GameDetail) => void } = $props();

  type Step = { path: string; type: InstallerType; args: string; okCodes: string };
  const blank = (): Step => ({ path: '', type: 'auto', args: '', okCodes: '' });

  let editing = $state(false);
  let busy = $state(false);
  let error = $state('');

  let mode = $state<InstallerMode>('auto');
  // The installers to run. The first is the game's own; detecting
  // automatically uses only its settings, not its path.
  let steps = $state<Step[]>([blank()]);
  let exe = $state('');
  let launchArgs = $state('');
  let workingDir = $state('');

  const modeLabel: Record<InstallerMode, string> = {
    auto: 'Detect automatically',
    portable: 'No installer: copy the files (portable)',
    file: 'Run these files, in order',
  };
  const typeLabel: Record<InstallerType, string> = {
    auto: 'Detect from the file',
    inno: 'Inno Setup (GOG)',
    nsis: 'NSIS (Nullsoft)',
    msi: 'Windows Installer (.msi)',
    interactive: 'Other: show its window, the user follows it',
  };

  const customized = $derived(
    game.installer.mode !== 'auto' ||
      game.installer.type !== 'auto' ||
      !!game.installer.args ||
      !!game.installer.ok_codes?.length ||
      !!game.launch_override,
  );

  function start() {
    mode = game.installer.mode;
    steps = [game.installer, ...(game.installer.then ?? [])].map((s) => ({
      path: s.path ?? '',
      type: s.type,
      args: s.args ?? '',
      okCodes: (s.ok_codes ?? []).join(', '),
    }));
    exe = game.launch_override?.exe ?? '';
    launchArgs = game.launch_override?.args ?? '';
    workingDir = game.launch_override?.working_dir ?? '';
    error = '';
    editing = true;
  }

  /** Reads exit codes the way Windows and other tools write them: 5, 0xC000041D or -1073740771. */
  function parseCodes(text: string): number[] {
    return text
      .split(/[\s,;]+/)
      .filter(Boolean)
      .map((word) => {
        const typed = /^(-?\d+|0x[0-9a-f]+)$/i.test(word) ? Number(word) : NaN;
        // Negative codes are signed 32-bit, so they don't go below -(2 ** 31).
        if (!(typed >= -(2 ** 31) && typed < 2 ** 32)) throw new Error(`"${word}" is not an exit code. Use a number such as 5 or 0xC000041D.`);
        return typed < 0 ? typed + 2 ** 32 : typed;
      });
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    error = '';
    try {
      const [first = blank(), ...rest] = steps;
      const settings = (s: Step) => ({ type: s.type, args: s.args || null, ok_codes: parseCodes(s.okCodes) });
      const then: InstallerStep[] = mode === 'file' ? rest.map((s) => ({ path: s.path, ...settings(s) })) : [];
      // Portable has no installer, so what was typed for one doesn't matter.
      const own = settings(mode === 'portable' ? blank() : first);
      onsaved(
        await api<GameDetail>('PUT', `/admin/games/${game.id}/install-options`, {
          installer: { mode, path: mode === 'file' ? first.path : null, ...own, then },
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

  function move(index: number, by: number) {
    const [step] = steps.splice(index, 1);
    if (step) steps.splice(index + by, 0, step);
  }

  function clearAll() {
    mode = 'auto';
    steps = [blank()];
    exe = '';
    launchArgs = '';
    workingDir = '';
  }
</script>

{#snippet settings(step: { type: InstallerType; args: string | null; ok_codes?: number[] })}
  {#if step.type !== 'auto'}· {typeLabel[step.type]}{/if}
  {#if step.args}· arguments <code>{step.args}</code>{/if}
  {#if step.ok_codes?.length}· also accepts exit code <code>{step.ok_codes.join(', ')}</code>{/if}
{/snippet}

{#snippet installerSettings(step: Step)}
  <div class="grid">
    <label class="field">
      Installer type
      <select bind:value={step.type}>
        {#each Object.entries(typeLabel) as [value, label] (value)}<option {value}>{label}</option>{/each}
      </select>
    </label>
    <label class="field">
      Arguments (optional)
      <input type="text" bind:value={step.args} maxlength="1000" placeholder={'e.g. /S /D={dir}'} />
    </label>
  </div>
  <label class="field">
    Exit codes that also mean success (optional)
    <input type="text" bind:value={step.okCodes} placeholder="e.g. 5 or 0xC0000005" />
  </label>
{/snippet}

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
            {#if game.installer.mode === 'file'}
              <ol class="files">
                {#each [{ ...game.installer, path: game.installer.path ?? '' }, ...(game.installer.then ?? [])] as step, i (i)}
                  <li><code>{step.path}</code> {@render settings(step)}</li>
                {/each}
              </ol>
            {:else}
              {modeLabel[game.installer.mode]}
              {#if game.installer.mode === 'auto'}{@render settings(game.installer)}{/if}
            {/if}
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
      {#if mode === 'auto'}
        <p class="muted small">
          Coffer looks for the game's installer, then for patches, add-ons and mods to install after it. The settings
          below are for the game's own installer.
        </p>
        {#if steps[0]}{@render installerSettings(steps[0])}{/if}
      {:else if mode === 'file'}
        <p class="muted small">Coffer runs exactly these files from top to bottom: the game first, then patches and mods.</p>
        {#each steps as step, i (step)}
          <fieldset class="step stack">
            <legend>{i + 1}. {i === 0 ? 'The game' : 'Then'}</legend>
            <label class="field">
              Path inside the archive
              <input
                type="text"
                bind:value={step.path}
                required
                placeholder={i === 0 ? 'e.g. Game/setup.exe' : 'e.g. Patches/patch_1.1.exe'}
              />
            </label>
            {@render installerSettings(step)}
            {#if steps.length > 1}
              <div class="row">
                <button class="btn small" type="button" disabled={i === 0} aria-label={`Move file ${i + 1} up`} onclick={() => move(i, -1)}>Move up</button>
                <button class="btn small" type="button" disabled={i === steps.length - 1} aria-label={`Move file ${i + 1} down`} onclick={() => move(i, 1)}>Move down</button>
                <button class="btn small" type="button" aria-label={`Remove file ${i + 1}`} onclick={() => steps.splice(i, 1)}>Remove</button>
              </div>
            {/if}
          </fieldset>
        {/each}
        <div class="row">
          <button class="btn small" type="button" disabled={steps.length > 30} onclick={() => steps.push(blank())}>Add another file</button>
        </div>
      {/if}
      {#if mode !== 'portable'}
        <p class="muted small">
          Arguments replace the ones Coffer uses; <code>{'{dir}'}</code> is replaced by the game's install folder. For an .msi, Coffer still passes
          <code>/i "package"</code> first.
        </p>
        <p class="muted small">
          Add an exit code only when you know the game installs correctly despite it, for example when its installer
          crashes as it closes. Codes 0 and 3010 are always accepted, and so is a GOG installer that crashes after it
          has finished.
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

  .files {
    margin: 0;
    padding-left: 20px;
  }

  .step {
    margin: 0;
    padding: 12px 16px 16px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
  }

  .step legend {
    padding: 0 6px;
    font-weight: 600;
  }

  .grid {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
    gap: 12px;
  }

  @media (max-width: 560px) {
    .grid {
      grid-template-columns: 1fr;
    }
  }
</style>
