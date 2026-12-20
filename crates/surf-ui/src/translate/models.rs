//! Mozilla's translation models: the list, and getting the ones for two
//! languages (about 25 MB, kept in the profile). Off the main thread.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gtk::glib;
use serde_json::Value;
use surf_engine::TranslationModel;

const LIST: &str =
    "https://firefox.settings.services.mozilla.com/v1/buckets/main/collections/translations-models-v2/records";
const FILES: &str = "https://firefox-settings-attachments.cdn.mozilla.net/";
/// How long the list is used before it is read again.
const FRESH: Duration = Duration::from_secs(7 * 24 * 3600);

/// The languages there are models for, to and from English.
pub const LANGUAGES: [(&str, &str); 58] = [
    ("af", "Afrikaans"),
    ("sq", "Albanian"),
    ("ar", "Arabic"),
    ("az", "Azerbaijani"),
    ("eu", "Basque"),
    ("be", "Belarusian"),
    ("bn", "Bengali"),
    ("bs", "Bosnian"),
    ("bg", "Bulgarian"),
    ("ca", "Catalan"),
    ("zh-Hans", "Chinese (Simplified)"),
    ("zh-Hant", "Chinese (Traditional)"),
    ("hr", "Croatian"),
    ("cs", "Czech"),
    ("da", "Danish"),
    ("nl", "Dutch"),
    ("en", "English"),
    ("et", "Estonian"),
    ("tl", "Filipino"),
    ("fi", "Finnish"),
    ("fr", "French"),
    ("gl", "Galician"),
    ("de", "German"),
    ("el", "Greek"),
    ("gu", "Gujarati"),
    ("he", "Hebrew"),
    ("hi", "Hindi"),
    ("hu", "Hungarian"),
    ("is", "Icelandic"),
    ("id", "Indonesian"),
    ("it", "Italian"),
    ("ja", "Japanese"),
    ("kn", "Kannada"),
    ("ko", "Korean"),
    ("lv", "Latvian"),
    ("lt", "Lithuanian"),
    ("ms", "Malay"),
    ("ml", "Malayalam"),
    ("mr", "Marathi"),
    ("nb", "Norwegian"),
    ("fa", "Persian"),
    ("pl", "Polish"),
    ("pt", "Portuguese"),
    ("ro", "Romanian"),
    ("ru", "Russian"),
    ("sr", "Serbian"),
    ("sk", "Slovak"),
    ("sl", "Slovenian"),
    ("es", "Spanish"),
    ("sv", "Swedish"),
    ("ta", "Tamil"),
    ("te", "Telugu"),
    ("th", "Thai"),
    ("tr", "Turkish"),
    ("uk", "Ukrainian"),
    ("ur", "Urdu"),
    ("ug", "Uyghur"),
    ("vi", "Vietnamese"),
];

pub fn name(code: &str) -> Option<&'static str> {
    LANGUAGES.iter().find(|(c, _)| *c == code).map(|(_, n)| *n)
}

#[derive(Clone, Debug, PartialEq)]
struct File {
    kind: String,
    name: String,
    location: String,
    /// Of the packed file.
    sha256: String,
    packed: u64,
    size: u64,
}

fn dir() -> PathBuf {
    glib::user_data_dir().join("surf-browser").join("translate")
}

/// The files for one direction: of the newest finished version.
fn choose(records: &Value, from: &str, to: &str) -> Vec<File> {
    let all = records["data"].as_array().into_iter().flatten();
    let ours = all.filter(|r| r["sourceLanguage"] == from && r["targetLanguage"] == to).filter(|r| {
        // (Firefox's conditions: not those for phones or test versions)
        let when = r["filter_expression"].as_str().unwrap_or_default();
        when.is_empty() || when == "env.appinfo.OS != 'Android'"
    });
    let version = |r: &Value| -> Option<Vec<u32>> {
        let v: Option<Vec<u32>> = r["version"].as_str()?.split('.').map(|p| p.parse().ok()).collect();
        v.filter(|v| v[0] <= 3)
    };
    let found: Vec<(Vec<u32>, File)> = ours
        .filter_map(|r| {
            let (text, a) = (|v: &Value| v.as_str().map(str::to_string), &r["attachment"]);
            let name = text(&r["name"]).filter(|n| !n.contains('/'))?;
            let file = File {
                kind: text(&r["fileType"])?,
                name,
                location: text(&a["location"])?,
                sha256: text(&a["hash"])?,
                packed: a["size"].as_u64()?,
                size: r["decompressedSize"].as_u64()?,
            };
            Some((version(r)?, file))
        })
        .collect();
    let newest = found.iter().map(|(v, _)| v).max().cloned();
    found.into_iter().filter(|(v, _)| Some(v) == newest.as_ref()).map(|(_, f)| f).collect()
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(60))
        .user_agent("Surf")
        .build()
}

