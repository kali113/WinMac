//! mac: the translation of a compute program that has a form of its own (`WINMAC_SHADER_FORMS`,
//! `crate::shader_forms`).

use winmac_shader::emit::Options;

use super::{Shader, Translated, ray_clean_options, translate as plain};

/// The translation of `shader` from its `container`, and whether it came from the cache: as `options` (else the run)
/// say, or in the program's own form where `WINMAC_SHADER_FORMS` has one that still holds.
pub(super) fn translate(shader: &Shader, container: &[u8], options: Option<Options>) -> (Result<Translated, String>, bool) {
    let hash = shader.hash.as_str();
    // The acceleration-structure builder's own forms, and a program that gets a replacement, have none.
    let may = shader.stage == "compute" && shader.options.is_none() && !crate::shader_replace::names(hash);
    let entry = crate::shader_forms::table().filter(|_| may).and_then(|t| t.get(hash));
    let Some(entry) = entry else {
        return plain(shader.stage, container, options);
    };
    let options = options
        .or_else(|| ray_clean_options(shader.stage, container))
        .unwrap_or_else(crate::shader_cache::runtime_options);
    let base = plain(shader.stage, container, Some(options));
    let Ok(without) = &base.0 else { return base };
    let made = entry.form.over(&options).map(|over| plain(shader.stage, container, Some(over)));
    let why = match &made {
        None => "the run has it already",
        Some((Err(_), _)) => "it does not translate in this form",
        Some((Ok(with), _)) => match crate::shader_forms::still_holds(entry, &without.host.dxil, &with.host.dxil) {
            Err(why) => why,
            Ok(()) => {
                tracing::info!(hash, form = %entry.form, "WINMAC_SHADER_FORMS: a program in its own form");
                return made.unwrap_or(base);
            }
        },
    };
    tracing::info!(hash, form = %entry.form, "WINMAC_SHADER_FORMS: not used for this program: {why}");
    base
}
