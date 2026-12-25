//! mac: several forms of a compute program in one run, a frame each (`WINMAC_SHADER_TRIAL=<file>`), so that the GPU
//! times of the same run say which is faster (`crate::shader_forms`). For a tuning run only: off
//! when unset.
//!
//! `WINMAC_AB` cannot flip a switch of the translator, because its two sides are different programs, so such switches
//! were compared between launches, where two runs of the same thing differ by more than one program ever gains. Here
//! each form is a pipeline of its own beside the program's own (an *arm*), and a dispatch takes the arm whose turn the
//! frame is. The bridge's times go by pipeline (`WINMAC_METAL_GPU_TIMES=2`), so each arm has its own in every report,
//! from the same seconds, the same view and the same heat.
//!
//! The file (`winmac tune-shaders plan` makes one) has one line for each arm, the program's hash and the form. `same` is
//! the program as it is, a second time: what that arm seems to gain is what the measurement is worth.

#![cfg_attr(not(windows), allow(dead_code))]

use crate::shader_forms::{Form, lines, program};

/// First line of the file.
const TRIAL: &str = "winmac-shader-trial 1";
/// Arms of a program at the most, besides its own: each takes its share of the frames.
pub(crate) const MOST_ARMS: usize = 6;
/// Arms in a file at the most. Each is one more pipeline to compile.
const MOST: usize = 1024;

/// The arms asked for: programs in the file's order, each with its forms.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Trial(pub(crate) Vec<(String, Vec<Form>)>);

impl Trial {
    pub(crate) fn parse(text: &str) -> Result<Trial, String> {
        let mut lines = lines(text);
        if lines.next().map(|(_, l)| l) != Some(TRIAL) {
            return Err(format!("does not begin with `{TRIAL}`"));
        }
        let mut out: Vec<(String, Vec<Form>)> = Vec::new();
        for (n, line) in lines {
            if n > MOST * 4 {
                return Err("too long".to_owned());
            }
            let (hash, form) = line.split_once(char::is_whitespace).ok_or_else(|| format!("line {n}: no form"))?;
            let hash = program(hash).ok_or_else(|| format!("line {n}: `{hash}` is not a program's 16 hex digits"))?;
            let form = Form::parse(form).map_err(|e| format!("line {n}: {e}"))?;
            let at = out.iter().position(|(p, _)| *p == hash).unwrap_or_else(|| {
                out.push((hash, Vec::new()));
                out.len() - 1
            });
            let forms = &mut out[at].1;
            if forms.contains(&form) {
                return Err(format!("line {n}: the same arm twice"));
            }
            if forms.len() == MOST_ARMS {
                return Err(format!("line {n}: more than {MOST_ARMS} forms of one program"));
            }
            forms.push(form);
        }
        if out.iter().map(|(_, f)| f.len()).sum::<usize>() > MOST {
            return Err(format!("more than {MOST} arms"));
        }
        Ok(Trial(out))
    }

    pub(crate) fn write(&self) -> String {
        let mut out = format!("{TRIAL}\n");
        for (program, forms) in &self.0 {
            for form in forms {
                out.push_str(&format!("{program} {form}\n"));
            }
        }
        out
    }

    pub(crate) fn get(&self, program: &str) -> Option<&[Form]> {
        self.0.iter().find(|(p, _)| p == program).map(|(_, f)| f.as_slice())
    }
}