fn get(url: &str, most: u64, done: &AtomicU64) -> Result<Vec<u8>, String> {
    let mut reader = agent().get(url).call().map_err(|e| e.to_string())?.into_reader().take(most);
    let (mut body, mut buffer) = (Vec::new(), vec![0; 1 << 16]);
    loop {
        let n = reader.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(body);
        }
        body.extend_from_slice(&buffer[..n]);
        done.fetch_add(n as u64, Ordering::Relaxed);
    }
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let part = path.with_extension("part");
    let dir = path.parent().expect("a folder");
    std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&part, bytes))
        .and_then(|()| std::fs::rename(&part, path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn records() -> Result<Value, String> {
    let path = dir().join("models.json");
    let kept = || std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let age = std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    if age.is_some_and(|a| a < FRESH)
        && let Some(list) = kept()
    {
        return Ok(list);
    }
    let new = get(LIST, 16 << 20, &AtomicU64::new(0)).and_then(|body| {
        let list: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
        if !list["data"].is_array() {
            return Err("the list of languages could not be read".into());
        }
        write(&path, &body)?;
        Ok(list)
    });
    // (without a connection, the old one)
    new.or_else(|e| kept().ok_or(e))
}

/// Each direction's files, and what is still to be downloaded.
pub struct Plan {
    parts: Vec<(String, String, Vec<File>)>,
}

impl Plan {
    /// From one language to the other, by way of English if need be.
    pub fn new(from: &str, to: &str) -> Result<Self, String> {
        let steps = if from == "en" || to == "en" { vec![(from, to)] } else { vec![(from, "en"), ("en", to)] };
        let list = records()?;
        let mut parts = Vec::new();
        for (from, to) in steps {
            let files = choose(&list, from, to);
            if !["model", "lex"].iter().all(|k| files.iter().any(|f| f.kind == *k)) {
                return Err("There is no translation between these languages".into());
            }
            parts.push((from.to_string(), to.to_string(), files));
        }
        Ok(Plan { parts })
    }

    fn missing(&self) -> impl Iterator<Item = (PathBuf, &File)> {
        self.parts.iter().flat_map(|(from, to, files)| {
            files.iter().map(move |f| (place(from, to, f), f)).filter(|(p, f)| !there(p, f))
        })
    }

    /// Bytes to download.
    pub fn size(&self) -> u64 {
        self.missing().map(|(_, f)| f.packed).sum()
    }

    /// Downloads what is missing; `done` counts the bytes.
    pub fn fetch(&self, done: &AtomicU64) -> Result<Vec<TranslationModel>, String> {
        let (mut all, missing) = (0, self.missing().collect::<Vec<_>>());
        for (path, file) in missing {
            let packed = get(&format!("{FILES}{}", file.location), file.packed + 1, done)?;
            all += file.packed;
            done.store(all, Ordering::Relaxed);
            let digest = ring::digest::digest(&ring::digest::SHA256, &packed);
            if digest.as_ref().iter().map(|b| format!("{b:02x}")).collect::<String>() != file.sha256 {
                return Err("The download was damaged".into());
            }
            let bytes = surf_engine::unpack(&packed).filter(|b| b.len() as u64 == file.size);
            write(&path, &bytes.ok_or("The download was damaged")?)?;
        }
        let models = self.parts.iter().map(|(from, to, files)| {
            let of = |kind: &str| -> Vec<PathBuf> {
                files.iter().filter(|f| f.kind == kind).map(|f| place(from, to, f)).collect()
            };
            TranslationModel {
                from: from.clone(),
                to: to.clone(),
                model: of("model").swap_remove(0),
                lex: of("lex").swap_remove(0),
                vocabs: [of("vocab"), of("srcvocab"), of("trgvocab")].concat(),
            }
        });
        Ok(models.collect())
    }
}

/// (the checksum in the name: a new version is another file)
fn place(from: &str, to: &str, file: &File) -> PathBuf {
    dir().join(format!("{from}-{to}")).join(format!("{}-{}", &file.sha256[..8.min(file.sha256.len())], file.name))
}

fn there(path: &Path, file: &File) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.len() == file.size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_newest_for_this_computer() {
        let r = |kind: &str, version: &str, when: &str| {
            json!({"sourceLanguage": "nl", "targetLanguage": "en", "fileType": kind, "version": version,
                "name": format!("{kind}.{version}"), "filter_expression": when, "decompressedSize": 9,
                "attachment": {"location": "x", "hash": "abcdef0123", "size": 5}})
        };
        let list = json!({"data": [
            r("model", "3.0", ""), r("lex", "3.0", ""), r("model", "3.1", "env.appinfo.OS != 'Android'"),
            r("lex", "3.1", "env.appinfo.OS != 'Android'"), r("model", "3.2", "env.appinfo.OS == 'Android'"),
            r("model", "3.3a1", ""), r("model", "4.0", ""),
        ]});
        let names: Vec<_> = choose(&list, "nl", "en").into_iter().map(|f| f.name).collect();
        assert_eq!(names, ["model.3.1", "lex.3.1"]);
        assert!(choose(&list, "en", "nl").is_empty());
        assert_eq!(name("nl"), Some("Dutch"));
    }
}
