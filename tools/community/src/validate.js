// Validation for community launcher configs. Pure functions, tested by test/validate.test.js.
//
// A config is one machine's launch switches plus who measured it on what:
//   { name, author?, note?, fps?, appVersion?, hardware: { chip?, ramGB?, macos?, model?, gpuCores? },
//     switches: { KEY: "value" }, result?: { scene, sceneVersion, fps, low?, p99?, gpuMs?, hitches?, seconds? } }
// The switches are what the launcher passes to the game (the same KEY='value' line a player can paste in front
// of a launch script), so every value must stay safe to paste into a shell.

export const LIMITS = { name: 60, author: 40, note: 600, switches: 120, value: 64 };

const KEY = /^(RAYS|RAYS_PLUS|WINEMSYNC|WINMAC_[A-Z0-9_]{1,48})$/;
const VALUE = /^[A-Za-z0-9._%:,+-]*$/;
const CHIP = /^M([1-9][0-9]?)( Pro| Max| Ultra)?$/;
const MACOS = /^[1-9][0-9](\.[0-9]{1,2}){0,2}$/;
const SCENE_ID = /^[a-z0-9-]{1,40}$/;
const MAX_SCENE = 256 * 1024;
const APP_VERSION = /^[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}$/;
// The kinds of Mac with Apple Silicon. Only the MacBook Air has no fan.
const MODELS = new Set(["MacBook Air", "MacBook Pro", "Mac mini", "iMac", "Mac Studio", "Mac Pro"]);

// Paths, the player's own game folder and switches that only describe this machine's install: never shared.
const PRIVATE_KEY = /_(DIR|PATH|FILE|ROOT|LOG|URL|EXE)$/;
const MACHINE_KEYS = new Set([
  "WINMAC_TITLE_PROFILE", "WINMAC_GAME_DIR", "WINMAC_WINE_ARM64", "WINMAC_ARM64_TRANSLATOR",
  "WINMAC_METAL_HITCH_MS", "RAYS_PLUS",
]);

// What must never be published, whatever field it is in: links, long hex strings (hashes) and four-part
// build numbers. Extra blocked words come from the BLOCKED_TERMS secret, so they are not in this public source.
const ALWAYS_BLOCKED = [
  [/https?:\/\/|www\.|[a-z0-9-]+\.(com|net|org|io|gg|win|dev|app)\b/i, "links"],
  [/\b[0-9a-f]{24,}\b/i, "hashes"],
  [/\b[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+\b/, "build numbers"],
];

/** Apple GPU family of a chip name: M1 = 7, M2 = 8, M3 and M4 = 9, M5 and later = 10. */
export function familyOf(chip) {
  const m = CHIP.exec(chip ?? "");
  if (!m) return null;
  const n = Number(m[1]);
  return n === 1 ? 7 : n === 2 ? 8 : n <= 4 ? 9 : 10;
}

function clean(text, max) {
  if (text == null) return "";
  if (typeof text !== "string") throw new Error("text fields must be strings");
  // Control characters out, whitespace runs collapsed (newlines kept in notes as single spaces too).
  const out = text.replace(/[\u0000-\u001f\u007f\u200b-\u200f\u2028-\u202e]/g, " ").replace(/\s+/g, " ").trim();
  if (out.length > max) throw new Error(`text is longer than ${max} characters`);
  return out;
}

export function blockedTerms(secret) {
  return (secret ?? "").split(",").map((t) => t.trim().toLowerCase()).filter(Boolean);
}

/** Throws if text contains anything that must not be published. */
export function checkText(text, terms = []) {
  for (const [re, what] of ALWAYS_BLOCKED) {
    if (re.test(text)) throw new Error(`configs cannot contain ${what}`);
  }
  const lower = text.toLowerCase();
  for (const term of terms) {
    if (lower.includes(term)) throw new Error("configs cannot name other projects");
  }
}

/**
 * Normalizes switches: drops private and machine-only keys, rejects anything unsafe.
 * Returns { switches, dropped } with keys sorted.
 */
export function normalizeSwitches(input, terms = []) {
  if (!input || typeof input !== "object" || Array.isArray(input)) throw new Error("switches must be an object");
  const entries = Object.entries(input);
  if (entries.length === 0) throw new Error("a config needs at least one switch");
  if (entries.length > LIMITS.switches) throw new Error(`at most ${LIMITS.switches} switches`);
  const switches = {};
  const dropped = [];
  for (const [key, raw] of entries.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))) {
    if (!KEY.test(key)) throw new Error(`unknown switch ${String(key).slice(0, 60)}`);
    if (PRIVATE_KEY.test(key) || MACHINE_KEYS.has(key)) { dropped.push(key); continue; }
    const value = typeof raw === "number" ? String(raw) : raw;
    if (typeof value !== "string" || value.length > LIMITS.value || !VALUE.test(value)) {
      throw new Error(`${key} has a value that is not allowed`);
    }
    checkText(value, terms);
    switches[key] = value;
  }
  if (Object.keys(switches).length === 0) throw new Error("a config needs at least one shareable switch");
  return { switches, dropped };
}

