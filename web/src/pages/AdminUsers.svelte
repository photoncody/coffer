<script lang="ts">
  import { onMount } from 'svelte';
  import { api, ask, errorMessage } from '../lib/api';
  import { timeAgo } from '../lib/format';
  import { session } from '../lib/session.svelte';
  import type { AdminUserItem, GameSummary } from '../lib/types';

  let users = $state<AdminUserItem[]>([]);
  let loading = $state(true);
  let error = $state('');

  // The user whose game list is being edited.
  let editing = $state<AdminUserItem | null>(null);
  let allGames = $state<GameSummary[]>([]);
  let selected = $state(new Set<number>());
  let filter = $state('');
  let saving = $state(false);

  async function load() {
    try {
      users = await api<AdminUserItem[]>('GET', '/admin/users');
    } catch (e) {
      error = errorMessage(e);
    } finally {
      loading = false;
    }
  }

  onMount(load);

  async function update(user: AdminUserItem, patch: Partial<Pick<AdminUserItem, 'disabled' | 'library_access'>>) {
    error = '';
    try {
      await api('PATCH', `/admin/users/${user.id}`, patch);
      await load();
    } catch (e) {
      error = errorMessage(e);
    }
  }

  async function remove(user: AdminUserItem) {
    const message = `Delete ${user.username}? Their devices are removed too. If they can still sign in with single sign-on, a new account is created at their next login.`;
    if (!(await ask(message, 'Delete'))) return;
    try {
      await api('DELETE', `/admin/users/${user.id}`);
      await load();
    } catch (e) {
      error = errorMessage(e);
    }
  }

  async function openGames(user: AdminUserItem) {
    error = '';
    try {
      const [games, ids] = await Promise.all([
        allGames.length ? Promise.resolve(allGames) : api<GameSummary[]>('GET', '/games'),
        api<number[]>('GET', `/admin/users/${user.id}/games`),
      ]);
      allGames = games;
      selected = new Set(ids);
      filter = '';
      editing = user;
    } catch (e) {
      error = errorMessage(e);
    }
  }

  function toggle(id: number) {
    const next = new Set(selected);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    selected = next;
  }

  const filtered = $derived(allGames.filter((g) => g.title.toLowerCase().includes(filter.toLowerCase())));

  async function saveGames() {
    if (!editing) return;
    saving = true;
    try {
      await api('PUT', `/admin/users/${editing.id}/games`, { game_ids: [...selected] });
      editing = null;
      await load();
    } catch (e) {
      error = errorMessage(e);
    } finally {
      saving = false;
    }
  }
</script>

<div class="stack">
  <div>
    <h1>Users</h1>
    <p class="muted">
      Accounts are created the first time someone signs in. Administrator rights come from your identity provider's admin group
      and are refreshed at every sign-in.
    </p>
  </div>

  {#if error}<div class="alert">{error}</div>{/if}

  {#if loading}
    <p class="muted">Loading…</p>
  {:else}
    <div class="card table-wrap">
      <table>
        <thead>
          <tr><th>User</th><th>Sign-in</th><th>Library access</th><th>Devices</th><th>Last sign-in</th><th></th></tr>
        </thead>
        <tbody>
          {#each users as u (u.id)}
            <tr class:disabled={u.disabled}>
              <td>
                <div>
                  {u.display_name || u.username}
                  {#if u.is_admin}<span class="badge accent">admin</span>{/if}
                  {#if u.disabled}<span class="badge danger">disabled</span>{/if}
                </div>
                <div class="muted small">{u.username}{u.email ? ` · ${u.email}` : ''}</div>
              </td>
              <td class="muted">{u.auth_source === 'oidc' ? 'Single sign-on' : 'Local'}</td>
              <td>
                {#if u.is_admin}
                  <span class="muted">All games (admin)</span>
                {:else}
                  <div class="row">
                    <select
                      value={u.library_access}
                      aria-label="Library access for {u.username}"
                      onchange={(e) => update(u, { library_access: e.currentTarget.value as 'all' | 'selected' })}
                    >
                      <option value="all">All games</option>
                      <option value="selected">Selected games</option>
                    </select>
                    {#if u.library_access === 'selected'}
                      <button class="btn small" type="button" onclick={() => openGames(u)}>{u.granted_games} chosen…</button>
                    {/if}
                  </div>
                {/if}
              </td>
              <td class="muted">{u.device_count}</td>
              <td class="muted">{timeAgo(u.last_login_at)}</td>
              <td class="right">
                {#if u.auth_source === 'oidc' && u.id !== session.me?.id}
                  <div class="row end">
                    <button class="btn small" type="button" onclick={() => update(u, { disabled: !u.disabled })}>
                      {u.disabled ? 'Enable' : 'Disable'}
                    </button>
                    <button class="btn small danger" type="button" onclick={() => remove(u)}>Delete</button>
                  </div>
                {/if}
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}

  {#if editing}
    <div class="card stack">
      <div class="row">
        <h2>Games for {editing.display_name || editing.username}</h2>
        <div class="spacer"></div>
        <span class="muted">{selected.size} of {allGames.length} chosen</span>
      </div>
      <div class="row">
        <input type="search" bind:value={filter} placeholder="Filter games" aria-label="Filter games" />
        <button class="btn small" type="button" onclick={() => (selected = new Set([...selected, ...filtered.map((g) => g.id)]))}>
          Select shown
        </button>
        <button
          class="btn small"
          type="button"
          onclick={() => {
            const shown = new Set(filtered.map((g) => g.id));
            selected = new Set([...selected].filter((id) => !shown.has(id)));
          }}>Clear shown</button
        >
      </div>
      <ul class="picker">
        {#each filtered as g (g.id)}
          <li>
            <label>
              <input type="checkbox" checked={selected.has(g.id)} onchange={() => toggle(g.id)} />
              {g.title}
            </label>
          </li>
        {/each}
      </ul>
      <div class="row">
        <button class="btn primary" type="button" disabled={saving} onclick={saveGames}>Save</button>
        <button class="btn" type="button" onclick={() => (editing = null)}>Cancel</button>
      </div>
    </div>
  {/if}
</div>

<style>
  tr.disabled td {
    opacity: 0.6;
  }

  .right {
    text-align: right;
  }

  .end {
    justify-content: flex-end;
  }

  .picker {
    list-style: none;
    margin: 0;
    padding: 0;
    max-height: 420px;
    overflow-y: auto;
    columns: 2 260px;
  }

  .picker li {
    break-inside: avoid;
    padding: 3px 0;
  }

  .picker label {
    display: flex;
    gap: 8px;
    align-items: center;
    cursor: pointer;
  }
</style>
