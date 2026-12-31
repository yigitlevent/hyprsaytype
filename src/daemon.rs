//! The part that stays in the background: it keeps the model ready, and tells whoever
//! follows its status what's going on.
use crate::desktop::Desktop;
use crate::settings::{self, AUTO, Settings};
use crate::{catalog, dictation, updates};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A model takes about 120 MB of memory. It goes after this long without dictating.
const UNLOAD: Duration = Duration::from_secs(600);

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Phase {
    #[default]
    Idle,
    Listening,
    Finishing,
}

#[derive(Clone, Default, PartialEq)]
pub struct Status {
    pub phase: Phase,
    /// The chosen language, or auto
    pub language: String,
    /// Your languages: the ones Automatic picks from
    pub languages: Vec<String>,
    /// The language it's listening in, once that's known
    pub heard: Option<String>,
    /// How loud it is, 0 to 1
    pub level: f32,
    /// Words that may still change
    pub partial: String,
    /// Final words, from this time or the last one
    pub text: String,
    /// You're in another window, so the rest of `text` isn't typed yet
    pub held: bool,
    /// What's being downloaded, and how much of it is there in percent
    pub download: Option<(String, u64)>,
    /// Your languages with a newer model, and how much there is to download in bytes
    pub update: Option<(Vec<String>, u64)>,
    pub error: String,
}

impl Status {
    fn json(&self) -> Value {
        json!({
            "state": match self.phase { Phase::Idle => "idle", Phase::Listening => "listening", Phase::Finishing => "finishing" },
            "language": self.language,
            "languages": self.languages,
            "heard": self.heard,
            "level": self.level,
            "partial": self.partial,
            "text": self.text,
            "held": self.held,
            "download": self.download.as_ref().map(|(l, p)| json!({ "language": l, "percent": p })),
            "update": self.update.as_ref().map(|(l, size)| json!({ "languages": l, "megabytes": size.div_ceil(1_000_000) })),
            "error": self.error,
        })
    }
}

type Loaded = Option<(PathBuf, Arc<tinyasr::Models>, Instant)>;

pub struct App {
    pub settings: Mutex<Settings>,
    pub stop: AtomicBool,
    /// You want to start again, so it shouldn't wait for anything
    pub hurry: AtomicBool,
    status: Mutex<Status>,
    followers: Mutex<Vec<UnixStream>>,
    loaded: Mutex<Loaded>,
}

impl App {
    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    /// Changes the status, and tells the followers if it's really different.
    pub fn change(&self, how: impl FnOnce(&mut Status)) {
        let mut s = self.status.lock().unwrap();
        let before = s.clone();
        how(&mut s);
        if *s != before {
            let line = format!("{}\n", s.json());
            self.followers.lock().unwrap().retain_mut(|f| f.write_all(line.as_bytes()).is_ok());
        }
    }

    pub fn models(&self, language: &str) -> Result<Arc<tinyasr::Models>, String> {
        let path = catalog::model_path(language).ok_or("There's no such language")?;
        let mut loaded = self.loaded.lock().unwrap();
        if let Some((p, m, used)) = loaded.as_mut()
            && *p == path
        {
            *used = Instant::now();
            return Ok(m.clone());
        }
        let mut m = tinyasr::Models::load_file(&path, catalog::vad()).map_err(|e| format!("The {} model doesn't load: {e}", catalog::name(language)))?;
        m.set_threads(4);
        let m = Arc::new(m);
        *loaded = Some((path, m.clone(), Instant::now()));
        Ok(m)
    }

