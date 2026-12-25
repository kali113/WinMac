//! mac: from the logs of tuning runs to a table of the fastest form for each compute program (`winmac tune-shaders`):
//! [`plan`] picks the costliest programs of a timed run and writes the file for `WINMAC_SHADER_TRIAL`
//! (`crate::shader_trial`), and [`decide`] reads the log of the run with that file and writes the one for
//! `WINMAC_SHADER_FORMS` (`crate::shader_forms`).
//!
//! What is compared is time for a dispatch, arm against arm within one 5 s report of the bridge
//! (`WINMAC_METAL_GPU_TIMES=2`): both had the same seconds, so the view, the clock and the heat are the same for both
//! and only their ratio is kept. A report is one sample.
//!
//! A form is taken only if three things hold, because the best of several noisy numbers always looks like a gain:
//! - in the first half of the reports it is the best of the program's forms, and faster in clearly more reports than
//!   chance gives;
//! - in the second half, which had no part in choosing it, it is faster again, by a stricter measure;
//! - its median gain there is at least [`LEAST_GAIN`], and more than any program seemed to differ from itself (the
//!   `same` arms).
//!
//! The reports are counted, not averaged (a sign test), so one hitch cannot decide anything. If a `same` arm passes for
//! faster or slower by the same rules, the run says nothing and no table is made.
//!
//! The compute time is spread over hundreds of programs (on an M1 the 30 dearest are 19 of 46 ms), and most are too
//! small to be judged one by one. So [`decide`] also adds each form up over all programs that tried it, report by
//! report: what the switch would do if every one of them took it. That is the question a switch's default needs
//! answered, from one run in place of many.

#![cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use crate::shader_forms::{Entry, Form, Table, program};
use crate::shader_trial::{ARM, MOST_ARMS, Trial};

/// The least a form must save of its program's time.
const LEAST_GAIN: f64 = 0.02;
/// Reports with enough of both arms that a comparison needs (about 100 s).
const LEAST_REPORTS: usize = 20;
/// Dispatches of an arm in a report below which the report does not count for it.
const LEAST_CALLS: u64 = 10;
/// How likely chance alone may do as well: in the half that chooses, and in the half that confirms.
const CHOOSE: f64 = 0.05;
const CONFIRM: f64 = 0.01;
/// Reports left out at the start: the first may hold a loading screen.
const SKIP: usize = 1;
/// The least share of the GPU's time for which a program is worth its extra pipelines.
const LEAST_SHARE: f64 = 0.001;
/// Programs that also get a `same` arm, the costliest first.
const SAME_ARMS: usize = 8;
/// The forms tried when none are named: the clean-up passes families 7 and 8 have, every pass there is (one more than
/// any program gets by default), and exact float maths. What a run has already makes no arm. Few, because each arm
/// takes frames from the others.
const FORMS: [&str; 3] = ["SHADER_CLEAN_PASSES=31", "SHADER_CLEAN_PASSES=255", "DXIL_FAST_MATH=0"];

/// One 5 s report of the bridge.
#[derive(Default)]
struct Report {
    /// Milliseconds of every timed encoder in it, compute and render.
    all: f64,
    /// By pipeline: milliseconds, and dispatches; encoders that also held other programs are not in here.
    rows: HashMap<u64, (f64, u64)>,
}

/// A pipeline of a tuning run.
#[derive(Clone, Debug, PartialEq)]
struct Arm {
    program: String,
    base: String,
    made: String,
    own: bool,
    form: Form,
}

/// What a log says.
#[derive(Default)]
struct Log {
    reports: Vec<Report>,
    /// Compute programs by pipeline (the "compute pipeline made" lines).
    programs: HashMap<u64, String>,
    arms: HashMap<u64, Arm>,
    family: Option<u32>,
    /// Whether the times came without tenths of a millisecond.
    coarse: bool,
}

fn handle(text: &str) -> Option<u64> {
    u64::from_str_radix(text.strip_prefix("0x")?, 16).ok()
}

/// The word of `line` after `mark`, up to a space, comma, colon or bracket.
fn after<'a>(line: &'a str, mark: &str) -> Option<&'a str> {
    let rest = &line[line.find(mark)? + mark.len()..];
    let word = rest.split([' ', ',', ':', ']', '\x1b']).next()?;
    (!word.is_empty()).then_some(word)
}

