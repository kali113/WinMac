//! Translated shaders kept on disk (decision 0003): under the configured
//! cache folder, keyed by the container's content and by what the
//! translation depends on ([`build`]), so a changed translator never serves
//! an old translation, while rebuilding the rest of WinMac keeps them.
//! Each translator's entries are in a folder of their own, named by the
//! start of that key: older translators' folders can be deleted whole.
//! Entries go through `winmac-pipeline`'s content-addressed cache, which
//! writes them atomically; an entry that does not read back is translated
//! again. A container that does not translate is kept too, with the reason,
//! so it is not tried again on every run.
//!
//! `winmac translate --cache` fills the same cache ahead of a run, through
//! [`host_shader`].
//!
//! The entry is our own encoding of [`HostShader`]; this file's text is part
//! of the key, so changing the encoding invalidates every entry.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use winmac_pipeline::{Cache, Converter};
use winmac_shader::emit::{HostShader, StaticSampler, UserData};
use winmac_shader::native::CodeEdit;
use winmac_shader::{HwStage, RootType};

static CACHE: OnceLock<Cache> = OnceLock::new();
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);

/// Keeps translated shaders in a folder of `dir` from now on: the folder
/// of this translator, `None` if it cannot be opened.
pub fn use_shader_cache(dir: PathBuf) -> Option<PathBuf> {
    let dir = dir.join(&blake3::Hash::from(*build()).to_hex()[..16]);
    match Cache::open(&dir) {
        Ok(cache) => {
            tracing::info!(dir = %dir.display(), "shader cache");
            let _ = CACHE.set(cache);
            Some(dir)
        }
        Err(e) => {
            tracing::warn!(error = %e, "no shader cache");
            None
        }
    }
}

/// Shaders found in the cache and translated since the start.
pub fn counts() -> (u64, u64) {
    (HITS.load(Ordering::Relaxed), MISSES.load(Ordering::Relaxed))
}

/// What a translation depends on besides its container: the translator
/// (`winmac_shader::SOURCE_HASH`: its sources, manifest, the lock file and
/// the compiler), the entry's encoding (this file's text) and the
/// translation settings (the loop limit, which a diagnostics build can
/// change at run time, and whether the host's waves are 32 lanes at most,
/// [`host_wave32`]).
fn build() -> &'static [u8; 32] {
    static BUILD: OnceLock<[u8; 32]> = OnceLock::new();
    BUILD.get_or_init(|| {
        let limit = winmac_shader::emit::loop_limit();
        if limit != winmac_shader::emit::DEFAULT_LOOP_LIMIT {
            tracing::warn!(
                limit,
                "WINMAC_SHADER_LOOP_LIMIT: translated loops stop sooner"
            );
        }
        key(winmac_shader::SOURCE_HASH, ENCODING, limit, host_wave32())
    })
}

/// Whether translations are for a host of 32-lane waves: the host GPU's
/// (made here if it is not yet: the cache belongs to the GPU it was filled
/// on, as the pipeline library does); none without one.
fn host_wave32() -> bool {
    #[cfg(windows)]
    {
        crate::metal::on() || crate::host::host().is_some_and(crate::host::Host::wave32)
    }
    #[cfg(target_os = "macos")]
    {
        true
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        false
    }
}

/// This file, whose `encode` and `decode` define the entries.
const ENCODING: &[u8] = include_bytes!("shader_cache.rs");

fn key(translator: &str, encoding: &[u8], limit: u32, wave32: bool) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(translator.as_bytes());
    h.update(blake3::hash(encoding).as_bytes());
    h.update(&limit.to_le_bytes());
    h.update(&[u8::from(wave32)]);
    *h.finalize().as_bytes()
}

/// Whether translations put 64-bit image atomics under locks: under Wine,
/// whose D3DMetal claims the atomics and leaves the texels untouched.
/// `WINMAC_ATOMIC_LOCKS=0` or `1` overrides.
fn atomic_locks() -> bool {
    static LOCKS: OnceLock<bool> = OnceLock::new();
    *LOCKS.get_or_init(|| match std::env::var("WINMAC_ATOMIC_LOCKS").as_deref() {
        Ok("0") => false,
        Ok("1") => true,
        _ => under_wine(),
    })
}

/// Whether the lanes of a wave first try their 64-bit atomics' locks in
/// rounds before the lanes still not done take turns (`emit`, "Atomic
/// locks"): wherever [`atomic_locks`] are on. In the game the rounds
/// took a world frame from 7.9 to 2.5 s on an M2 Max, from 5.29 to 0.71 s
/// on an M4 Pro and from 2.9 to 0.88 s on an M4, and left no GPU resets.
/// `WINMAC_ATOMIC_LOCK_ROUNDS=0` goes back to the turns alone.
fn atomic_lock_rounds() -> bool {
    static ROUNDS: OnceLock<bool> = OnceLock::new();
    *ROUNDS.get_or_init(|| {
        let var = std::env::var("WINMAC_ATOMIC_LOCK_ROUNDS").ok();
        rounds_on(atomic_locks(), var.as_deref())
    })
}

/// Whether a glc-clear 64-bit `umax` first reduces each texel's lanes of
/// a wave to their maximum key, one representative locking (`emit`,
/// "Atomic locks"): opt-in while it is measured,
/// `WINMAC_ATOMIC_UMAX=1`. Only with [`atomic_lock_rounds`].
fn atomic_umax() -> bool {
    static UMAX: OnceLock<bool> = OnceLock::new();
    *UMAX.get_or_init(|| {
        atomic_lock_rounds() && std::env::var("WINMAC_ATOMIC_UMAX").as_deref() == Ok("1")
    })
}

/// The rounds, given whether the locks are on and
/// `WINMAC_ATOMIC_LOCK_ROUNDS`: on with the locks unless it is `0`.
fn rounds_on(locks: bool, var: Option<&str>) -> bool {
    locks && var != Some("0")
}

/// Whether compute shaders' biased samples run as scaled gradient samples:
/// under Wine, whose D3DMetal ignores the bias there.
/// `WINMAC_BIAS_AS_GRADIENTS=0` or `1` overrides.
fn bias_as_gradients() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| match std::env::var("WINMAC_BIAS_AS_GRADIENTS").as_deref() {
        Ok("0") => false,
        Ok("1") => true,
        _ => under_wine(),
    })
}

/// Whether translations take wave64 programs to run in 32-lane host waves:
/// under Wine, whose D3DMetal reports 32 lanes and ignores `WaveSize(64)`.
/// `WINMAC_NARROW_WAVES=0` or `1` overrides.
fn narrow_waves() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| match std::env::var("WINMAC_NARROW_WAVES").as_deref() {
        Ok("0") => false,
        Ok("1") => true,
        _ => under_wine(),
    })
}

/// Whether translations for a host of 32-lane waves let a wave64 program
/// that reads across the two halves run with each half answering from its
/// own lanes, instead of refusing it
/// (`winmac_shader::emit::Options::halves_local`): only with
/// `WINMAC_HALVES_LOCAL=1`. An approximation, so never on by itself.
pub fn halves_local() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("WINMAC_HALVES_LOCAL");
        if on {
            tracing::info!(
                "WINMAC_HALVES_LOCAL=1: wave64 programs that read across 32-lane halves run with each half as its own wave"
            );
        }
        on
    })
}

/// Whether translations for a host of 32-lane waves let a group of one
/// console wave64 share LDS between its two halves with nothing ordering
/// them, instead of refusing it
/// (`winmac_shader::emit::Options::halves_shared_lds`): only with
/// `WINMAC_HALVES_SHARED_LDS=1`. The halves race, so a test, not a fix.
pub fn halves_shared_lds() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("WINMAC_HALVES_SHARED_LDS");
        if on {
            tracing::info!(
                "WINMAC_HALVES_SHARED_LDS=1: one-wave64 groups share LDS between their two 32-lane halves without sync"
            );
        }
        on
    })
}

/// Whether one-wave groups that share LDS get the exact order of
/// `winmac_shader::emit::Options::lds_order` where there is one
/// (`WINMAC_HALVES_LDS_ORDER=1`; the rule is in `mac_switches`).
pub fn halves_lds_order() -> bool {
    crate::mac_switches::lds_order()
}

/// Whether lane reads across 32-lane halves are handed over through
/// group-shared memory where every lane runs
/// (`winmac_shader::emit::Options::halves_exchange`,
/// `WINMAC_HALVES_EXCHANGE=1`; the rule is in `mac_switches`).
pub fn halves_exchange() -> bool {
    crate::mac_switches::exchange()
}

/// Whether buffer loads through a descriptor around the code's constant
/// table read it (`winmac_shader::emit::Options::code_table_loads`,
/// `WINMAC_CODE_TABLE_LOADS=1`; the rule is in `mac_switches`).
pub fn code_table_loads() -> bool {
    crate::mac_switches::code_table_loads()
}

/// Whether table constants are read as constant buffers
/// (`winmac_shader::emit::Options::fast_constants`,
/// `WINMAC_FAST_CONSTANTS=1`; the rule is in `mac_switches`).
pub fn fast_constants() -> bool {
    crate::mac_switches::fast_constants()
}

/// Whether the dwords of one console load are read four a call
/// (`winmac_shader::emit::Options::wide_loads`, `WINMAC_SHADER_OPT=64`;
/// the rule is in `mac_switches`).
pub fn wide_loads() -> bool {
    crate::mac_switches::wide_loads()
}

/// Whether, with that, every lane walks the skips around a hand-over
/// (`winmac_shader::emit::Options::halves_walk`, `WINMAC_HALVES_WALK=1`;
/// the rule is in `mac_switches`).
pub fn halves_walk() -> bool {
    crate::mac_switches::walk()
}

/// Whether a descriptor's dwords a program only
/// reads as numbers come from the descriptor's source instead of stopping
/// the program (`winmac_shader::emit::Options::descriptor_as_data`; the
/// host then fills a buffer's record count into the view addresses,
/// `descriptor::host`): only with `WINMAC_DESCRIPTOR_AS_DATA=1`, off by
/// default.
pub fn descriptor_as_data() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("WINMAC_DESCRIPTOR_AS_DATA");
        if on {
            tracing::info!(
                "WINMAC_DESCRIPTOR_AS_DATA=1: a program reading a descriptor's dwords as numbers \
                 is translated where the descriptor's source answers them"
            );
        }
        on
    })
}

/// Whether, with half-local reads, the Mac port's hand-over across the
/// halves comes before them (`winmac_shader::emit::Options::halves_across`,
/// `WINMAC_HALVES_ACROSS=1`; the rule is in `mac_switches`).
pub fn halves_across() -> bool {
    crate::mac_switches::across()
}

/// Whether one-wave groups that share LDS across loop rounds get barriers
/// where every thread that has not ended meets
/// (`winmac_shader::emit::Options::lds_rounds`,
/// `WINMAC_HALVES_LDS_ROUNDS=1`; the rule is in `mac_switches`).
pub fn halves_lds_rounds() -> bool {
    crate::mac_switches::lds_rounds()
}

/// Whether the halves' walk also opens regions holding whole-wave code, and
/// a first-lane read under a narrowed EXEC is handed over
/// (`winmac_shader::emit::Options::halves_whole_wave`,
/// `WINMAC_HALVES_WHOLE_WAVE=1`; the rule is in `mac_switches`).
pub fn halves_whole_wave() -> bool {
    crate::mac_switches::whole_wave()
}

/// Whether lane-dependent inputs stay out of the values one per console
/// wave in halves (`winmac_shader::emit::Options::halves_uniform_strict`,
/// `WINMAC_HALVES_UNIFORM_STRICT=1`; the rule is in `mac_switches`).
pub fn halves_uniform_strict() -> bool {
    crate::mac_switches::uniform_strict()
}

/// Whether UAV loads after another lane's store get group barriers in
/// wave64 compute programs (`winmac_shader::emit::Options::halves_order`,
/// `WINMAC_HALVES_ORDER=1`; the rule is in `mac_switches`).
pub fn halves_order() -> bool {
    crate::mac_switches::halves_order()
}

