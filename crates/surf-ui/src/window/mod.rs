//! A browser window: header bar, tab bar, and one WebView per tab.
//!
//!   AdwApplicationWindow
//!     AdwToolbarView
//!       GtkBox  AdwTabBar (tabs) [new tab] GtkWindowHandle((space) [window buttons])
//!       GtkBox        [back] [forward] [reload]  (address)  [menu]
//!       AdwTabView    one surf_engine::WebView per page
//!
//! Tabs on top, in the title bar, as in Chrome: they stay shown with one tab.
//! Tab groups (tab_groups.rs) have their chips at the start of the tab bar;
//! a collapsed group's tabs wait in a second, hidden AdwTabView.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};

use adw::prelude::*;
use gtk::{gio, glib};
use serde_json::json;
use surf_engine::WebView;

use crate::bookmarks::{self, Target};
use crate::context_menu::{self, Command};
use crate::fullscreen_pill::FullscreenPill;
use crate::history;
use crate::omnibox;
use crate::prefs::{self, Prefs};
use crate::session::{self, SavedGroup, SavedTab, SavedWindow};
use crate::tab_groups::{self, Edit, Group, GroupId};
use crate::tab_search;
use crate::web_apps::{self, WebApp};
use crate::{address, devtools, downloads, extensions, favicons, site_info, ui, widevine};

/// App actions the windows use (registered by the app, which owns windows):
/// `app.open-window` with `(session, uri)` ([`Session::code`]).
pub const OPEN_WINDOW: &str = "open-window";

/// Which session a window's pages are in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Session {
    /// The user's profile.
    #[default]
    Normal,
    /// In memory, gone when the last private window closes.
    Private,
    /// As private, but its own session, and every page goes through Tor.
    Tor,
}

impl Session {
    /// Private and Tor windows keep no history and run no extensions.
    pub fn is_private(self) -> bool {
        self != Session::Normal
    }

    /// As `app.open-window` carries it.
    pub fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(code: u8) -> Self {
        match code {
            1 => Session::Private,
            2 => Session::Tor,
            _ => Session::Normal,
        }
    }
}

/// Opens `uri` in a new window of the app.
pub fn open_window(app: &impl IsA<gio::ActionGroup>, uri: &str, session: Session) {
    app.activate_action(OPEN_WINDOW, Some(&(session.code(), uri).to_variant()));
}

/// Stable for the life of the tab and unique in the process (the extension
/// tiers in the plan key on it). Never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TabId(pub u64);

impl TabId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        TabId(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

const NEW_TAB_TITLE: &str = "New Tab";

/// The window a tab is in, shared by the tab's handlers (a dragged tab
/// changes windows).
type Owner = Rc<RefCell<Weak<Inner>>>;

thread_local! {
    /// Surf ends: pages are not asked whether they can close.
    static ENDING: Cell<bool> = const { Cell::new(false) };
    /// Set when one of our windows takes the tab being dragged.
    static TAB_DROP_TAKEN: Cell<bool> = const { Cell::new(false) };
}

struct Tab {
    id: TabId,
    page: adw::TabPage,
    view: WebView,
    group: Option<GroupId>,
    owner: Owner,
}

/// Opens an empty window (of a session, at a size); its tab view.
type WindowFactory = Rc<dyn Fn(Session, Option<(i32, i32)>) -> Option<adw::TabView>>;

/// A closed tab, to open again.
#[derive(Clone, Debug)]
struct ClosedTab {
    uri: String,
    title: String,
    position: i32,
    pinned: bool,
    group: Option<GroupId>,
}

#[derive(Clone, Debug)]
enum Closed {
    Tab(ClosedTab),
    Window(SavedWindow),
}

/// Something closed, with its number and time (seconds) for extensions.
#[derive(Clone, Debug)]
struct ClosedEntry {
    id: u64,
    time: i64,
    what: Closed,
}

const MAX_CLOSED: usize = 25;
static NEXT_CLOSED: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// What was closed in the normal windows, the last at the end.
    static CLOSED: RefCell<Vec<ClosedEntry>> = const { RefCell::new(Vec::new()) };
    /// The banner about the graphics card in every window: closed in all.
    static GPU_BANNERS: RefCell<Vec<glib::WeakRef<adw::Banner>>> = const { RefCell::new(Vec::new()) };
    /// Every browser window, to find where a dragged tab came from.
    static ALL_WINDOWS: RefCell<Vec<Weak<Inner>>> = const { RefCell::new(Vec::new()) };
    /// Opens an empty window (private or not) for a tab dragged out.
    static EMPTY_WINDOW: RefCell<Option<WindowFactory>> = const { RefCell::new(None) };
}

/// The normal windows as they can be opened again (session.rs).
pub(crate) fn saved_windows() -> Vec<SavedWindow> {
    let windows: Vec<_> = ALL_WINDOWS.with_borrow(|l| l.iter().filter_map(Weak::upgrade).collect());
    windows.iter().filter(|w| w.session == Session::Normal && !w.closing.get()).filter_map(|w| w.saved()).collect()
}

/// Windows close from now on without a page's "Leave site?": the desktop
/// session ends, or Surf restarts.
pub fn end_without_asking() {
    ENDING.set(true);
}

fn open_saved(session: Session, saved: &SavedWindow) -> Option<Rc<Inner>> {
    let factory = EMPTY_WINDOW.with_borrow(Clone::clone)?;
    let view = factory(session, (saved.width > 0 && saved.height > 0).then_some((saved.width, saved.height)))?;
    let window = window_of_tab_view(&view)?;
    if saved.maximized {
        window.window.maximize();
    }
    window.fill(saved);
    window.window.present();
    // (else GTK focuses the first button it finds in the toolbar)
    if let Some(view) = window.current() {
        view.grab_focus();
    }
    Some(window)
}

/// Opens the windows of an earlier session; how many.
pub(crate) fn open_windows(windows: &[SavedWindow]) -> usize {
    windows.iter().filter_map(|w| open_saved(Session::Normal, w)).count()
}

/// Makes the windows of the session before reopenable (Ctrl+Shift+T), the
/// first of them first.
pub(crate) fn remember_windows(windows: &[SavedWindow], time: i64) {
    CLOSED.with_borrow_mut(|l| {
        for w in windows.iter().rev() {
            let id = NEXT_CLOSED.fetch_add(1, Ordering::Relaxed);
            l.push(ClosedEntry { id, time, what: Closed::Window(w.clone()) });
        }
    });
}

/// Takes [`remember_windows`]'s back: they are open again.
pub(crate) fn forget_windows(windows: &[SavedWindow], time: i64) {
    let theirs = |e: &ClosedEntry| e.time == time && matches!(&e.what, Closed::Window(w) if windows.contains(w));
    CLOSED.with_borrow_mut(|l| l.retain(|e| !theirs(e)));
}

/// Forgets what was closed since `since` (with the history).
pub(crate) fn forget_closed(since: i64) {
    CLOSED.with_borrow_mut(|l| l.retain(|e| e.time < since));
    surf_engine::post_host_message(&json!({"type": "sessions_changed"}));
}

/// Whether a tab is in `view` (`page_position` complains when it is not).
fn holds(view: &adw::TabView, page: &adw::TabPage) -> bool {
    (0..view.n_pages()).any(|i| view.nth_page(i) == *page)
}

fn window_of_tab_view(view: &adw::TabView) -> Option<Rc<Inner>> {
    ALL_WINDOWS.with_borrow(|l| l.iter().filter_map(Weak::upgrade).find(|w| w.tab_view == *view))
}

/// How to open an empty browser window (the app owns its windows).
pub fn set_empty_window_factory(f: impl Fn(Session, Option<(i32, i32)>) -> Option<adw::TabView> + 'static) {
    EMPTY_WINDOW.with_borrow_mut(|e| *e = Some(Rc::new(f)));
}

pub(crate) struct Inner {
    window: adw::ApplicationWindow,
    /// The window's name to extensions (none for Tor windows; a private one
    /// is only seen by the extensions allowed there).
    ext_key: String,
    tab_bar: adw::TabBar,
    new_tab_button: gtk::Button,
    /// The tabs that were in front, the last one used at the end: closing
    /// the tab in front goes back to the one before it.
    used_tabs: RefCell<Vec<adw::TabPage>>,
    /// `<` and `>` and the search, shown while the tabs do not fit, and the
    /// new-tab button.
    strip_buttons: Vec<gtk::Button>,
    /// Shows the page title in popup windows (in place of the tabs).
    popup_title: gtk::Label,
    /// An extension's popup window (no tab strip).
    popup: Cell<bool>,
    /// The website app whose window this is (web_apps.rs; a popup too).
    web_app: RefCell<Option<WebApp>>,
    tab_view: adw::TabView,
    /// An extension's side panel, right of the page.
    side_panel: crate::side_panel::SidePanel,
    toolbar: adw::ToolbarView,
    layer: gtk::Overlay,
    fullscreen_pill: Rc<FullscreenPill>,
    /// The address bar's (omnibox.rs).
    suggestions: RefCell<Option<Rc<dyn std::any::Any>>>,
    /// The browser is in fullscreen (F11), not only a page: it stays so
    /// when a page leaves its own.
    browser_fullscreen: Cell<bool>,
    find: Rc<crate::find_bar::FindBar>,
    /// Tabs the user closed whose pages are closing now.
    user_closed: RefCell<Vec<WebView>>,
    /// The tabs of this window while it closes.
    closing_tabs: RefCell<Option<SavedWindow>>,
    /// Closed tabs to reopen, the last at the end: a private window's
    /// own, forgotten with it (the others share CLOSED).
    closed: RefCell<Vec<ClosedEntry>>,
    entry: gtk::Entry,
    /// The bookmarks changed since they went into the main menu.
    bookmarks_stale: Rc<Cell<bool>>,
    back: gtk::Button,
    forward: gtk::Button,
    reload: gtk::Button,
    nav: gtk::Box,
    menu_button: gtk::MenuButton,
    tabs: RefCell<Vec<Tab>>,
    groups: RefCell<Vec<Group>>,
    /// Groups made so far in this window (picks the next color).
    groups_made: Cell<usize>,
    /// The group chips, at the start of the tab bar.
    chips: gtk::Box,
    chips_pending: Cell<bool>,
    /// Holds the tabs of collapsed groups; never shown.
    parking: adw::TabView,
    /// The tab whose right-click menu is open.
    menu_page: RefCell<Option<adw::TabPage>>,
    /// Set while the window itself moves tabs (not the user dragging).
    reordering: Cell<bool>,
    /// Our own tab drag, held until it ends (GDK doesn't hold it).
    tab_drag: RefCell<Option<gtk::gdk::Drag>>,
    /// Views in their Picture-in-Picture window.
    pips: RefCell<Vec<(WebView, gtk::Window)>>,
    prefs: Prefs,
    /// A private (or Tor) window: its pages leave nothing behind.
    private: bool,
    /// Which session its pages are in.
    session: Session,
    /// Tor windows: shows the site's Tor circuit.
    circuit: Option<gtk::Button>,
    /// The shield at the end of the address bar (shields.rs).
    shield: gtk::MenuButton,
    /// Before it, on pages in another language (translate).
    translate: RefCell<Option<gtk::MenuButton>>,
    reader: RefCell<Option<gtk::Button>>,
    /// The main menu's zoom percentage (also resets the zoom).
    zoom_label: gtk::Button,
    /// The window waits for every page to close before it goes away.
    closing: Cell<bool>,
}

pub struct BrowserWindow {
    pub window: adw::ApplicationWindow,
    inner: Rc<Inner>,
}

impl BrowserWindow {
    pub fn new(app: &adw::Application, prefs: &Prefs, session: Session) -> Self {
        let private = session.is_private();
        // Tor windows: the site's Tor circuit, next to the padlock (as in
        // Tor Browser)
        let circuit = (session == Session::Tor).then(|| {
            let button = ui::icon_button("network-vpn-symbolic", "Tor Circuit for This Site");
            button.set_visible(false);
            button
        });
        let back = ui::icon_button("go-previous-symbolic", "Back");
        let forward = ui::icon_button("go-next-symbolic", "Forward");
        let reload = ui::icon_button("view-refresh-symbolic", "Reload");
        let new_tab = strip_button("list-add-symbolic", "New Tab");
        new_tab.set_action_name(Some("win.new-tab"));
        let entry = gtk::Entry::builder()
            .hexpand(true)
            .max_width_chars(80)
            .placeholder_text("Search or enter address")
            .input_purpose(gtk::InputPurpose::Url)
            .secondary_icon_name("non-starred-symbolic")
            .secondary_icon_tooltip_text("Bookmark This Page")
            .build();

        let nav = gtk::Box::builder().spacing(6).css_classes(["toolbar"]).build();
        nav.append(&back);
        nav.append(&forward);
        nav.append(&reload);
        let shield =
            gtk::MenuButton::builder().icon_name("preferences-system-symbolic").tooltip_text("Site Settings").build();
        let address = gtk::Box::builder().css_classes(["linked"]).hexpand(true).build();
        if let Some(button) = &circuit {
            address.append(button);
        }
        address.append(&entry);
        address.append(&shield);
        nav.append(&address);
        let menu = gio::Menu::new();
        let zoom = gio::Menu::new();
        let zoom_item = gio::MenuItem::new(None, None);
        zoom_item.set_attribute_value("custom", Some(&"zoom".to_variant()));
        zoom.append_item(&zoom_item);
        menu.append_section(None, &zoom);
        // in groups: open, this Tor window, what is kept, this page, the browser
        let section = |entries: &[(&str, &str)]| {
            let section = gio::Menu::new();
            for (name, action) in entries {
                section.append(Some(name), Some(action));
            }
            menu.append_section(None, &section);
            section
        };
        section(&[
            ("New Window", "app.new-window"),
            ("New Private Window", "app.new-private-window"),
            ("New Tor Window", "app.new-tor-window"),
            ("Reopen Closed Tab", "win.reopen-tab"),
            ("Search Tabs…", "win.search-tabs"),
        ]);
        if session == Session::Tor {
            section(&[
                ("New Tor Circuit for This Site", "win.new-site-circuit"),
                ("New Tor Circuits", "win.new-tor-circuits"),
            ]);
        }
        // filled when the main menu opens (below)
        let bookmarks_menu = gio::Menu::new();
        let kept = section(&[("History", "win.history"), ("Downloads", "win.downloads")]);
        kept.append_submenu(Some("Bookmarks"), &bookmarks_menu);
        if !private {
            // (Chrome's name for the two)
            let filled = gio::Menu::new();
            filled.append(Some("Passwords"), Some("win.passwords"));
            filled.append(Some("Addresses and Cards"), Some("win.forms"));
            kept.append_submenu(Some("Passwords and Autofill"), &filled);
            kept.append(Some("Extensions"), Some("win.extensions"));
        }
        let page = section(&[("Find in Page…", "win.find"), ("Print…", "win.print"), ("Reader View", "win.reader")]);
        if session != Session::Tor {
            page.append(Some("Translate Page…"), Some("win.translate"));
        }
        let more = gio::Menu::new();
        more.append(Some("Save Page…"), Some("win.save-page"));
        // (an app's launcher opens the first profile)
        if !private && crate::profiles::current().is_none() {
            more.append(Some("Install as App…"), Some("win.install-app"));
        }
        // (TVs and speakers tell who a Tor user is)
        if session != Session::Tor {
            more.append(Some("Cast…"), Some("win.cast"));
        }
        if !private {
            more.append(Some("Import Browser Data…"), Some("win.import"));
        }
        more.append(Some("Task Manager"), Some("win.task-manager"));
        more.append(Some("Developer Tools"), Some("win.devtools"));
        page.append_submenu(Some("More Tools"), &more);
        let browser = section(&[]);
        browser.append_submenu(Some("Profiles"), &crate::profiles_ui::menu());
        if !private {
            browser.append(Some("Clear Browsing Data…"), Some("win.clear-data"));
        }
        section(&[
            ("Settings", "win.settings"),
            ("Keyboard Shortcuts", "win.shortcuts"),
            ("Check for Updates", "app.check-for-updates"),
            ("About Surf", "app.about"),
        ]);
        let menu_button = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .tooltip_text("Main Menu")
            .menu_model(&menu)
            .primary(true)
            .build();
        let (zoom_row, zoom_label) = zoom_row();
        if let Some(popover) = menu_button.popover().and_downcast::<gtk::PopoverMenu>() {
            popover.add_child(&zoom_row, "zoom");
            ui::arrows_stay_in(&popover);
        }
        // The bookmarks go into the menu when it first opens, and again when
        // they changed. Not earlier: putting a menu into a window makes GTK
        // go over all entries of an action (here one for all bookmarks) for
        // each of them, 16 seconds at the start with 800 bookmarks.
        let bookmarks_stale = Rc::new(Cell::new(true));
        let (stale, list, model) = (bookmarks_stale.clone(), bookmarks_menu.clone(), menu.clone());
        menu_button.connect_active_notify(move |button| {
            if button.is_active() && stale.replace(false) {
                let again = list.n_items() > 0;
                bookmarks::fill_menu(&list);
                if let Some(popover) = button.popover().and_downcast::<gtk::PopoverMenu>().filter(|_| again) {
                    popover.remove_child(&zoom_row);
                    ui::fill_again(&popover, &model);
                    popover.add_child(&zoom_row, "zoom");
                    // (it had the focus, which went with what was there)
                    let row = zoom_row.downgrade();
                    glib::idle_add_local_once(move || {
                        if let Some(row) = row.upgrade() {
                            row.child_focus(gtk::DirectionType::TabForward);
                        }
                    });
                }
            }
            // (another profile's Surf may have added one)
            if button.is_active() {
                crate::profiles_ui::refresh();
            }
        });
        // not on SplashOS: the browser's own downloads, once there are any
        if !crate::on_splashos() {
            nav.append(&crate::download_list::toolbar_button());
        }
        nav.append(&crate::profiles_ui::button());
        nav.append(&menu_button);

        let tab_view = adw::TabView::new();
        // To the start or end of the page (or field), or selecting up to it:
        // not the first or last tab.
        tab_view.remove_shortcuts(
            adw::TabViewShortcuts::CONTROL_HOME
                | adw::TabViewShortcuts::CONTROL_END
                | adw::TabViewShortcuts::CONTROL_SHIFT_HOME
                | adw::TabViewShortcuts::CONTROL_SHIFT_END,
        );
        let chips = gtk::Box::builder().spacing(2).margin_start(4).visible(false).build();
        let tab_bar = adw::TabBar::builder()
            .view(&tab_view)
            .start_action_widget(&chips)
            .autohide(false)
            .expand_tabs(false)
            .build();
        // The title bar is the tab strip, from the left edge to the window
        // buttons (an AdwHeaderBar would center it as a title). The tabs are
        // not in a GtkWindowHandle: when a tab is dragged out, libadwaita
        // lets go of the press, the handle would take it over and ask the
        // compositor to move the window, and KWin does, so the window ran
        // off with the pointer. Only the free space moves the window.
        let strip = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let start = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let start_controls = gtk::WindowControls::new(gtk::PackType::Start);
        start.append(&start_controls);
        strip.append(&gtk::WindowHandle::builder().child(&start).build());
        if session == Session::Tor {
            start.append(&crate::tor_page::strip_badge());
        } else if private {
            start.append(&window_badge(
                PRIVATE_ICON,
                "Private Window",
                "Pages you visit here are not kept in your history, and their cookies, site data and cache \
                 are deleted when you close the last private window.\n\nPrivate doesn't make you invisible: \
                 sites, your network and your internet provider can still see what you do.",
            ));
        }
        // The new-tab button follows the last tab (the tab bar takes only
        // the room its tabs need, and scrolls when they don't fit); the rest
        // of the strip is free space to drag the window by.
        fit_tabs(&tab_bar);
        let bar = tab_bar.downgrade();
        tab_view.connect_page_detached(move |_, _, _| {
            if let Some(bar) = bar.upgrade() {
                close_gaps(&bar);
            }
        });
        let popup_title = gtk::Label::builder()
            .visible(false)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["heading"])
            .build();
        let popup_handle = gtk::WindowHandle::builder().child(&popup_title).hexpand(true).build();
        popup_title.bind_property("visible", &popup_handle, "visible").sync_create().build();
        strip.append(&popup_handle);
        let scroll_buttons = tab_scroll_buttons(&tab_bar);
        // right above the back button (both centered 23 px from the edge)
        scroll_buttons[0].set_margin_start(6);
        strip.append(&scroll_buttons[0]);
        strip.append(&tab_bar);
        strip.append(&scroll_buttons[1]);
        strip.append(&new_tab);
        // with more tabs than fit: beside the window buttons
        let search_tabs = strip_button("edit-find-symbolic", "Search Tabs");
        search_tabs.set_action_name(Some("win.search-tabs"));
        search_tabs.set_margin_end(6);
        scroll_buttons[0].bind_property("visible", &search_tabs, "visible").sync_create().build();
        let end = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        // (some room to drag the window by, however many tabs)
        end.append(&gtk::Box::builder().hexpand(true).width_request(24).build());
        end.append(&search_tabs);
        let end_controls = gtk::WindowControls::new(gtk::PackType::End);
        end_controls.set_margin_end(6);
        end.append(&end_controls);
        without_window_icon(&[&start_controls, &end_controls]);
        strip.append(&gtk::WindowHandle::builder().child(&end).hexpand(true).build());
        let header = strip;
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.add_top_bar(&nav);
        let side_panel = crate::side_panel::SidePanel::new();
        let find = crate::find_bar::FindBar::new();
        let pages = gtk::Overlay::builder().child(&tab_view).build();
        pages.add_overlay(&find.root);
        let content = gtk::Paned::builder()
            .orientation(gtk::Orientation::Horizontal)
            .start_child(&pages)
            .end_child(&side_panel.root)
            .resize_start_child(true)
            .resize_end_child(false)
            .shrink_end_child(false)
            .build();
        toolbar.set_content(Some(&content));
        // floats over everything: the address bar's suggestions
        let layer = gtk::Overlay::builder().child(&toolbar).build();
        let fullscreen_pill = FullscreenPill::new();
        layer.add_overlay(&fullscreen_pill.root);

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Surf")
            .default_width(1280)
            .default_height(800)
            .content(&layer)
            .build();
        if private {
            window.add_css_class("private");
        }
        if session == Session::Tor {
            window.add_css_class("tor");
        }

