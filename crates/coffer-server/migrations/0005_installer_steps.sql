-- With installer_mode 'file': the installers to run after installer_path, in
-- order, as a JSON list of {"path", "type", "args"}.
ALTER TABLE games ADD COLUMN installer_then TEXT NOT NULL DEFAULT '[]';