/// Whether programs run in either of those ways here: asked for, on a host
/// of 32-lane waves (elsewhere the settings change no translation).
#[cfg(windows)]
pub(crate) fn halves_local_here() -> bool {
    (halves_local() || halves_shared_lds()) && host_wave32()
}

/// Whether this runs under Wine (on a Mac: D3DMetal's D3D12).
#[cfg(windows)]
pub(crate) fn under_wine() -> bool {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    // SAFETY: ntdll is always loaded; both names end with a NUL.
    unsafe {
        GetProcAddress(
            GetModuleHandleA(c"ntdll.dll".as_ptr().cast()),
            c"wine_get_version".as_ptr().cast(),
        )
    }
    .is_some()
}

#[cfg(target_os = "macos")]
pub(crate) fn under_wine() -> bool {
    true
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn under_wine() -> bool {
    false
}

/// [`build`] for translations with host workarounds (atomic locks, their
/// rounds and umax reduction, bias as gradients, narrow waves, half-local
/// reads and shared LDS in halves, `local`): their own cache entries, one
/// per combination.
fn options_build(
    locks: bool,
    [rounds, umax]: [bool; 2],
    bias: bool,
    narrow: bool,
    local: [bool; 2],
) -> &'static [u8; 32] {
    static BUILDS: [OnceLock<[u8; 32]>; 128] = [const { OnceLock::new() }; 128];
    let n = usize::from(locks)
        | usize::from(bias) << 1
        | usize::from(narrow) << 2
        | usize::from(local[0]) << 3
        | usize::from(local[1]) << 4
        | usize::from(rounds) << 5
        | usize::from(umax) << 6;
    BUILDS[n].get_or_init(|| options_key(build(), locks, [rounds, umax], bias, narrow, local))
}

/// [`options_build`]'s key over the build `build`. A setting that is off
/// adds nothing, so the entries made without it stay the ones read.
fn options_key(
    build: &[u8; 32],
    locks: bool,
    [rounds, umax]: [bool; 2],
    bias: bool,
    narrow: bool,
    local: [bool; 2],
) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(build);
    if locks {
        h.update(b"atomic locks");
    }
    if rounds {
        h.update(b"atomic lock rounds");
    }
    if umax {
        h.update(b"atomic umax");
    }
    if bias {
        h.update(b"bias as gradients");
    }
    if narrow {
        h.update(b"narrow waves");
    }
    if local[0] {
        h.update(b"halves local");
    }
    if local[1] {
        h.update(b"halves shared lds");
    }
    *h.finalize().as_bytes()
}

/// What the translations made with `options` are keyed by: [`build`], or
/// with host workarounds [`options_build`], and over either the Mac line's
/// settings (`crate::mac_switches::key`). Also what the pre-build's list of
/// the host pipeline library holds for (`crate::pipeline::library`).
pub(crate) fn translation_build(options: winmac_shader::emit::Options) -> &'static [u8; 32] {
    let locks = options.atomic_locks;
    let bias = options.bias_as_gradients;
    let narrow = options.narrow_waves;
    let rounds = locks && options.atomic_lock_rounds;
    let umax = rounds && options.atomic_umax;
    let local = [options.halves_local, options.halves_shared_lds];
    let build = if !locks && !bias && !narrow && local == [false; 2] {
        build()
    } else {
        options_build(locks, [rounds, umax], bias, narrow, local)
    };
    // The Mac line's settings, over whichever of those it is.
    let key = crate::mac_switches::key(
        build,
        options.early_depth,
        [options.atomic_lock_helpers, options.atomic_lock_keys],
        options.lds_order,
        options.halves_exchange,
        options.uav_size_level0,
        options.halves_walk,
    );
    // And the Mac port's hand-over before half-local reads
    // (`WINMAC_HALVES_ACROSS=1`); off, it adds nothing.
    let key = if options.halves_across {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"halves across");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And instances in places of their own (`WINMAC_METAL_RT_TOP_REFIT`); off, nothing.
    let key = if winmac_shader::emit::ray_places() {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"ray places");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And what compute programs touch (`WINMAC_METAL_NAMED_WAITS`, `WINMAC_WAIT_CENSUS`); off, nothing.
    let key = if options.reach {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"reach v1");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And the four-dword loads (`WINMAC_SHADER_OPT=64`); off, nothing.
    let key = if options.wide_loads {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"wide loads");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And f16 results through the host's conversion (`WINMAC_F16_HOST=1`);
    // off, nothing.
    let key = if options.f16_host {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"f16 host");
        *h.finalize().as_bytes()
    } else {
        key
    };
    let key = if options.native_f16_rne {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"native f16 rne v1");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And `WINMAC_LIGHT_DESCALAR=1`; off, nothing.
    let key = if options.light_descalar {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"light descalar v1");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And `WINMAC_LAZY_MAT_SINK=1`; off, nothing.
    let key = if options.lazy_mat_sink != 0 {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"lazy mat sink v1");
        h.update(&[options.lazy_mat_sink]);
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And `WINMAC_COUNTED_LOOPS=1`; off, nothing.
    let key = if options.counted_loops {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"counted loops v1");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And `WINMAC_NO_LOOP_DISCARD=1`; off, nothing.
    let key = if options.no_loop_discard {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"no loop discard v1");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And `WINMAC_MEET_TOGETHER=1`; off, nothing.
    let key = if options.meet_together {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"meet together v1");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And `WINMAC_JOIN_READS`; off, nothing.
    let key = if options.join_reads != 0 {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"join reads v1");
        h.update(&[options.join_reads]);
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And `WINMAC_REMAT_RO=1`; off, nothing.
    let key = if options.remat_ro {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"remat ro v1");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And `WINMAC_REMAT_CHEAP=1`; off, nothing.
    let key = if options.remat_cheap {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"remat cheap v1");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And `WINMAC_TGSM_SPILL`; off, nothing.
    let key = if options.tgsm_spill != 0 {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"tgsm spill v1");
        h.update(&[options.tgsm_spill]);
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And `WINMAC_FIRST_LANE=1`; off, nothing.
    let key = if options.first_lane {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"first lane v1");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And `WINMAC_TYPED_FUSE=1`; off, nothing.
    let key = if options.typed_fuse {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"typed fuse v1");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And the shorter exact f16 roundings (`WINMAC_F16_LEAN=1`); off, nothing.
    let key = if options.f16_lean {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"f16 lean");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And built-in constants of 16-bit sources as 16-bit numbers
    // (`WINMAC_F16_CONST=1`); off, nothing.
    let key = if options.f16_const {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"f16 const");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And native binary16 arithmetic (`WINMAC_NATIVE_F16=1`); off, nothing.
    let key = if options.native_f16 {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"native f16");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And typed accesses adding their view's gap (`WINMAC_METAL_TYPED_FOLD=1`);
    // off, nothing.
    let key = if options.typed_gap {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"typed gap");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And quad permutations as one quad operation (`WINMAC_QUAD_SWAP=1`);
    // off, nothing.
    let key = if options.quad_swap {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"quad swap");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And the minimum gathers of one program (`conservative_hiz`); off, nothing.
    let key = if options.min_gather_samples {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"min gather samples");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And the far lamps' programs reading their cube array as one
    // (`WINMAC_CUBE_ARRAYS=1`); off, and in every other program, nothing.
    let key = if options.cube_arrays {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"cube arrays");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And the BVH tests that all miss (`WINMAC_BVH_MISS=1`); off, nothing.
    let key = if options.bvh_miss {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"bvh miss");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And a program's walks as host ray queries (`WINMAC_RAY_QUERIES=1`);
    // off, nothing.
    let key = if options.ray_queries {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"ray queries 1");
        // (Without the positions' pool a program that reads its hits' vertices keeps its walks.)
        if !positions_pool() {
            h.update(b"no positions");
        }
        // (`WINMAC_RAY_OWN_LANES=1`; off, nothing.)
        if options.ray_own_lanes {
            h.update(b"own lanes 1");
        }
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And the BVH node test by node kind (`WINMAC_BVH_BRANCH=1|2`); off,
    // nothing.
    let key = if options.bvh_branch != 0 {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"bvh branch");
        h.update(&[options.bvh_branch]);
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And the LDS order across loop rounds (`WINMAC_HALVES_LDS_ROUNDS=1`);
    // off, it adds nothing.
    let key = if options.lds_rounds {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"halves lds rounds");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And fewer barriers around LDS (`WINMAC_LDS_WAITS=1`); off, nothing.
    let key = if options.lds_waits {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"lds waits 1");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And descriptor dwords read as data (`WINMAC_DESCRIPTOR_AS_DATA=1`):
    // a program it translates is refused without it. Off, nothing.
    let key = if options.descriptor_as_data {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"descriptor as data");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And the whole-wave walk and first-lane hand-over
    // (`WINMAC_HALVES_WHOLE_WAVE=1`); off, it adds nothing.
    let key = if options.halves_whole_wave {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"halves whole wave");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And that switch without its LDS part (`WINMAC_HALVES_WHOLE_WAVE_LDS`);
    // off, it adds nothing.
    let key = if options.halves_whole_wave_no_lds {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"halves whole wave no lds");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And lockstep execz group skip (`WINMAC_HALVES_GROUP_SKIP=1`);
    // off, it adds nothing.
    let key = if options.halves_group_skip {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"halves group skip");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And buffer loads of the code's table (`WINMAC_CODE_TABLE_LOADS=1`);
    // off, nothing.
    let key = if options.code_table_loads {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"code table loads");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And table constants read as constant buffers
    // (`WINMAC_FAST_CONSTANTS=1`); off, nothing.
    let key = if options.fast_constants {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"fast constants v1");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And title-memory reads across a page (`WINMAC_CROSS_PAGE_READS=1`);
    // off, nothing.
    let key = if options.cross_page_reads {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"cross page reads");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And the frame time read in place of a constant dword (the
    // auto-exposure's step, `WINMAC_EXPOSURE_REALTIME`); off, nothing.
    let key = if let Some(byte) = options.frame_seconds_at {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"frame seconds at");
        h.update(&byte.to_le_bytes());
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And the form for dispatches counted in threads (the BVH builder's,
    // `WINMAC_BVH_BUILDER=1`); off, it adds nothing.
    let key = if options.thread_counts {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"thread counts");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And 64-bit image maxima and minima as the host's own atomics (`WINMAC_NATIVE_ATOMICS=1`); off, nothing.
    let key = if options.atomic_native {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"native atomics");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And rays with an infinite component or no direction taken as misses
    // (`WINMAC_RAY_STRICT=1`); off, nothing.
    let key = if options.ray_strict {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"ray strict");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And NaN tests on the bits (`WINMAC_NAN_BITS=1`); off, nothing.
    let key = if options.nan_bits {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"nan bits");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And first-lane reads of values the same in every lane taken as the lane's own
    // (`WINMAC_UNIFORM_FIRST=1`); off, nothing.
    let key = if options.uniform_first {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"uniform first");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And loops that only read a texture's width taken in one pass
    // (`WINMAC_TEXTURE_WIDTH_WATERFALL=1`); off, nothing.
    let key = if options.texture_width_waterfall {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"texture width waterfall");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And loops over textures inside loops over samplers taken in one pass
    // (`WINMAC_GUARDED_TEXTURE_WATERFALL=1`); off, nothing.
    let key = if options.guarded_texture_waterfall {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"guarded texture waterfall");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And group-shared memory without the bounds checks that always hold
    // (`WINMAC_LDS_BOUNDS_ELISION=1`); off, nothing.
    let key = if options.lds_bounds_elision {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"lds bounds elision");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And one ballot for every read of a condition in a block
    // (`WINMAC_WAVE64_BALLOT_REUSE=1`); off, nothing.
    let key = if options.wave64_ballot_reuse {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"wave64 ballot reuse");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And lane-dependent inputs kept out of the values one per console wave
    // (`WINMAC_HALVES_UNIFORM_STRICT=1`); off, nothing.
    let key = if options.halves_uniform_strict {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"halves uniform strict");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And the UAV order across 32-lane halves (`WINMAC_HALVES_ORDER=1`);
    // off, nothing.
    let key = if options.halves_order {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"halves order");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And the clean-up passes over each module (`WINMAC_SHADER_CLEAN=1`,
    // which of them); off, nothing.
    let key = if options.shader_clean != 0 {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"shader clean");
        h.update(&options.shader_clean.to_le_bytes());
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And the float shortcuts (`WINMAC_FAST_MATH=1`); off, nothing.
    let key = if options.fast_math {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"fast math");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And the first lane handed over at one barrier
    // (`WINMAC_HALVES_FAST_FIRST=1`); off, nothing.
    let key = if options.halves_fast_first {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"halves fast first");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And EXEC balloted where it is written within a half
    // (`WINMAC_HALVES_EXEC_BALLOT=1`); off, nothing.
    let key = if options.halves_exec_ballot {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"halves exec ballot");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And first-lane reads under a narrowed EXEC taken from its first lane
    // (`WINMAC_FIRST_ACTIVE_LANE=1`); off, nothing.
    let key = if options.first_active {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"first active lane");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And no flush of values that cannot be denormals
    // (`WINMAC_FAST_FLUSH=1`); off, nothing.
    let key = if options.fast_flush {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"fast flush");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And direct DXIL FMin/FMax without bitcast flushes or signed-zero
    // fix-ups (`WINMAC_FAST_MINMAX=1`); off, nothing.
    let key = if options.fast_minmax {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"fast minmax");
        *h.finalize().as_bytes()
    } else {
        key
    };
    let key = if options.fast_legacy_mul {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"fast legacy mul");
        *h.finalize().as_bytes()
    } else {
        key
    };
    let key = if options.dxil_fast_math {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"dxil fast math");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And a compute program's first reads of the textures it writes through
    // read-only views (`WINMAC_UNFENCED_READS`); off, nothing.
    let key = if options.first_reads {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"first reads");
        *h.finalize().as_bytes()
    } else {
        key
    };
    let key = if let Some(limit) = options.reflection_limit {
        let mut hasher = blake3::Hasher::new();
        hasher.update(&key);
        hasher.update(b"glass source rgb rolloff v1");
        hasher.update(&limit.to_le_bytes());
        *hasher.finalize().as_bytes()
    } else {
        key
    };
    // And a vertex program's second translation, which completes rectangle lists itself (mac,
    // `WINMAC_METAL_RECT_DIRECT=1`, `crate::pipeline::rect_direct`); the first one's key stays.
    let key = if options.rect_corners {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"rect corners 1");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And a mesh program that writes to memory (mac, `winmac_shader::emit::MeshMemory`).
    let key = if options.mesh_memory {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"mesh memory 1");
        *h.finalize().as_bytes()
    } else {
        key
    };
    // And the marks left out or left to the host (mac, prep115:
    // `WINMAC_READ_MARKS=0|host|verify`, `WINMAC_WRITE_MARKS=0`); both
    // in the shader, as before, nothing.
    let key = marks_key(key, options);
    // Metal omits view-mark writes (`view_marks: false`), which gets its own cache key.
    let key = if !options.view_marks {
        let mut h = blake3::Hasher::new();
        h.update(&key);
        h.update(b"no view marks");
        *h.finalize().as_bytes()
    } else {
        key
    };
    if key == *build {
        return build;
    }
    // A handful of combinations in a run: each key kept once, for good.
    static KEYS: Mutex<Vec<&'static [u8; 32]>> = Mutex::new(Vec::new());
    let mut keys = KEYS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(kept) = keys.iter().find(|k| ***k == key) {
        return kept;
    }
    let kept: &'static [u8; 32] = Box::leak(Box::new(key));
    keys.push(kept);
    kept
}

