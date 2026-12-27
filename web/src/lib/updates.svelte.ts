// New versions of the desktop client: what the top bar and the settings show,
// and the question when one is found.

import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { errorMessage } from './api';
import { choose } from './questions.svelte';
import { session } from './session.svelte';

export interface UpdateStatus {
  /** This build updates itself; development builds don't. */
  supported: boolean;
  /** Installed for everyone on this PC, so updating needs an administrator. */
  system: boolean;
  /** Install updates without asking. */
  auto: boolean;
  checking: boolean;
  phase: 'unknown' | 'current' | 'available' | 'downloading' | 'ready' | 'installing' | 'installed';
  /** The new version, from `available` on. */
  version: string | null;
  done: number;
  total: number;
  /** Ask about this version now. */
  ask: boolean;
}

export const updates = $state({ status: null as UpdateStatus | null });

let following = false;
let asking = false;

/** Follows updates from now on. Safe to call repeatedly. */
export async function followUpdates() {
  if (following) return;
  following = true;
  await listen<UpdateStatus>('update-status', (e) => show(e.payload));
  show(await invoke<UpdateStatus>('update_status'));
}

function show(status: UpdateStatus) {
  updates.status = status;
  if (status.ask) offerUpdate();
}

/** Asks what to do about the new version. */
export async function offerUpdate() {
  if (asking) return;
  asking = true;
  try {
    const choice = await choose(
      `You have ${session.client?.version ?? 'an older version'}. Coffer closes, installs the update and starts again.\n\n` +
        (updates.status?.system
          ? 'It is installed for everyone on this PC, so Windows asks for an administrator to allow the update.\n\n'
          : '') +
        'With automatic updates, Coffer downloads new versions by itself and installs them when you close it.',
      ['Update now', 'Update automatically', 'Later'],
      `Coffer ${updates.status?.version} is available`,
      'info',
    );
    if (choice === 0) await installUpdate();
    else if (choice === 1) await setAutoUpdate(true);
    else await invoke('postpone_update');
  } catch (e) {
    await showProblem(e);
  } finally {
    asking = false;
  }
}

/** Downloads the update if needed and restarts Coffer to install it. */
export async function installUpdate() {
  try {
    await invoke('install_update');
  } catch (e) {
    await showProblem(e);
  }
}

export async function setAutoUpdate(on: boolean) {
  await invoke('set_auto_update', { on });
}

async function showProblem(e: unknown) {
  await choose(errorMessage(e), ['OK'], 'Updating Coffer');
}

export function downloadPercent(status: UpdateStatus): string {
  return status.total ? ` ${Math.floor((status.done / status.total) * 100)}%` : '…';
}
