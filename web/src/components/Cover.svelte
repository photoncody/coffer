<script lang="ts">
  import { coverUrl } from '../lib/api';
  import { initials } from '../lib/format';

  let { game, size = 'card' }: { game: { id: number; title: string; cover_version: number | null }; size?: 'card' | 'large' } =
    $props();

  // Remember which URL failed, so a new cover (new id or version) is tried.
  let failedUrl = $state<string | null>(null);
  const src = $derived(coverUrl(game));
  const url = $derived(src && src !== failedUrl ? src : null);
</script>

<div class="cover {size}">
  {#if url}
    <img src={url} alt="Cover of {game.title}" loading="lazy" onerror={() => (failedUrl = src)} />
  {:else}
    <div class="placeholder" aria-hidden="true">{initials(game.title)}</div>
  {/if}
</div>

<style>
  .cover {
    aspect-ratio: 3 / 4;
    width: 100%;
    border-radius: 8px;
    overflow: hidden;
    background: linear-gradient(145deg, #262b36, #171a21);
  }

  .cover.large {
    border-radius: var(--radius);
    box-shadow: var(--shadow);
  }

  img {
    width: 100%;
    height: 100%;
    object-fit: cover;
    display: block;
  }

  .placeholder {
    width: 100%;
    height: 100%;
    display: grid;
    place-items: center;
    font-size: 2.2rem;
    font-weight: 700;
    color: var(--accent);
    opacity: 0.7;
  }

  .large .placeholder {
    font-size: 4rem;
  }
</style>
