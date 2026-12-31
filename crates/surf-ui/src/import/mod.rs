//! Bringing bookmarks, history and extensions over from another browser
//! (sources.rs reads them), and the welcome on Surf's first start, which
//! offers it. The main menu's "Import Browser Data…" opens the import page
//! by itself.

pub mod cookies;
pub mod sources;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use sources::{Family, Found, Source};

use crate::{bookmarks, extensions, history};

/// Written on the first start: the welcome shows once.
const WELCOMED: &str = "welcomed";

/// Shows the welcome, once: on the first start of a new profile (someone
/// coming from an older version has bookmarks or history already).
pub fn first_start(window: &gtk::Window) {
    let mark = crate::profiles::data_dir().join(WELCOMED);
    if mark.exists() || std::env::var_os("SURF_NO_WELCOME").is_some() {
        return;
    }
    if let Some(dir) = mark.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&mark, "") {
        log::warn!("cannot write {}: {e}", mark.display());
    }
    if !bookmarks::store().items().is_empty() || !history::store().entries().is_empty() {
        return;
    }
    show(window, true);
}

/// The import dialog; with `welcome`, the welcome page comes first.
pub fn show(window: &gtk::Window, welcome: bool) {
    let home = glib::home_dir();
    let found = sources::find(&home);
    log::info!("import: {} profile(s) of other browsers", found.len());
    let dialog =
        adw::Dialog::builder().content_width(crate::ui::FORM_WIDTH).content_height(crate::ui::LIST_DIALOG.1).build();
    let nav = adw::NavigationView::new();
    let state = Rc::new(Flow {
        dialog: dialog.clone(),
        nav: nav.clone(),
        window: window.clone(),
        sources: found,
        extensions: RefCell::default(),
        make_default: Cell::new(false),
    });
    if welcome {
        nav.add(&welcome_page(&state));
    } else {
        nav.add(&import_page(&state));
    }
    dialog.set_child(Some(&nav));
    // (the closed dialog lets go of it, and it of the dialog)
    let state = Cell::new(Some(state));
    dialog.connect_closed(move |_| {
        if let Some(state) = state.take() {
            state.finish();
        }
    });
    dialog.present(Some(window));
}

/// What the dialog decided, done when it closes.
struct Flow {
    dialog: adw::Dialog,
    nav: adw::NavigationView,
    window: gtk::Window,
    sources: Vec<Source>,
    /// Web Store extensions to add, one after the other.
    extensions: RefCell<Vec<sources::Extension>>,
    make_default: Cell<bool>,
}

impl Flow {
    fn finish(&self) {
        if self.make_default.get() {
            make_default();
        }
        let list = std::mem::take(&mut *self.extensions.borrow_mut());
        add_extensions(self.window.clone().upcast(), list);
    }
}

fn page(title: &str, tag: &str, content: &impl IsA<gtk::Widget>) -> adw::NavigationPage {
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    toolbar.set_content(Some(content));
    adw::NavigationPage::builder().title(title).tag(tag).child(&toolbar).build()
}

fn pill(label: &str, suggested: bool) -> gtk::Button {
    let b = gtk::Button::builder().label(label).halign(gtk::Align::Center).css_classes(["pill"]).build();
    if suggested {
        b.add_css_class("suggested-action");
    }
    b
}

fn welcome_page(flow: &Rc<Flow>) -> adw::NavigationPage {
    let buttons = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    let status = adw::StatusPage::builder()
        .icon_name(crate::APP_ID)
        .title("Welcome to Surf")
        .description(
            "A fast, private browser for SplashOS. Ads, trackers and cookie banners are blocked \
             from the start, and Chrome Web Store extensions work.",
        )
        .child(&buttons)
        .vexpand(true)
        .build();
    status.add_css_class("icon-dropshadow");
    if !flow.sources.is_empty() {
        let import = pill("Import From Another Browser", true);
        let f = Rc::downgrade(flow);
        import.connect_clicked(move |_| {
            if let Some(f) = f.upgrade() {
                f.nav.push(&import_page(&f));
            }
        });
        buttons.append(&import);
    }
    let start = pill("Start Browsing", flow.sources.is_empty());
    let d = flow.dialog.downgrade();
    start.connect_clicked(move |_| {
        if let Some(d) = d.upgrade() {
            d.close();
        }
    });
    buttons.append(&start);
    page("Welcome", "welcome", &status)
}

