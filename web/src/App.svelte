<script lang="ts">
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import { api, ask, isTauri } from './lib/api';
  import { href, interceptLinks, navigate, router } from './lib/router.svelte';
  import { displayName, loadSession, session } from './lib/session.svelte';
  import AdminLibrary from './pages/AdminLibrary.svelte';
  import AdminUsers from './pages/AdminUsers.svelte';
  import ClientConnect from './pages/ClientConnect.svelte';
  import ClientProblem from './pages/ClientProblem.svelte';
  import ClientSettings from './pages/ClientSettings.svelte';
  import { initClient, isActive, local, phaseLabel, resetClient } from './lib/client.svelte';
  import Devices from './pages/Devices.svelte';
  import Docs from './pages/Docs.svelte';
  import Game from './pages/Game.svelte';
  import Library from './pages/Library.svelte';
  import Login from './pages/Login.svelte';
  import NotFound from './pages/NotFound.svelte';
  import Pair from './pages/Pair.svelte';
  import SteamLaunch from './pages/SteamLaunch.svelte';
  import QuestionDialog from './components/QuestionDialog.svelte';
  import { controller, pageChanged, startController } from './lib/controller.svelte';
  import { followClientQuestions } from './lib/questions.svelte';
  import { downloadPercent, followUpdates, installUpdate, offerUpdate, updates } from './lib/updates.svelte';

  // The status window of a game started from Steam shows only that.
  const steamLaunch = isTauri && getCurrentWindow().label === 'steam-launch';

  type Route =
    | { name: 'library' }
    | { name: 'game'; id: number }
    | { name: 'devices' }
    | { name: 'pair' }
    | { name: 'admin-users' }
    | { name: 'admin-library' }
    | { name: 'docs'; slug: string | null }
    | { name: 'login' }
    | { name: 'settings' }
    | { name: 'not-found' };

  function match(path: string): Route {
    if (path === '/') return { name: 'library' };
    let m = path.match(/^\/games\/(\d+)\/?$/);
    if (m) return { name: 'game', id: Number(m[1]) };
    if (path === '/devices') return { name: 'devices' };
    if (path === '/pair') return { name: 'pair' };
    if (path === '/admin' || path === '/admin/users') return { name: 'admin-users' };
    if (path === '/admin/library') return { name: 'admin-library' };
    if (path === '/docs' || path === '/docs/') return { name: 'docs', slug: null };
    m = path.match(/^\/docs\/([a-z0-9-]+)\/?$/);
    if (m) return { name: 'docs', slug: m[1]! };
    if (path === '/login') return { name: 'login' };
    if (path === '/settings' && isTauri) return { name: 'settings' };
    return { name: 'not-found' };
  }

  const route = $derived(match(router.path));
  const returnTo = $derived(router.path === '/login' ? '/' : router.path + (router.query.size ? `?${router.query}` : ''));

  onMount(() => {
    if (steamLaunch) return;
    loadSession();
    startController();
    if (isTauri) {
      followClientQuestions();
      followUpdates();
    }
  });

  $effect(() => {
    pageChanged(router.path + (router.query.size ? `?${router.query}` : ''));
  });

  // In the desktop client, follow installs once connected and clear on disconnect.
  $effect(() => {
    if (steamLaunch) return;
    if (isTauri && session.me) initClient();
    else if (isTauri) resetClient();
  });

  const installing = $derived(
    Object.values(local.jobs)
      .filter((j) => isActive(j))
      .sort((a, b) => Number(a.phase === 'queued') - Number(b.phase === 'queued')),
  );

  // Signed-in users have no business on the login page.
  $effect(() => {
    if (session.me && route.name === 'login') navigate(router.query.get('return_to') || '/', { replace: true });
  });

  async function signOut() {
    if (isTauri) {
      if (!(await ask('Disconnect this computer from the server? You can connect it again later.', 'Disconnect'))) return;
      try {
        await api('DELETE', '/devices/current');
      } catch {
        // Already removed on the server; just forget it here.
      }
      await invoke('disconnect');
    } else {
      await api('POST', '/auth/logout');
    }
    session.me = null;
    await loadSession();
    navigate('/');
  }
</script>

<svelte:document onclick={interceptLinks} />

