-- Benchmark scenes (docs/scenes.md), and the measured result of a config. Only adds. Apply once to the live database,
-- after 0002 and BEFORE deploying the worker that reads them:
--   npx wrangler d1 execute winmac-community --remote --file migrations/0003-scenes.sql
-- schema.sql has both already.
ALTER TABLE configs ADD COLUMN result TEXT; -- JSON: scene, sceneVersion, fps, low, p99, gpuMs, hitches, seconds
CREATE TABLE IF NOT EXISTS scenes (
  id         TEXT NOT NULL,
  version    INTEGER NOT NULL,
  name       TEXT NOT NULL,
  detail     TEXT NOT NULL DEFAULT '',
  seconds    INTEGER NOT NULL,
  clock      TEXT NOT NULL,
  weather    TEXT NOT NULL,
  scene      TEXT NOT NULL,   -- the signed file, byte for byte
  signature  TEXT NOT NULL,   -- made by tools/community/sign-scene.sh; the app checks it
  created_at INTEGER NOT NULL,
  hidden     INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (id, version)
);
