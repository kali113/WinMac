-- Community launcher configs. Apply with: npx wrangler d1 execute winmac-community --remote --file schema.sql
CREATE TABLE IF NOT EXISTS configs (
  id         TEXT PRIMARY KEY,
  name       TEXT NOT NULL,
  author     TEXT NOT NULL DEFAULT '',
  note       TEXT NOT NULL DEFAULT '',
  chip       TEXT,              -- "M5 Pro"; NULL means any Mac
  family     INTEGER,           -- Apple GPU family: M1 = 7, M2 = 8, M3/M4 = 9, M5 = 10
  ram_gb     INTEGER,           -- NULL means any amount
  macos      TEXT,
  fps        REAL,              -- the uploader's own measurement, optional
  switches   TEXT NOT NULL,     -- JSON object, keys sorted
  owner      TEXT NOT NULL,     -- SHA-256 of the uploader's install id
  ip         TEXT NOT NULL,     -- HMAC of the uploader's address
  created_at INTEGER NOT NULL,
  prefers    INTEGER NOT NULL DEFAULT 0,
  reports    INTEGER NOT NULL DEFAULT 0,
  hidden     INTEGER NOT NULL DEFAULT 0,
  verified   INTEGER NOT NULL DEFAULT 0, -- tested by the maintainer
  model      TEXT,              -- "MacBook Air"; NULL when not known (this and the next: migrations/0002-hardware.sql)
  fanless    INTEGER,           -- 1 = no fan, 0 = has one, NULL = not known
  gpu_cores  INTEGER,
  app_version TEXT,             -- the WinMac version it was shared from
  fps_source TEXT NOT NULL DEFAULT 'typed', -- 'typed' by the player, or 'measured'
  result     TEXT               -- JSON of the benchmark behind a measured fps (migrations/0003-scenes.sql)
);
CREATE INDEX IF NOT EXISTS configs_preferred ON configs (hidden, prefers DESC, created_at DESC);
CREATE INDEX IF NOT EXISTS configs_new ON configs (hidden, created_at DESC);
CREATE INDEX IF NOT EXISTS configs_fps ON configs (hidden, fps DESC);
CREATE INDEX IF NOT EXISTS configs_owner ON configs (owner, created_at);

CREATE TABLE IF NOT EXISTS prefers (
  config_id  TEXT NOT NULL,
  owner      TEXT NOT NULL,
  ip         TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (config_id, owner)
);
CREATE INDEX IF NOT EXISTS prefers_ip ON prefers (config_id, ip);

CREATE TABLE IF NOT EXISTS reports (
  config_id  TEXT NOT NULL,
  owner      TEXT NOT NULL,
  ip         TEXT NOT NULL,
  reason     TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL,
  PRIMARY KEY (config_id, owner)
);

-- Benchmark scenes (docs/scenes.md): signed files that describe a route. The newest version of each is offered.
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
