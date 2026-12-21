//! Surf from an AppImage: a desktop file of its own.
//!
//! The AppImage's desktop file is inside the image, mounted at a new place on
//! every start, so only Surf itself sees it. With Surf chosen as the default
//! browser, other apps (and the portal Flatpak apps open links through)
//! found no `com.splashos.Surf.desktop` and gave links to the next browser.
//! So when the AppImage becomes the default, a desktop file that starts the
//! AppImage goes into `~/.local/share/applications`, with the icon, and each
//! start keeps it pointing at the AppImage (moved, renamed, updated).
//!
//! When something already made one (AppImageLauncher's
//! `appimagekit_<hash>-Surf.desktop`, Gear Lever's), that one is used and
//! ours is not added: no second Surf in the app grid.

use std::path::{Path, PathBuf};

use gtk::glib;
use gtk::prelude::*;

/// In the desktop files written here, so ones the user wrote stay theirs.
const MARK: &str = "X-Surf-AppImage=true";

const DESKTOP: &str = include_str!("../../../data/com.splashos.Surf.desktop");
const ICON_PNG: &[u8] = include_bytes!("../../../data/com.splashos.Surf.png");
const ICON_SVG: &[u8] = include_bytes!("../../../data/com.splashos.Surf.svg");

/// The AppImage Surf runs from (its runtime sets `APPIMAGE`).
pub fn image() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("APPIMAGE")?);
    (path.is_absolute() && path.is_file()).then_some(path)
}

fn desktop_path() -> PathBuf {
    glib::user_data_dir().join("applications").join(format!("{}.desktop", crate::APP_ID))
}

/// At start-up, from an AppImage: our desktop file follows the AppImage;
/// when Surf is the default browser without one (chosen before there was
/// this), it is added.
pub fn keep_up() {
    let Some(image) = image() else { return };
    let path = desktop_path();
    let mimeapps = glib::user_config_dir().join("mimeapps.list");
    if let Some(id) = integrated(&image) {
        // ours is not needed (and would be a second Surf in the app grid)
        if std::fs::read_to_string(&path).is_ok_and(|old| old.contains(MARK)) {
            let _ = std::fs::remove_file(&path);
        }
        if is_default(&mimeapps) {
            log::info!("default browser: {id}, the desktop file that starts {}", image.display());
            set_default(&id);
        }
        return;
    }
    match std::fs::read_to_string(&path) {
        Ok(old) if old == desktop_entry(&image) => {}
        Ok(old) if old.contains(MARK) && lasting(&image) => install(&image),
        // the user's own
        Ok(_) => {}
        Err(_) if is_default(&mimeapps) && lasting(&image) => install(&image),
        Err(_) => {}
    }
}

/// The desktop file to make the default browser: from an AppImage, one
/// that starts it (made by AppImageLauncher and the like, or else ours,
/// added now); otherwise Surf's own.
pub fn desktop_id() -> String {
    let own = format!("{}.desktop", crate::APP_ID);
    let Some(image) = image() else { return own };
    integrated(&image).unwrap_or_else(|| {
        if lasting(&image) {
            install(&image);
        }
        own
    })
}

/// The desktop file that starts this AppImage, if something made one.
pub fn desktop_id_if_any() -> Option<String> {
    integrated(&image()?)
}

/// WEB_TYPES and the like go to `id`.
pub fn set_default(id: &str) {
    let Some(app) = gio_unix::DesktopAppInfo::new(id) else {
        log::warn!("no desktop file {id}");
        return;
    };
    for t in WEB_TYPES {
        if let Err(e) = app.set_as_default_for_type(t) {
            log::warn!("cannot make {id} the default for {t}: {e}");
        }
    }
}

pub const WEB_TYPES: [&str; 4] =
    ["x-scheme-handler/http", "x-scheme-handler/https", "text/html", "application/xhtml+xml"];

/// Another desktop file in the user's applications that starts `image`
/// (its id), not ours.
fn integrated(image: &Path) -> Option<String> {
    integrated_in(&glib::user_data_dir().join("applications"), image)
}

