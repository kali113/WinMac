//! mac: another translation for one compute program (`WINMAC_SHADER_FORMS=<file>`), where that one was timed as faster
//! on this family of Apple GPUs. Off when unset: nothing is read and every program is translated as before.
//!
//! The translator's switches (`crate::mac_switches`) hold for every program alike, though one that helps most programs
//! can make another slower (more values kept alive at once, and the GPU's compiler spills them to memory). A *form* is
//! a set of those switches with other values, for one program: `SHADER_CLEAN_PASSES=31 DXIL_FAST_MATH=0`.
//!
//! A form never makes a program less exact than the run it is in ([`Switch::exact`]): switches whose two sides give the
//! same results may go either way, and one that relaxes results may only be turned off, where the run has it on.
//!
//! The file (`winmac tune-shaders` makes one) has one program a line: its hash, as the log
//! gives it, what its translation was with and without the form when it was timed, and the form. A line counts only while
//! both translations are still those: after a change of the translator that touches the program, the timing says nothing
//! about the new code, and the program is translated as without the file.
//!
//! The rules are plain Rust over text and [`Options`], so their tests run on any host. The hook is in
//! `crate::pipeline`, not in `crate::shader_cache`, whose text is part of every cache key.

#![cfg_attr(not(windows), allow(dead_code))]

use winmac_shader::emit::Options;

/// First line of a table.
const TABLE: &str = "winmac-shader-forms 1";
/// Lines read from a file at the most (the title has some 10,000 compute programs, and a table names its costly ones).
const MOST: usize = 4096;

/// One translator switch a form may set.
pub(crate) struct Switch {
    /// Its name without `WINMAC_`.
    pub(crate) name: &'static str,
    /// Whether both sides give the same results, bit for bit, by the translator's own account
    /// (`winmac_shader::emit::Options`). Otherwise only 0 may be asked for, the plainer side.
    pub(crate) exact: bool,
    /// The values it takes besides 0.
    values: Values,
    get: fn(&Options) -> u32,
    set: fn(&mut Options, u32),
}

/// The values a switch takes besides 0.
enum Values {
    Only(u32),
    /// Any set of these bits.
    Bits(u32),
}

/// The switches a form may set, in the order a form is written.
pub(crate) const SWITCHES: &[Switch] = &[
    // Every clean-up pass is exact, in any choice of them. All there are, with the two that run only when named.
    Switch {
        name: "SHADER_CLEAN_PASSES",
        exact: true,
        values: Values::Bits(255 | winmac_shader::emit::clean::RANGE),
        get: |o| o.shader_clean,
        set: |o, v| o.shader_clean = v,
    },
    // One read of four dwords: the notes do not say that it is the same at the end of a buffer.
    Switch {
        name: "SHADER_OPT",
        exact: false,
        values: Values::Only(64),
        get: |o| if o.wide_loads { 64 } else { 0 },
        set: |o, v| o.wide_loads = v != 0,
    },
    Switch {
        name: "FAST_MATH",
        exact: true,
        values: Values::Only(1),
        get: |o| u32::from(o.fast_math),
        set: |o, v| o.fast_math = v != 0,
    },
    Switch {
        name: "FAST_FLUSH",
        exact: true,
        values: Values::Only(1),
        get: |o| u32::from(o.fast_flush),
        set: |o, v| o.fast_flush = v != 0,
    },
    Switch {
        name: "F16_LEAN",
        exact: true,
        values: Values::Only(1),
        get: |o| u32::from(o.f16_lean),
        set: |o, v| o.f16_lean = v != 0,
    },
    Switch {
        name: "HALVES_FAST_FIRST",
        exact: true,
        values: Values::Only(1),
        get: |o| u32::from(o.halves_fast_first),
        set: |o, v| o.halves_fast_first = v != 0,
    },
    Switch {
        name: "TEXTURE_WIDTH_WATERFALL",
        exact: true,
        values: Values::Only(1),
        get: |o| u32::from(o.texture_width_waterfall),
        set: |o, v| o.texture_width_waterfall = v != 0,
    },
    Switch {
        name: "GUARDED_TEXTURE_WATERFALL",
        exact: true,
        values: Values::Only(1),
        get: |o| u32::from(o.guarded_texture_waterfall),
        set: |o, v| o.guarded_texture_waterfall = v != 0,
    },
    Switch {
        name: "LDS_BOUNDS_ELISION",
        exact: true,
        values: Values::Only(1),
        get: |o| u32::from(o.lds_bounds_elision),
        set: |o, v| o.lds_bounds_elision = v != 0,
    },
    Switch {
        name: "WAVE64_BALLOT_REUSE",
        exact: true,
        values: Values::Only(1),
        get: |o| u32::from(o.wave64_ballot_reuse),
        set: |o, v| o.wave64_ballot_reuse = v != 0,
    },
    Switch {
        name: "HALVES_GROUP_SKIP",
        exact: false,
        values: Values::Only(1),
        get: |o| u32::from(o.halves_group_skip),
        set: |o, v| o.halves_group_skip = v != 0,
    },
    Switch {
        name: "DXIL_FAST_MATH",
        exact: false,
        values: Values::Only(1),
        get: |o| u32::from(o.dxil_fast_math),
        set: |o, v| o.dxil_fast_math = v != 0,
    },
    Switch {
        name: "FAST_MINMAX",
        exact: false,
        values: Values::Only(1),
        get: |o| u32::from(o.fast_minmax),
        set: |o, v| o.fast_minmax = v != 0,
    },
    Switch {
        name: "FAST_LEGACY_MUL",
        exact: false,
        values: Values::Only(1),
        get: |o| u32::from(o.fast_legacy_mul),
        set: |o, v| o.fast_legacy_mul = v != 0,
    },
    Switch {
        name: "NATIVE_F16",
        exact: false,
        values: Values::Only(1),
        get: |o| u32::from(o.native_f16),
        set: |o, v| o.native_f16 = v != 0,
    },
    Switch {
        name: "F16_HOST",
        exact: false,
        values: Values::Only(1),
        get: |o| u32::from(o.f16_host),
        set: |o, v| o.f16_host = v != 0,
    },
];

