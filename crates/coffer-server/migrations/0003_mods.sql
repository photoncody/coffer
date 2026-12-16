-- Mods: archives an admin uploads for a game. The archive is stored in
-- <data>/mods/<id>.<format>.
CREATE TABLE mods (
    id               INTEGER PRIMARY KEY,
    game_id          INTEGER NOT NULL REFERENCES games (id) ON DELETE CASCADE,
    name             TEXT    NOT NULL,
    version          TEXT,
    description      TEXT,
    -- Folder inside the game's install folder, forward slashes, '' = root.
    target_dir       TEXT    NOT NULL DEFAULT '',
    strip_top_folder INTEGER NOT NULL DEFAULT 0,
    file_name        TEXT,
    format           TEXT,
    size_bytes       INTEGER NOT NULL DEFAULT 0,
    sha256           TEXT,
    revision         INTEGER NOT NULL DEFAULT 0,
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER NOT NULL
);
CREATE INDEX mods_game ON mods (game_id);
