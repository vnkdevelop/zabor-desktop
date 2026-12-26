use core::f64::consts::PI;
use std::env;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;
use zabor_dsp::denoiser::{CausalHqPipeline, NullDenoiser, VoiceDenoiser};
use zabor_dsp::filters::{UllConditioner, FRAME_LEN};

#[derive(Clone)]
struct WavAudio {
    sample_rate: u32,
    samples: Vec<f32>,
}

fn read_wav(path: &Path) -> Result<WavAudio, String> {
    let mut data = Vec::new();
    File::open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))?
        .read_to_end(&mut data)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    if data.len() < 44 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err("invalid wav header".into());
    }
    let mut pos = 12usize;
    let mut format = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits = 0u16;
    let mut raw_pcm: Option<&[u8]> = None;
    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let size = u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]])
            as usize;
        pos += 8;
        if pos + size > data.len() {
            break;
        }
        let chunk = &data[pos..pos + size];
        if id == b"fmt " && chunk.len() >= 16 {
            format = u16::from_le_bytes([chunk[0], chunk[1]]);
            channels = u16::from_le_bytes([chunk[2], chunk[3]]);
            sample_rate = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            bits = u16::from_le_bytes([chunk[14], chunk[15]]);
        } else if id == b"data" {
            raw_pcm = Some(chunk);
        }
        pos += size + (size & 1);
    }
    let pcm = raw_pcm.ok_or_else(|| "missing wav data chunk".to_string())?;
    if channels == 0 || sample_rate == 0 {
        return Err("invalid wav fmt chunk".into());
    }
    let ch = usize::from(channels);
    let mut mono = Vec::new();
    match (format, bits) {
        (1, 16) => {
            for frame in pcm.chunks_exact(ch * 2) {
                let mut sum = 0.0_f32;
                for c in 0..ch {
                    let v = i16::from_le_bytes([frame[c * 2], frame[c * 2 + 1]]);
                    sum += f32::from(v) / 32768.0;
                }
                mono.push(sum / ch as f32);
            }
        }
        (3, 32) => {
            for frame in pcm.chunks_exact(ch * 4) {
                let mut sum = 0.0_f32;
                for c in 0..ch {
                    let v = f32::from_le_bytes([
                        frame[c * 4],
                        frame[c * 4 + 1],
                        frame[c * 4 + 2],
                        frame[c * 4 + 3],
                    ]);
                    sum += if v.is_finite() { v } else { 0.0 };
                }
                mono.push(sum / ch as f32);
            }
        }
        _ => return Err(format!("unsupported wav format={format} bits={bits}")),
    }
    Ok(WavAudio {
        sample_rate,
        samples: mono,
    })
}

