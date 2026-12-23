//! Websites as apps: an entry in the app grid that opens the site in a
//! window of its own, without tabs or an address bar, with its own icon in
//! the dock. The apps are in `apps.json`, their icons in `apps/`, and each
//! has a desktop file that runs `surf-browser --app=<id>`. They share the
//! browser's cookies and sign-ins, as in Chrome.

use std::path::{Path, PathBuf};

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use serde::{Deserialize, Serialize};
use surf_engine::{WebAppInfo, WebView, web_origin};

/// Marks our desktop files.
const MARK: &str = "X-Surf-WebApp=true";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebApp {
    pub id: String,
    pub name: String,
    pub url: String,
}

fn dir() -> PathBuf {
    glib::user_data_dir().join("surf-browser")
}

fn apps() -> Vec<WebApp> {
    std::fs::read(dir().join("apps.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn keep(apps: &[WebApp]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir())?;
    let (path, new) = (dir().join("apps.json"), dir().join("apps.json.new"));
    std::fs::write(&new, serde_json::to_vec_pretty(apps)?)?;
    std::fs::rename(new, path)
}

pub fn find(id: &str) -> Option<WebApp> {
    apps().into_iter().find(|a| a.id == id)
}

/// The installed app of the site `url` is on.
fn of_site(url: &str) -> Option<WebApp> {
    let origin = web_origin(url)?;
    apps().into_iter().find(|a| web_origin(&a.url).as_ref() == Some(&origin))
}

impl WebApp {
    fn new(name: &str, url: &str) -> Self {
        // the same for the same start page: installing again replaces it
        let digest = ring::digest::digest(&ring::digest::SHA256, url.as_bytes());
        let id = digest.as_ref()[..6].iter().map(|b| format!("{b:02x}")).collect();
        let name: String = name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        WebApp { id, name: name.trim().to_string(), url: url.to_string() }
    }

    /// Its windows' name to the desktop, and the desktop file's.
    pub fn app_id(&self) -> String {
        format!("{}.app_{}", crate::APP_ID, self.id)
    }

    fn icon(&self) -> PathBuf {
        dir().join("apps").join(format!("{}.png", self.id))
    }

    fn desktop_file(&self) -> PathBuf {
        glib::user_data_dir().join("applications").join(format!("{}.desktop", self.app_id()))
    }

    fn entry(&self, program: &Path) -> String {
        // (a desktop file's text: \ starts an escape)
        let text = |t: &str| t.replace('\\', "\\\\");
        let icon = if self.icon().is_file() { text(&self.icon().to_string_lossy()) } else { crate::APP_ID.into() };
        format!(
            "[Desktop Entry]\nType=Application\nName={}\nExec={} --app={}\nIcon={icon}\nTerminal=false\n\
             Categories=Network;\nStartupNotify=true\nStartupWMClass={}\n{MARK}\n",
            text(&self.name),
            crate::appimage::exec_quote(&program.to_string_lossy()),
            self.id,
            self.app_id(),
        )
    }

    fn install(&self, icon: Option<&[u8]>) -> std::io::Result<()> {
        if let Some(png) = icon {
            std::fs::create_dir_all(dir().join("apps"))?;
            std::fs::write(self.icon(), png)?;
        }
        let file = self.desktop_file();
        std::fs::create_dir_all(file.parent().expect("a folder"))?;
        std::fs::write(&file, self.entry(&program()))?;
        let mut all = apps();
        all.retain(|a| a.id != self.id);
        all.push(self.clone());
        keep(&all)
    }

    fn uninstall(&self) {
        let _ = std::fs::remove_file(self.desktop_file());
        let _ = std::fs::remove_file(self.icon());
        let mut all = apps();
        all.retain(|a| a.id != self.id);
        if let Err(e) = keep(&all) {
            log::warn!("web apps: {e}");
        }
    }
}

/// What starts Surf: the AppImage, the installed command, or this file.
fn program() -> PathBuf {
    let command = || glib::find_program_in_path("surf-browser").map(|_| PathBuf::from("surf-browser"));
    crate::appimage::image()
        .or_else(command)
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| "surf-browser".into())
}

/// At start-up: the desktop files follow the program (an AppImage that was
/// moved or renamed); an app whose file the user deleted is uninstalled.
pub fn keep_up() {
    let all = apps();
    if all.is_empty() {
        return;
    }
    let program = program();
    for app in all {
        let file = app.desktop_file();
        match std::fs::read_to_string(&file) {
            Ok(old) if old.contains(MARK) && old != app.entry(&program) => {
                // (the name may be the user's own)
                let exec = |t: &str| t.lines().find(|l| l.starts_with("Exec=")).unwrap_or_default().to_string();
                let new = old.replace(&exec(&old), &exec(&app.entry(&program)));
                if new != old
                    && let Err(e) = std::fs::write(&file, new)
                {
                    log::warn!("web apps: cannot write {}: {e}", file.display());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => app.uninstall(),
            _ => {}
        }
    }
}

/// Every app goes (Delete Profile).
pub(crate) fn uninstall_all() {
    apps().iter().for_each(WebApp::uninstall);
}

/// "Install as App…" for the page in `view`; `open` opens the app.
pub(crate) fn ask_install(view: &WebView, open: impl Fn(&WebApp) + 'static) {
    if let Some(app) = of_site(&view.uri()) {
        return installed(view, app, open);
    }
    let v = view.downgrade();
    let favicon = view.favicon();
    view.web_app_info(move |info| {
        let Some(view) = v.upgrade() else { return };
        let icons = info.icons.clone();
        let v = view.downgrade();
        view.download_image(icons, move |png| {
            let png = png.or_else(|| favicon.map(|t| t.save_to_png_bytes().to_vec()));
            if let Some(view) = v.upgrade() {
                ask(&view, info, png, open);
            }
        });
    });
}

fn picture(png: Option<&[u8]>) -> gtk::Image {
    let texture = png.and_then(|p| gdk::Texture::from_bytes(&glib::Bytes::from(p)).ok());
    let image = match texture {
        Some(t) => gtk::Image::from_paintable(Some(&t)),
        None => gtk::Image::from_icon_name(crate::APP_ID),
    };
    image.set_pixel_size(64);
    image
}

fn ask(view: &WebView, info: WebAppInfo, png: Option<Vec<u8>>, open: impl Fn(&WebApp) + 'static) {
    let name = adw::EntryRow::builder().title("Name").text(&info.name).activates_default(true).build();
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    list.append(&name);
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).build();
    content.append(&picture(png.as_deref()));
    content.append(&list);
    let host = crate::history::bare(&info.url).split('/').next().unwrap_or_default().to_string();
    let dialog = adw::AlertDialog::builder()
        .heading("Install as App?")
        .body(format!("{host} gets a place among your apps and opens in a window of its own."))
        .extra_child(&content)
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("install", "Install")]);
    dialog.set_response_appearance("install", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("install"));
    dialog.set_close_response("cancel");
    let d = dialog.downgrade();
    name.connect_changed(move |n| {
        if let Some(d) = d.upgrade() {
            d.set_response_enabled("install", !n.text().trim().is_empty());
        }
    });
    dialog.set_response_enabled("install", !info.name.trim().is_empty());
    let v = view.downgrade();
    dialog.connect_response(Some("install"), move |_, _| {
        let app = WebApp::new(&name.text(), &info.url);
        match app.install(png.as_deref()) {
            Ok(()) => {
                log::info!("web apps: installed {} for {}", app.app_id(), app.url);
                open(&app);
            }
            Err(e) => {
                let failed =
                    adw::AlertDialog::builder().heading("Could Not Install the App").body(e.to_string()).build();
                failed.add_response("close", "Close");
                failed.present(v.upgrade().as_ref());
            }
        }
    });
    dialog.present(Some(view));
}

