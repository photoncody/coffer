-- Admin overrides for how a game is installed and started, per-user launch
-- choices, and launchers that mods bring.

-- 'auto', 'portable' or 'file'.
ALTER TABLE games ADD COLUMN installer_mode TEXT NOT NULL DEFAULT 'auto';
-- With 'file': the installer's path inside the archive, forward slashes.
ALTER TABLE games ADD COLUMN installer_path TEXT;
-- 'auto', 'inno', 'nsis', 'msi' or 'interactive'.
ALTER TABLE games ADD COLUMN installer_type TEXT NOT NULL DEFAULT 'auto';
-- Replaces Coffer's silent-install arguments; {dir} is the install folder.
ALTER TABLE games ADD COLUMN installer_args TEXT;

-- NULL: the client detects the program that starts the game.
ALTER TABLE games ADD COLUMN launch_exe TEXT;
ALTER TABLE games ADD COLUMN launch_args TEXT NOT NULL DEFAULT '';
ALTER TABLE games ADD COLUMN launch_working_dir TEXT NOT NULL DEFAULT '';

-- A program the mod brings that starts the game while it is installed.
ALTER TABLE mods ADD COLUMN launch_exe TEXT;
ALTER TABLE mods ADD COLUMN launch_args TEXT NOT NULL DEFAULT '';
ALTER TABLE mods ADD COLUMN launch_working_dir TEXT NOT NULL DEFAULT '';

-- The program a user chose to start a game, on every device.
CREATE TABLE user_game_launch (
    user_id     INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    game_id     INTEGER NOT NULL REFERENCES games (id) ON DELETE CASCADE,
    exe         TEXT    NOT NULL,
    args        TEXT    NOT NULL DEFAULT '',
    working_dir TEXT    NOT NULL DEFAULT '',
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (user_id, game_id)
);