fn import_page(flow: &Rc<Flow>) -> adw::NavigationPage {
    if flow.sources.is_empty() {
        let status = adw::StatusPage::builder()
            .icon_name("system-search-symbolic")
            .title("No Other Browsers Found")
            .description("Firefox, Chrome, Chromium, Brave, Edge, Vivaldi and Opera profiles can be imported")
            .build();
        return page("Import", "import", &status);
    }
    let prefs = adw::PreferencesPage::new();
    let from = adw::PreferencesGroup::builder()
        .title("Import From")
        .description("Bookmarks and history are added to Surf’s; nothing changes in the other browser.")
        .build();
    let labels: Vec<String> = flow.sources.iter().map(Source::label).collect();
    let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let combo = adw::ComboRow::builder().title("Browser").model(&gtk::StringList::new(&label_refs)).build();
    from.add(&combo);
    prefs.add(&from);

    let what = adw::PreferencesGroup::builder().title("What to Import").build();
    let bookmarks_row = adw::SwitchRow::builder().title("Bookmarks").active(true).build();
    let history_row = adw::SwitchRow::builder().title("History").active(true).build();
    let extensions_row = adw::SwitchRow::builder().title("Extensions").active(true).build();
    let cookies_row = adw::SwitchRow::builder().title("Cookies").active(true).build();
    let passwords_row = adw::SwitchRow::builder().title("Passwords").active(true).build();
    for r in [&bookmarks_row, &history_row, &cookies_row, &passwords_row, &extensions_row] {
        what.add(r);
    }
    prefs.add(&what);

    let button = pill("Import", true);
    button.set_margin_top(12);
    let spinner = adw::Spinner::builder().width_request(24).height_request(24).visible(false).build();
    let bottom = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_bottom(24).build();
    bottom.append(&spinner);
    bottom.append(&button);
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
    prefs.set_vexpand(true);
    content.append(&prefs);
    content.append(&bottom);

    // what the chosen profile has, read in the background
    let read: Rc<RefCell<Option<Found>>> = Rc::default();
    let generation = Rc::new(Cell::new(0u32));
    let look = {
        let (flow, read, generation) = (Rc::downgrade(flow), read.clone(), generation.clone());
        let (b, h, e, c, p, button, spinner) = (
            bookmarks_row.clone(),
            history_row.clone(),
            extensions_row.clone(),
            cookies_row.clone(),
            passwords_row.clone(),
            button.clone(),
            spinner.clone(),
        );
        move |index: u32| {
            let Some(source) = flow.upgrade().and_then(|f| f.sources.get(index as usize).cloned()) else { return };
            let this = generation.get() + 1;
            generation.set(this);
            *read.borrow_mut() = None;
            button.set_sensitive(false);
            spinner.set_visible(true);
            for row in [&b, &h, &e, &c, &p] {
                row.set_subtitle("Looking…");
                row.set_sensitive(false);
            }
            e.set_visible(source.family == Family::Chromium);
            p.set_visible(source.family == Family::Chromium);
            let task = gio::spawn_blocking(move || sources::read(&source, history::now()));
            let (read, generation) = (read.clone(), generation.clone());
            let (b, h, e, c, p, button, spinner) =
                (b.clone(), h.clone(), e.clone(), c.clone(), p.clone(), button.clone(), spinner.clone());
            glib::spawn_future_local(async move {
                let result = task.await.unwrap_or_else(|_| Err("reading stopped".into()));
                if generation.get() != this {
                    return;
                }
                spinner.set_visible(false);
                match result {
                    Ok(found) => {
                        describe([&b, &h, &e, &c, &p], &found);
                        button.set_sensitive(true);
                        *read.borrow_mut() = Some(found);
                    }
                    Err(err) => {
                        log::warn!("import: {err}");
                        for row in [&b, &h, &e, &c, &p] {
                            row.set_subtitle("Could not be read");
                        }
                    }
                }
            });
        }
    };
    let look = Rc::new(look);
    let l = look.clone();
    combo.connect_selected_notify(move |c| l(c.selected()));
    look(0);

    let (f, combo) = (Rc::downgrade(flow), combo.downgrade());
    button.connect_clicked(move |_| {
        let (Some(flow), Some(combo)) = (f.upgrade(), combo.upgrade()) else { return };
        let Some(found) = read.borrow_mut().take() else { return };
        let source = flow.sources.get(combo.selected() as usize).map(Source::label).unwrap_or_default();
        let summary = apply(
            &flow,
            found,
            bookmarks_row.is_active(),
            history_row.is_active(),
            extensions_row.is_active() && extensions_row.is_visible(),
            cookies_row.is_active(),
            passwords_row.is_active(),
        );
        log::info!("import from {source}: {summary:?}");
        flow.nav.push(&done_page(&flow, &source, &summary));
    });
    page("Import", "import", &content)
}