    fn start(self: &Arc<App>, desktop: Desktop) {
        let language = self.settings.lock().unwrap().language.clone();
        if language != AUTO && !catalog::installed(&language) {
            desktop.notify(&format!("Downloading {} first.", catalog::name(&language)));
            return self.choose(&language, desktop);
        }
        self.hurry.store(true, Ordering::Relaxed);
        for _ in 0..40 {
            if self.status().phase != Phase::Finishing {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        {
            let mut s = self.status.lock().unwrap();
            if s.phase != Phase::Idle {
                return;
            }
            // Set here, so a second start can't come in between
            s.phase = Phase::Finishing;
        }
        self.stop.store(false, Ordering::Relaxed);
        self.hurry.store(false, Ordering::Relaxed);
        self.change(|s| {
            s.phase = Phase::Listening;
            s.heard = None;
            s.held = false;
            for t in [&mut s.partial, &mut s.text, &mut s.error] {
                t.clear();
            }
        });
        let app = self.clone();
        std::thread::spawn(move || {
            let result = dictation::run(&app, &desktop);
            app.change(|s| {
                s.phase = Phase::Idle;
                s.level = 0.0;
                s.partial.clear();
                s.error = result.err().unwrap_or_default();
            });
            let s = app.status();
            if s.held {
                desktop.notify("You were in another window, so the rest wasn't typed. To get all of it: hyprsaytype copy");
            } else if !s.error.is_empty() {
                desktop.notify(&s.error);
            }
        });
    }

    fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Switches to a language, and downloads it first if needed.
    fn choose(self: &Arc<App>, code: &str, desktop: Desktop) {
        if code == AUTO || catalog::installed(code) {
            return self.switch(code);
        }
        {
            let mut s = self.status.lock().unwrap();
            if s.download.is_some() {
                return;
            }
            s.download = Some((code.into(), 0));
        }
        self.change(|s| s.error.clear());
        let (app, code) = (self.clone(), code.to_string());
        std::thread::spawn(move || {
            let result = catalog::download(&code, |p| app.change(|s| s.download = Some((code.clone(), p))));
            if result.is_ok() {
                app.switch(&code);
            }
            app.show_updates();
            app.change(|s| {
                s.download = None;
                s.error = result.clone().err().unwrap_or_default();
            });
            desktop.notify(&result.map_or_else(|e| e, |()| format!("{} is ready.", catalog::name(&code))));
        });
    }

    /// Which of a model's languages to show: the ones on your list, or else all of them.
    fn yours(&self, file: &catalog::File) -> Vec<String> {
        let s = self.settings.lock().unwrap();
        let on = |c: &&&str| s.automatic.iter().chain([&s.language]).any(|x| x == **c);
        let some: Vec<String> = file.languages.iter().filter(on).map(|c| c.to_string()).collect();
        if some.is_empty() { file.languages.iter().map(|c| c.to_string()).collect() } else { some }
    }

    fn show_updates(&self) {
        let waiting = if self.settings.lock().unwrap().updates { updates::waiting() } else { Vec::new() };
        let size = waiting.iter().map(|(_, size)| size).sum();
        let languages: Vec<String> = waiting.iter().flat_map(|(f, _)| self.yours(f)).collect();
        self.change(|s| s.update = (!languages.is_empty()).then_some((languages, size)));
    }

    /// Gets the newer models.
    fn update(self: &Arc<App>) -> Result<String, String> {
        updates::look(true)?;
        self.show_updates();
        let waiting = updates::waiting();
        if waiting.is_empty() {
            return Ok("You have the newest models".into());
        }
        {
            let mut s = self.status.lock().unwrap();
            if s.download.is_some() {
                return Err("Something is already downloading".into());
            }
            s.download = Some((String::new(), 0));
        }
        let app = self.clone();
        std::thread::spawn(move || {
            let mut errors = Vec::new();
            for (file, size) in waiting {
                let code = app.yours(&file).remove(0);
                let mut shown = None;
                let result = updates::update(&file, |n| {
                    let percent = n * 100 / size.max(1);
                    if shown != Some(percent) {
                        shown = Some(percent);
                        app.change(|s| s.download = Some((code.clone(), percent)));
                    }
                });
                errors.extend(result.err());
            }
            *app.loaded.lock().unwrap() = None;
            app.show_updates();
            app.change(|s| {
                s.download = None;
                s.error = errors.join(". ");
            });
        });
        Ok("Updating".into())
    }

    /// Goes back to the model from before the update.
    fn back(&self, code: &str) -> Result<String, String> {
        let file = catalog::model(code).ok_or("Choose a language, not auto")?;
        if self.status().download.is_some() {
            return Err("Not while something is downloading".into());
        }
        updates::back(file.name)?;
        *self.loaded.lock().unwrap() = None;
        self.show_updates();
        Ok(format!("{} is back to the version before", catalog::name(code)))
    }

    fn switch(&self, code: &str) {
        let mut s = self.settings.lock().unwrap();
        s.language = code.into();
        if code != AUTO && !s.automatic.iter().any(|c| c == code) {
            s.automatic.push(code.into());
        }
        self.keep(&s);
    }

    /// Saves the settings and shows them.
    fn keep(&self, s: &Settings) {
        if let Err(e) = s.save() {
            self.change(|now| now.error = format!("Couldn't save your settings: {e}"));
        }
        self.change(|now| {
            now.language = s.language.clone();
            now.languages = s.automatic.clone();
        });
    }

    /// Takes a language off your list, and its model off the disk if none of the others use it.
    fn remove(&self, code: &str) -> Result<String, String> {
        if !catalog::installed(code) {
            return Err(format!("{} isn't downloaded", catalog::name(code)));
        }
        if self.status().phase != Phase::Idle {
            return Err("Not while dictating".into());
        }
        let mut s = self.settings.lock().unwrap();
        if s.language == code {
            return Err(format!("You're using {}. Choose another language first", catalog::name(code)));
        }
        let same = catalog::together(code);
        let needs = |c: &String| c != code && same.contains(&c.as_str());
        if let Some(other) = s.automatic.iter().chain([&s.language]).find(|c| needs(c)).cloned() {
            if !s.automatic.iter().any(|c| c == code) {
                return Err(format!("{} uses the same model", catalog::name(&other)));
            }
        } else {
            catalog::remove(code).map_err(|e| e.to_string())?;
            *self.loaded.lock().unwrap() = None;
        }
        s.automatic.retain(|c| c != code);
        self.keep(&s);
        drop(s);
        self.show_updates();
        Ok(format!("Removed {}", catalog::name(code)))
    }

    fn languages(&self) -> Value {
        let s = self.settings.lock().unwrap();
        let row = |l: catalog::Language| {
            json!({
                "code": l.code,
                "name": l.name,
                "installed": catalog::installed(l.code),
                "older": catalog::model(l.code).is_some_and(|f| updates::before(f.name)),
                "automatic": s.automatic.iter().any(|c| c == l.code),
                "megabytes": catalog::model(l.code).map_or(0, |f| f.size.div_ceil(1_000_000)),
            })
        };
        Value::Array(catalog::languages().map(row).collect())
    }

    fn answer(self: &Arc<App>, command: &Value) -> Result<Value, String> {
        let argument = command["with"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>()).unwrap_or_default();
        let desktop = Desktop {
            variables: crate::desktop::VARIABLES.iter().filter_map(|n| Some((n.to_string(), command["desktop"][n].as_str()?.to_string()))).collect(),
        };
        let language = |what: &str| if what == AUTO { Ok(AUTO) } else { catalog::find(what).ok_or(format!("No language called {what}. See: hyprsaytype languages")) };
        match (command["do"].as_str().unwrap_or_default(), &argument[..]) {
            ("toggle", []) if self.status().phase != Phase::Listening => self.start(desktop),
            ("start", []) => self.start(desktop),
            ("toggle" | "stop", []) => self.stop(),
            ("copy", []) => desktop.copy(&self.status().text)?,
            ("language", []) => return Ok(json!(self.settings.lock().unwrap().language)),
            ("language", [what]) => self.choose(language(what)?, desktop),
            ("remove", [what]) => return self.remove(language(what)?).map(Value::String),
            ("automatic", several) if !several.is_empty() => {
                let codes = several.iter().map(|w| language(w)).collect::<Result<Vec<_>, _>>()?;
                if let Some(c) = codes.iter().find(|c| **c == AUTO || !catalog::installed(c)) {
                    return Err(format!("{} isn't downloaded", catalog::name(c)));
                }
                let mut s = self.settings.lock().unwrap();
                s.automatic = codes.iter().map(|c| c.to_string()).collect();
                self.keep(&s);
            }
            ("update", []) => return self.update().map(Value::String),
            ("back", [what]) => return self.back(language(what)?).map(Value::String),
            ("updates", [what @ ("on" | "off")]) => {
                let mut s = self.settings.lock().unwrap();
                s.updates = *what == "on";
                self.keep(&s);
                drop(s);
                self.show_updates();
            }
            ("languages", []) => return Ok(self.languages()),
            ("status", []) => return Ok(self.status().json()),
            _ => return Err("Not a command. See: hyprsaytype help".into()),
        }
        Ok(Value::Null)
    }

    fn serve(self: &Arc<App>, stream: UnixStream) {
        let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
        let Ok(mut out) = stream.try_clone() else { return };
        let mut line = String::new();
        if BufReader::new(stream).read_line(&mut line).is_err() {
            return;
        }
        let command: Value = serde_json::from_str(&line).unwrap_or_default();
        match command["do"].as_str() {
            Some("follow") => {
                // With the lock, so no change falls between the first line and the rest
                let s = self.status.lock().unwrap();
                if writeln!(out, "{}", s.json()).is_ok() {
                    self.followers.lock().unwrap().push(out);
                }
            }
            Some("quit") => {
                let _ = std::fs::remove_file(socket());
                std::process::exit(0);
            }
            _ => {
                let answer = match self.answer(&command) {
                    Ok(v) => json!({ "ok": v }),
                    Err(e) => json!({ "error": e }),
                };
                let _ = writeln!(out, "{answer}");
            }
        }
    }
}

/// HYPRSAYTYPE_SOCKET is for tests, which shouldn't reach the one you're using.
pub fn socket() -> PathBuf {
    if let Some(path) = std::env::var_os("HYPRSAYTYPE_SOCKET") {
        return path.into();
    }
    PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into())).join("hyprsaytype.sock")
}