/// A set of switches with their values, each once, in [`SWITCHES`]' order. Empty: the program as the run has it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Form(Vec<(usize, u32)>);

impl Form {
    /// `NAME=value` parts between spaces; `WINMAC_` before a name may be left out. `same` is the empty form.
    pub(crate) fn parse(text: &str) -> Result<Form, String> {
        let mut parts = Vec::new();
        if text.trim() == "same" {
            return Ok(Form(parts));
        }
        for part in text.split_whitespace() {
            let (name, value) = part.split_once('=').ok_or_else(|| format!("`{part}` is not NAME=value"))?;
            let name = name.strip_prefix("WINMAC_").unwrap_or(name);
            let at = SWITCHES
                .iter()
                .position(|s| s.name == name)
                .ok_or_else(|| format!("{name} is not a switch a form may set"))?;
            let value: u32 = value.parse().map_err(|_| format!("`{part}`: not a number"))?;
            let known = match SWITCHES[at].values {
                Values::Only(on) => value == 0 || value == on,
                Values::Bits(all) => value & !all == 0,
            };
            if !known {
                return Err(format!("`{part}`: not a value of {name}"));
            }
            if value != 0 && !SWITCHES[at].exact {
                return Err(format!("`{part}`: {name} may change results, so a form may only turn it off"));
            }
            if parts.iter().any(|&(other, _)| other == at) {
                return Err(format!("{name} twice"));
            }
            parts.push((at, value));
        }
        if parts.is_empty() {
            return Err("no switches".to_owned());
        }
        parts.sort_unstable();
        Ok(Form(parts))
    }

    /// The options `base` with this form over them, or `None` where they are the same.
    pub(crate) fn over(&self, base: &Options) -> Option<Options> {
        let mut made = *base;
        for &(at, value) in &self.0 {
            let s = &SWITCHES[at];
            if (s.get)(&made) != value {
                (s.set)(&mut made, value);
            }
        }
        (made != *base).then_some(made)
    }

    /// This form with `later`'s switches over it.
    pub(crate) fn with(&self, later: &Form) -> Form {
        let mut parts: Vec<_> = self.0.iter().copied().filter(|(at, _)| later.0.iter().all(|(l, _)| l != at)).collect();
        parts.extend(&later.0);
        parts.sort_unstable();
        Form(parts)
    }

    pub(crate) fn is_same(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Display for Form {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_empty() {
            return f.write_str("same");
        }
        for (n, &(at, value)) in self.0.iter().enumerate() {
            write!(f, "{}{}={value}", if n == 0 { "" } else { " " }, SWITCHES[at].name)?;
        }
        Ok(())
    }
}

/// A program's hash as the log gives it: 16 hex digits, in lower case.
pub(crate) fn program(text: &str) -> Option<String> {
    (text.len() == 16 && text.bytes().all(|b| b.is_ascii_hexdigit())).then(|| text.to_ascii_lowercase())
}

/// What tells two translations apart in a table: the first 8 bytes of the BLAKE3 of the translated container.
pub(crate) fn code(dxil: &[u8]) -> String {
    blake3::hash(dxil).to_hex()[..16].to_owned()
}

/// One program's line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) program: String,
    /// [`code`] of its translation as the run made it without the table, and with the form, when it was timed.
    pub(crate) base: String,
    pub(crate) made: String,
    pub(crate) form: Form,
}

