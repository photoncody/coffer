-- Save sync.

-- NULL: find the Ludusavi manifest entry automatically; '': use none.
ALTER TABLE games ADD COLUMN save_manifest_name TEXT;
-- JSON list of extra path templates an admin added, e.g. ["<base>/saves"].
ALTER TABLE games ADD COLUMN save_custom_paths TEXT NOT NULL DEFAULT '[]';

-- One stored version of one user's saves for one game. The archive is in
-- <data>/saves/u<user_id>/g<game_id>/<id>.zip.
CREATE TABLE save_snapshots (
    id          INTEGER PRIMARY KEY,
    user_id     INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    game_id     INTEGER NOT NULL REFERENCES games (id) ON DELETE CASCADE,
    device_id   INTEGER REFERENCES devices (id) ON DELETE SET NULL,
    device_name TEXT,
    -- The version the uploading device had before (NULL for the first).
    base_id     INTEGER,
    created_at  INTEGER NOT NULL,
    size_bytes  INTEGER NOT NULL,
    file_count  INTEGER NOT NULL,
    fingerprint TEXT    NOT NULL
);
CREATE INDEX save_snapshots_user_game ON save_snapshots (user_id, game_id, id);
