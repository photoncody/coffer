import { api, ApiError, isTauri } from './api';
import { invoke } from '@tauri-apps/api/core';
import type { Me, ServerStatus } from './types';

export interface ClientInfo {
  server_url: string | null;
  connected: boolean;
  device_name: string;
  version: string;
}

export const session = $state({
  loaded: false,
  status: null as ServerStatus | null,
  me: null as Me | null,
  client: null as ClientInfo | null,
  error: '',
});

export async function loadSession() {
  session.error = '';
  try {
    if (isTauri) {
      session.client = await invoke<ClientInfo>('client_info');
      if (!session.client.connected) {
        session.status = null;
        session.me = null;
        return;
      }
    }
    session.status = await api<ServerStatus>('GET', '/status');
    try {
      session.me = await api<Me>('GET', '/me');
    } catch (e) {
      if (e instanceof ApiError && (e.status === 401 || e.status === 403)) {
        session.me = null;
        if (e.status === 403) session.error = e.message;
        if (isTauri && e.status === 401) {
          // The device was removed on the server: forget the token.
          await invoke('disconnect');
          session.client = await invoke<ClientInfo>('client_info');
          session.error = 'This device was disconnected from the server. Connect it again.';
        }
      } else {
        throw e;
      }
    }
  } catch (e) {
    session.error = e instanceof Error ? e.message : String(e);
  } finally {
    session.loaded = true;
  }
}

export function displayName(me: Me): string {
  return me.display_name || me.username;
}