/// The programs with a form of their own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Table {
    /// The Apple GPU family it was timed on (1007 is M1, 1010 is M5).
    pub(crate) family: u32,
    /// Sorted by program, each once.
    pub(crate) entries: Vec<Entry>,
}

/// The lines of `text` with something in them, without what follows a `#`; by number.
pub(crate) fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.lines()
        .enumerate()
        .map(|(n, l)| (n + 1, l.split('#').next().unwrap_or("").trim()))
        .filter(|(_, l)| !l.is_empty())
}

impl Table {
    /// Reads a table. Anything that does not read refuses the whole file: a table is made by a program, so a line that
    /// is off means a damaged file or one of another version.
    pub(crate) fn parse(text: &str) -> Result<Table, String> {
        let mut lines = lines(text);
        if lines.next().map(|(_, l)| l) != Some(TABLE) {
            return Err(format!("does not begin with `{TABLE}`"));
        }
        let family = lines
            .next()
            .and_then(|(_, l)| l.strip_prefix("family ")?.trim().parse().ok())
            .filter(|f| (1001..2000).contains(f))
            .ok_or("no `family <number>` on its second line")?;
        let mut entries: Vec<Entry> = Vec::new();
        for (n, line) in lines {
            let mut words = line.splitn(4, char::is_whitespace);
            let mut hash = |prefix: &str| words.next().and_then(|w| program(w.strip_prefix(prefix)?));
            let (Some(program), Some(base), Some(made)) = (hash(""), hash("base="), hash("made=")) else {
                return Err(format!("line {n}: not `<program> base=<code> made=<code> <switches>`"));
            };
            let form = Form::parse(words.next().unwrap_or("")).map_err(|e| format!("line {n}: {e}"))?;
            if form.is_same() || base == made {
                return Err(format!("line {n}: a form that changes nothing"));
            }
            entries.push(Entry { program, base, made, form });
            if entries.len() > MOST {
                return Err(format!("more than {MOST} programs"));
            }
        }
        entries.sort_by(|a, b| a.program.cmp(&b.program));
        if let Some(twice) = entries.windows(2).find(|w| w[0].program == w[1].program) {
            return Err(format!("{} twice", twice[0].program));
        }
        Ok(Table { family, entries })
    }

    /// The table as a file. `note` says something about a program, after a `#`.
    pub(crate) fn write(&self, note: impl Fn(&Entry) -> String) -> String {
        let mut out = format!("{TABLE}\nfamily {}\n", self.family);
        for e in &self.entries {
            let note = note(e);
            let note = if note.is_empty() { note } else { format!("  # {}", note.replace(['\n', '\r'], " ")) };
            out.push_str(&format!("{} base={} made={} {}{note}\n", e.program, e.base, e.made, e.form));
        }
        out
    }

    pub(crate) fn get(&self, program: &str) -> Option<&Entry> {
        self.entries.binary_search_by(|e| e.program.as_str().cmp(program)).ok().map(|at| &self.entries[at])
    }
}

/// Whether a table for `family` holds on a Mac whose family is `here` (the launcher's `WINMAC_APPLE_FAMILY`).
fn holds(family: u32, here: Option<&str>) -> Result<(), String> {
    match here.map(str::trim).and_then(|h| h.parse::<u32>().ok()).filter(|&h| h != 0) {
        None => Err("this Mac's GPU family is not known (WINMAC_APPLE_FAMILY)".to_owned()),
        Some(h) if h != family => Err(format!("it was made on Apple GPU family {family}, and this Mac's is {h}")),
        Some(_) => Ok(()),
    }
}

/// The file a switch names, a macOS or a `Z:\` path (shaders are prepared outside Wine), and its text; `None` when the
/// switch is unset.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn named_file(switch: &str) -> Option<(String, Result<String, String>)> {
    let file = std::env::var(switch).ok().filter(|f| !matches!(f.trim(), "" | "0"))?;
    let text = crate::read_file(&winmac_core::normalize_host_path(file.trim().into()))
        .map_err(|e| e.to_string())
        .and_then(|bytes| String::from_utf8(bytes).map_err(|_| "not text".to_owned()));
    Some((file, text))
}

