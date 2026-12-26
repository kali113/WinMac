// WinMac by sahib453 and the WinMac contributors, https://github.com/sahib453/WinMac. GPL-3.0-or-later, credit required: see NOTICE.
// SPDX-License-Identifier: GPL-3.0-or-later
//! Benchmark scenes: a route that a file describes and the engine plays, the same way every time.
//!
//! `WINMAC_BENCHMARK=1 WINMAC_SCENE=<file>` plays one. The file (docs/scenes.md) holds only numbers: where to start, the
//! clock and the weather, a path on foot, a vehicle, and a drive as timed points. None is part of this repository. This
//! module reads and checks a scene on any system; `player` plays it, on the title's own script calls.
mod json;
#[cfg(windows)]
mod player;

#[cfg(windows)]
pub use player::{Pad, Sample, arm, install, sample};

use json::Value;
use std::sync::OnceLock;

/// Seconds played before the measurement and after it.
pub const WARMUP: f32 = 8.;
pub const COOLDOWN: f32 = 2.;
const MAX_FILE: usize = 256 * 1024;
const MAX_POINTS: usize = 512;
/// Farther out than any world the title has.
const WORLD: f64 = 20_000.;

pub type Place = [f32; 3];

/// A moment of the drive: where the vehicle is, and its speed east and north in metres a second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub time: f32,
    pub at: Place,
    pub velocity: [f32; 2],
}

/// A junction whose lights turn green for the vehicle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Signal {
    pub time: f32,
    pub center: [f32; 2],
    pub entrance: [f32; 2],
}

/// Where the player jumps: past the line through `at` that `direction` crosses.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Jump {
    pub at: [f32; 2],
    pub direction: [f32; 2],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub id: String,
    pub version: u32,
    pub name: String,
    pub seconds: f32,
    pub clock: (u32, u32),
    pub weather: String,
    /// People and moving vehicles, as a share of the title's own number.
    pub people: f32,
    pub vehicles: f32,
    pub start: Place,
    pub start_heading: f32,
    pub model: u64,
    pub vehicle: Place,
    pub vehicle_heading: f32,
    pub door: Place,
    /// (time, place), from `-WARMUP` on.
    pub walk: Vec<(f32, Place)>,
    /// (time, heading, pitch) of the view on foot.
    pub look: Vec<(f32, f32, f32)>,
    pub run: Vec<(f32, f32)>,
    pub jump: Option<Jump>,
    /// The player gets in between these times; the drive starts at the last one.
    pub board: (f32, f32),
    pub drive_from: f32,
    pub drive: Vec<Point>,
    pub signals: Vec<Signal>,
    /// The path on foot after getting out at its first time. Empty: the player stays in the vehicle.
    pub leave: Vec<(f32, Place)>,
}

fn text(v: &Value, what: &str, max: usize) -> Result<String, String> {
    let s = v.get(what).and_then(Value::text).ok_or_else(|| format!("{what} must be a text"))?;
    if s.is_empty() || s.len() > max || s.chars().any(char::is_control) {
        return Err(format!("{what} must have 1 to {max} characters"));
    }
    Ok(s.to_owned())
}

fn within(n: f64, low: f64, high: f64, what: &str) -> Result<f32, String> {
    // A number that is no number fails both comparisons.
    if n >= low && n <= high { Ok(n as f32) } else { Err(format!("{what} must be {low} to {high}")) }
}

fn number(v: &Value, what: &str, low: f64, high: f64) -> Result<f32, String> {
    let n = v.get(what).and_then(Value::number).ok_or_else(|| format!("{what} must be a number"))?;
    within(n, low, high, what)
}

