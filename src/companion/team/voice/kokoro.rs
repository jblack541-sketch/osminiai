use loqui_g2p::{Dialect, G2p, OovFallback};
use ort::{session::Session, value::Tensor};
use std::{collections::HashMap, path::Path, sync::LazyLock};

const STYLE: &[u8] = include_bytes!("../../../../assets/mini_promo_voice.npy");
const LIMIT: usize = 510;
static VOCAB: LazyLock<HashMap<char, i64>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../../assets/kokoro_vocab.json")).unwrap()
});

fn style(data: &[u8], count: usize) -> Option<Vec<f32>> {
    if !data.starts_with(b"\x93NUMPY\x01\x00") || !(1..=LIMIT).contains(&count) {
        return None;
    }
    let start = 10 + u16::from_le_bytes(data.get(8..10)?.try_into().ok()?) as usize;
    let header = std::str::from_utf8(data.get(10..start)?).ok()?;
    if !header.contains("'<f4'")
        || !header.contains("'fortran_order': False")
        || !header.contains("(510, 1, 256)")
        || data.len() != start + LIMIT * 1024
    {
        return None;
    }
    let row = start + (count - 1) * 1024;
    Some(
        data[row..row + 1024]
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(f32::from_le_bytes)
            .collect(),
    )
}

// kokoro-onnx 0.6.1 splits oversized pieces recursively, then balances the
// batches by finding the tightest limit with the same number of passes.
const MARKS: [&str; 3] = [".!?…", ",;:", ""];
fn atoms<'a>(s: &'a [char], level: usize, out: &mut Vec<&'a [char]>) {
    if s.is_empty() {
        return;
    }
    if s.len() <= LIMIT || level == MARKS.len() {
        out.extend(s.chunks(LIMIT));
        return;
    }
    let mut start = 0;
    for i in 1..s.len() {
        if s[i] == ' ' && (MARKS[level].is_empty() || MARKS[level].contains(s[i - 1])) {
            atoms(&s[start..i], level + 1, out);
            start = i + 1;
        }
    }
    atoms(&s[start..], level + 1, out);
}
fn batches(phones: &str) -> Vec<String> {
    let filtered: String = phones.chars().filter(|c| VOCAB.contains_key(c)).collect();
    let chars: Vec<_> = filtered
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect();
    let mut pieces = vec![];
    atoms(&chars, 0, &mut pieces);
    let pack = |limit| {
        let mut result = Vec::new();
        let mut current = String::new();
        let mut n = 0;
        for piece in &pieces {
            if n + piece.len() + 1 > limit && n > 0 {
                result.push(std::mem::take(&mut current));
                n = 0;
            }
            if n > 0 {
                current.push(' ');
                n += 1;
            }
            current.extend(piece.iter());
            n += piece.len();
        }
        if n > 0 {
            result.push(current)
        }
        result
    };
    let mut high = LIMIT;
    let mut low = pieces.iter().map(|s| s.len()).max().unwrap_or(LIMIT);
    let fewest = pack(high).len();
    while low < high {
        let mid = (low + high) / 2;
        if pack(mid).len() <= fewest {
            high = mid
        } else {
            low = mid + 1
        }
    }
    pack(low)
}

fn tokens(batch: &str) -> Vec<i64> {
    std::iter::once(0)
        .chain(batch.chars().map(|c| VOCAB[&c]))
        .chain([0])
        .collect()
}

// Centered 2048-sample power frames, 512 hop, 60 dB below peak RMS.
fn trim(x: &[f32]) -> &[f32] {
    let powers: Vec<_> = (0..=x.len())
        .step_by(512)
        .map(|i| {
            (x[i.saturating_sub(1024)..(i + 1024).min(x.len())]
                .iter()
                .map(|v| v * v)
                .sum::<f32>()
                / 2048.)
                .max(1e-10)
        })
        .collect();
    let floor = powers.iter().copied().fold(0., f32::max) * 1e-6;
    let first = powers.iter().position(|p| *p > floor).unwrap_or(0);
    let last = powers.iter().rposition(|p| *p > floor).unwrap_or(0);
    &x[first * 512..x.len().min((last + 1) * 512)]
}
fn wav(samples: &[f32]) -> Option<Vec<u8>> {
    let peak = samples.iter().map(|s| s.abs()).fold(0., f32::max);
    if peak < 1e-6 || !peak.is_finite() {
        return None;
    }
    let bytes = samples.len() as u32 * 2;
    let mut w = b"RIFF".to_vec();
    w.extend((36 + bytes).to_le_bytes());
    w.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    w.extend(24000u32.to_le_bytes());
    w.extend(48000u32.to_le_bytes());
    w.extend(b"\x02\0\x10\0data");
    w.extend(bytes.to_le_bytes());
    for s in samples {
        w.extend(((s / peak * 30000.).round() as i16).to_le_bytes())
    }
    Some(w)
}

