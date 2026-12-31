//! The languages there are, and their models on disk. The lists are made by catalog/update.
use crate::{settings, updates};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const MODELS: &str = include_str!("../catalog/models.tsv");
const LANGUAGES: &str = include_str!("../catalog/languages.tsv");

/// Finds speech in the sound, and tells languages apart. Needed whatever you speak.
const VAD: &str = "silero_vad.onnx";
const LID: &str = "tinylid.bin";

pub struct File {
    pub name: &'static str,
    pub size: u64,
    sum: &'static str,
    pub languages: Vec<&'static str>,
}

pub struct Language {
    pub code: &'static str,
    pub name: &'static str,
}

pub fn files() -> impl Iterator<Item = File> {
    MODELS.lines().filter(|l| !l.starts_with('#')).map(|l| {
        let c: Vec<_> = l.split('\t').collect();
        File { name: c[0], size: c[1].parse().unwrap(), sum: c[2], languages: c[3].split(',').collect() }
    })
}

pub fn languages() -> impl Iterator<Item = Language> {
    LANGUAGES.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once('\t')).map(|(code, name)| Language { code, name })
}

pub fn name(code: &str) -> &str {
    languages().find(|l| l.code == code).map_or(code, |l| l.name)
}

/// The language meant by a code or a name, in any case.
pub fn find(what: &str) -> Option<&'static str> {
    let what = what.to_lowercase();
    languages().find(|l| l.code.to_lowercase() == what || l.name.to_lowercase() == what).map(|l| l.code)
}

/// The model for a language.
pub fn model(code: &str) -> Option<File> {
    files().find(|f| f.languages.contains(&code))
}

/// The languages that come in the same model.
pub fn together(code: &str) -> Vec<&'static str> {
    let Some(file) = model(code) else { return Vec::new() };
    languages().map(|l| l.code).filter(|c| model(c).is_some_and(|f| f.name == file.name)).collect()
}

pub fn path(name: &str) -> PathBuf {
    settings::data().join("models").join(name)
}

pub fn vad() -> PathBuf {
    path(VAD)
}

pub fn lid() -> PathBuf {
    path(LID)
}

pub fn model_path(code: &str) -> Option<PathBuf> {
    model(code).map(|f| path(f.name))
}

pub fn installed(code: &str) -> bool {
    model_path(code).is_some_and(|p| p.exists()) && vad().exists() && lid().exists()
}

pub fn remove(code: &str) -> std::io::Result<()> {
    let Some(file) = model(code) else { return Ok(()) };
    updates::gone(file.name);
    std::fs::remove_file(path(file.name))
}

/// Gets what a language still needs. `progress` hears how much of it is done, in percent.
pub fn download(code: &str, mut progress: impl FnMut(u64)) -> Result<(), String> {
    let model = model(code).ok_or("There's no such language")?;
    let missing: Vec<File> = files().filter(|f| [VAD, LID, model.name].contains(&f.name) && !path(f.name).exists()).collect();
    let all: u64 = missing.iter().map(|f| f.size).sum();
    let commit = MODELS.lines().next().and_then(|l| l.rsplit(' ').next()).unwrap();
    std::fs::create_dir_all(settings::data().join("models")).map_err(|e| e.to_string())?;
    let (mut before, mut shown) = (0, None);
    for f in missing {
        let url = format!("https://raw.githubusercontent.com/dkaraush/tinyasr/{commit}/models/{}.gz", f.name);
        let part = path(&format!("{}.part", f.name));
        let done = fetch(&url, f.size, &part, |n| {
            let percent = (before + n) * 100 / all;
            if shown != Some(percent) {
                shown = Some(percent);
                progress(percent);
            }
        });
        // Only a complete, checked file gets the real name
        let done = done.and_then(|sums| {
            if sums.sha256 != f.sum {
                return Err(WRONG.into());
            }
            std::fs::rename(&part, path(f.name)).map_err(|e| e.to_string())?;
            Ok(sums.git)
        });
        match done {
            Ok(version) if f.name == model.name => updates::got(f.name, &version),
            Ok(_) => {}
            Err(e) => {
                let _ = std::fs::remove_file(&part);
                return Err(format!("Couldn't download {}: {e}", name(code)));
            }
        }
        before += f.size;
    }
    Ok(())
}

const WRONG: &str = "the file isn't the expected one";

pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(std::time::Duration::from_secs(15)))
        .timeout_recv_response(Some(std::time::Duration::from_secs(30)))
        .timeout_recv_body(Some(std::time::Duration::from_secs(900)))
        .user_agent("hyprsaytype")
        .build()
        .into()
}

pub struct Sums {
    pub sha256: String,
    /// What git calls the file: this is how GitHub lists it
    pub git: String,
}

/// Downloads and unpacks a file that should be `size` big.
pub fn fetch(url: &str, size: u64, to: &Path, mut progress: impl FnMut(u64)) -> Result<Sums, String> {
    let mut answer = agent().get(url).call().map_err(|e| e.to_string())?;
    let mut body = answer.body_mut().as_reader().take(size + 1);
    let mut out = flate2::write::GzDecoder::new(std::fs::File::create(to).map_err(|e| e.to_string())?);
    let (mut sum, mut got, mut buffer) = (Sha256::new(), 0, vec![0; 64 * 1024]);
    let mut git = Sha1::new_with_prefix(format!("blob {size}\0"));
    loop {
        let n = body.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        sum.update(&buffer[..n]);
        git.update(&buffer[..n]);
        out.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
        got += n as u64;
        progress(got);
    }
    if got != size {
        return Err(WRONG.into());
    }
    out.finish().and_then(|f| f.sync_all()).map_err(|e| e.to_string())?;
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(Sums { sha256: hex(&sum.finalize()), git: hex(&git.finalize()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_has_a_model() {
        for l in languages() {
            assert!(model(l.code).is_some(), "{}", l.code);
        }
        assert_eq!(model("en").unwrap().name, "en-ru-uk.tzf");
        assert_eq!(model("fa").unwrap().name, "fa.tzf");
        assert_eq!(together("tr"), ["az", "tr"]);
        assert_eq!(find("TURKISH"), Some("tr"));
        assert_eq!(find("klingon"), None);
    }
}
