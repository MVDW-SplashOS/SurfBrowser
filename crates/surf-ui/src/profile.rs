//! Deleting the profile: everything Surf keeps about its user, for a start
//! as new. Chromium cannot let go of its profile while it runs, so the
//! choice is marked and Surf restarts; the next start deletes it before
//! anything opens it.

use std::path::{Path, PathBuf};

use adw::prelude::*;

const MARK: &str = "delete-profile";

/// Not personal: downloaded filter lists, how this computer's GPU draws,
/// Surf's own icon; and the other profiles (profiles.rs).
const KEEP_DATA: &[&str] = &["adblock", "profiles", "profiles.json", "profiles.json.damaged"];
const KEEP_CACHE: &[&str] =
    &["adblock", "gpu-frames-failed", "gpu-render-node", "icons", "safe-browsing", "profiles", "guest", "guest.lock"];

fn data_dir() -> PathBuf {
    crate::profiles::data_dir()
}

fn mark() -> PathBuf {
    data_dir().join(MARK)
}

/// Whether the profile goes at the next start.
pub fn delete_requested() -> bool {
    mark().exists()
}

/// Asks, then marks the profile for deleting and restarts.
pub fn ask_delete(parent: &impl IsA<gtk::Widget>) {
    let dialog = adw::AlertDialog::builder()
        .heading("Delete Your Profile?")
        .body(
            "Your bookmarks, history, passwords, addresses and cards, cookies and sign-ins, site data, extensions and settings are \
             deleted, and Surf restarts as new. Downloaded files stay.",
        )
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("delete", "Delete and Restart")]);
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let p = parent.as_ref().clone();
    dialog.connect_response(Some("delete"), move |_, _| {
        let dir = data_dir();
        let marked = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(mark(), b""));
        if let Err(e) = marked {
            log::warn!("cannot mark the profile for deleting: {e}");
            return;
        }
        log::info!("profile: deleted at the restart");
        // a window showing a dialog closes the dialog, not itself: the
        // Settings dialog goes first, then the restart closes the windows
        let window = p.root();
        if let Some(dialog) = p.downcast_ref::<adw::Dialog>() {
            dialog.force_close();
        }
        // the passwords are in the keyring, which the next start can't empty
        // before it opens its window
        crate::web_apps::uninstall_all();
        crate::passwords::delete_all(move || {
            crate::forms::delete_cards(move || {
                if let Some(w) = window {
                    let _ = w.activate_action(crate::extensions::RESTART_ACTION, None);
                }
            });
        });
    });
    dialog.present(Some(parent));
}

/// At the start, before anything opens the profile: deletes it when that
/// was asked for. Returns whether it did.
pub fn delete_if_requested() -> bool {
    if !delete_requested() {
        return false;
    }
    let settings = crate::prefs::Prefs::path();
    let mut failed = false;
    failed |= !empty_dir(&data_dir(), KEEP_DATA);
    failed |= !empty_dir(&crate::profiles::cache_dir(), KEEP_CACHE);
    for file in [surf_extensions::json_file::damaged_copy(&settings), settings] {
        if let Err(e) = std::fs::remove_file(&file)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("surf-browser: {}: {e}", file.display());
            failed = true;
        }
    }
    // only once, even when something stayed
    let _ = std::fs::remove_file(mark());
    eprintln!("surf-browser: profile deleted{}", if failed { " (not all of it)" } else { "" });
    true
}

/// Removes what is in `dir` but the names in `keep`. Whether all went.
fn empty_dir(dir: &Path, keep: &[&str]) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return true };
    let mut ok = true;
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        if keep.iter().any(|k| name == *k) {
            continue;
        }
        let path = entry.path();
        let removed = match entry.file_type() {
            Ok(t) if t.is_dir() => std::fs::remove_dir_all(&path),
            _ => std::fs::remove_file(&path),
        };
        if let Err(e) = removed {
            eprintln!("surf-browser: {}: {e}", path.display());
            ok = false;
        }
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empties_but_keeps() {
        let dir = std::env::temp_dir().join(format!("surf-profile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("profile/Default")).unwrap();
        std::fs::create_dir_all(dir.join("adblock/lists")).unwrap();
        std::fs::write(dir.join("bookmarks.json"), "{}").unwrap();
        std::fs::write(dir.join("adblock/lists/a.txt"), "x").unwrap();
        assert!(empty_dir(&dir, KEEP_DATA));
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["adblock"]);
        assert!(dir.join("adblock/lists/a.txt").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn says_what_stays() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("surf-profile-stays-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(empty_dir(&dir, &[])); // (there is none)
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a"), "x").unwrap();
        let mode = |m| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(m)).unwrap();
        mode(0o500);
        // (root may do anything)
        if std::fs::write(dir.join("b"), "x").is_err() {
            assert!(!empty_dir(&dir, &[]));
        }
        mode(0o700);
        assert!(empty_dir(&dir, &[]));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
