//! The whole app, with a stand-in microphone, keyboard and Hyprland.
//! It downloads a model (34 MB), so it only runs when asked: cargo test --release -- --include-ignored
//!
//! speech/jfk.wav is from John F. Kennedy's inaugural address (1961), which is in the public domain.
use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PROGRAM: &str = env!("CARGO_BIN_EXE_hyprsaytype");

struct Stage {
    folder: PathBuf,
    /// The window that has the keyboard
    window: Arc<Mutex<&'static str>>,
}

impl Stage {
    fn new() -> Stage {
        let folder = std::env::temp_dir().join(format!("hyprsaytype-test-{}", std::process::id()));
        for f in ["bin", "hypr/test"] {
            fs::create_dir_all(folder.join(f)).unwrap();
        }
        let wav = fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/speech/jfk.wav")).unwrap();
        let data = wav.windows(4).position(|w| w == b"data").unwrap() + 8;
        fs::write(folder.join("speech"), &wav[data..]).unwrap();
        let here = folder.display();
        // The recording, then silence until it's told to stop
        let microphone = format!("trap 'exit 0' INT\ncat {here}/speech\nwhile :; do head -c 3200 /dev/zero; sleep 0.1; done");
        for (name, script) in [("pw-record", microphone), ("wtype", format!("cat >> {here}/typed")), ("notify-send", String::new())] {
            let path = folder.join("bin").join(name);
            fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let window = Arc::new(Mutex::new("0x1"));
        let (hyprland, now) = (UnixListener::bind(folder.join("hypr/test/.socket.sock")).unwrap(), window.clone());
        std::thread::spawn(move || {
            for mut stream in hyprland.incoming().flatten() {
                let mut buffer = [0; 1024];
                let n = stream.read(&mut buffer).unwrap_or(0);
                let answer = if buffer[..n].starts_with(b"j/activewindow") { json!({ "address": *now.lock().unwrap() }).to_string() } else { "ok".into() };
                let _ = stream.write_all(answer.as_bytes());
            }
        });
        Stage { folder, window }
    }

    fn run(&self, arguments: &[&str]) -> Result<String, String> {
        let path = format!("{}:{}", self.folder.join("bin").display(), std::env::var("PATH").unwrap());
        let out = Command::new(PROGRAM)
            .args(arguments)
            .env("PATH", path)
            .env("HOME", &self.folder)
            .env("XDG_RUNTIME_DIR", &self.folder)
            .env("XDG_CONFIG_HOME", self.folder.join("config"))
            .env("XDG_DATA_HOME", self.folder.join("data"))
            .env("HYPRLAND_INSTANCE_SIGNATURE", "test")
            .env_remove("HYPRSAYTYPE_SOCKET")
            .output()
            .unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap().trim().to_string();
        if out.status.success() { Ok(text(out.stdout)) } else { Err(text(out.stderr)) }
    }

    fn status(&self) -> Value {
        serde_json::from_str(&self.run(&["status"]).unwrap()).unwrap()
    }

    fn wait(&self, what: &str, seconds: u64, done: impl Fn(&Value) -> bool) -> Value {
        let start = Instant::now();
        loop {
            let s = self.status();
            if done(&s) {
                return s;
            }
            assert!(start.elapsed() < Duration::from_secs(seconds), "{what}: {s}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn typed(&self) -> String {
        fs::read_to_string(self.folder.join("typed")).unwrap_or_default()
    }

    fn dictate(&self) -> Value {
        self.run(&["start"]).unwrap();
        self.wait("the speech", 60, |s| s["text"].as_str().unwrap().contains("country can do for you"));
        self.run(&["stop"]).unwrap();
        self.wait("stopping", 20, |s| s["state"] == "idle")
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = self.run(&["quit"]);
        let _ = fs::remove_dir_all(&self.folder);
    }
}

#[test]
#[ignore = "downloads a model"]
fn from_nothing_to_typed_text() {
    let stage = Stage::new();
    assert!(stage.run(&["language", "klingon"]).unwrap_err().contains("klingon"));

    // A language is downloaded when it's chosen
    stage.run(&["language", "english"]).unwrap();
    let s = stage.wait("the download", 300, |s| s["download"].is_null());
    assert_eq!((&s["error"], &s["language"]), (&json!(""), &json!("en")));

    // What it hears is typed, with your corrections
    fs::write(stage.folder.join("config/hyprsaytype/corrections.txt"), "americans = AMERICANS\n").unwrap();
    let s = stage.dictate();
    assert_eq!((stage.typed(), &s["held"]), (s["text"].as_str().unwrap().to_string(), &json!(false)));
    assert!(stage.typed().contains("fellow AMERICANS"), "{}", stage.typed());

    // In another window it waits, and types when you're back
    let before = stage.typed();
    *stage.window.lock().unwrap() = "";
    stage.run(&["start"]).unwrap();
    stage.wait("a sentence that waits", 60, |s| s["held"] == true);
    assert_eq!(stage.typed(), before);
    *stage.window.lock().unwrap() = "0x2";
    stage.wait("being back", 10, |s| s["held"] == false);
    assert!(stage.typed().len() > before.len());
    stage.run(&["stop"]).unwrap();
    stage.wait("stopping", 20, |s| s["state"] == "idle");

    // An older model gets updated, and can come back
    let models = stage.folder.join("data/hyprsaytype/models");
    let (memory, model, old) = (models.join("versions.json"), models.join("en-ru-uk.tzf"), models.join("en-ru-uk.tzf.old"));
    stage.run(&["quit"]).unwrap();
    let mut v: Value = serde_json::from_slice(&fs::read(&memory).unwrap()).unwrap();
    v["have"]["en-ru-uk.tzf"] = json!("an older one");
    fs::write(&memory, v.to_string()).unwrap();
    match stage.run(&["update"]) {
        // GitHub answers 60 questions an hour from one address, and its own machines share theirs
        Err(e) if e.contains("403") || e.contains("429") => eprintln!("Not tested, GitHub is busy: {e}"),
        answer => {
            assert_eq!(answer.unwrap(), "Updating");
            let s = stage.wait("the update", 300, |s| s["download"].is_null());
            assert_eq!((&s["error"], &s["update"]), (&json!(""), &Value::Null));
            assert!(model.exists() && old.exists());
            stage.run(&["back", "en"]).unwrap();
            assert!(model.exists() && !old.exists() && stage.status()["update"].is_null());
        }
    }

    // Automatic, and removing
    stage.run(&["language", "auto"]).unwrap();
    assert!(!stage.dictate()["text"].as_str().unwrap().is_empty());
    stage.run(&["remove", "english"]).unwrap();
    assert!(!model.exists());
}