/// The table of this run, read once; `None` when the switch is unset or the file does not hold here (said once).
#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn table() -> Option<&'static Table> {
    static LOADED: std::sync::OnceLock<Option<Table>> = std::sync::OnceLock::new();
    LOADED
        .get_or_init(|| {
            let (file, text) = named_file("WINMAC_SHADER_FORMS")?;
            if !crate::metal::on() {
                tracing::warn!("WINMAC_SHADER_FORMS does nothing without WINMAC_GPU=metal");
                return None;
            }
            let read = text
                .and_then(|text| Table::parse(&text))
                .and_then(|t| holds(t.family, std::env::var("WINMAC_APPLE_FAMILY").ok().as_deref()).map(|()| t));
            match read {
                Ok(t) => {
                    tracing::info!(programs = t.entries.len(), family = t.family, "WINMAC_SHADER_FORMS: these compute programs are translated in the form timed as fastest");
                    Some(t)
                }
                Err(why) => {
                    tracing::warn!(file = %file, "WINMAC_SHADER_FORMS: the file is not used: {why}");
                    None
                }
            }
        })
        .as_ref()
}

/// What this run's table adds to the keys of a warm-up and of the pre-built pipelines: its text; `None` without one.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn key() -> Option<[u8; 32]> {
    table().map(|t| *blake3::hash(t.write(|_| String::new()).as_bytes()).as_bytes())
}

