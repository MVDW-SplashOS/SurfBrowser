//! Keeps the filter lists fresh.
//!
//! The package ships a copy of [`LISTS`] (and `resources.json`) under
//! /usr/share/surf-browser/adblock; that copy ages with the package. The
//! browser asks [`due_lists`] now and then (each list says how long it
//! stays good: uBO's quick fixes, where site fixes such as YouTube's go
//! first, 12 hours) and fetches those with [`run_lists`] into the user's
//! directory, where they win over the package's; the browser then swaps the
//! new filters in. A download that fails or does not look like a filter list
//! leaves the copy in use alone.

use std::path::Path;
use std::time::{Duration, SystemTime};

/// File name (`ubo-*`: trusted, see [`crate::TRUSTED`]) and address.
/// uBO's `.min.txt` builds have their `!#include`s resolved already.
pub const LISTS: &[(&str, &str)] = &[
    ("easylist.txt", "https://easylist.to/easylist/easylist.txt"),
    ("easyprivacy.txt", "https://easylist.to/easylist/easyprivacy.txt"),
    ("ubo-filters.txt", "https://ublockorigin.github.io/uAssetsCDN/filters/filters.min.txt"),
    ("ubo-privacy.txt", "https://ublockorigin.github.io/uAssetsCDN/filters/privacy.min.txt"),
    ("ubo-unbreak.txt", "https://ublockorigin.github.io/uAssetsCDN/filters/unbreak.min.txt"),
    ("ubo-quick-fixes.txt", "https://ublockorigin.github.io/uAssetsCDN/filters/quick-fixes.min.txt"),
    ("ubo-badware.txt", "https://ublockorigin.github.io/uAssetsCDN/filters/badware.min.txt"),
];

/// The scriptlets and redirect stubs (`resources.json`), made from the
/// newest uBlock Origin release a few times a day by this project's
/// `adblock-resources` workflow. The package has a copy, but only as new as
/// the package; site fixes (YouTube's above all) need current scriptlets.
pub const RESOURCES_URL: &str =
    "https://github.com/MVDW-SplashOS/SurfBrowser/releases/download/adblock-resources/resources.json";
/// As long as uBO's quick fixes, whose rules call these scriptlets.
const RESOURCES_AGE: Duration = Duration::from_secs(12 * 3600);

/// Whether `dir`'s resources.json is missing or older than [`RESOURCES_AGE`].
pub fn resources_due(dir: &Path, now: SystemTime) -> bool {
    let Ok(when) = std::fs::metadata(dir.join("resources.json")).and_then(|m| m.modified()) else { return true };
    // (a file from the future, a clock that went back, is fresh)
    now.duration_since(when).is_ok_and(|age| age > RESOURCES_AGE)
}