/// A list of rows of exactly `N` numbers.
fn rows<const N: usize>(v: &Value, what: &str, least: usize) -> Result<Vec<[f64; N]>, String> {
    let list = match v.get(what) {
        None if least == 0 => return Ok(Vec::new()),
        list => list.and_then(Value::list).ok_or_else(|| format!("{what} must be a list"))?,
    };
    if list.len() < least || list.len() > MAX_POINTS {
        return Err(format!("{what} must have {least} to {MAX_POINTS} entries"));
    }
    list.iter()
        .map(|row| {
            let row = row.list().filter(|r| r.len() == N).ok_or_else(|| format!("{what}: each entry is {N} numbers"))?;
            let mut out = [0.; N];
            for (to, from) in out.iter_mut().zip(row) {
                *to = from.number().filter(|n| n.is_finite()).ok_or_else(|| format!("{what}: each entry is {N} numbers"))?;
            }
            Ok(out)
        })
        .collect()
}

fn numbers<const N: usize>(v: &Value, what: &str) -> Result<[f32; N], String> {
    let list = v.get(what).and_then(Value::list).filter(|l| l.len() == N);
    let list = list.ok_or_else(|| format!("{what} must be {N} numbers"))?;
    let mut out = [0.; N];
    for (to, from) in out.iter_mut().zip(list) {
        let n = from.number().ok_or_else(|| format!("{what} must be {N} numbers"))?;
        *to = within(n, -WORLD, WORLD, what)?;
    }
    Ok(out)
}

fn rising(times: impl Iterator<Item = f32>, what: &str) -> Result<(), String> {
    let mut last = f32::NEG_INFINITY;
    for t in times {
        if t <= last {
            return Err(format!("{what}: times must rise"));
        }
        last = t;
    }
    Ok(())
}

fn path(v: &Value, what: &str, least: usize) -> Result<Vec<(f32, Place)>, String> {
    let mut out = Vec::new();
    for [t, x, y, z] in rows::<4>(v, what, least)? {
        let at = [within(x, -WORLD, WORLD, what)?, within(y, -WORLD, WORLD, what)?, within(z, -WORLD, WORLD, what)?];
        out.push((within(t, -f64::from(WARMUP), 600., what)?, at));
    }
    rising(out.iter().map(|p| p.0), what)?;
    // The title loads the world around the player: a path that leaps would fall through it.
    for pair in out.windows(2) {
        if distance(pair[0].1, pair[1].1) > 8. * (pair[1].0 - pair[0].0) {
            return Err(format!("{what}: faster than a person runs at {} s", pair[1].0));
        }
    }
    Ok(out)
}

