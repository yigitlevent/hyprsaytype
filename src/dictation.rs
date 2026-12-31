//! From the microphone to typed text.
use crate::daemon::{App, Phase};
use crate::desktop::Desktop;
use crate::{catalog, settings};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};
use tinyasr::{Event, Models, Session, Word, lid};

const RATE: usize = tinyasr::SAMPLE_RATE as usize;
/// Half a second of silence in front: sound that starts mid-word can come out empty.
const LEAD: usize = RATE / 2;
/// Stops by itself after this long without a word, so a forgotten microphone doesn't type.
const FORGOTTEN: Duration = Duration::from_secs(60);
/// After you've stopped, how long it waits for you to come back to your window. Reaching for a
/// button on a bar can take you through other windows.
const AWAY: Duration = Duration::from_secs(10);
/// Automatic: after a second of speech it says which language if it's sure enough, and
/// after this many seconds it says it anyway. Earlier guesses are often wrong.
const ENOUGH: f32 = 4.0;
const SURE: f32 = 0.3;

struct Microphone {
    child: Child,
    sound: Receiver<Vec<f32>>,
    stopping: bool,
}

enum Sound {
    Block(Vec<f32>),
    Nothing,
    End,
}

impl Microphone {
    /// The default input device, whichever that is.
    fn open() -> Result<Microphone, String> {
        let mut child = Command::new("pw-record")
            .args(["--raw", "--rate", "16000", "--channels", "1", "--format", "s16", "--latency", "50ms", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "pw-record isn't installed (PipeWire)")?;
        let mut out = child.stdout.take().unwrap();
        let (send, sound) = channel();
        std::thread::spawn(move || {
            let mut bytes = vec![0; RATE / 10 * 2];
            loop {
                let mut n = 0;
                while n < bytes.len() {
                    match out.read(&mut bytes[n..]) {
                        Ok(0) | Err(_) => break,
                        Ok(k) => n += k,
                    }
                }
                let block = bytes[..n].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
                if n == 0 || send.send(block).is_err() || n < bytes.len() {
                    break;
                }
            }
        });
        Ok(Microphone { child, sound, stopping: false })
    }

    /// The next tenth of a second. Once you've stopped it, what's still on its way, then the end.
    fn next(&mut self, app: &App) -> Sound {
        if app.stop.load(Ordering::Relaxed) && !self.stopping {
            self.stopping = true;
            let _ = Command::new("kill").args(["-INT", &self.child.id().to_string()]).status();
        }
        match self.sound.recv_timeout(Duration::from_millis(if self.stopping { 500 } else { 100 })) {
            Ok(block) => {
                let loud = (block.iter().map(|x| x * x).sum::<f32>() / block.len().max(1) as f32).sqrt();
                // From -50 dB to -5 dB, the way it sounds
                let level = (20.0 * loud.max(1e-5).log10() + 50.0) / 45.0;
                app.change(|s| s.level = (level.clamp(0.0, 1.0) * 20.0).round() / 20.0);
                Sound::Block(block)
            }
            Err(RecvTimeoutError::Timeout) if !self.stopping => Sound::Nothing,
            Err(_) => Sound::End,
        }
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Listens until you stop it. What went wrong, if anything, is the error.
pub fn run(app: &Arc<App>, desktop: &Desktop) -> Result<(), String> {
    let mut microphone = Microphone::open()?;
    let chosen = app.settings.lock().unwrap().clone();
    let ready: Vec<&str> = chosen.automatic.iter().map(String::as_str).filter(|c| catalog::installed(c)).collect();
    let (language, sound, ended) = match (chosen.language.as_str(), &ready[..]) {
        (settings::AUTO, []) => return Err("Choose a language first".into()),
        (settings::AUTO, [only]) => (only.to_string(), vec![0.0; LEAD], false),
        (settings::AUTO, several) => match which(app, &mut microphone, several)? {
            Some(found) => found,
            None => return Err("Heard nothing".into()),
        },
        (code, _) => (code.to_string(), vec![0.0; LEAD], false),
    };
    app.change(|s| s.heard = Some(language.clone()));
    let models = app.models(&language)?;
    let mut writer = Writer { app, desktop, window: None, corrections: settings::corrections(), written: false, waiting: String::new() };
    listen(app, &mut microphone, &models, &language, sound, ended, &mut writer)?;
    if app.status().text.is_empty() { Err("Heard nothing".into()) } else { Ok(()) }
}

type Found = Option<(String, Vec<f32>, bool)>;

/// Automatic: listens just long enough to tell the language. None if you stopped without a word.
fn which(app: &App, microphone: &mut Microphone, languages: &[&str]) -> Result<Found, String> {
    let mut lid = lid::Model::from_file(catalog::lid()).map_err(String::from)?;
    lid.set_vad(&std::fs::read(catalog::vad()).map_err(|e| e.to_string())?).map_err(String::from)?;
    lid.set_threads(4);
    let mut sound = vec![0.0; LEAD];
    let (mut checked, start) = (0, Instant::now());
    loop {
        let ended = match microphone.next(app) {
            Sound::Block(b) => {
                sound.extend(b);
                false
            }
            Sound::Nothing => continue,
            Sound::End => true,
        };
        if !ended && sound.len() < checked + RATE / 2 {
            continue;
        }
        checked = sound.len();
        let speech = lid.speech_ranges(&sound).unwrap_or_default();
        let seconds = speech.iter().map(|(a, b)| b - a).sum::<usize>() as f32 / RATE as f32;
        if seconds == 0.0 {
            if ended {
                return Ok(None);
            }
            if start.elapsed() > FORGOTTEN {
                app.stop.store(true, Ordering::Relaxed);
            }
            continue;
        }
        if !ended && seconds < 1.0 {
            continue;
        }
        // None: it knows none of them
        let (code, p) = lid.detect(&sound, languages).unwrap_or((languages[0].into(), 1.0));
        if ended || p >= SURE || seconds >= ENOUGH {
            return Ok(Some((code, sound, ended)));
        }
    }
}

fn listen(app: &App, microphone: &mut Microphone, models: &Models, language: &str, sound: Vec<f32>, ended: bool, writer: &mut Writer) -> Result<(), String> {
    let mut session = Session::new(models, language, tinyasr::Options::default())?;
    let mut quiet = Instant::now();
    let mut block = sound;
    let mut more = !ended;
    loop {
        for e in session.push(&block) {
            quiet = Instant::now();
            writer.event(e)?;
        }
        writer.write()?;
        if !more {
            break;
        }
        block = match microphone.next(app) {
            Sound::Block(b) => b,
            Sound::Nothing => Vec::new(),
            Sound::End => {
                more = false;
                Vec::new()
            }
        };
        if quiet.elapsed() > FORGOTTEN {
            app.stop.store(true, Ordering::Relaxed);
        }
    }
    app.change(|s| {
        s.phase = Phase::Finishing;
        s.level = 0.0;
    });
    for e in session.finish() {
        writer.event(e)?;
    }
    let stopped = Instant::now();
    while !writer.write()? && stopped.elapsed() < AWAY && !app.hurry.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

struct Writer<'a> {
    app: &'a App,
    desktop: &'a Desktop,
    /// Where you were at the first sentence: the only place it types
    window: Option<String>,
    /// What's left to type, for when you're back there
    waiting: String,
    corrections: Vec<(String, String)>,
    written: bool,
}

impl Writer<'_> {
    fn event(&mut self, e: Event) -> Result<(), String> {
        match e {
            Event::Partial { open, tail } => {
                let words = join(open.iter().chain(&tail));
                let words = settings::correct(&words, &self.corrections);
                self.app.change(|s| s.partial = words);
            }
            Event::Commit(words) if !words.is_empty() => {
                let joined = words[0].join;
                let mut text = settings::correct(&join(words.iter()), &self.corrections);
                if self.written && !joined {
                    text.insert(0, ' ');
                }
                self.written = true;
                self.waiting.push_str(&text);
                self.app.change(|s| {
                    s.text.push_str(&text);
                    s.partial.clear();
                });
                self.write()?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Types what's waiting. False if you're not there.
    fn write(&mut self) -> Result<bool, String> {
        let typed = self.waiting.is_empty() || self.desktop.write(&self.waiting, &mut self.window)?;
        if typed {
            self.waiting.clear();
        }
        self.app.change(|s| s.held = !typed);
        Ok(typed)
    }
}

fn join<'a>(words: impl Iterator<Item = &'a Word>) -> String {
    let mut out = String::new();
    for w in words {
        if !out.is_empty() && !w.join {
            out.push(' ');
        }
        out.push_str(&w.text);
    }
    out
}
