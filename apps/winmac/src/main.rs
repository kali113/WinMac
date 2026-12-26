//! `winmac`: the command-line front end.
//!
//! Every command reads the user's own files and writes only to stdout or to
//! the user's cache directory (outside the repository).

mod census;
#[cfg_attr(not(windows), allow(dead_code))]
mod cull_area;
mod far_shadows;
mod gi_ultra;
#[cfg(windows)]
mod first_person_fov;
#[cfg_attr(not(windows), allow(dead_code))]
mod discovery;
#[cfg(windows)]
mod hooks;
mod inspect;
mod mods;
// The title's mip streaming replaced whole (`WINMAC_MIPS_ON_CARD`).
#[cfg(windows)]
mod mips;
#[cfg(any(windows, target_os = "macos"))]
mod prebuild;
#[cfg(windows)]
mod rain;
mod replay;
mod run;
mod shader;
#[cfg(windows)]
mod pager;
#[cfg(windows)]
mod subrender;
// Where each patch of the title's code takes its table from: the profile, else built in.
mod tables;
mod tune;
#[cfg(any(windows, target_os = "macos"))]
mod translate;
mod handle_table;
#[cfg_attr(not(windows), allow(dead_code))]
mod mixer_filter;
#[cfg_attr(not(windows), allow(dead_code))]
mod path_table;
#[cfg_attr(not(windows), allow(dead_code))]
mod title_code;
mod title_fixes;
#[cfg(windows)]
mod weather;

use std::num::NonZeroUsize;
use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(
    name = "winmac",
    version,
    about = "Run an Xbox Series title natively on Windows"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Summarise one PE image: headers, sections, imports, TLS, build id.
    Inspect {
        file: PathBuf,
        /// List every imported function.
        #[arg(long)]
        imports: bool,
        /// List every exported function.
        #[arg(long)]
        exports: bool,
    },
    /// Aggregate the imports of every PE image under the given paths and
    /// show which ones our runtime covers. Defaults to the configured
    /// game and test-title directories.
    Census {
        paths: Vec<PathBuf>,
        /// Do not count host pass-through as covered.
        #[arg(long)]
        strict: bool,
        /// List every missing `dll!function`, most used first.
        #[arg(long)]
        missing: bool,
    },
    /// List the `dll!export` pairs an import library describes.
    LibExports {
        lib: PathBuf,
        /// List every export, not just per-DLL counts.
        #[arg(long)]
        list: bool,
    },
    /// Find shader containers in files or directories (also inside engine
    /// archives, if uncompressed) and report their layout. Shader packs
    /// among the paths are listed last, their stages named from the
    /// containers found.
    ShaderInfo {
        paths: Vec<PathBuf>,
        /// Print one line per container found (and per pack pipeline).
        #[arg(long)]
        verbose: bool,
        /// Also list the decoded native instructions (implies --verbose).
        #[arg(long)]
        disasm: bool,
        /// Instead list the effects of shader databases: technique, pass,
        /// shaders (name, container hash, engine hash) and pass state.
        #[arg(long)]
        effects: bool,
    },
    /// Run every shader found (containers, SGD5 files) through the
    /// translator and report what it cannot handle yet.
    Translate {
        paths: Vec<PathBuf>,
        /// Check emitted DXIL with dxil.dll's validator (`WINMAC_DXIL`,
        /// else the newest Windows SDK's).
        #[arg(long)]
        validate: bool,
        /// Also create a host D3D12 pipeline for each emitted shader. With
        /// `--cache`: then make every pipeline of the title's shader pack
        /// into the host pipeline library `run` reads (on this GPU and
        /// driver; a second time only what is not there yet).
        #[arg(long)]
        pipelines: bool,
        /// Print one line per program and outcome.
        #[arg(long)]
        list: bool,
        /// Translate for a host whose waves have at most 32 lanes (NVIDIA,
        /// Intel), as `run` does there: wave64 compute programs in halves.
        /// With `--pipelines`, set by the GPU that makes them.
        #[arg(long, conflicts_with = "cache")]
        wave32: bool,
        /// Positive worker thread count (default: every logical core).
        #[arg(long)]
        jobs: Option<NonZeroUsize>,
        /// Only translate into the shader cache `run` reads (the warm-up):
        /// every container found, once, nothing else checked or listed
        /// (with `--pipelines`, then the shader pack's pipelines).
        #[arg(long, conflicts_with_all = ["validate", "list"])]
        cache: bool,
    },
    /// Prepare, map and bind a title executable; with --execute, run it.
    Run {
        exe: PathBuf,
        /// What unimplemented imports do when called.
        #[arg(long, value_enum, default_value_t = Unimplemented::Trap)]
        unimplemented: Unimplemented,
        /// Disable host pass-through (everything must be implemented by us).
        #[arg(long)]
        strict: bool,
        /// Actually start the title. Without it, stop after binding.
        #[arg(long)]
        execute: bool,
        /// The console model the title sees (device type, memory).
        #[arg(long, value_enum, default_value_t = Console::SeriesX)]
        console: Console,
        /// Arguments for the title, after `--` (it reads the whole command
        /// line; a title that relaunches itself passes some).
        #[arg(last = true)]
        title_args: Vec<String>,
    },
    /// Run a captured frame's GPU work again without the title, with what
    /// it costs and experiments on it (docs/replay.md).
    Replay(replay::Replay),
    /// Mac: from the logs of tuning runs to the fastest form of each compute
    /// program on this GPU (docs/shader-tuning.md).
    TuneShaders(tune::Tune),
    /// Show the resolved configuration and check it.
    Config,
    /// Check the host D3D12 device for mesh shaders and shader model 6.6.
    GpuCheck,
}