fn write_wav_f32(path: &Path, sample_rate: u32, samples: &[f32]) -> Result<(), String> {
    let data_bytes = (samples.len() * 4) as u32;
    let riff_size = 36 + data_bytes;
    let mut file = File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?;
    file.write_all(b"RIFF").map_err(|e| e.to_string())?;
    file.write_all(&riff_size.to_le_bytes())
        .map_err(|e| e.to_string())?;
    file.write_all(b"WAVEfmt ").map_err(|e| e.to_string())?;
    file.write_all(&16u32.to_le_bytes())
        .map_err(|e| e.to_string())?;
    file.write_all(&3u16.to_le_bytes())
        .map_err(|e| e.to_string())?;
    file.write_all(&1u16.to_le_bytes())
        .map_err(|e| e.to_string())?;
    file.write_all(&sample_rate.to_le_bytes())
        .map_err(|e| e.to_string())?;
    file.write_all(&(sample_rate * 4).to_le_bytes())
        .map_err(|e| e.to_string())?;
    file.write_all(&4u16.to_le_bytes())
        .map_err(|e| e.to_string())?;
    file.write_all(&32u16.to_le_bytes())
        .map_err(|e| e.to_string())?;
    file.write_all(b"data").map_err(|e| e.to_string())?;
    file.write_all(&data_bytes.to_le_bytes())
        .map_err(|e| e.to_string())?;
    for &s in samples {
        let clamped = if s.is_finite() {
            s.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        file.write_all(&clamped.to_le_bytes())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn build_synthetic_fixture() -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let sr = 48_000usize;
    let total = sr * 4;
    let mut mixed = vec![0.0_f32; total];
    let mut hum_only = vec![0.0_f32; total];
    let mut whisper_only = vec![0.0_f32; total];
    for (i, sample) in mixed.iter_mut().enumerate() {
        let t = i as f64 / sr as f64;
        let hum = 0.06 * (2.0 * PI * 50.0 * t).sin()
            + 0.03 * (2.0 * PI * 100.0 * t).sin()
            + 0.015 * (2.0 * PI * 150.0 * t).sin();
        let fan = ((i as f64 * 0.6180339887).fract() - 0.5) * 0.002;
        hum_only[i] = hum as f32;
        let mut speech = 0.0_f64;
        if (2.2..3.4).contains(&t) {
            let env = ((t - 2.2) * 12.0).min(1.0);
            speech = env * 0.025 * (2.0 * PI * 320.0 * t).sin();
            whisper_only[i] = speech as f32;
        }
        *sample = (hum + fan + speech) as f32;
    }
    (mixed, hum_only, whisper_only)
}

fn rms(slice: &[f32]) -> f64 {
    if slice.is_empty() {
        return 0.0;
    }
    let sum: f64 = slice.iter().map(|s| f64::from(*s) * f64::from(*s)).sum();
    (sum / slice.len() as f64).sqrt()
}

fn percentile(sorted: &[u64], pct: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() - 1) as f64 * pct).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn run_mode(
    name: &str,
    input: &[f32],
    df3_ll_path: Option<&Path>,
) -> Result<(Vec<f32>, Vec<f32>, String), String> {
    let n_frames = input.len() / FRAME_LEN;
    let mut processed = vec![0.0_f32; n_frames * FRAME_LEN];
    let mut times_us = Vec::with_capacity(n_frames);
    let delay_samples;
    if name == "ull-fixed" {
        let mut cond = UllConditioner::new(48_000.0);
        delay_samples = cond.algorithmic_delay_samples();
        for f in 0..n_frames {
            let start = f * FRAME_LEN;
            let dst = &mut processed[start..start + FRAME_LEN];
            dst.copy_from_slice(&input[start..start + FRAME_LEN]);
            let t0 = Instant::now();
            cond.process_slice(dst);
            times_us.push(t0.elapsed().as_micros() as u64);
        }
    } else {
        let denoiser: Box<dyn VoiceDenoiser> = match name {
            "causal-null" => Box::new(NullDenoiser),
            #[cfg(feature = "neural")]
            "causal-rnnoise" => Box::new(
                zabor_dsp::denoiser::RnnoiseV02::new(15.0).map_err(|e| e.to_string())?,
            ),
            #[cfg(feature = "neural")]
            "causal-rnnoise-pure" => Box::new(
                zabor_dsp::denoiser::RnnoiseV02::new(30.0).map_err(|e| e.to_string())?,
            ),
            #[cfg(feature = "neural")]
            "causal-df3-ll" => {
                let p = df3_ll_path
                    .ok_or_else(|| "missing --ll-model path for causal-df3-ll".to_string())?;
                let bytes = fs::read(p).map_err(|e| format!("read {}: {e}", p.display()))?;
                Box::new(
                    zabor_dsp::denoiser::DeepFilterOrtDenoiser::from_bytes(
                        &bytes,
                        15.0,
                        0.025,
                        "causal-df3-ll",
                    )
                    .map_err(|e| e.to_string())?,
                )
            }
            other => return Err(format!("unsupported mode: {other}")),
        };
        let mut pipe = CausalHqPipeline::new(denoiser, true, false, 15.0, None);
        delay_samples = pipe.algorithmic_delay_samples();
        let mut in_frame = [0.0_f32; FRAME_LEN];
        let mut out_frame = [0.0_f32; FRAME_LEN];
        for f in 0..n_frames {
            let start = f * FRAME_LEN;
            in_frame.copy_from_slice(&input[start..start + FRAME_LEN]);
            let t0 = Instant::now();
            let _ = pipe.process_frame(&in_frame, &mut out_frame);
            times_us.push(t0.elapsed().as_micros() as u64);
            processed[start..start + FRAME_LEN].copy_from_slice(&out_frame);
        }
    }
    let _ = df3_ll_path;
    let align = delay_samples.min(processed.len());
    let mut aligned_out = Vec::with_capacity(processed.len() - align);
    aligned_out.extend_from_slice(&processed[align..]);
    let aligned_in = &input[..aligned_out.len()];
    let mut residual = Vec::with_capacity(aligned_out.len());
    for (&i, &o) in aligned_in.iter().zip(aligned_out.iter()) {
        residual.push(i - o);
    }
    times_us.sort_unstable();
    let p50 = percentile(&times_us, 0.50);
    let p99 = percentile(&times_us, 0.99);
    let max_us = times_us.last().copied().unwrap_or(0);
    let total_us: u64 = times_us.iter().sum();
    let audio_us = (n_frames as f64) * 10_000.0;
    let rtf = if audio_us > 0.0 {
        total_us as f64 / audio_us
    } else {
        0.0
    };
    let delay_ms = delay_samples as f64 / 48.0;
    let hum_slice_start = 48_000usize.min(aligned_out.len());
    let hum_slice_end = 96_000usize.min(aligned_out.len());
    let hum_in = rms(&aligned_in[hum_slice_start..hum_slice_end]);
    let hum_out = rms(&aligned_out[hum_slice_start..hum_slice_end]);
    let hum_atten_db = if hum_in > 1e-6 && hum_out > 1e-6 {
        20.0 * (hum_in / hum_out).log10()
    } else {
        0.0
    };
    let wh_start = (2.3 * 48_000.0) as usize;
    let wh_end = (3.2 * 48_000.0) as usize;
    let whisper_onset_ratio = if wh_end <= aligned_out.len() {
        let wi = rms(&aligned_in[wh_start..wh_end]);
        let wo = rms(&aligned_out[wh_start..wh_end]);
        if wi > 1e-6 { wo / wi } else { 1.0 }
    } else {
        1.0
    };
    let metrics = format!(
        "    \"{name}\": {{\"delay_ms\": {delay_ms:.2}, \"frame_us_p50\": {p50}, \"frame_us_p99\": {p99}, \"frame_us_max\": {max_us}, \"rtf\": {rtf:.4}, \"hum_attenuation_db\": {hum_atten_db:.2}, \"whisper_onset_ratio\": {whisper_onset_ratio:.3}}}"
    );
    Ok((aligned_out, residual, metrics))
}

fn main() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    let mut input_path: Option<PathBuf> = None;
    let mut synthetic = false;
    let mut out_dir = PathBuf::from("ab_out");
    let default_ll = PathBuf::from("rust/crates/zabor-native/assets/models/DeepFilterNet3_ll_onnx.tar.gz");
    let mut ll_model_path: Option<PathBuf> = default_ll.exists().then_some(default_ll);
    let mut modes = vec!["ull-fixed".to_string(), "causal-null".to_string()];
    #[cfg(feature = "neural")]
    {
        modes.push("causal-rnnoise".to_string());
    }
    let mut blind = false;
    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--input" if i + 1 < args.len() => {
                input_path = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--synthetic" => {
                synthetic = true;
                i += 1;
            }
            "--out" if i + 1 < args.len() => {
                out_dir = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--ll-model" if i + 1 < args.len() => {
                ll_model_path = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--modes" if i + 1 < args.len() => {
                modes = args[i + 1]
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .collect();
                i += 2;
            }
            "--blind" => {
                blind = true;
                i += 1;
            }
            other => return Err(format!("unknown arg: {other}")),
        }
    }
    fs::create_dir_all(&out_dir).map_err(|e| format!("mkdir {}: {e}", out_dir.display()))?;
    let samples = if synthetic || input_path.is_none() {
        let (mixed, _, _) = build_synthetic_fixture();
        mixed
    } else {
        let wav = read_wav(input_path.as_ref().unwrap())?;
        if wav.sample_rate == 48_000 {
            wav.samples
        } else {
            #[cfg(feature = "resampler")]
            {
                let mut resampler =
                    zabor_dsp::jitter::Resampler48::new(wav.sample_rate, 48_000, 1, 512)
                        .ok_or_else(|| "failed to init resampler".to_string())?;
                let est = ((wav.samples.len() as f64) * 48_000.0 / f64::from(wav.sample_rate))
                    as usize
                    + 1024;
                let mut out = vec![0.0_f32; est];
                let n = resampler.process_mono_into(&wav.samples, &mut out);
                out.truncate(n);
                out
            }
            #[cfg(not(feature = "resampler"))]
            return Err("non-48k wav requires --features resampler".into());
        }
    };
    let ll_ref = ll_model_path.as_deref();
    let mut json_entries = Vec::new();
    let mut blind_key = Vec::new();
    for (idx, mode) in modes.iter().enumerate() {
        if mode == "causal-df3-ll" && ll_ref.is_none() {
            continue;
        }
        let (aligned, residual, metrics) = run_mode(mode, &samples, ll_ref)?;
        let stem = if blind {
            let letter = (b'A' + (idx as u8 % 26)) as char;
            let label = format!("candidate_{letter}");
            blind_key.push(format!("    \"{label}\": \"{mode}\""));
            label
        } else {
            mode.clone()
        };
        write_wav_f32(&out_dir.join(format!("{stem}.wav")), 48_000, &aligned)?;
        write_wav_f32(
            &out_dir.join(format!("{stem}_residual.wav")),
            48_000,
            &residual,
        )?;
        json_entries.push(metrics);
    }
    let report = format!("{{\n  \"modes\": {{\n{}\n  }}\n}}\n", json_entries.join(",\n"));
    fs::write(out_dir.join("report.json"), report).map_err(|e| e.to_string())?;
    if blind {
        let key_json = format!("{{\n{}\n}}\n", blind_key.join(",\n"));
        fs::write(out_dir.join("blind_key.json"), key_json).map_err(|e| e.to_string())?;
    }
    Ok(())
}