/// The arm whose turn frame `frame` is, of `arms`, for the program `seed` stands for.
///
/// The frames go by in blocks of `arms`, and in each block every arm has one turn, in an order shuffled for the block
/// and the program. So a slow drift (heat, a view that changes) falls on all arms alike, work the title does every
/// second or fourth frame does not always meet the same arm, and two programs do not change arms together, which would
/// let one's form show in the other's times.
pub(crate) fn turn(frame: u64, seed: u64, arms: usize) -> usize {
    if arms < 2 {
        return 0;
    }
    let n = arms as u64;
    let (block, at) = (frame / n, (frame % n) as usize);
    // splitmix64, from the block and the program.
    let mut state = seed ^ block.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut next = || {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let mut order: [u8; MOST_ARMS + 1] = std::array::from_fn(|i| i as u8);
    let arms = arms.min(order.len());
    for i in (1..arms).rev() {
        order.swap(i, (next() % (i as u64 + 1)) as usize);
    }
    usize::from(order[at.min(arms - 1)])
}

/// What a program's hash is for [`turn`].
pub(crate) fn seed(program: &str) -> u64 {
    u64::from_str_radix(program, 16).unwrap_or(0)
}

/// How an arm is said in the log: its pipeline, the program, [`crate::shader_forms::code`]
/// of the program as the run makes it without a table and of this arm, whether it is the program's own pipeline
/// (`own`) or one beside it (`arm`), and its form over the run's switches.
pub(crate) fn arm_line(handle: u64, program: &str, base: &str, made: &str, own: bool, form: &Form) -> String {
    format!("{ARM}{handle:#x} of {program} base={base} made={made} {} {form}", if own { "own" } else { "arm" })
}

/// What an [`arm_line`] begins with.
pub(crate) const ARM: &str = "shader trial: pipeline ";

/// The arms of this run, read once.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn trial() -> Option<&'static Trial> {
    static LOADED: std::sync::OnceLock<Option<Trial>> = std::sync::OnceLock::new();
    LOADED
        .get_or_init(|| {
            let (file, text) = crate::shader_forms::named_file("WINMAC_SHADER_TRIAL")?;
            // Shaders are prepared ahead of a run without the arms.
            if !crate::metal::on() || crate::pipeline::prebuild_mode() {
                return None;
            }
            match text.and_then(|text| Trial::parse(&text)) {
                Ok(t) => {
                    let split = std::env::var("WINMAC_METAL_GPU_TIMES").ok().and_then(|v| v.trim().parse::<u32>().ok());
                    if split.is_none_or(|v| v < 2) {
                        tracing::warn!("WINMAC_SHADER_TRIAL without WINMAC_METAL_GPU_TIMES=2: nothing times the arms");
                    }
                    // The family is what the table made of this run is for.
                    let family = std::env::var("WINMAC_APPLE_FAMILY").unwrap_or_default();
                    tracing::info!("shader trial: {} programs on Apple GPU family {}; the arms take turns frame by frame", t.0.len(), if family.is_empty() { "0" } else { &family });
                    Some(t)
                }
                Err(why) => {
                    tracing::warn!(file = %file, "WINMAC_SHADER_TRIAL: the file is not used: {why}");
                    None
                }
            }
        })
        .as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "0123456789abcdef";
    const B: &str = "fedcba9876543210";

    #[test]
    fn a_trial_comes_back_as_written() {
        let form = |f| Form::parse(f).unwrap();
        let trial = Trial(vec![
            (A.to_owned(), vec![form("same"), form("SHADER_CLEAN_PASSES=31")]),
            (B.to_owned(), vec![form("SHADER_OPT=0 DXIL_FAST_MATH=0")]),
        ]);
        assert_eq!(Trial::parse(&trial.write()), Ok(trial.clone()));
        assert_eq!(trial.get(B), Some([form("SHADER_OPT=0 DXIL_FAST_MATH=0")].as_slice()));
        assert_eq!(trial.get("0000000000000000"), None);
        // Lines of one program need not be together.
        let apart = format!("{TRIAL}\n{A} same # as it is\n\n{B} SHADER_OPT=0\n{} SHADER_CLEAN_PASSES=31\n", A.to_uppercase());
        assert_eq!(Trial::parse(&apart).unwrap().get(A).map(<[Form]>::len), Some(2));
    }

    #[test]
    fn a_trial_with_anything_off_is_refused() {
        for bad in [
            String::new(),
            format!("{A} same"),
            format!("{TRIAL}\n{A}"),
            format!("{TRIAL}\n0123 same"),
            format!("{TRIAL}\n{A} DXIL_FAST_MATH=1"),
            format!("{TRIAL}\n{A} same\n{A} same"),
            format!("{TRIAL}\n{}", (0..=MOST_ARMS).map(|n| format!("{A} SHADER_CLEAN_PASSES={n}\n")).collect::<String>()),
        ] {
            assert!(Trial::parse(&bad).is_err(), "{bad:?}");
        }
    }

    /// In every block of frames each arm has one turn, so over whole blocks all have the same share.
    #[test]
    fn every_arm_has_one_turn_in_each_block() {
        for arms in 2..=MOST_ARMS + 1 {
            for block in 0..500u64 {
                let mut turns: Vec<usize> =
                    (0..arms as u64).map(|i| turn(block * arms as u64 + i, seed(A), arms)).collect();
                turns.sort_unstable();
                assert_eq!(turns, (0..arms).collect::<Vec<_>>());
            }
        }
        assert_eq!(turn(7, seed(A), 1), 0);
        assert_eq!(turn(7, seed(A), 0), 0);
    }

    /// Work the title does every second, third, fourth or eighth frame meets each arm about as often.
    #[test]
    fn no_arm_keeps_step_with_a_rhythm_of_the_title() {
        for arms in 2..=MOST_ARMS + 1 {
            for every in [2u64, 3, 4, 8] {
                for phase in 0..every {
                    let mut met = vec![0u32; arms];
                    let frames = 20_000u64;
                    (0..frames).map(|k| k * every + phase).for_each(|f| met[turn(f, seed(A), arms)] += 1);
                    let fair = frames as f64 / arms as f64;
                    for m in met {
                        assert!((f64::from(m) / fair - 1.0).abs() < 0.06, "{arms} arms, every {every}: {m} of {fair}");
                    }
                }
            }
        }
    }

    /// Two programs with as many arms each change them independently.
    #[test]
    fn two_programs_do_not_change_arms_together() {
        let frames = 40_000u64;
        let both = (0..frames).filter(|&f| turn(f, seed(A), 2) == turn(f, seed(B), 2)).count() as f64;
        assert!((both / frames as f64 - 0.5).abs() < 0.02, "{both}");
    }
}
