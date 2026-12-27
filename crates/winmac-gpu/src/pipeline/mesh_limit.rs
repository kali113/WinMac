//! What the log says of a mesh program whose outputs, translated by itself, are over Metal's 32 KiB.
//!
//! That is not yet the program that draws: with linking on (`link_mesh_outputs`, the default under Wine and on macOS)
//! each of its pipelines translates it again with the pixel shader, without the outputs that one never reads. The line
//! after that link says what the pair takes, and warns if it is still too much.

use winmac_shader::emit::METAL_MESH_OUTPUT_BYTES;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Alone {
    /// Metal takes it as it is.
    Fits,
    /// Its pipelines link it; `translate_linked` says how large the pair is.
    Linked,
    /// Nothing makes it smaller: a pipeline of it draws nothing.
    Dropped,
}

/// `bytes`: the outputs of the program alone; `link_over`: the size above which its pipelines link it, `None` with
/// linking off.
pub(super) fn alone(bytes: u32, link_over: Option<u32>) -> Alone {
    if bytes <= METAL_MESH_OUTPUT_BYTES {
        Alone::Fits
    } else if link_over.is_some_and(|over| bytes > over) {
        Alone::Linked
    } else {
        Alone::Dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_its_pipelines_link_is_not_called_dropped() {
        // The sizes of the lines players sent, with the default mark and with Metal's own.
        for bytes in [32_772, 34_816, 38_400] {
            for over in [24_576, METAL_MESH_OUTPUT_BYTES] {
                assert_eq!(alone(bytes, Some(over)), Alone::Linked, "{bytes} over {over}");
            }
        }
    }

    #[test]
    fn without_linking_it_still_warns() {
        assert_eq!(alone(METAL_MESH_OUTPUT_BYTES + 4, None), Alone::Dropped);
        // `WINMAC_LINK_MESH_OVER` above the program's size: its pipelines take it as it is.
        assert_eq!(alone(34_816, Some(40_000)), Alone::Dropped);
        assert_eq!(alone(METAL_MESH_OUTPUT_BYTES, None), Alone::Fits);
        assert_eq!(alone(28_000, Some(24_576)), Alone::Fits);
    }
}
