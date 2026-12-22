//! Small pieces every window needs: starting the application, the window
//! state file, one-line feedback.

use adw::prelude::*;
use gtk::{gdk, gio, glib};

/// An application whose activation builds one window, with a clean exit on
/// SIGTERM (the session ends apps that way).
pub fn application(id: &str, flags: gio::ApplicationFlags) -> adw::Application {
    let app = adw::Application::builder().application_id(id).flags(flags).build();
    let a = app.clone();
    glib_unix::unix_signal_add_local(15, move || {
        a.quit();
        glib::ControlFlow::Break
    });
    app
}

/// The app's stylesheet, on top of SplashAdwaita.
pub fn style(css: &str) {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(css);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
}

/// Surf's logo, so windows and the About dialog have it also when it is not
/// installed (a build from source): copied into an icon folder of the cache.
pub fn install_icon() {
    const SVG: &[u8] = include_bytes!("../../../data/com.splashos.Surf.svg");
    const TRANSLATE: &[u8] = include_bytes!("../../../data/surf-translate-symbolic.svg");
    const READER: &[u8] = include_bytes!("../../../data/surf-reader-symbolic.svg");
    let dir = glib::user_cache_dir().join("surf-browser/icons");
    let icons = dir.join("hicolor/scalable");
    for (file, svg) in [
        (icons.join("apps").join(format!("{}.svg", crate::APP_ID)), SVG),
        (icons.join("actions/surf-translate-symbolic.svg"), TRANSLATE),
        (icons.join("actions/surf-reader-symbolic.svg"), READER),
    ] {
        if std::fs::read(&file).ok().as_deref() != Some(svg) {
            let written =
                file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file, svg));
            if let Err(e) = written {
                log::warn!("cannot write the icon {}: {e}", file.display());
            }
        }
    }
    if let Some(display) = gdk::Display::default() {
        gtk::IconTheme::for_display(&display).add_search_path(&dir);
    }
    gtk::Window::set_default_icon_name(crate::APP_ID);
}

/// `app.about`, the same in every SplashOS app.
pub fn about(app: &adw::Application, id: &'static str, name: &'static str) {
    let action = gio::SimpleAction::new("about", None);
    let a = app.clone();
    action.connect_activate(move |_, _| {
        let dialog = adw::AboutDialog::builder()
            .application_icon(id)
            .application_name(name)
            .developer_name("SplashOS")
            .version(env!("CARGO_PKG_VERSION"))
            .website(env!("CARGO_PKG_REPOSITORY"))
            .issue_url(concat!(env!("CARGO_PKG_REPOSITORY"), "/issues"))
            .license_type(gtk::License::Gpl30)
            .build();
        dialog.present(a.active_window().as_ref());
    });
    app.add_action(&action);
}

/// An action without a parameter on `map`, with its shortcuts.
pub fn action(
    app: &adw::Application,
    map: &impl IsA<gio::ActionMap>,
    scope: &str,
    name: &str,
    keys: &[&str],
    f: impl Fn() + 'static,
) -> gio::SimpleAction {
    let action = gio::SimpleAction::new(name, None);
    action.connect_activate(move |_, _| f());
    map.add_action(&action);
    if !keys.is_empty() {
        app.set_accels_for_action(&format!("{scope}.{name}"), keys);
    }
    action
}

/// A flat icon button for header bars.
pub fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    gtk::Button::builder().icon_name(icon).tooltip_text(tooltip).build()
}

/// Renders `widget` into a PNG (the README pictures and the GUI tests).
pub fn screenshot(widget: &impl IsA<gtk::Widget>, path: &std::path::Path) -> bool {
    let widget = widget.upcast_ref::<gtk::Widget>();
    let (w, h) = (widget.width(), widget.height());
    let Some(renderer) = widget.native().and_then(|n| n.renderer()) else { return false };
    let snapshot = gtk::Snapshot::new();
    gtk::WidgetPaintable::new(Some(widget)).snapshot(&snapshot, w as f64, h as f64);
    let Some(node) = snapshot.to_node() else { return false };
    renderer.render_texture(&node, None).save_to_png(path).is_ok()
}

/// Remembered settings: `~/.config/<app>/settings.ini`. The values live in
/// one group; a missing or damaged file just means defaults.
pub struct Settings {
    file: glib::KeyFile,
    path: std::path::PathBuf,
}

const GROUP: &str = "Settings";

impl Settings {
    pub fn open(app: &str) -> Settings {
        let path = glib::user_config_dir().join(app).join("settings.ini");
        let file = glib::KeyFile::new();
        let _ = file.load_from_file(&path, glib::KeyFileFlags::NONE);
        Settings { file, path }
    }

    pub fn string(&self, key: &str) -> Option<String> {
        self.file.string(GROUP, key).ok().map(Into::into)
    }

    pub fn int(&self, key: &str, default: i32) -> i32 {
        self.file.integer(GROUP, key).unwrap_or(default)
    }

    pub fn bool(&self, key: &str, default: bool) -> bool {
        self.file.boolean(GROUP, key).unwrap_or(default)
    }

    pub fn set_string(&self, key: &str, value: &str) {
        self.file.set_string(GROUP, key, value);
        self.save();
    }

    pub fn set_int(&self, key: &str, value: i32) {
        self.file.set_integer(GROUP, key, value);
        self.save();
    }

    pub fn set_bool(&self, key: &str, value: bool) {
        self.file.set_boolean(GROUP, key, value);
        self.save();
    }

    fn save(&self) {
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = self.file.save_to_file(&self.path) {
            glib::g_warning!("surf", "cannot save {}: {e}", self.path.display());
        }
    }
}

/// Shows a right-click menu at (`x`, `y`) in `parent`, until it closes.
pub(crate) fn popup_at(popover: &gtk::PopoverMenu, parent: &gtk::Widget, x: f64, y: f64) {
    popover.set_parent(parent);
    popover.set_has_arrow(false);
    popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    popover.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    popover.popup();
    // the parent (no menu button) does not lay the popover out again: once
    // its rows have their real size, fit it to them (else it came out short
    // and scrolled)
    let p = popover.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(p) = p.upgrade() {
            p.present();
        }
    });
}

/// A click with the middle button on `widget`, as its own click: when it is
/// let go there.
pub fn on_middle_click(widget: &impl IsA<gtk::Widget>, f: impl Fn() + 'static) {
    let click = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_MIDDLE).build();
    click.connect_pressed(|g, _, _, _| {
        g.set_state(gtk::EventSequenceState::Claimed);
    });
    click.connect_released(move |g, _, x, y| {
        if g.widget().is_some_and(|w| w.contains(x, y)) {
            f();
        }
    });
    widget.add_controller(click);
}
