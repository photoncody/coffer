-- Timestamps are Unix seconds. JSON arrays are stored as TEXT.

CREATE TABLE users (
    id             INTEGER PRIMARY KEY,
    username       TEXT    NOT NULL,
    display_name   TEXT,
    email          TEXT,
    auth_source    TEXT    NOT NULL CHECK (auth_source IN ('oidc', 'local')),
    oidc_issuer    TEXT,
    oidc_subject   TEXT,
    password_hash  TEXT,
    is_admin       INTEGER NOT NULL DEFAULT 0,
    disabled       INTEGER NOT NULL DEFAULT 0,
    -- 'all': every game; 'selected': only games in user_game_access.
    library_access TEXT    NOT NULL DEFAULT 'all' CHECK (library_access IN ('all', 'selected')),
    created_at     INTEGER NOT NULL,
    last_login_at  INTEGER
);
CREATE UNIQUE INDEX users_oidc_identity ON users (oidc_issuer, oidc_subject) WHERE auth_source = 'oidc';
CREATE UNIQUE INDEX users_local_username ON users (username) WHERE auth_source = 'local';

CREATE TABLE sessions (
    token_hash TEXT    PRIMARY KEY,
    user_id    INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    user_agent TEXT,
    ip         TEXT
);
CREATE INDEX sessions_user ON sessions (user_id);

-- A paired client. Its bearer token is stored hashed.
CREATE TABLE devices (
    id           INTEGER PRIMARY KEY,
    user_id      INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name         TEXT    NOT NULL,
    platform     TEXT,
    token_hash   TEXT    NOT NULL UNIQUE,
    created_at   INTEGER NOT NULL,
    last_seen_at INTEGER,
    last_ip      TEXT
);
CREATE INDEX devices_user ON devices (user_id);

CREATE TABLE games (
    id                  INTEGER PRIMARY KEY,
    -- Path relative to the library folder, with forward slashes.
    path                TEXT    NOT NULL UNIQUE,
    file_name           TEXT    NOT NULL,
    format              TEXT    NOT NULL,
    title               TEXT    NOT NULL,
    search_title        TEXT    NOT NULL,
    version             TEXT,
    release_year        INTEGER,
    kind                TEXT    NOT NULL DEFAULT 'unknown',
    early_access        INTEGER NOT NULL DEFAULT 0,
    no_cache            INTEGER NOT NULL DEFAULT 0,
    size_bytes          INTEGER NOT NULL,
    modified_at         INTEGER NOT NULL,
    -- 0 when the file was not found by the last scan. Rows are kept so
    -- metadata and (later) saves survive a temporarily missing mount.
    present             INTEGER NOT NULL DEFAULT 1,
    last_seen_scan      INTEGER NOT NULL,
    added_at            INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL,

    -- 'pending', 'matched', 'not_found' or 'error'
    metadata_status     TEXT    NOT NULL DEFAULT 'pending',
    -- 1 when an admin picked the match by hand; automatic matching skips it.
    metadata_locked     INTEGER NOT NULL DEFAULT 0,
    igdb_id             INTEGER,
    meta_name           TEXT,
    description         TEXT,
    first_release_date  INTEGER,
    genres              TEXT    NOT NULL DEFAULT '[]',
    developers          TEXT    NOT NULL DEFAULT '[]',
    publishers          TEXT    NOT NULL DEFAULT '[]',
    igdb_url            TEXT,
    cover_file          TEXT,
    metadata_updated_at INTEGER
);
CREATE INDEX games_present ON games (present);
CREATE INDEX games_metadata_status ON games (metadata_status);

CREATE TABLE user_game_access (
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    game_id INTEGER NOT NULL REFERENCES games (id) ON DELETE CASCADE,
    PRIMARY KEY (user_id, game_id)
);
