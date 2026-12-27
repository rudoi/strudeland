//! `strudeland-engine`: the render harness's entry to the engine.
//!
//! ```text
//! strudeland-engine render --job <file|-> --out <file.wav> [--recordings <dir>]
//! strudeland-engine signatures --job <file|->
//! strudeland-engine controls --json
//! ```
//!
//! `--recordings` is the folder with the WAV of every recording the job names (`<stem>.wav`).
//!
//! `render` exit codes: 0 rendered without errors; 1 rendered with render errors (summary on
//! stdout, WAV written); 2 bad input or I/O (message on stderr, no WAV). `signatures` prints the
//! job's unsupported signatures (`[{"s":…,"keys":[…],"firstBar":…}]`, one line, `[]` when the
//! engine plays everything) and exits 0 for any valid job, 2 for bad input or I/O.

use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use strudeland_engine::{
    EngineJob, ErrorKind, RenderError, SAMPLE_RATE, SampleBank, SampleBuffer, controls_json,
    render, unsupported_signatures, wav,
};

const USAGE: &str = "usage: strudeland-engine render --job <file|-> --out <file.wav> [--recordings <dir>]\n       strudeland-engine signatures --job <file|->\n       strudeland-engine controls --json";

fn fail(message: impl std::fmt::Display) -> ExitCode {
    eprintln!("strudeland-engine: {message}");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("render") => match parse_flags(&args[1..], ["--job", "--out"], ["--recordings"]) {
            Ok(([job, out], [recordings])) => run_render(&job, &out, recordings.as_deref()),
            Err(e) => fail(format!("{e}\n{USAGE}")),
        },
        Some("signatures") => match parse_flags(&args[1..], ["--job"], []) {
            Ok(([job], [])) => run_signatures(&job),
            Err(e) => fail(format!("{e}\n{USAGE}")),
        },
        Some("controls") if args[1..] == ["--json"] => {
            println!("{}", controls_json());
            ExitCode::SUCCESS
        }
        _ => fail(USAGE),
    }
}

/// The values of the `required` and the `optional` flags (each taking one value, in any order),
/// in the order they are named here.
fn parse_flags<const R: usize, const O: usize>(
    args: &[String],
    required: [&str; R],
    optional: [&str; O],
) -> Result<([String; R], [Option<String>; O]), String> {
    let mut must = [const { None }; R];
    let mut may = [const { None }; O];
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let slot = if let Some(i) = required.iter().position(|f| f == flag) {
            &mut must[i]
        } else if let Some(i) = optional.iter().position(|f| f == flag) {
            &mut may[i]
        } else {
            return Err(format!("unknown argument {flag}"));
        };
        let value = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
        if slot.replace(value.clone()).is_some() {
            return Err(format!("{flag} given twice"));
        }
    }
    if let Some(i) = must.iter().position(Option::is_none) {
        return Err(format!("missing {}", required[i]));
    }
    Ok((must.map(Option::unwrap_or_default), may))
}

/// The recordings the job names, read from `dir`.
fn read_recordings(job: &EngineJob, dir: Option<&str>) -> Result<SampleBank, String> {
    let mut bank = SampleBank::new();
    let Some(dir) = dir else {
        return Ok(bank);
    };
    for stem in job.samples.values().flat_map(|s| s.lists()).flatten() {
        if bank.get(stem).is_some() {
            continue;
        }
        let path = Path::new(dir).join(format!("{stem}.wav"));
        let buffer = std::fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| SampleBuffer::from_wav(&bytes).map_err(|e| e.to_string()))
            .map_err(|e| format!("reading {}: {e}", path.display()))?;
        bank.insert(stem.clone(), buffer);
    }
    Ok(bank)
}

fn read_job(path: &str) -> Result<String, String> {
    let mut text = String::new();
    if path == "-" {
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|e| format!("reading stdin: {e}"))?;
    } else {
        File::open(path)
            .and_then(|mut f| f.read_to_string(&mut text))
            .map_err(|e| format!("reading {path}: {e}"))?;
    }
    Ok(text)
}

fn run_signatures(job_path: &str) -> ExitCode {
    let text = match read_job(job_path) {
        Ok(t) => t,
        Err(e) => return fail(e),
    };
    let job = match EngineJob::from_json(&text) {
        Ok(j) => j,
        Err(e) => return fail(format!("invalid job:\n{e}")),
    };
    match serde_json::to_string(&unsupported_signatures(&job)) {
        Ok(line) => {
            println!("{line}");
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

fn run_render(job_path: &str, out_path: &str, recordings: Option<&str>) -> ExitCode {
    let text = match read_job(job_path) {
        Ok(t) => t,
        Err(e) => return fail(e),
    };
    let job = match EngineJob::from_json(&text) {
        Ok(j) => j,
        Err(e) => return fail(format!("invalid job:\n{e}")),
    };
    let out = Path::new(out_path);
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if !parent.is_dir() {
        return fail(format!(
            "output directory {} does not exist",
            parent.display()
        ));
    }
    let frames = usize::try_from(job.frames).unwrap_or(usize::MAX);
    if wav::data_size(job.channels.count as usize, frames).is_none() {
        return fail("the WAV would be larger than 4 GiB");
    }
    let bank = match read_recordings(&job, recordings) {
        Ok(b) => b,
        Err(e) => return fail(e),
    };
    let started = Instant::now();
    let rendered = match render(&job, &bank) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    let render_ms = started.elapsed().as_millis();
    let written = File::create(out)
        .map_err(wav::WavError::from)
        .and_then(|f| {
            let mut w = BufWriter::new(f);
            wav::write_f32(&mut w, &rendered.channels, SAMPLE_RATE)?;
            w.flush()?;
            Ok(())
        });
    if let Err(e) = written {
        return fail(format!("writing {out_path}: {e}"));
    }
    // A refused job played nothing; each signature is reported as an `unsupported` error,
    // ahead of the render errors (empty when refused).
    let errors: Vec<RenderError> = rendered
        .unsupported
        .iter()
        .map(|u| RenderError::new(ErrorKind::Unsupported, u.to_string(), Some(u.first_bar)))
        .chain(rendered.errors)
        .collect();
    let summary = serde_json::json!({
        "ok": errors.is_empty(),
        "frames": job.frames,
        "channels": job.channels.count,
        "errors": errors,
        "renderMs": u64::try_from(render_ms).unwrap_or(u64::MAX),
    });
    println!("{summary}");
    if errors.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
