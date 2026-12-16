import type { GameKind } from './types';

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ['KB', 'MB', 'GB', 'TB', 'PB'];
  let value = bytes;
  let unit = -1;
  do {
    value /= 1024;
    unit++;
  } while (value >= 1024 && unit < units.length - 1);
  return `${value.toFixed(value >= 100 ? 0 : 1)} ${units[unit]}`;
}

export function formatDate(unix: number | null | undefined): string {
  if (!unix) return '—';
  return new Date(unix * 1000).toLocaleDateString(undefined, { year: 'numeric', month: 'short', day: 'numeric' });
}

export function formatDateTime(unix: number | null | undefined): string {
  if (!unix) return '—';
  return new Date(unix * 1000).toLocaleString(undefined, {
    year: 'numeric',
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  });
}

export function timeAgo(unix: number | null | undefined): string {
  if (!unix) return 'never';
  const seconds = Math.max(0, Date.now() / 1000 - unix);
  if (seconds < 60) return 'just now';
  const steps: [number, string][] = [
    [60, 'minute'],
    [3600, 'hour'],
    [86400, 'day'],
    [2592000, 'month'],
    [31536000, 'year'],
  ];
  let label = 'minute';
  let size = 60;
  for (const [s, name] of steps) {
    if (seconds >= s) {
      size = s;
      label = name;
    }
  }
  const n = Math.floor(seconds / size);
  return `${n} ${label}${n === 1 ? '' : 's'} ago`;
}

export function kindLabel(kind: GameKind): string {
  switch (kind) {
    case 'windows_setup':
      return 'Windows installer';
    case 'windows_portable':
      return 'Windows portable';
    case 'linux_setup':
      return 'Linux installer';
    case 'linux_portable':
      return 'Linux portable';
    default:
      return 'Detected on install';
  }
}

export function initials(title: string): string {
  return title
    .split(/\s+/)
    .filter((w) => /^[\p{L}\p{N}]/u.test(w))
    .slice(0, 2)
    .map((w) => w[0]!.toUpperCase())
    .join('');
}