/// Fetches resources.json into `dir` (replaced whole) when it looks right:
/// a JSON list of resources.
pub fn fetch_resources(dir: &Path, fetch: impl Fn(&str) -> Result<String, String>) -> Result<(), String> {
    let text = fetch(RESOURCES_URL)?;
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{RESOURCES_URL}: {e}"))?;
    if value.as_array().is_none_or(|a| a.len() < 10) {
        return Err(format!("{RESOURCES_URL} did not send resources"));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = dir.join(".resources.json.part");
    std::fs::write(&tmp, text)
        .and_then(|()| std::fs::rename(&tmp, dir.join("resources.json")))
        .map_err(|e| format!("{}: {e}", dir.display()))
}

/// How long a list without an `! Expires:` line stays good.
pub const MAX_AGE: Duration = Duration::from_secs(4 * 24 * 3600);
/// The shortest wait between updates of a list, whatever it says.
const MIN_AGE: Duration = Duration::from_secs(6 * 3600);

/// A list's own `! Expires: 12 hours` (or `4 days (update frequency)`).
pub fn expires(text: &str) -> Duration {
    let line = text.lines().take(40).find_map(|l| l.strip_prefix("! Expires:").map(str::trim));
    let parsed = line.and_then(|l| {
        let mut words = l.split_whitespace();
        let n: u64 = words.next()?.parse().ok()?;
        let unit = words.next()?;
        Some(Duration::from_secs(
            n * if unit.starts_with("hour") {
                3600
            } else if unit.starts_with("day") {
                86_400
            } else {
                return None;
            },
        ))
    });
    parsed.unwrap_or(MAX_AGE).clamp(MIN_AGE, Duration::from_secs(7 * 86_400))
}

/// The lists in `dir` (the user's directory) to fetch now: missing, or
/// older than they say they stay good.
pub fn due_lists(dir: &Path, now: SystemTime) -> Vec<(&'static str, &'static str)> {
    LISTS
        .iter()
        .copied()
        .filter(|&(name, _)| {
            let path = dir.join("lists").join(name);
            let Ok(when) = std::fs::metadata(&path).and_then(|m| m.modified()) else { return true };
            let head: String = std::fs::read_to_string(&path).unwrap_or_default().chars().take(4000).collect();
            // a time in the future (a clock that was wrong) counts as old
            now.duration_since(when).is_ok_and(|age| age > expires(&head))
        })
        .collect()
}

/// Whether any list in `dir` is due.
pub fn due(dir: &Path, now: SystemTime) -> bool {
    !due_lists(dir, now).is_empty()
}

/// Whether a download is a filter list rather than, say, an error page.
pub fn looks_like_list(text: &str) -> bool {
    let text = text.trim_start_matches('\u{feff}').trim_start();
    (text.starts_with("[Adblock") || text.starts_with('!'))
        && text.lines().filter(|l| !l.starts_with('!')).count() >= 10
}

/// What [`run`] did.
#[derive(Debug, Default)]
pub struct Report {
    pub updated: Vec<&'static str>,
    /// list file name and why it was not updated
    pub failed: Vec<(&'static str, String)>,
}

/// Fetches every list in [`LISTS`]; see [`run_lists`].
pub fn run(dir: &Path, fetch: impl Fn(&str) -> Result<String, String>) -> Report {
    run_lists(dir, LISTS, fetch)
}

/// Fetches `which` lists with `fetch` (address → body) into `<dir>/lists/`.
/// Each list is replaced whole (written next to the old one, then renamed
/// over it), so a reader never sees half a list.
pub fn run_lists(
    dir: &Path,
    which: &[(&'static str, &'static str)],
    fetch: impl Fn(&str) -> Result<String, String>,
) -> Report {
    let mut report = Report::default();
    let lists = dir.join("lists");
    if let Err(e) = std::fs::create_dir_all(&lists) {
        report.failed = which.iter().map(|&(name, _)| (name, format!("{}: {e}", lists.display()))).collect();
        return report;
    }
    for &(name, url) in which {
        let result = fetch(url).and_then(|text| {
            if !looks_like_list(&text) {
                return Err(format!("{url} did not send a filter list"));
            }
            let tmp = lists.join(format!(".{name}.part"));
            std::fs::write(&tmp, text)
                .and_then(|()| std::fs::rename(&tmp, lists.join(name)))
                .map_err(|e| format!("{}: {e}", lists.display()))
        });
        match result {
            Ok(()) => report.updated.push(name),
            Err(e) => report.failed.push((name, e)),
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("surf-adblock-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn list(title: &str) -> String {
        let mut text = format!("[Adblock Plus 2.0]\n! Title: {title}\n");
        for i in 0..20 {
            text.push_str(&format!("||ads{i}.example^\n"));
        }
        text
    }

    #[test]
    fn tells_lists_from_other_pages() {
        assert!(looks_like_list(&list("EasyList")));
        assert!(looks_like_list(&format!("\u{feff}! Title: uBO\n{}", "##.ad\n".repeat(10))));
        assert!(!looks_like_list("<!DOCTYPE html><html>404</html>"));
        assert!(!looks_like_list("[Adblock Plus 2.0]\n! Title: empty\n"));
        assert!(!looks_like_list(""));
    }

    #[test]
    fn fetches_resources() {
        let dir = temp("resources");
        let now = SystemTime::now();
        assert!(resources_due(&dir, now));
        assert!(fetch_resources(&dir, |_| Ok("<html>404</html>".into())).is_err());
        assert!(fetch_resources(&dir, |_| Ok("[]".into())).is_err());
        let good = serde_json::to_string(&vec![serde_json::json!({"name": "x"}); 12]).unwrap();
        fetch_resources(&dir, |_| Ok(good.clone())).unwrap();
        // (the file is newer than `now`)
        let now = SystemTime::now();
        assert!(!resources_due(&dir, now));
        assert!(resources_due(&dir, now + RESOURCES_AGE + Duration::from_secs(60)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn scriptlets_are_as_fresh_as_the_quick_fixes() {
        // new rules call new scriptlets: these must not come later
        let quick_fixes = expires("! Title: uBlock filters – Quick fixes\n! Expires: 12 hours\n");
        assert!(RESOURCES_AGE <= quick_fixes);
        let dir = temp("fresh-resources");
        std::fs::write(dir.join("resources.json"), "[]").unwrap();
        let now = SystemTime::now();
        assert!(!resources_due(&dir, now + quick_fixes - Duration::from_secs(3600)));
        assert!(resources_due(&dir, now + quick_fixes + Duration::from_secs(60)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn lists_say_when_they_expire() {
        assert_eq!(expires("[Adblock Plus 2.0]\n! Expires: 12 hours\n"), Duration::from_secs(12 * 3600));
        assert_eq!(
            expires("! Title: EasyList\n! Expires: 4 days (update frequency)\n"),
            Duration::from_secs(4 * 86_400)
        );
        assert_eq!(expires("! Expires: 1 hours"), MIN_AGE);
        assert_eq!(expires("||ads.example^"), MAX_AGE);
    }

    #[test]
    fn updates_and_stamps() {
        let dir = temp("update");
        let now = SystemTime::now();
        assert!(due(&dir, now));
        let report = run(&dir, |url| Ok(list(url)));
        assert_eq!(report.updated.len(), LISTS.len());
        assert!(report.failed.is_empty());
        assert!(!due(&dir, now));
        assert!(due(&dir, now + MAX_AGE + Duration::from_secs(60)));
        assert!(due_lists(&dir, now + MIN_AGE).is_empty());
        let text = std::fs::read_to_string(dir.join("lists/easylist.txt")).unwrap();
        assert!(text.contains("easylist.to"));
        // no leftovers next to the lists
        let names: Vec<_> = std::fs::read_dir(dir.join("lists")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names.len(), LISTS.len());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keeps_the_old_list_when_a_download_fails() {
        let dir = temp("fail");
        run(&dir, |url| Ok(list(url)));
        let report = run(&dir, |url| {
            if url.contains("easyprivacy") {
                Ok("<html>Service Unavailable</html>".into())
            } else if url.contains("badware") {
                Err("timed out".into())
            } else {
                Ok(list("new"))
            }
        });
        assert_eq!(report.failed.len(), 2);
        assert_eq!(report.updated.len(), LISTS.len() - 2);
        // the old copies stay (and stay due: the next check tries again)
        assert!(std::fs::read_to_string(dir.join("lists/easyprivacy.txt")).unwrap().contains("easyprivacy"));
        assert!(std::fs::read_to_string(dir.join("lists/ubo-badware.txt")).unwrap().contains("badware"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn user_lists_win_over_the_package_copy() {
        let dir = temp("stack");
        let (user, system) = (dir.join("user"), dir.join("system"));
        for d in [&user, &system] {
            std::fs::create_dir_all(d.join("lists")).unwrap();
        }
        std::fs::write(system.join("lists/easylist.txt"), "||old-ads.example^\n").unwrap();
        std::fs::write(system.join("lists/extra.txt"), "||extra.example^\n").unwrap();
        std::fs::write(user.join("lists/easylist.txt"), "||new-ads.example^\n").unwrap();
        let blocker = crate::Blocker::load_dirs(&[&user, &system]).unwrap().unwrap();
        let check = |url| blocker.check(url, "https://site.example/", "script", "GET");
        assert_eq!(check("https://new-ads.example/a.js"), crate::Decision::Block);
        assert_eq!(check("https://extra.example/a.js"), crate::Decision::Block);
        assert_eq!(check("https://old-ads.example/a.js"), crate::Decision::Allow);
        // nothing anywhere: blocking off, not an error
        assert!(crate::Blocker::load_dirs(&[&dir.join("none")]).unwrap().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_place_to_write() {
        let dir = temp("full");
        let file = dir.join("file");
        std::fs::write(&file, "").unwrap();
        let report = run(&file, |url| Ok(list(url)));
        assert_eq!((report.updated.len(), report.failed.len()), (0, LISTS.len()));
        // a folder where the file should go
        std::fs::create_dir_all(dir.join("lists").join(LISTS[0].0)).unwrap();
        std::fs::write(dir.join("lists").join(LISTS[0].0).join("x"), "").unwrap();
        let report = run_lists(&dir, &LISTS[..1], |url| Ok(list(url)));
        assert_eq!(report.failed[0].0, LISTS[0].0);
        let good = serde_json::to_string(&vec![serde_json::json!({"name": "x"}); 12]).unwrap();
        std::fs::create_dir_all(dir.join("resources.json/x")).unwrap();
        assert!(fetch_resources(&dir, |_| Ok(good.clone())).unwrap_err().contains(&dir.display().to_string()));
        assert!(fetch_resources(&file, |_| Ok(good.clone())).is_err());
        assert_eq!(expires("! Expires: 5 fortnights"), MAX_AGE);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