impl Scene {
    pub fn parse(file: &str) -> Result<Self, String> {
        if file.len() > MAX_FILE {
            return Err(format!("a scene file has at most {MAX_FILE} bytes"));
        }
        let v = json::parse(file)?;
        if v.get("format").and_then(Value::number) != Some(1.) {
            return Err("this WinMac reads scene format 1".into());
        }
        let object = |what: &str| v.get(what).ok_or_else(|| format!("{what} is missing"));
        let id = text(&v, "id", 40)?;
        if !id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
            return Err("id must be lower-case letters, digits and -".into());
        }
        let version = number(&v, "version", 1., 9999.)?;
        let clock = text(&v, "clock", 5)?;
        let clock = clock
            .split_once(':')
            .and_then(|(h, m)| Some((h.parse::<u32>().ok()?, m.parse::<u32>().ok()?)))
            .filter(|&(h, m)| h < 24 && m < 60)
            .ok_or("clock must be HH:MM")?;
        let weather = text(&v, "weather", 32)?;
        if !weather.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err("weather must be one of the title's own names".into());
        }
        let (density, start, vehicle, on_foot, board) =
            (object("density")?, object("start")?, object("vehicle")?, object("on_foot")?, object("board")?);
        let model = text(vehicle, "model", 18)?;
        let model = model
            .strip_prefix("0x")
            .and_then(|hex| u64::from_str_radix(hex, 16).ok())
            .filter(|&id| id != 0)
            .ok_or("vehicle.model must be 0x and up to 16 hex digits")?;
        let seconds = number(&v, "seconds", 20., 600.)?;
        let scene = Self {
            id,
            version: version as u32,
            name: text(&v, "name", 60)?,
            seconds,
            clock,
            weather,
            people: number(density, "people", 0., 1.5)?,
            vehicles: number(density, "vehicles", 0., 1.5)?,
            start: numbers(start, "at")?,
            start_heading: number(start, "heading", -7., 7.)?,
            model,
            vehicle: numbers(vehicle, "at")?,
            vehicle_heading: number(vehicle, "heading", -7., 7.)?,
            door: numbers(vehicle, "door")?,
            walk: path(on_foot, "path", 2)?,
            look: rows::<3>(on_foot, "look", 1)?
                .into_iter()
                .map(|[t, heading, pitch]| {
                    Ok((
                        within(t, -f64::from(WARMUP), 600., "look")?,
                        within(heading, -10., 10., "look")?,
                        within(pitch, -1.4, 1.4, "look")?,
                    ))
                })
                .collect::<Result<_, String>>()?,
            run: rows::<2>(on_foot, "run", 0)?
                .into_iter()
                .map(|[a, b]| Ok((within(a, -f64::from(WARMUP), 600., "run")?, within(b, a, 600., "run")?)))
                .collect::<Result<_, String>>()?,
            jump: match on_foot.get("jump") {
                None => None,
                Some(jump) => {
                    let (at, direction) = (numbers(jump, "at")?, numbers::<2>(jump, "direction")?);
                    if direction[0].hypot(direction[1]) < 0.01 {
                        return Err("jump.direction must point somewhere".into());
                    }
                    Some(Jump { at, direction })
                }
            },
            board: (number(board, "from", 0., 600.)?, number(board, "until", 0., 600.)?),
            drive_from: number(board, "drive", 1., 600.)?,
            drive: rows::<6>(&v, "drive", 2)?
                .into_iter()
                .map(|[t, x, y, z, vx, vy]| {
                    Ok(Point {
                        time: within(t, 0., 610., "drive")?,
                        at: [
                            within(x, -WORLD, WORLD, "drive")?,
                            within(y, -WORLD, WORLD, "drive")?,
                            within(z, -WORLD, WORLD, "drive")?,
                        ],
                        velocity: [within(vx, -110., 110., "drive")?, within(vy, -110., 110., "drive")?],
                    })
                })
                .collect::<Result<_, String>>()?,
            signals: rows::<5>(&v, "signals", 0)?
                .into_iter()
                .map(|[t, x, y, from_x, from_y]| {
                    let place = |n| within(n, -WORLD, WORLD, "signals");
                    Ok(Signal {
                        time: within(t, 0., 600., "signals")?,
                        center: [place(x)?, place(y)?],
                        entrance: [place(from_x)?, place(from_y)?],
                    })
                })
                .collect::<Result<_, String>>()?,
            leave: path(&v, "leave", 0)?,
        };
        scene.check()?;
        Ok(scene)
    }

    /// The parts must fit together: a gap would leave the player in the wrong place, and the run without a score.
    fn check(&self) -> Result<(), String> {
        rising(self.look.iter().map(|k| k.0), "look")?;
        rising(self.drive.iter().map(|p| p.time), "drive")?;
        rising(self.signals.iter().map(|s| s.time), "signals")?;
        rising(self.run.iter().flat_map(|&(a, b)| [a, b]), "run")?;
        let (first, last) = (self.drive[0], self.drive[self.drive.len() - 1]);
        let whole = self.seconds + COOLDOWN;
        if self.walk[0].0 > -WARMUP || distance(self.walk[0].1, self.start) > 5. {
            return Err("on_foot.path must begin at the start, 8 seconds before 0".into());
        }
        if !(self.board.0 < self.board.1 && self.board.1 + 1. <= self.drive_from && self.drive_from - self.board.1 <= 10.) {
            return Err("board: from, then until, then drive at least 1 second later".into());
        }
        if distance(self.door, self.vehicle) > 6. || distance(first.at, self.vehicle) > 6. {
            return Err("the door and the start of the drive must be at the vehicle".into());
        }
        if first.time > self.drive_from {
            return Err("the drive must have a point at board.drive or before".into());
        }
        let ends = self.leave.first().map_or(whole, |p| p.0);
        if self.leave.is_empty() {
            if last.time < whole + 0.12 && last.velocity[0].hypot(last.velocity[1]) > 0.5 {
                return Err("the drive must stop, or go on until 3 seconds after the measurement".into());
            }
        } else {
            let last_step = self.leave[self.leave.len() - 1].0;
            if last.time < ends || last_step < whole || distance(self.point(ends).at, self.leave[0].1) > 4. {
                return Err("leave must begin where the drive stops and go on until 2 seconds after the end".into());
            }
        }
        // 60 looks a second at the whole drive: no leap, nothing faster than the title can load.
        let mut before = self.point(self.drive_from).at;
        for i in 1..=((ends - self.drive_from).max(0.) * 60.) as u32 {
            let at = self.point(self.drive_from + i as f32 / 60.).at;
            if !at.iter().all(|n| n.is_finite()) || distance(at, before) > 2. {
                return Err(format!("the drive leaps at {:.1} s", self.drive_from + i as f32 / 60.));
            }
            before = at;
        }
        Ok(())
    }

    /// The drive at a time: a curve through the timed points that has their speeds.
    pub fn point(&self, t: f32) -> Point {
        let route = &self.drive;
        let k = route.partition_point(|p| p.time < t).clamp(1, route.len() - 1);
        let (a, b) = (route[k - 1], route[k]);
        let seconds = b.time - a.time;
        let s = ((t - a.time) / seconds).clamp(0., 1.);
        let mut point = a;
        for i in 0..2 {
            let d = b.at[i] - a.at[i];
            let (u, v) = (seconds * a.velocity[i], seconds * b.velocity[i]);
            let (c, e) = (3. * d - 2. * u - v, u + v - 2. * d);
            point.at[i] += s * (u + s * (c + s * e));
            point.velocity[i] = if t > b.time { 0. } else { (u + s * (2. * c + s * 3. * e)) / seconds };
        }
        point.at[2] += s * (b.at[2] - a.at[2]);
        point.time = t;
        point
    }

    /// Where the player should be on a path on foot.
    pub fn step(path: &[(f32, Place)], t: f32) -> Place {
        for pair in path.windows(2) {
            let ((a, from), (b, to)) = (pair[0], pair[1]);
            if t <= b {
                let s = ((t - a) / (b - a)).clamp(0., 1.);
                return std::array::from_fn(|k| from[k] + (to[k] - from[k]) * s);
            }
        }
        path.last().map_or([0.; 3], |p| p.1)
    }

    /// The view on foot, eased from one key to the next.
    pub fn view(&self, t: f32) -> (f32, f32) {
        for pair in self.look.windows(2) {
            let ((a, x, y), (b, u, v)) = (pair[0], pair[1]);
            if t <= b {
                let s = ((t - a) / (b - a)).clamp(0., 1.);
                let s = s * s * (3. - 2. * s);
                return (x + (u - x) * s, y + (v - y) * s);
            }
        }
        self.look.last().map_or((0., 0.), |k| (k.1, k.2))
    }

    pub fn running(&self, t: f32) -> bool {
        self.run.iter().any(|&(a, b)| (a..b).contains(&t))
    }
}

