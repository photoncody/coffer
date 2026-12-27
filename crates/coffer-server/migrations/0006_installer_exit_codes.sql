-- Exit codes of the game's own installer that count as success besides
-- Coffer's own, as a JSON list of numbers. Those of the installers after it
-- are in installer_then.
ALTER TABLE games ADD COLUMN installer_ok_codes TEXT NOT NULL DEFAULT '[]';