/// How the BVH builder's own forms are translated under
/// `WINMAC_BVH_BUILDER=1` (`crate::pipeline::builder`): as this run's
/// settings say, but with no half of a console wave answering on its own
/// (`WINMAC_HALVES_LOCAL` and `WINMAC_HALVES_SHARED_LDS` off), so that a
/// read across the halves is handed over exactly or the program is refused;
/// `thread_counts` for the form of dispatches counted in threads.
pub(crate) fn exact_options(thread_counts: bool) -> winmac_shader::emit::Options {
    winmac_shader::emit::Options {
        halves_local: false,
        halves_shared_lds: false,
        thread_counts,
        // mac (prep115): its dispatches bind their own user data, so their
        // read marks stay in the shader.
        host_read_marks: false,
        read_marks_verify: false,
        ..runtime_options()
    }
}

pub(crate) fn runtime_options() -> winmac_shader::emit::Options {
    #[cfg(windows)]
    let reach_on = || crate::metal::on() && crate::metal::waits::on();
    #[cfg(not(windows))]
    let reach_on = || false;
    // Writes through views mark their pages: copy-backs compare only those
    // (`crate::shadow::copy_back_marks`).
    // Under Wine (D3DMetal), 64-bit image atomics run under locks: its own
    // leave the texels untouched (`emit`, "Atomic locks"). On a host of
    // 32-lane waves, wave64 programs run in halves (`build` keys on it).
    // Which lanes take those locks matters only where there are locks: off
    // elsewhere, so that the switch then makes no cache entries of its own.
    let lock_writers = if atomic_locks() {
        crate::mac_switches::lock_writers(under_wine())
    } else {
        [false; 2]
    };
    winmac_shader::emit::Options {
        view_marks: !crate::metal::on(),
        atomic_locks: atomic_locks(),
        atomic_lock_rounds: atomic_lock_rounds(),
        atomic_umax: atomic_umax(),
        bias_as_gradients: bias_as_gradients(),
        host_wave32: host_wave32(),
        narrow_waves: narrow_waves(),
        halves_local: halves_local(),
        halves_shared_lds: halves_shared_lds(),
        early_depth: crate::mac_switches::early_depth(under_wine()),
        atomic_lock_helpers: lock_writers[0],
        atomic_lock_keys: lock_writers[1],
        reach: reach_on(),
        lds_order: false,
        halves_exchange: crate::mac_switches::exchange(),
        uav_size_level0: crate::mac_switches::uav_size_level0(),
        // Per program (`host_shader_with`, `WINMAC_CONSERVATIVE_HIZ`).
        min_gather_samples: false,
        // Per program (`host_shader_with`, `host_linked`; `WINMAC_CUBE_ARRAYS`).
        cube_arrays: false,
        halves_walk: crate::mac_switches::walk(),
        halves_across: crate::mac_switches::across(),
        wide_loads: crate::mac_switches::wide_loads(),
        f16_host: crate::mac_switches::f16_host(),
        native_f16_rne: crate::metal::on() && crate::mac_switches::native_f16_rne(),
        native_f16: crate::mac_switches::native_f16(),
        f16_lean: crate::mac_switches::f16_lean(),
        f16_const: crate::mac_switches::f16_const(),
        light_descalar: crate::mac_switches::light_descalar(),
        lazy_mat_sink: crate::mac_switches::lazy_mat_sink(),
        counted_loops: crate::mac_switches::counted_loops(),
        no_loop_discard: crate::mac_switches::no_loop_discard(),
        meet_together: crate::mac_switches::meet_together(),
        join_reads: crate::mac_switches::join_reads(),
        remat_ro: crate::mac_switches::remat_ro(),
        remat_cheap: crate::mac_switches::remat_cheap(),
        tgsm_spill: crate::mac_switches::tgsm_spill(),
        first_lane: crate::mac_switches::first_lane(),
        typed_fuse: crate::mac_switches::typed_fuse(),
        typed_gap: crate::mac_switches::typed_gap(),
        quad_swap: crate::mac_switches::quad_swap(),
        bvh_miss: crate::mac_switches::bvh_miss(),
        ray_queries: crate::mac_switches::ray_queries(),
        ray_own_lanes: crate::mac_switches::ray_own_lanes(),
        bvh_branch: crate::mac_switches::bvh_branch(),
        lds_rounds: crate::mac_switches::lds_rounds(),
        lds_waits: crate::mac_switches::lds_waits(),
        descriptor_as_data: descriptor_as_data(),
        halves_whole_wave: crate::mac_switches::whole_wave(),
        // Per program (`host_shader_with`, `WINMAC_HALVES_WHOLE_WAVE_LDS`).
        halves_whole_wave_no_lds: false,
        halves_group_skip: crate::mac_switches::group_skip(),
        code_table_loads: crate::mac_switches::code_table_loads(),
        fast_constants: crate::metal::on() && crate::mac_switches::fast_constants(),
        cross_page_reads: crate::mac_switches::cross_page_reads(),
        // Per program (`host_shader_with`, `WINMAC_EXPOSURE_REALTIME`).
        frame_seconds_at: None,
        // Only for the BVH builder's pipelines, which ask for it
        // (`crate::pipeline::builder`).
        thread_counts: false,
        halves_uniform_strict: crate::mac_switches::uniform_strict(),
        uniform_first: crate::mac_switches::uniform_first(),
        texture_width_waterfall: crate::metal::on() && crate::mac_switches::texture_width_waterfall(),
        guarded_texture_waterfall: crate::metal::on() && crate::mac_switches::guarded_texture_waterfall(),
        lds_bounds_elision: crate::metal::on() && crate::mac_switches::lds_bounds_elision(),
        wave64_ballot_reuse: crate::metal::on() && crate::mac_switches::wave64_ballot_reuse(),
        atomic_native: atomic_locks() && crate::mac_switches::native_atomics(),
        ray_strict: crate::mac_switches::ray_strict(),
        nan_bits: crate::mac_switches::nan_bits(),
        halves_order: false,
        shader_clean: crate::mac_switches::shader_clean(),
        fast_math: crate::mac_switches::fast_math(),
        halves_fast_first: crate::mac_switches::fast_first(),
        halves_exec_ballot: crate::mac_switches::exec_ballot(),
        first_active: crate::mac_switches::first_active(),
        fast_flush: crate::mac_switches::fast_flush(),
        fast_minmax: crate::mac_switches::fast_minmax(),
        fast_legacy_mul: crate::mac_switches::fast_legacy_mul(),
        dxil_fast_math: crate::mac_switches::dxil_fast_math(),
        // Per program (`host_shader_with`, `WINMAC_UNFENCED_READS`).
        first_reads: false,
        reflection_limit: None,
        // mac (prep115): `WINMAC_READ_MARKS`, `WINMAC_WRITE_MARKS`.
        no_read_marks: crate::marks::read_marks() == crate::marks::ReadMarks::Off,
        no_write_marks: !crate::marks::write_marks(),
        host_read_marks: crate::marks::host_on(),
        read_marks_verify: crate::marks::read_marks() == crate::marks::ReadMarks::Verify,
        // Only for a rectangle list's second vertex program (`crate::pipeline::rect_direct`).
        rect_corners: false,
        // No draw takes its meshes from memory yet (`winmac_shader::emit::MeshMemory`).
        mesh_memory: false,
    }
}

/// Game-specific (`WINMAC_CONSERVATIVE_HIZ`, on unless `0`):
/// the program that makes the first level of the occlusion depth pyramid
/// takes 3x3 point taps of the depth per texel, which covers a texel's
/// footprint only when the depth is exactly 3 times the pyramid (1536 wide
/// for its 512). At other sizes (1280x720 into 512x256) a texel misses up to
/// a column and a row of the pixels it covers and can hold a nearer depth
/// than they do, so objects behind thin gaps (distant trees) may be culled
/// on some frames and not others as the camera jitter moves them. Each tap
/// read as the minimum of the 2x2 texels around it
/// (`Options::min_gather_samples`) makes the 3x3 taps cover every pixel of
/// the footprint (and a few beyond, which only keeps more objects).
/// A minimum-reduction sampler would do the same, but D3DMetal ignores the
/// reduction of this static sampler (measured: the level
/// then matched plain bilinear filtering in every texel).
fn conservative_hiz(container: &[u8]) -> bool {
    const BUILD: &str = "2dc60219";
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WINMAC_CONSERVATIVE_HIZ").is_none_or(|v| v != "0"))
        && blake3::hash(container).to_hex().starts_with(BUILD)
}