fn installed(parent: &WebView, app: WebApp, open: impl Fn(&WebApp) + 'static) {
    let dialog = adw::AlertDialog::builder()
        .heading(format!("“{}” Is Installed", app.name))
        .body("This site is among your apps already.")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("uninstall", "Uninstall"), ("open", "Open")]);
    dialog.set_response_appearance("uninstall", adw::ResponseAppearance::Destructive);
    dialog.set_response_appearance("open", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("open"));
    dialog.set_close_response("cancel");
    dialog.connect_response(None, move |_, response| match response {
        "open" => open(&app),
        "uninstall" => app.uninstall(),
        _ => {}
    });
    dialog.present(Some(parent));
}

/// Asks, then uninstalls `app` and closes its window.
pub(crate) fn ask_uninstall(window: &adw::ApplicationWindow, app: &WebApp) {
    let dialog = adw::AlertDialog::builder()
        .heading(format!("Uninstall “{}”?", app.name))
        .body("It goes from your apps. Your data on the site stays.")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("uninstall", "Uninstall")]);
    dialog.set_response_appearance("uninstall", adw::ResponseAppearance::Destructive);
    dialog.set_close_response("cancel");
    let (w, app) = (window.downgrade(), app.clone());
    dialog.connect_response(Some("uninstall"), move |_, _| {
        app.uninstall();
        // (a window with a dialog closes that first)
        let w = w.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(300), move || {
            if let Some(w) = w.upgrade() {
                w.close();
            }
        });
    });
    dialog.present(Some(window));
}