#[derive(Clone, Copy, ValueEnum)]
enum Unimplemented {
    Trap,
    Zero,
}

#[derive(Clone, Copy, ValueEnum)]
enum Console {
    SeriesX,
    SeriesS,
}

/// Diagnostics: the heap bytes Rust code holds, for the statistics.
#[cfg(all(windows, feature = "diagnostics"))]
#[global_allocator]
static ALLOC: winmac_gpu::CountingAlloc = winmac_gpu::CountingAlloc;

/// mac (`WINMAC_HEAP_PROFILE=1`, a diagnostic): the system allocator, counted and its call sites
/// sampled while the switch is on (`winmac_gpu::heapprof`); one relaxed load a call when off.
#[cfg(all(windows, not(feature = "diagnostics")))]
#[global_allocator]
static ALLOC: winmac_gpu::heapprof::HeapProfile = winmac_gpu::heapprof::HeapProfile;

/// Starts mimalloc. Its own start is a TLS callback placed with MSVC-only
/// pragmas (`.CRT$XLB`), which clang gnullvm ignores, so it never runs and
/// mimalloc stays in preloading mode: it makes no arenas and takes every
/// 64 KiB and 512 KiB page straight from the OS without returning it.
#[cfg(all(windows, target_env = "gnu", target_abi = "llvm", feature = "mimalloc"))]
fn start_mimalloc() {
    unsafe extern "C" {
        fn _mi_preloading() -> bool;
        fn _mi_auto_process_init();
    }
    // SAFETY: mimalloc's own init, on the main thread before any worker thread
    // spawns, matching what its process-attach callback would have run.
    unsafe {
        if _mi_preloading() {
            _mi_auto_process_init();
        }
    }
}

/// Reports thread exit to mimalloc on gnullvm, where its MSVC-only TLS
/// callback never runs. Without this, exited threads keep partly used pages
/// permanently. `.CRT$XLY` runs after std's `.CRT$XLB` TLS destructors.
#[cfg(all(windows, target_env = "gnu", target_abi = "llvm", feature = "mimalloc"))]
#[used]
#[unsafe(link_section = ".CRT$XLY")]
static MIMALLOC_THREAD_DONE: unsafe extern "system" fn(*mut std::ffi::c_void, u32, *mut std::ffi::c_void) =
    mimalloc_thread_done;

#[cfg(all(windows, target_env = "gnu", target_abi = "llvm", feature = "mimalloc"))]
unsafe extern "system" fn mimalloc_thread_done(_: *mut std::ffi::c_void, reason: u32, _: *mut std::ffi::c_void) {
    const DLL_THREAD_DETACH: u32 = 3;
    unsafe extern "C" {
        fn mi_thread_done();
    }
    if reason == DLL_THREAD_DETACH {
        // SAFETY: mimalloc's thread-exit hook on the exiting thread.
        unsafe { mi_thread_done() };
    }
}

