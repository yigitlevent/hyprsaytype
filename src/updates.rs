//! Newer versions of the models you have. Looks once a day, and only changes something when
//! you ask. The version before stays on the disk, so you can go back.
use crate::catalog::{self, File};
use crate::settings;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const LIST: &str = "https://api.github.com/repos/dkaraush/tinyasr/contents/models";
const FILES: &str = "https://raw.githubusercontent.com/dkaraush/tinyasr/HEAD/models";
const DAY: u64 = 24 * 60 * 60;

/// What it remembers, in models/versions.json. Versions are git's names for the files.
#[derive(Default)]
struct Memory {
    /// The version of each model you have
    have: BTreeMap<String, String>,
    /// The version from before the update
    before: BTreeMap<String, String>,
    /// Versions you went back from, or that don't work here. They're not offered again.
    skip: Vec<String>,
    /// The newest versions, and their sizes
    newest: BTreeMap<String, (String, u64)>,
    /// When it last looked
    looked: u64,
}

static LOCK: Mutex<()> = Mutex::new(());

fn memory<T>(work: impl FnOnce(&mut Memory) -> T) -> T {
    let _one = LOCK.lock().unwrap();
    let path = catalog::path("versions.json");
    let v: Value = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let texts = |k: &str| v[k].as_object().map(|o| o.iter().filter_map(|(n, x)| Some((n.clone(), x.as_str()?.into()))).collect()).unwrap_or_default();
    let mut m = Memory {
        have: texts("have"),
        before: texts("before"),
        skip: v["skip"].as_array().map(|a| a.iter().filter_map(|x| Some(x.as_str()?.into())).collect()).unwrap_or_default(),
        newest: v["newest"].as_object().map(|o| o.iter().filter_map(|(n, x)| Some((n.clone(), (x[0].as_str()?.into(), x[1].as_u64()?)))).collect()).unwrap_or_default(),
        looked: v["looked"].as_u64().unwrap_or(0),
    };
    let result = work(&mut m);
    let new = json!({ "have": m.have, "before": m.before, "skip": m.skip, "newest": m.newest, "looked": m.looked });
    if new != v && std::fs::create_dir_all(settings::data().join("models")).is_ok() {
        let part = catalog::path("versions.json.new");
        let _ = std::fs::write(&part, format!("{new:#}\n")).and_then(|()| std::fs::rename(&part, &path));
    }
    result
}

/// A model was downloaded for the first time.
pub fn got(name: &str, version: &str) {
    memory(|m| m.have.insert(name.into(), version.into()));
}

/// A model was removed.
pub fn gone(name: &str) {
    let _ = std::fs::remove_file(old(name));
    memory(|m| {
        m.have.remove(name);
        m.before.remove(name);
    });
}

fn old(name: &str) -> std::path::PathBuf {
    catalog::path(&format!("{name}.old"))
}

/// Asks what the newest versions are, if it's been a day. `now` asks anyway.
pub fn look(now: bool) -> Result<(), String> {
    let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    if !now && memory(|m| time.abs_diff(m.looked) < DAY) {
        return Ok(());
    }
    let text = catalog::agent().get(LIST).call().and_then(|mut a| a.body_mut().read_to_string()).map_err(|e| format!("Couldn't look for updates: {e}"))?;
    let newest = parse(&text).ok_or("Couldn't look for updates: the list isn't readable")?;
    memory(|m| {
        m.newest = newest;
        m.looked = time;
    });
    Ok(())
}

fn parse(list: &str) -> Option<BTreeMap<String, (String, u64)>> {
    let v: Value = serde_json::from_str(list).ok()?;
    let all = v.as_array()?.iter().filter_map(|f| Some((f["name"].as_str()?.strip_suffix(".gz")?.into(), (f["sha"].as_str()?.into(), f["size"].as_u64()?))));
    Some(all.collect())
}

impl Memory {
    /// The newest version of a model, if you have an older one.
    fn newer(&self, name: &str) -> Option<&(String, u64)> {
        let (have, new) = (self.have.get(name)?, self.newest.get(name)?);
        (new.0 != *have && !self.skip.contains(&new.0)).then_some(new)
    }
}

/// The models with a newer version, and their download size.
pub fn waiting() -> Vec<(File, u64)> {
    memory(|m| catalog::files().filter(|f| catalog::path(f.name).exists()).filter_map(|f| Some((m.newer(f.name)?.1, f))).map(|(size, f)| (f, size)).collect())
}

/// Whether there's a version to go back to.
pub fn before(name: &str) -> bool {
    old(name).exists() && memory(|m| m.before.contains_key(name))
}

/// Gets the newest version of a model. The one you have stays until the new one is
/// complete, is what the list said, and loads.
pub fn update(file: &File, progress: impl FnMut(u64)) -> Result<(), String> {
    let name = file.name;
    let Some((version, size)) = memory(|m| m.newer(name).cloned()) else { return Ok(()) };
    let part = catalog::path(&format!("{name}.part"));
    let done = catalog::fetch(&format!("{FILES}/{name}.gz"), size, &part, progress).and_then(|sums| {
        if sums.git != version {
            return Err("it changed in the meantime, try again tomorrow".into());
        }
        tinyasr::Models::load_file(&part, catalog::vad()).map_err(|_| {
            memory(|m| m.skip.push(version.clone()));
            "it needs a newer hyprsaytype. You still have the one before".to_string()
        })?;
        let now = catalog::path(name);
        // A copy, so there's always a model under the real name
        std::fs::copy(&now, old(name)).and_then(|_| std::fs::rename(&part, &now)).map_err(|e| e.to_string())
    });
    if let Err(e) = done {
        let _ = std::fs::remove_file(&part);
        return Err(format!("Couldn't update {}: {e}", catalog::name(file.languages[0])));
    }
    memory(|m| {
        if let Some(was) = m.have.insert(name.into(), version) {
            m.before.insert(name.into(), was);
        }
    });
    Ok(())
}

/// Puts the version from before the update back, and doesn't offer this one again.
pub fn back(name: &str) -> Result<(), String> {
    std::fs::rename(old(name), catalog::path(name)).map_err(|_| "There's no older version")?;
    memory(|m| {
        if let Some(was) = m.before.remove(name)
            && let Some(bad) = m.have.insert(name.into(), was)
        {
            m.skip.push(bad);
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_only_what_is_newer() {
        let list = r#"[{"name":"a.tzf.gz","sha":"2","size":10},{"name":"b.tzf.gz","sha":"1","size":10},{"name":"README.md","sha":"9","size":1}]"#;
        let mut m = Memory { newest: parse(list).unwrap(), ..Default::default() };
        assert_eq!(m.newest.len(), 2);
        assert!(m.newer("a.tzf").is_none(), "you don't have it");
        m.have = [("a.tzf".into(), "1".into()), ("b.tzf".into(), "1".into()), ("c.tzf".into(), "1".into())].into();
        assert_eq!(m.newer("a.tzf"), Some(&("2".into(), 10)));
        assert!(m.newer("b.tzf").is_none() && m.newer("c.tzf").is_none());
        m.skip.push("2".into());
        assert!(m.newer("a.tzf").is_none(), "you went back from it");
        assert!(parse(r#"{"message":"rate limit"}"#).is_none());
    }
}