/// The menu of an app's window (its own actions are in window.rs).
pub(crate) fn menu() -> gio::Menu {
    let menu = gio::Menu::new();
    let page = gio::Menu::new();
    page.append(Some("Reload"), Some("win.reload"));
    page.append(Some("Find in Page…"), Some("win.find"));
    page.append(Some("Print…"), Some("win.print"));
    page.append(Some("Zoom In"), Some("win.zoom-in"));
    page.append(Some("Zoom Out"), Some("win.zoom-out"));
    menu.append_section(None, &page);
    let app = gio::Menu::new();
    app.append(Some("Open in Surf"), Some("win.app-in-browser"));
    app.append(Some("Uninstall…"), Some("win.app-uninstall"));
    menu.append_section(None, &app);
    menu
}

/// Makes `window` a window of `app_id` to the desktop, which then shows
/// that app's icon and groups its windows under it.
pub(crate) fn name_window(window: &adw::ApplicationWindow, app_id: &str) {
    let id = std::ffi::CString::new(app_id).expect("no NUL in an id");
    // (after GTK gave it the application's own)
    window.connect_realize(move |w| {
        let Some(surface) = w.surface().filter(|s| s.type_().name() == "GdkWaylandToplevel") else { return };
        // SAFETY: GTK's own function, with the kind of surface it is for
        unsafe { gdk_wayland_toplevel_set_application_id(surface.as_ptr().cast(), id.as_ptr()) };
    });
}

unsafe extern "C" {
    fn gdk_wayland_toplevel_set_application_id(toplevel: *mut std::ffi::c_void, id: *const std::ffi::c_char);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_files() {
        let app = WebApp::new("Mail\n\\ x", "https://mail.example/");
        assert_eq!(app, WebApp::new("Mail\n\\ x", "https://mail.example/"));
        assert_ne!(app.id, WebApp::new("Mail", "https://other.example/").id);
        let entry = app.entry(Path::new("/home/a b/Surf.AppImage"));
        let file = glib::KeyFile::new();
        file.load_from_data(&entry, glib::KeyFileFlags::NONE).unwrap();
        assert_eq!(file.string("Desktop Entry", "Name").unwrap(), "Mail \\ x");
        let argv = glib::shell_parse_argv(file.string("Desktop Entry", "Exec").unwrap().as_str()).unwrap();
        assert_eq!(argv, ["/home/a b/Surf.AppImage", &format!("--app={}", app.id)]);
    }

    #[gtk::test]
    fn an_app_needs_a_name() {
        adw::init().unwrap();
        let view = WebView::new();
        let window = adw::Window::builder().content(&view).build();
        window.present();
        let dialog = || window.visible_dialog().and_downcast::<adw::AlertDialog>().unwrap();
        let info = WebAppInfo { name: "Mail".into(), url: "https://mail.example/".into(), icons: vec![] };
        ask(&view, info, None, |_| {});
        let name = crate::test_widgets::all::<adw::EntryRow>(&dialog()).remove(0);
        assert!(dialog().is_response_enabled("install"));
        name.set_text("  ");
        assert!(!dialog().is_response_enabled("install"));
        name.set_text("Post");
        assert!(dialog().is_response_enabled("install"));
        dialog().force_close();
        let opened = std::rc::Rc::new(std::cell::Cell::new(0));
        let app = WebApp::new("Mail", "https://mail.example/");
        for response in ["Open", "Cancel"] {
            let o = opened.clone();
            installed(&view, app.clone(), move |_| o.set(o.get() + 1));
            let d = dialog();
            assert!(d.heading().unwrap().contains("Mail"));
            crate::test_widgets::button(&d, response).emit_clicked();
            d.force_close();
        }
        assert_eq!(opened.get(), 1);
        window.destroy();
    }
}
