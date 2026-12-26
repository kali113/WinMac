//! mac: the translation of a compute program that has a form of its own (`WINMAC_SHADER_FORMS`,
//! `crate::shader_forms`), and in a tuning run its other forms beside it (`WINMAC_SHADER_TRIAL`,
//! `crate::shader_trial`).

use winmac_shader::emit::{HostShader, Options};

use super::{Shader, Translated, ray_clean_options, translate as plain};
use crate::metal::{ComputePipeline, Handle, Metal};
use crate::shader_forms::{Form, code};

/// A program's other forms in a tuning run.
pub(super) struct Arms {
    /// [`code`] of the program as the run makes it without a table.
    base: String,
    /// The form the program itself has now (from a table; `same` without one), and its [`code`].
    own: (Form, String),
    others: Vec<(Form, HostShader)>,
}

/// The translation of `shader` from its `container`, and whether it came from the cache: as `options` (else the run)
/// say, or in the program's own form where `WINMAC_SHADER_FORMS` has one that still holds. Makes its other forms where
/// `WINMAC_SHADER_TRIAL` asks for some.
pub(super) fn translate(shader: &Shader, container: &[u8], options: Option<Options>) -> (Result<Translated, String>, bool) {
    let hash = shader.hash.as_str();
    // The acceleration-structure builder's own forms, and a program that gets a replacement, have no others.
    let may = shader.stage == "compute" && shader.options.is_none() && !crate::shader_replace::names(hash);
    let entry = crate::shader_forms::table().filter(|_| may).and_then(|t| t.get(hash));
    let trial = crate::shader_trial::trial().filter(|_| may).and_then(|t| t.get(hash));
    if entry.is_none() && trial.is_none() {
        return plain(shader.stage, container, options);
    }
    let options = options
        .or_else(|| ray_clean_options(shader.stage, container))
        .unwrap_or_else(crate::shader_cache::runtime_options);
    let base = plain(shader.stage, container, Some(options));
    let Ok(without) = &base.0 else { return base };
    let base_code = code(&without.host.dxil);

    let mut own = Form::default();
    let mut chosen = None;
    if let Some(entry) = entry {
        let made = entry.form.over(&options).map(|over| plain(shader.stage, container, Some(over)));
        let why = match &made {
            None => Some("the run has it already"),
            Some((Err(_), _)) => Some("it does not translate in this form"),
            Some((Ok(with), _)) => crate::shader_forms::still_holds(entry, &without.host.dxil, &with.host.dxil).err(),
        };
        match why {
            None => {
                tracing::info!(hash, form = %entry.form, "WINMAC_SHADER_FORMS: a program in its own form");
                own = entry.form.clone();
                chosen = made;
            }
            Some(why) => tracing::info!(hash, form = %entry.form, "WINMAC_SHADER_FORMS: not used for this program: {why}"),
        }
    }
    let done = chosen.unwrap_or(base);
    if let (Some(forms), Ok(now)) = (trial, &done.0) {
        let others = others(hash, &now.host, &own, forms, |form| {
            // (`same` over a program without a form of its own changes nothing: the options as they are.)
            let over = form.over(&options).unwrap_or(options);
            plain(shader.stage, container, Some(over)).0.ok().map(|t| t.host)
        });
        let _ = shader.arms.set(Box::new(Arms { base: base_code, own: (own, code(&now.host.dxil)), others }));
    }
    done
}

/// The forms of a trial that can run in the program's place: over its own form, made by `make`, and bound the same way
/// as the program `now`, whose arguments the dispatches carry. A form that comes out as the same code is left out, but
/// for `same`, which is that on purpose.
fn others(
    hash: &str,
    now: &HostShader,
    own: &Form,
    forms: &[Form],
    make: impl Fn(&Form) -> Option<HostShader>,
) -> Vec<(Form, HostShader)> {
    let mut out: Vec<(Form, HostShader)> = Vec::new();
    for asked in forms {
        let form = own.with(asked);
        let why = match make(&form) {
            None => "it does not translate",
            Some(host) if !same_bindings(&host, now) => "it binds its resources another way",
            Some(host) if !asked.is_same() && (host.dxil == now.dxil || out.iter().any(|(_, o)| o.dxil == host.dxil)) => {
                "it is the same code"
            }
            Some(host) => {
                out.push((form, host));
                continue;
            }
        };
        tracing::info!(hash, form = %asked, "WINMAC_SHADER_TRIAL: no arm for this form: {why}");
    }
    out
}