fn main() -> Result<()> {
    #[cfg(all(windows, target_env = "gnu", target_abi = "llvm", feature = "mimalloc"))]
    start_mimalloc();
    winmac_core::logging::init("info");
    struct LogShutdown;
    impl Drop for LogShutdown {
        fn drop(&mut self) {
            winmac_core::logging::shutdown();
        }
    }
    let _log_shutdown = LogShutdown;
    winmac_gpu::heapprof::init();
    // The audio recorder `run` starts for `WINMAC_AUDIO_CAPTURE`.
    #[cfg(all(windows, feature = "diagnostics"))]
    if winmac_hle::modules::audio::capture::child() {
        return Ok(());
    }
    let cli = Cli::parse();
    // Every command but `run` (which reads and checks the title profile
    // first) takes the defaults of the switches that name the title's shader
    // programs from the profile named, else the built-in ones, so that a
    // cache warmed by `translate` keys as a run's.
    if !matches!(cli.command, Command::Run { .. }) {
        let defaults = match winmac_core::Config::load() {
            Ok(cfg) => crate::tables::shaders_for_tools(&cfg),
            Err(_) => winmac_gpu::title_defaults::built_in(),
        };
        winmac_gpu::title_defaults::give(defaults);
    }
    match cli.command {
        Command::Inspect {
            file,
            imports,
            exports,
        } => inspect::run(&file, imports, exports),
        Command::Census {
            paths,
            strict,
            missing,
        } => census::run(paths, strict, missing),
        Command::LibExports { lib, list } => inspect::lib_exports(&lib, list),
        Command::ShaderInfo {
            paths,
            verbose,
            disasm,
            effects,
        } => shader::run(paths, verbose || disasm, disasm, effects),
        Command::Translate {
            paths,
            jobs,
            pipelines,
            cache: true,
            ..
        } => {
            #[cfg(any(windows, target_os = "macos"))]
            {
                translate::warm(paths, jobs.map(NonZeroUsize::get), pipelines)
            }
            #[cfg(not(any(windows, target_os = "macos")))]
            {
                let _ = (paths, jobs, pipelines);
                anyhow::bail!("translate needs a Windows or macOS host for now")
            }
        }
        Command::Translate {
            paths,
            validate,
            pipelines,
            list,
            jobs,
            cache: false,
            wave32,
        } => {
            #[cfg(windows)]
            {
                translate::run(
                    paths,
                    validate,
                    pipelines,
                    list,
                    jobs.map(NonZeroUsize::get),
                    wave32,
                )
            }
            // Translation checks shaders with the Windows DXC host, which
            // other hosts do not have yet.
            #[cfg(not(windows))]
            {
                let _ = (paths, validate, pipelines, list, jobs, wave32);
                anyhow::bail!("translate needs a Windows host for now")
            }
        }
        Command::Run {
            exe,
            unimplemented,
            strict,
            execute,
            console,
            title_args: _,
        } => {
            let code = run::run(&exe, unimplemented, strict, execute, console)?;
            if code != 0 {
                // Preserve all 32 bits of the Windows process status.
                std::process::exit(code as i32);
            }
            Ok(())
        }
        Command::Replay(options) => replay::run(options),
        Command::TuneShaders(options) => tune::run(options),
        Command::Config => show_config(),
        Command::GpuCheck => gpu_check(),
    }
}

#[cfg(windows)]
fn gpu_check() -> Result<()> {
    let support = winmac_gpu::host_mesh_support()
        .ok_or_else(|| anyhow::anyhow!("could not initialise WinMac's D3D12 host"))?;
    let status = |feature| match feature {
        Some(true) => "supported",
        Some(false) => "unsupported",
        None => "query failed",
    };
    println!("Mesh shaders: {}", status(support.mesh_shaders));
    println!("Shader model 6.6: {}", status(support.shader_model_6_6));
    anyhow::ensure!(
        support.supported(),
        "could not confirm both mesh pipeline requirements"
    );
    Ok(())
}

#[cfg(not(windows))]
fn gpu_check() -> Result<()> {
    anyhow::bail!(
        "gpu-check requires the Windows build of WinMac. On macOS run tools/macos/winmac.sh gpu-check"
    )
}

fn show_config() -> Result<()> {
    let cfg = winmac_core::Config::load()?;
    let status = |p: &Option<PathBuf>| match p {
        Some(p) if p.exists() => format!("{}", p.display()),
        Some(p) => format!("{}  (does not exist)", p.display()),
        None => "(not set)".to_owned(),
    };
    println!(
        "config file : {}",
        cfg.source
            .as_ref()
            .map_or("(none)".into(), |p| p.display().to_string())
    );
    println!("game_dir    : {}", status(&cfg.game_dir));
    println!("cache_dir   : {}", cfg.cache_dir.display());
    println!("data_dir    : {}", cfg.data_dir.display());
    println!("fidelityfx  : {}", status(&cfg.fidelityfx_dir));
    for t in &cfg.test_titles {
        println!("test_title  : {}", status(&Some(t.clone())));
    }
    check_policy(&cfg)
}

