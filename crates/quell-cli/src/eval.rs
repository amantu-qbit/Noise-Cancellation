//! `quell eval`: score a result against a clean reference.

use crate::args::{is_option, Args, Result};
use crate::denoise::{prime_seconds, EngineOptions};
use crate::metrics::{pause_noise_reduction_db, Scores};
use quell::{Alignment, StreamDenoiser};

pub const HELP: &str = "\
Score noise suppression against a clean reference recording.

Usage: quell eval --clean <clean.wav> --noisy <noisy.wav> [options]

The clean and noisy files must be time-aligned (as written by 'quell mix').
Without --enhanced, the noisy file is processed with this engine first, as a
live stream would be unless --prime is given.

Options:
      --clean <file>        Clean speech reference
      --noisy <file>        The same speech with noise added
      --enhanced <file>     A processed result to score instead of ours
      --json                Print one line of JSON instead of a table
  -m, --model <name>        neural or statistical [default: neural]
  -a, --attenuation <dB>    Most that noise is attenuated [default: 60 with
                            the neural model, 24 with the statistical one]
      --no-high-pass        Keep rumble below 50 Hz and constant offsets
      --prime <seconds>     Learn the noise from this much of the opening
                            first, as 'quell denoise' does for a file
                            [default: 0]
  -h, --help                Show this help
";

/// Load the first channel of a WAV file.
pub fn load_mono(path: &str) -> Result<(u32, Vec<f32>)> {
    let (spec, samples) = quell::wav::read_file(path).map_err(|e| format!("'{path}': {e}"))?;
    let channels = spec.channels as usize;
    let mono = if channels == 1 {
        samples
    } else {
        samples.iter().step_by(channels).copied().collect()
    };
    Ok((spec.sample_rate, mono))
}

pub fn run(mut args: Args) -> Result<()> {
    let mut options = EngineOptions::default();
    let mut clean = None;
    let mut noisy = None;
    let mut enhanced = None;
    let mut json = false;
    let mut prime = 0.0f32;
    while let Some(arg) = args.next() {
        if options.accept(&arg, &mut args)? {
            continue;
        }
        match arg.as_str() {
            "--prime" => prime = prime_seconds(&arg, &mut args)?,
            "--clean" => clean = Some(args.value(&arg)?),
            "--noisy" => noisy = Some(args.value(&arg)?),
            "--enhanced" => enhanced = Some(args.value(&arg)?),
            "--json" => json = true,
            "-h" | "--help" => {
                out!("{HELP}");
                return Ok(());
            }
            s if is_option(s) => return Err(format!("unknown option '{s}'").into()),
            other => return Err(format!("unexpected argument '{other}'").into()),
        }
    }
    let clean_path = clean.ok_or("missing --clean")?;
    let noisy_path = noisy.ok_or("missing --noisy")?;
    let (rate, clean) = load_mono(&clean_path)?;
    let (noisy_rate, noisy) = load_mono(&noisy_path)?;
    if rate != noisy_rate {
        return Err(format!("sample rates differ: {rate} Hz and {noisy_rate} Hz").into());
    }

    let enhanced = match enhanced {
        Some(path) => {
            let (r, samples) = load_mono(&path)?;
            if r != rate {
                return Err(format!("'{path}' is {r} Hz, expected {rate} Hz").into());
            }
            samples
        }
        None => {
            let mut stream = StreamDenoiser::new(options.config(rate), Alignment::Aligned)?;
            let mut out = Vec::with_capacity(noisy.len());
            let opening = ((prime as f64 * rate as f64) as usize).min(noisy.len());
            stream.prime(&noisy[..opening]);
            stream.process(&noisy, &mut out);
            stream.finish(&mut out);
            out
        }
    };

    let n = clean.len().min(noisy.len()).min(enhanced.len());
    if n == 0 {
        return Err("nothing to compare: a file is empty".into());
    }
    let (clean, noisy, enhanced) = (&clean[..n], &noisy[..n], &enhanced[..n]);
    let before = Scores::measure(clean, noisy, rate);
    let after = Scores::measure(clean, enhanced, rate);
    let pauses = pause_noise_reduction_db(clean, noisy, enhanced, rate);

    if json {
        // A score that does not exist (no pause to measure, a silent
        // reference) is null: JSON has no NaN or infinity.
        let v = |value: f64| match value.is_finite() {
            true => format!("{value:.3}"),
            false => "null".to_string(),
        };
        outln!(
            "{{\"seconds\":{:.3},\"sample_rate\":{rate},\
             \"noisy\":{{\"snr\":{},\"si_sdr\":{},\"seg_snr\":{}}},\
             \"enhanced\":{{\"snr\":{},\"si_sdr\":{},\"seg_snr\":{}}},\
             \"pause_noise_reduction\":{}}}",
            n as f64 / rate as f64,
            v(before.snr),
            v(before.si_sdr),
            v(before.segmental_snr),
            v(after.snr),
            v(after.si_sdr),
            v(after.segmental_snr),
            v(pauses)
        );
    } else {
        outln!(
            "{:.2} s at {rate} Hz, all values in dB",
            n as f64 / rate as f64
        );
        outln!("{:<14}{:>9}{:>9}{:>9}", "", "SNR", "SI-SDR", "segSNR");
        outln!(
            "{:<14}{:>9.2}{:>9.2}{:>9.2}",
            "noisy",
            before.snr,
            before.si_sdr,
            before.segmental_snr
        );
        outln!(
            "{:<14}{:>9.2}{:>9.2}{:>9.2}",
            "enhanced",
            after.snr,
            after.si_sdr,
            after.segmental_snr
        );
        outln!(
            "{:<14}{:>+9.2}{:>+9.2}{:>+9.2}",
            "improvement",
            after.snr - before.snr,
            after.si_sdr - before.si_sdr,
            after.segmental_snr - before.segmental_snr
        );
        outln!("noise reduction in speech pauses: {pauses:.1} dB");
    }
    Ok(())
}