fn integrated_in(dir: &Path, image: &Path) -> Option<String> {
    let image = image.to_string_lossy();
    // (exact: starts this very path, name)
    let mut found: Vec<(bool, String)> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            // (nor a website's, web_apps.rs)
            if !name.ends_with(".desktop") || name.starts_with(crate::APP_ID) {
                return None;
            }
            let file = glib::KeyFile::new();
            file.load_from_file(e.path(), glib::KeyFileFlags::NONE).ok()?;
            let get = |k: &str| file.string("Desktop Entry", k).map(|v| v.to_string()).unwrap_or_default();
            let argv = glib::shell_parse_argv(get("Exec")).ok()?;
            let program = argv.first()?.to_string_lossy().replace("%%", "%");
            if program == image {
                return Some((true, name));
            }
            // AppImageLauncher's entry for a Surf AppImage: it may start Surf
            // through its own file system, so APPIMAGE is not that path
            let launcher = file.has_key("Desktop Entry", "X-AppImageLauncher-Version").unwrap_or(false);
            let surf = get("StartupWMClass") == crate::APP_ID || get("Icon").ends_with(crate::APP_ID);
            (launcher && surf && Path::new(&program).is_file()).then_some((false, name))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    found.into_iter().next().map(|(_, name)| name)
}

/// A path that lasts: not AppImageLauncher's file system, which shows
/// running AppImages under /run/user/<uid>/appimagelauncherfs.
fn lasting(image: &Path) -> bool {
    !image.to_string_lossy().contains("/appimagelauncherfs/")
}

fn install(image: &Path) {
    let path = desktop_path();
    let write = |p: &Path, bytes: &[u8]| -> std::io::Result<()> {
        if std::fs::read(p).is_ok_and(|old| old == bytes) {
            return Ok(());
        }
        std::fs::create_dir_all(p.parent().expect("a folder"))?;
        let part = p.with_extension("part");
        std::fs::write(&part, bytes)?;
        std::fs::rename(&part, p)
    };
    let icons = glib::user_data_dir().join("icons/hicolor");
    let name = crate::APP_ID;
    let done = write(&path, desktop_entry(image).as_bytes())
        .and_then(|()| write(&icons.join(format!("256x256/apps/{name}.png")), ICON_PNG))
        .and_then(|()| write(&icons.join(format!("scalable/apps/{name}.svg")), ICON_SVG));
    match done {
        Ok(()) => log::info!("desktop file for {}: {}", image.display(), path.display()),
        Err(e) => log::warn!("cannot write {}: {e}", path.display()),
    }
}

/// Whether mimeapps.list makes Surf the browser for https links through a
/// desktop file that doesn't serve: Surf's own name (inside the image only),
/// or an AppImageLauncher entry for Surf that is gone. AppImageLauncher
/// names each integrated AppImage anew (`appimagekit_<id>-Surf.desktop`),
/// so after an update the default named a file that no longer existed and
/// links went to the next browser.
fn is_default(mimeapps: &Path) -> bool {
    is_default_with(mimeapps, |id| gio_unix::DesktopAppInfo::new(id).is_some())
}

fn is_default_with(mimeapps: &Path, exists: impl Fn(&str) -> bool) -> bool {
    let file = glib::KeyFile::new();
    if file.load_from_file(mimeapps, glib::KeyFileFlags::NONE).is_err() {
        return false;
    }
    let own = format!("{}.desktop", crate::APP_ID);
    let Ok(apps) = file.string_list("Default Applications", "x-scheme-handler/https") else { return false };
    let Some(id) = apps.first().map(|a| a.to_string()) else { return false };
    id == own || (id.starts_with("appimagekit_") && id.ends_with("-Surf.desktop") && !exists(&id))
}