{#if steamLaunch}
  <SteamLaunch />
{:else if !session.loaded}
  <div class="splash muted">Loading…</div>
{:else if isTauri && !session.client?.connected}
  <ClientConnect />
{:else if isTauri && !session.me}
  <!-- Paired, but the server is unreachable or the account is disabled. -->
  <ClientProblem />
{:else if !session.me && route.name !== 'docs'}
  <Login {returnTo} />
{:else}
  <header class="topbar">
    <div class="container topbar-inner">
      <a class="brand" href={href('/')}>
        <img src="./favicon.svg" alt="" width="26" height="26" />
        <span>Coffer</span>
      </a>
      {#if session.me}
        <nav>
          <a href={href('/')} class:active={route.name === 'library' || route.name === 'game'}>Library</a>
          <a href={href('/devices')} class:active={route.name === 'devices' || route.name === 'pair'}>Devices</a>
          {#if session.me.is_admin}
            <a href={href('/admin/users')} class:active={route.name === 'admin-users'}>Users</a>
            <a href={href('/admin/library')} class:active={route.name === 'admin-library'}>Library admin</a>
          {/if}
          <a href={href('/docs')} class:active={route.name === 'docs'}>Docs</a>
          {#if isTauri}
            <a href={href('/settings')} class:active={route.name === 'settings'}>Settings</a>
          {/if}
        </nav>
        {#if installing.length}
          {@const first = installing[0]!}
          <a class="installing small" href={href(`/games/${first.game_id}`)}>
            {first.title}: {first.total && first.phase === 'downloading' ? `${Math.floor((first.done / first.total) * 100)}%` : phaseLabel[first.phase]}
            {#if installing.length > 1}(+{installing.length - 1}){/if}
          </a>
        {/if}
        <div class="spacer"></div>
        {#if updates.status?.phase === 'available'}
          <button class="btn small update" type="button" onclick={offerUpdate}>Update available</button>
        {:else if updates.status?.phase === 'ready'}
          <button class="btn small update" type="button" onclick={installUpdate}>Restart to update</button>
        {:else if updates.status?.phase === 'downloading'}
          <span class="muted small update">Updating{downloadPercent(updates.status)}</span>
        {/if}
        <div class="user">
          <span class="muted small" title={session.me.email ?? ''}>
            {displayName(session.me)}
            {#if session.me.is_admin}<span class="badge accent">admin</span>{/if}
          </span>
          <button class="btn small" type="button" onclick={signOut}>{isTauri ? 'Disconnect' : 'Sign out'}</button>
        </div>
      {:else}
        <div class="spacer"></div>
        <a class="btn small" href={href(`/login?return_to=${encodeURIComponent(returnTo)}`)}>Sign in</a>
      {/if}
    </div>
  </header>
  <main class="container">
    {#if route.name === 'library'}
      <Library />
    {:else if route.name === 'game'}
      {#key route.id}<Game id={route.id} />{/key}
    {:else if route.name === 'devices'}
      <Devices />
    {:else if route.name === 'pair'}
      <Pair />
    {:else if route.name === 'admin-users'}
      <AdminUsers />
    {:else if route.name === 'admin-library'}
      <AdminLibrary />
    {:else if route.name === 'docs'}
      <Docs slug={route.slug} />
    {:else if route.name === 'settings'}
      <ClientSettings />
    {:else if route.name === 'not-found'}
      <NotFound />
    {/if}
  </main>
{/if}

{#if !steamLaunch}
  <QuestionDialog />
  {#if controller.active}
    <div class="controller-hints small" aria-hidden="true">
      {#if controller.picking}
        <span><kbd>↑↓</kbd> Choose</span>
        <span><kbd>A</kbd> Done</span>
      {:else}
        <span><kbd>A</kbd> Select</span>
        <span><kbd>B</kbd> Back</span>
        <span><kbd>LB</kbd><kbd>RB</kbd> Sections</span>
        <span><kbd>R</kbd> Scroll</span>
      {/if}
    </div>
  {/if}
{/if}

<style>
  .controller-hints {
    position: fixed;
    right: 16px;
    bottom: 16px;
    z-index: 20;
    display: flex;
    gap: 16px;
    padding: 6px 14px;
    color: var(--text-muted);
    background: rgb(23 26 33 / 92%);
    border: 1px solid var(--border);
    border-radius: 999px;
    pointer-events: none;
  }

  .controller-hints span {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .controller-hints kbd {
    min-width: 1.6em;
    padding: 0 5px;
    font: inherit;
    font-weight: 700;
    text-align: center;
    color: var(--text);
    background: var(--bg-hover);
    border: 1px solid var(--border);
    border-radius: 999px;
  }

  .splash {
    display: grid;
    place-items: center;
    min-height: 100vh;
  }

  .topbar {
    position: sticky;
    top: 0;
    z-index: 10;
    background: rgb(15 17 21 / 92%);
    backdrop-filter: blur(8px);
    border-bottom: 1px solid var(--border);
  }

  .topbar-inner {
    display: flex;
    align-items: center;
    gap: 24px;
    padding-top: 12px;
    padding-bottom: 12px;
  }

  .brand {
    display: flex;
    align-items: center;
    gap: 10px;
    color: var(--text);
    font-weight: 700;
    font-size: 1.15rem;
  }

  .brand:hover {
    text-decoration: none;
  }

  nav {
    display: flex;
    gap: 4px;
    flex-wrap: wrap;
  }

  nav a {
    color: var(--text-muted);
    padding: 6px 12px;
    border-radius: 8px;
    font-weight: 500;
  }

  nav a:hover {
    color: var(--text);
    background: var(--bg-hover);
    text-decoration: none;
  }

  nav a.active {
    color: var(--text);
    background: var(--bg-hover);
  }

  .installing {
    color: var(--accent-strong);
    border: 1px solid rgb(224 164 58 / 40%);
    border-radius: 999px;
    padding: 2px 10px;
    white-space: nowrap;
    max-width: 280px;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .update {
    white-space: nowrap;
  }

  button.update {
    color: var(--accent-strong);
  }

  .user {
    display: flex;
    align-items: center;
    gap: 12px;
  }

  .user .badge {
    margin-left: 6px;
  }
</style>
