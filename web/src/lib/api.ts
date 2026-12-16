import { convertFileSrc, invoke } from '@tauri-apps/api/core';
import { choose } from './questions.svelte';
import { basePath } from './router.svelte';

/** True inside the Coffer desktop client. */
export const isTauri = '__TAURI_INTERNALS__' in window;

export class ApiError extends Error {
  constructor(
    public status: number,
    message: string,
  ) {
    super(message);
  }
}

function messageOf(data: unknown, status: number): string {
  if (data && typeof data === 'object' && 'message' in data) return String((data as { message: unknown }).message);
  if (typeof data === 'string' && data) return data;
  return `Request failed (${status})`;
}

/**
 * Calls the Coffer API. In the browser this uses the session cookie; in the
 * desktop client the request goes through the app, which adds the device
 * token (the page never sees the token).
 */
export async function api<T = unknown>(method: string, path: string, body?: unknown): Promise<T> {
  if (isTauri) {
    const response = await invoke<{ status: number; body: unknown }>('api_request', {
      method,
      path,
      body: body ?? null,
    });
    if (response.status >= 400) throw new ApiError(response.status, messageOf(response.body, response.status));
    return response.body as T;
  }
  const headers: Record<string, string> = { 'x-coffer-csrf': '1' };
  if (body !== undefined) headers['content-type'] = 'application/json';
  const response = await fetch(`${basePath}/api/v1${path}`, {
    method,
    headers,
    credentials: 'same-origin',
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  let data: unknown = null;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = text;
    }
  }
  if (!response.ok) throw new ApiError(response.status, messageOf(data, response.status));
  return data as T;
}

/**
 * Asks the user to confirm an action, in a dialog in the page. Use this
 * instead of `confirm()`: in the desktop client `window.confirm` does not
 * wait for the answer, and a controller can't work a native dialog.
 */
export async function ask(message: string, confirmLabel = 'OK'): Promise<boolean> {
  return (await choose(message, [confirmLabel, 'Cancel'])) === 0;
}

export function errorMessage(error: unknown): string {
  if (error instanceof Error) return error.message;
  return String(error);
}

export function coverUrl(game: { id: number; cover_version: number | null }): string | null {
  if (game.cover_version === null) return null;
  if (isTauri) return `${convertFileSrc(`cover/${game.id}`, 'cofferimg')}?v=${game.cover_version}`;
  return `${basePath}/api/v1/games/${game.id}/cover?v=${game.cover_version}`;
}

export function downloadUrl(gameId: number): string {
  return `${basePath}/api/v1/games/${gameId}/download`;
}