/// Whether the positions' pool is on (`WINMAC_METAL_RT_POSITIONS_MB`, `crate::metal::rt`): a translation that
/// reads its hits' vertices from it is used only then. The native shader preparation (macOS) has no pool and answers
/// as the game will: the answer is in the key, and the game does not find entries made under the other one.
fn positions_pool() -> bool {
    #[cfg(windows)]
    return crate::metal::rt::positions_on();
    #[cfg(target_os = "macos")]
    return crate::mac_switches::rt_positions_mb() != 0;
    #[cfg(not(any(windows, target_os = "macos")))]
    false
}

/// Code words of a program to replace before it is translated; the changed program is cached under a key of its own.
/// `WINMAC_RAIN_LAYER`'s two ([`RAIN_LAYER`]) and `WINMAC_GLASS_SMOOTH`'s one ([`falloff_words`]).
fn code_edits(container: &[u8]) -> Option<Vec<CodeEdit>> {
    let (rain, glass) = (crate::mac_switches::rain_layer(), crate::mac_switches::glass_smooth());
    if !rain && glass.is_none() {
        return None;
    }
    let hash = blake3::hash(container).to_hex();
    let bytes = |words: &[u32]| words.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
    let edit = |old: &[u32], new: &[u32], places| CodeEdit { old: bytes(old), new: bytes(new), places };
    // Not beside reflections at the full size: every pixel owns a ray then, and that program gets its corrections instead.
    if let Some(times) = glass.filter(|_| hash.starts_with(GLASS_RESOLVE) && !crate::full_reflections::on()) {
        return Some(falloff_words(times).iter().map(|(old, new, places)| edit(old, new, *places)).collect());
    }
    let of_program = RAIN_LAYER.iter().filter(|(h, ..)| rain && hash.starts_with(h));
    let edits: Vec<_> = of_program.map(|(_, old, new)| edit(&[*old], &[*new], 1)).collect();
    (!edits.is_empty()).then_some(edits)
}

/// `WINMAC_GLASS_SMOOTH`: the program that makes the reflections on glass, traced at half size each way, full size and
/// blends them with the frames before (`CS_TemporalResolve1_Alpha`).
const GLASS_RESOLVE: &str = "34992f2b65a789a5";

/// One pixel of each four owns a ray; the others, and every pixel that finds no past of its own, take the mean of the
/// nine nearest rays, each with the weight `1 / (1 + 5 d2)` (d2: the squared distance in pixels), so mostly one ray's
/// value. Here the 5 is divided by `times`. It is the literal of `v_fma_f16 v30, v30, 5.0, 1.0` (three times in the
/// program) and of the same with `v27` (twice): the loops for few rays and for many.
fn falloff_words(times: f32) -> [([u32; 3], [u32; 3], usize); 2] {
    const FIVE: u32 = 0x4500;
    let falloff = u32::from(half(5.0 / times));
    let words = |fma: [u32; 2], literal| [fma[0], fma[1], literal];
    [([0xD74B_001E, 0x03C9_FF1E], 3), ([0xD74B_001B, 0x03C9_FF1B], 2)]
        .map(|(fma, places)| (words(fma, FIVE), words(fma, falloff), places))
}

/// `v` as a 16-bit float, rounded down; `v` is between 2^-14 and 65504.
fn half(v: f32) -> u16 {
    (((v.to_bits() >> 13) & 0x3_FFFF) - (112 << 10)) as u16
}

/// `WINMAC_RAIN_LAYER`: the pixel programs of a raindrop's refraction and of its colour, and the one code word that is
/// another then. It moves 1 into the second output's alpha; the layer needs there what the drop lets through (of the
/// colour's three parts, the green one).
pub(crate) const RAIN_LAYER: [(&str, u32, u32); 2] = [
    ("89e9ab1395b5d1c9", 0x7E10_02F2, 0x7E10_030F), // v_mov_b32 v8, 1.0: v15
    ("175b7bea0cfc9a9c", 0x7E16_02F2, 0x7E16_0301), // v_mov_b32 v11, 1.0: v1
];

/// The translation of a console shader container, from the cache when
/// there is one, and whether it came from there.
pub fn host_shader(container: &[u8]) -> (Result<HostShader, String>, bool) {
    host_shader_with(container, runtime_options())
}

/// [`host_shader`] made from `options` instead of this run's (cached under
/// their own key): the BVH builder's own forms (`crate::pipeline::builder`).
pub(crate) fn host_shader_with(
    container: &[u8],
    options: winmac_shader::emit::Options,
) -> (Result<HostShader, String>, bool) {
    let edits = code_edits(container);
    let mut options = options;
    // One program at a time, if the switch lists hashes (mac).
    options.uav_size_level0 = crate::mac_switches::uav_size_level0_for(container);
    // A program's walks as host ray queries (mac): not a replaced program's, and one program at
    // a time if the switch lists hashes.
    options.ray_queries = crate::mac_switches::ray_queries_for(container);
    // The order switches, per program when they list hashes (mac).
    options.lds_order = crate::mac_switches::lds_order_for(container);
    options.halves_order = crate::mac_switches::halves_order_for(container);
    // Its first reads of the textures it writes without a fence, in the programs asked for
    // (`WINMAC_UNFENCED_READS`).
    options.first_reads = crate::first_reads::asked_for(container);
    // The depth pyramid build's taps as minimum gathers (`WINMAC_CONSERVATIVE_HIZ`).
    options.min_gather_samples = conservative_hiz(container);
    if options.min_gather_samples {
        tracing::info!("depth pyramid build: taps read as minimum gathers");
    }
    // The far lamps' programs, whose light shapes are an array of cubes (`WINMAC_CUBE_ARRAYS`).
    options.cube_arrays = crate::mac_switches::cube_arrays()
        && winmac_shader::emit::reads_cube_array(&blake3::hash(container).to_hex()[..16]);
    // The whole-wave switch's LDS part, if a list leaves this program out.
    options.halves_whole_wave_no_lds =
        options.halves_whole_wave && !crate::mac_switches::whole_wave_lds_for(container);
    // The auto-exposure's step from the host's clock (mac, only that program).
    let rule = crate::exposure_rate::rule();
    if rule != crate::exposure_rate::Rule::Off {
        options.frame_seconds_at =
            crate::exposure_rate::step_byte_for(rule, &blake3::hash(container).to_hex()[..16]);
    }
    // The programs that keep 0 times anything at 0 (`WINMAC_KEEP_LEGACY_ZERO`).
    options = crate::legacy_mul::options_for(options, || [Some(*blake3::hash(container).as_bytes())]);
    // The programs of the kept indirect light, with the console's number limits (`WINMAC_LIGHT_LIMITS`).
    options = crate::light_limits::options_for(options, container);
    // The programs whose lanes go round what they do not need (`WINMAC_LANE_BRANCHES`).
    options = crate::lane_branches::options_for(options, || *blake3::hash(container).as_bytes());
    // The screen effects left out at the switches' request (`crate::postfx`): only a program
    // they change is translated without them, under a key of its own (below).
    let strips = crate::postfx::strips(container);
    // The water's fixes (`winmac_shader::emit::with_water_fixes`): only the programs they are
    // for, under a key of their own (below).
    let water = water_fix_on()
        && winmac_shader::emit::water_fixes_for(&blake3::hash(container).to_hex()[..16]);
    // The fog classifier's fix, through the same mechanism, under its own key.
    let fog = fog_fix_on() && winmac_shader::emit::fog_fix_for(&blake3::hash(container).to_hex()[..16]);
    // The makeup blur's reads stop at their view's end (`winmac_shader::emit::with_view_ends`), likewise.
    let bounded = makeup_fix_on() && winmac_shader::emit::view_ends_for(&blake3::hash(container).to_hex()[..16]);
    // The reflections' programs made for the full render size as well, under a key of their own (below).
    let full = crate::full_reflections::on()
        && winmac_shader::emit::full_reflections_for(&blake3::hash(container).to_hex()[..16]);
    let translate = |c: &[u8]| {
        // The water's and the fog classifier's fixes wrap every translation of this program (below).
        let translate = |opts: winmac_shader::emit::Options| {
            winmac_shader::native::CODE_EDITS.set(edits.clone().unwrap_or_default());
            let make = |full| {
                winmac_shader::emit::with_postfx_strips(strips, || {
                    winmac_shader::emit::with_water_fixes(water || fog, || {
                        winmac_shader::emit::with_view_ends(bounded, || {
                            winmac_shader::emit::with_full_reflections(full, || winmac_shader::emit::translate_with(c, opts))
                        })
                    })
                })
            };
            let made = match make(full) {
                // Better the program as it is, with its faults at the full size, than none.
                Err(why) if full => {
                    tracing::warn!(hash = %&blake3::hash(c).to_hex()[..16], %why, "WINMAC_FULL_REFLECTIONS: this program is translated as it is");
                    make(false)
                }
                made => made,
            };
            winmac_shader::native::CODE_EDITS.set(Vec::new());
            if edits.is_some() {
                tracing::info!(hash = %&blake3::hash(c).to_hex()[..16], changed = winmac_shader::native::CODE_EDITED.take(), "a program changed for WINMAC_RAIN_LAYER or WINMAC_GLASS_SMOOTH translated");
            }
            made
        };
        let made = translate(options);
        // A translation that reads its hits' vertices reads them from the positions' pool
        // (`winmac_shader::emit::queries::SLOT_POOL`, bound as for a replacement that declares
        // `positions`): with no pool the program's walks stay as they are.
        let reads_pool = |h: &HostShader| h.root_uavs.contains(&winmac_shader::emit::queries::SLOT_POOL);
        let made = match made {
            Ok(h) if options.ray_queries && reads_pool(&h) && !positions_pool() => {
                let hash = blake3::hash(c).to_hex()[..16].to_owned();
                tracing::info!(hash = %hash, "ray queries: not used for this program: it reads its hits' vertices and there is no positions' pool (WINMAC_METAL_RT_POSITIONS_MB)");
                let _ = winmac_shader::emit::queries::last_why();
                let _ = winmac_shader::emit::queries::last_taken();
                let plain = winmac_shader::emit::Options { ray_queries: false, ..options };
                translate(plain)
            }
            made => made,
        };
        // `WINMAC_RAY_QUERIES=1`: which programs trace by their own translation, and why another does not.
        if options.ray_queries {
            let hash = blake3::hash(c).to_hex()[..16].to_owned();
            let slots = winmac_shader::emit::queries::SLOT_STRUCTURE..winmac_shader::emit::queries::SLOT_STRUCTURE + winmac_shader::emit::queries::STRUCTURES;
            let taken = winmac_shader::emit::queries::last_taken();
            match (&made, winmac_shader::emit::queries::last_why()) {
                (Ok(h), _) if taken || h.root_srvs.iter().any(|s| slots.contains(s)) => {
                    tracing::info!(hash = %hash, "ray queries: the program's walks are translated as host ray queries")
                }
                (_, Some(why)) => tracing::info!(hash = %hash, why = %why, "ray queries: not used for this program"),
                _ => {}
            }
        }
        if options.first_reads {
            crate::first_reads::note(c, winmac_shader::emit::last_first_reads());
        }
        made.map_err(|e| e.to_string())
    };
    // Diagnostic (`WINMAC_HALVES_REPORT=<16-digit hashes>`, comma list, or `all`): these
    // programs are translated again, past the cache, and the log says how their wave64 halves
    // were handled.
    if let Ok(list) = std::env::var("WINMAC_HALVES_REPORT") {
        let hash = blake3::hash(container).to_hex()[..16].to_owned();
        if list == "all" || list.split(',').any(|h| h.trim() == hash) {
            let made = translate(container);
            let report = winmac_shader::emit::last_halves_report();
            tracing::info!(hash = %hash, ok = made.is_ok(), report = ?report, "halves report");
            return (made, false);
        }
    }
    let build = translation_build(options);
    let edited = edits.as_ref().map(|e| {
        let mut h = blake3::Hasher::new();
        h.update(build);
        e.iter().for_each(|e| { h.update(&e.old).update(&e.new); });
        *h.finalize().as_bytes()
    });
    let build = edited.as_ref().unwrap_or(build);
    // A program `WINMAC_SHADER_REPLACE` names: its translation under a key of its own, with its
    // replacement's bytes in it (`crate::shader_replace::cache_key`); unset, the key is as before.
    let replaced = crate::shader_replace::cache_key(container).map(|replacement| {
        let mut h = blake3::Hasher::new();
        h.update(build);
        h.update(&replacement);
        *h.finalize().as_bytes()
    });
    let build = replaced.as_ref().unwrap_or(build);
    // A program with screen effects left out: its own key over that one; none, the key is as before.
    let stripped = strips.any().then(|| crate::postfx::key(build, strips));
    if stripped.is_some() {
        tracing::info!(
            hash = %&blake3::hash(container).to_hex()[..16],
            depth_of_field = !strips.dof,
            vignette = !strips.vignette,
            dark_edges = !strips.gradient,
            heat_haze = !strips.heat_haze,
            "screen effects left out of this program"
        );
    }
    let build = stripped.as_ref().unwrap_or(build);
    // A program the water's fixes change: its own key over that one.
    let watered = water.then(|| {
        tracing::info!(hash = %&blake3::hash(container).to_hex()[..16], "water fixes in this program");
        let mut h = blake3::Hasher::new();
        h.update(build);
        h.update(b"water fixes 1");
        *h.finalize().as_bytes()
    });
    let build = watered.as_ref().unwrap_or(build);
    // A program the fog classifier's fix changes: its own key over that one.
    let fogged = fog.then(|| {
        tracing::info!(hash = %&blake3::hash(container).to_hex()[..16], "fog fix in this program");
        let mut h = blake3::Hasher::new();
        h.update(build);
        h.update(b"fog fix 1");
        *h.finalize().as_bytes()
    });
    let build = fogged.as_ref().unwrap_or(build);
    // A program whose reads stop at their view's end: its own key over that one.
    let ended = bounded.then(|| {
        tracing::info!(hash = %&blake3::hash(container).to_hex()[..16], "makeup fix in this program");
        let mut h = blake3::Hasher::new();
        h.update(build);
        h.update(b"view ends 1");
        *h.finalize().as_bytes()
    });
    let build = ended.as_ref().unwrap_or(build);
    // A program made for reflections at the full render size: its own key over that one.
    let filled = full.then(|| {
        tracing::info!(hash = %&blake3::hash(container).to_hex()[..16], "full size reflections in this program");
        let mut h = blake3::Hasher::new();
        h.update(build);
        h.update(b"full reflections 1");
        *h.finalize().as_bytes()
    });
    let build = filled.as_ref().unwrap_or(build);
    match CACHE.get() {
        Some(cache) => cached(cache, build, container, translate),
        None => (translate(container), false),
    }
}

