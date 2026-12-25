-- More about the Mac a config was tested on, and where its frame rate comes from. Only adds columns, so the worker and
-- the apps from before keep working. Apply once to the live database BEFORE deploying the worker that reads them:
--   npx wrangler d1 execute winmac-community --remote --file migrations/0002-hardware.sql
-- schema.sql has these columns already: a new database does not need this file.
ALTER TABLE configs ADD COLUMN model TEXT;                               -- "MacBook Air"; NULL when not known
ALTER TABLE configs ADD COLUMN fanless INTEGER;                          -- 1 = no fan, 0 = has one, NULL = not known
ALTER TABLE configs ADD COLUMN gpu_cores INTEGER;
ALTER TABLE configs ADD COLUMN app_version TEXT;                         -- the WinMac version it was shared from
ALTER TABLE configs ADD COLUMN fps_source TEXT NOT NULL DEFAULT 'typed'; -- 'typed' by the player, or 'measured'
CREATE INDEX IF NOT EXISTS configs_fps ON configs (hidden, fps DESC);
