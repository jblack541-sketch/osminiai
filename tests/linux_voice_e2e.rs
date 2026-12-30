#![cfg(target_os = "linux")]

use osminiai::companion::team::voice;
use std::{
    env, fs,
    path::{Path, PathBuf},
};

const SAMPLE_TEXT: &str = "Hello from OSminiAI on Linux.";

#[test]
#[ignore]
fn linux_voice_setup_and_wav_synthesis() {
    assert!(
        env::var_os("OSMINIAI_ORT_DYLIB").is_none(),
        "OSMINIAI_ORT_DYLIB must be unset to verify automatic Linux voice setup"
    );

    let tmp = tempfile::tempdir().expect("create tempdir for Linux voice E2E");
    let voice_dir = tmp.path().join("models").join("kokoro");
    assert_eq!(voice::runtime_library_path(&voice_dir), None);

    voice::setup(&voice_dir).expect("automatic Linux voice setup should succeed");

    let runtime_lib = voice_dir.join("libonnxruntime.so");
    let model_file = voice_dir.join("kokoro-v1.0.int8.onnx");
    assert!(runtime_lib.is_file(), "libonnxruntime.so must be extracted");
    assert!(model_file.is_file(), "kokoro-v1.0.int8.onnx must be downloaded");
    assert_eq!(
        voice::runtime_library_path(&voice_dir),
        Some(runtime_lib.clone())
    );

    let magic = fs::read(&runtime_lib).expect("read extracted libonnxruntime.so");
    assert!(
        magic.len() >= 4 && &magic[..4] == b"\x7fELF",
        "libonnxruntime.so must be a valid non-empty ELF shared library"
    );

    let wav = voice::synthesize_from_dir(&voice_dir, SAMPLE_TEXT)
        .expect("Kokoro should synthesize WAV audio on Linux");

    assert!(wav.len() > 44, "WAV output too small: {} bytes", wav.len());
    assert_eq!(&wav[0..4], b"RIFF", "WAV must start with RIFF header");
    assert_eq!(&wav[8..12], b"WAVE", "WAV must contain WAVE format tag");
    assert_eq!(&wav[12..16], b"fmt ", "WAV must contain fmt chunk");
    assert_eq!(&wav[36..40], b"data", "WAV must contain data chunk");

    let riff_size = u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize;
    let audio_format = u16::from_le_bytes(wav[20..22].try_into().unwrap());
    let channels = u16::from_le_bytes(wav[22..24].try_into().unwrap());
    let sample_rate = u32::from_le_bytes(wav[24..28].try_into().unwrap());
    let bits_per_sample = u16::from_le_bytes(wav[34..36].try_into().unwrap());
    let data_size = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;

    assert_eq!(riff_size + 8, wav.len(), "RIFF chunk size mismatch");
    assert_eq!(audio_format, 1, "expected uncompressed PCM WAV");
    assert_eq!(channels, 1, "expected mono WAV");
    assert_eq!(sample_rate, 24_000, "expected 24 kHz sample rate");
    assert_eq!(bits_per_sample, 16, "expected 16-bit PCM");
    assert_eq!(data_size, wav.len() - 44, "data chunk size mismatch");
    assert_eq!(data_size % 2, 0, "16-bit PCM must have even byte count");

    let pcm = &wav[44..];
    let sample_count = pcm.len() / 2;
    let duration = sample_count as f64 / (sample_rate as f64 * channels as f64);
    let sum_sq: f64 = pcm
        .chunks_exact(2)
        .map(|chunk| {
            let sample = i16::from_le_bytes([chunk[0], chunk[1]]) as f64 / 32768.0;
            sample * sample
        })
        .sum();
    let rms = (sum_sq / sample_count as f64).sqrt();

    assert!(
        duration > 0.5,
        "expected synthesized audio duration > 0.5s, got {duration:.3}s"
    );
    assert!(
        rms > 0.01,
        "expected non-silent RMS amplitude > 0.01, got {rms:.6}"
    );

    let wav_out = env::var_os("OSMINIAI_VOICE_WAV_OUT")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| tmp.path().join("hello-linux.wav"));
    if let Some(parent) = wav_out.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).expect("create parent dir for WAV output");
        }
    }
    fs::write(&wav_out, &wav).expect("write synthesized WAV file");
    assert_eq!(
        fs::metadata(&wav_out).expect("stat WAV file").len() as usize,
        wav.len()
    );

    let report = serde_json::json!({
        "ok": true,
        "os": env::consts::OS,
        "arch": env::consts::ARCH,
        "text": SAMPLE_TEXT,
        "duration": duration,
        "sample_rate": sample_rate,
        "channels": channels,
        "bits_per_sample": bits_per_sample,
        "rms": rms,
        "bytes": wav.len(),
        "license_note": "ONNX Runtime v1.32.0 (MIT License, Microsoft); Kokoro v1.0 int8 ONNX model (Apache-2.0 / MIT)."
    });
    let report_json = serde_json::to_string_pretty(&report).expect("serialize voice report");
    println!("{report_json}");

    if let Some(report_path) = env::var_os("OSMINIAI_VOICE_REPORT_OUT").filter(|v| !v.is_empty()) {
        let report_path = Path::new(&report_path);
        if let Some(parent) = report_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).expect("create parent dir for JSON report");
            }
        }
        fs::write(report_path, &report_json).expect("write JSON voice report");
    }
}
