//! Recognizes one 16 kHz mono recording two ways, for tests/voice/compare:
//! live, as if it came from the microphone, and as a finished recording.
//!
//!   recognize <model.tzf> <language> <clip.wav> [words to expect, separated by commas]
//!
//! Prints one `name<TAB>value` per line.
use std::time::Instant;
use tinyasr::{Event, Files, Models, Session, Transcription, Word, lid};

const RATE: usize = tinyasr::SAMPLE_RATE as usize;
/// Half a second of silence in front: a clip that starts mid-word can come out empty.
const LEAD: usize = RATE / 2;

fn samples(path: &str) -> Vec<f32> {
    let bytes = std::fs::read(path).expect("can't read the clip");
    let data = bytes.windows(4).position(|w| w == b"data").expect("not a wav file") + 8;
    bytes[data..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect()
}

fn text(words: &[Word]) -> String {
    let mut out = String::new();
    for w in words {
        if !out.is_empty() && !w.join {
            out.push(' ');
        }
        out.push_str(&w.text);
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [model, lang, clip, rest @ ..] = &args[..] else { panic!("recognize <model.tzf> <language> <clip.wav> [words]") };
    let expect: Vec<&str> = rest.first().map(|w| w.split(',').collect()).unwrap_or_default();
    let dir = std::path::Path::new(model).parent().unwrap();
    let vad = std::fs::read(dir.join("silero_vad.onnx")).unwrap();
    let voice = samples(clip);
    let seconds = voice.len() as f64 / RATE as f64;
    let mut audio = vec![0.0; LEAD];
    audio.extend(&voice);

    let t = Instant::now();
    let mut models = Models::load(Files { asr: &std::fs::read(model).unwrap(), vad: &vad }).unwrap();
    models.set_threads(4);
    println!("load\t{:.0} ms", t.elapsed().as_secs_f64() * 1000.0);

    // Live, in blocks of 100 ms
    let mut s = Session::new(&models, lang, Default::default()).unwrap();
    s.set_context_phrases(&expect, 0.0);
    let (mut done, mut slowest, mut typed, mut first) = (Vec::new(), 0.0f64, Vec::new(), None);
    let t = Instant::now();
    for (i, block) in audio.chunks(RATE / 10).enumerate() {
        let b = Instant::now();
        let events = s.push(block);
        slowest = slowest.max(b.elapsed().as_secs_f64());
        let now = (i + 1) as f64 / 10.0;
        for e in events {
            match e {
                Event::Commit(w) if !w.is_empty() => {
                    typed.push(format!("{:.1}s after the last word", now - w.last().unwrap().end as f64));
                    done.extend(w);
                }
                Event::Partial { open, tail } if first.is_none() && !(open.is_empty() && tail.is_empty()) => {
                    first = Some(now - open.first().or(tail.first()).unwrap().start as f64);
                }
                _ => {}
            }
        }
    }
    let b = Instant::now();
    for e in s.finish() {
        if let Event::Commit(w) = e {
            done.extend(w);
        }
    }
    let end = b.elapsed().as_secs_f64();
    println!("live\t{}", text(&done));
    println!("live speed\t{:.0}x", seconds / t.elapsed().as_secs_f64());
    println!("live slowest block\t{:.0} ms", slowest * 1000.0);
    println!("live finish\t{:.0} ms", end * 1000.0);
    println!("live first word shown\t{}", first.map_or("-".into(), |f| format!("{f:.1}s after it began")));
    println!("live typed\t{}", if typed.is_empty() { "at the end".into() } else { typed.join(", ") });

    // The whole recording
    let t = Instant::now();
    let mut f = Transcription::new(&models, lang, tinyasr::DEFAULT_BEAM).unwrap();
    f.set_context_phrases(&expect, 0.0);
    f.push(&audio);
    f.finish();
    let words: Vec<Word> = f.flatten().collect();
    println!("whole\t{}", text(&words));
    println!("whole time\t{:.0} ms", t.elapsed().as_secs_f64() * 1000.0);

    // Which language, after hearing only the beginning
    let mut which = lid::Model::from_file(dir.join("tinylid.bin")).unwrap();
    which.set_vad(&vad).unwrap();
    which.set_threads(4);
    for heard in [1.0, 2.0, 3.0, 30.0] {
        let part = &audio[..audio.len().min(LEAD + (heard * RATE as f64) as usize)];
        let t = Instant::now();
        let guess = which.detect(part, &["en", "tr"]).map_or("none".into(), |(l, p)| format!("{l} {:.0}%", p * 100.0));
        println!("language {heard:.0}s\t{guess} ({:.0} ms)", t.elapsed().as_secs_f64() * 1000.0);
    }
}