/// An `arm_line` of `crate::shader_trial`, wherever it stands in `line`.
fn arm(line: &str) -> Option<(u64, Arm)> {
    let rest = &line[line.find(ARM)? + ARM.len()..];
    let rest = rest.split('\x1b').next()?;
    let mut words = rest.splitn(7, ' ');
    let pipeline = handle(words.next()?)?;
    (words.next()? == "of").then_some(())?;
    let program = program(words.next()?)?;
    let base = words.next()?.strip_prefix("base=").and_then(crate::shader_forms::program)?;
    let made = words.next()?.strip_prefix("made=").and_then(crate::shader_forms::program)?;
    let own = match words.next()? {
        "own" => true,
        "arm" => false,
        _ => return None,
    };
    Some((pipeline, Arm { program, base, made, own, form: Form::parse(words.next()?).ok()? }))
}

impl Log {
    fn read(text: &str) -> Log {
        let mut log = Log::default();
        for line in text.lines() {
            if let Some((_, row)) = line.split_once("by pipeline ") {
                // "0x..: 12.3 ms in 40 encoders (0 with other pipelines too), 40 dispatches, first ..."
                let read = || {
                    let pipeline = handle(row.split(':').next()?)?;
                    let ms_text = after(row, ": ")?;
                    let ms: f64 = ms_text.parse().ok()?;
                    let mixed: u64 = after(row, "encoders (")?.parse().ok()?;
                    let calls: u64 = after(row, "too), ")?.parse().ok()?;
                    Some((pipeline, ms, ms_text.contains('.'), mixed, calls))
                };
                if let (Some((pipeline, ms, tenths, mixed, calls)), Some(report)) = (read(), log.reports.last_mut()) {
                    log.coarse |= !tenths;
                    if mixed == 0 {
                        let sum = report.rows.entry(pipeline).or_default();
                        *sum = (sum.0 + ms, sum.1 + calls);
                    }
                }
            } else if line.contains("winmac_metal: gpu times (") {
                let ms = |mark| after(line, mark).and_then(|w| w.parse::<f64>().ok()).unwrap_or(0.0);
                log.reports.push(Report { all: ms("): compute ") + ms(", render "), rows: HashMap::new() });
            } else if line.contains("winmac_metal: compute pipeline 0x") && line.contains(" dxil ") {
                // Metal gives a released pipeline's address to a later one.
                if let Some(p) = after(line, "compute pipeline ").and_then(handle) {
                    log.programs.remove(&p);
                    log.arms.remove(&p);
                }
            } else if line.contains("compute pipeline made") {
                if let (Some(p), Some(hash)) = (after(line, "handle=").and_then(handle), after(line, "[compute ").and_then(program)) {
                    log.programs.insert(p, hash);
                }
            } else if let Some((p, arm)) = arm(line) {
                log.arms.insert(p, arm);
            } else if let Some(family) = after(line, "programs on Apple GPU family ")
                && line.contains("shader trial: ")
            {
                log.family = family.trim_end_matches(';').parse().ok().filter(|&f| f != 0);
            }
        }
        // The last report may be cut off, and the first may hold a loading screen.
        log.reports.pop();
        log.reports.drain(..SKIP.min(log.reports.len()));
        log
    }
}

fn percent(part: f64) -> String {
    format!("{:.1} %", part * 100.0)
}

/// The programs worth trying, from the log of a run with `WINMAC_METAL_GPU_TIMES=2`: the `top` costliest that take at
/// least a small share of the GPU's time, each with `forms` (or the usual ones). Returns the file for `WINMAC_SHADER_TRIAL` and
/// what to tell the person.
pub fn plan(log: &str, top: usize, forms: &[String]) -> Result<(String, String), String> {
    let log = Log::read(log);
    let all: f64 = log.reports.iter().map(|r| r.all).sum();
    if log.reports.len() < 3 || all <= 0.0 {
        return Err("the log has too few GPU time reports: play a minute with WINMAC_METAL_GPU_TIMES=2 WINMAC_METAL_GPU_TIMES_ROWS=600".to_owned());
    }
    let forms: Vec<Form> = if forms.is_empty() {
        FORMS.iter().map(|f| Form::parse(f)).collect::<Result<_, _>>()?
    } else {
        forms.iter().map(|f| Form::parse(f)).collect::<Result<_, _>>()?
    };
    if forms.len() >= MOST_ARMS {
        return Err(format!("at most {} forms a run", MOST_ARMS - 1));
    }
    let mut cost: BTreeMap<&str, f64> = BTreeMap::new();
    for (pipeline, &(ms, _)) in log.reports.iter().flat_map(|r| &r.rows) {
        if let Some(program) = log.programs.get(pipeline) {
            *cost.entry(program).or_default() += ms;
        }
    }
    let mut costly: Vec<(&str, f64)> = cost.into_iter().map(|(p, ms)| (p, ms / all)).filter(|&(_, s)| s >= LEAST_SHARE).collect();
    costly.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
    costly.truncate(top);
    if costly.is_empty() {
        return Err("no compute program in the log takes 0.1 % of the GPU's time by itself (is WINMAC_METAL_GPU_TIMES 2?)".to_owned());
    }
    let mut out = Vec::new();
    for (n, &(program, _)) in costly.iter().enumerate() {
        let mut arms = forms.clone();
        if n < SAME_ARMS && !arms.contains(&Form::default()) {
            arms.insert(0, Form::default());
        }
        out.push((program.to_owned(), arms));
    }
    let share: f64 = costly.iter().map(|c| c.1).sum();
    let trial = Trial(out);
    let pipelines: usize = trial.0.iter().map(|t| t.1.len()).sum();
    let report = format!(
        "{} compute programs take {} of the GPU's time in this run; {pipelines} more pipelines will be made to try them.\n",
        trial.0.len(),
        percent(share)
    );
    Ok((trial.write(), report))
}