        static NEXT_KEY: AtomicU64 = AtomicU64::new(1);
        let inner = Rc::new(Inner {
            window: window.clone(),
            ext_key: if session == Session::Tor {
                String::new()
            } else {
                format!("w{}", NEXT_KEY.fetch_add(1, Ordering::Relaxed))
            },
            tab_bar: tab_bar.clone(),
            new_tab_button: new_tab.clone(),
            used_tabs: RefCell::default(),
            strip_buttons: scroll_buttons.into_iter().chain([new_tab.clone(), search_tabs]).collect(),
            popup_title: popup_title.clone(),
            popup: Cell::new(false),
            web_app: RefCell::new(None),
            tab_view,
            side_panel,
            toolbar: toolbar.clone(),
            layer,
            fullscreen_pill,
            suggestions: RefCell::default(),
            browser_fullscreen: Cell::new(false),
            find,
            user_closed: RefCell::default(),
            closing_tabs: RefCell::default(),
            closed: RefCell::default(),
            nav: nav.clone(),
            menu_button: menu_button.clone(),
            entry,
            bookmarks_stale,
            back,
            forward,
            reload,
            tabs: RefCell::new(Vec::new()),
            groups: RefCell::new(Vec::new()),
            groups_made: Cell::new(0),
            chips,
            chips_pending: Cell::new(false),
            parking: adw::TabView::new(),
            menu_page: RefCell::new(None),
            reordering: Cell::new(false),
            tab_drag: RefCell::default(),
            pips: RefCell::new(Vec::new()),
            prefs: prefs.clone(),
            private,
            session,
            circuit,
            shield,
            translate: RefCell::new(None),
            reader: RefCell::new(None),
            zoom_label,
            closing: Cell::new(false),
        });
        inner.connect(app);
        ALL_WINDOWS.with_borrow_mut(|l| {
            l.retain(|w| w.strong_count() > 0);
            l.push(Rc::downgrade(&inner));
        });
        crate::extension_host::register(&inner);
        Self { window, inner }
    }

    /// The window left the app. To be told before its private or Tor session
    /// is ended: until then the engine counts on that session.
    pub fn closed(&self) {
        crate::extension_host::unregister(&self.inner.ext_key);
    }

    /// Opens `uri` in a new tab and returns its id.
    pub fn open_tab(&self, uri: &str, select: bool) -> TabId {
        self.inner.add_tab(uri, select)
    }

    /// The window's tabs (a dragged tab is dropped into it).
    pub fn tab_view(&self) -> adw::TabView {
        self.inner.tab_view.clone()
    }

    pub fn is_private(&self) -> bool {
        self.inner.private
    }

    pub fn session(&self) -> Session {
        self.inner.session
    }

    /// Whether links and new tabs belong here: not in an extension's popup
    /// nor a website app's window.
    pub fn takes_tabs(&self) -> bool {
        !self.inner.popup.get()
    }

    /// The website app it is the window of.
    pub fn web_app(&self) -> Option<WebApp> {
        self.inner.web_app.borrow().clone()
    }

    /// Makes it (new, without tabs) the window of `app`.
    pub fn set_web_app(&self, app: &WebApp) {
        self.inner.set_web_app(app);
    }

    /// The window's name in the extension host (empty: private).
    pub fn extension_key(&self) -> String {
        self.inner.ext_key.clone()
    }
}

/// Makes the tab bar as wide as its tabs (up to the room there is, then it
/// scrolls), so what follows it sits right after the last tab. AdwTabBar's
/// scrolled windows expand and report no width of their own; nothing
/// public sets that, so it is set on them directly (left alone if
/// libadwaita builds the bar differently).
fn fit_tabs(tab_bar: &adw::TabBar) {
    fn walk(w: &gtk::Widget) {
        // (pinned tabs stay as narrow as their icon)
        if let Some(scrolled) = w.downcast_ref::<gtk::ScrolledWindow>().filter(|s| !s.has_css_class("pinned")) {
            scrolled.set_propagate_natural_width(true);
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            walk(&c);
            child = c.next_sibling();
        }
    }
    walk(tab_bar.upcast_ref());
    tab_bar.set_hexpand(false);
}

