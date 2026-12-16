<script lang="ts">
  import { onMount } from 'svelte';
  import { api, ask, errorMessage } from '../lib/api';
  import { formatDate, timeAgo } from '../lib/format';
  import { href } from '../lib/router.svelte';
  import type { Device } from '../lib/types';

  let devices = $state<Device[]>([]);
  let loading = $state(true);
  let error = $state('');

  async function load() {
    try {
      devices = await api<Device[]>('GET', '/devices');
    } catch (e) {
      error = errorMessage(e);
    } finally {
      loading = false;
    }
  }

  onMount(load);

  async function remove(device: Device) {
    if (!(await ask(`Remove “${device.name}”? It will lose access until it is connected again.`, 'Remove'))) return;
    try {
      await api('DELETE', `/devices/${device.id}`);
      await load();
    } catch (e) {
      error = errorMessage(e);
    }
  }
</script>

<div class="stack">
  <div>
    <h1>Devices</h1>
    <p class="muted">Computers running the Coffer client that are connected to your account.</p>
  </div>

  <div class="card info">
    <h3>Connect a computer</h3>
    <p>
      Install the Coffer client, enter this server's address and choose <em>Connect</em>. The client shows a code; your browser
      opens a page where you confirm it. If a code was shown to you already, <a href={href('/pair')}>enter it here</a>.
    </p>
  </div>

  {#if error}<div class="alert">{error}</div>{/if}

  {#if loading}
    <p class="muted">Loading…</p>
  {:else if devices.length === 0}
    <p class="empty">No devices are connected yet.</p>
  {:else}
    <div class="card table-wrap">
      <table>
        <thead>
          <tr><th>Name</th><th>Platform</th><th>Connected</th><th>Last seen</th><th></th></tr>
        </thead>
        <tbody>
          {#each devices as d (d.id)}
            <tr>
              <td>
                {d.name}
                {#if d.current}<span class="badge accent">this device</span>{/if}
              </td>
              <td class="muted">{d.platform ?? '—'}</td>
              <td class="muted">{formatDate(d.created_at)}</td>
              <td class="muted" title={d.last_ip ?? ''}>{timeAgo(d.last_seen_at)}</td>
              <td class="right"><button class="btn small danger" type="button" onclick={() => remove(d)}>Remove</button></td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
</div>

<style>
  .info p {
    margin-bottom: 0;
  }

  .right {
    text-align: right;
  }
</style>
