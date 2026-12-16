// State of the desktop client: installs in progress and installed games.
// Only used inside the Coffer client (isTauri).

import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { isTauri } from './api';

export type Phase = 'queued' | 'downloading' | 'extracting' | 'installing' | 'finishing' | 'done' | 'failed' | 'cancelled';

export interface JobStatus {
  game_id: number;
  title: string;
  phase: Phase;
  done: number;
  total: number;
  message: string | null;
}

export interface LaunchTarget {
  exe: string;
  args: string;
  working_dir: string;
}

export interface SyncState {
  enabled: boolean;
  last_snapshot_id: number | null;
  last_fingerprint: string | null;
  last_synced_at: number | null;
  force_next_upload: boolean;
}

/** A `save-sync` event from the client. */
export interface SyncEvent {
  game_id: number;
  phase: 'checking' | 'downloading' | 'uploading' | 'done' | 'error';
  message: string | null;
}

export interface InstalledMod {
  mod_id: number;
  revision: number;
  name: string;
  version: string | null;
  installed_at: number;
  file_count: number;
}

/** A `mod-progress` event from the client. */
export interface ModProgress {
  game_id: number;
  mod_id: number;
  phase: 'downloading' | 'installing' | 'removing' | 'done' | 'error';
  done: number;
  total: number;
  message: string | null;
}

export interface InstalledGame {
  game_id: number;
  title: string;
  version: string | null;
  install_dir: string;
  launch: LaunchTarget | null;
  size_bytes: number;
  installed_at: number;
  last_played_at: number | null;
  play_seconds: number;
  running: boolean;
  save_sync: SyncState;
  mods: InstalledMod[];
}

export interface ClientSettings {
  install_dir: string;
  is_default: boolean;
  free_bytes: number | null;
}

export const local = $state({
  jobs: {} as Record<number, JobStatus>,
  installed: {} as Record<number, InstalledGame>,
  sync: {} as Record<number, SyncEvent>,
  /** Keyed by `${game_id}:${mod_id}`. */
  mods: {} as Record<string, ModProgress>,
});

let listening = false;

export function isActive(job: JobStatus | undefined): job is JobStatus {
  return !!job && !['done', 'failed', 'cancelled'].includes(job.phase);
}

export function resetClient() {
  local.installed = {};
  local.jobs = {};
}

export async function refreshInstalled() {
  const list = await invoke<InstalledGame[]>('installed_games');
  local.installed = Object.fromEntries(list.map((g) => [g.game_id, g]));
}

/** Loads the current state and follows changes. Safe to call repeatedly. */
export async function initClient() {
  if (!isTauri) return;
  if (!listening) {
    listening = true;
    await listen<JobStatus>('install-progress', (e) => {
      local.jobs[e.payload.game_id] = e.payload;
    });
    await listen('installed-changed', () => refreshInstalled());
    await listen<number>('game-started', (e) => {
      const game = local.installed[e.payload];
      if (game) game.running = true;
    });
    await listen('game-exited', () => refreshInstalled());
    await listen<ModProgress>('mod-progress', (e) => {
      local.mods[`${e.payload.game_id}:${e.payload.mod_id}`] = e.payload;
    });
    await listen<SyncEvent>('save-sync', (e) => {
      local.sync[e.payload.game_id] = e.payload;
    });
  }
  await refreshInstalled();
  const jobs = await invoke<JobStatus[]>('install_jobs');
  local.jobs = Object.fromEntries(jobs.map((j) => [j.game_id, j]));
}

export const phaseLabel: Record<Phase, string> = {
  queued: 'Waiting',
  downloading: 'Downloading',
  extracting: 'Unpacking',
  installing: 'Installing',
  finishing: 'Finishing',
  done: 'Installed',
  failed: 'Failed',
  cancelled: 'Cancelled',
};