/// The translation of `program` a table's `entry` asks for: `made` with its form where that and the translation without
/// it, `base`, are both what was timed; otherwise why not.
pub(crate) fn still_holds(entry: &Entry, base: &[u8], made: &[u8]) -> Result<(), &'static str> {
    if code(base) != entry.base {
        return Err("its translation is no longer the one the form was timed against");
    }
    if code(made) != entry.made {
        return Err("the form's translation is no longer the one that was timed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "0123456789abcdef";
    const B: &str = "fedcba9876543210";

    /// Every switch a form may set, on.
    fn run() -> Options {
        Options {
            shader_clean: 223,
            wide_loads: true,
            fast_math: true,
            fast_flush: true,
            f16_lean: true,
            halves_fast_first: true,
            texture_width_waterfall: true,
            guarded_texture_waterfall: true,
            lds_bounds_elision: true,
            wave64_ballot_reuse: true,
            halves_group_skip: true,
            dxil_fast_math: true,
            fast_minmax: true,
            fast_legacy_mul: true,
            native_f16: true,
            f16_host: true,
            ..Options::default()
        }
    }

    #[test]
    fn a_form_reads_in_any_order_and_writes_in_one() {
        let form = Form::parse(" WINMAC_DXIL_FAST_MATH=0   SHADER_CLEAN_PASSES=31 ").unwrap();
        assert_eq!(form.to_string(), "SHADER_CLEAN_PASSES=31 DXIL_FAST_MATH=0");
        assert_eq!(Form::parse(&form.to_string()), Ok(form));
        assert_eq!(Form::parse("same").unwrap().to_string(), "same");
    }

    #[test]
    fn a_form_that_does_not_read_is_refused() {
        for bad in [
            "",
            "SHADER_CLEAN_PASSES",
            "SHADER_CLEAN_PASSES=",
            "SHADER_CLEAN_PASSES=256",
            "SHADER_CLEAN_PASSES=-1",
            "SHADER_OPT=1",
            "FAST_MATH=2",
            "FAST_MATH=1 FAST_MATH=0",
            "RAY_STRICT=0",
            "NAN_BITS=0",
        ] {
            assert!(Form::parse(bad).is_err(), "{bad:?}");
        }
    }

    /// What relaxes results can only be turned off, so no form makes a program less exact than its run.
    #[test]
    fn a_form_cannot_turn_on_what_relaxes_results() {
        for s in SWITCHES {
            let on = match s.values {
                Values::Only(v) | Values::Bits(v) => v,
            };
            assert_eq!(Form::parse(&format!("{}={on}", s.name)).is_ok(), s.exact, "{}", s.name);
            assert!(Form::parse(&format!("{}=0", s.name)).is_ok(), "{}", s.name);
        }
        let exact = Options::default();
        for s in SWITCHES.iter().filter(|s| !s.exact) {
            assert_eq!(Form::parse(&format!("{}=0", s.name)).unwrap().over(&exact), None, "{}", s.name);
        }
    }

    /// Each switch reaches the option it names and no other, and a value the run already has changes nothing.
    #[test]
    fn each_switch_sets_its_own_option() {
        let base = run();
        for (at, s) in SWITCHES.iter().enumerate() {
            let made = Form(vec![(at, 0)]).over(&base).unwrap_or_else(|| panic!("{}", s.name));
            assert_eq!((s.get)(&made), 0, "{}", s.name);
            for other in SWITCHES.iter().filter(|o| o.name != s.name) {
                assert_eq!((other.get)(&made), (other.get)(&base), "{} changed {}", s.name, other.name);
            }
            let mut back = made;
            (s.set)(&mut back, (s.get)(&base));
            assert_eq!(back, base, "{} changed something else", s.name);
            assert_eq!(Form(vec![(at, (s.get)(&base))]).over(&base), None, "{}", s.name);
        }
        assert_eq!(Form::default().over(&base), None);
    }

    #[test]
    fn a_later_form_goes_over_an_earlier_one() {
        let first = Form::parse("SHADER_CLEAN_PASSES=31 SHADER_OPT=0").unwrap();
        let later = Form::parse("SHADER_CLEAN_PASSES=95 DXIL_FAST_MATH=0").unwrap();
        assert_eq!(first.with(&later).to_string(), "SHADER_CLEAN_PASSES=95 SHADER_OPT=0 DXIL_FAST_MATH=0");
        assert_eq!(first.with(&Form::default()), first);
        assert_eq!(Form::default().with(&later), later);
    }

    fn sample() -> Table {
        let entry = |program: &str, form: &str| Entry {
            program: program.to_owned(),
            base: "00000000000000aa".to_owned(),
            made: "00000000000000bb".to_owned(),
            form: Form::parse(form).unwrap(),
        };
        Table { family: 1010, entries: vec![entry(A, "SHADER_CLEAN_PASSES=31"), entry(B, "SHADER_OPT=0 DXIL_FAST_MATH=0")] }
    }

    #[test]
    fn a_table_comes_back_as_written() {
        let table = sample();
        let text = table.write(|e| if e.program == A { "7 % less\nof 2".to_owned() } else { String::new() });
        assert_eq!(text.lines().count(), 4, "{text}");
        assert_eq!(Table::parse(&text), Ok(table.clone()));
        assert_eq!(Table::parse(&text.replace('\n', "\r\n")), Ok(table.clone()), "saved by an editor on Windows");
        assert_eq!(table.get(B).unwrap().form.to_string(), "SHADER_OPT=0 DXIL_FAST_MATH=0");
        assert!(table.get("0000000000000000").is_none());
        assert_eq!(Table::parse("winmac-shader-forms 1\nfamily 1009\n").unwrap().entries, []);
    }

    #[test]
    fn a_table_with_anything_off_is_refused_whole() {
        let good = sample().write(|_| String::new());
        for (what, bad) in [
            ("empty", String::new()),
            ("another version", good.replace("forms 1", "forms 2")),
            ("no family", good.replace("family 1010\n", "")),
            ("no such family", good.replace("1010", "7")),
            ("a short hash", good.replace(A, "0123")),
            ("a program twice", good.replace(B, A)),
            ("no base", good.replace("base=", "")),
            ("an unknown switch", good.replace("SHADER_OPT", "SHADER_HOPE")),
            ("a form that relaxes", good.replace("DXIL_FAST_MATH=0", "DXIL_FAST_MATH=1")),
            ("no change", good.replace("00bb", "00aa")),
            ("cut off", good[..good.len() - 40].to_owned()),
        ] {
            assert!(Table::parse(&bad).is_err(), "{what}: {bad}");
        }
    }

    #[test]
    fn a_table_holds_on_its_own_family_only() {
        assert!(holds(1010, Some("1010")).is_ok() && holds(1010, Some(" 1010 ")).is_ok());
        for other in [None, Some(""), Some("0"), Some("1009"), Some("M5")] {
            assert!(holds(1010, other).is_err(), "{other:?}");
        }
    }

    #[test]
    fn an_entry_ends_when_either_translation_changes() {
        let (base, made) = (b"as the run makes it".as_slice(), b"the form".as_slice());
        let entry = Entry { program: A.to_owned(), base: code(base), made: code(made), form: Form::parse("SHADER_OPT=0").unwrap() };
        assert_eq!(still_holds(&entry, base, made), Ok(()));
        assert!(still_holds(&entry, b"another", made).is_err());
        assert!(still_holds(&entry, base, b"another").is_err());
    }
}
