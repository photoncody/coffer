<script lang="ts">
  import { onMount } from 'svelte';
  import { api, errorMessage } from '../lib/api';
  import { href, navigate } from '../lib/router.svelte';
  import type { DocEntry, DocPage } from '../lib/types';

  let { slug }: { slug: string | null } = $props();

  let entries = $state<DocEntry[]>([]);
  let page = $state<DocPage | null>(null);
  let error = $state('');

  onMount(async () => {
    try {
      entries = await api<DocEntry[]>('GET', '/docs');
    } catch (e) {
      error = errorMessage(e);
    }
  });

  $effect(() => {
    const wanted = slug ?? entries[0]?.slug;
    if (!wanted) return;
    if (!slug) {
      navigate(`/docs/${wanted}`, { replace: true });
      return;
    }
    api<DocPage>('GET', `/docs/${wanted}`)
      .then((p) => {
        page = p;
        error = '';
        const anchor = location.hash.slice(1);
        if (anchor) requestAnimationFrame(() => document.getElementById(anchor)?.scrollIntoView());
      })
      .catch((e) => (error = errorMessage(e)));
  });
</script>

<div class="layout">
  <nav aria-label="Documentation">
    <h3>Documentation</h3>
    <ul>
      {#each entries as e (e.slug)}
        <li><a href={href(`/docs/${e.slug}`)} class:active={e.slug === slug}>{e.title}</a></li>
      {/each}
    </ul>
  </nav>
  <article class="prose">
    {#if error}
      <div class="alert">{error}</div>
    {:else if page}
      <!-- Docs are bundled with the server and rendered with raw HTML escaped. -->
      {@html page.html}
    {/if}
  </article>
</div>

<style>
  .layout {
    display: grid;
    grid-template-columns: 220px 1fr;
    gap: 40px;
    align-items: start;
  }

  @media (max-width: 760px) {
    .layout {
      grid-template-columns: 1fr;
    }
  }

  nav {
    position: sticky;
    top: 80px;
  }

  nav ul {
    list-style: none;
    padding: 0;
    margin: 0;
  }

  nav a {
    display: block;
    padding: 6px 10px;
    border-radius: 6px;
    color: var(--text-muted);
  }

  nav a:hover {
    background: var(--bg-hover);
    color: var(--text);
    text-decoration: none;
  }

  nav a.active {
    background: var(--bg-hover);
    color: var(--text);
  }
</style>