/// The water's fixes, on unless `WINMAC_WATER_FIX=0` (read once).
fn water_fix_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("WINMAC_WATER_FIX").map_or(true, |v| v.trim() != "0");
        tracing::info!(on, "water fixes (WINMAC_WATER_FIX)");
        on
    })
}

/// The makeup blur's fix, off unless `WINMAC_MAKEUP_FIX=1` (read once).
fn makeup_fix_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("WINMAC_MAKEUP_FIX").is_ok_and(|v| v.trim() == "1");
        if on {
            tracing::info!("makeup fix (WINMAC_MAKEUP_FIX=1): the makeup blur reads nothing past its view");
        }
        on
    })
}

/// The fog classifier's fix, on unless `WINMAC_FOG_FIX=0` (read once).
fn fog_fix_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("WINMAC_FOG_FIX").map_or(true, |v| v.trim() != "0");
        tracing::info!(on, "fog fix (WINMAC_FOG_FIX)");
        on
    })
}

/// Linked translation of a mesh shader and optional paired pixel shader,
/// cached on disk by `(translation_build, mesh_hash, pixel_hash, merge_rows)`.
/// `load` runs only on cache misses so warm hits avoid cloning raw containers.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn host_linked(
    mesh_hash: &[u8; 32],
    pixel_hash: Option<&[u8; 32]>,
    options: winmac_shader::emit::Options,
    merge_rows: u8,
    load: impl Fn() -> (Vec<u8>, Option<Vec<u8>>) + Send + Sync,
) -> (Result<(HostShader, Option<HostShader>), String>, bool) {
    // Per program, as in `host_shader_with`; only a pixel program's translation asks for it.
    let options = winmac_shader::emit::Options {
        cube_arrays: crate::mac_switches::cube_arrays()
            && pixel_hash.is_some_and(|h| winmac_shader::emit::reads_cube_array(&blake3::Hash::from(*h).to_hex()[..16])),
        ..options
    };
    let input = linked_key(translation_build(options), mesh_hash, pixel_hash, merge_rows);
    let translate = move || {
        let (mesh, pixel) = load();
        winmac_shader::emit::translate_linked(&mesh, pixel.as_deref(), options, merge_rows)
            .map_err(|e| e.to_string())
    };
    match CACHE.get() {
        Some(cache) => cached_linked(cache, &input, translate),
        None => (translate(), false),
    }
}

#[cfg(any(windows, target_os = "macos", test))]
fn linked_key(
    build: &[u8; 32],
    mesh_hash: &[u8; 32],
    pixel_hash: Option<&[u8; 32]>,
    merge_rows: u8,
) -> Vec<u8> {
    let mut input = Vec::with_capacity(32 + 32 + 1 + 32 + 1);
    input.extend_from_slice(build);
    input.extend_from_slice(mesh_hash);
    input.push(u8::from(pixel_hash.is_some()));
    input.extend_from_slice(pixel_hash.unwrap_or(&[0; 32]));
    input.push(merge_rows);
    input
}

#[cfg(any(windows, target_os = "macos", test))]
struct TranslateLinked<F> {
    translate: F,
    ran: AtomicBool,
    made: Mutex<Option<Result<(HostShader, Option<HostShader>), String>>>,
}

#[cfg(any(windows, target_os = "macos", test))]
impl<F: Fn() -> Result<(HostShader, Option<HostShader>), String> + Send + Sync> Converter
    for TranslateLinked<F>
{
    fn id(&self) -> &'static str {
        "shader.linked"
    }
    fn version(&self) -> u32 {
        1
    }
    fn convert(&self, _input: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.ran.store(true, Ordering::Relaxed);
        let made = (self.translate)();
        let bytes = encode_linked(&made);
        *self.made.lock().unwrap_or_else(|e| e.into_inner()) = Some(made);
        Ok(bytes)
    }
}

#[cfg(any(windows, target_os = "macos", test))]
fn cached_linked(
    cache: &Cache,
    input: &[u8],
    translate: impl Fn() -> Result<(HostShader, Option<HostShader>), String> + Send + Sync,
) -> (Result<(HostShader, Option<HostShader>), String>, bool) {
    let converter = TranslateLinked {
        translate,
        ran: AtomicBool::new(false),
        made: Mutex::new(None),
    };
    let take_made = || converter.made.lock().unwrap_or_else(|e| e.into_inner()).take();
    for _ in 0..2 {
        let Ok(path) = cache.get_or_convert(&converter, input) else { break };
        if let Some(pair) = take_made() {
            MISSES.fetch_add(1, Ordering::Relaxed);
            return (pair, false);
        }
        if let Some(pair) = crate::read_file(&path).ok().and_then(|b| decode_linked(&b)) {
            let hit = !converter.ran.load(Ordering::Relaxed);
            (if hit { &HITS } else { &MISSES }).fetch_add(1, Ordering::Relaxed);
            return (pair, hit);
        }
        let _ = std::fs::remove_file(&path);
    }
    MISSES.fetch_add(1, Ordering::Relaxed);
    (take_made().unwrap_or_else(|| (converter.translate)()), false)
}

/// [`translation_build`]'s part for the marks (mac, prep115): each kind of
/// mark left out, and read marks left to the host (and checked), add their
/// own words; both kept in the shader, as before, nothing.
fn marks_key(key: [u8; 32], options: winmac_shader::emit::Options) -> [u8; 32] {
    let host = options.host_read_marks;
    let verify = host && options.read_marks_verify;
    if !options.no_read_marks && !options.no_write_marks && !host {
        return key;
    }
    let mut h = blake3::Hasher::new();
    h.update(&key);
    if options.no_read_marks {
        h.update(b"no read marks");
    }
    if options.no_write_marks {
        h.update(b"no write marks");
    }
    if host {
        h.update(b"host read marks");
    }
    if verify {
        h.update(b"read marks verify");
    }
    *h.finalize().as_bytes()
}

/// The cache entry's converter: the build and the container in, the
/// encoded translation (or refusal) out. `ran` tells a miss from a hit;
/// `made` keeps a miss's translation, so the entry just written is not read
/// back (the first read of a new file costs about as much as a small
/// translation where a virus scanner looks at it: 0.5-3 ms here).
struct Translate<F> {
    translate: F,
    ran: AtomicBool,
    made: Mutex<Option<Result<HostShader, String>>>,
}

impl<F: Fn(&[u8]) -> Result<HostShader, String> + Send + Sync> Converter for Translate<F> {
    fn id(&self) -> &'static str {
        "shader.dxil"
    }
    fn version(&self) -> u32 {
        // The build fingerprint in the input does the versioning.
        1
    }
    fn convert(&self, input: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.ran.store(true, Ordering::Relaxed);
        let made = (self.translate)(&input[32..]);
        let bytes = encode(&made);
        *self.made.lock().unwrap_or_else(|e| e.into_inner()) = Some(made);
        Ok(bytes)
    }
}

fn cached(
    cache: &Cache,
    build: &[u8; 32],
    container: &[u8],
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
) -> (Result<HostShader, String>, bool) {
    let input = [&build[..], container].concat();
    let converter = Translate {
        translate,
        ran: AtomicBool::new(false),
        made: Mutex::new(None),
    };
    let made = || {
        converter
            .made
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    };
    for _ in 0..2 {
        let path = match cache.get_or_convert(&converter, &input) {
            Ok(path) => path,
            Err(e) => {
                tracing::warn!(error = format!("{e:#}"), "shader cache entry not written");
                break;
            }
        };
        if let Some(shader) = made() {
            MISSES.fetch_add(1, Ordering::Relaxed);
            tracing::debug!(path = %path.display(), "shader translated and cached");
            return (shader, false);
        }
        if let Some(shader) = crate::read_file(&path).ok().and_then(|b| decode(&b)) {
            let hit = !converter.ran.load(Ordering::Relaxed);
            let (counter, what) = if hit {
                (&HITS, "from the cache")
            } else {
                (&MISSES, "translated and cached")
            };
            counter.fetch_add(1, Ordering::Relaxed);
            tracing::debug!(path = %path.display(), "shader {what}");
            return (shader, hit);
        }
        tracing::debug!(path = %path.display(), "unreadable shader cache entry; translating again");
        let _ = std::fs::remove_file(&path);
    }
    MISSES.fetch_add(1, Ordering::Relaxed);
    // A translation whose entry could not be written is not made again.
    (
        made().unwrap_or_else(|| (converter.translate)(container)),
        false,
    )
}

const MAGIC: &[u8; 4] = b"VSH2";
#[cfg(any(windows, target_os = "macos", test))]
const LINKED_MAGIC: &[u8; 4] = b"VSL1";
/// A container that does not translate: the reason follows.
const REFUSED: &[u8; 4] = b"VSHE";
const STAGES: [HwStage; 8] = [
    HwStage::Ls,
    HwStage::Hs,
    HwStage::Es,
    HwStage::Gs,
    HwStage::Vs,
    HwStage::Ps,
    HwStage::Ms,
    HwStage::Cs,
];