/// Surf's desktop file, starting `image`.
fn desktop_entry(image: &Path) -> String {
    let path = image.to_string_lossy();
    let mut out = String::new();
    for line in DESKTOP.lines() {
        if line.starts_with("Exec=") {
            out.push_str(&format!("Exec={} %U\n", exec_quote(&path)));
            out.push_str(&format!("TryExec={}\n", path.replace('\\', "\\\\")));
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str(MARK);
    out.push('\n');
    out
}

/// One argument of a desktop file's Exec key: quoted, with the characters
/// the spec reserves escaped, then a string value's own escaping.
pub(crate) fn exec_quote(arg: &str) -> String {
    let mut quoted = String::from("\"");
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                quoted.push('\\');
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted.replace('\\', "\\\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_the_appimage() {
        let entry = desktop_entry(Path::new("/home/me/Apps/Surf $1 \"x\" 100%.AppImage"));
        assert!(entry.contains("\nExec=\"/home/me/Apps/Surf \\\\$1 \\\\\"x\\\\\" 100%%.AppImage\" %U\n"), "{entry}");
        assert!(entry.contains("\nTryExec=/home/me/Apps/Surf $1 \"x\" 100%.AppImage\n"));
        assert!(entry.contains("MimeType=text/html;"));
        assert!(entry.ends_with("X-Surf-AppImage=true\n"));
        assert_eq!(entry.matches("Exec=").count(), 2);
        // GLib reads it back as the AppImage and the URIs
        let file = glib::KeyFile::new();
        file.load_from_data(&entry, glib::KeyFileFlags::NONE).unwrap();
        let exec = file.string("Desktop Entry", "Exec").unwrap();
        let argv = glib::shell_parse_argv(exec.as_str()).unwrap();
        assert_eq!(argv[0].to_str().unwrap(), "/home/me/Apps/Surf $1 \"x\" 100%%.AppImage");
    }

    #[test]
    fn finds_appimagelaunchers_desktop_file() {
        let dir = std::env::temp_dir().join(format!("surf-apps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let image = Path::new("/home/me/Applications/Surf-x86_64_abc.AppImage");
        std::fs::write(dir.join("other.desktop"), "[Desktop Entry]\nExec=gedit %U\n").unwrap();
        assert_eq!(integrated_in(&dir, image), None);
        std::fs::write(
            dir.join("appimagekit_abc-Surf.desktop"),
            "[Desktop Entry]\nName=Surf\nExec=\"/home/me/Applications/Surf-x86_64_abc.AppImage\" %U\n",
        )
        .unwrap();
        assert_eq!(integrated_in(&dir, image).as_deref(), Some("appimagekit_abc-Surf.desktop"));
        // started through AppImageLauncher's file system: its marker and Surf's icon
        std::fs::remove_file(dir.join("appimagekit_abc-Surf.desktop")).unwrap();
        let real = dir.join("Surf-x86_64_abc.AppImage");
        std::fs::write(&real, "").unwrap();
        std::fs::write(
            dir.join("appimagekit_def-Surf.desktop"),
            format!(
                "[Desktop Entry]\nName=Surf\nExec={} %U\nIcon=appimagekit_def_com.splashos.Surf\nX-AppImageLauncher-Version=2.2.0\n",
                real.display()
            ),
        )
        .unwrap();
        let fs = Path::new("/run/user/1000/appimagelauncherfs/0001.AppImage");
        assert_eq!(integrated_in(&dir, fs).as_deref(), Some("appimagekit_def-Surf.desktop"));
        assert!(!lasting(fs));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_the_default() {
        let dir = std::env::temp_dir().join(format!("surf-mimeapps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mimeapps.list");
        std::fs::write(&path, "[Default Applications]\nx-scheme-handler/https=com.splashos.Surf.desktop;\n").unwrap();
        assert!(is_default(&path));
        // an AppImageLauncher entry for Surf: when it is gone (an update)
        std::fs::write(&path, "[Default Applications]\nx-scheme-handler/https=appimagekit_a395-Surf.desktop\n")
            .unwrap();
        assert!(is_default_with(&path, |_| false));
        assert!(!is_default_with(&path, |_| true));
        std::fs::write(&path, "[Default Applications]\nx-scheme-handler/https=org.gnome.Epiphany.desktop;\n").unwrap();
        assert!(!is_default(&path));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