/// The chance of `k` or more heads in `n` throws.
fn chance(n: usize, k: usize) -> f64 {
    let mut p = 0.5f64.powi(n as i32);
    let mut sum = 0.0;
    for i in 0..=n {
        if i >= k {
            sum += p;
        }
        p *= (n - i) as f64 / (i + 1) as f64;
    }
    sum.min(1.0)
}

/// Whether the samples are below zero (`side` -1) or above (1) more often than chance would have it.
fn leans(samples: &[f64], side: f64, limit: f64) -> bool {
    let k = samples.iter().filter(|&&s| s * side > 0.0).count();
    !samples.is_empty() && chance(samples.len(), k) < limit
}

fn median(samples: &[f64]) -> f64 {
    let mut s = samples.to_vec();
    s.sort_by(f64::total_cmp);
    match s.len() {
        0 => 0.0,
        n if n % 2 == 1 => s[n / 2],
        n => (s[n / 2 - 1] + s[n / 2]) / 2.0,
    }
}

/// How an arm did against its program.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Did {
    /// Part of the program's time saved, from the half that confirms.
    Faster(f64),
    Slower(f64),
    NoDifference,
    TooFewReports,
}

/// The change a log ratio stands for: -0.1 is a tenth less time.
fn change(ratio: f64) -> f64 {
    ratio.exp() - 1.0
}

/// How an arm did, by the logs of its ratios in time order; `floor` is the least change that counts.
fn judge(samples: &[f64], floor: f64) -> Did {
    if samples.len() < LEAST_REPORTS {
        return Did::TooFewReports;
    }
    let (first, second) = samples.split_at(samples.len() / 2);
    let by = change(median(second));
    if by <= -floor && leans(first, -1.0, CHOOSE) && leans(second, -1.0, CONFIRM) {
        Did::Faster(-by)
    } else if by >= floor && leans(first, 1.0, CHOOSE) && leans(second, 1.0, CONFIRM) {
        Did::Slower(by)
    } else {
        Did::NoDifference
    }
}

/// What a form does to all its programs at once, in words: one question for each form, with nothing chosen, so every
/// report counts.
fn together(samples: &[f64]) -> String {
    if samples.len() < LEAST_REPORTS {
        return "too few reports".to_owned();
    }
    let by = change(median(samples));
    let clear = leans(samples, by.signum(), CONFIRM);
    format!("{} {}{}", percent(by.abs()), if by < 0.0 { "less time" } else { "more time" }, if clear { "" } else { " (not clear)" })
}

/// One arm's samples against its program's own pipeline.
struct Compared<'a> {
    arm: &'a Arm,
    /// The logs of (its time for a dispatch / the program's), by report.
    samples: Vec<f64>,
    /// By number of the report: what all of the program's dispatches in it would have taken from its own pipeline, and
    /// from the arm's, in milliseconds.
    whole: Vec<(usize, f64, f64)>,
}

/// What a run decided.
pub struct Decision {
    /// The file for `WINMAC_SHADER_FORMS`.
    pub table: String,
    /// What to tell the person.
    pub report: String,
}

