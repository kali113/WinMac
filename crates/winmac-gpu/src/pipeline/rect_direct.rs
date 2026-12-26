//! mac (`WINMAC_METAL_RECT_DIRECT=1`; off by default): rectangle lists drawn as plain triangles.
//!
//! A pipeline of rectangle lists without an input layout has a geometry program that completes each rectangle
//! ([`super::metal`]), which Metal runs as a mesh program behind the vertex program as an object program. With the
//! switch it gets a second pipeline beside that one: its vertex program translated again to complete the rectangles
//! itself (`winmac_shader::emit::Options::rect_corners`), drawn as a triangle list with two vertices for each of the
//! title's. The same programs run with the same arguments, bound to the vertex stage.
//!
//! The first pipeline stays for what the second cannot draw: indexed lists (the second program would need the index
//! buffer), direct draws that do not start at vertex 0, and programs the translation leaves as they are.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use winmac_shader::emit::HostShader;

use super::Shader;
use crate::metal::{Handle, Program, RenderTargets};

/// Whether `WINMAC_METAL_RECT_DIRECT` asks for it.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("WINMAC_METAL_RECT_DIRECT");
        if on {
            tracing::info!("WINMAC_METAL_RECT_DIRECT=1: vertex programs complete rectangle lists themselves, drawn as triangles");
        }
        on
    })
}

/// The vertices drawn for a direct draw of `vertices` of the title's from `first`; `None`: the second pipeline does not
/// draw it.
pub(crate) fn vertices(vertices: u32, first: u32) -> Option<u32> {
    (first == 0).then_some(vertices / 3).and_then(|rectangles| rectangles.checked_mul(6))
}

/// The second pipeline.
pub(crate) struct RectDirect {
    handle: Handle,
    /// Its vertex program with the root signature, for other target formats.
    vertex: Vec<u8>,
    variants: Mutex<HashMap<[u64; 8], Handle>>,
}

impl RectDirect {
    /// The pipeline beside the one of `shader` (translated as `first`) and `fragment`, `container` giving a program its
    /// part of the root signature. Where there is none the log says why; `Err`: the bridge has not all of it yet.
    pub(super) fn new(
        shader: &Shader,
        first: &HostShader,
        container: impl Fn(&HostShader) -> Result<Vec<u8>, String>,
        fragment: Option<&[u8]>,
        targets: &RenderTargets,
    ) -> Result<Option<RectDirect>, ()> {
        if !on() {
            return Ok(None);
        }
        let made = || -> Result<RectDirect, String> {
            let vertex = container(&second(shader, first)?)?;
            let m = crate::metal::metal().ok_or("no Metal backend")?;
            let made = m.render_pipeline(Program::Vertex(&vertex), fragment, targets, &[])?;
            Ok(RectDirect { handle: made.handle, vertex, variants: Mutex::default() })
        };
        match made() {
            Ok(made) => {
                tracing::info!(?shader, handle = format_args!("{:#x}", made.handle), "WINMAC_METAL_RECT_DIRECT: draws its rectangles as triangles");
                Ok(Some(made))
            }
            Err(_) if crate::metal::not_cached() => Err(()),
            Err(why) => {
                tracing::info!(?shader, %why, "WINMAC_METAL_RECT_DIRECT: its rectangles stay with the geometry program");
                Ok(None)
            }
        }
    }

    /// The pipeline for attachments of the formats `want`, or for the title's own (`None`), as
    /// [`super::metal::MetalPipeline::handle_for`] has it. `containers` gives the title's programs again, when one is
    /// made.
    #[cfg(windows)]
    pub(super) fn handle_for(
        &self,
        want: Option<[u64; 8]>,
        containers: impl FnOnce() -> Option<Vec<Vec<u8>>>,
        targets: &RenderTargets,
    ) -> Handle {
        let Some(want) = want else { return self.handle };
        let mut made = self.variants.lock().unwrap_or_else(|e| e.into_inner());
        *made.entry(want).or_insert_with(|| {
            let Some(containers) = containers() else { return self.handle };
            let fragment = containers.get(1).map(Vec::as_slice);
            let targets = RenderTargets { colors: want, ..*targets };
            let made = crate::metal::metal().map(|m| m.render_pipeline(Program::Vertex(&self.vertex), fragment, &targets, &[]));
            match made {
                Some(Ok(p)) => p.handle,
                Some(Err(e)) => {
                    tracing::warn!(error = %e, "WINMAC_METAL_RECT_DIRECT: a pipeline for other target formats refused");
                    self.handle
                }
                None => self.handle,
            }
        })
    }

    /// Every pipeline it holds, to let go of.
    pub(super) fn handles(&mut self) -> Vec<Handle> {
        let variants = self.variants.get_mut().unwrap_or_else(|e| e.into_inner());
        let mut all: Vec<Handle> = variants.values().copied().chain([self.handle]).collect();
        // One refused for other formats stands in for them.
        all.sort_unstable();
        all.dedup();
        all
    }
}

/// Whether `shader` is one that may be translated a second time, and so keeps its container.
pub(super) fn keeps_container(shader: &Shader) -> bool {
    shader.stage == "vertex" && crate::metal::on() && on()
}

/// `shader`'s second translation, which binds what the first does; why not elsewhere.
fn second(shader: &Shader, first: &HostShader) -> Result<HostShader, String> {
    if crate::shader_replace::names(&shader.hash) {
        return Err("it is replaced (WINMAC_SHADER_REPLACE)".into());
    }
    let bytes = shader.container.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if bytes.is_empty() {
        return Err("its container is gone".into());
    }
    let options = shader.options.unwrap_or_else(crate::shader_cache::runtime_options);
    let options = winmac_shader::emit::Options { rect_corners: true, ..options };
    let _ = winmac_shader::emit::rect_corners_why();
    let (made, cached) = crate::shader_cache::host_shader_with(&bytes, options);
    let made = made?;
    // One from the cache does not say why any more.
    let why = winmac_shader::emit::rect_corners_why().filter(|_| !cached);
    checked(made, first).map_err(|generally| why.unwrap_or(generally).to_owned())
}

/// `made`, where it is another program than `first` and binds the same.
fn checked(made: HostShader, first: &HostShader) -> Result<HostShader, &'static str> {
    if made.dxil == first.dxil {
        return Err("its program cannot run three times in one");
    }
    let bare = |s: &HostShader| HostShader { dxil: Vec::new(), ..s.clone() };
    if bare(&made) != bare(first) {
        return Err("its second translation binds something else");
    }
    Ok(made)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The second vertex program is another translation of the same one.
    #[test]
    fn the_cache_keys_on_the_second_translation() {
        let first = winmac_shader::emit::Options::default();
        let second = winmac_shader::emit::Options { rect_corners: true, ..first };
        assert_ne!(crate::shader_cache::translation_build(first), crate::shader_cache::translation_build(second));
    }

    /// Two triangles a rectangle, from vertex 0 alone, and no rest of a rectangle.
    #[test]
    fn direct_draws_have_two_vertices_for_one() {
        assert_eq!(vertices(3, 0), Some(6));
        assert_eq!(vertices(3000, 0), Some(6000));
        assert_eq!(vertices(8, 0), Some(12), "a rest draws nothing, as on the console");
        assert_eq!(vertices(2, 0), Some(0));
        assert_eq!(vertices(3, 3), None);
        assert_eq!(vertices(u32::MAX, 0), None, "more than can be counted");
    }
}