fn root_code(r: RootType) -> u32 {
    match r {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 2,
        RootType::ImmediateSampler => 3,
        RootType::ResourceHeap => 4,
        RootType::SamplerHeap => 5,
        RootType::Other(x) => 6 + x,
    }
}

fn root_type(code: u32) -> RootType {
    match code {
        0 => RootType::Constants,
        1 => RootType::Descriptor,
        2 => RootType::Table,
        3 => RootType::ImmediateSampler,
        4 => RootType::ResourceHeap,
        5 => RootType::SamplerHeap,
        x => RootType::Other(x - 6),
    }
}

/// Little-endian words and length-prefixed lists; a refusal is its
/// reason's text.
fn encode(translation: &Result<HostShader, String>) -> Vec<u8> {
    match translation {
        Ok(s) => encode_host(s),
        Err(reason) => [REFUSED.as_slice(), reason.as_bytes()].concat(),
    }
}

fn encode_host(s: &HostShader) -> Vec<u8> {
    // Every field by name: a field added to `HostShader` must be added here
    // (and to `decode`).
    let HostShader {
        stage,
        dxil,
        user_data,
        samplers,
        static_samplers,
        root_cbvs,
        root_srvs,
        root_uavs,
        root_srv_bytes,
        memory,
        memory_writes,
        view_addresses,
        heap,
        heap_writes,
        view_marks,
        host_reads,
        reach,
    } = s;
    let mut out = MAGIC.to_vec();
    let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    let stage = STAGES.iter().position(|x| x == stage).unwrap_or(0) as u32;
    word(&mut out, stage);
    word(&mut out, dxil.len() as u32);
    out.extend(dxil);
    word(&mut out, user_data.len() as u32);
    for u in user_data {
        for v in [u.index, u32::from(u.slot), root_code(u.root), u.dword] {
            word(&mut out, v);
        }
    }
    word(&mut out, samplers.len() as u32);
    for sampler in samplers {
        for &v in sampler {
            word(&mut out, v);
        }
    }
    word(&mut out, static_samplers.len() as u32);
    for t in static_samplers {
        let [u, v, w] = t.address;
        let words = [
            t.filter,
            u,
            v,
            w,
            t.mip_lod_bias.to_bits(),
            t.max_anisotropy,
            t.comparison,
            t.border,
            t.min_lod.to_bits(),
            t.max_lod.to_bits(),
        ];
        for v in words {
            word(&mut out, v);
        }
    }
    for slots in [root_cbvs, root_srvs, root_uavs] {
        word(&mut out, slots.len() as u32);
        out.extend(slots);
    }
    word(&mut out, root_srv_bytes.len() as u32);
    for &(slot, end) in root_srv_bytes {
        word(&mut out, u32::from(slot));
        word(&mut out, end);
    }
    word(
        &mut out,
        u32::from(*memory)
            | u32::from(*memory_writes) << 1
            | u32::from(*view_addresses) << 2
            | u32::from(*heap) << 3
            | u32::from(*heap_writes) << 4
            | u32::from(*view_marks) << 5,
    );
    // mac (prep115): the read marks the host sets at a draw.
    word(&mut out, host_reads.len() as u32);
    for program in host_reads.iter() {
        word(&mut out, program.len() as u32);
        for &w in program {
            word(&mut out, w);
        }
    }
    // mac: what it touches, where that was asked for ([`translation_build`] keys on it).
    if let Some(reach) = reach {
        reach.encode().into_iter().for_each(|w| word(&mut out, w));
    }
    out
}

fn decode(bytes: &[u8]) -> Option<Result<HostShader, String>> {
    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }
        fn word(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }
        fn list(&mut self) -> Option<Vec<u8>> {
            let n = self.word()? as usize;
            Some(self.take(n)?.to_vec())
        }
    }
    if let Some(reason) = bytes.strip_prefix(REFUSED) {
        return Some(Err(String::from_utf8(reason.to_vec()).ok()?));
    }
    let mut r = Reader(bytes);
    if r.take(4)? != MAGIC {
        return None;
    }
    let stage = *STAGES.get(r.word()? as usize)?;
    let dxil = r.list()?;
    let n = r.word()? as usize;
    let mut user_data = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        user_data.push(UserData {
            index: r.word()?,
            slot: u8::try_from(r.word()?).ok()?,
            root: root_type(r.word()?),
            dword: r.word()?,
        });
    }
    let n = r.word()? as usize;
    let mut samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        samplers.push([r.word()?, r.word()?, r.word()?, r.word()?]);
    }
    let n = r.word()? as usize;
    let mut static_samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        static_samplers.push(StaticSampler {
            filter: r.word()?,
            address: [r.word()?, r.word()?, r.word()?],
            mip_lod_bias: f32::from_bits(r.word()?),
            max_anisotropy: r.word()?,
            comparison: r.word()?,
            border: r.word()?,
            min_lod: f32::from_bits(r.word()?),
            max_lod: f32::from_bits(r.word()?),
        });
    }
    let root_cbvs = r.list()?;
    let root_srvs = r.list()?;
    let root_uavs = r.list()?;
    let n = r.word()? as usize;
    let mut root_srv_bytes = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        root_srv_bytes.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    let memory = r.word()?;
    let n = r.word()? as usize;
    let mut host_reads = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        let len = r.word()? as usize;
        host_reads.push((0..len.min(4096)).map(|_| r.word()).collect::<Option<Vec<u32>>>()?);
    }
    let mut reach = Vec::with_capacity(r.0.len() / 4);
    while !r.0.is_empty() {
        reach.push(r.word()?);
    }
    let reach = match &reach[..] {
        [] => None,
        words => Some(std::sync::Arc::new(winmac_shader::reach::Reach::decode(words)?)),
    };
    Some(Ok(HostShader {
        stage,
        dxil,
        user_data,
        samplers,
        static_samplers,
        root_cbvs,
        root_srvs,
        root_uavs,
        root_srv_bytes,
        memory: memory & 1 != 0,
        memory_writes: memory & 2 != 0,
        view_addresses: memory & 4 != 0,
        heap: memory & 8 != 0,
        heap_writes: memory & 16 != 0,
        view_marks: memory & 32 != 0,
        host_reads: std::sync::Arc::new(host_reads),
        reach,
    }))
}