pub fn run() -> Result<(), String> {
    let path = socket();
    if UnixStream::connect(&path).is_ok() {
        return Err("It's already running".into());
    }
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let settings = Settings::load();
    settings::corrections();
    let app = Arc::new(App {
        status: Mutex::new(Status { language: settings.language.clone(), languages: settings.automatic.clone(), ..Default::default() }),
        settings: Mutex::new(settings),
        stop: AtomicBool::new(false),
        hurry: AtomicBool::new(false),
        followers: Mutex::default(),
        loaded: Mutex::default(),
    });
    let tidy = app.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(60));
            if tidy.status().phase == Phase::Idle {
                tidy.loaded.lock().unwrap().take_if(|(_, _, used)| used.elapsed() > UNLOAD);
            }
        }
    });
    let looking = app.clone();
    std::thread::spawn(move || {
        loop {
            looking.show_updates();
            // Asks at most once a day. Without internet it tries again in an hour
            let wanted = looking.settings.lock().unwrap().updates;
            if wanted && updates::look(false).is_ok() {
                looking.show_updates();
            }
            std::thread::sleep(Duration::from_secs(3600));
        }
    });
    for stream in listener.incoming().flatten() {
        let app = app.clone();
        std::thread::spawn(move || app.serve(stream));
    }
    Ok(())
}