/// The rows' subtitles: how much there is.
fn describe([b, h, e, c, p]: [&adw::SwitchRow; 5], found: &Found) {
    let pages = found.history.iter().map(|v| v.url.as_str()).collect::<std::collections::HashSet<_>>().len();
    let lines = [
        (b, count(found.bookmarks.len(), "bookmark", "bookmarks")),
        (h, format!("{} from the last year", count(pages, "page", "pages"))),
        (e, {
            let names: Vec<&str> = found.extensions.iter().map(|x| x.name.as_str()).collect();
            if names.is_empty() { "None".to_string() } else { names.join(", ") }
        }),
        (c, {
            let sites = found.cookies.sites();
            let mut text = format!("Stay signed in: {}", count(sites, "site", "sites"));
            if found.cookies.locked > 0 {
                text = format!(
                    "{text}; {} could not be unlocked (the keyring is closed or not there)",
                    count(found.cookies.locked, "cookie", "cookies")
                );
            }
            text
        }),
        (p, {
            let (logins, locked) = &found.logins;
            let mut text = count(logins.len(), "password", "passwords");
            if *locked > 0 {
                text = format!("{text}; {locked} could not be unlocked (the keyring is closed or not there)");
            }
            text
        }),
    ];
    for (row, text) in lines {
        row.set_subtitle(&glib::markup_escape_text(&text));
    }
    b.set_sensitive(!found.bookmarks.is_empty());
    h.set_sensitive(pages > 0);
    e.set_sensitive(!found.extensions.is_empty());
    c.set_sensitive(!found.cookies.cookies.is_empty());
    p.set_sensitive(!found.logins.0.is_empty());
}

pub(crate) fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

#[derive(Debug, Default)]
struct Summary {
    bookmarks: usize,
    pages: usize,
    extensions: usize,
    cookies: usize,
    passwords: usize,
}

fn apply(
    flow: &Flow,
    found: Found,
    bookmarks: bool,
    history: bool,
    extensions: bool,
    cookies: bool,
    passwords: bool,
) -> Summary {
    let mut summary = Summary::default();
    if passwords {
        let logins: Vec<_> = found
            .logins
            .0
            .iter()
            .filter_map(|(url, username, password)| {
                let origin = crate::passwords::origin_of(url)?;
                Some(crate::passwords::store::Login { origin, username: username.clone(), password: password.clone() })
            })
            .collect();
        summary.passwords = logins.len();
        if !logins.is_empty() {
            // (Surf's own stay when both have one)
            crate::passwords::import(logins, false, |_| {});
        }
    }
    if cookies {
        let list: Vec<surf_engine::ImportedCookie> = found
            .cookies
            .cookies
            .iter()
            .map(|c| surf_engine::ImportedCookie {
                domain: c.domain.clone(),
                name: c.name.clone(),
                value: c.value.clone(),
                path: c.path.clone(),
                secure: c.secure,
                http_only: c.http_only,
                same_site: c.same_site,
                expires: c.expires,
                created: c.created,
                last_access: c.last_access,
            })
            .collect();
        summary.cookies = surf_engine::import_cookies(&list);
    }
    // the icons of the sites that come over
    let mut sites = std::collections::HashSet::new();
    if bookmarks {
        sites.extend(found.bookmarks.iter().filter_map(|b| crate::favicons::host(&b.url)));
    }
    if history {
        sites.extend(found.history.iter().filter_map(|v| crate::favicons::host(&v.url)));
    }
    let icons: Vec<(String, Vec<u8>)> = found.icons.into_iter().filter(|(h, _)| sites.contains(h)).collect();
    let icons = crate::favicons::import(&icons);
    log::info!("import: {icons} site icons");
    if bookmarks {
        let items: Vec<(String, String, String)> =
            found.bookmarks.into_iter().map(|b| (b.title, b.url, b.folder)).collect();
        summary.bookmarks = bookmarks::store().import(&items);
    }
    if history {
        let visits: Vec<(String, String, i64)> = found.history.into_iter().map(|v| (v.url, v.title, v.time)).collect();
        summary.pages = history::store().import(&visits);
    }
    if extensions {
        let have: Vec<String> = extensions::loaded().into_iter().map(|e| e.id).collect();
        let new: Vec<sources::Extension> = found.extensions.into_iter().filter(|e| !have.contains(&e.id)).collect();
        summary.extensions = new.len();
        *flow.extensions.borrow_mut() = new;
    }
    summary
}

