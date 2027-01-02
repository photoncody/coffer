-- A common mods folder per game, mods linked to their Nexus Mods page, and
-- mod ids that are never used twice.

-- Folder inside the game's folder its mods go into, '' = the game's folder.
ALTER TABLE games ADD COLUMN mods_dir TEXT NOT NULL DEFAULT '';
-- 1: every mod has a folder of its own in there, e.g. extensions/<mod>.
ALTER TABLE games ADD COLUMN mods_own_folder INTEGER NOT NULL DEFAULT 0;
-- The game's name in Nexus Mods addresses, e.g. 'x4foundations'.
ALTER TABLE games ADD COLUMN nexus_domain TEXT;

-- Clients remember installed mods by id. Without AUTOINCREMENT, SQLite gives
-- the id of a deleted mod to the next one, which clients then take for the
-- mod they have. SQLite can't add it to a table, so the table is rebuilt.
CREATE TABLE mods_new (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    game_id            INTEGER NOT NULL REFERENCES games (id) ON DELETE CASCADE,
    name               TEXT    NOT NULL,
    version            TEXT,
    description        TEXT,
    author             TEXT,
    -- 1: goes into the game's mods folder; target_dir is not used.
    use_game_folder    INTEGER NOT NULL DEFAULT 0,
    -- Folder inside the game's install folder, forward slashes, '' = root.
    target_dir         TEXT    NOT NULL DEFAULT '',
    strip_top_folder   INTEGER NOT NULL DEFAULT 0,
    file_name          TEXT,
    format             TEXT,
    size_bytes         INTEGER NOT NULL DEFAULT 0,
    sha256             TEXT,
    revision           INTEGER NOT NULL DEFAULT 0,
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    launch_exe         TEXT,
    launch_args        TEXT    NOT NULL DEFAULT '',
    launch_working_dir TEXT    NOT NULL DEFAULT '',
    nexus_domain       TEXT,
    nexus_mod_id       INTEGER
);
INSERT INTO mods_new (id, game_id, name, version, description, target_dir, strip_top_folder, file_name, format,
                      size_bytes, sha256, revision, created_at, updated_at, launch_exe, launch_args, launch_working_dir)
SELECT id, game_id, name, version, description, target_dir, strip_top_folder, file_name, format,
       size_bytes, sha256, revision, created_at, updated_at, launch_exe, launch_args, launch_working_dir
FROM mods;
DROP TABLE mods;
ALTER TABLE mods_new RENAME TO mods;
CREATE INDEX mods_game ON mods (game_id);

-- Mods deleted before this may still be installed somewhere, and how high
-- their ids went is not known: leave a gap.
DELETE FROM sqlite_sequence WHERE name IN ('mods', 'mods_new');
INSERT INTO sqlite_sequence (name, seq) SELECT 'mods', COALESCE(MAX(id), 0) + 1000 FROM mods;
