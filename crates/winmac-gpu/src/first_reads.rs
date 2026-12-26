//! mac: compute programs that read a texture they also write without the converter's fence, where they have not written
//! it yet (`WINMAC_UNFENCED_READS`; off by default; `winmac_shader::emit::Options::first_reads`). Native backend only: its
//! heap has the same entry for a texture's read-only and unordered views; a D3D12 heap has not.

use std::sync::OnceLock;

use winmac_shader::emit::FirstReads;

/// The volumetric light's gathers (fog and light shafts), which `WINMAC_UNFENCED_READS=1` takes: by the first 16 hex
/// digits of their container's BLAKE3, as the log names programs. The list is from earlier GPL-3.0-or-later projects
/// (see NOTICE).
const VOLUME_LIGHT: [&str; 32] = [
    "0184869d6e47e5fa",
    "037ba4fa5aecbf89",
    "0a4eca09cad151c0",
    "26cf79a814c4a7c8",
    "2862e80ae0bfbd1f",
    "481d8caa494c661c",
    "5d31643ffcd84085",
    "756fa3f4e4b4e935",
    "776d835da5ffa646",
    "7c1419b5888b6d38",
    "84eafa50504bc9ef",
    "85f8e9aba7fde2a6",
    "87df99711607dd60",
    "8a7b68076089f7a8",
    "8bbcbda6008eaa37",
    "90f66a7ce8cd6085",
    "915ed81ea580a276",
    "919bafe017d59512",
    "9c6637ef8c1f1d96",
    "a76402b7158613cf",
    "b3077d23eaff71b8",
    "b4939788e50c1ed7",
    "bba90b2f0ff2eada",
    "bc6ca78d5425c179",
    "c33149466b5352ed",
    "c7feccae4e01e454",
    "ce30cb330ef34306",
    "db18772fff8e2c62",
    "dd1a1a8167ae636e",
    "df3aef23e6df0b24",
    "e5008781a83e9e6d",
    "ede59e0c382bd4d9",
];

/// The programs the switch takes.
#[derive(Debug, PartialEq, Eq)]
enum Programs {
    All,
    These(Vec<String>),
}

/// The switch's value: `1` the volumetric light's gathers, `all` every compute program, else a comma list of 16-digit
/// program hashes; unset, empty or `0` none (`Ok(None)`). Anything else is an error.
fn rule(value: Option<&str>) -> Result<Option<Programs>, ()> {
    let value = value.unwrap_or_default().trim();
    match value {
        "" | "0" => Ok(None),
        "1" => Ok(Some(Programs::These(VOLUME_LIGHT.map(str::to_owned).to_vec()))),
        "all" => Ok(Some(Programs::All)),
        list => {
            let hashes: Vec<String> = list.split(',').map(|h| h.trim().to_ascii_lowercase()).collect();
            let good = |h: &String| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit());
            if hashes.iter().all(good) { Ok(Some(Programs::These(hashes))) } else { Err(()) }
        }
    }
}

fn programs() -> Option<&'static Programs> {
    static ASKED: OnceLock<Option<Programs>> = OnceLock::new();
    ASKED
        .get_or_init(|| {
            let value = std::env::var("WINMAC_UNFENCED_READS").ok();
            let programs = rule(value.as_deref()).unwrap_or_else(|()| {
                tracing::warn!(?value, "WINMAC_UNFENCED_READS is not 1, all or a comma list of 16-digit program hashes; it is off");
                None
            })?;
            if !crate::metal::on() {
                tracing::warn!("WINMAC_UNFENCED_READS does nothing without the native Metal backend");
                return None;
            }
            let taken = match &programs {
                Programs::All => "every compute program".to_owned(),
                Programs::These(list) => format!("{} programs", list.len()),
            };
            tracing::info!(%taken, "WINMAC_UNFENCED_READS: textures a program writes are read through read-only views before it writes them");
            Some(programs)
        })
        .as_ref()
}

fn name(container: &[u8]) -> String {
    blake3::hash(container).to_hex()[..16].to_owned()
}

/// Whether the program in `container` is one the switch takes.
pub(crate) fn asked_for(container: &[u8]) -> bool {
    match programs() {
        None => false,
        Some(Programs::All) => true,
        Some(Programs::These(list)) => list.contains(&name(container)),
    }
}

/// The program in `container` was translated with the switch on: says how many of its reads it changed, and why it left
/// others alone. (One line a program and translation; a program from the cache says nothing.)
pub(crate) fn note(container: &[u8], found: Option<FirstReads>) {
    let Some(f) = found.filter(|f| *f != FirstReads::default()) else { return };
    tracing::info!(
        program = %name(container),
        changed = f.changed,
        after_a_write = f.after_a_write,
        before_a_free_write = f.before_a_free_write,
        other_view = f.other_view,
        "WINMAC_UNFENCED_READS: reads of textures the program also writes"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_a_list_of_programs() {
        for off in [None, Some(""), Some("0"), Some(" 0 ")] {
            assert_eq!(rule(off), Ok(None), "{off:?}");
        }
        assert_eq!(rule(Some("all")), Ok(Some(Programs::All)));
        let Ok(Some(Programs::These(own))) = rule(Some("1")) else { panic!("the gathers") };
        assert_eq!(own, VOLUME_LIGHT);
        let two = rule(Some("8BBCBDA6008EAA37, 0123456789abcdef"));
        assert_eq!(two, Ok(Some(Programs::These(vec!["8bbcbda6008eaa37".into(), "0123456789abcdef".into()]))));
        for bad in ["yes", "2", "0123", "8bbcbda6008eaa37,"] {
            assert_eq!(rule(Some(bad)), Err(()), "{bad}");
        }
    }

    #[test]
    fn the_list_names_each_program_once() {
        for (n, h) in VOLUME_LIGHT.iter().enumerate() {
            assert!(h.len() == 16 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "{h}");
            assert!(!VOLUME_LIGHT[..n].contains(h), "{h} twice");
        }
    }
}