fn done_page(flow: &Rc<Flow>, source: &str, summary: &Summary) -> adw::NavigationPage {
    let mut lines = Vec::new();
    if summary.bookmarks > 0 {
        lines.push(count(summary.bookmarks, "bookmark", "bookmarks"));
    }
    if summary.pages > 0 {
        lines.push(format!("{} of history", count(summary.pages, "page", "pages")));
    }
    if summary.cookies > 0 {
        lines.push(count(summary.cookies, "cookie", "cookies"));
    }
    if summary.passwords > 0 {
        lines.push(count(summary.passwords, "password", "passwords"));
    }
    let mut description = if lines.is_empty() {
        format!("Everything from {source} was here already.")
    } else {
        let last = lines.pop().unwrap_or_default();
        let list = if lines.is_empty() { last } else { format!("{} and {last}", lines.join(", ")) };
        format!("Imported {list} from {source}.")
    };
    if summary.extensions > 0 {
        description.push_str(&format!(
            " {} next: each asks before it is added.",
            count(summary.extensions, "extension comes", "extensions come")
        ));
    }
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    if default_offer() {
        let group = adw::PreferencesGroup::new();
        let row = adw::SwitchRow::builder()
            .title("Make Surf the Default Browser")
            .subtitle("Links from other apps open here")
            .active(true)
            .build();
        flow.make_default.set(true);
        let f = Rc::downgrade(flow);
        row.connect_active_notify(move |r| {
            if let Some(f) = f.upgrade() {
                f.make_default.set(r.is_active());
            }
        });
        group.add(&row);
        content.append(&group);
    }
    let start = pill("Start Browsing", true);
    let d = flow.dialog.downgrade();
    start.connect_clicked(move |_| {
        if let Some(d) = d.upgrade() {
            d.close();
        }
    });
    content.append(&start);
    let status = adw::StatusPage::builder()
        .icon_name("object-select-symbolic")
        .title("All Set")
        .description(glib::markup_escape_text(&description).as_str())
        .child(&content)
        .vexpand(true)
        .build();
    let done = page("Done", "done", &status);
    // nothing to go back to: it is done
    done.set_can_pop(false);
    done
}

/// Adds the extensions one after the other, each with its own question.
fn add_extensions(parent: gtk::Widget, mut list: Vec<sources::Extension>) {
    if list.is_empty() {
        return;
    }
    let e = list.remove(0);
    let p = parent.clone();
    let next = move |_| add_extensions(p, list);
    match e.from {
        sources::Origin::Package { copy } => {
            extensions::install_with(&parent, &e.id, &e.name, extensions::Import::From { copy }, next)
        }
        sources::Origin::Folder(dir) => {
            let added = extensions::add_folder(&parent, &dir);
            next(added)
        }
    }
}

fn desktop_app() -> Option<gio_unix::DesktopAppInfo> {
    gio_unix::DesktopAppInfo::new(&format!("{}.desktop", crate::APP_ID))
}

/// Whether to offer to become the default browser: not on SplashOS (the
/// package makes it so), only when installed (an AppImage has no desktop
/// file), and when it is not already.
fn default_offer() -> bool {
    if crate::on_splashos() || desktop_app().is_none() {
        return false;
    }
    let mut ours = vec![format!("{}.desktop", crate::APP_ID)];
    if crate::appimage::image().is_some() {
        // AppImageLauncher's desktop file for this AppImage counts as Surf
        ours.push(crate::appimage::desktop_id_if_any().unwrap_or_default());
    }
    gio::AppInfo::default_for_type("x-scheme-handler/https", false)
        .and_then(|a| a.id())
        .is_none_or(|d| !ours.iter().any(|o| *o == d.as_str()))
}

fn make_default() {
    // from an AppImage: a desktop file other apps see
    crate::appimage::set_default(&crate::appimage::desktop_id());
}