/**
 * The benchmark result an app attaches, or null. It is sent by the app and not signed: "measured" means that the app
 * filled it in, not that nobody could have changed it.
 */
export function validateResult(r) {
  if (r == null) return null;
  if (typeof r !== "object" || Array.isArray(r)) throw new Error("result must be an object");
  const number = (key, low, high, digits = 1) => {
    if (r[key] == null) return null;
    const n = r[key];
    if (typeof n !== "number" || !(n >= low && n <= high)) throw new Error(`result.${key} must be ${low} to ${high}`);
    return Number(n.toFixed(digits));
  };
  if (!SCENE_ID.test(r.scene ?? "")) throw new Error("result.scene must be the id of a scene");
  const out = {
    scene: r.scene, sceneVersion: number("sceneVersion", 1, 9999, 0), fps: number("fps", 1, 240),
    low: number("low", 0, 240), p99: number("p99", 0, 10000), gpuMs: number("gpuMs", 0, 10000),
    hitches: number("hitches", 0, 100000, 0), seconds: number("seconds", 20, 600, 0),
  };
  if (out.fps === null || out.sceneVersion === null) throw new Error("result needs fps and sceneVersion");
  return out;
}

/** What the server lists about a scene, read from the signed file itself. The app and the engine check the rest. */
export function validateScene(body) {
  const { scene, signature } = body ?? {};
  if (typeof scene !== "string" || new TextEncoder().encode(scene).length > MAX_SCENE) throw new Error("scene must be the file's text, at most 256 KB");
  if (typeof signature !== "string" || signature.length > 4096
    || !/^-----BEGIN SSH SIGNATURE-----\n[A-Za-z0-9+/=\n]+-----END SSH SIGNATURE-----\n?$/.test(signature)) {
    throw new Error("signature must be the text of the .sig file");
  }
  let s;
  try { s = JSON.parse(scene); } catch { throw new Error("scene is not JSON"); }
  if (s?.format !== 1) throw new Error("scene must have format 1");
  if (!SCENE_ID.test(s.id ?? "")) throw new Error("scene.id must be lower-case letters, digits and -");
  if (!Number.isInteger(s.version) || s.version < 1 || s.version > 9999) throw new Error("scene.version must be 1 to 9999");
  if (!Number.isInteger(s.seconds) || s.seconds < 20 || s.seconds > 600) throw new Error("scene.seconds must be 20 to 600");
  if (!/^([01][0-9]|2[0-3]):[0-5][0-9]$/.test(s.clock ?? "")) throw new Error("scene.clock must be HH:MM");
  if (!/^[A-Za-z0-9_]{1,32}$/.test(s.weather ?? "")) throw new Error("scene.weather must be one word");
  const name = clean(s.name, LIMITS.name);
  if (!name) throw new Error("scene.name is missing");
  return { id: s.id, version: s.version, name, detail: clean(s.detail, 200), seconds: s.seconds, clock: s.clock, weather: s.weather, scene, signature };
}