pub fn distance(a: Place, b: Place) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1]).hypot(a[2] - b[2])
}

/// Whether this launch is to play a scene.
pub fn wanted() -> bool {
    std::env::var("WINMAC_BENCHMARK").as_deref() == Ok("1") && std::env::var_os("WINMAC_SCENE").is_some_and(|v| !v.is_empty())
}

/// The scene `WINMAC_SCENE` names, read once.
pub fn scene() -> Result<&'static Scene, &'static str> {
    static SCENE: OnceLock<Result<Scene, String>> = OnceLock::new();
    SCENE
        .get_or_init(|| {
            let path = std::env::var("WINMAC_SCENE").map_err(|_| "WINMAC_SCENE names no file".to_owned())?;
            let size = std::fs::metadata(&path).map_err(|e| format!("cannot read the scene file: {e}"))?.len();
            if size > MAX_FILE as u64 {
                return Err(format!("a scene file has at most {MAX_FILE} bytes"));
            }
            let file = std::fs::read_to_string(&path).map_err(|e| format!("cannot read the scene file: {e}"))?;
            Scene::parse(&file)
        })
        .as_ref()
        .map_err(String::as_str)
}

/// Seconds measured.
pub fn seconds() -> f32 {
    scene().map_or(0., |s| s.seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The made-up example of docs/scenes.md: it must stay a scene that this reads.
    fn example() -> String {
        let docs = include_str!("../../../docs/scenes.md");
        let from = docs.find("```json\n").unwrap() + 8;
        docs[from..from + docs[from..].find("```").unwrap()].to_owned()
    }

    #[test]
    fn the_example_in_the_docs_is_a_scene() {
        let s = Scene::parse(&example()).unwrap();
        assert_eq!((s.id.as_str(), s.version, s.seconds, s.clock), ("example", 1, 30., (12, 0)));
        assert_eq!(s.model, 0x1234_5678_9abc_def0);
        assert!(s.running(-5.) && !s.running(9.));
        assert_eq!(s.point(s.drive[1].time).at, s.drive[1].at);
        assert_eq!(Scene::step(&s.walk, -100.), s.walk[0].1);
        assert_eq!(Scene::step(&s.walk, 100.), s.walk.last().unwrap().1);
        // Past its last point the vehicle stands.
        let end = s.drive.last().unwrap();
        assert_eq!((s.point(end.time + 5.).at, s.point(end.time + 5.).velocity), (end.at, [0., 0.]));
    }

    #[test]
    fn a_broken_scene_is_refused_with_a_reason() {
        let good = example();
        for (from, to, why) in [
            ("\"format\": 1", "\"format\": 2", "format 1"),
            ("\"id\": \"example\"", "\"id\": \"../x\"", "id must"),
            ("\"clock\": \"12:00\"", "\"clock\": \"25:00\"", "clock"),
            ("\"seconds\": 30", "\"seconds\": 1e9", "seconds"),
            ("\"seconds\": 30", "\"seconds\": \"30\"", "seconds"),
            ("0x123456789abcdef0", "banana", "model"),
            ("\"people\": 1", "\"people\": -1", "people"),
            ("[11, 0, 20, 0, 0, 0]", "[11, 0, 20, 0, 0]", "6 numbers"),
            ("[11, 0, 20, 0, 0, 0]", "[11, 0, 2000, 0, 0, 0]", "at the vehicle"),
            ("[20, 0, 90, 0, 0, 12]", "[20, 0, 9000, 0, 0, 12]", "leaps"),
            ("[20, 0, 90, 0, 0, 12]", "[2, 0, 90, 0, 0, 12]", "times must rise"),
            ("\"weather\": \"clear\"", "\"weather\": \"a b\"", "weather"),
        ] {
            assert!(good.contains(from), "the example lost {from}");
            let error = Scene::parse(&good.replacen(from, to, 1)).unwrap_err();
            assert!(error.contains(why), "{to}: {error}");
        }
        for (file, why) in [("", "ends"), ("{}", "format"), ("[1]", "format"), ("{\"format\": 1}", "missing")] {
            let error = Scene::parse(file).unwrap_err();
            assert!(error.contains(why) || error.contains("must"), "{file}: {error}");
        }
        assert!(Scene::parse(&" ".repeat(MAX_FILE + 1)).unwrap_err().contains("bytes"));
    }
}
