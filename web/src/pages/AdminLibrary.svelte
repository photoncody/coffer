<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { api, errorMessage } from '../lib/api';
  import { formatBytes, formatDateTime, timeAgo } from '../lib/format';
  import { href } from '../lib/router.svelte';
  import type { LibraryInfo, ManifestStatus } from '../lib/types';

  let info = $state<LibraryInfo | null>(null);
  let manifest = $state<ManifestStatus | null>(null);
  let error = $state('');
  let timer: ReturnType<typeof setTimeout> | undefined;
  let destroyed = false;

  function schedule(ms: number) {
    clearTimeout(timer);
    if (!destroyed) timer = setTimeout(load, ms);
  }

  async function load() {
    clearTimeout(timer);
    if (destroyed) return;
    try {
      [info, manifest] = await Promise.all([
        api<LibraryInfo>('GET', '/admin/library'),
        api<ManifestStatus>('GET', '/admin/saves/manifest'),
      ]);
      error = '';
    } catch (e) {
      error = errorMessage(e);
    }
    // Refresh while a scan runs, checksums are calculating, or metadata is still being fetched.
    const pending = (info?.metadata.counts.pending ?? 0) > 0 && info?.metadata.enabled;
    const hashing = (info?.checksums?.pending ?? 0) > 0;
    if (info?.scan.running || pending || hashing) schedule(2500);
  }

  onMount(load);
  onDestroy(() => {
    destroyed = true;
    clearTimeout(timer);
  });

  async function scan() {
    try {
      await api('POST', '/admin/library/scan');
      schedule(400);
    } catch (e) {
      error = errorMessage(e);
    }
  }

  async function retry() {
    try {
      await api('POST', '/admin/metadata/retry');
      schedule(400);
    } catch (e) {
      error = errorMessage(e);
    }
  }

  async function refreshManifest() {
    try {
      await api('POST', '/admin/saves/manifest/refresh');
      setTimeout(load, 3000);
    } catch (e) {
      error = errorMessage(e);
    }
  }

  const labels: Record<string, string> = {
    matched: 'Matched',
    pending: 'Waiting',
    not_found: 'Not found',
    error: 'Failed',
  };
</script>

<div class="stack">
  <div class="row">
    <div>
      <h1>Library admin</h1>
      {#if info}<p class="muted small">Folder: <code>{info.root}</code></p>{/if}
    </div>
    <div class="spacer"></div>
    <button class="btn primary" type="button" onclick={scan} disabled={info?.scan.running}>
      {info?.scan.running ? 'Scanning…' : 'Scan now'}
    </button>
  </div>

  {#if error}<div class="alert">{error}</div>{/if}

  {#if info}
    <div class="cards">
      <div class="card">
        <div class="muted small">Games</div>
        <div class="big">{info.games.present}</div>
        <div class="muted small">
          {formatBytes(info.games.total_size_bytes)}
          {#if info.checksums && info.checksums.pending > 0}
            · hashing {info.checksums.pending} {info.checksums.pending === 1 ? 'archive' : 'archives'}…
          {/if}
        </div>
      </div>
      <div class="card">
        <div class="muted small">Missing files</div>
        <div class="big">{info.games.missing}</div>
        <div class="muted small">kept so their data survives</div>
      </div>
      <div class="card">
        <div class="muted small">Last scan</div>
        <div class="big">{timeAgo(info.scan.last_finished_at)}</div>
        <div class="muted small">
          {#if info.scan.last_finished_at}
            {info.scan.last_found} found · {info.scan.last_added} new · {info.scan.last_missing} gone
          {/if}
          {#if info.scan_interval_minutes}· every {info.scan_interval_minutes} min{/if}
        </div>
      </div>
    </div>

    {#if info.scan.last_error}
      <div class="alert"><strong>The last scan failed:</strong> {info.scan.last_error}</div>
    {/if}

    <div class="card stack">
      <div class="row">
        <h2>Metadata</h2>
        <div class="spacer"></div>
        {#if info.metadata.enabled}
          <button class="btn small" type="button" onclick={retry}>Retry unmatched</button>
        {/if}
      </div>
      {#if !info.metadata.enabled}
        <p class="muted">
          Covers and descriptions come from IGDB, which needs free Twitch developer credentials. See
          <a href={href('/docs/igdb')}>how to get them</a>.
        </p>
      {:else}
        <div class="row">
          {#each Object.entries(info.metadata.counts) as [status, count] (status)}
            <span class="badge">{labels[status] ?? status}: {count}</span>
          {/each}
        </div>
        {#if info.metadata.unmatched.length}
          <p class="muted small">These games have no metadata. Open one and use <em>Fix match</em> to pick it by hand.</p>
          <ul class="list">
            {#each info.metadata.unmatched as g (g.id)}
              <li><a href={href(`/games/${g.id}`)}>{g.title}</a> <span class="muted small">({labels[g.status] ?? g.status})</span></li>
            {/each}
          </ul>
        {/if}
      {/if}
    </div>

    {#if manifest}
      <div class="card stack">
        <div class="row">
          <h2>Save locations</h2>
          <div class="spacer"></div>
          {#if manifest.url}<button class="btn small" type="button" onclick={refreshManifest}>Check for updates</button>{/if}
        </div>
        {#if !manifest.url}
          <p class="muted">
            The Ludusavi manifest download is off (<code>COFFER_LUDUSAVI_MANIFEST_URL=off</code>); only save folders added by hand are
            synced.
          </p>
        {:else if manifest.entries}
          <p class="muted">
            Save locations of {manifest.entries.toLocaleString()} games from the
            <a href="https://github.com/mtkennerly/ludusavi-manifest" target="_blank" rel="noreferrer">Ludusavi manifest</a>
            (built from PCGamingWiki), updated {timeAgo(manifest.updated_at)}. Checked for changes daily.
          </p>
        {:else}
          <p class="muted">The Ludusavi manifest has not been downloaded yet.</p>
        {/if}
        {#if manifest.last_error}<div class="alert small">The last update failed: {manifest.last_error}</div>{/if}
      </div>
    {/if}

    {#if info.missing_games.length}
      <div class="card stack">
        <h2>Missing files</h2>
        <p class="muted small">
          These archives were in the library before but were not found in the last scan. They come back on their own when the
          file reappears at the same path.
        </p>
        <ul class="list">
          {#each info.missing_games as g (g.id)}
            <li><code>{g.path}</code></li>
          {/each}
        </ul>
      </div>
    {/if}

    {#if info.scan.last_started_at}
      <p class="muted small">Last scan started {formatDateTime(info.scan.last_started_at)}.</p>
    {/if}
  {:else if !error}
    <p class="muted">Loading…</p>
  {/if}
</div>

<style>
  .cards {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
    gap: 16px;
  }

  .big {
    font-size: 1.8rem;
    font-weight: 700;
    margin: 4px 0;
  }

  .list {
    margin: 0;
    padding-left: 20px;
    max-height: 320px;
    overflow-y: auto;
  }
</style>
