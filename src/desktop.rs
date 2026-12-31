//! The windows and the keyboard: which window you're in, and typing into it.
use serde_json::Value;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// What tells the desktops apart. It comes with each command, so the app also works
/// for one that started after it.
pub const VARIABLES: [&str; 3] = ["HYPRLAND_INSTANCE_SIGNATURE", "WAYLAND_DISPLAY", "XDG_RUNTIME_DIR"];

/// How long to wait for you to let go of Super, Ctrl or Alt.
const PATIENCE: Duration = Duration::from_secs(5);
const HELD_KEYS: &str = r#"for _, k in ipairs({ "Super_L", "Super_R", "Control_L", "Control_R", "Alt_L", "Alt_R", "ISO_Level3_Shift", "Shift_L", "Shift_R" }) do if hl.is_key_down(k) then error("KEY-HELD") end end"#;

#[derive(Clone, Default)]
pub struct Desktop {
    pub variables: Vec<(String, String)>,
}

impl Desktop {
    fn get(&self, name: &str) -> Option<&str> {
        self.variables.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    fn command(&self, program: &str) -> Command {
        let mut c = Command::new(program);
        c.envs(self.variables.iter().map(|(n, v)| (n, v))).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        c
    }

    /// Asks Hyprland. None if this isn't Hyprland.
    fn ask(&self, what: &str) -> Option<String> {
        let path = format!("{}/hypr/{}/.socket.sock", self.get("XDG_RUNTIME_DIR")?, self.get("HYPRLAND_INSTANCE_SIGNATURE")?);
        let mut s = UnixStream::connect(path).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
        s.write_all(what.as_bytes()).ok()?;
        let mut answer = String::new();
        s.read_to_string(&mut answer).ok()?;
        Some(answer)
    }

    /// The window that has the keyboard: "" if there's none, None if there's no way to know.
    pub fn window(&self) -> Option<String> {
        let v: Value = serde_json::from_str(&self.ask("j/activewindow")?).ok()?;
        Some(v["address"].as_str().unwrap_or_default().to_string())
    }

    /// Waits until no modifier key is held: Hyprland would add it to everything that's
    /// typed, and a sentence would set off your shortcuts.
    fn hands_off(&self) -> bool {
        let start = Instant::now();
        while self.ask(&format!("eval {HELD_KEYS}")).is_some_and(|a| a.contains("KEY-HELD")) {
            if start.elapsed() > PATIENCE {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        true
    }

    /// Types `text` if you're in `window`, which is the one you're in now if it isn't set yet.
    /// False if you're somewhere else.
    pub fn write(&self, text: &str, window: &mut Option<String>) -> Result<bool, String> {
        if window.is_none() {
            *window = self.window().filter(|w| !w.is_empty());
        }
        let there = || self.window().is_none_or(|now| Some(&now) == window.as_ref());
        if !there() || !self.hands_off() || !there() {
            return Ok(false);
        }
        // Never Enter or Tab, whatever the text is
        let text: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        self.feed("wtype", &["-"], &text).map(|()| true)
    }

    pub fn copy(&self, text: &str) -> Result<(), String> {
        self.feed("wl-copy", &[], text)
    }

    fn feed(&self, program: &str, arguments: &[&str], text: &str) -> Result<(), String> {
        let mut child = self.command(program).args(arguments).stdin(Stdio::piped()).spawn().map_err(|_| format!("{program} isn't installed"))?;
        child.stdin.take().unwrap().write_all(text.as_bytes()).map_err(|e| format!("{program}: {e}"))?;
        match child.wait() {
            Ok(s) if s.success() => Ok(()),
            _ => Err(format!("{program} didn't work here")),
        }
    }

    pub fn notify(&self, text: &str) {
        if let Ok(mut child) = self.command("notify-send").args(["-a", "hyprsaytype", "-i", "audio-input-microphone", "Dictation", text]).spawn() {
            std::thread::spawn(move || child.wait());
        }
    }
}