/// Reports each configured path the asset policy refuses, and fails if
/// there is one, so that `winmac config` exits nonzero.
fn check_policy(cfg: &winmac_core::Config) -> Result<()> {
    let mut violations = 0;
    for p in cfg
        .game_dir
        .iter()
        .chain(&cfg.test_titles)
        .chain([&cfg.cache_dir, &cfg.data_dir])
    {
        if let Err(e) = winmac_core::ensure_outside_repo(p) {
            println!("POLICY VIOLATION: {e}");
            violations += 1;
        }
    }
    anyhow::ensure!(
        violations == 0,
        "{violations} configured path(s) violate the asset policy"
    );
    Ok(())
}

/// Paths given on the command line, or the configured game + test titles.
pub(crate) fn default_paths(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
    if !paths.is_empty() {
        return Ok(paths);
    }
    let cfg = winmac_core::Config::load()?;
    let all: Vec<PathBuf> = cfg.game_dir.into_iter().chain(cfg.test_titles).collect();
    anyhow::ensure!(
        !all.is_empty(),
        "no paths given and none configured (see winmac.example.toml)"
    );
    Ok(all)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::check_policy;

    fn outside() -> PathBuf {
        std::env::temp_dir().join("winmac-config-test")
    }

    #[test]
    fn config_check_passes_paths_outside_the_repository() {
        let cfg = winmac_core::Config {
            cache_dir: outside().join("cache"),
            data_dir: outside().join("data"),
            ..Default::default()
        };
        assert!(check_policy(&cfg).is_ok());
    }

    #[test]
    fn config_check_fails_a_path_inside_the_repository() {
        let cfg = winmac_core::Config {
            game_dir: Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("game")),
            cache_dir: outside().join("cache"),
            data_dir: outside().join("data"),
            ..Default::default()
        };
        let err = check_policy(&cfg).unwrap_err();
        assert!(err.to_string().contains("1 configured path"), "{err}");
    }
}

#[cfg(all(test, windows, target_env = "gnu", target_abi = "llvm", feature = "mimalloc"))]
mod mimalloc_start_tests {
    unsafe extern "C" {
        fn _mi_preloading() -> bool;
        fn mi_process_info(
            elapsed: *mut usize,
            user: *mut usize,
            system: *mut usize,
            rss: *mut usize,
            peak_rss: *mut usize,
            commit: *mut usize,
            peak_commit: *mut usize,
            faults: *mut usize,
        );
    }

    fn committed() -> usize {
        let mut c = 0;
        // SAFETY: output pointers stay valid for the call.
        unsafe {
            mi_process_info(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut c,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
        c
    }

    fn exit_round(keeper: &std::sync::mpsc::Sender<Vec<Vec<u8>>>) {
        let keeper = keeper.clone();
        std::thread::spawn(move || {
            let mut blocks: Vec<Vec<u8>> = (0..3000).map(|i| vec![2u8; 64 + (i % 9) * 900]).collect();
            blocks.extend((1..=120).map(|i| vec![3u8; i * 40]));
            keeper.send(blocks).unwrap();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn mimalloc_starts_and_reclaims_exited_threads() {
        // Under gnullvm the loader never invokes mimalloc's MSVC-only TLS init.
        assert!(unsafe { _mi_preloading() }, "loader already started mimalloc");
        super::start_mimalloc();
        assert!(!unsafe { _mi_preloading() }, "start_mimalloc did not initialize mimalloc");

        let (tx, rx) = std::sync::mpsc::channel::<Vec<Vec<u8>>>();
        let (freed_tx, freed_rx) = std::sync::mpsc::channel::<()>();
        let freer = std::thread::spawn(move || {
            for blocks in rx {
                drop(blocks);
                freed_tx.send(()).unwrap();
            }
        });
        for _ in 0..20 {
            exit_round(&tx);
            freed_rx.recv().unwrap();
        }
        let before = committed();
        for _ in 0..1500 {
            exit_round(&tx);
            freed_rx.recv().unwrap();
        }
        let grew = committed().saturating_sub(before);
        drop(tx);
        freer.join().unwrap();
        assert!(grew < 64 << 20, "rounds of ended threads grew committed memory by {} MiB", grew >> 20);
    }
}