/** Validates an uploaded config. Returns the normalized row fields or throws with a message for the player. */
export function validateConfig(body, terms = []) {
  if (!body || typeof body !== "object") throw new Error("expected a JSON object");
  const name = clean(body.name, LIMITS.name);
  if (name.length < 3) throw new Error("give the config a name of at least 3 characters");
  const author = clean(body.author, LIMITS.author);
  const note = clean(body.note, LIMITS.note);
  for (const text of [name, author, note]) checkText(text, terms);

  const hw = body.hardware ?? {};
  if (typeof hw !== "object") throw new Error("hardware must be an object");
  let chip = hw.chip == null || hw.chip === "" ? null : String(hw.chip).replace(/^Apple /, "").trim();
  if (chip !== null && !CHIP.test(chip)) throw new Error("chip must look like M1, M3 Pro or M5 Max");
  const ramGB = hw.ramGB == null || hw.ramGB === "" ? null : Number(hw.ramGB);
  if (ramGB !== null && (!Number.isInteger(ramGB) || ramGB < 8 || ramGB > 512)) throw new Error("memory must be 8 to 512 GB");
  const macos = hw.macos == null || hw.macos === "" ? null : String(hw.macos);
  if (macos !== null && !MACOS.test(macos)) throw new Error("macOS version must look like 26.1");
  const fps = body.fps == null || body.fps === "" ? null : Number(body.fps);
  if (fps !== null && !(fps > 0 && fps <= 240)) throw new Error("fps must be between 0 and 240");

  // The app fills these in. A kind of Mac or a version this server does not know yet must not stop a share.
  const model = MODELS.has(hw.model) ? hw.model : null;
  const cores = Number(hw.gpuCores);
  const gpuCores = Number.isInteger(cores) && cores >= 5 && cores <= 200 ? cores : null;
  const appVersion = APP_VERSION.test(String(body.appVersion ?? "")) ? String(body.appVersion) : null;

  const result = validateResult(body.result);

  const { switches, dropped } = normalizeSwitches(body.switches, terms);
  return {
    name, author, note, chip, family: familyOf(chip), ramGB, macos,
    model, fanless: model === null ? null : model === "MacBook Air", gpuCores, appVersion,
    // A result is about the very switches it comes with, so it decides the frame rate.
    fps: result ? result.fps : fps === null ? null : Math.round(fps * 10) / 10,
    fpsSource: result ? "measured" : "typed", result,
    switches, dropped,
  };
}

const SIZES = { "1280x720": "720p", "1664x936": "936p", "1920x1080": "1080p", "2560x1440": "1440p", "3840x2160": "4K" };
const RAYS = { 1: "hardware rays", compute: "compute rays", hybrid: "hybrid rays" };

/**
 * What a config is, from its switches: "1080p, Balanced, hardware rays". Players name configs after themselves or
 * their Mac, so lists show this first. The app has the same rule (ConfigTitle in CommunityModel.swift), and
 * test/titles.json holds both to it.
 */
export function configTitle(switches) {
  const output = switches.WINMAC_OUTPUT || "1920x1080";
  const mode = switches.WINMAC_UPSCALER_MODE || "balanced";
  const parts = [
    SIZES[output] ?? output.replace("x", " × "),
    mode === "quality" ? "Quality" : mode === "balanced" || mode === "58%" ? "Balanced" : mode,
    RAYS[switches.RAYS] ?? "no rays",
  ];
  if (switches.WINMAC_CONSOLE === "series-x") parts.push(switches.WINMAC_PRO_LOOK === "1" ? "PS5 Pro look" : "Series X");
  return parts.join(", ");
}

/** The one-line form players paste in front of a launch script. Values are already shell-safe. */
export function switchLine(switches) {
  return Object.entries(switches).map(([k, v]) => `${k}='${v}'`).join(" ");
}

export const INSTALL_ID = /^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$/;