/// Whether two translations of a program differ in their code only.
fn same_bindings(a: &HostShader, b: &HostShader) -> bool {
    let bare = |s: &HostShader| HostShader { dxil: Vec::new(), ..s.clone() };
    bare(a) == bare(b)
}

/// The pipelines of `shader`'s other forms, in a tuning run; `own` is the program's own. `None` where an early start
/// did not find one in the cache: the pipeline is then left for its first use, as one whose own program is not there.
pub(super) fn pipelines(
    metal: &Metal,
    shader: &Shader,
    own: &ComputePipeline,
    prebuild: bool,
    container: impl Fn(&HostShader) -> Result<Vec<u8>, String>,
) -> Option<Vec<Handle>> {
    let Some(arms) = shader.arms.get().filter(|a| !prebuild && !a.others.is_empty()) else {
        return Some(Vec::new());
    };
    let mut made: Vec<Handle> = Vec::new();
    for (form, host) in &arms.others {
        let pipeline = container(host).map_err(|e| e.to_string()).and_then(|c| metal.compute_pipeline(&c));
        match pipeline {
            Ok(p) if p.threads == own.threads => {
                let line = crate::shader_trial::arm_line(p.handle, &shader.hash, &arms.base, &code(&host.dxil), false, form);
                tracing::info!("{line}");
                made.push(p.handle);
            }
            Ok(p) => metal.release(p.handle),
            Err(_) if crate::metal::not_cached() => {
                made.into_iter().for_each(|h| metal.release(h));
                return None;
            }
            Err(error) => tracing::warn!(hash = %shader.hash, %form, %error, "WINMAC_SHADER_TRIAL: a form's pipeline refused"),
        }
    }
    let line = crate::shader_trial::arm_line(own.handle, &shader.hash, &arms.base, &arms.own.1, true, &arms.own.0);
    tracing::info!("{line}");
    Some(made)
}

#[cfg(test)]
mod tests {
    use super::*;
    use winmac_shader::HwStage;

    fn host(code: &[u8], heap: bool) -> HostShader {
        HostShader {
            stage: HwStage::Cs,
            dxil: code.to_vec(),
            user_data: Vec::new(),
            samplers: Vec::new(),
            static_samplers: Vec::new(),
            root_cbvs: Vec::new(),
            root_srvs: Vec::new(),
            root_uavs: Vec::new(),
            root_srv_bytes: Vec::new(),
            memory: false,
            memory_writes: false,
            view_addresses: false,
            heap,
            heap_writes: false,
            view_marks: false,
            host_reads: Default::default(),
            reach: None,
        }
    }

    /// An arm runs with the arguments made for the program itself, so a form bound another way gets none; and code
    /// timed against itself says nothing, but where that is asked for.
    #[test]
    fn only_forms_bound_alike_and_of_other_code_become_arms() {
        let form = |f| Form::parse(f).unwrap();
        let forms = [
            form("same"),
            form("SHADER_CLEAN_PASSES=31"),
            form("SHADER_CLEAN_PASSES=1"),
            form("SHADER_OPT=0"),
            form("DXIL_FAST_MATH=0"),
            form("FAST_MINMAX=0"),
        ];
        let own = form("F16_LEAN=0");
        let made = others("0123456789abcdef", &host(b"now", false), &own, &forms, |f| match f.to_string().as_str() {
            "F16_LEAN=0" => Some(host(b"now", false)),
            "SHADER_CLEAN_PASSES=31 F16_LEAN=0" => Some(host(b"other", false)),
            "SHADER_CLEAN_PASSES=1 F16_LEAN=0" => Some(host(b"other", false)),
            "SHADER_OPT=0 F16_LEAN=0" => Some(host(b"bound otherwise", true)),
            "F16_LEAN=0 DXIL_FAST_MATH=0" => Some(host(b"now", false)),
            "F16_LEAN=0 FAST_MINMAX=0" => None,
            other => panic!("{other}"),
        });
        let names: Vec<String> = made.iter().map(|(f, _)| f.to_string()).collect();
        assert_eq!(names, ["F16_LEAN=0", "SHADER_CLEAN_PASSES=31 F16_LEAN=0"]);
    }
}