/// The scrolled window of the tabs that are not pinned.
fn tab_scroller(w: &gtk::Widget) -> Option<gtk::ScrolledWindow> {
    if let Some(s) = w.downcast_ref::<gtk::ScrolledWindow>() {
        return (!s.has_css_class("pinned")).then(|| s.clone());
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        if let Some(found) = tab_scroller(&c) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

/// A button beside the tabs: round, and only an icon until it is pointed at,
/// so the tabs stay what stands out.
fn strip_button(icon: &str, tip: &str) -> gtk::Button {
    let b = ui::icon_button(icon, tip);
    b.add_css_class("strip-button");
    b.set_valign(gtk::Align::Center);
    b.set_focus_on_click(false);
    b
}

/// Scrolls the tabs smoothly.
#[derive(Clone)]
struct TabScroll {
    scrolled: glib::WeakRef<gtk::ScrolledWindow>,
    adjustment: gtk::Adjustment,
    running: Rc<RefCell<Option<adw::TimedAnimation>>>,
}

impl TabScroll {
    fn new(scrolled: &gtk::ScrolledWindow) -> Self {
        Self { scrolled: scrolled.downgrade(), adjustment: scrolled.hadjustment(), running: Rc::default() }
    }

    fn clamped(&self, value: f64) -> f64 {
        let a = &self.adjustment;
        value.clamp(a.lower(), (a.upper() - a.page_size()).max(a.lower()))
    }

    /// Further by `distance`; what is asked while it still scrolls adds up.
    fn by(&self, distance: f64) {
        let Some(scrolled) = self.scrolled.upgrade() else { return };
        let from = match self.running.take() {
            Some(old) if old.state() == adw::AnimationState::Playing => {
                let to = old.value_to();
                old.pause();
                to
            }
            _ => self.adjustment.value(),
        };
        let a = self.adjustment.clone();
        let target = adw::CallbackAnimationTarget::new(move |v| a.set_value(v));
        let to = self.clamped(from + distance);
        let animation = adw::TimedAnimation::new(&scrolled, self.adjustment.value(), to, 250, target);
        animation.set_easing(adw::Easing::EaseOutCubic);
        animation.play();
        self.running.replace(Some(animation));
    }

    /// The distance of one notch of a mouse wheel, as on the tabs themselves.
    fn notch(&self) -> f64 {
        let page = self.adjustment.page_size();
        page.powf(2.0 / 3.0).min(page / 2.0)
    }
}

fn motion_controllers(w: &gtk::Widget) -> Vec<gtk::EventControllerMotion> {
    let controllers = w.observe_controllers();
    controllers.iter::<glib::Object>().flatten().filter_map(|c| c.downcast().ok()).collect()
}

/// Lets what follows the tabs move up as soon as one closes. AdwTabBar
/// keeps a closed tab's room until the pointer leaves the tabs, for the next
/// close button to come under it when the others grow: ours keep their
/// width, and the new-tab button only stayed behind. To its tab boxes (they
/// are private) the pointer left, until it moves again.
fn close_gaps(tab_bar: &adw::TabBar) {
    let mut stack = vec![tab_bar.clone().upcast::<gtk::Widget>()];
    while let Some(w) = stack.pop() {
        if w.type_().name() == "AdwTabBox" {
            for motion in motion_controllers(&w) {
                motion.emit_by_name::<()>("leave", &[]);
            }
            continue;
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            child = c.next_sibling();
            stack.push(c);
        }
    }
}

/// Tells a tab that the pointer is on it, or gone: it shows its close button
/// by its own motion controller, not by the PRELIGHT state.
fn point_at(tab: &gtk::Widget, on: bool) {
    if on {
        tab.set_state_flags(gtk::StateFlags::PRELIGHT, false);
    } else {
        tab.unset_state_flags(gtk::StateFlags::PRELIGHT);
    }
    if tab.type_().name() != "AdwTab" {
        return;
    }
    for motion in motion_controllers(tab) {
        if on {
            motion.emit_by_name::<()>("enter", &[&1.0f64, &1.0f64]);
        } else {
            motion.emit_by_name::<()>("leave", &[]);
        }
    }
}

/// `<` and `>` for a tab bar with more tabs than fit: each scrolls most of
/// what is in view further, and is dimmed at its end. They are at either
/// side of the tabs, and gone (the first tab gets the corner) when all fit.
fn tab_scroll_buttons(tab_bar: &adw::TabBar) -> [gtk::Button; 2] {
    let buttons =
        [("go-previous-symbolic", "Scroll Tabs Left"), ("go-next-symbolic", "Scroll Tabs Right")].map(|(icon, tip)| {
            let b = strip_button(icon, tip);
            b.set_visible(false);
            b
        });
    let Some(scrolled) = tab_scroller(tab_bar.upcast_ref()) else { return buttons };
    let adjustment = scrolled.hadjustment();

    let update = {
        let [left, right] = buttons.each_ref().map(|b| b.downgrade());
        move |a: &gtk::Adjustment| {
            let (Some(left), Some(right)) = (left.upgrade(), right.upgrade()) else { return };
            let end = a.upper() - a.page_size();
            let overflows = end - a.lower() > 1.0;
            left.set_visible(overflows);
            right.set_visible(overflows);
            // dimmed, not insensitive: clicks would go through to the title
            // bar, and one click too many at the end maximized the window
            let dim = |b: &gtk::Button, live: bool| b.set_opacity(if live { 1.0 } else { 0.4 });
            dim(&left, a.value() > a.lower() + 1.0);
            dim(&right, a.value() < end - 1.0);
        }
    };
    let u = update.clone();
    adjustment.connect_value_changed(move |a| u(a));
    adjustment.connect_changed(move |a| {
        // it changes while the bar is laid out: not from inside that
        let (a, update) = (a.clone(), update.clone());
        glib::idle_add_local_once(move || update(&a));
    });

    let scroll = TabScroll::new(&scrolled);
    for (button, direction) in buttons.iter().zip([-1.0, 1.0]) {
        let scroll = scroll.clone();
        button.connect_clicked(move |_| scroll.by(direction * scroll.adjustment.page_size() * 0.75));
    }
    buttons
}

/// Adwaita's icon for private windows (in the tab strip and on their
/// blank tabs).
pub(crate) const PRIVATE_ICON: &str = "user-not-tracked-symbolic";

/// The desktop's window buttons, without the app's icon some layouts put
/// next to them (`icon` in gtk-decoration-layout): the tab strip is the
/// title bar, and the icon only took a tab's room.
fn without_window_icon(controls: &[&gtk::WindowControls]) {
    let Some(settings) = gtk::Settings::default() else { return };
    let apply = {
        // (weak: the settings outlive the window)
        let controls: Vec<_> = controls.iter().map(|c| c.downgrade()).collect();
        move |settings: &gtk::Settings| {
            let layout = settings.gtk_decoration_layout().map(|l| l.to_string()).unwrap_or_default();
            let filtered = strip_icon(&layout);
            for c in controls.iter().filter_map(|c| c.upgrade()) {
                c.set_decoration_layout(Some(&filtered));
            }
        }
    };
    apply(&settings);
    let handler = Cell::new(Some(settings.connect_gtk_decoration_layout_notify(apply)));
    controls[0].connect_destroy(move |_| {
        if let Some(id) = handler.take() {
            settings.disconnect(id);
        }
    });
}

/// `icon:minimize,close` → `:minimize,close`.
fn strip_icon(layout: &str) -> String {
    layout
        .split(':')
        .map(|side| side.split(',').filter(|b| b.trim() != "icon").collect::<Vec<_>>().join(","))
        .collect::<Vec<_>>()
        .join(":")
}

/// The badge at the start of a private or Tor window's tab strip: a button
/// the size of the new-tab button, saying what the window is.
pub(crate) fn window_badge(icon: &str, title: &str, text: &str) -> gtk::MenuButton {
    let label = gtk::Label::builder().label(text).wrap(true).max_width_chars(36).xalign(0.0).build();
    let heading = gtk::Label::builder().label(title).css_classes(["heading"]).xalign(0.0).build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    content.append(&heading);
    content.append(&label);
    gtk::MenuButton::builder()
        .icon_name(icon)
        .tooltip_text(title)
        .valign(gtk::Align::Center)
        .margin_start(6)
        .margin_end(2)
        .css_classes(["window-badge"])
        .popover(&gtk::Popover::builder().child(&content).build())
        .build()
}

/// The main menu's zoom row: Zoom, −, the percentage (resets), +.
fn zoom_row() -> (gtk::Box, gtk::Button) {
    let row = gtk::Box::builder().spacing(6).margin_start(12).margin_end(6).build();
    row.append(&gtk::Label::builder().label("Zoom").hexpand(true).xalign(0.0).build());
    let buttons = gtk::Box::builder().css_classes(["linked"]).build();
    let out = gtk::Button::builder()
        .icon_name("list-remove-symbolic")
        .tooltip_text("Zoom Out")
        .action_name("win.zoom-out")
        .css_classes(["flat"])
        .build();
    let label = gtk::Button::builder()
        .label("100%")
        .tooltip_text("Reset Zoom")
        .action_name("win.zoom-reset")
        .width_request(64)
        .css_classes(["flat", "numeric"])
        .build();
    let r#in = gtk::Button::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text("Zoom In")
        .action_name("win.zoom-in")
        .css_classes(["flat"])
        .build();
    buttons.append(&out);
    buttons.append(&label);
    buttons.append(&r#in);
    row.append(&buttons);
    // beside it, as in Chrome
    let fullscreen = gtk::Button::builder()
        .icon_name("view-fullscreen-symbolic")
        .tooltip_text("Full Screen (F11)")
        .action_name("win.fullscreen")
        .css_classes(["flat"])
        .build();
    fullscreen.connect_clicked(|b| {
        if let Some(menu) = b.ancestor(gtk::Popover::static_type()).and_downcast::<gtk::Popover>() {
            menu.popdown();
        }
    });
    row.append(&gtk::Separator::new(gtk::Orientation::Vertical));
    row.append(&fullscreen);
    (row, label)
}

/// Private windows look different (a purple title bar and a label), so the
/// user always knows which kind they are in. Call once.
pub fn style_private_windows() {
    ui::style(
        "window.private toolbarview > .top-bar { background-color: mix(@headerbar_bg_color, #613583, 0.45); }
         window.tor toolbarview > .top-bar { background-color: mix(@headerbar_bg_color, #3d3846, 0.25); background-image: linear-gradient(90deg, alpha(#7d4698, 0.55), alpha(#613583, 0.35)); }
         .strip-button { min-width: 28px; min-height: 28px; padding: 0; margin: 0 3px; border-radius: 99px; \
           background: none; box-shadow: none; } \
         .strip-button image { opacity: 0.75; } \
         .strip-button:hover { background: alpha(currentColor, 0.1); } \
         .strip-button:active { background: alpha(currentColor, 0.18); } \
         .strip-button:hover image { opacity: 1; } \
         .window-badge > button { min-width: 34px; min-height: 34px; padding: 0; }
         .tab-drag-icon { padding: 8px 14px; border-radius: 8px; background: @headerbar_bg_color; color: @headerbar_fg_color; box-shadow: 0 2px 6px alpha(black, 0.35); margin: 8px; }
         entry.not-secure > image:first-child { color: @error_color; }
         tabbar tab { min-width: 200px; }
         tabbar .pinned tab { min-width: 0; }
         popover.tab-hover-card > contents { padding: 0; }
         .tab-hover-picture { border-top: 1px solid alpha(currentColor, 0.1); }
         .find-bar { margin: 6px 14px; padding: 4px; border-radius: 10px; background: @popover_bg_color; color: @popover_fg_color; box-shadow: 0 1px 5px alpha(black, 0.3); }
         .bookmarks-bar button, button.bookmark, popover.pages button { font-weight: normal; }",
    );
    tab_groups::style();
}

/// What the free space around the tabs stands for.
enum Edge {
    Tab(gtk::Widget, adw::TabPage),
    /// The new-tab, a scroll or the search button.
    Button(gtk::Button),
}

/// How far beside a tab its free space reaches: over the gap to the
/// window's edge and between tabs, not into the space to drag the window by.
const EDGE_REACH: f64 = 16.0;

/// Which of the spans (from, to) holds `x`, or is nearest within
/// [`EDGE_REACH`].
fn nearest_span(x: f64, spans: impl Iterator<Item = (f64, f64)>) -> Option<usize> {
    spans
        .map(|(from, to)| (from - x).max(x - to).max(0.0))
        .enumerate()
        .filter(|(_, distance)| *distance <= EDGE_REACH)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// The bar's tabs (AdwTab is private, but has a "page").
fn tabs_in(bar: &adw::TabBar) -> Vec<(gtk::Widget, adw::TabPage)> {
    let mut tabs = Vec::new();
    let mut stack = vec![bar.clone().upcast::<gtk::Widget>()];
    while let Some(w) = stack.pop() {
        if w.type_().name() == "AdwTab" {
            if let Some(page) = w.property::<Option<adw::TabPage>>("page") {
                tabs.push((w, page));
            }
            continue;
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            child = c.next_sibling();
            stack.push(c);
        }
    }
    tabs
}

/// The tab (AdwTab is private, but has a "page") at `x`, `y` in the bar.
fn tab_at(bar: &adw::TabBar, x: f64, y: f64) -> Option<(gtk::Widget, adw::TabPage)> {
    let mut widget = bar.pick(x, y, gtk::PickFlags::DEFAULT);
    while let Some(w) = widget {
        if w.type_().name() == "AdwTab" {
            let page = w.property::<Option<adw::TabPage>>("page")?;
            return Some((w, page));
        }
        if w == *bar.upcast_ref::<gtk::Widget>() {
            return None;
        }
        widget = w.parent();
    }
    None
}

/// The card [`Inner::connect_hover_cards`] shows.
#[derive(Clone)]
struct HoverCard(Rc<HoverCardInner>);

struct HoverCardInner {
    popover: gtk::Popover,
    title: gtk::Label,
    site: gtk::Label,
    picture: gtk::Picture,
    page: RefCell<Option<adw::TabPage>>,
    timer: RefCell<Option<glib::SourceId>>,
}

impl HoverCard {
    /// Before it shows; Chrome's hover cards wait about as long.
    const DELAY: std::time::Duration = std::time::Duration::from_millis(400);
    const WIDTH: i32 = 280;

    fn new(bar: &adw::TabBar) -> Self {
        let title = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .lines(2)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(1)
            .css_classes(["heading"])
            .build();
        let site = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .max_width_chars(1)
            .css_classes(["dim-label", "caption"])
            .build();
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .height_request(Self::WIDTH * 9 / 16)
            .can_shrink(true)
            .css_classes(["tab-hover-picture"])
            .overflow(gtk::Overflow::Hidden)
            .build();
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .margin_start(10)
            .margin_end(10)
            .margin_top(8)
            .margin_bottom(8)
            .build();
        text.append(&title);
        text.append(&site);
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        content.append(&text);
        content.append(&picture);
        // the picture's own size is the thumbnail's: the card stays narrow
        let content = adw::Clamp::builder()
            .maximum_size(Self::WIDTH)
            .tightening_threshold(Self::WIDTH)
            .width_request(Self::WIDTH)
            .child(&content)
            .build();
        let popover = gtk::Popover::builder()
            .child(&content)
            .autohide(false)
            .has_arrow(false)
            .can_focus(false)
            .can_target(false)
            .position(gtk::PositionType::Bottom)
            .css_classes(["tab-hover-card"])
            .build();
        popover.set_parent(bar);
        Self(Rc::new(HoverCardInner {
            popover,
            title,
            site,
            picture,
            page: RefCell::default(),
            timer: RefCell::default(),
        }))
    }

    fn hover(&self, bar: &adw::TabBar, tab: &gtk::Widget, page: &adw::TabPage, view: Option<&WebView>) {
        let inner = &self.0;
        if inner.page.borrow().as_ref() == Some(page) {
            return;
        }
        inner.page.replace(Some(page.clone()));
        let Some(bounds) = tab.compute_bounds(bar) else { return };
        let rect = gtk::gdk::Rectangle::new(
            bounds.x() as i32,
            bounds.y() as i32,
            bounds.width() as i32,
            bounds.height() as i32,
        );
        inner.title.set_label(&page.title());
        let uri = view.map(|v| v.uri().to_string()).unwrap_or_default();
        inner.site.set_label(&site_of(&uri));
        inner.site.set_visible(!uri.is_empty());
        // a tab in front shows the page itself: no picture
        let shown = page.is_selected();
        let thumbnail = if shown { None } else { view.and_then(WebView::thumbnail) };
        inner.picture.set_paintable(thumbnail.as_ref());
        inner.picture.set_visible(thumbnail.is_some());
        inner.popover.set_pointing_to(Some(&rect));
        if inner.popover.is_visible() {
            return;
        }
        if let Some(t) = inner.timer.take() {
            t.remove();
        }
        let weak = Rc::downgrade(inner);
        let id = glib::timeout_add_local_once(Self::DELAY, move || {
            if let Some(inner) = weak.upgrade() {
                inner.timer.take();
                // (the window may have closed meanwhile: GTK crashes then)
                let there = inner.popover.parent().is_some_and(|bar| bar.is_mapped());
                if there && inner.page.borrow().is_some() {
                    inner.popover.popup();
                }
            }
        });
        inner.timer.replace(Some(id));
    }

    fn hide(&self) {
        let inner = &self.0;
        if let Some(t) = inner.timer.take() {
            t.remove();
        }
        inner.page.replace(None);
        inner.popover.popdown();
    }
}

/// What a hover card shows of an address: the host, or the address itself
/// for one without (about:, file:).
fn site_of(uri: &str) -> String {
    glib::Uri::parse(uri, glib::UriFlags::NONE)
        .ok()
        .and_then(|u| u.host())
        .map(|h| h.trim_start_matches("www.").to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| uri.to_string())
}

impl Inner {
    fn connect(self: &Rc<Self>, app: &adw::Application) {
        self.connect_tab_drag();
        let card = self.connect_hover_cards();
        self.connect_edge_clicks(card);
        self.connect_address_drop();
        self.connect_tab_actions(app);
        self.connect_page_actions(app);
        self.connect_tor_actions(app);
        self.connect_browser_actions(app);
        let bar_action = self.connect_bookmarks(app);
        self.connect_extensions(app);
        self.connect_banners();
        self.follow_bookmarks(&bar_action);
        self.connect_page_buttons(app);
        self.connect_navigation();
        self.connect_address();
        self.connect_tab_menu();
        self.connect_mouse_buttons();
        self.connect_fullscreen();
        self.connect_tab_changes();
        self.connect_reports(app);
        self.connect_tab_in_front();
        self.connect_closing();
    }

    /// Tabs, and finding in the page.
    fn connect_tab_actions(self: &Rc<Self>, app: &adw::Application) {
        let w = &self.window;
        let this = Rc::downgrade(self);
        let with = move |f: fn(&Rc<Inner>)| {
            let this = this.clone();
            move || {
                if let Some(this) = this.upgrade() {
                    f(&this)
                }
            }
        };
        ui::action(
            app,
            w,
            "win",
            "new-tab",
            &["<Control>t"],
            with(|s| {
                let s = s.tab_window();
                s.add_tab(&s.new_tab_address(), true);
                s.focus_address();
                s.window.present();
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "close-tab",
            &["<Control>w"],
            with(|s| {
                if let Some(page) = s.tab_view.selected_page() {
                    s.tab_view.close_page(&page);
                }
            }),
        );
        ui::action(app, w, "win", "close-window", &["<Control><Shift>w"], with(|s| s.window.close()));
        ui::action(app, w, "win", "search-tabs", &["<Control><Shift>a"], with(|s| s.search_tabs()));
        ui::action(app, w, "win", "reopen-tab", &["<Control><Shift>t"], with(|s| s.reopen_closed()));
        ui::action(
            app,
            w,
            "win",
            "find",
            &["<Control>f"],
            with(|s| {
                if let Some(v) = s.current() {
                    s.find.open(&v);
                }
            }),
        );
        for (name, keys, forward) in
            [("find-next", ["<Control>g", "F3"], true), ("find-previous", ["<Control><Shift>g", "<Shift>F3"], false)]
        {
            let this = Rc::downgrade(self);
            ui::action(app, w, "win", name, &keys, move || {
                if let Some(this) = this.upgrade()
                    && let Some(v) = this.current()
                {
                    this.find.again(&v, forward);
                }
            });
        }
    }

    /// The page, downloads and history.
    fn connect_page_actions(self: &Rc<Self>, app: &adw::Application) {
        let w = &self.window;
        let this = Rc::downgrade(self);
        let with = move |f: fn(&Rc<Inner>)| {
            let this = this.clone();
            move || {
                if let Some(this) = this.upgrade() {
                    f(&this)
                }
            }
        };
        ui::action(
            app,
            w,
            "win",
            "cast",
            &[],
            with(|s| {
                if let Some(v) = s.current()
                    && !v.open_cast()
                {
                    crate::cast::unavailable(&v);
                }
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "print",
            &["<Control>p"],
            with(|s| {
                if let Some(v) = s.current() {
                    crate::print::print(s.window.upcast_ref(), &v, "");
                }
            }),
        );
        // as Chrome's: Shift+Esc
        ui::action(app, w, "win", "task-manager", &["<Shift>Escape"], with(|s| crate::task_manager::show(&s.window)));
        // the page, or the video on it (SplashOS Downloads)
        ui::action(
            app,
            w,
            "win",
            "save-page",
            &["<Control>s"],
            with(|s| {
                if let Some(v) = s.current() {
                    downloads::save_page(s.window.upcast_ref(), &v)
                }
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "zoom-in",
            &["<Control>plus", "<Control>equal", "<Control>KP_Add"],
            with(|s| s.zoom(Some(true))),
        );
        ui::action(
            app,
            w,
            "win",
            "zoom-out",
            &["<Control>minus", "<Control>KP_Subtract"],
            with(|s| s.zoom(Some(false))),
        );
        ui::action(app, w, "win", "zoom-reset", &["<Control>0", "<Control>KP_0"], with(|s| s.zoom(None)));
        ui::action(
            app,
            w,
            "win",
            "downloads",
            &["<Control>j", "<Control><Shift>y"],
            with(|s| downloads::show_manager(s.window.upcast_ref())),
        );
        ui::action(
            app,
            w,
            "win",
            "history",
            &["<Control>h"],
            with(|s| {
                let this = Rc::downgrade(s);
                let open: Rc<dyn Fn(&str)> = Rc::new(move |url| {
                    if let Some(this) = this.upgrade() {
                        this.open_here(url);
                    }
                });
                history::show(&s.window, open);
            }),
        );
    }

    /// New circuits, in Tor windows.
    fn connect_tor_actions(self: &Rc<Self>, app: &adw::Application) {
        let w = &self.window;
        let this = Rc::downgrade(self);
        let with = move |f: fn(&Rc<Inner>)| {
            let this = this.clone();
            move || {
                if let Some(this) = this.upgrade() {
                    f(&this)
                }
            }
        };
        // Tor windows: new circuits, then the page again over them
        if self.session == Session::Tor {
            ui::action(app, w, "win", "new-site-circuit", &["<Control><Shift>l"], with(|s| s.new_site_circuit()));
            if let Some(button) = &self.circuit {
                let this = Rc::downgrade(self);
                button.connect_clicked(move |button| {
                    let Some(this) = this.upgrade() else { return };
                    let Some(view) = this.current() else { return };
                    let t = Rc::downgrade(&this);
                    let new_circuit: Rc<dyn Fn()> = Rc::new(move || {
                        if let Some(t) = t.upgrade() {
                            t.new_site_circuit();
                        }
                    });
                    crate::tor_page::show_circuit(button, &view, new_circuit);
                });
            }
            ui::action(
                app,
                w,
                "win",
                "new-tor-circuits",
                &[],
                with(|s| {
                    let this = Rc::downgrade(s);
                    surf_engine::new_tor_circuits(move |ok| {
                        log::info!("new Tor circuits: {}", if ok { "yes" } else { "Tor refused" });
                        if let (true, Some(v)) = (ok, this.upgrade().and_then(|t| t.current())) {
                            v.reload();
                        }
                    });
                }),
            );
        }
    }

    /// Settings, moving through the tab's pages, developer tools.
    fn connect_browser_actions(self: &Rc<Self>, app: &adw::Application) {
        let w = &self.window;
        let this = Rc::downgrade(self);
        let with = move |f: fn(&Rc<Inner>)| {
            let this = this.clone();
            move || {
                if let Some(this) = this.upgrade() {
                    f(&this)
                }
            }
        };
        // the browser's settings are a page of SplashOS Settings; elsewhere
        // a dialog of its own
        ui::action(
            app,
            w,
            "win",
            "settings",
            &["<Control>comma"],
            // (another profile's settings are in its own file: Surf's dialog)
            with(|s| match crate::on_splashos() && crate::profiles::current().is_none() {
                true => prefs::open_in_settings(),
                false => crate::settings_dialog::show(&s.window, &s.prefs),
            }),
        );
        ui::action(app, w, "win", "shortcuts", &["<Control>question"], with(|s| crate::shortcuts::show(&s.window)));
        ui::action(app, w, "win", "focus-address", &["<Control>l", "F6"], with(|s| s.focus_address()));
        // the page's video in a small window of its own (Alt+P, as the
        // Google Picture-in-Picture extension in Chrome)
        ui::action(
            app,
            w,
            "win",
            "picture-in-picture",
            &["<Alt>p"],
            with(|s| {
                if let Some(v) = s.current() {
                    v.toggle_picture_in_picture(None);
                }
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "reload",
            &["<Control>r", "F5"],
            with(|s| {
                if let Some(v) = s.current() {
                    v.reload()
                }
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "hard-reload",
            &["<Control><Shift>r", "<Shift>F5", "<Control>F5"],
            with(|s| {
                if let Some(v) = s.current() {
                    v.reload_ignore_cache()
                }
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "empty-cache-reload",
            &[],
            with(|s| {
                if let Some(v) = s.current() {
                    v.empty_cache_and_reload()
                }
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "back",
            &["<Alt>Left"],
            with(|s| {
                if let Some(v) = s.current() {
                    v.go_back()
                }
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "forward",
            &["<Alt>Right"],
            with(|s| {
                if let Some(v) = s.current() {
                    v.go_forward()
                }
            }),
        );

        ui::action(app, w, "win", "fullscreen", &["F11"], with(|s| s.toggle_fullscreen()));
        ui::action(app, w, "win", "bookmark-page", &["<Control>d"], with(|s| s.bookmark_current()));
        ui::action(
            app,
            w,
            "win",
            "devtools",
            &["F12", "<Control><Shift>i"],
            with(|s| s.devtools(devtools::Open::Toggle)),
        );
        ui::action(
            app,
            w,
            "win",
            "devtools-console",
            &["<Control><Shift>j"],
            with(|s| s.devtools(devtools::Open::Console)),
        );
        ui::action(app, w, "win", "devtools-pick", &["<Control><Shift>c"], with(|s| s.devtools(devtools::Open::Pick)));
    }

    /// The bookmarks bar and manager. The action that shows the bar.
    fn connect_bookmarks(self: &Rc<Self>, app: &adw::Application) -> gio::SimpleAction {
        let w = &self.window;
        let store = bookmarks::store();
        let bar_action = gio::SimpleAction::new_stateful("bookmarks-bar", None, &store.bar_visible().to_variant());
        bar_action.connect_activate(|a, _| {
            let on = !a.state().and_then(|s| s.get::<bool>()).unwrap_or(false);
            bookmarks::store().set_bar_visible(on);
        });
        w.add_action(&bar_action);
        app.set_accels_for_action("win.bookmarks-bar", &["<Control><Shift>b"]);
        let open_bookmark = gio::SimpleAction::new("open-bookmark", Some(glib::VariantTy::STRING));
        let this = Rc::downgrade(self);
        open_bookmark.connect_activate(move |_, url| {
            if let (Some(this), Some(url)) = (this.upgrade(), url.and_then(|u| u.get::<String>())) {
                this.open_target(&url, Target::Here);
            }
        });
        w.add_action(&open_bookmark);
        let this = Rc::downgrade(self);
        let open: bookmarks::Open = Rc::new(move |url, target| {
            if let Some(this) = this.upgrade() {
                this.open_target(url, target);
            }
        });
        self.toolbar.add_top_bar(&bookmarks::bar(open.clone(), self.private));
        let (window, private) = (w.downgrade(), self.private);
        ui::action(app, w, "win", "bookmarks", &["<Control><Shift>o"], move || {
            if let Some(window) = window.upgrade() {
                crate::bookmarks_manager::show(&window, open.clone(), private);
            }
        });
        bar_action
    }

    /// The extensions' buttons, and what is not in private windows.
    fn connect_extensions(self: &Rc<Self>, app: &adw::Application) {
        let w = &self.window;
        let this = Rc::downgrade(self);
        let with = move |f: fn(&Rc<Inner>)| {
            let this = this.clone();
            move || {
                if let Some(this) = this.upgrade() {
                    f(&this)
                }
            }
        };
        // extensions: toolbar buttons (in private windows of those allowed
        // there), the Extensions dialog, and the restart banner
        let this = Rc::downgrade(self);
        let open_tab: Rc<dyn Fn(&str)> = Rc::new(move |url| {
            if let Some(this) = this.upgrade() {
                if this.private {
                    crate::extension_host::open_in_normal_window(url);
                } else {
                    this.add_tab(url, true);
                }
            }
        });
        let this = Rc::downgrade(self);
        let manage: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(this) = this.upgrade() {
                this.show_extensions();
            }
        });
        if self.session != Session::Tor {
            let this = Rc::downgrade(self);
            extensions::set_current_tab_source(self.window.upcast_ref(), move || {
                this.upgrade().and_then(|t| t.current())
            });
            let buttons = extensions::toolbar(open_tab, manage.clone(), self.private);
            buttons.insert_before(&self.nav, Some(&self.menu_button));
        }
        if !self.private {
            ui::action(app, w, "win", "extensions", &[], move || manage());
            ui::action(
                app,
                w,
                "win",
                "install-app",
                &[],
                with(|s| {
                    let Some(view) = s.current().filter(|v| v.uri().starts_with("http")) else { return };
                    let w = s.window.downgrade();
                    web_apps::ask_install(&view, move |app| {
                        if let Some(w) = w.upgrade() {
                            let _ = WidgetExt::activate_action(&w, "app.open-web-app", Some(&app.id.to_variant()));
                        }
                    });
                }),
            );
            let (window, this) = (self.window.downgrade(), Rc::downgrade(self));
            ui::action(app, w, "win", "passwords", &[], move || {
                if let Some(window) = window.upgrade() {
                    let this = this.clone();
                    let open: Rc<dyn Fn(&str)> = Rc::new(move |url| {
                        if let Some(this) = this.upgrade() {
                            this.add_tab(url, true);
                        }
                    });
                    crate::passwords::show(&window, open);
                }
            });
            let window = self.window.downgrade();
            ui::action(app, w, "win", "forms", &[], move || {
                if let Some(window) = window.upgrade() {
                    crate::forms::show(&window);
                }
            });
            let window = self.window.downgrade();
            ui::action(app, w, "win", "clear-data", &["<Control><Shift>Delete"], move || {
                if let Some(window) = window.upgrade() {
                    crate::clear_data::show(&window);
                }
            });
            let window = self.window.downgrade();
            ui::action(app, w, "win", "import", &[], move || {
                if let Some(window) = window.upgrade() {
                    crate::import::show(window.upcast_ref(), false);
                }
            });
        }
    }

    /// The banners above the page.
    fn connect_banners(self: &Rc<Self>) {
        let banner = adw::Banner::builder()
            .title("Restart the browser to finish changing extensions")
            .button_label("Restart")
            .action_name(extensions::RESTART_ACTION)
            .revealed(extensions::restart_needed())
            .build();
        self.toolbar.add_top_bar(&ui::closable(&banner, extensions::restart_later));
        extensions::connect_changed(glib::clone!(
            #[weak]
            banner,
            move || banner.set_revealed(extensions::restart_needed())
        ));
        // the graphics card could not draw pages for us: CPU frames, for the
        // pages open now after a restart
        let gpu = adw::Banner::builder()
            .title("Pages could not be shown with the graphics card. Restart Surf to show them another way")
            .button_label("Restart")
            .action_name(extensions::RESTART_ACTION)
            .build();
        GPU_BANNERS.with_borrow_mut(|all| {
            all.retain(|b| b.upgrade().is_some());
            all.push(gpu.downgrade());
        });
        self.toolbar.add_top_bar(&ui::closable(&gpu, || {
            let all: Vec<_> = GPU_BANNERS.with_borrow(|all| all.iter().filter_map(|b| b.upgrade()).collect());
            all.iter().for_each(|b| b.set_revealed(false));
        }));
        surf_engine::connect_gpu_frames_failed(glib::clone!(
            #[weak]
            gpu,
            move |failed| gpu.set_revealed(failed)
        ));
        if !self.private {
            self.toolbar.add_top_bar(&ui::closable(&crate::update::banner(), crate::update::close));
        }
        // after a crash: the tabs that were open
        if !self.private && session::crashed() {
            let banner = adw::Banner::builder()
                .title("Surf did not close properly last time")
                .button_label("Restore Tabs")
                .revealed(true)
                .build();
            self.toolbar.add_top_bar(&ui::closable(&banner, session::decline));
            let this = Rc::downgrade(self);
            banner.connect_button_clicked(move |banner| {
                banner.set_revealed(false);
                let Some(this) = this.upgrade() else { return };
                let fresh = this.is_fresh();
                if session::restore() && fresh {
                    this.window.close();
                }
            });
            let b = banner.downgrade();
            session::connect_restored(move || {
                if let Some(b) = b.upgrade() {
                    b.set_revealed(false);
                }
            });
        }
        let widevine = adw::Banner::builder()
            .title("Protected video is ready to play after a restart")
            .button_label("Restart")
            .action_name(extensions::RESTART_ACTION)
            .revealed(widevine::restart_needed())
            .build();
        self.toolbar.add_top_bar(&ui::closable(&widevine, widevine::restart_later));
        widevine::connect_changed(glib::clone!(
            #[weak]
            widevine,
            move || widevine.set_revealed(widevine::restart_needed())
        ));
    }

    /// Every window follows the shared list
    fn follow_bookmarks(self: &Rc<Self>, bar_action: &gio::SimpleAction) {
        let this = Rc::downgrade(self);
        let bar = bar_action.clone();
        bookmarks::store().connect_changed(move || {
            let Some(this) = this.upgrade() else { return };
            this.bookmarks_stale.set(true);
            bar.set_state(&bookmarks::store().bar_visible().to_variant());
            this.sync_star();
        });
    }

    /// The buttons at the ends of the address bar.
    fn connect_page_buttons(self: &Rc<Self>, app: &adw::Application) {
        let w = &self.window;
        let (current, open) = (Rc::downgrade(self), Rc::downgrade(self));
        let this = Rc::downgrade(self);
        let translate = crate::translate::button(move || this.upgrade().and_then(|t| t.current()));
        if let Some(address) = self.shield.parent().and_downcast::<gtk::Box>() {
            translate.insert_before(&address, Some(&self.shield));
        }
        let t = translate.downgrade();
        ui::action(app, w, "win", "translate", &[], move || {
            if let Some(t) = t.upgrade() {
                crate::translate::open(&t);
            }
        });
        self.translate.replace(Some(translate));
        let this = Rc::downgrade(self);
        let reader = crate::reader::button(move || this.upgrade().and_then(|t| t.current()));
        if let Some(address) = self.shield.parent().and_downcast::<gtk::Box>() {
            reader.insert_before(&address, Some(&self.shield));
        }
        ui::action(app, w, "win", "reader", &["<Control><Alt>r"], {
            let this = Rc::downgrade(self);
            move || {
                if let Some(view) = this.upgrade().and_then(|t| t.current()) {
                    crate::reader::toggle(&view);
                }
            }
        });
        self.reader.replace(Some(reader));
        crate::shields::attach(
            &self.shield,
            &self.prefs,
            !self.private,
            move || current.upgrade().and_then(|s| s.current()),
            move |url| {
                if let Some(s) = open.upgrade() {
                    s.add_tab(url, true);
                }
            },
        );
        let this = Rc::downgrade(self);
        self.entry.connect_icon_release(move |entry, pos| {
            let Some(this) = this.upgrade() else { return };
            match pos {
                gtk::EntryIconPosition::Secondary => this.bookmark_current(),
                _ => {
                    if let Some(view) = this.current() {
                        site_info::show(entry, entry.icon_area(gtk::EntryIconPosition::Primary), &view);
                    }
                }
            }
        });
    }

    /// Back, forward and reload.
    fn connect_navigation(self: &Rc<Self>) {
        self.back.set_action_name(Some("win.back"));
        self.forward.set_action_name(Some("win.forward"));
        self.back_menu(&self.back, true);
        self.back_menu(&self.forward, false);
        let this = Rc::downgrade(self);
        // right click: the ways to reload, as Chrome has them
        let click = gtk::GestureClick::builder().button(3).build();
        click.connect_pressed(|g, _, x, y| {
            g.set_state(gtk::EventSequenceState::Claimed);
            let Some(button) = g.widget() else { return };
            let model = gio::Menu::new();
            model.append(Some("Reload"), Some("win.reload"));
            model.append(Some("Hard Reload"), Some("win.hard-reload"));
            model.append(Some("Empty Cache and Hard Reload"), Some("win.empty-cache-reload"));
            ui::popup_at(&gtk::PopoverMenu::from_model(Some(&model)), &button, x, y);
        });
        self.reload.add_controller(click);
        self.reload.connect_clicked(move |_| {
            let Some(view) = this.upgrade().and_then(|s| s.current()) else { return };
            if view.is_loading() { view.stop_loading() } else { view.reload() }
        });
    }

    /// Suggestions, and going to what was typed.
    fn connect_address(self: &Rc<Self>) {
        let this = Rc::downgrade(self);
        let go: Rc<dyn Fn(&str)> = Rc::new(move |url| {
            if let Some(this) = this.upgrade() {
                this.open_here(url);
            }
        });
        let this = Rc::downgrade(self);
        let page = move || this.upgrade().and_then(|t| t.current()).map(|v| address_of(&v));
        let suggestions = omnibox::attach(&self.entry, &self.layer, self.prefs.clone(), self.private, go, page);
        self.suggestions.replace(Some(suggestions));
        let name = self.log_name();
        self.layer.add_weak_ref_notify_local(move || log::info!("{name}: freed"));
        let this = Rc::downgrade(self);
        self.entry.connect_activate(move |entry| {
            let Some(this) = this.upgrade() else { return };
            let Some(uri) = address::to_uri(&entry.text(), &this.prefs.search_template()) else { return };
            // Chrome's extensions page is the Extensions dialog here
            if is_extensions_page(&uri) {
                entry.set_text(&this.current().map(|v| v.uri().to_string()).unwrap_or_default());
                if !this.private {
                    this.show_extensions();
                }
                return;
            }
            match this.current() {
                Some(view) => {
                    view.load_uri(&uri);
                    view.grab_focus();
                }
                None => {
                    this.add_tab(&uri, true);
                }
            }
        });
    }

    /// The mouse's back and forward buttons, anywhere in the window: when
    /// let go. (Not a gesture: GTK cancels one here between the press and
    /// the release about every other time.)
    fn connect_mouse_buttons(self: &Rc<Self>) {
        let buttons = gtk::EventControllerLegacy::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let this = Rc::downgrade(self);
        buttons.connect_event(move |_, event| {
            let Some(button @ (8 | 9)) = event.downcast_ref::<gtk::gdk::ButtonEvent>().map(|e| e.button()) else {
                return glib::Propagation::Proceed;
            };
            if event.event_type() == gtk::gdk::EventType::ButtonRelease
                && let Some(view) = this.upgrade().and_then(|t| t.current())
            {
                if button == 8 {
                    view.go_back();
                } else {
                    view.go_forward();
                }
            }
            glib::Propagation::Stop
        });
        self.window.add_controller(buttons);
    }

    /// Leaving fullscreen, and its pill and bars.
    fn connect_fullscreen(self: &Rc<Self>) {
        // Esc leaves a page's fullscreen (as in Chrome, before the page sees it)
        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let this = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            let view = this.upgrade().and_then(|t| t.current()).filter(|v| v.is_fullscreen());
            match (key, view) {
                (gtk::gdk::Key::Escape, Some(view)) => {
                    view.exit_fullscreen();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.window.add_controller(keys);

        // the pill's button, and the pointer at the top brings the pill back
        let this = Rc::downgrade(self);
        self.fullscreen_pill.connect_exit(move || {
            let Some(this) = this.upgrade() else { return };
            match this.current().filter(|v| v.is_fullscreen()) {
                Some(view) => view.exit_fullscreen(),
                None => this.window.unfullscreen(),
            }
        });
        // the bars shown for the address bar go when the page has the focus
        let this = Rc::downgrade(self);
        self.window.connect_focus_widget_notify(move |w| {
            let Some(this) = this.upgrade().filter(|t| t.browser_fullscreen.get()) else { return };
            let on_page = gtk::prelude::GtkWindowExt::focus(w).is_some_and(|f| f.is_ancestor(&this.tab_view));
            if on_page && this.toolbar.reveals_top_bars() {
                this.reveal_bars(false);
            }
        });
        let motion = gtk::EventControllerMotion::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let (pill, toolbar) = (Rc::downgrade(&self.fullscreen_pill), self.toolbar.downgrade());
        motion.connect_motion(move |_, _, y| {
            // (not over the address bar)
            if let (Some(pill), Some(toolbar)) = (pill.upgrade(), toolbar.upgrade())
                && !toolbar.reveals_top_bars()
            {
                pill.pointer(y);
            }
        });
        self.window.add_controller(motion);

        // leaving fullscreen some other way (window manager, tab switch)
        // ends the page's fullscreen too
        let this = Rc::downgrade(self);
        self.window.connect_fullscreened_notify(move |w| {
            let Some(this) = this.upgrade() else { return };
            if w.is_fullscreen() {
                if let Some(view) = this.current().filter(|v| v.is_fullscreen()) {
                    this.page_fills_window(&view);
                } else {
                    // F11, the menu, an extension or the window manager
                    this.browser_fullscreen.set(true);
                    this.browser_fills_window();
                }
                return;
            }
            this.browser_fullscreen.set(false);
            this.fullscreen_pill.leave();
            this.reveal_bars(true);
            let views: Vec<WebView> = this.tabs.borrow().iter().map(|t| t.view.clone()).collect();
            for v in views.iter().filter(|v| v.is_fullscreen()) {
                v.exit_fullscreen();
            }
        });
    }

    /// What follows from another tab in front.
    fn connect_tab_changes(self: &Rc<Self>) {
        // the order tabs were used in
        let this = Rc::downgrade(self);
        self.tab_view.connect_selected_page_notify(move |tv| {
            let (Some(this), Some(page)) = (this.upgrade(), tv.selected_page()) else { return };
            let has = |tv: &adw::TabView, p: &adw::TabPage| (0..tv.n_pages()).any(|i| tv.nth_page(i) == *p);
            let mut used = this.used_tabs.borrow_mut();
            // (not tabs dragged to another window)
            used.retain(|p| *p != page && (has(tv, p) || has(&this.parking, p)));
            used.push(page);
        });

        let this = Rc::downgrade(self);
        self.tab_view.connect_selected_page_notify(move |_| {
            let Some(this) = this.upgrade() else { return };
            let views: Vec<WebView> = this.tabs.borrow().iter().map(|t| t.view.clone()).collect();
            let current = this.current();
            for v in views.iter().filter(|v| v.is_fullscreen() && Some(*v) != current.as_ref()) {
                v.exit_fullscreen();
            }
        });

        // the side panel follows the tab in front (a panel per tab, or one
        // opened for a single tab)
        let this = Rc::downgrade(self);
        self.tab_view.connect_selected_page_notify(move |_| {
            if let Some(this) = this.upgrade() {
                this.side_panel.refresh(this.current().as_ref());
            }
        });
        let this = Rc::downgrade(self);
        self.side_panel.close_button.connect_clicked(move |_| {
            if let Some(this) = this.upgrade() {
                this.side_panel.close();
            }
        });
    }

    /// What extensions and the log are told of the window.
    fn connect_reports(self: &Rc<Self>, app: &adw::Application) {
        // the tab in front in the window last used is the extensions' active tab
        let this = Rc::downgrade(self);
        self.window.connect_is_active_notify(move |w| {
            let Some(this) = this.upgrade() else { return };
            if let Some(view) = this.current().filter(|_| w.is_active()) {
                view.set_active_for_extensions();
            }
            this.report_to_extensions();
            crate::extensions::refresh_actions(None);
            if w.is_active() && this.session != Session::Tor {
                crate::extensions::sync_shortcuts(w.upcast_ref());
            }
        });
        // what extensions see of the window (chrome.windows, tab order)
        let this = Rc::downgrade(self);
        let report = move || {
            if let Some(this) = this.upgrade() {
                this.report_to_extensions();
            }
        };
        let r = report.clone();
        self.tab_view.connect_page_attached(move |_, _, _| r());
        // a tab dragged in from another window, or out into a new one
        let this = Rc::downgrade(self);
        self.tab_view.connect_page_attached(move |_, page, _| {
            if let Some(this) = this.upgrade() {
                this.adopt(page);
            }
        });
        let this = Rc::downgrade(self);
        self.tab_view.connect_page_detached(move |view, _, _| {
            if let Some(this) = this.upgrade() {
                log::info!(
                    "{}: page detached, {} left in view, {} tabs",
                    this.log_name(),
                    view.n_pages(),
                    this.tabs.borrow().len()
                );
            }
        });
        crate::profiles_ui::name_window(self.window.upcast_ref());
        // what the compositor does with the window (minimized, hidden...)
        let this = Rc::downgrade(self);
        self.window.connect_realize(move |w| {
            let Some(toplevel) = w.surface().and_downcast::<gtk::gdk::Toplevel>() else { return };
            let this = this.clone();
            toplevel.connect_state_notify(move |t| {
                if let Some(this) = this.upgrade() {
                    log::info!("{}: state {:?}", this.log_name(), t.state());
                }
            });
        });
        for (signal, what) in [("map", "shown"), ("unmap", "hidden")] {
            let this = Rc::downgrade(self);
            self.window.connect_local(signal, false, move |_| {
                if let Some(this) = this.upgrade() {
                    log::info!("{}: {what}", this.log_name());
                }
                None
            });
        }
        // gtk_window_destroy() only hides the window and takes it from the
        // app: "destroy" waits for the last reference, which the app's
        // window list holds. Leaving the app is the window closing.
        let (this, window, key) = (Rc::downgrade(self), self.window.downgrade(), self.ext_key.clone());
        let handler = Rc::new(RefCell::new(None));
        let h = handler.clone();
        *handler.borrow_mut() = Some(app.connect_window_removed(move |app, removed| {
            if window.upgrade().is_some_and(|w| removed == w.upcast_ref::<gtk::Window>()) {
                if let Some(this) = this.upgrade() {
                    log::info!("{}: window closed ({} tabs)", this.log_name(), this.tabs.borrow().len());
                }
                crate::extension_host::unregister(&key);
                if let Some(id) = h.borrow_mut().take() {
                    app.disconnect(id);
                }
            }
        }));
        let r = report.clone();
        self.tab_view.connect_page_detached(move |_, _, _| r());
        let r = report.clone();
        self.tab_view.connect_page_reordered(move |_, _, _| r());
        let r = report.clone();
        self.tab_view.connect_n_pinned_pages_notify(move |_| r());
        for property in ["default-width", "default-height", "maximized", "fullscreened"] {
            let r = report.clone();
            self.window.connect_notify_local(Some(property), move |_, _| r());
        }
    }

    /// The sound button on tabs, and showing the tab in front.
    fn connect_tab_in_front(self: &Rc<Self>) {
        let this = Rc::downgrade(self);
        self.tab_view.connect_indicator_activated(move |_, page| {
            if let Some(view) = this.upgrade().and_then(|t| t.tab_for_page(page)) {
                view.set_muted(!view.muted());
            }
        });

        let this = Rc::downgrade(self);
        self.tab_view.connect_selected_page_notify(move |_| {
            if let Some(this) = this.upgrade() {
                this.find.hide(false);
                // the page has the focus first, so the address bar shows
                // its address
                if let Some(view) = this.current() {
                    view.grab_focus();
                    if this.window.is_active() {
                        view.set_active_for_extensions();
                    }
                }
                this.sync_header();
                this.report_to_extensions();
                crate::extensions::refresh_actions(None);
            }
        });
    }

    /// Closing tabs and the window.
    fn connect_closing(self: &Rc<Self>) {
        let this = Rc::downgrade(self);
        self.tab_view.connect_close_page(move |_, page| {
            let Some(this) = this.upgrade() else { return glib::Propagation::Proceed };
            match this.tab_for_page(page) {
                // Finished in on_view_closed once CEF has closed the browser.
                Some(view) => {
                    log::info!("{}: closing a tab ({})", this.log_name(), view.uri());
                    this.user_closed.borrow_mut().push(view.clone());
                    if ENDING.get() {
                        view.close()
                    } else {
                        view.try_close()
                    }
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            }
        });

        let this = Rc::downgrade(self);
        self.window.connect_close_request(move |_| {
            let Some(this) = this.upgrade() else { return glib::Propagation::Proceed };
            log::info!("{}: asked to close ({} tabs)", this.log_name(), this.tabs.borrow().len());
            if this.tabs.borrow().is_empty() {
                return glib::Propagation::Proceed;
            }
            if !this.private && !this.closing.get() {
                // with this window in it, for when it is the last one
                session::save();
            }
            *this.closing_tabs.borrow_mut() = this.saved();
            this.closing.set(true);
            this.expand_all();
            let pages: Vec<adw::TabPage> = (0..this.tab_view.n_pages()).map(|i| this.tab_view.nth_page(i)).collect();
            for page in pages {
                this.tab_view.close_page(&page);
            }
            glib::Propagation::Stop
        });
    }

    /// `page` arrived in this window: if it was another window's tab (the
    /// user dragged it here), the tab and its handlers move along. A window
    /// left without tabs closes.
    fn adopt(self: &Rc<Self>, page: &adw::TabPage) {
        if self.tabs.borrow().iter().any(|t| &t.page == page) {
            return;
        }
        let source = ALL_WINDOWS.with_borrow(|l| {
            l.iter()
                .filter_map(Weak::upgrade)
                .find(|w| !Rc::ptr_eq(w, self) && w.tabs.borrow().iter().any(|t| &t.page == page))
        });
        let Some(source) = source else {
            log::debug!("{}: new page (not from another window)", self.log_name());
            return;
        };
        log::info!("{}: tab arrives from {}", self.log_name(), source.log_name());
        let mut tab = {
            let mut tabs = source.tabs.borrow_mut();
            let Some(i) = tabs.iter().position(|t| &t.page == page) else { return };
            tabs.remove(i)
        };
        let was_grouped = tab.group.take().is_some();
        *tab.owner.borrow_mut() = Rc::downgrade(self);
        let view = tab.view.clone();
        self.tabs.borrow_mut().push(tab);
        self.sync_header_if(&view);
        self.report_to_extensions();
        if source.tabs.borrow().is_empty() {
            log::info!("{}: its last tab left, closing it", source.log_name());
            // its last tab left: the window goes (after the drop finished)
            let window = source.window.clone();
            glib::idle_add_local_once(move || window.destroy());
        } else {
            if was_grouped {
                source.groups_changed();
            }
            source.report_to_extensions();
        }
    }

    /// Dragging tabs between windows. libadwaita reorders tabs within the
    /// bar, but its drag out of the bar misbehaves on KWin: the press it
    /// gives up moves the window (AdwToolbarView makes the bar a window
    /// handle), the data it offers (application/x-rootwindow-drop) is taken
    /// by file managers as a file to save, and a window's only tab can't
    /// leave. So once a tab leaves the bar, we take the press (which stops
    /// libadwaita and the window handle) and run our own drag, offering
    /// only a type of our own: our windows take it, other apps see nothing.
    /// An address dropped on the tab strip (a bookmark from the bar) opens
    /// in a new tab.
    fn connect_address_drop(self: &Rc<Self>) {
        let Some(strip) = self.tab_bar.parent() else { return };
        let target = gtk::DropTarget::new(String::static_type(), gtk::gdk::DragAction::COPY);
        let this = Rc::downgrade(self);
        target.connect_drop(move |_, value, _, _| {
            let (Some(this), Ok(url)) = (this.upgrade(), value.get::<String>()) else { return false };
            let url = url.trim();
            if !(url.contains("://") || url.starts_with("about:")) {
                return false;
            }
            this.add_tab(url, true);
            true
        });
        strip.add_controller(target);
    }

    /// Hovering a tab shows a card: its title, its site and a picture of
    /// the page as it was last shown (none for a tab never shown). It comes
    /// after a moment, at once while moving from tab to tab.
    fn connect_hover_cards(self: &Rc<Self>) -> HoverCard {
        let card = HoverCard::new(&self.tab_bar);
        let press = gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
        let c = card.clone();
        press.connect_pressed(move |_, _, _, _| c.hide());
        self.tab_bar.add_controller(press);
        card
    }

    /// The card for `tab`, or none for an empty one.
    fn show_card(&self, card: &HoverCard, tab: &gtk::Widget, page: &adw::TabPage) {
        // the card says what AdwTab's tooltip would
        tab.set_has_tooltip(false);
        let view = self.tab_for_page(page);
        // an empty tab has nothing to show
        let uri = view.as_ref().map(|v| v.uri().to_string()).unwrap_or_default();
        if uri.is_empty() || uri == "about:blank" {
            card.hide();
            return;
        }
        card.hover(&self.tab_bar, tab, page, view.as_ref());
    }

    /// What the free space around the tabs at `x`, `y` (window coordinates)
    /// stands for: the tab or new-tab button below it, or the nearest one
    /// beside it. None where a tab or button is itself under the pointer.
    fn edge_target(&self, x: f64, y: f64) -> Option<Edge> {
        let window = self.window.upcast_ref::<gtk::Widget>();
        let bar = self.tab_bar.compute_bounds(window)?;
        if y >= (bar.y() + bar.height()) as f64 {
            return None;
        }
        let mut picked = window.pick(x, y, gtk::PickFlags::DEFAULT);
        while let Some(w) = picked {
            if w.type_().name() == "AdwTab" || w.is::<gtk::Button>() {
                return None;
            }
            picked = w.parent();
        }
        let (left, right) = (bar.x() as f64, (bar.x() + bar.width()) as f64);
        // (with many tabs, the scrolled-off part of one is not there)
        let span = |w: &gtk::Widget, clip: bool| {
            let b = w.compute_bounds(window).filter(|_| w.is_mapped())?;
            let (from, to) = (b.x() as f64, (b.x() + b.width()) as f64);
            let (from, to) = if clip { (from.max(left), to.min(right)) } else { (from, to) };
            (from < to).then_some((from, to))
        };
        let tabs = tabs_in(&self.tab_bar).into_iter().filter_map(|(t, p)| Some((span(&t, true)?, Edge::Tab(t, p))));
        let buttons =
            self.strip_buttons.iter().filter_map(|b| Some((span(b.upcast_ref(), false)?, Edge::Button(b.clone()))));
        let targets: Vec<_> = tabs.chain(buttons).collect();
        let at = nearest_span(x, targets.iter().map(|(s, _)| *s))?;
        targets.into_iter().nth(at).map(|(_, edge)| edge)
    }

    /// The page in fullscreen gets the whole window, and the pill says so.
    fn page_fills_window(&self, view: &WebView) {
        self.reveal_bars(false);
        self.fullscreen_pill.enter(&crate::prompts::site_name(&view.uri()));
    }

    /// The browser in fullscreen (F11) shows the page only, as in Chrome.
    fn browser_fills_window(&self) {
        self.reveal_bars(false);
        self.fullscreen_pill.enter_browser();
    }

    /// F11: the browser to fullscreen, or out of it (and of a page's).
    fn toggle_fullscreen(&self) {
        if self.window.is_fullscreen() {
            self.window.unfullscreen();
        } else {
            self.window.fullscreen();
        }
    }

    /// Shows or hides the bars above the page for fullscreen, at
    /// once: sliding, they gave the page a new size (and layout) every frame.
    fn reveal_bars(&self, reveal: bool) {
        const ANIMATIONS: &str = "gtk-enable-animations";
        let settings = self.window.settings();
        let animated = settings.is_gtk_enable_animations();
        if animated {
            settings.set_gtk_enable_animations(false);
        }
        self.toolbar.set_reveal_top_bars(reveal);
        if animated {
            // back to the system's value (and following it)
            settings.reset_property(ANIMATIONS);
        }
    }

    /// The free space above and beside a tab (or the new-tab button) acts as
    /// part of it: with the window maximized or fullscreen, a flick to the
    /// screen's top edge or corner lands there. Hovering there lights the tab and shows its
    /// card; a click picks it, and dragging moves the window, as in the rest
    /// of the free space. The tabs look as before.
    fn connect_edge_clicks(self: &Rc<Self>, card: HoverCard) {
        let gesture = gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
        let this = Rc::downgrade(self);
        // what a press there is on: it counts when it is let go there, as on
        // the button or (middle click) the tab itself
        let held: Rc<RefCell<Option<Edge>>> = Rc::default();
        // where the main button went down there, until the window moves
        let start: Rc<Cell<Option<(f64, f64)>>> = Rc::default();
        let (h, s) = (held.clone(), start.clone());
        gesture.connect_pressed(move |g, n, x, y| {
            s.set(None);
            let Some(this) = this.upgrade() else { return };
            let button = g.current_button();
            if !matches!(button, gtk::gdk::BUTTON_PRIMARY | gtk::gdk::BUTTON_MIDDLE) {
                return;
            }
            match this.edge_target(x, y) {
                Some(Edge::Tab(..)) if n != 1 => {}
                Some(Edge::Tab(_, page)) if button == gtk::gdk::BUTTON_PRIMARY => {
                    g.set_state(gtk::EventSequenceState::Claimed);
                    s.set(Some((x, y)));
                    // (tabs are picked on the press)
                    this.tab_view.set_selected_page(&page);
                }
                Some(edge @ Edge::Tab(..)) => {
                    g.set_state(gtk::EventSequenceState::Claimed);
                    h.replace(Some(edge));
                }
                Some(Edge::Button(b)) if button == gtk::gdk::BUTTON_PRIMARY => {
                    g.set_state(gtk::EventSequenceState::Claimed);
                    s.set(Some((x, y)));
                    b.set_state_flags(gtk::StateFlags::ACTIVE, false);
                    h.replace(Some(Edge::Button(b)));
                }
                _ => {}
            }
        });
        let (this, h, s) = (Rc::downgrade(self), held.clone(), start.clone());
        gesture.connect_update(move |g, sequence| {
            let (Some(this), Some(from), Some(to)) = (this.upgrade(), s.get(), g.point(sequence)) else { return };
            let window = &this.window;
            let moved = window.drag_check_threshold(from.0 as i32, from.1 as i32, to.0 as i32, to.1 as i32);
            if !moved || window.is_fullscreen() {
                return;
            }
            s.set(None);
            // (the button is not clicked)
            if let Some(Edge::Button(b)) = h.take() {
                b.unset_state_flags(gtk::StateFlags::ACTIVE);
            }
            let toplevel = window.surface().and_downcast::<gtk::gdk::Toplevel>();
            if let (Some(toplevel), Some(device)) = (toplevel, g.device()) {
                let (dx, dy) = window.surface_transform();
                let button = gtk::gdk::BUTTON_PRIMARY as i32;
                toplevel.begin_move(&device, button, from.0 + dx, from.1 + dy, g.current_event_time());
            }
            // (the compositor has the pointer now: no release comes here)
            g.reset();
        });
        let (this, h) = (Rc::downgrade(self), held.clone());
        gesture.connect_released(move |_, _, x, y| {
            start.set(None);
            let Some(held) = h.take() else { return };
            let Some(this) = this.upgrade() else { return };
            // on the same one still, or in the free space that stands for it
            let on = |w: &gtk::Widget| {
                let picked = this.window.pick(x, y, gtk::PickFlags::DEFAULT);
                picked.is_some_and(|p| p == *w || p.is_ancestor(w))
                    || match this.edge_target(x, y) {
                        Some(Edge::Tab(t, _)) => t == *w,
                        Some(Edge::Button(b)) => b == *w,
                        None => false,
                    }
            };
            match held {
                Edge::Tab(tab, page) if on(&tab) => this.tab_view.close_page(&page),
                Edge::Tab(..) => {}
                Edge::Button(b) => {
                    b.unset_state_flags(gtk::StateFlags::ACTIVE);
                    if on(b.upcast_ref()) {
                        b.emit_clicked();
                    }
                }
            }
        });
        gesture.connect_cancel(move |_, _| {
            if let Some(Edge::Button(b)) = held.take() {
                b.unset_state_flags(gtk::StateFlags::ACTIVE);
            }
        });
        self.window.add_controller(gesture);

        // where the pointer is, and the widget lit from the free space above it
        let pointer: Rc<Cell<Option<(f64, f64)>>> = Rc::default();
        let lit: Rc<RefCell<Option<gtk::Widget>>> = Rc::default();
        let update = {
            let (this, pointer) = (Rc::downgrade(self), pointer.clone());
            move || {
                let Some(this) = this.upgrade() else { return };
                let window = this.window.upcast_ref::<gtk::Widget>();
                let Some((x, y)) = pointer.get() else {
                    if let Some(old) = lit.take() {
                        point_at(&old, false);
                    }
                    card.hide();
                    return;
                };
                let edge = this.edge_target(x, y);
                let target = match &edge {
                    Some(Edge::Tab(tab, _)) => Some(tab.clone()),
                    Some(Edge::Button(button)) => Some(button.clone().upcast()),
                    None => None,
                };
                if *lit.borrow() != target {
                    if let Some(old) = lit.take() {
                        // unless the pointer went onto it: GTK lights it then
                        let on_it =
                            window.pick(x, y, gtk::PickFlags::DEFAULT).is_some_and(|w| w == old || w.is_ancestor(&old));
                        if !on_it {
                            point_at(&old, false);
                        }
                    }
                    if let Some(w) = &target {
                        point_at(w, true);
                    }
                    lit.replace(target);
                }
                // the card: for the tab under the pointer, or the one below it
                let tab = match edge {
                    Some(Edge::Tab(tab, page)) => Some((tab, page)),
                    Some(Edge::Button(_)) => None,
                    None => this
                        .tab_bar
                        .compute_point(window, &gtk::graphene::Point::new(0.0, 0.0))
                        .and_then(|o| tab_at(&this.tab_bar, x - o.x() as f64, y - o.y() as f64)),
                };
                match tab {
                    Some((tab, page)) => this.show_card(&card, &tab, &page),
                    None => card.hide(),
                }
            }
        };
        let motion = gtk::EventControllerMotion::new();
        let (p, u) = (pointer.clone(), update.clone());
        motion.connect_motion(move |_, x, y| {
            p.set(Some((x, y)));
            u();
        });
        let (p, u) = (pointer.clone(), update.clone());
        motion.connect_leave(move |_| {
            p.set(None);
            u();
        });
        self.window.add_controller(motion);

        // the wheel there, and on the buttons beside the tabs, scrolls the
        // tabs (on a tab, AdwTabBar does that and it does not get here)
        let Some(scrolled) = tab_scroller(self.tab_bar.upcast_ref()) else { return };
        let scroll = TabScroll::new(&scrolled);
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        let (this, p, s) = (Rc::downgrade(self), pointer.clone(), scroll.clone());
        wheel.connect_scroll(move |wheel, dx, dy| {
            let in_strip = this.upgrade().zip(p.get()).is_some_and(|(this, (_, y))| {
                let bar = this.tab_bar.compute_bounds(&this.window).filter(|_| this.tab_bar.is_mapped());
                bar.is_some_and(|b| y < (b.y() + b.height()) as f64)
            });
            if !in_strip {
                return glib::Propagation::Proceed;
            }
            if wheel.unit() == gtk::gdk::ScrollUnit::Wheel {
                s.by((dx + dy) * s.notch());
            } else {
                // a touchpad moves them along with the fingers
                s.adjustment.set_value(s.clamped(s.adjustment.value() + dx));
            }
            glib::Propagation::Stop
        });
        self.window.add_controller(wheel);

        // another tab comes under a pointer that stays where it is
        let queued = Rc::new(Cell::new(false));
        scroll.adjustment.connect_value_changed(move |_| {
            if pointer.get().is_none() || queued.replace(true) {
                return;
            }
            // (once the tabs are in their new place)
            let (queued, update) = (queued.clone(), update.clone());
            glib::timeout_add_local_once(std::time::Duration::from_millis(30), move || {
                queued.set(false);
                update();
            });
        });
    }

    fn connect_tab_drag(self: &Rc<Self>) {
        let gesture = gtk::GestureDrag::builder().button(1).propagation_phase(gtk::PropagationPhase::Capture).build();
        let pressed: Rc<RefCell<Option<adw::TabPage>>> = Rc::default();
        let p = pressed.clone();
        let bar = self.tab_bar.clone();
        gesture.connect_drag_begin(move |_, x, y| {
            // the tab under the press (AdwTab is private, but has a "page")
            let mut widget = bar.pick(x, y, gtk::PickFlags::DEFAULT);
            let mut page = None;
            while let Some(w) = widget {
                if w.type_().name() == "AdwTab" {
                    page = w.property::<Option<adw::TabPage>>("page");
                    break;
                }
                if w == *bar.upcast_ref::<gtk::Widget>() {
                    break;
                }
                widget = w.parent();
            }
            *p.borrow_mut() = page;
        });
        let this = Rc::downgrade(self);
        gesture.connect_drag_update(move |g, dx, dy| {
            let Some(this) = this.upgrade() else { return };
            let Some(page) = pressed.borrow().clone() else { return };
            let Some((sx, sy)) = g.start_point() else { return };
            let bar = &this.tab_bar;
            let t = bar.settings().gtk_dnd_drag_threshold() as f64;
            let (x, y) = (sx + dx, sy + dy);
            let left = if this.tab_view.n_pages() > 1 {
                // libadwaita's drag-out starts 4 thresholds out: before that
                x < -t || y < -t || x > bar.width() as f64 + t || y > bar.height() as f64 + t
            } else {
                // the only tab: libadwaita does nothing with it
                dx.abs() > t || dy.abs() > t
            };
            if !left || page.is_pinned() || !holds(&this.tab_view, &page) {
                return;
            }
            pressed.replace(None);
            g.set_state(gtk::EventSequenceState::Claimed);
            let device = g.device();
            if let Some(device) = device {
                this.begin_tab_drag(&page, &device, sx, sy);
            }
        });
        self.tab_bar.add_controller(gesture);

        // a window's tab strip takes a tab, where it is let go
        let target = gtk::DropTarget::new(DraggedTab::static_type(), gtk::gdk::DragAction::MOVE);
        let this = Rc::downgrade(self);
        target.connect_drop(move |_, value, x, y| {
            let Some(this) = this.upgrade() else { return false };
            log::debug!("{}: a tab dropped at {x:.0},{y:.0}", this.log_name());
            let Some(page) = value.get::<DraggedTab>().ok().and_then(|t| t.page()) else { return false };
            let source =
                ALL_WINDOWS.with_borrow(|l| l.iter().filter_map(Weak::upgrade).find(|w| holds(&w.tab_view, &page)));
            let Some(source) = source else { return false };
            TAB_DROP_TAKEN.set(true);
            if Rc::ptr_eq(&source, &this) {
                let (to, from) = (this.drop_position(x), this.tab_view.page_position(&page));
                this.tab_view.reorder_page(&page, if to > from { to - 1 } else { to });
                return true;
            }
            if source.session != this.session {
                TAB_DROP_TAKEN.set(false);
                return false;
            }
            log::info!("{}: tab dropped here from {}", this.log_name(), source.log_name());
            let position = this.drop_position(x);
            source.reordering.set(true);
            source.tab_view.transfer_page(&page, &this.tab_view, position);
            source.reordering.set(false);
            this.tab_view.set_selected_page(&page);
            // KWin focuses and raises the windows a drag passes over: the
            // source back in front, and on it the window the tab went to
            source.window.present();
            this.window.present();
            true
        });
        if let Some(strip) = self.tab_bar.parent() {
            strip.add_controller(target);
        }
    }

    /// Where a tab dropped at `x` (in the tab strip) goes: after the tabs
    /// whose middle is left of it.
    fn drop_position(&self, x: f64) -> i32 {
        let Some(strip) = self.tab_bar.parent() else { return self.tab_view.n_pages() };
        let mut tabs = Vec::new();
        let mut stack = vec![self.tab_bar.clone().upcast::<gtk::Widget>()];
        while let Some(w) = stack.pop() {
            if w.type_().name() == "AdwTab" {
                tabs.push(w);
                continue;
            }
            let mut child = w.first_child();
            while let Some(c) = child {
                child = c.next_sibling();
                stack.push(c);
            }
        }
        tabs.iter()
            .filter(|t| t.is_mapped())
            .filter_map(|t| {
                let page = t.property::<Option<adw::TabPage>>("page")?;
                let bounds = t.compute_bounds(&strip)?;
                (((bounds.x() + bounds.width() / 2.0) as f64) < x).then(|| self.tab_view.page_position(&page))
            })
            .max()
            .map_or(0, |p| p + 1)
    }

    fn begin_tab_drag(self: &Rc<Self>, page: &adw::TabPage, device: &gtk::gdk::Device, x: f64, y: f64) {
        let Some(surface) = self.window.surface() else { return };
        // bar coordinates to the surface's
        let Some(point) = self.tab_bar.compute_point(&self.window, &gtk::graphene::Point::new(x as f32, y as f32))
        else {
            return;
        };
        let (ox, oy) = self.window.surface_transform();
        let (sx, sy) = (point.x() as f64 + ox, point.y() as f64 + oy);
        // Our windows take the DraggedTab value. Other apps see one empty
        // type: Firefox's tab type, which KDE's desktop refuses (else it
        // takes any drop and shows a placeholder square), and with one type
        // and no data KIO (Dolphin) has nothing to offer to save.
        let content = gtk::gdk::ContentProvider::new_union(&[
            gtk::gdk::ContentProvider::for_value(&DraggedTab::new(page).to_value()),
            gtk::gdk::ContentProvider::for_bytes("application/x-moz-tabbrowser-tab", &glib::Bytes::from_static(b"")),
        ]);
        let Some(drag) = gtk::gdk::Drag::begin(&surface, device, &content, gtk::gdk::DragAction::MOVE, sx, sy) else {
            return;
        };
        log::info!("{}: tab drag begins", self.log_name());
        TAB_DROP_TAKEN.set(false);
        let icon = gtk::Label::builder()
            .label(page.title().as_str())
            .max_width_chars(30)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["tab-drag-icon"])
            .build();
        if let Ok(drag_icon) = gtk::DragIcon::for_drag(&drag).downcast::<gtk::DragIcon>() {
            drag_icon.set_child(Some(&icon));
        }
        drag.set_hotspot(20, 16);
        let (this, page) = (Rc::downgrade(self), page.clone());
        let (ended, dropped) = (Rc::downgrade(self), page.clone());
        drag.connect_dnd_finished(move |_| {
            if let Some(this) = ended.upgrade() {
                let ours = TAB_DROP_TAKEN.get();
                log::info!(
                    "{}: tab drag dropped {}",
                    this.log_name(),
                    if ours { "on a window of ours" } else { "elsewhere" }
                );
                this.tab_drag.replace(None);
                // another app took it: as if let go on nothing
                if !ours {
                    this.window.present();
                    this.detach_dragged(&dropped);
                }
            }
        });
        self.tab_drag.replace(Some(drag.clone()));
        drag.connect_cancel(move |_, reason| {
            let Some(this) = this.upgrade() else { return };
            log::info!("{}: tab drag cancelled ({reason:?})", this.log_name());
            this.tab_drag.replace(None);
            // let go anywhere but on a tab strip (compositors cancel a drop
            // nothing takes; KWin with varying reasons): its own window,
            // unless it has that already
            // KWin raised what the drag passed over: the source back in
            // front (a new window for the tab opens on top of it)
            this.window.present();
            this.detach_dragged(&page);
        });
    }

    /// A tab let go outside our tab strips: its own window, unless it has
    /// that already.
    fn detach_dragged(&self, page: &adw::TabPage) {
        if holds(&self.tab_view, page)
            && self.tab_view.n_pages() > 1
            && let Some(view) = self.open_window_for_tab()
        {
            self.reordering.set(true);
            self.tab_view.transfer_page(page, &view, 0);
            self.reordering.set(false);
            if let Some(window) = view.root().and_downcast::<gtk::Window>() {
                window.present();
            }
        }
    }

    /// An empty window for a tab dragged out of this one. Smaller than
    /// this window: Wayland doesn't let us place it, and a compositor that
    /// centers new windows (KWin's default) would otherwise put it exactly
    /// over this one, which then seems gone.
    fn open_window_for_tab(&self) -> Option<adw::TabView> {
        let factory = EMPTY_WINDOW.with_borrow(Clone::clone)?;
        let (w, h) = (self.window.width(), self.window.height());
        let size = (w > 0 && h > 0).then(|| ((w * 3 / 4).max(480), (h * 3 / 4).max(360)));
        factory(self.session, size)
    }

    /// For logs: the window's extension key, or its address.
    fn log_name(&self) -> String {
        if self.private { format!("window@{:p}", self as *const Self) } else { format!("window {}", self.ext_key) }
    }

    fn add_tab(self: &Rc<Self>, uri: &str, select: bool) -> TabId {
        self.add_view(self.new_view(), Some(uri), select)
    }

    fn new_view(&self) -> WebView {
        match self.session {
            Session::Normal => WebView::new(),
            Session::Private => WebView::new_private(),
            Session::Tor => WebView::new_tor(),
        }
    }

    /// A tab for `view`; `uri` None: its page loads by itself (one another
    /// page opened).
    fn add_view(self: &Rc<Self>, view: WebView, uri: Option<&str>, select: bool) -> TabId {
        self.add_view_at(view, uri, select, false)
    }

    fn add_view_at(self: &Rc<Self>, view: WebView, uri: Option<&str>, select: bool, pinned: bool) -> TabId {
        let id = TabId::next();
        view.set_vexpand(true);
        crate::memory_saver::watch(&view);
        crate::reader::watch(&view);
        let (prefs, v) = (self.prefs.clone(), view.downgrade());
        let search: Rc<dyn Fn(&str)> = Rc::new(move |words| {
            if let Some(v) = v.upgrade() {
                v.load_uri(&address::search(words, &prefs.search_template()));
            }
        });
        let wrapped = crate::error_page::wrap(&view, search);
        crate::swipe::attach(&wrapped, &view);
        // DevTools docks beside the page (devtools::show)
        let dock = gtk::Paned::builder()
            .orientation(gtk::Orientation::Horizontal)
            .start_child(&wrapped)
            .resize_start_child(true)
            .shrink_start_child(false)
            .resize_end_child(false)
            .shrink_end_child(false)
            .build();
        let page = if pinned { self.tab_view.append_pinned(&dock) } else { self.tab_view.append(&dock) };
        page.set_title(NEW_TAB_TITLE);
        // the window the tab is in now: tabs move between windows (dragged)
        let owner: Owner = Rc::new(RefCell::new(Rc::downgrade(self)));
        // over a blank tab: the most visited sites
        let o = owner.clone();
        let open_new_tab: Rc<dyn Fn(&str)> = Rc::new(move |url| {
            if let Some(w) = o.borrow().upgrade() {
                w.add_tab(url, false);
            }
        });
        crate::new_tab_page::attach(&wrapped, &view, self.session, open_new_tab);
        self.tabs.borrow_mut().push(Tab {
            id,
            page: page.clone(),
            view: view.clone(),
            group: None,
            owner: owner.clone(),
        });
        let this = owner.clone();
        view.on_browser_ready(move |_| {
            if let Some(this) = this.borrow().upgrade() {
                this.report_to_extensions();
            }
        });

        let this = owner.clone();
        view.connect_picture_in_picture_window(move |view, popup, width, height| {
            if let Some(this) = this.borrow().upgrade() {
                this.show_pip(view, popup, width, height);
            }
        });
        let this = owner.clone();
        view.connect_print_requested(move |view, html| {
            if let Some(this) = this.borrow().upgrade() {
                // the dialog is about the page in front
                this.show_view(view);
                crate::print::print(this.window.upcast_ref(), view, html);
            }
        });
        let this = owner.clone();
        view.connect_close_refused(move |view| {
            if let Some(this) = this.borrow().upgrade() {
                this.stays(view);
            }
        });
        let this = owner.clone();
        view.connect_show_requested(move |view| {
            if let Some(this) = this.borrow().upgrade() {
                this.show_view(view);
            }
        });
        let this = owner.clone();
        view.connect_has_video_notify(move |view| {
            if let Some(this) = this.borrow().upgrade() {
                this.sync_header_if(view);
            }
        });
        let this = owner.clone();
        view.connect_security_notify(move |view| {
            if let Some(this) = this.borrow().upgrade() {
                this.sync_header_if(view);
            }
        });

        let this = owner.clone();
        view.connect_title_notify(glib::clone!(
            #[weak]
            page,
            move |view| {
                let title = view.title();
                page.set_title(if title.is_empty() || title == "about:blank" { NEW_TAB_TITLE } else { &title });
                if let Some(this) = this.borrow().upgrade() {
                    this.sync_header_if(view);
                }
            }
        ));
        for prop in ["uri", "is-loading", "can-go-back", "can-go-forward"] {
            let this = owner.clone();
            view.connect_notify_local(
                Some(prop),
                glib::clone!(
                    #[weak]
                    page,
                    move |view, _| {
                        page.set_loading(view.is_loading());
                        if let Some(this) = this.borrow().upgrade() {
                            this.sync_header_if(view);
                        }
                    }
                ),
            );
        }
        // history (not in private windows)
        if !self.private {
            // (a restored tab that did not load yet was not visited now)
            view.connect_uri_notify(|view| {
                if !view.is_deferred() {
                    history::store().record(&view.uri(), &view.title());
                }
                session::changed();
            });
            view.connect_title_notify(|view| {
                history::store().set_title(&view.uri(), &view.title());
                session::changed();
            });
        }
        // the site's icon on the tab (and kept for bookmarks)
        let private = self.private;
        view.connect_notify_local(
            Some("favicon"),
            glib::clone!(
                #[weak]
                page,
                move |view, _| {
                    let icon = view.favicon();
                    page.set_icon(icon.as_ref());
                    if let (false, Some(icon)) = (private, icon) {
                        favicons::put(&view.uri(), &icon);
                    }
                }
            ),
        );
        // a video's fullscreen button: the window shows only the page
        let this = owner.clone();
        view.connect_notify_local(Some("is-fullscreen"), move |view, _| {
            let Some(this) = this.borrow().upgrade() else { return };
            if view.is_fullscreen() {
                if this.current().as_ref() != Some(view) {
                    view.exit_fullscreen();
                    return;
                }
                // the bars go when the window is fullscreen, so that the page
                // changes size once
                if this.window.is_fullscreen() {
                    this.page_fills_window(view);
                } else {
                    this.window.fullscreen();
                }
            } else if this.browser_fullscreen.get() {
                this.browser_fills_window();
            } else if this.window.is_fullscreen() {
                // the bars come back with the window's old size
                this.window.unfullscreen();
            } else {
                // (or one still on its way to fullscreen)
                this.window.unfullscreen();
                this.fullscreen_pill.leave();
                this.reveal_bars(true);
            }
        });
        for prop in ["is-playing-audio", "muted"] {
            let this = owner.clone();
            view.connect_notify_local(
                Some(prop),
                glib::clone!(
                    #[weak]
                    page,
                    move |_, _| {
                        if let Some(this) = this.borrow().upgrade() {
                            this.sync_indicator(&page);
                        }
                    }
                ),
            );
        }
        let this = owner.clone();
        view.connect_new_tab_requested(move |opener, uri, select| {
            if let Some(this) = this.borrow().upgrade() {
                this.add_tab_from(opener, uri, select);
            }
        });
        let this = owner.clone();
        view.connect_page_opened(move |opener, popup, select| {
            if let Some(this) = this.borrow().upgrade() {
                this.add_opened_page(Some(opener), popup, select);
            }
        });
        let this = owner.clone();
        view.connect_context_menu(move |view, menu| {
            let Some(this) = this.borrow().upgrade() else { return };
            let weak = Rc::downgrade(&this);
            let v = view.clone();
            let run = Rc::new(move |c: Command| {
                if let Some(this) = weak.upgrade() {
                    this.run_command(&v, c);
                }
            });
            context_menu::show(view, menu, this.session, run);
        });
        let this = owner.clone();
        view.connect_closed(move |view| {
            let Some(this) = this.borrow().upgrade() else { return };
            // Defer: `closed` may fire from inside the close-page handler.
            let view = view.clone();
            glib::idle_add_local_once(move || this.on_view_closed(&view));
        });

        if let Some(uri) = uri {
            view.load_uri(uri);
        }
        if select {
            self.tab_view.set_selected_page(&page);
        }
        id
    }

    pub(crate) fn show_extensions(self: &Rc<Self>) {
        let this = Rc::downgrade(self);
        let open_tab: Rc<dyn Fn(&str)> = Rc::new(move |url| {
            if let Some(this) = this.upgrade() {
                this.add_tab(url, true);
            }
        });
        extensions::manager(self.window.upcast_ref(), open_tab);
    }

    /// Bookmarks the current page (the star, Ctrl+D) and shows its popover.
    fn bookmark_current(&self) {
        let Some(view) = self.current() else { return };
        let url = view.uri();
        if url.is_empty() || url == "about:blank" {
            return;
        }
        let rect = self.entry.icon_area(gtk::EntryIconPosition::Secondary);
        bookmarks::star_popover(&self.entry, rect, &url, &view.title());
    }

    /// Zooms the page a step in (`Some(true)`), out, or back to 100%.
    fn zoom(&self, step: Option<bool>) {
        let Some(view) = self.current() else { return };
        match step {
            Some(up) => {
                view.zoom_step(up);
            }
            None => view.reset_zoom(),
        }
        self.sync_zoom();
    }

    fn sync_zoom(&self) {
        let percent = self.current().map_or(100, |v| v.zoom_percent());
        self.zoom_label.set_label(&format!("{percent}%"));
    }

    fn sync_star(&self) {
        let marked = self.current().is_some_and(|v| bookmarks::store().contains(&v.uri()));
        self.entry.set_secondary_icon_name(Some(if marked { "starred-symbolic" } else { "non-starred-symbolic" }));
        self.entry.set_secondary_icon_tooltip_text(Some(if marked { "Edit Bookmark" } else { "Bookmark This Page" }));
    }

    /// Right click on Back or Forward: the pages it goes to.
    fn back_menu(self: &Rc<Self>, button: &gtk::Button, back: bool) {
        let (this, that) = (Rc::downgrade(self), Rc::downgrade(self));
        let view = move || this.upgrade()?.current();
        let open = move |url: &str, target| {
            if let Some(this) = that.upgrade() {
                this.open_target(url, target);
            }
        };
        let full = self.web_app.borrow().is_none();
        crate::back_menu::attach(button, back, full, Rc::new(view), Rc::new(open));
    }

    fn open_target(self: &Rc<Self>, url: &str, target: Target) {
        log::info!("{}: opening {url} ({target:?})", self.log_name());
        match target {
            Target::Here => match self.current() {
                Some(view) => {
                    view.load_uri(url);
                    view.grab_focus();
                }
                None => {
                    self.add_tab(url, true);
                }
            },
            Target::NewTab => {
                let w = self.tab_window();
                w.add_tab(url, true);
                w.window.present();
            }
            Target::NewWindow | Target::PrivateWindow => {
                if let Some(app) = self.window.application() {
                    // a Tor window's links stay in Tor
                    let session = match (self.session, target) {
                        (Session::Normal, Target::PrivateWindow) => Session::Private,
                        (session, _) => session,
                    };
                    open_window(&app, url, session);
                }
            }
        }
    }

    fn run_command(self: &Rc<Self>, view: &WebView, command: Command) {
        let app = self.window.application();
        match command {
            Command::NewTab(uri) if self.popup.get() => {
                let w = self.tab_window();
                w.add_tab(&uri, true);
                w.window.present();
            }
            Command::NewTab(uri) => {
                self.add_tab_from(view, &uri, false);
            }
            Command::NewWindow(uri) => {
                if let Some(app) = app {
                    open_window(&app, &uri, self.session);
                }
            }
            Command::PrivateWindow(uri) => {
                if let Some(app) = app {
                    open_window(&app, &uri, Session::Private);
                }
            }
            Command::TorWindow(uri) => {
                if let Some(app) = app {
                    open_window(&app, &uri, Session::Tor);
                }
            }
            Command::Search(words) => {
                let w = self.tab_window();
                w.add_tab(&address::search(&words, &self.prefs.search_template()), true);
                w.window.present();
            }
            Command::Translate(paragraphs) => match splash_ocr_client::save_page(&paragraphs) {
                Ok(page) => {
                    // (translate/mod.rs knows such a page)
                    let w = self.tab_window();
                    w.add_tab(&gio::File::for_path(page).uri(), true);
                    w.window.present();
                }
                Err(e) => log::warn!("text of an image: {e}"),
            },
            Command::SavePage => downloads::save_page(self.window.upcast_ref(), view),
            Command::BookmarkPage => self.bookmark_current(),
            Command::Print => crate::print::print(self.window.upcast_ref(), view, ""),
            Command::Inspect(x, y) => {
                let page = self.tabs.borrow().iter().find(|t| t.view == *view).map(|t| t.page.clone());
                if let Some(page) = page {
                    self.devtools_for(&page, devtools::Open::InspectAt(x, y));
                }
            }
        }
    }

    // ---- Picture-in-Picture ------------------------------------------------

    /// A video of `view` plays in `popup` (pip.rs), which gets a small
    /// window of its own; closing the window ends Picture-in-Picture.
    fn show_pip(self: &Rc<Self>, view: &WebView, popup: &WebView, width: i32, height: i32) {
        let (w, h) = pip_size(width, height);
        // the title bar on top
        let h = h + 37;
        let pip = gtk::Window::builder()
            .title(format!("{} — Picture-in-Picture", view.title()))
            .default_width(w)
            .default_height(h)
            .child(popup)
            .build();
        if let Some(app) = self.window.application() {
            pip.set_application(Some(&app));
        }
        let p = popup.clone();
        pip.connect_close_request(move |_| {
            p.close();
            glib::Propagation::Proceed
        });
        let (this, w) = (Rc::downgrade(self), pip.downgrade());
        popup.connect_closed(move |_| {
            let Some(w) = w.upgrade() else { return };
            if let Some(this) = this.upgrade() {
                this.pips.borrow_mut().retain(|(_, pip)| *pip != w);
            }
            w.destroy();
        });
        // Alt+P again ends it
        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let v = view.downgrade();
        keys.connect_key_pressed(move |_, key, _, state| {
            if key.to_lower() == gtk::gdk::Key::p && state.contains(gtk::gdk::ModifierType::ALT_MASK) {
                if let Some(v) = v.upgrade() {
                    v.toggle_picture_in_picture(None);
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        pip.add_controller(keys);
        self.pips.borrow_mut().push((view.clone(), pip.clone()));
        pip.present();
    }

    /// Loads `url` in the current tab (a new one when there is none).
    fn open_here(self: &Rc<Self>, url: &str) {
        if is_extensions_page(url) && !self.private {
            return self.show_extensions();
        }
        match self.current() {
            Some(view) => {
                view.load_uri(url);
                view.grab_focus();
            }
            None => {
                self.add_tab(url, true);
            }
        }
    }

    /// Selects `view`'s tab and raises the window.
    fn show_view(self: &Rc<Self>, view: &WebView) {
        let page = self.tabs.borrow().iter().find(|t| &t.view == view).map(|t| t.page.clone());
        if let Some(page) = page {
            // one in a collapsed group: the group opens
            if let Some(group) = self.group_of(&page).filter(|_| self.is_parked(&page)) {
                self.expand(group);
            }
            self.tab_view.set_selected_page(&page);
        }
        self.window.present();
    }

    /// The dialog to find a tab, in any window of this session.
    fn search_tabs(self: &Rc<Self>) {
        let this = Rc::downgrade(self);
        crate::tab_search::show(&self.window, move || {
            this.upgrade().map(|this| this.tabs_to_search()).unwrap_or_default()
        });
    }

    fn tabs_to_search(self: &Rc<Self>) -> (Vec<tab_search::Item>, Vec<tab_search::Item>) {
        let mut windows: Vec<Rc<Inner>> = ALL_WINDOWS.with_borrow(|l| l.iter().filter_map(Weak::upgrade).collect());
        windows.retain(|w| w.session == self.session && !w.popup.get() && !w.closing.get());
        // this window's first
        windows.sort_by_key(|w| !Rc::ptr_eq(w, self));
        let mut open = Vec::new();
        for w in &windows {
            let (tv, parked) = (&w.tab_view, &w.parking);
            let pages = (0..tv.n_pages()).map(|i| tv.nth_page(i));
            for page in pages.chain((0..parked.n_pages()).map(|i| parked.nth_page(i))) {
                let Some(view) = w.tab_for_page(&page) else { continue };
                let group = w.group_of(&page).and_then(|id| w.group(id)).map(|g| g.name).unwrap_or_default();
                let playing = view.is_playing_audio();
                let (weak, v) = (Rc::downgrade(w), view.downgrade());
                let show = move || {
                    if let (Some(w), Some(v)) = (weak.upgrade(), v.upgrade()) {
                        w.show_view(&v);
                        v.grab_focus();
                    }
                };
                let (weak, p) = (Rc::downgrade(w), page.clone());
                let close = move || {
                    if let Some(w) = weak.upgrade() {
                        let tv = if w.is_parked(&p) { &w.parking } else { &w.tab_view };
                        tv.close_page(&p);
                    }
                };
                open.push(tab_search::Item {
                    title: page.title().to_string(),
                    url: view.uri(),
                    icon: view.favicon().map(|t| t.upcast()),
                    note: if playing { "Playing".into() } else { group },
                    open: Box::new(show),
                    close: Some(Box::new(close)),
                });
            }
        }
        let closed = self.with_closed(|l| {
            let tabs = l.iter().rev().filter_map(|e| match &e.what {
                Closed::Tab(tab) => Some((e.id, tab.clone())),
                Closed::Window(_) => None,
            });
            tabs.collect::<Vec<_>>()
        });
        let closed = closed.into_iter().map(|(id, tab)| {
            let this = Rc::downgrade(self);
            let open = move || {
                let Some(this) = this.upgrade() else { return };
                let entry = this.with_closed(|l| l.iter().position(|e| e.id == id).map(|i| l.remove(i)));
                if let Some(entry) = entry {
                    this.reopen_entry(entry.what);
                }
            };
            let icon = None;
            tab_search::Item {
                title: tab.title,
                url: tab.uri,
                icon,
                note: String::new(),
                open: Box::new(open),
                close: None,
            }
        });
        (open, closed.collect())
    }

    /// `page` closes: when it is the tab in front, the one used before it
    /// comes to the front (AdwTabView would take its neighbour).
    fn select_before_closing(&self, page: &adw::TabPage) {
        self.used_tabs.borrow_mut().retain(|p| p != page);
        // (not while the whole window closes, tab after tab)
        if self.closing.get() || self.tab_view.selected_page().as_ref() != Some(page) {
            return;
        }
        // one in a collapsed group stays there
        let here = |p: &adw::TabPage| (0..self.tab_view.n_pages()).any(|i| self.tab_view.nth_page(i) == *p);
        let before = self.used_tabs.borrow().iter().rev().find(|p| here(p)).cloned();
        if let Some(before) = before {
            self.tab_view.set_selected_page(&before);
        }
    }

    /// What to keep of a tab that closes; None: nothing worth reopening
    /// (an empty tab, an extension's page or window).
    fn closed_tab(&self, page: &adw::TabPage) -> Option<ClosedTab> {
        let tabs = self.tabs.borrow();
        let tab = tabs.iter().find(|t| &t.page == page)?;
        let uri = tab.view.uri();
        if self.popup.get() || uri.is_empty() || uri.starts_with("about:") || uri.starts_with("chrome-extension:") {
            return None;
        }
        Some(ClosedTab {
            uri,
            title: tab.view.title(),
            position: if self.is_parked(page) { 0 } else { self.tab_view.page_position(page).max(0) },
            pinned: page.is_pinned(),
            group: tab.group,
        })
    }

    /// The window as it can be opened again; None: nothing in it to keep.
    fn saved(&self) -> Option<SavedWindow> {
        let (tv, parked) = (&self.tab_view, &self.parking);
        let mut pages: Vec<adw::TabPage> = (0..tv.n_pages()).map(|i| tv.nth_page(i)).collect();
        // the tabs of collapsed groups, where they will be when expanded
        let mut collapsed: Vec<(u32, GroupId)> =
            self.groups.borrow().iter().filter_map(|g| Some((g.collapsed?, g.id))).collect();
        collapsed.sort_unstable();
        let mut added = 0;
        for (at, id) in collapsed {
            let members = (0..parked.n_pages()).map(|i| parked.nth_page(i)).filter(|p| self.group_of(p) == Some(id));
            let members: Vec<_> = members.collect();
            let at = (at as usize + added).min(pages.len());
            added += members.len();
            pages.splice(at..at, members);
        }
        let front = tv.selected_page();
        let mut active = 0;
        let mut tabs = Vec::new();
        for page in &pages {
            let Some(tab) = self.closed_tab(page) else { continue };
            if front.as_ref() == Some(page) {
                active = tabs.len();
            }
            tabs.push(SavedTab { url: tab.uri, title: tab.title, pinned: tab.pinned, group: tab.group });
        }
        if tabs.is_empty() {
            return None;
        }
        let groups = self.groups.borrow();
        let groups = groups.iter().filter(|g| tabs.iter().any(|t| t.group == Some(g.id)));
        let groups = groups.map(|g| SavedGroup {
            id: g.id,
            name: g.name.clone(),
            color: g.color.name().to_lowercase(),
            collapsed: g.collapsed.is_some(),
        });
        let groups = groups.collect();
        // (the size it goes back to, when it is maximized)
        let (width, height) = self.window.default_size();
        Some(SavedWindow { tabs, active, groups, width, height, maximized: self.window.is_maximized() })
    }

    /// Puts the tabs of `saved` in this (new) window. Only the one in front
    /// loads; the others do when they are shown.
    fn fill(self: &Rc<Self>, saved: &SavedWindow) {
        let mut pages = Vec::new();
        for tab in &saved.tabs {
            let view = self.new_view();
            view.start_quiet();
            let page = self.page_of(self.add_view_at(view.clone(), None, false, tab.pinned));
            pages.push((page, view, tab));
        }
        if let Some((page, ..)) = pages.get(saved.active).or(pages.first()) {
            self.tab_view.set_selected_page(page);
        }
        for (page, view, tab) in &pages {
            view.load_when_shown(&tab.url, &tab.title);
            if let Some(icon) = favicons::get(&tab.url) {
                page.set_icon(Some(&icon));
            }
        }
        for group in &saved.groups {
            let color = tab_groups::Color::by_name(&group.color).unwrap_or(tab_groups::Color::Grey);
            self.groups.borrow_mut().push(Group { id: group.id, name: group.name.clone(), color, collapsed: None });
            self.groups_made.set(self.groups_made.get() + 1);
        }
        // (all of them before groups_changed(), which drops the empty groups)
        for (page, _, tab) in &pages {
            let group = tab.group.filter(|id| saved.groups.iter().any(|g| g.id == *id));
            if let Some(t) = self.tabs.borrow_mut().iter_mut().find(|t| &t.page == page) {
                t.group = group;
            }
        }
        pages.iter().for_each(|(page, ..)| self.sync_indicator(page));
        self.groups_changed();
        for group in saved.groups.iter().filter(|g| g.collapsed) {
            self.collapse(group.id);
        }
        // the tab bar ends up at its last tabs: to the one in front, once
        // all have their width (the tabs are equally wide)
        let this = Rc::downgrade(self);
        let (mut last, mut same, mut left) = (0.0, 0, 50);
        glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
            let Some(this) = this.upgrade() else { return glib::ControlFlow::Break };
            let (tv, scroller) = (&this.tab_view, tab_scroller(this.tab_bar.upcast_ref()));
            let (Some(page), Some(scroller)) = (tv.selected_page(), scroller) else { return glib::ControlFlow::Break };
            let count = tv.n_pages() - tv.n_pinned_pages();
            if page.is_pinned() || count == 0 {
                return glib::ControlFlow::Break;
            }
            let a = scroller.hadjustment();
            let width = (a.upper() - a.lower()) / count as f64;
            let middle = a.lower() + width * ((tv.page_position(&page) - tv.n_pinned_pages()) as f64 + 0.5);
            a.set_value(middle - a.page_size() / 2.0);
            let size = a.upper() + a.page_size();
            same = if size == last && this.window.is_mapped() { same + 1 } else { 0 };
            (last, left) = (size, left - 1);
            if same == 4 || left == 0 { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
        });
    }

    /// The only tab is one that a new window starts with.
    fn is_fresh(&self) -> bool {
        let tabs = self.tabs.borrow();
        let [tab] = tabs.as_slice() else { return false };
        let uri = tab.view.uri();
        !tab.view.can_go_back()
            && (uri.is_empty()
                || uri == "about:blank"
                || uri == self.new_tab_address()
                || uri == self.prefs.start_page())
    }

    /// The closed tabs this window can reopen.
    fn with_closed<T>(&self, f: impl FnOnce(&mut Vec<ClosedEntry>) -> T) -> T {
        if self.private { f(&mut self.closed.borrow_mut()) } else { CLOSED.with_borrow_mut(f) }
    }

    fn remember_closed(&self, closed: Closed) {
        let time = glib::DateTime::now_utc().map_or(0, |t| t.to_unix());
        self.with_closed(|l| {
            l.push(ClosedEntry { id: NEXT_CLOSED.fetch_add(1, Ordering::Relaxed), time, what: closed });
            if l.len() > MAX_CLOSED {
                l.remove(0);
            }
        });
        if !self.private {
            surf_engine::post_host_message(&json!({"type": "sessions_changed"}));
        }
    }

    /// Ctrl+Shift+T: the tab (or window) closed last, where it was.
    fn reopen_closed(self: &Rc<Self>) {
        if let Some(entry) = self.with_closed(Vec::pop) {
            self.reopen_entry(entry.what);
        }
    }

    /// Opens what was closed again: (the window it is in now, the tab).
    fn reopen_entry(self: &Rc<Self>, closed: Closed) -> Option<(Rc<Self>, Option<TabId>)> {
        if !self.private {
            surf_engine::post_host_message(&json!({"type": "sessions_changed"}));
        }
        match closed {
            Closed::Tab(tab) => {
                let id = self.reopen(&tab, true);
                // a group that is still there takes it back
                if let Some(group) = tab.group.filter(|g| self.groups.borrow().iter().any(|x| x.id == *g)) {
                    self.set_group(&self.page_of(id), Some(group));
                }
                Some((self.clone(), Some(id)))
            }
            Closed::Window(saved) => {
                session::reopened(&saved);
                Some((open_saved(self.session, &saved)?, None))
            }
        }
    }

    fn reopen(self: &Rc<Self>, tab: &ClosedTab, select: bool) -> TabId {
        let view = self.new_view();
        view.start_quiet();
        let id = self.add_view(view, Some(&tab.uri), select);
        let page = self.page_of(id);
        if tab.pinned {
            self.tab_view.set_page_pinned(&page, true);
        }
        // pinned tabs stay before the others
        let (pinned, all) = (self.tab_view.n_pinned_pages(), self.tab_view.n_pages());
        let (first, last) = if tab.pinned { (0, pinned - 1) } else { (pinned, all - 1) };
        self.move_page(&page, tab.position.clamp(first, last));
        id
    }

    /// The user stays on a page that was to close, and so in this window
    /// if all of it was: the tabs that did close can be opened again.
    fn stays(self: &Rc<Self>, view: &WebView) {
        log::info!("{}: a tab stays ({})", self.log_name(), view.uri());
        self.user_closed.borrow_mut().retain(|v| v != view);
        let page = self.tabs.borrow().iter().find(|t| &t.view == view).map(|t| t.page.clone());
        if let Some(page) = page.filter(|p| holds(&self.tab_view, p)) {
            self.tab_view.close_page_finish(&page, false);
        }
        if !self.closing.replace(false) {
            return;
        }
        let mut left: Vec<String> = self.tabs.borrow().iter().map(|t| t.view.uri()).collect();
        for (position, tab) in self.closing_tabs.take().map(|w| w.tabs).unwrap_or_default().into_iter().enumerate() {
            if let Some(i) = left.iter().position(|uri| *uri == tab.url) {
                left.swap_remove(i);
                continue;
            }
            let (uri, title, pinned) = (tab.url, tab.title, tab.pinned);
            self.remember_closed(Closed::Tab(ClosedTab { uri, title, position: position as i32, pinned, group: None }));
        }
        self.groups_changed();
        self.report_to_extensions();
        session::save();
    }

    fn on_view_closed(self: &Rc<Self>, view: &WebView) {
        log::info!("{}: a tab's page closed ({})", self.log_name(), view.uri());
        // closed while in Picture-in-Picture: its window goes too
        let pips: Vec<gtk::Window> =
            self.pips.borrow().iter().filter(|(v, _)| v == view).map(|(_, w)| w.clone()).collect();
        for pip in pips {
            pip.close();
        }
        let by_user = {
            let mut closed = self.user_closed.borrow_mut();
            let before = closed.len();
            closed.retain(|v| v != view);
            closed.len() != before
        };
        let Some(page) = self.tabs.borrow().iter().find(|t| &t.view == view).map(|t| t.page.clone()) else { return };
        if by_user
            && !self.closing.get()
            && let Some(tab) = self.closed_tab(&page)
        {
            self.remember_closed(Closed::Tab(tab));
        }
        let tab = {
            let mut tabs = self.tabs.borrow_mut();
            let Some(i) = tabs.iter().position(|t| &t.view == view) else { return };
            tabs.remove(i)
        };
        let parked = (0..self.parking.n_pages()).any(|i| self.parking.nth_page(i) == tab.page);
        if parked {
            // a page in a collapsed group closed itself (window.close())
            self.parking.close_page(&tab.page);
        } else {
            self.select_before_closing(&tab.page);
            // a page that closed itself (window.close()) isn't closing for the
            // tab view yet: this does it all; else it does nothing
            self.tab_view.close_page(&tab.page);
            if (0..self.tab_view.n_pages()).any(|i| self.tab_view.nth_page(i) == tab.page) {
                self.tab_view.close_page_finish(&tab.page, true);
            }
        }
        // Closing the last tab closes the window, as in other browsers.
        if self.tabs.borrow().is_empty() {
            log::info!("{}: last tab closed, closing the window", self.log_name());
            if let Some(window) = self.closing_tabs.take() {
                self.remember_closed(Closed::Window(window));
            }
            self.window.destroy();
            return;
        }
        // the last open tab went, with groups collapsed: show them
        if self.tab_view.n_pages() == 0 && !self.closing.get() {
            self.expand_all();
        }
        self.groups_changed();
    }

    // ---- tab groups --------------------------------------------------------

    /// A new tab opened from `opener` (a link) joins the opener's group.
    fn add_tab_from(self: &Rc<Self>, opener: &WebView, uri: &str, select: bool) -> TabId {
        let id = self.add_tab(uri, select);
        self.join_group_of(id, opener);
        id
    }

    /// A page opened `popup` (window.open, target=_blank): a tab, in its
    /// opener's group.
    pub(crate) fn add_opened_page(self: &Rc<Self>, opener: Option<&WebView>, popup: &WebView, select: bool) {
        if self.popup.get() && self.tab_view.n_pages() > 0 {
            let w = self.tab_window();
            w.add_view(popup.clone(), None, true);
            return w.window.present();
        }
        let id = self.add_view(popup.clone(), None, select);
        if let Some(opener) = opener {
            self.join_group_of(id, opener);
        }
    }

    fn join_group_of(self: &Rc<Self>, id: TabId, opener: &WebView) {
        let group = self.tabs.borrow().iter().find(|t| &t.view == opener).and_then(|t| t.group);
        if let Some(group) = group {
            self.set_group(&self.page_of(id), Some(group));
        }
    }

    fn page_of(&self, id: TabId) -> adw::TabPage {
        self.tabs.borrow().iter().find(|t| t.id == id).map(|t| t.page.clone()).expect("tab")
    }

    fn group_of(&self, page: &adw::TabPage) -> Option<GroupId> {
        self.tabs.borrow().iter().find(|t| &t.page == page).and_then(|t| t.group)
    }

    fn group(&self, id: GroupId) -> Option<Group> {
        self.groups.borrow().iter().find(|g| g.id == id).cloned()
    }

    /// The group's tabs, in order (in the tab bar, or parked when collapsed).
    fn members(&self, id: GroupId) -> Vec<adw::TabPage> {
        let tv = if self.group(id).is_some_and(|g| g.collapsed.is_some()) { &self.parking } else { &self.tab_view };
        (0..tv.n_pages()).map(|i| tv.nth_page(i)).filter(|p| self.group_of(p) == Some(id)).collect()
    }

    fn move_page(&self, page: &adw::TabPage, position: i32) {
        self.reordering.set(true);
        self.tab_view.reorder_page(page, position);
        self.reordering.set(false);
    }

    /// Puts `page` in a group (next to its other tabs) or takes it out.
    fn set_group(self: &Rc<Self>, page: &adw::TabPage, group: Option<GroupId>) {
        if let Some(id) = group {
            self.expand(id);
            if page.is_pinned() {
                self.tab_view.set_page_pinned(page, false);
            }
            let others: Vec<_> = self.members(id).into_iter().filter(|p| p != page).collect();
            if let Some(last) = others.last() {
                let (at, last) = (self.tab_view.page_position(page), self.tab_view.page_position(last));
                self.move_page(page, if at > last { last + 1 } else { last });
            }
        }
        self.place_in_group(page, group);
    }

    /// Group membership only (the tab stays where it is).
    fn place_in_group(self: &Rc<Self>, page: &adw::TabPage, group: Option<GroupId>) {
        if let Some(tab) = self.tabs.borrow_mut().iter_mut().find(|t| &t.page == page) {
            tab.group = group;
        }
        self.sync_indicator(page);
        self.groups_changed();
    }

    /// A tab's indicator: a speaker while it plays sound (click: mute),
    /// otherwise its group's dot.
    fn sync_indicator(&self, page: &adw::TabPage) {
        let Some(view) = self.tab_for_page(page) else { return };
        if view.is_playing_audio() {
            let (icon, tip) = if view.muted() {
                ("audio-volume-muted-symbolic", "Unmute Tab")
            } else {
                ("audio-volume-high-symbolic", "Mute Tab")
            };
            page.set_indicator_icon(Some(&gio::ThemedIcon::new(icon)));
            page.set_indicator_tooltip(tip);
            page.set_indicator_activatable(true);
        } else {
            let group = self.group_of(page).and_then(|id| self.group(id));
            page.set_indicator_icon(group.as_ref().map(|g| tab_groups::dot(g.color)).as_ref());
            page.set_indicator_tooltip(&group.map(|g| g.name).unwrap_or_default());
            page.set_indicator_activatable(false);
        }
    }

    fn new_group(self: &Rc<Self>, page: &adw::TabPage) {
        let id = self.groups.borrow().iter().map(|g| g.id).max().unwrap_or(0) + 1;
        let color = tab_groups::Color::nth(self.groups_made.get());
        self.groups_made.set(self.groups_made.get() + 1);
        self.groups.borrow_mut().push(Group { id, name: String::new(), color, collapsed: None });
        self.set_group(page, Some(id));
        // name it right away, as in Chrome
        let this = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            let Some(this) = this.upgrade() else { return };
            this.rebuild_chips();
            if let Some(chip) = this.chip(id) {
                this.edit_group(&chip, id);
            }
        });
    }

    fn chip(&self, id: GroupId) -> Option<gtk::Widget> {
        let mut child = self.chips.first_child();
        while let Some(c) = child {
            if c.widget_name() == format!("group-{id}") {
                return Some(c);
            }
            child = c.next_sibling();
        }
        None
    }

    fn collapse(self: &Rc<Self>, id: GroupId) {
        let members = self.members(id);
        let Some(first) = members.first() else { return };
        if self.group(id).is_none_or(|g| g.collapsed.is_some()) {
            return;
        }
        let at = self.tab_view.page_position(first);
        // leave the group's tabs for the nearest other tab, or a new one
        if self.tab_view.selected_page().is_some_and(|p| members.contains(&p)) {
            let n = self.tab_view.n_pages();
            let after = at + members.len() as i32;
            let other = if after < n {
                Some(self.tab_view.nth_page(after))
            } else if at > 0 {
                Some(self.tab_view.nth_page(at - 1))
            } else {
                None
            };
            match other {
                Some(p) => self.tab_view.set_selected_page(&p),
                None => {
                    self.add_tab(&self.new_tab_address(), true);
                }
            }
        }
        self.reordering.set(true);
        for page in &members {
            self.tab_view.transfer_page(page, &self.parking, self.parking.n_pages());
        }
        self.reordering.set(false);
        if let Some(g) = self.groups.borrow_mut().iter_mut().find(|g| g.id == id) {
            g.collapsed = Some(at as u32);
        }
        self.groups_changed();
    }

    fn expand(self: &Rc<Self>, id: GroupId) {
        let pages = self.members(id);
        let Some(at) = self.groups.borrow_mut().iter_mut().find(|g| g.id == id).and_then(|g| g.collapsed.take()) else {
            return;
        };
        let selected = self.tab_view.selected_page();
        let start = (at as i32).min(self.tab_view.n_pages());
        self.reordering.set(true);
        for (position, page) in (start..).zip(&pages) {
            self.parking.transfer_page(page, &self.tab_view, position);
        }
        self.reordering.set(false);
        if let Some(p) = selected {
            self.tab_view.set_selected_page(&p);
        }
        self.groups_changed();
    }

    fn expand_all(self: &Rc<Self>) {
        let ids: Vec<_> = self.groups.borrow().iter().map(|g| g.id).collect();
        for id in ids {
            self.expand(id);
        }
    }

    fn ungroup(self: &Rc<Self>, id: GroupId) {
        self.expand(id);
        for page in self.members(id) {
            self.place_in_group(&page, None);
        }
    }

    fn close_group(self: &Rc<Self>, id: GroupId) {
        self.expand(id);
        for page in self.members(id) {
            self.tab_view.close_page(&page);
        }
    }

    fn edit_group(self: &Rc<Self>, chip: &gtk::Widget, id: GroupId) {
        let Some(group) = self.group(id) else { return };
        let this = Rc::downgrade(self);
        let chip_weak = chip.downgrade();
        tab_groups::editor(
            chip,
            &group,
            Rc::new(move |edit| {
                let Some(this) = this.upgrade() else { return };
                match edit {
                    Edit::Rename(name) => {
                        if let Some(g) = this.groups.borrow_mut().iter_mut().find(|g| g.id == id) {
                            g.name = name.clone();
                        }
                        for page in this.members(id) {
                            this.sync_indicator(&page);
                        }
                        this.groups_changed();
                    }
                    Edit::Recolor(color) => {
                        let Some(old) = this.group(id).map(|g| g.color) else { return };
                        if let Some(g) = this.groups.borrow_mut().iter_mut().find(|g| g.id == id) {
                            g.color = color;
                        }
                        for page in this.members(id) {
                            this.sync_indicator(&page);
                        }
                        // the chip is the editor's parent: restyle it in place
                        if let Some(chip) = chip_weak.upgrade() {
                            chip.remove_css_class(&format!("group-{}", old.name().to_lowercase()));
                            chip.add_css_class(&format!("group-{}", color.name().to_lowercase()));
                        }
                        this.report_to_extensions();
                    }
                    Edit::NewTab => {
                        let tab = this.add_tab(&this.new_tab_address(), true);
                        this.set_group(&this.page_of(tab), Some(id));
                        this.focus_address();
                    }
                    Edit::Ungroup => this.ungroup(id),
                    Edit::Close => this.close_group(id),
                }
            }),
        );
    }

    /// Drops empty groups and redraws the chips (when idle: a chip may be
    /// the parent of the editor that caused the change).
    fn groups_changed(self: &Rc<Self>) {
        let used: Vec<GroupId> = self.tabs.borrow().iter().filter_map(|t| t.group).collect();
        self.groups.borrow_mut().retain(|g| used.contains(&g.id));
        if self.chips_pending.replace(true) {
            return;
        }
        let this = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(this) = this.upgrade() {
                this.rebuild_chips();
            }
        });
    }

    fn rebuild_chips(self: &Rc<Self>) {
        self.chips_pending.set(false);
        self.report_to_extensions();
        while let Some(c) = self.chips.first_child() {
            self.chips.remove(&c);
        }
        let mut groups = self.groups.borrow().clone();
        let place = |g: &Group| match g.collapsed {
            Some(at) => at as f64 - 0.5,
            None => self.members(g.id).first().map_or(f64::MAX, |p| self.tab_view.page_position(p) as f64),
        };
        groups.sort_by(|a, b| place(a).total_cmp(&place(b)));
        for g in &groups {
            let count = self.tabs.borrow().iter().filter(|t| t.group == Some(g.id)).count();
            let chip = tab_groups::chip(g, count);
            chip.set_widget_name(&format!("group-{}", g.id));
            let (this, id) = (Rc::downgrade(self), g.id);
            chip.connect_clicked(move |_| {
                let Some(this) = this.upgrade() else { return };
                if this.group(id).is_some_and(|g| g.collapsed.is_some()) {
                    this.expand(id);
                } else {
                    this.collapse(id);
                }
            });
            let menu = gtk::GestureClick::builder().button(3).build();
            let this = Rc::downgrade(self);
            menu.connect_pressed(move |gesture, _, _, _| {
                let (Some(this), Some(chip)) = (this.upgrade(), gesture.widget()) else { return };
                this.edit_group(&chip, id);
            });
            chip.add_controller(menu);
            self.chips.append(&chip);
        }
        self.chips.set_visible(!groups.is_empty());
    }

    /// A tab the user dragged: into the middle of a group, it joins it; out
    /// of its own group's tabs, it leaves it (a group's only tab takes the
    /// group along).
    fn on_tab_dragged(self: &Rc<Self>, page: &adw::TabPage, position: i32) {
        if self.reordering.get() || page.is_pinned() {
            return;
        }
        let tv = &self.tab_view;
        let at = |i: i32| (i >= 0 && i < tv.n_pages()).then(|| tv.nth_page(i)).and_then(|p| self.group_of(&p));
        let (own, left, right) = (self.group_of(page), at(position - 1), at(position + 1));
        let new = if own.is_some() && (own == left || own == right) {
            own
        } else if left.is_some() && left == right {
            left
        } else if own.is_some() && self.members(own.unwrap_or_default()).len() == 1 {
            own
        } else {
            None
        };
        if new != own {
            self.place_in_group(page, new);
        } else {
            self.groups_changed();
        }
    }

    /// The tabs' right-click menu (rebuilt for the tab it opens on).
    fn connect_tab_menu(self: &Rc<Self>) {
        let actions = gio::SimpleActionGroup::new();
        type TabAction = Box<dyn Fn(&Rc<Inner>, &adw::TabPage, Option<&glib::Variant>)>;
        let add = |name: &str, param: Option<&glib::VariantTy>, f: TabAction| {
            let action = gio::SimpleAction::new(name, param);
            let this = Rc::downgrade(self);
            action.connect_activate(move |_, arg| {
                let Some(this) = this.upgrade() else { return };
                let Some(page) = this.menu_page.borrow().clone() else { return };
                if this.tab_for_page(&page).is_some() {
                    f(&this, &page, arg);
                }
            });
            actions.add_action(&action);
        };
        add(
            "new-right",
            None,
            Box::new(|s, page, _| {
                let group = s.group_of(page);
                let at = s.tab_view.page_position(page);
                let tab = s.add_tab(&s.new_tab_address(), true);
                let new = s.page_of(tab);
                s.move_page(&new, at + 1);
                s.place_in_group(&new, group);
                s.focus_address();
            }),
        );
        add(
            "reload",
            None,
            Box::new(|s, page, _| {
                if let Some(v) = s.tab_for_page(page) {
                    v.reload();
                }
            }),
        );
        add(
            "duplicate",
            None,
            Box::new(|s, page, _| {
                let Some(view) = s.tab_for_page(page) else { return };
                let (group, at) = (s.group_of(page), s.tab_view.page_position(page));
                let tab = s.add_tab(&view.uri(), true);
                let new = s.page_of(tab);
                s.move_page(&new, at + 1);
                s.place_in_group(&new, group);
            }),
        );
        add(
            "pin",
            None,
            Box::new(|s, page, _| {
                if !page.is_pinned() && s.group_of(page).is_some() {
                    s.place_in_group(page, None);
                }
                s.tab_view.set_page_pinned(page, !page.is_pinned());
            }),
        );
        add("group-new", None, Box::new(|s, page, _| s.new_group(page)));
        add(
            "group-add",
            Some(glib::VariantTy::UINT32),
            Box::new(|s, page, arg| {
                if let Some(id) = arg.and_then(|a| a.get::<u32>()) {
                    s.set_group(page, Some(id));
                }
            }),
        );
        add(
            "group-remove",
            None,
            Box::new(|s, page, _| {
                // out of the group's run of tabs, after its last one
                let Some(id) = s.group_of(page) else { return };
                let others: Vec<_> = s.members(id).into_iter().filter(|p| p != page).collect();
                if let Some(last) = others.last() {
                    let (at, last) = (s.tab_view.page_position(page), s.tab_view.page_position(last));
                    s.move_page(page, if at > last { at } else { last });
                }
                s.place_in_group(page, None);
            }),
        );
        add(
            "close",
            None,
            Box::new(|s, page, _| {
                s.tab_view.close_page(page);
            }),
        );
        add(
            "close-others",
            None,
            Box::new(|s, page, _| {
                let tv = &s.tab_view;
                let others: Vec<_> =
                    (0..tv.n_pages()).map(|i| tv.nth_page(i)).filter(|p| p != page && !p.is_pinned()).collect();
                for p in others {
                    tv.close_page(&p);
                }
            }),
        );
        add(
            "close-right",
            None,
            Box::new(|s, page, _| {
                let tv = &s.tab_view;
                let right: Vec<_> = (tv.page_position(page) + 1..tv.n_pages()).map(|i| tv.nth_page(i)).collect();
                for p in right {
                    tv.close_page(&p);
                }
            }),
        );
        self.window.insert_action_group("tab", Some(&actions));

        let menu = gio::Menu::new();
        self.tab_view.set_menu_model(Some(&menu));
        // (libadwaita makes one and keeps it)
        let shown: Rc<glib::WeakRef<gtk::PopoverMenu>> = Rc::default();
        let this = Rc::downgrade(self);
        self.tab_view.connect_setup_menu(move |tv, page| {
            let Some(this) = this.upgrade() else { return };
            // None when the menu closes; the actions may still run after it
            let Some(page) = page else {
                // closed in its submenu, it leaves the focus nowhere: no
                // shortcut worked, nor any key in the menu the next time
                let this = Rc::downgrade(&this);
                glib::timeout_add_local_once(std::time::Duration::from_millis(100), move || {
                    let Some(this) = this.upgrade() else { return };
                    let focus = gtk::prelude::GtkWindowExt::focus(&this.window);
                    if focus.is_none_or(|f| !f.is_mapped() || f.ancestor(gtk::PopoverMenu::static_type()).is_some())
                        && let Some(view) = this.current()
                    {
                        view.grab_focus();
                    }
                });
                return;
            };
            *this.menu_page.borrow_mut() = Some(page.clone());
            // (libadwaita opens it after this)
            let (window, s) = (this.window.downgrade(), shown.clone());
            glib::idle_add_local_once(move || {
                if let Some(menu) = window.upgrade().and_then(|w| ui::open_menu(&w)) {
                    ui::arrows_stay_in(&menu);
                    s.set(Some(&menu));
                }
            });
            menu.remove_all();
            let first = gio::Menu::new();
            first.append(Some("New Tab to the Right"), Some("tab.new-right"));
            menu.append_section(None, &first);
            let groups = gio::Menu::new();
            let own = this.group_of(page);
            if !page.is_pinned() {
                groups.append(Some("Add Tab to New Group"), Some("tab.group-new"));
                let others: Vec<Group> = this.groups.borrow().iter().filter(|g| Some(g.id) != own).cloned().collect();
                if !others.is_empty() {
                    let sub = gio::Menu::new();
                    for (i, g) in others.iter().enumerate() {
                        let label = if g.name.is_empty() {
                            format!("{} group {}", g.color.name(), i + 1)
                        } else {
                            g.name.clone()
                        };
                        let item = gio::MenuItem::new(Some(&label), None);
                        item.set_action_and_target_value(Some("tab.group-add"), Some(&g.id.to_variant()));
                        item.set_icon(&tab_groups::dot(g.color));
                        sub.append_item(&item);
                    }
                    groups.append_submenu(Some("Add Tab to Group"), &sub);
                }
                if own.is_some() {
                    groups.append(Some("Remove from Group"), Some("tab.group-remove"));
                }
                menu.append_section(None, &groups);
            }
            let tab = gio::Menu::new();
            tab.append(Some("Reload"), Some("tab.reload"));
            tab.append(Some("Duplicate"), Some("tab.duplicate"));
            tab.append(Some(if page.is_pinned() { "Unpin" } else { "Pin" }), Some("tab.pin"));
            menu.append_section(None, &tab);
            let close = gio::Menu::new();
            close.append(Some("Reopen Closed Tab"), Some("win.reopen-tab"));
            close.append(Some("Close Tab"), Some("tab.close"));
            close.append(Some("Close Other Tabs"), Some("tab.close-others"));
            if tv.page_position(page) + 1 < tv.n_pages() {
                close.append(Some("Close Tabs to the Right"), Some("tab.close-right"));
            }
            menu.append_section(None, &close);
            if let Some(shown) = shown.upgrade() {
                ui::fill_again(&shown, &menu);
            }
        });

        let this = Rc::downgrade(self);
        self.tab_view.connect_page_reordered(move |_, page, position| {
            if let Some(this) = this.upgrade() {
                this.on_tab_dragged(page, position);
            }
        });
    }

    // ---- the extension host (crate::extension_host) ----

    pub(crate) fn extension_key(&self) -> &str {
        &self.ext_key
    }

    pub(crate) fn gtk_window(&self) -> &adw::ApplicationWindow {
        &self.window
    }

    /// Tells extensions (SplashOS's CEF) this window's state and tabs.
    pub(crate) fn report_to_extensions(&self) {
        if self.session == Session::Normal {
            session::changed();
        }
        if self.ext_key.is_empty() || self.closing.get() {
            return;
        }
        let w = &self.window;
        let state = if w.is_fullscreen() {
            "fullscreen"
        } else if w.is_maximized() {
            "maximized"
        } else {
            "normal"
        };
        let (width, height) = if w.width() > 0 { (w.width(), w.height()) } else { w.default_size() };
        let (tv, parked) = (&self.tab_view, &self.parking);
        let tabs: Vec<i32> = (0..tv.n_pages())
            .map(|i| tv.nth_page(i))
            .chain((0..parked.n_pages()).map(|i| parked.nth_page(i)))
            .filter_map(|page| self.tab_for_page(&page))
            .filter_map(|v| v.browser_id())
            .collect();
        let active = self.current().and_then(|v| v.browser_id()).unwrap_or(0);
        let browser = |t: &Tab| t.view.browser_id();
        let pinned: Vec<i32> = self.tabs.borrow().iter().filter(|t| t.page.is_pinned()).filter_map(browser).collect();
        let grouped: Vec<(i32, GroupId)> =
            self.tabs.borrow().iter().filter_map(|t| Some((browser(t)?, t.group?))).collect();
        let groups: Vec<serde_json::Value> = self
            .groups
            .borrow()
            .iter()
            .filter(|g| grouped.iter().any(|(_, id)| *id == g.id))
            .map(|g| {
                json!({"id": g.id, "title": g.name, "color": g.color.name().to_lowercase(),
                       "collapsed": g.collapsed.is_some()})
            })
            .collect();
        surf_engine::post_host_message(&json!({
            "type": "window",
            "key": self.ext_key,
            "focused": w.is_active(),
            "left": 0, "top": 0, "width": width, "height": height,
            "state": state,
            "kind": if self.popup.get() { "popup" } else { "normal" },
            "tabs": tabs,
            "active": active,
            "private": self.private,
            "pinned": pinned,
            "grouped": grouped,
            "groups": groups,
        }));
    }

    /// The tab of CEF browser `id`.
    pub(crate) fn find_browser(&self, id: i32) -> Option<(adw::TabPage, WebView)> {
        self.tabs.borrow().iter().find(|t| t.view.browser_id() == Some(id)).map(|t| (t.page.clone(), t.view.clone()))
    }

    /// What a new tab shows: the start page from the settings, else an
    /// extension's page that takes the place of the empty one.
    fn new_tab_address(&self) -> String {
        let page = self.prefs.start_page();
        match extensions::new_tab_page() {
            Some(theirs) if page == "about:blank" && !self.private => theirs,
            _ => page,
        }
    }

    // ---- what extensions ask for (extension_host.rs) -------------------

    fn is_parked(&self, page: &adw::TabPage) -> bool {
        (0..self.parking.n_pages()).any(|i| self.parking.nth_page(i) == *page)
    }

    /// Moves a tab to `index` (-1: the end) of `to`, which may be another
    /// window of the same session.
    pub(crate) fn move_tab_to(self: &Rc<Self>, page: &adw::TabPage, to: &Rc<Self>, index: i32) -> Result<(), String> {
        if self.is_parked(page) {
            self.expand_all();
        }
        if Rc::ptr_eq(self, to) {
            let (pinned, all) = (self.tab_view.n_pinned_pages(), self.tab_view.n_pages());
            let (first, last) = if page.is_pinned() { (0, pinned - 1) } else { (pinned, all - 1) };
            let at = if index < 0 { last } else { index.clamp(first, last) };
            self.move_page(page, at);
            // out of its group, or into one, as when the user drags it
            self.on_tab_dragged(page, at);
        } else {
            if self.session != to.session {
                return Err("Tabs can only be moved between windows of the same kind".into());
            }
            let pinned = to.tab_view.n_pinned_pages();
            let at = if index < 0 { to.tab_view.n_pages() } else { index.clamp(pinned, to.tab_view.n_pages()) };
            if page.is_pinned() {
                self.tab_view.set_page_pinned(page, false);
            }
            self.reordering.set(true);
            self.tab_view.transfer_page(page, &to.tab_view, at);
            self.reordering.set(false);
        }
        Ok(())
    }

    /// Moves a tab into a window of its own.
    pub(crate) fn tab_to_new_window(self: &Rc<Self>, page: &adw::TabPage) -> Option<Rc<Self>> {
        let to = window_of_tab_view(&self.open_window_for_tab()?)?;
        self.move_tab_to(page, &to, 0).ok()?;
        to.window.present();
        Some(to)
    }

    pub(crate) fn pin_tab(self: &Rc<Self>, page: &adw::TabPage, pinned: bool) {
        if self.is_parked(page) {
            self.expand_all();
        }
        if pinned {
            self.set_group(page, None);
        }
        self.tab_view.set_page_pinned(page, pinned);
        self.report_to_extensions();
    }

    pub(crate) fn duplicate_tab(self: &Rc<Self>, page: &adw::TabPage) -> Option<WebView> {
        let uri = self.tab_for_page(page)?.uri();
        let at = self.tab_view.page_position(page);
        let group = self.group_of(page);
        let id = self.add_tab(&uri, true);
        let new = self.page_of(id);
        if at >= 0 {
            self.move_page(&new, (at + 1).max(self.tab_view.n_pinned_pages()));
        }
        self.place_in_group(&new, group);
        self.view_of(id)
    }

    /// Puts tabs of this window in a group (None: a new one).
    pub(crate) fn group_tabs(self: &Rc<Self>, pages: &[adw::TabPage], group: Option<GroupId>) -> Result<(), String> {
        let id = match group {
            Some(id) if self.group(id).is_none() => return Err("No such group".into()),
            Some(id) => id,
            None => {
                let id = self.groups.borrow().iter().map(|g| g.id).max().unwrap_or(0) + 1;
                let color = tab_groups::Color::nth(self.groups_made.get());
                self.groups_made.set(self.groups_made.get() + 1);
                self.groups.borrow_mut().push(Group { id, name: String::new(), color, collapsed: None });
                id
            }
        };
        for page in pages {
            if self.is_parked(page) && self.group_of(page) != Some(id) {
                self.expand_all();
            }
            self.set_group(page, Some(id));
        }
        self.report_to_extensions();
        Ok(())
    }

    pub(crate) fn ungroup_tab(self: &Rc<Self>, page: &adw::TabPage) {
        let Some(id) = self.group_of(page) else { return };
        self.expand(id);
        // out of the middle of its group: after the others
        if let Some(last) = self.members(id).last().filter(|l| *l != page) {
            self.move_page(page, self.tab_view.page_position(last));
        }
        self.place_in_group(page, None);
        self.report_to_extensions();
    }

    pub(crate) fn update_group(
        self: &Rc<Self>,
        id: GroupId,
        title: Option<&str>,
        color: Option<&str>,
        collapsed: Option<bool>,
    ) -> Result<(), String> {
        if self.group(id).is_none() {
            return Err("No such group".into());
        }
        if let Some(g) = self.groups.borrow_mut().iter_mut().find(|g| g.id == id) {
            if let Some(title) = title {
                g.name = title.to_owned();
            }
            if let Some(c) = color.and_then(tab_groups::Color::by_name) {
                g.color = c;
            }
        }
        match collapsed {
            Some(true) => self.collapse(id),
            Some(false) => self.expand(id),
            None => {}
        }
        for page in self.members(id) {
            self.sync_indicator(&page);
        }
        self.groups_changed();
        self.report_to_extensions();
        Ok(())
    }

    /// Moves a whole group to `index` (-1: the end) of `to`.
    pub(crate) fn move_group(self: &Rc<Self>, id: GroupId, to: &Rc<Self>, index: i32) -> Result<(), String> {
        let Some(group) = self.group(id) else { return Err("No such group".into()) };
        self.expand(id);
        let members = self.members(id);
        if Rc::ptr_eq(self, to) {
            let (n, count) = (self.tab_view.n_pages(), members.len() as i32);
            let first = self.tab_view.n_pinned_pages();
            let at = if index < 0 { n - count } else { index.clamp(first, (n - count).max(first)) };
            let from = members.first().map_or(0, |p| self.tab_view.page_position(p));
            // one by one, from the side they go to
            for (i, page) in members.iter().enumerate() {
                self.move_page(page, if at > from { at + count - 1 } else { at + i as i32 });
            }
            self.groups_changed();
        } else {
            for (i, page) in members.iter().enumerate() {
                self.move_tab_to(page, to, if index < 0 { -1 } else { index + i as i32 })?;
            }
            to.group_tabs(&members, None)?;
            let new = members.first().and_then(|p| to.group_of(p)).unwrap_or_default();
            to.update_group(new, Some(&group.name), Some(&group.color.name().to_lowercase()), None)?;
        }
        self.report_to_extensions();
        Ok(())
    }

    /// What can be reopened, the last closed first.
    pub(crate) fn recently_closed(max: usize) -> Vec<serde_json::Value> {
        let tab = |t: &ClosedTab| json!({"url": t.uri, "title": t.title, "index": t.position, "pinned": t.pinned});
        CLOSED.with_borrow(|l| {
            let entry = |e: &ClosedEntry| {
                let (tabs, window) = match &e.what {
                    Closed::Tab(t) => (vec![tab(t)], false),
                    Closed::Window(w) => {
                        let tab = |(i, t): (usize, &SavedTab)| {
                            json!({"url": t.url, "title": t.title, "index": i, "pinned": t.pinned})
                        };
                        (w.tabs.iter().enumerate().map(tab).collect(), true)
                    }
                };
                json!({"id": e.id.to_string(), "time": e.time, "tabs": tabs, "window": window})
            };
            l.iter().rev().take(max).map(entry).collect()
        })
    }

    /// Reopens entry `id` (None: the last one): its window, and its tab when
    /// it was one.
    pub(crate) fn restore_closed(self: &Rc<Self>, id: Option<&str>) -> Option<(Rc<Self>, Option<WebView>)> {
        let closed = CLOSED.with_borrow_mut(|l| match id {
            None => l.pop(),
            Some(id) => l.iter().position(|e| e.id.to_string() == id).map(|i| l.remove(i)),
        })?;
        let (window, tab) = self.reopen_entry(closed.what)?;
        let view = tab.and_then(|t| window.view_of(t));
        Some((window, view))
    }

    /// The address a search for `words` goes to.
    pub(crate) fn search_address(&self, words: &str) -> String {
        address::search(words, &self.prefs.search_template())
    }

    pub(crate) fn load_here(self: &Rc<Self>, url: &str) {
        self.open_here(url);
    }

    pub(crate) fn current_view(&self) -> Option<WebView> {
        self.current()
    }

    pub(crate) fn is_private(&self) -> bool {
        self.private
    }

    /// Its pages are being closed.
    pub(crate) fn is_closing(&self) -> bool {
        self.closing.get()
    }

    /// The tabs' titles and pages, for a list to choose from.
    pub(crate) fn tab_list(&self) -> Vec<(String, WebView)> {
        self.tabs.borrow().iter().map(|t| (t.page.title().to_string(), t.view.clone())).collect()
    }

    /// tabs.create: a tab at `index` (-1: at the end).
    pub(crate) fn add_tab_at(self: &Rc<Self>, uri: &str, select: bool, index: i32) -> WebView {
        let id = self.add_tab(uri, select);
        let page = self.page_of(id);
        if index >= 0 && index < self.tab_view.n_pages() - 1 {
            self.move_page(&page, index);
        }
        self.view_of(id).expect("just added")
    }

    pub(crate) fn view_of(&self, id: TabId) -> Option<WebView> {
        self.tabs.borrow().iter().find(|t| t.id == id).map(|t| t.view.clone())
    }

    pub(crate) fn first_view(&self) -> Option<WebView> {
        self.tabs.borrow().first().map(|t| t.view.clone())
    }

    pub(crate) fn activate_page(self: &Rc<Self>, page: &adw::TabPage) {
        // in a collapsed group: open the groups first
        let parked = &self.parking;
        if (0..parked.n_pages()).any(|i| parked.nth_page(i) == *page) {
            self.expand_all();
        }
        self.tab_view.set_selected_page(page);
        self.window.present();
    }

    pub(crate) fn close_tab_page(&self, page: &adw::TabPage) {
        self.tab_view.close_page(page);
    }

    /// Closes the tabs whose address starts with `prefix` (never the window:
    /// an empty tab stays when there were no others).
    pub(crate) fn close_tabs_of(self: &Rc<Self>, prefix: &str) {
        let tabs: Vec<(adw::TabPage, WebView)> =
            self.tabs.borrow().iter().map(|t| (t.page.clone(), t.view.clone())).collect();
        let (gone, kept): (Vec<_>, Vec<_>) = tabs.into_iter().partition(|(_, v)| v.uri().starts_with(prefix));
        if !gone.is_empty() && kept.is_empty() {
            self.add_tab("about:blank", true);
        }
        for (page, view) in gone {
            if (0..self.tab_view.n_pages()).any(|i| self.tab_view.nth_page(i) == page) {
                self.tab_view.close_page(&page);
            } else {
                // in a collapsed group
                view.close();
            }
        }
    }

    /// An extension's popup window: the page alone, no tab strip.
    /// Opens `extension`'s side panel (for the tab `only_tab` alone if
    /// given).
    pub(crate) fn open_side_panel(&self, extension: &str, only_tab: Option<i32>) {
        let name = crate::extensions::loaded()
            .into_iter()
            .find(|e| e.id == extension)
            .map(|e| e.manifest.name)
            .unwrap_or_default();
        self.side_panel.open(extension, &name, only_tab, self.current().as_ref());
    }

    pub(crate) fn close_side_panel(&self, extension: &str) {
        if self.side_panel.extension().as_deref() == Some(extension) {
            self.side_panel.close();
        }
    }

    /// Clicking the action of an extension whose panel opens that way.
    pub(crate) fn toggle_side_panel(&self, extension: &str) {
        if self.side_panel.extension().as_deref() == Some(extension) && self.side_panel.root.is_visible() {
            self.side_panel.close();
        } else {
            self.open_side_panel(extension, None);
        }
    }

    /// The extension changed its panel options.
    pub(crate) fn refresh_side_panel(&self, extension: &str) {
        if self.side_panel.extension().as_deref() == Some(extension) {
            self.side_panel.refresh(self.current().as_ref());
        }
    }

    /// This window, or from one without tabs a normal one of its session
    /// (opened if there is none).
    fn tab_window(self: &Rc<Self>) -> Rc<Inner> {
        if !self.popup.get() {
            return self.clone();
        }
        let open = ALL_WINDOWS.with_borrow(|l| {
            let mut windows = l.iter().rev().filter_map(Weak::upgrade);
            windows.find(|w| w.session == self.session && !w.popup.get() && !w.closing.get())
        });
        let new = || {
            let factory = EMPTY_WINDOW.with_borrow(Clone::clone)?;
            window_of_tab_view(&factory(self.session, None)?)
        };
        open.or_else(new).unwrap_or_else(|| self.clone())
    }

    fn set_web_app(self: &Rc<Self>, app: &WebApp) {
        self.web_app.replace(Some(app.clone()));
        web_apps::name_window(&self.window, &app.app_id());
        self.set_popup_mode();
        // title bar: back, reload, the title, the menu, the window's buttons
        let handle = self.popup_title.parent();
        if let Some((handle, strip)) = handle.and_then(|h| Some((h.clone(), h.parent().and_downcast::<gtk::Box>()?))) {
            let back = ui::icon_button("go-previous-symbolic", "Back");
            back.set_action_name(Some("win.back"));
            self.back_menu(&back, true);
            let reload = ui::icon_button("view-refresh-symbolic", "Reload");
            reload.set_action_name(Some("win.reload"));
            let menu = gtk::MenuButton::builder()
                .icon_name("open-menu-symbolic")
                .tooltip_text("Menu")
                .menu_model(&web_apps::menu())
                .build();
            for b in [back.upcast_ref::<gtk::Widget>(), reload.upcast_ref(), menu.upcast_ref()] {
                b.set_valign(gtk::Align::Center);
                b.set_margin_top(5);
                b.set_margin_bottom(5);
                b.set_margin_start(6);
                b.add_css_class("flat");
            }
            reload.insert_before(&strip, Some(&handle));
            back.insert_before(&strip, Some(&reload));
            // next to the window's buttons; the title takes the room
            let end = strip.last_child().and_downcast::<gtk::WindowHandle>();
            if let Some((end, controls)) = end.and_then(|e| Some((e.clone(), e.child().and_downcast::<gtk::Box>()?))) {
                end.set_hexpand(false);
                menu.insert_before(&controls, controls.last_child().as_ref());
            }
        }
        let window = &self.window;
        let Some(application) = window.application().and_downcast::<adw::Application>() else { return };
        let this = Rc::downgrade(self);
        ui::action(&application, window, "win", "app-in-browser", &[], move || {
            let Some(this) = this.upgrade() else { return };
            if let Some(view) = this.current() {
                let w = this.tab_window();
                w.add_tab(&view.uri(), true);
                w.window.present();
            }
        });
        let (w, app) = (window.downgrade(), app.clone());
        ui::action(&application, window, "win", "app-uninstall", &[], move || {
            if let Some(w) = w.upgrade() {
                web_apps::ask_uninstall(&w, &app);
            }
        });
    }

    pub(crate) fn set_popup_mode(&self) {
        self.popup.set(true);
        self.tab_bar.set_visible(false);
        self.new_tab_button.set_visible(false);
        self.nav.set_visible(false);
        self.popup_title.set_visible(true);
        self.window.bind_property("title", &self.popup_title, "label").sync_create().build();
        self.report_to_extensions();
    }

    fn tab_for_page(&self, page: &adw::TabPage) -> Option<WebView> {
        self.tabs.borrow().iter().find(|t| &t.page == page).map(|t| t.view.clone())
    }

    /// DevTools for the tab in front.
    fn devtools(&self, how: devtools::Open) {
        let Some(page) = self.tab_view.selected_page() else { return };
        self.devtools_for(&page, how);
    }

    fn devtools_for(&self, page: &adw::TabPage, how: devtools::Open) {
        let (Some(view), Some(dock)) = (self.tab_for_page(page), page.child().downcast::<gtk::Paned>().ok()) else {
            return;
        };
        devtools::show(&dock, &view, how);
    }

    fn current(&self) -> Option<WebView> {
        self.tab_view.selected_page().and_then(|p| self.tab_for_page(&p))
    }

    fn focus_address(&self) {
        // in fullscreen: its bars, until the page has the focus again
        if self.browser_fullscreen.get() && !self.current().is_some_and(|v| v.is_fullscreen()) {
            self.fullscreen_pill.hide();
            self.reveal_bars(true);
        }
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
    }

    fn sync_header_if(&self, view: &WebView) {
        if self.current().as_ref() == Some(view) {
            self.sync_header();
        }
    }

    /// Tor windows: a new circuit for the current page's site, then the
    /// page again over it.
    fn new_site_circuit(&self) {
        let Some(view) = self.current() else { return };
        let Some(host) = crate::tor_page::page_host(&view) else { return };
        let v = view.downgrade();
        surf_engine::new_tor_circuit_for_site(&host.clone(), move |had| {
            log::info!("new Tor circuit for {host}: {}", if had { "yes" } else { "it had none" });
            if let Some(v) = v.upgrade() {
                v.reload();
            }
        });
    }

    /// The padlock: shown for web pages, red when the connection isn't safe.
    fn sync_padlock(&self, view: &WebView) {
        if let Some(button) = &self.circuit {
            button.set_visible(crate::tor_page::page_host(view).is_some());
        }
        let icon = site_info::icon(view.security());
        self.entry.set_primary_icon_name(icon.map(|(name, _, _)| name));
        self.entry.set_primary_icon_tooltip_text(icon.map(|(_, tip, _)| tip));
        self.entry.set_primary_icon_activatable(icon.is_some());
        if icon.is_some_and(|(_, _, warn)| warn) {
            self.entry.add_css_class("not-secure");
        } else {
            self.entry.remove_css_class("not-secure");
        }
    }

    fn sync_header(&self) {
        // the Picture-in-Picture button lights up when there is a video
        let pip = self.window.lookup_action("picture-in-picture").and_downcast::<gio::SimpleAction>();
        if let Some(pip) = &pip {
            pip.set_enabled(self.current().is_some_and(|v| v.has_video()));
        }
        let Some(view) = self.current() else {
            self.window.set_title(Some("Surf"));
            return;
        };
        let mut title = view.title();
        if let Some(app) = self.web_app.borrow().as_ref() {
            if let Some(back) = self.window.lookup_action("back").and_downcast::<gio::SimpleAction>() {
                back.set_enabled(view.can_go_back());
            }
            // without an address bar: say so when it is another site
            let (own, now) = (surf_engine::web_origin(&app.url), surf_engine::web_origin(&view.uri()));
            match now.filter(|n| Some(n) != own.as_ref()) {
                Some(other) => title = format!("{} — {title}", other.trim_start_matches("https://")),
                None if title.is_empty() => title = app.name.clone(),
                None => {}
            }
        }
        self.window.set_title(Some(if title.is_empty() { "Surf" } else { &title }));
        // Don't overwrite what the user is typing.
        if !self.entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN) {
            self.entry.set_text(&address_of(&view));
        }
        self.sync_star();
        self.sync_zoom();
        self.sync_padlock(&view);
        if let Some(b) = self.translate.borrow().as_ref() {
            crate::translate::sync(b, &view);
        }
        if let Some(b) = self.reader.borrow().as_ref() {
            crate::reader::sync(b, &view);
        }
        let (icon, tip) = crate::shields::icon(&view.uri());
        self.shield.set_icon_name(icon);
        self.shield.set_tooltip_text(Some(tip));
        self.back.set_sensitive(view.can_go_back());
        self.forward.set_sensitive(view.can_go_forward());
        let (icon, tip) =
            if view.is_loading() { ("process-stop-symbolic", "Stop") } else { ("view-refresh-symbolic", "Reload") };
        self.reload.set_icon_name(icon);
        self.reload.set_tooltip_text(Some(tip));
    }
}

/// What the address bar says of a page: nothing for a new tab.
fn address_of(view: &WebView) -> String {
    let uri = view.uri();
    let blank = uri == "about:blank" || extensions::new_tab_page().is_some_and(|page| page == uri);
    if blank { String::new() } else { uri.to_string() }
}

/// chrome://extensions and its subpages.
pub(crate) fn is_extensions_page(url: &str) -> bool {
    url == "chrome://extensions" || url.starts_with("chrome://extensions/") || url.starts_with("chrome://extensions?")
}

/// A Picture-in-Picture window's size for a `width`×`height` video: about
/// a quarter of a 1080p screen's width, as in other browsers.
fn pip_size(width: i32, height: i32) -> (i32, i32) {
    let (width, height) = (width.max(1) as f64, height.max(1) as f64);
    let w = 480.0_f64;
    let h = (w * height / width).clamp(140.0, 640.0);
    (w as i32, h as i32)
}

/// What a tab drag carries: a type of our own, so only our windows take it.
mod dragged_tab {
    use std::cell::RefCell;

    use gtk::glib;
    use gtk::glib::subclass::prelude::*;

    #[derive(Default)]
    pub struct DraggedTab {
        pub page: RefCell<Option<adw::TabPage>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DraggedTab {
        const NAME: &'static str = "SurfDraggedTab";
        type Type = super::DraggedTab;
    }

    impl ObjectImpl for DraggedTab {}
}

glib::wrapper! {
    pub struct DraggedTab(ObjectSubclass<dragged_tab::DraggedTab>);
}

use gtk::glib::subclass::prelude::ObjectSubclassIsExt;

impl DraggedTab {
    fn new(page: &adw::TabPage) -> Self {
        let tab: Self = glib::Object::new();
        tab.imp().page.replace(Some(page.clone()));
        tab
    }

    fn page(&self) -> Option<adw::TabPage> {
        self.imp().page.borrow().clone()
    }
}

#[cfg(test)]
mod edge_tests {
    #[test]
    fn the_nearest_tab_takes_the_gap() {
        let nearest = |x| super::nearest_span(x, [(11.0, 219.0), (225.0, 433.0), (439.0, 473.0)].into_iter());
        // the screen's corner
        assert_eq!(nearest(0.0), Some(0));
        assert_eq!(nearest(100.0), Some(0));
        // between two tabs
        assert_eq!(nearest(221.0), Some(0));
        assert_eq!(nearest(223.5), Some(1));
        // past the new-tab button: a little, then the window's
        assert_eq!(nearest(480.0), Some(2));
        assert_eq!(nearest(500.0), None);
    }
}

#[cfg(test)]
mod layout_tests {
    #[test]
    fn the_icon_goes() {
        assert_eq!(super::strip_icon("icon:minimize,maximize,close"), ":minimize,maximize,close");
        assert_eq!(super::strip_icon("appmenu,icon:close"), "appmenu:close");
        assert_eq!(super::strip_icon("close,minimize:"), "close,minimize:");
    }
}
