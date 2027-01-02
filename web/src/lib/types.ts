export type GameKind = 'unknown' | 'windows_setup' | 'windows_portable' | 'linux_setup' | 'linux_portable';

export interface ServerStatus {
  name: string;
  version: string;
  api_version: number;
  oidc_enabled: boolean;
  oidc_button_label: string;
  local_login_enabled: boolean;
  metadata_enabled: boolean;
  /** Mods can be looked up on Nexus Mods. */
  nexus_enabled?: boolean;
}

export interface Me {
  id: number;
  username: string;
  display_name: string | null;
  email: string | null;
  auth_source: 'oidc' | 'local';
  is_admin: boolean;
  library_access: 'all' | 'selected';
}

export interface GameSummary {
  id: number;
  title: string;
  kind: GameKind;
  format: 'zip' | 'rar' | '7z';
  version: string | null;
  release_year: number | null;
  early_access: boolean;
  size_bytes: number;
  genres: string[];
  cover_version: number | null;
  added_at: number;
  present: boolean;
}

export interface GameDetail extends GameSummary {
  file_name: string;
  no_cache: boolean;
  description: string | null;
  developers: string[];
  publishers: string[];
  first_release_date: number | null;
  igdb_id: number | null;
  igdb_url: string | null;
  metadata_status: 'pending' | 'matched' | 'not_found' | 'error';
  metadata_locked: boolean;
  installer: InstallerOverride;
  /** The program an admin chose to start the game. */
  launch_override: LaunchSpec | null;
  /** The program the signed-in user chose. */
  my_launch: LaunchSpec | null;
  /** SHA-256 of the archive on the server, if already calculated. */
  sha256?: string | null;
  mod_settings: ModSettings;
}

/** Where a game's mods go. */
export interface ModSettings {
  /** Inside the game's folder; empty for the game's folder itself. */
  folder: string;
  /** Every mod has a folder of its own in there. */
  own_folder: boolean;
  /** The game's name in Nexus Mods addresses. */
  nexus_domain: string | null;
}

/** A program inside the game's folder, with forward slashes. */
export interface LaunchSpec {
  exe: string;
  args: string;
  working_dir: string;
}

export type InstallerMode = 'auto' | 'portable' | 'file';
export type InstallerType = 'auto' | 'inno' | 'nsis' | 'msi' | 'interactive';

export interface InstallerOverride {
  mode: InstallerMode;
  /** With `file`: the installer's path inside the archive. */
  path: string | null;
  type: InstallerType;
  /** Replaces Coffer's arguments; `{dir}` is the install folder. */
  args: string | null;
  /** Exit codes that count as success besides the usual ones. Older servers don't send them. */
  ok_codes?: number[];
  /** With `file`: the installers to run after it, in order. */
  then: InstallerStep[];
}

/** An installer to run after the first: a patch, an add-on, a mod. */
export interface InstallerStep {
  path: string;
  type: InstallerType;
  args: string | null;
  ok_codes?: number[];
}

export interface Device {
  id: number;
  name: string;
  platform: string | null;
  created_at: number;
  last_seen_at: number | null;
  last_ip: string | null;
  current: boolean;
}

export interface PendingPair {
  user_code: string;
  device_name: string;
  platform: string | null;
}

export interface AdminUserItem {
  id: number;
  username: string;
  display_name: string | null;
  email: string | null;
  auth_source: 'oidc' | 'local';
  is_admin: boolean;
  disabled: boolean;
  library_access: 'all' | 'selected';
  created_at: number;
  last_login_at: number | null;
  device_count: number;
  granted_games: number;
}

export interface ScanStatus {
  running: boolean;
  last_started_at: number | null;
  last_finished_at: number | null;
  last_error: string | null;
  last_found: number;
  last_added: number;
  last_missing: number;
}

export interface LibraryInfo {
  root: string;
  scan: ScanStatus;
  scan_interval_minutes: number | null;
  games: { present: number; missing: number; total_size_bytes: number };
  checksums?: { hashed: number; pending: number };
  metadata: {
    enabled: boolean;
    counts: Record<string, number>;
    unmatched: { id: number; title: string; status: string }[];
  };
  missing_games: { id: number; path: string }[];
}

export interface Candidate {
  igdb_id: number;
  name: string;
  year: number | null;
  cover_url: string | null;
  summary: string | null;
}

export interface DocEntry {
  slug: string;
  title: string;
}

export interface DocPage extends DocEntry {
  html: string;
}

export interface FileRule {
  tags: string[];
  when: { os?: string | null; store?: string | null }[];
}

export interface SaveConfig {
  enabled: boolean;
  manifest_name: string | null;
  customized: boolean;
  manifest_override: string | null;
  custom_paths: string[];
  files: Record<string, FileRule>;
}

export interface SaveSnapshot {
  id: number;
  created_at: number;
  device_id: number | null;
  device_name: string | null;
  size_bytes: number;
  file_count: number;
  fingerprint: string;
  base_id: number | null;
}

export interface SaveList {
  head: SaveSnapshot | null;
  snapshots: SaveSnapshot[];
}

export interface ManifestStatus {
  url: string | null;
  entries: number;
  updated_at: number | null;
  last_error: string | null;
}

export interface ModInfo {
  id: number;
  game_id: number;
  name: string;
  version: string | null;
  description: string | null;
  target_dir: string;
  strip_top_folder: boolean;
  file_name: string | null;
  format: 'zip' | 'rar' | '7z' | null;
  size_bytes: number;
  sha256: string | null;
  revision: number;
  created_at: number;
  updated_at: number;
  /** A program the mod brings that starts the game while it is installed. */
  launch: LaunchSpec | null;
  author: string | null;
  /** Goes into the game's mods folder, which `target_dir` then is. */
  use_game_folder: boolean;
  /** The folder the mod gets in `target_dir` if its archive has none. */
  own_folder: string | null;
  nexus: NexusRef | null;
  nexus_url: string | null;
}

export interface NexusRef {
  domain: string;
  mod_id: number;
}

/** A mod looked up on Nexus Mods. */
export interface NexusMod extends NexusRef {
  url: string;
  name: string;
  version: string | null;
  author: string | null;
  summary: string | null;
  files: NexusFile[];
  /** The file asked for or recognized, otherwise the newest main file. */
  file_id: number | null;
  can_download: boolean;
}

export interface NexusFile {
  file_id: number;
  name: string;
  version: string | null;
  category: string | null;
  file_name: string;
  size_bytes: number;
  uploaded_at: number;
  /** An archive Coffer can install. */
  supported: boolean;
}

/** A download from Nexus Mods to the server that is running or failed. */
export interface ModImport {
  mod_id: number;
  done: number;
  total: number;
  error: string | null;
}