/// The table a tuning run's `log` gives, with the lines of `before` (the table the run had, if any) for the programs
/// it did not try. An error where the run says nothing.
pub fn decide(log: &str, before: Option<&str>) -> Result<Decision, String> {
    let log = Log::read(log);
    let family = log.family.ok_or("the log is not of a run with WINMAC_SHADER_TRIAL, or does not name the GPU family")?;
    if log.coarse {
        return Err("the times have no tenths of a millisecond: run with WINMAC_METAL_GPU_TIMES_ROWS=600".to_owned());
    }
    let before = before.map(Table::parse).transpose()?.unwrap_or(Table { family, entries: Vec::new() });
    if before.family != family {
        return Err(format!("the table is for GPU family {}, the run was on {family}", before.family));
    }

    // Each program's own pipeline and its arms. The title may make several pipelines of one program.
    let mut programs: BTreeMap<&str, (Option<&Arm>, Vec<&Arm>)> = BTreeMap::new();
    for arm in log.arms.values() {
        let (own, arms) = programs.entry(&arm.program).or_default();
        if arm.own {
            *own = Some(arm);
        } else if !arms.contains(&arm) {
            arms.push(arm);
        }
    }
    let all: f64 = log.reports.iter().map(|r| r.all).sum();
    let mut tried: Vec<(&Arm, f64, Vec<Compared>)> = Vec::new();
    for (own, mut arms) in programs.into_values().filter_map(|(own, arms)| Some((own?, arms))) {
        arms.sort_by(|a, b| a.form.cmp(&b.form));
        let time = |report: &Report, of: &Arm| {
            let rows = report.rows.iter().filter(|(p, _)| log.arms.get(p) == Some(of));
            rows.fold((0.0, 0), |sum, (_, row)| (sum.0 + row.0, sum.1 + row.1))
        };
        let spent: f64 = log.reports.iter().map(|r| time(r, own).0 + arms.iter().map(|a| time(r, a).0).sum::<f64>()).sum();
        let compared = arms.iter().map(|&arm| {
            let whole: Vec<_> = log.reports.iter().enumerate().filter_map(|(n, r)| {
                let (a, b) = (time(r, arm), time(r, own));
                let calls = (b.1 + arms.iter().map(|a| time(r, a).1).sum::<u64>()) as f64;
                (a.1 >= LEAST_CALLS && b.1 >= LEAST_CALLS && a.0 > 0.0 && b.0 > 0.0)
                    .then(|| (n, b.0 / b.1 as f64 * calls, a.0 / a.1 as f64 * calls))
            }).collect();
            Compared { arm, samples: whole.iter().map(|(_, own, arm)| (arm / own).ln()).collect(), whole }
        });
        let compared = compared.collect();
        tried.push((own, if all > 0.0 { spent / all } else { 0.0 }, compared));
    }
    if tried.is_empty() {
        return Err("the log names no arms: no program of the trial ran".to_owned());
    }

    // What the measurement is worth: programs against themselves.
    let is_same = |own: &Arm, arm: &Arm| own.made == arm.made;
    let mut floor = LEAST_GAIN;
    let mut selves = 0;
    for (own, _, compared) in &tried {
        for c in compared.iter().filter(|c| is_same(own, c.arm)) {
            let did = judge(&c.samples, LEAST_GAIN);
            if let Did::Faster(by) | Did::Slower(by) = did {
                return Err(format!(
                    "program {} seems to differ from itself by {}: something else moved the times in this run, so it decides \
                     nothing. Run again, standing still, with nothing else open",
                    own.program,
                    percent(by)
                ));
            }
            if did != Did::TooFewReports {
                selves += 1;
                floor = floor.max(change(median(&c.samples[c.samples.len() / 2..])).abs());
            }
        }
    }
    if selves == 0 {
        return Err(format!(
            "no program was timed against itself in {LEAST_REPORTS} reports or more, so nothing says what the times are \
             worth: stay in one place for four minutes once no pipelines are pending"
        ));
    }

    let mut table = Table { family, entries: before.entries.clone() };
    let mut notes: HashMap<String, String> = HashMap::new();
    let mut report = String::new();
    let mut saved = 0.0;
    let mut tally: BTreeMap<Form, [usize; 4]> = BTreeMap::new();
    // Each form over all its programs: by report, their time from their own pipelines and from the form's.
    let mut whole: BTreeMap<Form, BTreeMap<usize, (f64, f64)>> = BTreeMap::new();
    tried.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.program.cmp(&b.0.program)));
    for (own, share, compared) in &tried {
        let mut best: Option<(&Arm, f64, f64)> = None;
        for c in compared.iter().filter(|c| !is_same(own, c.arm)) {
            let did = judge(&c.samples, floor);
            for &(n, ours, theirs) in &c.whole {
                let sum = whole.entry(c.arm.form.clone()).or_default().entry(n).or_default();
                *sum = (sum.0 + ours, sum.1 + theirs);
            }
            let kinds = tally.entry(c.arm.form.clone()).or_default();
            kinds[match did {
                Did::Faster(_) => 0,
                Did::Slower(_) => 1,
                Did::NoDifference => 2,
                Did::TooFewReports => 3,
            }] += 1;
            // The best by the half that chooses; what it is worth is the other half's to say.
            if let Did::Faster(by) = did {
                let chose = median(&c.samples[..c.samples.len() / 2]);
                if best.is_none_or(|(_, b, _)| chose < b) {
                    best = Some((c.arm, chose, by));
                }
            }
        }
        let Some((arm, _, by)) = best else { continue };
        table.entries.retain(|e| e.program != own.program);
        // Back at what the run gives every program: it needs no line.
        if arm.made != arm.base {
            table.entries.push(Entry {
                program: own.program.clone(),
                base: arm.base.clone(),
                made: arm.made.clone(),
                form: arm.form.clone(),
            });
        }
        saved += share * by;
        let _ = writeln!(report, "{}  {:>7} less of its {:>6}: {}", own.program, percent(by), percent(*share), arm.form);
        notes.insert(own.program.clone(), format!("{} less of {} of the GPU's time", percent(by), percent(*share)));
    }
    table.entries.sort_by(|a, b| a.program.cmp(&b.program));

    let mut head = format!(
        "{} programs tried over {} reports, {selves} of them also against themselves (at most {} apart).\n",
        tried.len(),
        log.reports.len(),
        percent(floor)
    );
    for (form, [faster, slower, none, few]) in &tally {
        let sums: Vec<f64> = whole.get(form).into_iter().flat_map(BTreeMap::values).map(|(own, arm)| (arm / own).ln()).collect();
        let _ = writeln!(
            head,
            "{form}: faster in {faster}, slower in {slower}, no difference in {none}, too few reports in {few}; all of them \
             together {}",
            together(&sums)
        );
    }
    let _ = writeln!(
        head,
        "The forms chosen save about {} of the GPU's time in this view, as timed (each program by itself).",
        percent(saved)
    );
    Ok(Decision { table: table.write(|e| notes.get(&e.program).cloned().unwrap_or_default()), report: head + &report })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader_trial::{arm_line, seed, turn};

    /// A small generator with a normal-ish spread, so that every run of the tests sees the same numbers.
    struct Dice(u64);

    impl Dice {
        fn unit(&mut self) -> f64 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as f64 / (1u64 << 31) as f64
        }

        fn spread(&mut self) -> f64 {
            (0..12).map(|_| self.unit()).sum::<f64>() - 6.0
        }
    }

    /// A program of a made-up run: what it costs a frame, and its forms with what each costs of that.
    struct Made {
        hash: String,
        ms: f64,
        forms: Vec<(&'static str, f64)>,
    }

    fn made(n: u64, ms: f64, forms: &[(&'static str, f64)]) -> Made {
        Made { hash: format!("{:016x}", n.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1), ms, forms: forms.to_vec() }
    }

    /// The log of a tuning run at 30 frames a second, in the bridge's own words: the title's programs with a time that
    /// drifts (heat), swings every second and fourth frame, jumps for a hitch, and is noisy from dispatch to dispatch.
    fn run(programs: &[Made], reports: usize, noise: f64, dice: &mut Dice) -> String {
        let mut log = format!("INFO shader trial: {} programs on Apple GPU family 1010; the arms take turns frame by frame\n", programs.len());
        let pipeline = |p: usize, arm: usize| 0x1_0000_0000 + (p * 16 + arm) as u64 * 0x100;
        for (p, m) in programs.iter().enumerate() {
            for (a, (form, _)) in m.forms.iter().enumerate() {
                let code = if *form == "same" { format!("{:016x}", 0xaa) } else { format!("{:016x}", 0xb0 + a) };
                let _ = writeln!(log, "winmac_metal: compute pipeline {:#x} dxil 4000 bytes fnv 0123456789abcdef", pipeline(p, a + 1));
                let line = arm_line(pipeline(p, a + 1), &m.hash, "00000000000000aa", &code, false, &Form::parse(form).unwrap());
                let _ = writeln!(log, "\x1b[32m INFO\x1b[0m {line}\x1b[0m");
            }
            let line = arm_line(pipeline(p, 0), &m.hash, "00000000000000aa", "00000000000000aa", true, &Form::default());
            let _ = writeln!(log, "INFO {line}");
        }
        let mut frame = 1000u64;
        for r in 0..reports + 2 {
            let mut rows: BTreeMap<u64, (f64, u64)> = BTreeMap::new();
            for _ in 0..150 {
                let heat = 1.0 + 0.2 * r as f64 / reports as f64;
                let rhythm = [1.0, 1.15, 0.95, 1.3][(frame % 4) as usize];
                let hitch = if dice.unit() < 0.01 { 4.0 } else { 1.0 };
                for (p, m) in programs.iter().enumerate() {
                    let arm = turn(frame, seed(&m.hash), m.forms.len() + 1);
                    let cost = if arm == 0 { 1.0 } else { m.forms[arm - 1].1 };
                    let ms = m.ms * cost * heat * rhythm * hitch * (1.0 + noise * dice.spread()).max(0.2);
                    let row = rows.entry(pipeline(p, arm)).or_default();
                    *row = (row.0 + ms, row.1 + 1);
                }
                frame += 1;
            }
            let _ = writeln!(log, "winmac_metal: gpu times (5 s, 600 submits): compute 3000 ms in 9000 encoders (9000 dispatches), render 1500 ms in 4000 passes (90000 draws)");
            log.push_str("winmac_metal:     1.20 ms compute, 1 dispatches, first 8x8x1 groups of 8x8x1, first pipeline 0x99\n");
            for (p, (ms, calls)) in rows {
                let _ = writeln!(log, "winmac_metal:   by pipeline {p:#x}: {ms:.1} ms in {calls} encoders (0 with other pipelines too), {calls} dispatches, first 0x0x0 groups of 8x8x1");
            }
        }
        log
    }

    fn found(d: &Decision) -> BTreeMap<String, String> {
        Table::parse(&d.table).unwrap().entries.into_iter().map(|e| (e.program, e.form.to_string())).collect()
    }

    /// Real gains are found and put down to the right form, losses and small gains are left alone, all in one run with
    /// drift, rhythm and hitches many times as large as the gains.
    #[test]
    fn a_run_finds_the_programs_a_form_helps() {
        let programs = [
            made(1, 3.0, &[("same", 1.0), ("SHADER_CLEAN_PASSES=31", 0.90), ("DXIL_FAST_MATH=0", 1.10)]),
            made(2, 2.0, &[("same", 1.0), ("SHADER_CLEAN_PASSES=31", 0.96), ("DXIL_FAST_MATH=0", 0.88)]),
            made(3, 1.0, &[("same", 1.0), ("SHADER_CLEAN_PASSES=31", 1.20), ("DXIL_FAST_MATH=0", 1.0)]),
            made(4, 1.0, &[("SHADER_CLEAN_PASSES=31", 0.995), ("DXIL_FAST_MATH=0", 1.3)]),
        ];
        let d = decide(&run(&programs, 48, 0.05, &mut Dice(7)), None).unwrap();
        let found = found(&d);
        assert_eq!(found.len(), 2, "{}\n{}", d.report, d.table);
        assert_eq!(found[&programs[0].hash], "SHADER_CLEAN_PASSES=31");
        assert_eq!(found[&programs[1].hash], "DXIL_FAST_MATH=0", "the better of two");
        assert!(d.report.contains("SHADER_CLEAN_PASSES=31: faster in 2, slower in 1, no difference in 1"), "{}", d.report);
        // 0.1 * 3 + 0.04 * 2 - 0.2 * 1 + 0.005 * 1 of 7 ms.
        assert!(d.report.contains("together 2.") && d.report.contains("% less time\n"), "{}", d.report);
        assert!(d.table.starts_with("winmac-shader-forms 1\nfamily 1010\n"), "{}", d.table);
    }

    /// Programs whose forms change nothing: over many of them, and noise that is much larger than the gain asked for,
    /// hardly one is taken. (Taking whichever arm has the best median would take nearly all.)
    #[test]
    fn noise_alone_hardly_ever_makes_a_line() {
        let mut dice = Dice(1);
        let (mut taken, mut naive, mut runs) = (0, 0, 0);
        for _ in 0..5 {
            let programs: Vec<Made> = (0..40)
                .map(|n| {
                    let same: &[(&str, f64)] = &[("same", 1.0), ("SHADER_CLEAN_PASSES=31", 1.0), ("DXIL_FAST_MATH=0", 1.0), ("SHADER_OPT=0", 1.0)];
                    made(n + 1, 1.0, if n < 2 { same } else { &same[1..] })
                })
                .collect();
            let log = run(&programs, 48, 0.15, &mut dice);
            // A run that finds a program unlike itself is refused, which is as good.
            if let Ok(d) = decide(&log, None) {
                runs += 1;
                taken += found(&d).len();
                let read = Log::read(&log);
                for m in &programs {
                    let of = |own: bool, form: &str| {
                        let sum = read.reports.iter().flat_map(|r| &r.rows).filter(|(p, _)| {
                            read.arms.get(p).is_some_and(|a| a.program == m.hash && a.own == own && (own || a.form.to_string() == form))
                        });
                        let (ms, calls) = sum.fold((0.0, 0), |s, (_, r)| (s.0 + r.0, s.1 + r.1));
                        ms / calls as f64
                    };
                    naive += usize::from(FORMS.iter().any(|f| of(false, f) < of(true, "")));
                }
            }
        }
        assert!(runs >= 4, "{runs}");
        assert!(naive > runs * 25, "the test's noise is too small to say anything: {naive}");
        assert!(taken <= 1, "{taken} of {} programs", runs * 40);
    }

    /// A hundred small programs, each helped by 1.5 %, far below its own noise: none gets a line, and together they show
    /// it.
    #[test]
    fn many_small_programs_are_judged_together() {
        let programs: Vec<Made> = (0..100)
            .map(|n| {
                let forms: &[(&str, f64)] = &[("same", 1.0), ("SHADER_CLEAN_PASSES=31", 0.985), ("DXIL_FAST_MATH=0", 1.0)];
                made(n + 1, 0.1, if n < 4 { forms } else { &forms[1..] })
            })
            .collect();
        let d = decide(&run(&programs, 48, 0.15, &mut Dice(2)), None).unwrap();
        assert!(found(&d).len() <= 1, "{}", d.report);
        let line = |form: &str| d.report.lines().find(|l| l.starts_with(form)).unwrap().rsplit("together ").next().unwrap().to_owned();
        let (helps, nothing) = (line("SHADER_CLEAN_PASSES=31"), line("DXIL_FAST_MATH=0"));
        assert!(helps.starts_with("1.") && helps.ends_with("% less time"), "{helps}");
        assert!(nothing.starts_with("0.") && nothing.ends_with("(not clear)"), "{nothing}");
    }

    /// Something that moves an arm's times whatever its code: the `same` arm shows it and nothing is decided.
    #[test]
    fn a_run_where_a_program_differs_from_itself_decides_nothing() {
        let programs = [made(1, 3.0, &[("same", 0.93), ("SHADER_CLEAN_PASSES=31", 0.85)])];
        let why = decide(&run(&programs, 48, 0.05, &mut Dice(3)), None).err().unwrap();
        assert!(why.contains("differ from itself"), "{why}");
    }

    #[test]
    fn a_short_run_or_one_without_a_check_decides_nothing() {
        let programs = [made(1, 3.0, &[("same", 1.0), ("SHADER_CLEAN_PASSES=31", 0.8)])];
        assert!(decide(&run(&programs, 12, 0.02, &mut Dice(3)), None).is_err(), "a minute");
        let programs = [made(1, 3.0, &[("SHADER_CLEAN_PASSES=31", 0.8)])];
        assert!(decide(&run(&programs, 48, 0.02, &mut Dice(3)), None).is_err(), "no `same` arm");
        assert!(decide("", None).is_err());
        let programs = [made(1, 3.0, &[("same", 1.0)])];
        let coarse = run(&programs, 48, 0.02, &mut Dice(3)).replace(".0 ms in", " ms in");
        assert!(decide(&coarse, None).err().unwrap().contains("tenths"), "whole milliseconds");
    }

    /// A second run over a table: programs it did not try keep their lines, one it improves gets the new form, and one
    /// that is best as the run gives every program loses its line.
    #[test]
    fn a_later_run_builds_on_the_table_before() {
        let programs = [
            made(1, 3.0, &[("same", 1.0), ("SHADER_CLEAN_PASSES=31", 0.8)]),
            made(2, 3.0, &[("SHADER_CLEAN_PASSES=223", 0.8)]),
        ];
        // The second program's arm is the code the run makes without a table; the table had given it another.
        let log = run(&programs, 48, 0.02, &mut Dice(5)).replace("made=00000000000000b0", "made=00000000000000aa").replacen(
            &format!("{} base=00000000000000aa made=00000000000000aa own same", programs[1].hash),
            &format!("{} base=00000000000000aa made=00000000000000cc own SHADER_CLEAN_PASSES=1", programs[1].hash),
            1,
        );
        let line = |hash: &str, form: &str| format!("{hash} base=00000000000000aa made=00000000000000cc {form}\n");
        let other = "0000000000000001";
        let before = format!(
            "winmac-shader-forms 1\nfamily 1010\n{}{}",
            line(other, "SHADER_OPT=0"),
            line(&programs[1].hash, "SHADER_CLEAN_PASSES=1")
        );
        let found = found(&decide(&log, Some(&before)).unwrap());
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[other], "SHADER_OPT=0");
        assert_eq!(found[&programs[0].hash], "SHADER_CLEAN_PASSES=31");
        assert!(decide(&log, Some(&before.replace("1010", "1009"))).is_err(), "another family's table");
    }

    /// A pipeline released and another made at its address: the later one's times are not the arm's.
    #[test]
    fn an_address_used_again_is_not_the_arm() {
        let programs = [made(1, 3.0, &[("same", 1.0), ("SHADER_CLEAN_PASSES=31", 0.8)])];
        let log = run(&programs, 48, 0.02, &mut Dice(5));
        let at = log.find("winmac_metal: gpu times").unwrap();
        let mut again = log.clone();
        again.insert_str(at, "winmac_metal: compute pipeline 0x100000200 dxil 4000 bytes fnv 0123456789abcdef\n");
        assert_eq!(found(&decide(&log, None).unwrap()).len(), 1);
        assert_eq!(found(&decide(&again, None).unwrap()).len(), 0);
    }

    #[test]
    fn a_plan_takes_the_costliest_compute_programs() {
        let mut log = String::new();
        for (p, hash) in [(0x100, "aaaaaaaaaaaaaaaa"), (0x200, "bbbbbbbbbbbbbbbb"), (0x300, "cccccccccccccccc")] {
            let _ = writeln!(log, "INFO metal: compute pipeline made handle={p:#x} shaders=[compute {hash}] threads=[8, 8, 1]");
        }
        for _ in 0..5 {
            log.push_str("winmac_metal: gpu times (5 s, 600 submits): compute 3000 ms in 9000 encoders (9000 dispatches), render 2000 ms in 4000 passes (90000 draws)\n");
            for (p, ms, mixed) in [(0x100, 40.0, 0), (0x200, 900.5, 0), (0x300, 2.0, 0), (0x100, 999.0, 5), (0x999, 500.0, 0)] {
                let _ = writeln!(log, "winmac_metal:   by pipeline {p:#x}: {ms:.1} ms in 150 encoders ({mixed} with other pipelines too), 150 dispatches, first 1x1x1 groups of 8x8x1");
            }
        }
        let (file, report) = plan(&log, 40, &[]).unwrap();
        let trial = Trial::parse(&file).unwrap();
        let programs: Vec<&str> = trial.0.iter().map(|t| t.0.as_str()).collect();
        assert_eq!(programs, ["bbbbbbbbbbbbbbbb", "aaaaaaaaaaaaaaaa"], "a mixed encoder's time is nobody's, and 0.04 % is too little");
        assert_eq!(trial.0[0].1.len(), FORMS.len() + 1);
        assert!(trial.0[0].1[0].is_same());
        assert!(report.starts_with("2 compute programs take 18.8 % "), "{report}");
        let one = plan(&log, 1, &["SHADER_OPT=0".to_owned()]).unwrap().0;
        assert_eq!(Trial::parse(&one).unwrap().0, [("bbbbbbbbbbbbbbbb".to_owned(), vec![Form::default(), Form::parse("SHADER_OPT=0").unwrap()])]);
        assert!(plan(&log, 40, &["DXIL_FAST_MATH=1".to_owned()]).is_err());
        assert!(plan("", 40, &[]).is_err());
    }

    #[test]
    fn the_chance_of_heads() {
        assert!((chance(10, 10) - 1.0 / 1024.0).abs() < 1e-12);
        assert!((chance(10, 9) - 11.0 / 1024.0).abs() < 1e-12);
        assert!((chance(25, 0) - 1.0).abs() < 1e-9);
        assert!((chance(200, 100) - 0.528).abs() < 0.001);
    }

    /// The bridge still says its times in the words read here.
    #[test]
    fn the_bridge_writes_what_is_read_here() {
        let bridge = include_str!("../../../tools/macos/metal-bridge.sh");
        for words in [
            r#""winmac_metal: gpu times (5 s, %llu submits): compute %.0f ms in %llu encoders (%llu dispatches), render %.0f ms in %llu passes (%llu draws)\n""#,
            r#""winmac_metal:   by pipeline %#llx: %.*f ms in %llu encoders (%llu with other pipelines too), %llu dispatches, first"#,
            r#""winmac_metal: compute pipeline %#llx dxil %llu bytes fnv %016llx\n""#,
        ] {
            assert!(bridge.contains(words), "metal-bridge.sh no longer has {words}: change `Log::read` with it");
        }
    }
}
