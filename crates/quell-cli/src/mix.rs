//! `quell mix` and `quell synth`: build test material.

use crate::args::{is_option, Args, Result};
use crate::eval::load_mono;
use crate::files;
use crate::metrics::active_level;
use quell::synth::{pink_noise, rms, speech_like, white_noise, Rng};
use quell::wav::{write_file, WavSpec};

pub const MIX_HELP: &str = "\
Mix a speech recording with a noise recording at a chosen level.

Usage: quell mix --speech <speech.wav> --noise <noise.wav> --snr <dB> -o <noisy.wav>

Options:
      --speech <file>       Clean speech (first channel is used)
      --noise <file>        Noise at the same sample rate; looped if short
      --snr <dB>            Speech level over noise level [default: 5]
      --offset <seconds>    Where in the noise file to start [default: 0]
  -o, --output <file>       The mixture
      --clean <file>        Also write the speech exactly as it appears in the
                            mixture, to use as the reference for 'quell eval'
  -h, --help                Show this help

The speech level is measured over active speech only, so pauses do not
change the result.
";

pub const SYNTH_HELP: &str = "\
Generate a synthetic test signal.

Usage: quell synth --kind <kind> -o <out.wav> [options]

Options:
  -k, --kind <kind>         speech, white, pink or noisy (speech plus pink
                            noise) [default: noisy]
  -r, --rate <Hz>           Sample rate [default: 16000]
  -s, --seconds <n>         Length [default: 10]
      --snr <dB>            Speech over noise for 'noisy' [default: 5]
      --seed <n>            Random seed [default: 1]
  -o, --output <file>       Output file
      --clean <file>        For 'noisy', also write the speech on its own
  -h, --help                Show this help

The 'speech' signal is a rough synthetic stand-in, useful for smoke tests
and benchmarks, not for judging quality.
";

/// Mix speech and noise at `snr_db`; returns the mixture and the speech as it
/// appears in it (both scaled down together if the sum would clip).
pub fn mix(
    speech: &[f32],
    noise: &[f32],
    rate: u32,
    snr_db: f32,
    offset: usize,
) -> (Vec<f32>, Vec<f32>) {
    let speech_level = active_level(speech, rate) as f32;
    let noise_level = rms(noise).max(1e-9);
    let gain = speech_level / (noise_level * 10f32.powf(snr_db / 20.0));
    let mut mixture: Vec<f32> = speech
        .iter()
        .zip(noise.iter().cycle().skip(offset % noise.len().max(1)))
        .map(|(&s, &n)| s + gain * n)
        .collect();
    let mut clean = speech.to_vec();
    let peak = mixture.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
    if peak > 0.99 {
        let scale = 0.99 / peak;
        mixture.iter_mut().for_each(|v| *v *= scale);
        clean.iter_mut().for_each(|v| *v *= scale);
    }
    (mixture, clean)
}

pub fn run_mix(mut args: Args) -> Result<()> {
    let mut speech = None;
    let mut noise = None;
    let mut output = None;
    let mut clean_out = None;
    let mut snr = 5.0f32;
    let mut offset = 0.0f64;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--speech" => speech = Some(args.value(&arg)?),
            "--noise" => noise = Some(args.value(&arg)?),
            "--snr" => snr = args.parse(&arg)?,
            "--offset" => offset = args.parse(&arg)?,
            "-o" | "--output" => output = Some(args.value(&arg)?),
            "--clean" => clean_out = Some(args.value(&arg)?),
            "-h" | "--help" => {
                out!("{MIX_HELP}");
                return Ok(());
            }
            s if is_option(s) => return Err(format!("unknown option '{s}'").into()),
            other => return Err(format!("unexpected argument '{other}'").into()),
        }
    }
    let speech_path = speech.ok_or("missing --speech")?;
    let noise_path = noise.ok_or("missing --noise")?;
    let output = output.ok_or("missing --output")?;
    let read = [("speech", &speech_path[..]), ("noise", &noise_path)];
    files::spare(&output, &read)?;
    if let Some(clean) = &clean_out {
        files::spare(clean, &read)?;
    }
    let (rate, speech) = load_mono(&speech_path)?;
    let (noise_rate, noise) = load_mono(&noise_path)?;
    if rate != noise_rate {
        return Err(format!("sample rates differ: speech {rate} Hz, noise {noise_rate} Hz").into());
    }
    if speech.is_empty() || noise.is_empty() {
        return Err("speech and noise must not be empty".into());
    }
    let offset = (offset.max(0.0) * rate as f64) as usize;
    let (mixture, clean) = mix(&speech, &noise, rate, snr, offset);
    let spec = WavSpec::pcm16(rate, 1);
    write_file(&output, spec, &mixture)?;
    if let Some(path) = clean_out {
        write_file(&path, spec, &clean)?;
    }
    Ok(())
}

pub fn run_synth(mut args: Args) -> Result<()> {
    let mut kind = "noisy".to_string();
    let mut rate = 16_000u32;
    let mut seconds = 10.0f64;
    let mut snr = 5.0f32;
    let mut seed = 1u64;
    let mut output = None;
    let mut clean_out = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-k" | "--kind" => kind = args.value(&arg)?,
            "-r" | "--rate" => rate = args.parse(&arg)?,
            "-s" | "--seconds" => seconds = args.parse(&arg)?,
            "--snr" => snr = args.parse(&arg)?,
            "--seed" => seed = args.parse(&arg)?,
            "-o" | "--output" => output = Some(args.value(&arg)?),
            "--clean" => clean_out = Some(args.value(&arg)?),
            "-h" | "--help" => {
                out!("{SYNTH_HELP}");
                return Ok(());
            }
            s if is_option(s) => return Err(format!("unknown option '{s}'").into()),
            other => return Err(format!("unexpected argument '{other}'").into()),
        }
    }
    let output = output.ok_or("missing --output")?;
    if !(1_000..=384_000).contains(&rate) || !(seconds > 0.0 && seconds <= 3600.0) {
        return Err("--rate or --seconds out of range".into());
    }
    let len = (seconds * rate as f64) as usize;
    let mut rng = Rng::new(seed);
    let spec = WavSpec::pcm16(rate, 1);
    let samples = match kind.as_str() {
        "speech" => speech_like(&mut rng, rate, len),
        "white" => white_noise(&mut rng, len, 0.1),
        "pink" => pink_noise(&mut rng, len, 0.1),
        "noisy" => {
            let speech = speech_like(&mut rng, rate, len);
            let noise = pink_noise(&mut rng, len, 0.1);
            let (mixture, clean) = mix(&speech, &noise, rate, snr, 0);
            if let Some(path) = &clean_out {
                write_file(path, spec, &clean)?;
            }
            mixture
        }
        other => return Err(format!("unknown kind '{other}'").into()),
    };
    write_file(&output, spec, &samples)?;
    Ok(())
}
