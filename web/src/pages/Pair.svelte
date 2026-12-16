<script lang="ts">
  import { onMount } from 'svelte';
  import { api, errorMessage } from '../lib/api';
  import { href, router } from '../lib/router.svelte';
  import type { PendingPair } from '../lib/types';

  let code = $state(router.query.get('code') ?? '');
  let pending = $state<PendingPair | null>(null);
  let error = $state('');
  let done = $state<'approved' | 'denied' | null>(null);
  let busy = $state(false);

  async function lookup(event?: SubmitEvent) {
    event?.preventDefault();
    error = '';
    pending = null;
    if (!code.trim()) return;
    busy = true;
    try {
      pending = await api<PendingPair>('GET', `/devices/pair/code/${encodeURIComponent(code.trim())}`);
    } catch {
      error = 'That code is not valid. It may have expired — start connecting again in the client.';
    } finally {
      busy = false;
    }
  }

  async function decide(approve: boolean) {
    if (!pending) return;
    busy = true;
    try {
      await api('POST', `/devices/pair/code/${encodeURIComponent(pending.user_code)}`, { approve });
      done = approve ? 'approved' : 'denied';
    } catch (e) {
      error = errorMessage(e);
    } finally {
      busy = false;
    }
  }

  // Look the code up straight away when it came in the link.
  onMount(() => {
    if (code) lookup();
  });
</script>

<div class="wrap">
  <div class="card stack">
    <h1>Connect a device</h1>
    {#if done === 'approved'}
      <div class="alert info">
        <strong>{pending?.device_name}</strong> is connected. You can close this tab and go back to the client.
      </div>
      <p><a href={href('/devices')}>See your devices</a></p>
    {:else if done === 'denied'}
      <p>The request was refused. The device was not connected.</p>
    {:else if pending}
      <p>
        <strong>{pending.device_name}</strong>
        {#if pending.platform}<span class="muted">({pending.platform})</span>{/if}
        wants to use your Coffer account.
      </p>
      <p class="muted small">Only approve if the same code <code>{pending.user_code}</code> is shown in the client on that computer.</p>
      <div class="row">
        <button class="btn primary" type="button" disabled={busy} onclick={() => decide(true)}>Approve</button>
        <button class="btn" type="button" disabled={busy} onclick={() => decide(false)}>Deny</button>
      </div>
    {:else}
      <form class="stack" onsubmit={lookup}>
        <label class="field">
          Code shown in the client
          <input type="text" bind:value={code} placeholder="ABCD-EFGH" autocomplete="off" spellcheck="false" />
        </label>
        <button class="btn primary" type="submit" disabled={busy}>Continue</button>
      </form>
    {/if}
    {#if error}<div class="alert">{error}</div>{/if}
  </div>
</div>

<style>
  .wrap {
    max-width: 480px;
    margin: 40px auto;
  }

  input {
    font-size: 1.3rem;
    letter-spacing: 0.15em;
    text-transform: uppercase;
  }
</style>
