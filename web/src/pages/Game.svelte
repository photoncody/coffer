<script lang="ts">
  import { onMount } from 'svelte';
  import Cover from '../components/Cover.svelte';
  import InstallOptionsPanel from '../components/InstallOptionsPanel.svelte';
  import InstallPanel from '../components/InstallPanel.svelte';
  import ModsPanel from '../components/ModsPanel.svelte';
  import SavesPanel from '../components/SavesPanel.svelte';
  import { api, downloadUrl, errorMessage, isTauri } from '../lib/api';
  import { formatBytes, formatDate, kindLabel } from '../lib/format';
  import { href } from '../lib/router.svelte';
  import { session } from '../lib/session.svelte';
  import type { Candidate, GameDetail } from '../lib/types';

  let { id }: { id: number } = $props();

  let game = $state<GameDetail | null>(null);
  let error = $state('');

  // Admin: fixing the metadata match.
  let fixing = $state(false);
  let query = $state('');
  let candidates = $state<Candidate[]>([]);
  let searching = $state(false);
  let metaError = $state('');
  let metaBusy = $state(false);

  async function load() {
    try {
      game = await api<GameDetail>('GET', `/games/${id}`);
      query = game.title;
    } catch (e) {
      error = errorMessage(e);
    }
  }

  onMount(load);

  async function search(event?: SubmitEvent) {
    event?.preventDefault();
    searching = true;
    metaError = '';
    try {
      candidates = await api<Candidate[]>('GET', `/admin/metadata/search?q=${encodeURIComponent(query)}`);
      if (candidates.length === 0) metaError = 'IGDB found nothing for that search.';
    } catch (e) {
      metaError = errorMessage(e);
    } finally {
      searching = false;
    }
  }

  async function choose(igdbId: number | null) {
    metaBusy = true;
    metaError = '';
    try {
      await api('POST', `/admin/games/${id}/metadata`, { igdb_id: igdbId });
      fixing = false;
      candidates = [];
      await load();
    } catch (e) {
      metaError = errorMessage(e);
    } finally {
      metaBusy = false;
    }
  }

  const statusText: Record<string, string> = {
    matched: 'Matched',
    pending: 'Waiting for lookup',
    not_found: 'No match found',
    error: 'Lookup failed',
  };
</script>

<p class="back"><a href={href('/')}>← Library</a></p>

