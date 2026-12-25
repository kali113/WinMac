//! mac: `winmac tune-shaders` (docs/shader-tuning.md): the two steps between the runs of
//! `tools/macos/tune-shaders.sh`. Text in, text out; the rules are `winmac_gpu::shader_tune`'s.

use std::path::PathBuf;

use anyhow::Result;

#[derive(clap::Args)]
pub(crate) struct Tune {
    #[command(subcommand)]
    step: Step,
}

#[derive(clap::Subcommand)]
enum Step {
    /// From the log of a timed run to the file for WINMAC_SHADER_TRIAL.
    Plan {
        log: PathBuf,
        #[arg(long)]
        out: PathBuf,
        /// Programs to try, the costliest first.
        #[arg(long, default_value_t = 120)]
        top: usize,
        /// A form to try, such as "SHADER_CLEAN_PASSES=31" (repeatable; without it, the usual ones).
        #[arg(long)]
        form: Vec<String>,
    },
    /// From the log of the run with that file to the file for WINMAC_SHADER_FORMS.
    Decide {
        log: PathBuf,
        #[arg(long)]
        out: PathBuf,
        /// The file the run had for WINMAC_SHADER_FORMS: its programs that were not tried keep their lines.
        #[arg(long)]
        table: Option<PathBuf>,
    },
}

#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn run(options: Tune) -> Result<()> {
    use anyhow::Context;
    use winmac_gpu::shader_tune;

    // A log can hold anything the title prints.
    let read = |path: &PathBuf| -> Result<String> {
        let bytes = winmac_gpu::read_file(path).with_context(|| path.display().to_string())?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    };
    let (out, text, report) = match options.step {
        Step::Plan { log, out, top, form } => {
            let (text, report) = shader_tune::plan(&read(&log)?, top, &form).map_err(anyhow::Error::msg)?;
            (out, text, report)
        }
        Step::Decide { log, out, table } => {
            let table = table.as_ref().map(read).transpose()?;
            let d = shader_tune::decide(&read(&log)?, table.as_deref()).map_err(anyhow::Error::msg)?;
            (out, d.table, d.report)
        }
    };
    std::fs::write(&out, text).with_context(|| out.display().to_string())?;
    print!("{report}");
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn run(options: Tune) -> Result<()> {
    match options.step {
        Step::Plan { log, out, top, form } => drop((log, out, top, form)),
        Step::Decide { log, out, table } => drop((log, out, table)),
    }
    anyhow::bail!("tune-shaders needs a Windows or macOS host")
}
