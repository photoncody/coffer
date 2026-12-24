<script lang="ts">
  import { onMount } from 'svelte';
  import Cover from '../components/Cover.svelte';
  import { api, errorMessage, isTauri } from '../lib/api';
  import { isActive, local, refreshInstalled } from '../lib/client.svelte';
  import { formatBytes } from '../lib/format';
  import { href } from '../lib/router.svelte';
  import { session } from '../lib/session.svelte';
  import type { GameSummary } from '../lib/types';

  let games = $state<GameSummary[]>([]);
  let loading = $state(true);
  let error = $state('');
  let search = $state(sessionStorage.getItem('coffer.search') ?? '');
  let show = $state<'all' | 'installed'>('all');
  let sort = $state<'title' | 'added' | 'size' | 'year'>((localStorage.getItem('coffer.sort') as 'title') ?? 'title');

  $effect(() => {
    sessionStorage.setItem('coffer.search', search);
    localStorage.setItem('coffer.sort', sort);
  });

  const matches = $derived.by(() => {
    const terms = search.toLowerCase().split(/\s+/).filter(Boolean);
    const list = games.filter((g) => {
      const haystack = `${g.title} ${g.genres.join(' ')} ${g.release_year ?? ''}`.toLowerCase();
      return terms.every((t) => haystack.includes(t));
    });
    const by = {
      title: (a: GameSummary, b: GameSummary) => a.title.localeCompare(b.title, undefined, { sensitivity: 'base' }),
      added: (a: GameSummary, b: GameSummary) => b.added_at - a.added_at,
      size: (a: GameSummary, b: GameSummary) => b.size_bytes - a.size_bytes,
      year: (a: GameSummary, b: GameSummary) => (b.release_year ?? 0) - (a.release_year ?? 0),
    }[sort];
    return list.sort(by);
  });
  const installedMatches = $derived(matches.filter((g) => local.installed[g.id]));
  const shown = $derived(show === 'installed' ? installedMatches : matches);

  /** Switches the view by hand; remembered until Coffer is closed. */
  function choose(view: 'all' | 'installed') {
    show = view;
    sessionStorage.setItem('coffer.show', view);
  }

  const totalSize = $derived(games.reduce((sum, g) => sum + g.size_bytes, 0));

  onMount(async () => {
    try {
      // Both lists before showing anything, so the view doesn't change after it appears.
      const [list] = await Promise.all([
        api<GameSummary[]>('GET', '/games'),
        isTauri ? refreshInstalled().catch(() => {}) : undefined,
      ]);
      games = list;
      // Start on the installed games if there are any, unless "All games" was picked.
      // Decided once: an install finishing while the page is open doesn't switch it.
      if (sessionStorage.getItem('coffer.show') !== 'all' && games.some((g) => local.installed[g.id])) show = 'installed';
    } catch (e) {
      error = errorMessage(e);
    } finally {
      loading = false;
    }
  });
</script>

<div class="head row">
  <div>
    <h1>Library</h1>
    {#if !loading && !error}
      <p class="muted small">{games.length} games · {formatBytes(totalSize)}</p>
    {/if}
  </div>
  <div class="spacer"></div>
  <input type="search" placeholder="Search titles and genres" bind:value={search} aria-label="Search the library" />
  {#if isTauri && games.length}
    <div class="switch" role="group" aria-label="Show">
      <button type="button" aria-pressed={show === 'installed'} onclick={() => choose('installed')}>
        Installed <span class="count">{installedMatches.length}</span>
      </button>
      <button type="button" aria-pressed={show === 'all'} onclick={() => choose('all')}>
        All games <span class="count">{matches.length}</span>
      </button>
    </div>
  {/if}
  <select bind:value={sort} aria-label="Sort by">
    <option value="title">Title</option>
    <option value="added">Recently added</option>
    <option value="year">Release year</option>
    <option value="size">Size</option>
  </select>
</div>

{#if loading}
  <p class="muted">Loading the library…</p>
{:else if error}
  <div class="alert">{error}</div>
{:else if games.length === 0}
  <div class="empty card">
    <h2>No games yet</h2>
    {#if session.me?.is_admin}
      <p>
        Put <code>.zip</code>, <code>.rar</code> or <code>.7z</code> archives in the library folder, then run a scan from
        <a href={href('/admin/library')}>Library admin</a>.
      </p>
    {:else if session.me?.library_access === 'selected'}
      <p>An administrator hasn't shared any games with you yet.</p>
    {:else}
      <p>The library is empty.</p>
    {/if}
  </div>
{:else if shown.length === 0}
  <div class="empty">
    {#if show === 'installed'}
      <p>{search ? `No installed games match “${search}”.` : 'No games are installed on this computer yet.'}</p>
      {#if matches.length}
        <button class="btn" type="button" onclick={() => choose('all')}>
          {search ? `Show ${matches.length} in all games` : 'Show all games'}
        </button>
      {/if}
    {:else}
      <p>No games match “{search}”.</p>
    {/if}
  </div>
{:else}
  <ul class="grid">
    {#each shown as game, i (game.id)}
      <li>
        <a class="tile" href={href(`/games/${game.id}`)} data-controller-default={i === 0 ? '' : undefined}>
          <Cover {game} />
          <div class="title" title={game.title}>{game.title}</div>
          <div class="meta muted small">
            {game.release_year ?? ''}
            {#if game.early_access}<span class="badge accent">Early access</span>{/if}
            {#if isActive(local.jobs[game.id])}
              <span class="badge accent">Installing…</span>
            {:else if local.installed[game.id]}
              <span class="badge success">Installed</span>
            {/if}
          </div>
        </a>
      </li>
    {/each}
  </ul>
{/if}

<style>
  .head {
    margin-bottom: 20px;
  }

  .head h1 {
    margin-bottom: 0;
  }

  .head p {
    margin: 4px 0 0;
  }

  input[type='search'] {
    width: min(320px, 100%);
  }

  .switch {
    display: flex;
    gap: 2px;
    padding: 3px;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 8px;
  }

  .switch button {
    padding: 5px 12px;
    font: inherit;
    font-weight: 500;
    white-space: nowrap;
    color: var(--text-muted);
    background: none;
    border: 0;
    border-radius: 6px;
    cursor: pointer;
  }

  .switch button:hover {
    color: var(--text);
  }

  .switch button[aria-pressed='true'] {
    color: var(--accent-text);
    background: var(--accent);
  }

  .switch button:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }

  .count {
    margin-left: 4px;
    font-size: 0.85em;
    font-variant-numeric: tabular-nums;
    opacity: 0.75;
  }

  .grid {
    list-style: none;
    padding: 0;
    margin: 0;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(160px, 1fr));
    gap: 20px;
  }

  .tile {
    display: block;
    color: var(--text);
    border-radius: 10px;
    padding: 6px;
    margin: -6px;
    transition: background 0.15s;
  }

  .tile:hover {
    background: var(--bg-hover);
    text-decoration: none;
  }

  .title {
    margin-top: 8px;
    font-weight: 600;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .meta {
    display: flex;
    gap: 6px;
    align-items: center;
    min-height: 1.4em;
  }
</style>