{#if error}
  <div class="alert">{error}</div>
{:else if !game}
  <p class="muted">Loading…</p>
{:else}
  <div class="layout">
    <aside>
      <Cover {game} size="large" />
    </aside>
    <section class="stack">
      <div>
        <h1>{game.title}</h1>
        <p class="muted">
          {[game.release_year, game.developers.join(', '), game.genres.join(', ')].filter(Boolean).join(' · ')}
        </p>
        <div class="row badges">
          <span class="badge">{kindLabel(game.kind)}</span>
          {#if game.version}<span class="badge">v{game.version}</span>{/if}
          {#if game.early_access}<span class="badge accent">Early access</span>{/if}
          {#if !game.present}<span class="badge danger">File missing</span>{/if}
        </div>
      </div>

      {#if isTauri}
        <InstallPanel {game} />
      {:else}
        <div class="row actions">
          {#if game.present}
            <a class="btn primary large" href={downloadUrl(game.id)} download>Download</a>
          {/if}
          <span class="muted">{formatBytes(game.size_bytes)} · .{game.format}</span>
        </div>
      {/if}

      {#if game.description}
        <p class="description">{game.description}</p>
      {/if}

      <div class="card">
        <table class="facts">
          <tbody>
            <tr><th>File</th><td><code>{game.file_name}</code></td></tr>
            {#if game.sha256}<tr><th>SHA-256</th><td><code>{game.sha256}</code></td></tr>{/if}
            <tr><th>Type</th><td>{kindLabel(game.kind)}</td></tr>
            {#if game.publishers.length}<tr><th>Publisher</th><td>{game.publishers.join(', ')}</td></tr>{/if}
            {#if game.first_release_date}<tr><th>Released</th><td>{formatDate(game.first_release_date)}</td></tr>{/if}
            <tr><th>Added</th><td>{formatDate(game.added_at)}</td></tr>
            {#if game.igdb_url}
              <tr><th>IGDB</th><td><a href={game.igdb_url} target="_blank" rel="noreferrer">{game.igdb_url}</a></td></tr>
            {/if}
          </tbody>
        </table>
      </div>

      <SavesPanel {game} />

      <ModsPanel {game} onsaved={(saved) => (game = saved)} />

      {#if session.me?.is_admin}
        <InstallOptionsPanel {game} onsaved={(saved) => (game = saved)} />
      {/if}

      {#if session.me?.is_admin}
        <div class="card stack">
          <div class="row">
            <h3>Metadata</h3>
            {#if session.status?.metadata_enabled}
            <span class="badge" class:success={game.metadata_status === 'matched'} class:danger={game.metadata_status === 'error'}>
              {statusText[game.metadata_status] ?? game.metadata_status}
            </span>
            {/if}
            {#if game.metadata_locked}<span class="badge">Chosen by hand</span>{/if}
            <div class="spacer"></div>
            {#if session.status?.metadata_enabled}
              <button class="btn small" type="button" onclick={() => (fixing = !fixing)}>{fixing ? 'Close' : 'Fix match'}</button>
            {/if}
          </div>
          {#if !session.status?.metadata_enabled}
            <p class="muted small">
              Metadata is off. Add IGDB credentials to fetch covers and descriptions — see <a href={href('/docs/igdb')}>the IGDB guide</a>.
            </p>
          {/if}
          {#if fixing}
            <form class="row" onsubmit={search}>
              <input type="search" bind:value={query} aria-label="Search IGDB" class="grow" />
              <button class="btn" type="submit" disabled={searching}>{searching ? 'Searching…' : 'Search IGDB'}</button>
              <button class="btn" type="button" disabled={metaBusy} onclick={() => choose(null)} title="Forget the current match and let Coffer pick again">
                Match automatically
              </button>
            </form>
            {#if metaError}<div class="alert">{metaError}</div>{/if}
            <ul class="candidates">
              {#each candidates as c (c.igdb_id)}
                <li>
                  {#if c.cover_url}<img src={c.cover_url} alt="" width="45" height="60" />{:else}<div class="nocover"></div>{/if}
                  <div class="grow">
                    <strong>{c.name}</strong>
                    {#if c.year}<span class="muted">({c.year})</span>{/if}
                    {#if c.summary}<p class="muted small">{c.summary}</p>{/if}
                  </div>
                  <button class="btn small" type="button" disabled={metaBusy} onclick={() => choose(c.igdb_id)}>Use this</button>
                </li>
              {/each}
            </ul>
          {/if}
        </div>
      {/if}
    </section>
  </div>
{/if}

<style>
  .back {
    margin: 0 0 16px;
  }

  .layout {
    display: grid;
    grid-template-columns: 280px 1fr;
    gap: 32px;
    align-items: start;
  }

  @media (max-width: 760px) {
    .layout {
      grid-template-columns: 1fr;
    }

    aside {
      max-width: 240px;
    }
  }

  h1 {
    font-size: 2rem;
    margin-bottom: 4px;
  }

  .badges {
    gap: 6px;
  }

  .description {
    white-space: pre-line;
    max-width: 75ch;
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

  .grow {
    flex: 1;
  }

  .candidates {
    list-style: none;
    padding: 0;
    margin: 0;
  }

  .candidates li {
    display: flex;
    gap: 12px;
    align-items: center;
    padding: 10px 0;
    border-bottom: 1px solid var(--border);
  }

  .candidates p {
    margin: 4px 0 0;
  }

  .candidates img,
  .nocover {
    width: 45px;
    height: 60px;
    border-radius: 4px;
    object-fit: cover;
    background: var(--bg-hover);
    flex-shrink: 0;
  }
</style>
