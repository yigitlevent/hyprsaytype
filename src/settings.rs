//! What you chose (settings.json) and the words you want written differently (corrections.txt).
use serde_json::{Value, json};
use std::path::PathBuf;

/// `Automatic` in the language list.
pub const AUTO: &str = "auto";

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// A language code, or [`AUTO`].
    pub language: String,
    /// The languages Automatic picks from: the ones you chose before.
    pub automatic: Vec<String>,
    /// Whether to look for newer models once a day.
    pub updates: bool,
}

fn folder(variable: &str, otherwise: &str) -> PathBuf {
    std::env::var_os(variable)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(otherwise))
        .join("hyprsaytype")
}

pub fn config() -> PathBuf {
    folder("XDG_CONFIG_HOME", ".config")
}

pub fn data() -> PathBuf {
    folder("XDG_DATA_HOME", ".local/share")
}

impl Settings {
    pub fn load() -> Settings {
        let v: Value = std::fs::read(config().join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Settings {
            language: v["language"].as_str().unwrap_or("en").to_string(),
            automatic: v["automatic"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
            updates: v["updates"].as_bool().unwrap_or(true),
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let v = json!({ "language": self.language, "automatic": self.automatic, "updates": self.updates });
        std::fs::create_dir_all(config())?;
        let new = config().join("settings.json.new");
        std::fs::write(&new, format!("{v:#}\n"))?;
        std::fs::rename(new, config().join("settings.json"))
    }
}

const CORRECTIONS: &str = "\
# Words to write differently, one per line: what it hears = what to write
# Capitals don't matter on the left. Lines that start with # are ignored.
#
# Hyperland = Hyprland
";

/// The pairs in corrections.txt, longest first. Makes the file if there's none.
pub fn corrections() -> Vec<(String, String)> {
    let path = config().join("corrections.txt");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| {
        let _ = std::fs::create_dir_all(config());
        let _ = std::fs::write(&path, CORRECTIONS);
        CORRECTIONS.into()
    });
    pairs(&text)
}

fn pairs(text: &str) -> Vec<(String, String)> {
    let mut all: Vec<_> = text
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(a, b)| (a.trim().to_lowercase(), b.trim().to_string()))
        .filter(|(a, _)| !a.is_empty())
        .collect();
    all.sort_by_key(|(a, _)| std::cmp::Reverse(a.len()));
    all
}

/// `text` with whole words replaced. "Hyperland'da" is the word Hyperland too.
pub fn correct(text: &str, pairs: &[(String, String)]) -> String {
    let mut out = String::new();
    let mut rest = text;
    'next: while let Some(c) = rest.chars().next() {
        if !out.chars().next_back().is_some_and(char::is_alphanumeric) {
            for (from, to) in pairs {
                if let Some(end) = starts_with(rest, from)
                    && !rest[end..].chars().next().is_some_and(char::is_alphanumeric)
                {
                    out.push_str(to);
                    rest = &rest[end..];
                    continue 'next;
                }
            }
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Where `text` goes on after `word` (lowercase), if it starts with it.
fn starts_with(text: &str, word: &str) -> Option<usize> {
    let mut want = word.chars();
    let mut left = want.next();
    for (at, c) in text.char_indices() {
        if left.is_none() {
            return Some(at);
        }
        for l in c.to_lowercase() {
            if left != Some(l) {
                return None;
            }
            left = want.next();
        }
    }
    left.is_none().then_some(text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrects_whole_words() {
        let p = pairs("# a = b\nHyperland = Hyprland\nquick shell = Quickshell\n\nshell = fish\n");
        for (said, want) in [
            ("Hyperland crashed.", "Hyprland crashed."),
            ("hyperland'da, HYPERLAND", "Hyprland'da, Hyprland"),
            ("Hyperlands", "Hyperlands"),
            ("I updated Quick Shell and shell", "I updated Quickshell and fish"),
            ("Çok güzel, öğleden sonra.", "Çok güzel, öğleden sonra."),
            ("eggshell shell", "eggshell fish"),
        ] {
            assert_eq!(correct(said, &p), want);
        }
    }
}