#[cfg(any(windows, target_os = "macos", test))]
fn encode_linked(translation: &Result<(HostShader, Option<HostShader>), String>) -> Vec<u8> {
    let (ms, ps) = match translation {
        Ok(pair) => pair,
        Err(reason) => return [REFUSED.as_slice(), reason.as_bytes()].concat(),
    };
    let ms_bytes = encode_host(ms);
    let ps_bytes = ps.as_ref().map(encode_host);
    let mut out = Vec::with_capacity(
        4 + 4 + ms_bytes.len() + 1 + ps_bytes.as_ref().map_or(0, |b| 4 + b.len()),
    );
    out.extend_from_slice(LINKED_MAGIC);
    out.extend_from_slice(&(ms_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&ms_bytes);
    match ps_bytes {
        Some(b) => {
            out.push(1);
            out.extend_from_slice(&(b.len() as u32).to_le_bytes());
            out.extend_from_slice(&b);
        }
        None => out.push(0),
    }
    out
}

#[cfg(any(windows, target_os = "macos", test))]
fn decode_linked(bytes: &[u8]) -> Option<Result<(HostShader, Option<HostShader>), String>> {
    if let Some(reason) = bytes.strip_prefix(REFUSED) {
        return Some(Err(String::from_utf8(reason.to_vec()).ok()?));
    }
    let rest = bytes.strip_prefix(LINKED_MAGIC)?;
    let (len, rest) = rest.split_at_checked(4)?;
    let ms_len = u32::from_le_bytes(len.try_into().ok()?) as usize;
    let (ms_raw, rest) = rest.split_at_checked(ms_len)?;
    let ms = decode(ms_raw)?.ok()?;
    let (&has_ps, rest) = rest.split_first()?;
    let (ps, rest) = match has_ps {
        0 => (None, rest),
        1 => {
            let (len, rest) = rest.split_at_checked(4)?;
            let ps_len = u32::from_le_bytes(len.try_into().ok()?) as usize;
            let (ps_raw, rest) = rest.split_at_checked(ps_len)?;
            (Some(decode(ps_raw)?.ok()?), rest)
        }
        _ => return None,
    };
    rest.is_empty().then_some(Ok((ms, ps)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names of the instructions `words` are.
    fn names(words: &[u32]) -> Vec<String> {
        const ENDPGM: u32 = 0xBF81_0000;
        let code: Vec<u8> = words.iter().chain(&[ENDPGM]).flat_map(|w| w.to_le_bytes()).collect();
        let insts = winmac_shader::gfx10::decode(&code).expect("whole instructions");
        insts[..insts.len() - 1].iter().map(|i| i.name().unwrap_or("?").to_owned()).collect()
    }

    /// `WINMAC_GLASS_SMOOTH` changes the literal of the title's own multiplication and nothing else.
    #[test]
    fn the_neighbours_of_a_glass_pixel_count_more_in_place() {
        for (old, new, _) in super::falloff_words(5.0) {
            assert_eq!((names(&old), names(&new)), (vec!["v_fma_f16".to_owned()], vec!["v_fma_f16".to_owned()]));
            assert_eq!((&old[..2], old[2], new[2]), (&new[..2], 0x4500, 0x3C00));
        }
        assert_eq!([1.0, 0.5, 5.0, 0.25, 0.1].map(super::half), [0x3C00, 0x3800, 0x4500, 0x3400, 0x2E66]);
    }

    /// The rounds are on wherever the locks are, `WINMAC_ATOMIC_LOCK_ROUNDS=0`
    /// turns them off, and without the locks there are none.
    #[test]
    fn lock_rounds_are_on_with_the_locks_unless_turned_off() {
        assert!(rounds_on(true, None), "on by default with the locks");
        assert!(rounds_on(true, Some("1")), "the old opt-in still works");
        assert!(!rounds_on(true, Some("0")), "0 goes back to the turns");
        assert!(!rounds_on(false, None), "no rounds without the locks");
        assert!(!rounds_on(false, Some("1")), "nor when asked for");
    }

    /// `WINMAC_BVH_MISS` changes the translation, so the cache keys on it;
    /// off, the key is the one without it.
    #[test]
    fn the_cache_keys_on_bvh_miss() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { bvh_miss: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { bvh_miss: false, ..off }));
    }

    /// `WINMAC_RAY_OWN_LANES` changes only programs whose walks are ray queries.
    #[test]
    fn the_cache_keys_on_the_own_lanes_of_ray_queries() {
        let off = winmac_shader::emit::Options::default();
        let own = winmac_shader::emit::Options { ray_own_lanes: true, ..off };
        assert_eq!(translation_build(off), translation_build(own));
        let queries = winmac_shader::emit::Options { ray_queries: true, ..off };
        assert_ne!(translation_build(queries), translation_build(winmac_shader::emit::Options { ray_queries: true, ..own }));
    }

    #[test]
    fn the_cache_keys_on_light_descalar() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { light_descalar: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
    }

    #[test]
    fn the_cache_keys_on_lazy_mat_sink() {
        let off = winmac_shader::emit::Options::default();
        let one = winmac_shader::emit::Options { lazy_mat_sink: 1, ..off };
        let two = winmac_shader::emit::Options { lazy_mat_sink: 2, ..off };
        assert_ne!(translation_build(off), translation_build(one));
        assert_ne!(translation_build(one), translation_build(two));
        assert_ne!(translation_build(off), translation_build(two));
    }

    #[test]
    fn the_cache_keys_on_counted_loops() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { counted_loops: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
    }

    #[test]
    fn the_cache_keys_on_no_loop_discard() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { no_loop_discard: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
    }

    #[test]
    fn the_cache_keys_on_meet_together() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { meet_together: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
    }

    #[test]
    fn the_cache_keys_on_join_reads() {
        let off = winmac_shader::emit::Options::default();
        let one = winmac_shader::emit::Options { join_reads: 1, ..off };
        let two = winmac_shader::emit::Options { join_reads: 2, ..off };
        assert_ne!(translation_build(off), translation_build(one));
        assert_ne!(translation_build(one), translation_build(two));
        assert_ne!(translation_build(off), translation_build(two));
    }

    #[test]
    fn the_cache_keys_on_remat_ro() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { remat_ro: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
    }

    #[test]
    fn the_cache_keys_on_remat_cheap() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { remat_cheap: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
    }

    #[test]
    fn the_cache_keys_on_each_tgsm_spill_level() {
        let off = winmac_shader::emit::Options::default();
        let one = winmac_shader::emit::Options { tgsm_spill: 1, ..off };
        let two = winmac_shader::emit::Options { tgsm_spill: 2, ..off };
        assert_ne!(translation_build(off), translation_build(one));
        assert_ne!(translation_build(one), translation_build(two));
        assert_ne!(translation_build(off), translation_build(two));
    }

    #[test]
    fn the_cache_keys_on_first_lane() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { first_lane: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
    }

    #[test]
    fn the_cache_keys_on_typed_fuse() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { typed_fuse: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
    }

    #[test]
    fn the_cache_keys_on_f16_lean_native_f16_and_fast_minmax() {
        let off = winmac_shader::emit::Options::default();
        assert_ne!(translation_build(off), translation_build(winmac_shader::emit::Options { f16_lean: true, ..off }));
        assert_ne!(translation_build(off), translation_build(winmac_shader::emit::Options { native_f16: true, ..off }));
        assert_ne!(translation_build(off), translation_build(winmac_shader::emit::Options { fast_minmax: true, ..off }));
        let fast = winmac_shader::emit::Options { fast_math: true, fast_flush: true, ..off };
        assert_ne!(translation_build(fast), translation_build(winmac_shader::emit::Options { fast_minmax: true, ..fast }));
    }

    /// Each switch that leaves work out changes translations, so each has a cache key of its own.
    #[test]
    fn the_cache_keys_on_the_switches_that_leave_work_out() {
        let off = winmac_shader::emit::Options::default();
        let on = [
            winmac_shader::emit::Options { texture_width_waterfall: true, ..off },
            winmac_shader::emit::Options { guarded_texture_waterfall: true, ..off },
            winmac_shader::emit::Options { lds_bounds_elision: true, ..off },
            winmac_shader::emit::Options { wave64_ballot_reuse: true, ..off },
        ];
        let keys: std::collections::HashSet<_> = on.iter().chain([&off]).map(|o| *translation_build(*o)).collect();
        assert_eq!(keys.len(), on.len() + 1);
    }

    /// The depth pyramid build's minimum gathers change its translation, so
    /// the cache keys on them; off, the key is the one without them.
    #[test]
    fn the_cache_keys_on_min_gather_samples() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { min_gather_samples: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { min_gather_samples: false, ..off }));
    }

    /// Reading a cube array as one (`Options::cube_arrays`) changes a
    /// translation, so the cache keys on it; off, the key is the one without.
    #[test]
    fn the_cache_keys_on_cube_arrays() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { cube_arrays: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { cube_arrays: false, ..off }));
    }

    /// `WINMAC_BVH_BRANCH` changes the translation, so the cache keys on
    /// it, each value apart; off, the key is the one without it.
    #[test]
    fn the_cache_keys_on_bvh_branch() {
        let off = winmac_shader::emit::Options::default();
        let one = winmac_shader::emit::Options { bvh_branch: 1, ..off };
        let two = winmac_shader::emit::Options { bvh_branch: 2, ..off };
        assert_ne!(translation_build(off), translation_build(one));
        assert_ne!(translation_build(off), translation_build(two));
        assert_ne!(translation_build(one), translation_build(two));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { bvh_branch: 0, ..off }));
    }

    /// `WINMAC_LDS_WAITS` changes the translation, so the cache keys on it;
    /// off, the key is the one without it.
    #[test]
    fn the_cache_keys_on_lds_waits() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { lds_waits: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { lds_waits: false, ..off }));
    }

    /// `WINMAC_DESCRIPTOR_AS_DATA` changes the translation, so the cache
    /// keys on it; off, the key is the one without it.
    #[test]
    fn the_cache_keys_on_descriptor_as_data() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { descriptor_as_data: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        let bvh = winmac_shader::emit::Options { bvh_miss: true, ..off };
        assert_ne!(translation_build(bvh), translation_build(winmac_shader::emit::Options { descriptor_as_data: true, ..bvh }));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { descriptor_as_data: false, ..off }));
    }

    /// `WINMAC_HALVES_WHOLE_WAVE` changes translations, so the cache keys on
    /// it; off, the key is the one without it.
    #[test]
    fn the_cache_keys_on_halves_whole_wave() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { halves_whole_wave: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { halves_whole_wave: false, ..off }));
    }

    /// `WINMAC_FIRST_ACTIVE_LANE` changes translations, so the cache keys on
    /// it; off, the key is the one without it.
    #[test]
    fn the_cache_keys_on_first_active() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { first_active: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        assert_ne!(translation_build(on), translation_build(winmac_shader::emit::Options { uniform_first: true, ..off }));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { first_active: false, ..off }));
    }

    /// `WINMAC_SHADER_CLEAN` changes translations, so the cache keys on it
    /// and on which passes; off, the key is the one without it.
    #[test]
    fn the_cache_keys_on_shader_clean() {
        let off = winmac_shader::emit::Options::default();
        let all = winmac_shader::emit::Options { shader_clean: winmac_shader::emit::clean::ALL, ..off };
        let dead = winmac_shader::emit::Options { shader_clean: winmac_shader::emit::clean::DEAD, ..off };
        assert_ne!(translation_build(off), translation_build(all));
        assert_ne!(translation_build(all), translation_build(dead));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { shader_clean: 0, ..all }));
    }

    /// The whole-wave switch without its LDS part is another translation,
    /// so the cache keys on it; off, the key is the one without it.
    #[test]
    fn the_cache_keys_on_halves_whole_wave_no_lds() {
        let on = winmac_shader::emit::Options { halves_whole_wave: true, ..Default::default() };
        let no_lds = winmac_shader::emit::Options { halves_whole_wave_no_lds: true, ..on };
        assert_ne!(translation_build(on), translation_build(no_lds));
        assert_eq!(translation_build(on), translation_build(winmac_shader::emit::Options { halves_whole_wave_no_lds: false, ..on }));
    }

    /// The form for dispatches counted in threads (`Options::thread_counts`)
    /// is another translation, so the cache keys on it; off, nothing changes.
    #[test]
    fn the_cache_keys_on_thread_counts() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { thread_counts: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { thread_counts: false, ..off }));
    }

    /// Buffer loads of the code's table (`Options::code_table_loads`) change
    /// the translation, so the cache keys on them; off, nothing changes.
    #[test]
    fn the_cache_keys_on_code_table_loads() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { code_table_loads: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { code_table_loads: false, ..off }));
    }

    /// Title-memory reads across a page (`Options::cross_page_reads`) change
    /// the translation, so the cache keys on them; off, nothing changes.
    #[test]
    fn the_cache_keys_on_cross_page_reads() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { cross_page_reads: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { cross_page_reads: false, ..off }));
    }

    /// The frame time in place of a constant dword
    /// (`Options::frame_seconds_at`) changes the translation, so the cache
    /// keys on it and on the byte; off, nothing changes.
    #[test]
    fn the_cache_keys_on_frame_seconds() {
        let off = winmac_shader::emit::Options::default();
        let on = |at| winmac_shader::emit::Options { frame_seconds_at: Some(at), ..off };
        assert_ne!(translation_build(off), translation_build(on(0x3a4)));
        assert_ne!(translation_build(on(0x3a4)), translation_build(on(0x3a8)));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { frame_seconds_at: None, ..off }));
    }

    /// Lane-dependent inputs kept out of the values one per console wave
    /// (`Options::halves_uniform_strict`) change translations, so the cache
    /// keys on it; off, the key is the one without it.
    #[test]
    fn the_cache_keys_on_halves_uniform_strict() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { halves_uniform_strict: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { halves_uniform_strict: false, ..off }));
    }

    /// Built-in constants of 16-bit sources as 16-bit numbers
    /// (`Options::f16_const`) change translations, so the cache keys on them;
    /// off, the key is the one without.
    #[test]
    fn the_cache_keys_on_f16_const() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { f16_const: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        let lean = winmac_shader::emit::Options { f16_lean: true, ..off };
        assert_ne!(translation_build(lean), translation_build(winmac_shader::emit::Options { f16_const: true, ..lean }));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { f16_const: false, ..off }));
    }

    /// Table constants read as constant buffers (`Options::fast_constants`)
    /// change translations, so the cache keys on them; off, the key is the
    /// one without.
    #[test]
    fn the_cache_keys_on_fast_constants() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { fast_constants: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { fast_constants: false, ..off }));
    }

    /// f16 results through the host's conversion (`Options::f16_host`)
    /// change translations, so the cache keys on them; off, the key is the
    /// one without.
    #[test]
    fn the_cache_keys_on_f16_host() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { f16_host: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        let wide = winmac_shader::emit::Options { wide_loads: true, ..off };
        assert_ne!(translation_build(wide), translation_build(winmac_shader::emit::Options { f16_host: true, ..wide }));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { f16_host: false, ..off }));
    }

    #[test]
    fn native_half_has_its_own_translation_key() {
        use winmac_shader::emit::Options;
        let off = Options::default();
        let native = Options { native_f16_rne: true, ..off };
        let legacy = Options { f16_host: true, ..off };
        assert_ne!(translation_build(native), translation_build(off));
        assert_ne!(translation_build(native), translation_build(legacy));
    }

    /// Typed accesses adding their view's gap (`Options::typed_gap`) change
    /// translations, so the cache keys on them; off, the key is the one
    /// without.
    #[test]
    fn the_cache_keys_on_typed_gap() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { typed_gap: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        assert_ne!(translation_build(on), translation_build(winmac_shader::emit::Options { f16_host: true, ..on }));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { typed_gap: false, ..off }));
    }

    /// Quad permutations as one quad operation (`Options::quad_swap`)
    /// change translations, so the cache keys on them, apart from the f16
    /// switch's; off, the key is the one without.
    #[test]
    fn the_cache_keys_on_quad_swap() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { quad_swap: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        let f16 = winmac_shader::emit::Options { f16_host: true, ..off };
        assert_ne!(translation_build(f16), translation_build(on));
        assert_ne!(translation_build(f16), translation_build(winmac_shader::emit::Options { quad_swap: true, ..f16 }));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { quad_swap: false, ..off }));
    }

    /// The UAV order across 32-lane halves (`Options::halves_order`)
    /// changes translations, so the cache keys on it; off, the key is the
    /// one without it.
    #[test]
    fn the_cache_keys_on_halves_order() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { halves_order: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        let strict = winmac_shader::emit::Options { halves_uniform_strict: true, ..off };
        assert_ne!(translation_build(strict), translation_build(winmac_shader::emit::Options { halves_order: true, ..strict }));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { halves_order: false, ..off }));
    }

    /// First reads through read-only views (`Options::first_reads`) change
    /// translations, so the cache keys on them; off, the key is the one
    /// without them.
    #[test]
    fn the_cache_keys_on_first_reads() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { first_reads: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { first_reads: false, ..off }));
    }

    /// The float shortcuts (`Options::fast_math`) change translations, so
    /// the cache keys on them; off, the key is the one without them.
    #[test]
    fn the_cache_keys_on_fast_math() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { fast_math: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        let ordered = winmac_shader::emit::Options { halves_order: true, ..off };
        assert_ne!(translation_build(ordered), translation_build(winmac_shader::emit::Options { fast_math: true, ..ordered }));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { fast_math: false, ..off }));
    }

    /// The first lane handed over at one barrier
    /// (`Options::halves_fast_first`) changes translations, so the cache
    /// keys on it; off, the key is the one without it.
    #[test]
    fn the_cache_keys_on_halves_fast_first() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { halves_fast_first: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        let fast = winmac_shader::emit::Options { fast_math: true, ..off };
        assert_ne!(translation_build(fast), translation_build(winmac_shader::emit::Options { halves_fast_first: true, ..fast }));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { halves_fast_first: false, ..off }));
    }

    /// No flush of values that cannot be denormals (`Options::fast_flush`)
    /// changes translations, so the cache keys on it; off, the key is the
    /// one without it.
    #[test]
    fn the_cache_keys_on_fast_flush() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { fast_flush: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        let fast = winmac_shader::emit::Options { fast_math: true, ..off };
        assert_ne!(translation_build(fast), translation_build(winmac_shader::emit::Options { fast_flush: true, ..fast }));
        assert_eq!(translation_build(off), translation_build(winmac_shader::emit::Options { fast_flush: false, ..off }));
    }

    #[test]
    fn glass_highlights_get_separate_cache_keys() {
        let off = winmac_shader::emit::Options::default();
        let limit = |value: f32| winmac_shader::emit::Options { reflection_limit: Some(value.to_bits()), ..off };
        assert_ne!(translation_build(off), translation_build(limit(0.25)));
        assert_ne!(translation_build(limit(0.25)), translation_build(limit(0.5)));
    }

    /// Each kind of mark left out (mac, prep115: `WINMAC_READ_MARKS=0`,
    /// `WINMAC_WRITE_MARKS=0`), and read marks left to the host
    /// (`WINMAC_READ_MARKS=host`, `verify`), change translations, so the
    /// cache keys on each apart; both kept in the shader, the key is the
    /// one before the switches.
    #[test]
    fn the_cache_keys_on_the_marks_left_out() {
        let marks = winmac_shader::emit::Options { view_marks: true, ..Default::default() };
        let no_read = winmac_shader::emit::Options { no_read_marks: true, ..marks };
        let no_write = winmac_shader::emit::Options { no_write_marks: true, ..marks };
        let neither = winmac_shader::emit::Options { no_read_marks: true, ..no_write };
        let host = winmac_shader::emit::Options { host_read_marks: true, ..marks };
        let verify = winmac_shader::emit::Options { read_marks_verify: true, ..host };
        let keys = [marks, no_read, no_write, neither, host, verify].map(translation_build);
        for i in 0..keys.len() {
            for j in i + 1..keys.len() {
                assert_ne!(keys[i], keys[j], "{i} and {j}");
            }
        }
        assert_eq!(marks_key(*build(), marks), *build(), "both kept: the key before the switches");
        let lone_verify = winmac_shader::emit::Options { read_marks_verify: true, ..marks };
        assert_eq!(translation_build(lone_verify), translation_build(marks), "verify alone is nothing");
    }

    fn shader() -> HostShader {
        HostShader {
            stage: HwStage::Ps,
            dxil: b"DXBC and the rest".to_vec(),
            user_data: vec![UserData {
                index: 8,
                slot: 1,
                root: RootType::Table,
                dword: 0,
            }],
            samplers: vec![[0x400, 0xc0_0000, 0x18f0_0000, 0]],
            static_samplers: vec![StaticSampler::from_words([
                0x400,
                0xc0_0000,
                0x18f0_0000,
                0,
            ])],
            root_cbvs: vec![2],
            root_srvs: vec![0, 3],
            root_uavs: vec![4],
            root_srv_bytes: vec![(1, 48), (5, 16384)],
            memory: true,
            memory_writes: true,
            view_addresses: true,
            heap: true,
            heap_writes: true,
            view_marks: true,
            // mac (prep115): slot 3 + user dword 2, and user dword 9 >> 5.
            host_reads: std::sync::Arc::new(vec![vec![0, 3, 1, 2, 2], vec![1, 9, 0, 5, 9]]),
            reach: None,
        }
    }

    /// What a program touches comes back with it; asked for, translations have entries of their own, and not asked
    /// for, an entry is what it was.
    #[test]
    fn a_program_s_reach_comes_back_from_the_cache() {
        use winmac_shader::reach::{Access, Kind, Node, Place, Reach};
        let reach = Reach {
            nodes: vec![Node::User(2), Node::Const(5)],
            accesses: vec![Access { write: true, kind: Kind::Texture, place: Place::Heap(1), span: None }],
            threads: [8, 8, 1],
            complete: true,
        };
        let told = HostShader { reach: Some(std::sync::Arc::new(reach)), ..shader() };
        let (with, without) = (encode_host(&told), encode_host(&shader()));
        assert_eq!(decode(&with), Some(Ok(told)));
        assert_eq!(decode(&without), Some(Ok(shader())));
        assert!(with.starts_with(&without));
        assert_eq!(decode(&with[..with.len() - 4]), None, "cut short");
        let off = winmac_shader::emit::Options::default();
        assert_ne!(translation_build(off), translation_build(winmac_shader::emit::Options { reach: true, ..off }));
    }

    #[test]
    fn translations_come_back_from_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let build = [7u8; 32];
        let container = b"a console container".as_slice();
        let runs = AtomicU64::new(0);
        let translate = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok(shader())
        };
        assert_eq!(
            cached(&cache, &build, container, translate),
            (Ok(shader()), false)
        );
        assert_eq!(
            cached(&cache, &build, container, translate),
            (Ok(shader()), true)
        );
        assert_eq!(runs.load(Ordering::Relaxed), 1, "the second came from disk");

        // Another build translates again.
        assert_eq!(
            cached(&cache, &[8; 32], container, translate).0,
            Ok(shader())
        );
        assert_eq!(runs.load(Ordering::Relaxed), 2);

        // A damaged entry is a miss, translated and stored again.
        for e in walk(dir.path()) {
            std::fs::write(e, b"VSH1 broken").unwrap();
        }
        assert_eq!(
            cached(&cache, &build, container, translate),
            (Ok(shader()), false)
        );
        assert_eq!(runs.load(Ordering::Relaxed), 3);
        assert_eq!(
            cached(&cache, &build, container, translate),
            (Ok(shader()), true)
        );
        assert_eq!(runs.load(Ordering::Relaxed), 3);

        // Refusals are stored with their reason, and not tried again.
        let fails = AtomicU64::new(0);
        let fail = |_: &[u8]| {
            fails.fetch_add(1, Ordering::Relaxed);
            Err::<HostShader, _>("unsupported".to_owned())
        };
        let refused = (Err("unsupported".to_owned()), false);
        assert_eq!(cached(&cache, &build, b"other", fail), refused);
        assert_eq!(cached(&cache, &build, b"other", fail), (refused.0, true));
        assert_eq!(fails.load(Ordering::Relaxed), 1);
    }

    /// A translation whose entry cannot be written (the cache folder is
    /// a file now) is handed back as it was made, not made again.
    #[test]
    fn a_translation_is_made_once_when_its_entry_cannot_be_written() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("cache");
        let cache = Cache::open(&root).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        std::fs::write(&root, b"not a folder").unwrap();
        let runs = AtomicU64::new(0);
        let translate = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok(shader())
        };
        assert_eq!(
            cached(&cache, &[7; 32], b"a container", translate),
            (Ok(shader()), false)
        );
        assert_eq!(runs.load(Ordering::Relaxed), 1);
    }

    /// The key's parts: a change to any of them (the translator's sources,
    /// this file's encoding, the loop limit, the host's wave width) makes
    /// another key, so no entry written before it is read.
    #[test]
    fn the_key_covers_translator_encoding_and_settings() {
        let k = key("0123456789abcdef", b"encoding", 1 << 20, false);
        assert_eq!(k, key("0123456789abcdef", b"encoding", 1 << 20, false));
        assert_ne!(k, key("0123456789abcdee", b"encoding", 1 << 20, false));
        assert_ne!(k, key("0123456789abcdef", b"encoding.", 1 << 20, false));
        assert_ne!(k, key("0123456789abcdef", b"encoding", 1 << 19, false));
        assert_ne!(k, key("0123456789abcdef", b"encoding", 1 << 20, true));
        assert_eq!(
            *build(),
            key(
                winmac_shader::SOURCE_HASH,
                ENCODING,
                winmac_shader::emit::loop_limit(),
                host_wave32()
            )
        );
        // Half-local reads (`WINMAC_HALVES_LOCAL=1`) and shared LDS in
        // halves (`WINMAC_HALVES_SHARED_LDS=1`) are entries of their own
        // in every combination; off, the key is what it was without them.
        for n in 0..8u8 {
            let (l, b, w) = (n & 1 != 0, n & 2 != 0, n & 4 != 0);
            let keys: std::collections::HashSet<[u8; 32]> =
                [[false, false], [true, false], [false, true], [true, true]]
                    .map(|local| options_key(&k, l, [false; 2], b, w, local))
                    .into();
            assert_eq!(keys.len(), 4);
        }
        let mut narrow = blake3::Hasher::new();
        narrow.update(&k);
        narrow.update(b"narrow waves");
        assert_eq!(
            options_key(&k, false, [false; 2], false, true, [false, false]),
            *narrow.finalize().as_bytes()
        );
        // The encoding part is this file as built.
        assert!(
            std::str::from_utf8(ENCODING)
                .unwrap()
                .contains("fn encode(translation: &Result<HostShader, String>)")
        );
    }

    fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().is_dir() {
                files.extend(walk(&e.path()));
            } else {
                files.push(e.path());
            }
        }
        files
    }

    #[test]
    fn entries_round_trip_and_reject_damage() {
        let bytes = encode(&Ok(shader()));
        assert_eq!(decode(&bytes), Some(Ok(shader())));
        assert_eq!(decode(&bytes[..bytes.len() - 1]), None);
        assert_eq!(decode(&[bytes.as_slice(), &[0]].concat()), None);
        assert_eq!(decode(b"VSH0"), None);
        let refusal = Err("GFX10 code at 0x10: x is not supported".to_owned());
        assert_eq!(decode(&encode(&refusal)), Some(refusal));
        assert_eq!(decode(&[b"VSHE".as_slice(), &[0xff]].concat()), None);
    }

    #[test]
    fn linked_translations_round_trip_and_cache() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let mut ms = shader();
        ms.stage = HwStage::Ms;
        let ps = shader();

        let bytes = encode_linked(&Ok((ms.clone(), Some(ps.clone()))));
        assert_eq!(decode_linked(&bytes), Some(Ok((ms.clone(), Some(ps.clone())))));
        assert_eq!(decode_linked(&bytes[..bytes.len() - 1]), None);
        assert_eq!(decode_linked(&encode_linked(&Ok((ms.clone(), None)))), Some(Ok((ms.clone(), None))));

        let runs = AtomicU64::new(0);
        let translate = || {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok((ms.clone(), Some(ps.clone())))
        };
        let key_a = linked_key(&[7; 32], &[1; 32], Some(&[2; 32]), 0);
        assert_eq!(cached_linked(&cache, &key_a, translate).1, false);
        assert_eq!(cached_linked(&cache, &key_a, translate).1, true);
        assert_eq!(runs.load(Ordering::Relaxed), 1);
        assert_ne!(key_a, linked_key(&[7; 32], &[1; 32], Some(&[2; 32]), 1));
        assert_ne!(key_a, linked_key(&[7; 32], &[1; 32], None, 0));
    }

    #[test]
    fn the_cache_keys_on_halves_group_skip() {
        let off = winmac_shader::emit::Options::default();
        let on = winmac_shader::emit::Options { halves_group_skip: true, ..off };
        assert_ne!(translation_build(off), translation_build(on));
        assert_eq!(
            translation_build(off),
            translation_build(winmac_shader::emit::Options { halves_group_skip: false, ..off })
        );
    }
}
