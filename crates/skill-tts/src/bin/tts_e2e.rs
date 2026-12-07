// SPDX-License-Identifier: GPL-3.0-only
//! Headless end-to-end check of an engine: text → WAV → Whisper. Nothing plays.
//!
//! ```bash
//! cargo run -p skill-tts --features tts-engines,whisper-validate --release --bin tts-e2e
//! ENGINE=pocket-tts MODEL=french VOICE=estelle TEXT="Bonjour." WHISPER_LANG=fr …
//! ```

use std::path::PathBuf;

fn var(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

fn main() -> anyhow::Result<()> {
    let skill_dir = std::env::var("SKILL_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("skill-tts-e2e"));
    skill_tts::init_tts_dirs(&skill_dir);
    skill_tts::set_active_engine(var("ENGINE"), var("MODEL"), var("VOICE"));
    let text = std::env::var("TEXT").unwrap_or_else(|_| "Hello from Skill.".into());
    let started = std::time::Instant::now();
    let (pcm, rate) = skill_tts::engines::synthesize_pcm(&text)?;
    let secs = pcm.len() as f32 / rate as f32;
    let peak = pcm.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    println!(
        "{:?}: {secs:.2} s of audio, peak {peak:.2}, in {:.1} s",
        skill_tts::active_engine(),
        started.elapsed().as_secs_f32()
    );
    anyhow::ensure!(peak > 0.01, "silence");
    let out = std::env::var("OUT_WAV")
        .map(PathBuf::from)
        .unwrap_or_else(|_| skill_dir.join("tts_e2e.wav"));
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut wav = hound::WavWriter::create(&out, spec)?;
    for s in &pcm {
        wav.write_sample((s.clamp(-1.0, 1.0) * 32767.0) as i16)?;
    }
    wav.finalize()?;
    println!("wrote {}", out.display());
    if var("WHISPER_VALIDATE") != "0" {
        let heard = match var("WHISPER_LANG").as_str() {
            "" | "en" => skill_tts::whisper_validate::validate_pcm_with_whisper(&pcm, rate, &text, 0.5)?,
            other => skill_tts::whisper_validate::transcribe(&pcm, rate, other)?,
        };
        println!("Whisper heard: {heard:?}");
    }
    Ok(())
}