pub(super) struct Engine {
    session: Session,
    g2p: G2p,
}
impl Engine {
    pub(super) fn load(model: &Path, library: &Path) -> Result<Self, &'static str> {
        let library = library.canonicalize().map_err(|_| "ONNX Runtime missing")?;
        static ORT_ENV: std::sync::OnceLock<std::sync::Arc<ort::environment::Environment>> =
            std::sync::OnceLock::new();
        let env = if let Some(existing) = ORT_ENV.get() {
            existing.clone()
        } else {
            let built = ort::init_from(library)
                .map_err(|_| {
                    if cfg!(windows) {
                        "Mini voice needs the Microsoft Visual C++ Redistributable (x64): https://aka.ms/vs/17/release/vc_redist.x64.exe"
                    } else {
                        "ONNX Runtime library failed to load"
                    }
                })?
                .build()
                .map_err(|_| "ONNX Runtime unavailable")?;
            let _ = ORT_ENV.set(built.clone());
            ORT_ENV.get().cloned().unwrap_or(built)
        };
        let session = Session::builder(&env)
            .map_err(|_| "session unavailable")?
            .with_intra_threads(2)
            .map_err(|_| "thread setup failed")?
            .commit_from_file(model)
            .map_err(|_| "cannot load Kokoro model")?;
        let g2p = G2p::new(Dialect::British, OovFallback::Neural)
            .map_err(|_| "British phonemizer unavailable")?;
        Ok(Self { session, g2p })
    }
    pub(super) fn synth(&mut self, line: &str) -> Option<Vec<u8>> {
        let phones = self.g2p.phonemize(&line.replace("OSminiAI", "OS mini AI"));
        let parts = batches(&phones);
        let mut samples = vec![];
        for (i, batch) in parts.iter().enumerate() {
            let ids = tokens(batch);
            let style = Tensor::from_array(([1usize, 256], style(STYLE, ids.len() - 2)?)).ok()?;
            let tokens = Tensor::from_array(([1, ids.len()], ids)).ok()?;
            let speed = Tensor::from_array(([1usize], vec![1f32])).ok()?;
            let output = self
                .session
                .run(ort::inputs!["tokens"=>tokens,"style"=>style,"speed"=>speed])
                .ok()?;
            samples.extend_from_slice(trim(output[0].try_extract_tensor::<f32>().ok()?.1));
            if i + 1 < parts.len() {
                let pause = match batch.chars().last()? {
                    c if MARKS[0].contains(c) => 6000,
                    c if MARKS[1].contains(c) => 2400,
                    _ => 0,
                };
                samples.resize(samples.len() + pause, 0.);
            }
        }
        wav(&samples)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const LINE: &str = "Gamemaker says: the new build is ready. Click me to pick a bot and chat.";
    #[test]
    fn long_batches_preserve_phonemes() {
        let phones = "ˈɒ cat. ".repeat(600);
        let parts = batches(&phones);
        assert!(parts.len() > 2);
        assert_eq!(parts.join(" "), phones.trim());
        for part in parts {
            let ids = tokens(&part);
            assert!(ids.len() <= 512);
            assert!(style(STYLE, ids.len() - 2).is_some());
        }
    }

    #[test]
    fn styles_and_vocab() {
        assert_eq!(style(STYLE, 1).unwrap().len(), 256);
        assert_ne!(style(STYLE, 1), style(STYLE, 510));
        assert!(style(STYLE, 0).is_none() && style(&STYLE[..128], 1).is_none());
        assert_eq!(tokens(&batches(" ˈɒ❓  .")[0]), [0, 156, 71, 16, 4, 0]);
        assert_eq!(batches(&"ɒ".repeat(511))[1], "ɒ");
        assert_eq!(batches(&"cat. ".repeat(120))[0], "cat. ".repeat(60).trim());
    }
    #[test]
    fn british() {
        let g = G2p::new(Dialect::British, OovFallback::Neural).unwrap();
        for s in [LINE, "OSminiAI", "VFX & 3D", "Gamemaker"] {
            println!("{s} -> {}", g.phonemize(s));
        }
        println!("OSminiAI expanded -> {}", g.phonemize("OS mini AI"));
        assert!(g.phonemize("OS mini AI").contains("ˈAˌI"));
        assert!(g.phonemize("bot").contains('ɒ'));
    }
    #[test]
    #[ignore]
    fn promo_wav() {
        let mut e = Engine::load(
            Path::new(&std::env::var("OSMINIAI_KOKORO_MODEL").unwrap()),
            Path::new(&std::env::var("OSMINIAI_ORT_DYLIB").unwrap()),
        )
        .unwrap();
        std::fs::write(
            std::env::var("OSMINIAI_WAV_OUT").unwrap(),
            e.synth(LINE).unwrap(),
        )
        .unwrap();
    }
}
