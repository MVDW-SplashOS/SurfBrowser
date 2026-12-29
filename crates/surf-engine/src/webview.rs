//! `WebView`: one CEF browser shown as a GTK widget.
//!
//! Internal tree (the widget uses a BinLayout):
//!   SurfWebView
//!     GtkOverlay
//!       GtkGraphicsOffload > PageFrame    page frames (dmabuf or CPU)
//!       GtkFixed > GtkPicture             popups such as <select> lists
//!
//! The CEF UI thread is the GTK main thread (see pump.rs), so CEF callbacks
//! update the widget directly through the crate-private methods below.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Instant;

use cef::{ImplBrowser, ImplBrowserHost, ImplDictionaryValue, ImplFrame};
use gtk::glib::subclass::Signal;
use gtk::glib::translate::IntoGlib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};

use crate::egl::{Blitter, InPlane};
use crate::frames::{self, Stats};
use crate::keys;
use crate::menu::ContextMenu;
use crate::page_frame::PageFrame;

/// The selected text in the focused frame: a text field's selection, else
/// the document's (nothing from password fields, as in other browsers).
const SELECTION_JS: &str = "(() => { const e = document.activeElement; \
    if (e && (e.tagName === 'TEXTAREA' || e.tagName === 'INPUT') && typeof e.selectionStart === 'number') \
    { return e.type === 'password' ? '' : e.value.substring(e.selectionStart, e.selectionEnd); } \
    return String(window.getSelection()); })()";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum FrameMode {
    #[default]
    Cpu,
    Dmabuf,
}

/// Least and greatest (width, height).
type SizeRange = ((i32, i32), (i32, i32));

/// How long a page may take for its first frame in fullscreen.
const FULLSCREEN_WAIT: std::time::Duration = std::time::Duration::from_millis(400);

/// First frames of a page checked for emptiness; all empty is a failure.
const EMPTY_CHECKS: u32 = 12;
/// GPU frames that fail in a row before giving up on them.
const FAILED_FRAMES: u32 = 5;
/// … and for how long: around a sleep or a resize some fail as well.
const FAILING_FOR: std::time::Duration = std::time::Duration::from_secs(3);
const NO_FRAMES_SECONDS: u32 = 4;

/// GPU frames did not work in this process: new pages draw with CPU frames.
static GPU_FRAMES_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// A GPU frame with something in it was shown: what goes wrong with a page
/// after that (a slow one, a blank one) is not the graphics card.
static GPU_FRAMES_WORKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The GL renderer GPU frames are tried with (for the marker).
static FAILED_RENDERER: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
use std::sync::atomic::Ordering;

type FailedListener = Rc<dyn Fn(bool)>;

thread_local! {
    static FAILED_LISTENERS: RefCell<Vec<FailedListener>> = RefCell::default();
}

/// `f(true)` runs once GPU frames have failed: pages open now draw with CPU
/// frames only after a restart. `f(false)`: they work after all.
pub fn connect_gpu_frames_failed(f: impl Fn(bool) + 'static) {
    FAILED_LISTENERS.with_borrow_mut(|l| l.push(Rc::new(f)));
}

#[cfg(not(test))]
fn cache_dir() -> std::path::PathBuf {
    glib::user_cache_dir().join("surf-browser")
}

#[cfg(not(test))]
fn dri_dir() -> std::path::PathBuf {
    "/dev/dri".into()
}

#[cfg(test)]
use tests::{cache_dir, dri_dir};

/// Kept in the cache with the renderer and the Surf build it failed on: the
/// next start uses CPU frames from the beginning (a new driver, GPU or build
/// tries again; one bad build must not keep the GPU off for good).
fn marker() -> std::path::PathBuf {
    cache_dir().join("gpu-frames-failed")
}

/// This build of Surf: size and time of the program file (the same for every
/// AppImage update otherwise, whose version stays the same).
fn build_stamp() -> String {
    let meta = std::env::current_exe().and_then(std::fs::metadata);
    let time = meta.as_ref().ok().and_then(|m| m.modified().ok());
    let secs = time.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    format!("{} {}", meta.map_or(0, |m| m.len()), secs)
}

/// The marker: the renderer, the build, and the render nodes that failed
/// (with two GPUs; see [`choose_render_node`]).
fn marker_text(renderer: &str, build: &str, nodes: &[String]) -> String {
    format!("{}\n{}\n{}\n", renderer.trim(), build.trim(), nodes.join(" "))
}

/// The render nodes that failed with this build, from the marker.
fn failed_nodes(marker: &str, build: &str) -> Vec<String> {
    let mut lines = marker.lines().skip(1);
    if lines.next().map(str::trim) != Some(build.trim()) {
        return Vec::new();
    }
    lines.next().unwrap_or_default().split_whitespace().map(String::from).collect()
}

pub(crate) fn nodes_that_failed() -> Vec<String> {
    std::fs::read_to_string(marker()).map(|m| failed_nodes(&m, &build_stamp())).unwrap_or_default()
}

/// The GPUs' render nodes (/dev/dri/renderD…).
pub(crate) fn render_nodes() -> Vec<String> {
    let mut nodes: Vec<String> = std::fs::read_dir(dri_dir())
        .map(|d| {
            d.filter_map(Result::ok)
                .filter(|e| e.file_name().to_string_lossy().starts_with("renderD"))
                .map(|e| e.path().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    nodes.sort();
    nodes
}

/// The render node the engine was given.
pub(crate) static RENDER_NODE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Where the last GPU frames worked: tried first at the next start. (Not
/// `gpu-render-node`, from before `cards::plain_buffers`: the card GTK draws
/// on failed for want of that, and a computer's second card stayed awake.)
fn good_node_file() -> std::path::PathBuf {
    cache_dir().join("gpu-frames-worked-on")
}

/// With two GPUs or more, the render node for the engine's frame buffers
/// (Chromium's `render-node-override`): the one frames worked on last,
/// else `gtk`'s (the GPU GTK draws on), else one that did not fail with
/// this build. Frames can work on one GPU and not on another, so a failed one
/// makes the next start try the next. (cards.rs: when it goes away.)
pub fn choose_render_node(gtk: Option<String>) -> Option<String> {
    let nodes = render_nodes();
    if nodes.len() < 2 {
        return None;
    }
    let failed = nodes_that_failed();
    let usable = |n: &String| nodes.contains(n) && !failed.contains(n);
    let good = std::fs::read_to_string(good_node_file()).ok().map(|n| n.trim().to_string());
    let pick = good.filter(usable).or(gtk.filter(usable)).or_else(|| nodes.iter().find(|n| usable(n)).cloned());
    RENDER_NODE.lock().unwrap_or_else(|e| e.into_inner()).clone_from(&pick);
    pick
}

/// A GPU frame with something in it: they work, whatever was thought before.
fn gpu_frames_work() {
    let worked = GPU_FRAMES_WORKED.swap(true, Ordering::Relaxed);
    let failed = GPU_FRAMES_FAILED.swap(false, Ordering::Relaxed);
    if worked && !failed {
        return;
    }
    let node = RENDER_NODE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if failed {
        log::info!("GPU frames work after all");
        let path = marker();
        let left = std::fs::read_to_string(&path).ok().and_then(|m| marker_without(&m, node.as_deref()));
        let _ = match left {
            Some(text) => std::fs::write(&path, text),
            None => std::fs::remove_file(&path),
        };
        tell_failed(false);
    }
    // their render node goes first next time
    let Some(node) = node else { return };
    let path = good_node_file();
    if std::fs::read_to_string(&path).is_ok_and(|n| n.trim() == node) {
        return;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, &node);
    log::info!("GPU frames work on {node}");
}

/// The marker when frames work on `node` after all; None: nothing is left.
fn marker_without(marker: &str, node: Option<&str>) -> Option<String> {
    let mut lines = marker.lines();
    let (renderer, build) = (lines.next()?, lines.next()?);
    let mut failed = failed_nodes(marker, build);
    failed.retain(|n| Some(n.as_str()) != node);
    (!failed.is_empty()).then(|| marker_text(renderer, build, &failed))
}

fn tell_failed(failed: bool) {
    let listeners: Vec<_> = FAILED_LISTENERS.with_borrow(|l| l.clone());
    for f in listeners {
        f(failed);
    }
}

/// What a page's GPU frames say about the graphics card.
#[derive(Default)]
pub(super) struct FrameJudge {
    checked: u32,
    empty: u32,
    errors: u32,
    failing_since: Option<Instant>,
}

impl FrameJudge {
    /// Whether to look into the next frame: a page's first ones, and all
    /// while the card is thought not to work.
    fn wants_check(&self) -> bool {
        self.checked < EMPTY_CHECKS || GPU_FRAMES_FAILED.load(Ordering::Relaxed)
    }

    /// A frame came; `empty` if it was looked into. True: all were empty.
    fn frame(&mut self, empty: Option<bool>) -> bool {
        (self.errors, self.failing_since) = (0, None);
        let Some(empty) = empty else { return false };
        self.checked += 1;
        self.empty += u32::from(empty);
        self.checked == EMPTY_CHECKS && self.empty == EMPTY_CHECKS
    }

    /// A frame failed. True: they have for long enough.
    fn error(&mut self, now: Instant) -> bool {
        self.errors += 1;
        let since = *self.failing_since.get_or_insert(now);
        self.errors >= FAILED_FRAMES && now.duration_since(since) >= FAILING_FOR
    }
}

/// SURF_TEST_NO_FRAMES: frames are dropped while GPU frames are tried, as
/// with a GPU process that cannot draw for us (tests of the fallback).
fn no_frames_test() -> bool {
    std::env::var_os("SURF_TEST_NO_FRAMES").is_some() && !GPU_FRAMES_FAILED.load(Ordering::Relaxed)
}

/// GPU frames failed with this renderer and build, on every render node.
fn failed_before(renderer: &str) -> bool {
    let Ok(marker) = std::fs::read_to_string(marker()) else { return false };
    failed_everywhere(&marker, renderer, &build_stamp(), &render_nodes())
}

fn failed_everywhere(marker: &str, renderer: &str, build: &str, nodes: &[String]) -> bool {
    if marker.lines().next().map(str::trim) != Some(renderer.trim()) {
        return false;
    }
    let failed = failed_nodes(marker, build);
    let same_build = marker.lines().nth(1).map(str::trim) == Some(build.trim());
    same_build && (nodes.len() < 2 || nodes.iter().all(|n| failed.contains(n)))
}

fn gpu_frames_failed(reason: &str) {
    if GPU_FRAMES_FAILED.swap(true, Ordering::Relaxed) {
        return;
    }
    let renderer = FAILED_RENDERER.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let path = marker();
    let build = build_stamp();
    // the nodes that failed before with this build and renderer, and this one
    let before = std::fs::read_to_string(&path).unwrap_or_default();
    let mut failed = if before.lines().next().map(str::trim) == Some(renderer.trim()) {
        failed_nodes(&before, &build)
    } else {
        Vec::new()
    };
    let node = RENDER_NODE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(node) = &node {
        if !failed.contains(node) {
            failed.push(node.clone());
        }
        // it worked there once; not any more
        if std::fs::read_to_string(good_node_file()).is_ok_and(|n| n.trim() == node) {
            let _ = std::fs::remove_file(good_node_file());
        }
    }
    match render_nodes().into_iter().find(|n| node.is_some() && !failed.contains(n)) {
        Some(next) => log::warn!(
            "GPU frames do not work with {renderer} on {} ({reason}): CPU frames now, {next} at the next start",
            node.as_deref().unwrap_or_default()
        ),
        None => log::warn!("GPU frames do not work with {renderer} ({reason}): CPU frames from now on"),
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&path, marker_text(&renderer, &build, &failed)) {
        log::warn!("cannot write {}: {e}", path.display());
    }
    tell_failed(true);
}

mod imp {
    use super::*;

    pub(super) type ReadyCallback = Box<dyn FnOnce(&super::WebView)>;
    pub(super) type WindowFilter = dyn Fn(&super::WebView, &str) -> bool;

    #[derive(Default, glib::Properties)]
    #[properties(wrapper_type = super::WebView)]
    pub struct WebView {
        /// The main frame's URL.
        #[property(get)]
        pub(super) uri: RefCell<String>,
        #[property(get)]
        pub(super) title: RefCell<String>,
        #[property(get)]
        pub(super) is_loading: Cell<bool>,
        #[property(get)]
        pub(super) can_go_back: Cell<bool>,
        #[property(get)]
        pub(super) can_go_forward: Cell<bool>,
        /// The page's icon, once downloaded.
        #[property(get, nullable)]
        pub(super) favicon: RefCell<Option<gdk::Texture>>,
        /// A media element in the page is playing sound (see media.rs).
        #[property(get)]
        pub(super) is_playing_audio: Cell<bool>,
        /// The page asked for fullscreen (a video's fullscreen button): the
        /// window should fill the screen with this view alone.
        #[property(get)]
        pub(super) is_fullscreen: Cell<bool>,
        /// What the page wants; `is_fullscreen` follows once it has a frame
        /// of the new size.
        pub(super) wants_fullscreen: Cell<bool>,
        /// The view's size before the page's fullscreen.
        pub(super) windowed_size: Cell<(i32, i32)>,
        pub(super) fullscreen_switches: Cell<u32>,
        /// Where the page's video was at the last click or key.
        pub(super) video_area: Cell<Option<(Instant, crate::video_area::Area)>>,
        #[property(get, set = Self::set_muted)]
        pub(super) muted: Cell<bool>,
        pub(super) audible_frames: RefCell<std::collections::HashSet<String>>,
        /// Why the page could not be loaded: a Chromium net error (negative;
        /// 0 when it loaded), with `load_error_uri` and `load_error_text`
        /// ("net::ERR_NAME_NOT_RESOLVED"). The UI shows its own page.
        #[property(get)]
        pub(super) load_error: Cell<i32>,
        /// The padlock: how this page was loaded (see [`WebView::certificate`]).
        #[property(get, builder(crate::Security::None))]
        pub(super) security: Cell<crate::Security>,
        pub(super) certificate: RefCell<Option<crate::Certificate>>,
        /// The http:// address while its https:// version loads (HTTPS-First).
        pub(super) https_upgrade: RefCell<Option<String>>,
        #[property(get)]
        pub(super) load_error_uri: RefCell<String>,
        #[property(get)]
        pub(super) load_error_text: RefCell<String>,
        /// A video in the page has loaded: Picture-in-Picture can start.
        #[property(get)]
        pub(super) has_video: Cell<bool>,
        /// A video of the page plays in a Picture-in-Picture window.
        #[property(get)]
        pub(super) is_picture_in_picture: Cell<bool>,
        pub(super) video_frames: RefCell<std::collections::HashMap<String, cef::Frame>>,
        /// The frame whose video is in Picture-in-Picture, and its window.
        pub(super) pip_frame: RefCell<Option<cef::Frame>>,
        pub(super) pip_popup: glib::WeakRef<super::WebView>,

        pub(super) browser: RefCell<Option<cef::Browser>>,
        /// Sized by its page between these (min, max), as Chrome's
        /// extension popups: set_auto_resize().
        pub(super) auto_resize: Cell<Option<super::SizeRange>>,
        /// A page opened this one (window.open, target=_blank).
        pub(super) opened_by_page: Cell<bool>,
        /// The frame with the sign-in field the user is in (logins.rs).
        pub(super) login_frame: RefCell<Option<cef::Frame>>,
        /// The same for an address or card field (forms.rs).
        pub(super) form_frame: RefCell<Option<cef::Frame>>,
        /// The page is translated, with these (translate.rs).
        pub(super) translation: RefCell<Option<Translation>>,
        /// Reasons a page that closes itself has to wait (see `hold_open`).
        pub(super) holds: Cell<u32>,
        pub(super) close_after_holds: Cell<bool>,
        /// Pages in the in-memory private session (set before the browser starts).
        pub(super) private: Cell<bool>,
        /// The profile its cookies and storage are in ("": the default one;
        /// set before the browser starts).
        pub(super) profile: RefCell<String>,
        /// Pages in the Tor session (also private; set before the browser starts).
        pub(super) tor: Cell<bool>,
        pub(super) context_menu: RefCell<Option<ContextMenu>>,
        pub(super) image_words: RefCell<Option<crate::image_text::ImageWords>>,
        pub(super) image_over: RefCell<Option<crate::image_text::ImageWords>>,
        /// Asked before a page's window is made (`set_window_filter`).
        pub(super) window_filter: RefCell<Option<std::rc::Rc<WindowFilter>>>,
        pub(super) creating: Cell<bool>,
        /// CEF was asked for the browser (creating no longer only waits
        /// for the runtime or for Tor).
        pub(super) requested: Cell<bool>,
        pub(super) pending_uri: RefCell<Option<String>>,
        /// A tab that came back: nothing plays before the user clicks or
        /// types in it (quiet.rs).
        pub(super) quiet: Cell<bool>,
        /// Loaded once the page is shown (a restored tab).
        pub(super) deferred: RefCell<Option<String>>,
        /// A small picture of the page as it was last shown (tab previews).
        pub(super) thumbnail: RefCell<Option<gdk::Texture>>,
        pub(super) close_requested: Cell<bool>,
        /// The page may say no ([`super::WebView::try_close`]).
        pub(super) close_asked: Cell<bool>,
        /// No tab to extensions (an extension's popup).
        pub(super) hidden_from_extensions: Cell<bool>,
        /// Became the active tab before its browser existed.
        pub(super) active_for_extensions: Cell<bool>,
        /// Waiting for the browser to exist (`on_browser_ready`).
        pub(super) ready_callbacks: RefCell<Vec<ReadyCallback>>,
        pub(super) closed: Cell<bool>,

        pub(super) size: Cell<(i32, i32)>,
        pub(super) scale: Cell<f64>,
        /// Last pointer position; scroll events carry none.
        pub(crate) fingers: crate::touch::Fingers,
        /// Where the page's accessibility tree is, when someone reads it.
        pub(crate) page_socket: RefCell<Option<gtk::Accessible>>,
        /// How far the page is scrolled.
        pub(crate) scrolled: Cell<(f64, f64)>,
        pub(crate) pointer: Cell<(f64, f64)>,
        pub(crate) dnd: crate::dnd::Target,
        pub(crate) ime: crate::ime::Ime,

        pub(super) overlay: OnceCell<gtk::Overlay>,
        pub(super) picture: OnceCell<PageFrame>,
        pub(super) popup_layer: OnceCell<gtk::Fixed>,
        pub(super) popup: OnceCell<gtk::Picture>,

        pub(super) mode: Cell<FrameMode>,
        pub(super) blitter: RefCell<Option<Blitter>>,
        pub(super) planes: RefCell<Vec<InPlane>>,
        pub(super) cpu_stats: RefCell<Stats>,
        pub(super) dmabuf_stats: RefCell<Stats>,
        pub(super) judge: RefCell<FrameJudge>,
        /// Frame clock ticks: a window not drawn (hidden behind others, on
        /// another workspace) gets none, and then asks for no frames.
        pub(super) ticks: Cell<u64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for WebView {
        const NAME: &'static str = "SurfWebView";
        type Type = super::WebView;
        type ParentType = gtk::Widget;
        type Interfaces = (gtk::Accessible,);

        fn class_init(klass: &mut Self::Class) {
            klass.set_layout_manager_type::<gtk::BinLayout>();
            klass.set_css_name("webview");
            klass.set_accessible_role(gtk::AccessibleRole::Group);
        }
    }

    impl WebView {
        fn set_muted(&self, muted: bool) {
            self.muted.set(muted);
            if let Some(host) = self.browser.borrow().as_ref().and_then(|b| b.host()) {
                host.set_audio_muted(muted as _);
            }
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for WebView {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                vec![
                    // A page asked for a new window (target=_blank, window.open).
                    Signal::builder("new-tab-requested")
                        .param_types([String::static_type(), bool::static_type()])
                        .build(),
                    // A page opened a window (window.open, target=_blank): the
                    // view to show, whose page knows its opener; select it?
                    Signal::builder("page-opened")
                        .param_types([super::WebView::static_type(), bool::static_type()])
                        .build(),
                    // A right-click: the menu is in take_context_menu().
                    Signal::builder("context-menu").build(),
                    // Picture-in-Picture: the popup showing the video, and its
                    // width and height.
                    Signal::builder("picture-in-picture-window")
                        .param_types([super::WebView::static_type(), i32::static_type(), i32::static_type()])
                        .build(),
                    // How a search went: matches, the one in front (1 is the
                    // first; 0: none), and whether the count is final.
                    Signal::builder("find-result")
                        .param_types([i32::static_type(), i32::static_type(), bool::static_type()])
                        .build(),
                    // window.print(): the printing frame's document, or empty
                    // for the whole page.
                    Signal::builder("print-requested").param_types([String::static_type()]).build(),
                    // The user wants to see this page (Picture-in-Picture's
                    // "back to tab").
                    Signal::builder("show-requested").build(),
                    // The user stays on a page that was to close.
                    Signal::builder("close-refused").build(),
                    // The browser is gone; the widget can be dropped.
                    Signal::builder("closed").build(),
                    // Auto-resizing (set_auto_resize): the size the page
                    // laid itself out at, width and height.
                    Signal::builder("auto-resized").param_types([i32::static_type(), i32::static_type()]).build(),
                ]
            })
        }

        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_focusable(true);
            obj.set_focus_on_click(true);
            obj.set_hexpand(true);
            obj.set_vexpand(true);

            // a new size goes to the page right after the layout, not a frame
            // later (and not during it: CEF may call back)
            let weak = obj.downgrade();
            let picture = PageFrame::new(move || {
                let weak = weak.clone();
                glib::idle_add_local_full(glib::Priority::HIGH, move || {
                    if let Some(view) = weak.upgrade() {
                        view.update_size();
                    }
                    glib::ControlFlow::Break
                });
            });
            let offload = gtk::GraphicsOffload::new(Some(&picture));
            offload.set_black_background(true);
            // Until 4.26 (seen up to 4.24.2) GTK asks for a frame callback on
            // the offload's own Wayland surface with every frame, also while
            // nothing is on it. Those are never answered, so each keeps its
            // object id for good, and the 15.7 million there are end Surf
            // after three days (SIGSEGV in wl_proxy_set_queue).
            if gtk::minor_version() < 26 {
                offload.set_enabled(gtk::GraphicsOffloadEnabled::Disabled);
            }
            let popup =
                gtk::Picture::builder().can_shrink(true).content_fit(gtk::ContentFit::Fill).visible(false).build();
            let popup_layer = gtk::Fixed::new();
            popup_layer.put(&popup, 0.0, 0.0);
            popup_layer.set_can_target(false);
            let overlay = gtk::Overlay::builder().child(&offload).build();
            overlay.add_overlay(&popup_layer);
            overlay.set_parent(&*obj);

            let _ = self.overlay.set(overlay);
            let _ = self.picture.set(picture);
            let _ = self.popup_layer.set(popup_layer);
            let _ = self.popup.set(popup);
            self.size.set((1, 1));
            self.scale.set(1.0);
            *self.cpu_stats.borrow_mut() = Stats::new("cpu frames");
            *self.dmabuf_stats.borrow_mut() = Stats::new("dmabuf frames");
            obj.choose_frame_mode();
            obj.connect_input();
            obj.connect_drop();
            obj.track_size();
        }

        fn dispose(&self) {
            if let Some(host) = self.obj().host() {
                host.close_browser(1);
            }
            if let Some(overlay) = self.overlay.get() {
                overlay.unparent();
            }
        }
    }

    impl AccessibleImpl for WebView {
        /// The page, for screen readers (accessibility.rs).
        fn first_accessible_child(&self) -> Option<gtk::Accessible> {
            self.page_socket.borrow().clone().or_else(|| self.parent_first_accessible_child())
        }
    }

    impl WidgetImpl for WebView {
        // A page not on screen is hidden to Chromium, as in Chrome: it stops
        // drawing, and media in a page never shown (a tab opened in the
        // background) waits until it is shown.
        fn map(&self) {
            self.parent_map();
            self.obj().load_deferred();
            if let Some(host) = self.obj().host() {
                host.was_hidden(false as _);
            }
        }

        fn unmap(&self) {
            let view = self.obj();
            view.keep_thumbnail();
            view.end_fullscreen_switch();
            if let Some(host) = view.host() {
                host.was_hidden(true as _);
            }
            self.parent_unmap();
        }
    }
}

glib::wrapper! {
    pub struct WebView(ObjectSubclass<imp::WebView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// Keeps a page from closing itself; see [`WebView::hold_open`].
pub struct HoldOpen(glib::WeakRef<WebView>);

impl Drop for HoldOpen {
    fn drop(&mut self) {
        let Some(view) = self.0.upgrade() else { return };
        let imp = view.imp();
        imp.holds.set(imp.holds.get() - 1);
        if imp.holds.get() == 0 && imp.close_after_holds.take() {
            view.close();
        }
    }
}

impl Default for WebView {
    fn default() -> Self {
        Self::new()
    }
}

thread_local! {
    /// Every view with a browser, for messages to all pages.
    static VIEWS: RefCell<Vec<glib::WeakRef<WebView>>> = const { RefCell::new(Vec::new()) };
}

/// Runs `f` for every view with a page.
pub(crate) fn each_view(f: impl Fn(&WebView)) {
    let views: Vec<WebView> = VIEWS.with_borrow(|v| v.iter().filter_map(|w| w.upgrade()).collect());
    views.iter().for_each(f);
}

/// The view showing CEF's browser `id`.
pub(crate) fn view_by_browser_id(id: i32) -> Option<WebView> {
    VIEWS.with_borrow(|views| views.iter().filter_map(|v| v.upgrade()).find(|v| v.browser_id() == Some(id)))
}

/// Certificate errors the user chose to ignore, until the browser closes:
/// (session, host, error code); see [`WebView::session`].
static CERT_EXCEPTIONS: std::sync::Mutex<Vec<(u8, String, i32)>> = std::sync::Mutex::new(Vec::new());

fn host_of(uri: &str) -> Option<String> {
    glib::Uri::parse(uri, glib::UriFlags::NONE).ok()?.host().map(|h| h.to_lowercase())
}

pub(crate) fn certificate_allowed(session: u8, uri: &str, code: i32) -> bool {
    let Some(host) = host_of(uri) else { return false };
    CERT_EXCEPTIONS.lock().is_ok_and(|e| e.iter().any(|(p, h, c)| *p == session && *h == host && *c == code))
}

type Translation = std::rc::Rc<[crate::translate::TranslationModel]>;

/// The load error of a page whose process ended (beyond Chromium's codes).
pub const PAGE_CRASHED: i32 = -10_001;
/// The same, for want of memory.
pub const PAGE_OUT_OF_MEMORY: i32 = -10_002;

/// Width of [`WebView::thumbnail`], in pixels.
pub const THUMBNAIL_WIDTH: f32 = 480.0;

/// Chrome's zoom steps, in percent.
pub const ZOOM_STEPS: [u32; 17] = [25, 33, 50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400, 500];

/// Chromium's zoom level is a power of 1.2.
fn level_to_percent(level: f64) -> u32 {
    (1.2f64.powf(level) * 100.0).round() as u32
}

pub(crate) fn percent_to_level(percent: u32) -> f64 {
    if percent == 100 { 0.0 } else { (percent as f64 / 100.0).ln() / 1.2f64.ln() }
}

/// Whether `code` is a certificate error (net_error_list.h: -200 to -299).
pub fn is_certificate_error(code: i32) -> bool {
    (-299..=-200).contains(&code)
}

/// The browsers of every open view.
pub(crate) fn all_browsers() -> Vec<cef::Browser> {
    VIEWS.with_borrow(|v| v.iter().filter_map(|w| w.upgrade()?.cef_browser()).collect())
}

impl WebView {
    pub fn new() -> Self {
        glib::Object::new()
    }

    /// A page in the private session: no cookies, storage, cache or history
    /// outlive it (see [`crate::end_private_session`]).
    pub fn new_private() -> Self {
        let view = Self::new();
        view.imp().private.set(true);
        view
    }

    /// A page in a profile of its own: what it keeps (cookies, storage,
    /// cache) is in the folder `name` in [`crate::Config`]'s, apart from
    /// other profiles and on disk. For apps with more than one account of a
    /// website. `name`: a-z, 0-9 and "-", or the page is never made.
    pub fn new_in_profile(name: &str) -> Self {
        let view = Self::new();
        view.imp().profile.replace(name.into());
        view
    }

    pub(crate) fn profile(&self) -> Option<String> {
        Some(self.imp().profile.borrow().clone()).filter(|p| !p.is_empty())
    }

    pub fn is_private(&self) -> bool {
        self.imp().private.get()
    }

    /// A page in the Tor session: private, and loaded through Tor (see
    /// [`crate::end_tor_session`]). It loads once Tor is connected.
    pub fn new_tor() -> Self {
        let view = Self::new_private();
        view.imp().tor.set(true);
        view
    }

    pub fn is_tor(&self) -> bool {
        self.imp().tor.get()
    }

    /// Which session the page is in (keys of per-session exceptions).
    pub(crate) fn session(&self) -> u8 {
        match (self.is_private(), self.is_tor()) {
            (_, true) => 2,
            (true, false) => 1,
            _ => 0,
        }
    }

    /// What the last right-click hit (taken once, in the `context-menu` handler).
    pub fn take_context_menu(&self) -> Option<ContextMenu> {
        self.imp().context_menu.take()
    }

    pub fn connect_context_menu<F: Fn(&Self, &ContextMenu) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_local("context-menu", false, move |values| {
            let view = values[0].get::<Self>().expect("WebView");
            if let Some(menu) = view.take_context_menu() {
                f(&view, &menu);
            }
            None
        })
    }

    fn focused_frame(&self) -> Option<cef::Frame> {
        self.imp().browser.borrow().as_ref().and_then(|b| b.focused_frame().or_else(|| b.main_frame()))
    }

    /// Evaluates a JavaScript expression in the main frame; `done` gets its
    /// value as a string (`None` if it threw or the page went away first,
    /// in which case `done` may never run).
    pub fn evaluate(&self, expression: &str, done: impl FnOnce(Option<String>) + 'static) {
        if let Some(frame) = self.imp().browser.borrow().as_ref().and_then(|b| b.main_frame()) {
            crate::query::eval(&frame, expression, done);
        }
    }

    // Editing. With SplashOS's CEF the page copies and pastes itself
    // (clipboard.rs); a stock one's clipboard does not reach the desktop's
    // from a windowless browser: text then goes through GTK's here.

    /// Copies the selection to the clipboard.
    pub fn copy(&self) {
        if crate::clipboard::ready() {
            return self.focused_frame().iter().for_each(|f| f.copy());
        }
        self.selection_to_clipboard(false);
    }

    /// Copies the selection to the clipboard and deletes it.
    pub fn cut(&self) {
        if crate::clipboard::ready() {
            return self.focused_frame().iter().for_each(|f| f.cut());
        }
        self.selection_to_clipboard(true);
    }

    fn selection_to_clipboard(&self, delete: bool) {
        let Some(frame) = self.focused_frame() else { return };
        let weak = self.downgrade();
        crate::query::eval(&frame.clone(), SELECTION_JS, move |text| {
            let (Some(view), Some(text)) = (weak.upgrade(), text) else { return };
            if text.is_empty() {
                return;
            }
            WidgetExt::clipboard(&view).set_text(&text);
            if delete {
                frame.del();
            }
        });
    }

    /// Inserts the clipboard's text where the caret is.
    pub fn paste(&self) {
        if crate::clipboard::ready() {
            let view = self.downgrade();
            return crate::clipboard::when_read(move || {
                if let Some(frame) = view.upgrade().and_then(|v| v.focused_frame()) {
                    frame.paste();
                }
            });
        }
        self.paste_text();
    }

    /// The clipboard's text without its looks.
    fn paste_text(&self) {
        let weak = self.downgrade();
        let clipboard = WidgetExt::clipboard(self);
        glib::spawn_future_local(async move {
            let text = crate::clipboard::text(&clipboard).await;
            let (Some(view), Some(text)) = (weak.upgrade(), text) else { return };
            view.insert_text(&text);
        });
    }

    /// Types `text` into the focused field, replacing its selection.
    pub fn insert_text(&self, text: &str) {
        if let Some(host) = self.host() {
            let none = cef::Range { from: u32::MAX, to: u32::MAX };
            host.ime_commit_text(Some(&text.into()), Some(&none), 0);
        }
    }

    /// Puts `text` on the clipboard (links, image addresses).
    pub fn copy_text(&self, text: &str) {
        WidgetExt::clipboard(self).set_text(text);
    }

    pub fn undo(&self) {
        if let Some(f) = self.focused_frame() {
            f.undo();
        }
    }

    pub fn redo(&self) {
        if let Some(f) = self.focused_frame() {
            f.redo();
        }
    }

    pub fn delete_selection(&self) {
        if let Some(f) = self.focused_frame() {
            f.del();
        }
    }

    pub fn select_all(&self) {
        if let Some(f) = self.focused_frame() {
            f.select_all();
        }
    }

    /// Downloads `url` (an image, a link) as a link on the page would: through
    /// the download handler.
    pub fn download_url(&self, url: &str) {
        if let Some(host) = self.host() {
            host.start_download(Some(&url.into()));
        }
    }

    // ---- public API ------------------------------------------------------

    pub fn load_uri(&self, uri: &str) {
        let imp = self.imp();
        if imp.closed.get() || imp.close_requested.get() {
            return;
        }
        imp.deferred.take();
        let frame = imp.browser.borrow().as_ref().and_then(|b| b.main_frame());
        match frame {
            Some(frame) => frame.load_url(Some(&uri.into())),
            None => {
                *imp.pending_uri.borrow_mut() = Some(uri.to_owned());
                self.ensure_browser();
            }
        }
    }

    pub fn go_back(&self) {
        if let Some(b) = self.imp().browser.borrow().as_ref() {
            b.go_back();
        }
    }

    pub fn go_forward(&self) {
        if let Some(b) = self.imp().browser.borrow().as_ref() {
            b.go_forward();
        }
    }

    pub fn reload(&self) {
        self.load_deferred();
        if let Some(b) = self.imp().browser.borrow().as_ref() {
            b.reload();
        }
    }

    /// Reloads with everything fetched anew, nothing from the cache.
    pub fn reload_ignore_cache(&self) {
        self.load_deferred();
        if let Some(b) = self.imp().browser.borrow().as_ref() {
            b.reload_ignore_cache();
        }
    }

    /// Empties the browser's cache (all sites', as Chrome does; cookies and
    /// site data stay), then reloads.
    pub fn empty_cache_and_reload(&self) {
        let Some(devtools) = self.devtools() else { return self.reload_ignore_cache() };
        let view = self.downgrade();
        devtools.call("Network.clearBrowserCache", serde_json::json!({}), move |r| {
            if let Err(e) = r {
                log::warn!("cannot empty the cache: {e}");
            }
            if let Some(view) = view.upgrade() {
                view.reload_ignore_cache();
            }
        });
        // the session has to be there for the answer; without one by then
        // its end answers, and the page reloads all the same
        glib::timeout_add_local_once(std::time::Duration::from_secs(10), move || drop(devtools));
    }

    /// The page's zoom in percent. Chrome keeps zoom per site: the
    /// site's other pages and tabs follow, and it holds for next time.
    pub fn zoom_percent(&self) -> u32 {
        self.host().map(|h| level_to_percent(h.zoom_level())).unwrap_or(100)
    }

    pub fn set_zoom_percent(&self, percent: u32) {
        if let Some(h) = self.host() {
            // (0 is CEF's word for the default, which may be another)
            let level = percent_to_level(percent);
            h.set_zoom_level(if level == 0.0 && h.default_zoom_level() != 0.0 { 1e-6 } else { level });
        }
    }

    /// Back to the default zoom.
    pub fn reset_zoom(&self) {
        if let Some(h) = self.host() {
            h.set_zoom_level(0.0);
        }
    }

    /// One of Chrome's zoom steps up (`up`) or down; returns the new zoom.
    pub fn zoom_step(&self, up: bool) -> u32 {
        let now = self.zoom_percent();
        let next = if up {
            ZOOM_STEPS.iter().copied().find(|&p| p > now).unwrap_or(now)
        } else {
            ZOOM_STEPS.iter().rev().copied().find(|&p| p < now).unwrap_or(now)
        };
        self.set_zoom_percent(next);
        next
    }

    // ---- find in page ------------------------------------------------------

    /// Highlights `text` in the page and goes to the next match (`forward`)
    /// or the one before; `new`: the first search for this text.
    /// "find-result" tells how it went.
    pub fn find(&self, text: &str, forward: bool, new: bool) {
        if let Some(h) = self.host().filter(|_| !text.is_empty()) {
            h.find(Some(&text.into()), forward as _, 0, !new as _);
        }
    }

    /// Ends the search; the match in front stays selected (`keep`).
    pub fn stop_finding(&self, keep: bool) {
        if let Some(h) = self.host() {
            h.stop_finding(!keep as _);
        }
    }

    pub(crate) fn find_result(&self, count: i32, active: i32, last: bool) {
        self.emit_by_name::<()>("find-result", &[&count, &active, &last]);
    }

    /// See "find-result": (view, matches, the one in front, final).
    pub fn connect_find_result<F: Fn(&Self, i32, i32, bool) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_local("find-result", false, move |v| {
            let view = v[0].get::<Self>().expect("WebView");
            f(&view, v[1].get().expect("count"), v[2].get().expect("active"), v[3].get().expect("final"));
            None
        })
    }

    // ---- spelling ----------------------------------------------------------

    /// Puts `word` in place of the misspelled one (see
    /// [`ContextMenu::misspelled`]).
    pub fn replace_misspelling(&self, word: &str) {
        if let Some(h) = self.host() {
            h.replace_misspelling(Some(&word.into()));
        }
    }

    /// `word` is right from now on.
    pub fn add_word_to_dictionary(&self, word: &str) {
        if let Some(h) = self.host() {
            h.add_word_to_dictionary(Some(&word.into()));
        }
    }

    // ---- printing (print.rs) -----------------------------------------------

    /// Writes the page to `path` as a PDF for `paper`; `done` gets whether
    /// that worked.
    pub fn print_to_pdf(&self, path: &std::path::Path, paper: crate::Paper, done: impl FnOnce(bool) + 'static) {
        match self.host() {
            Some(h) => crate::print::to_pdf(&h, path, paper, Box::new(done)),
            None => done(false),
        }
    }

    pub(crate) fn print_requested(&self, html: &str) {
        self.emit_by_name::<()>("print-requested", &[&html.to_owned()]);
    }

    /// The page called `window.print()`: gets the document of the frame
    /// that did, empty for the page itself.
    pub fn connect_print_requested<F: Fn(&Self, &str) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_local("print-requested", false, move |v| {
            f(&v[0].get::<Self>().expect("WebView"), &v[1].get::<String>().expect("html"));
            None
        })
    }

    /// A page closing itself (`window.close()`) stays until the guard is
    /// dropped. [`WebView::close`] doesn't wait.
    pub fn hold_open(&self) -> HoldOpen {
        self.imp().holds.set(self.imp().holds.get() + 1);
        HoldOpen(self.downgrade())
    }

    pub(crate) fn close_must_wait(&self) -> bool {
        let imp = self.imp();
        let wait = imp.holds.get() > 0 && !imp.close_requested.get() && !imp.close_asked.get();
        imp.close_after_holds.set(wait);
        wait
    }

    pub(crate) fn set_login_frame(&self, frame: Option<cef::Frame>) {
        self.imp().login_frame.replace(frame);
    }

    /// Puts a saved sign-in into the form the user is in, if that is still
    /// `origin`'s (see [`crate::LoginEvent::Field`]).
    pub fn fill_login(&self, origin: &str, username: &str, password: &str) {
        if let Some(frame) = self.imp().login_frame.borrow().as_ref() {
            crate::logins::fill(frame, origin, username, password);
        }
    }

    pub(crate) fn set_image_words(&self, words: Option<crate::image_text::ImageWords>) {
        self.imp().image_words.replace(words);
    }

    pub(crate) fn image_words(&self) -> Option<crate::image_text::ImageWords> {
        self.imp().image_words.borrow().clone()
    }

    pub(crate) fn set_image_over(&self, translation: Option<crate::image_text::ImageWords>) {
        self.imp().image_over.replace(translation);
    }

    pub(crate) fn image_over(&self) -> Option<crate::image_text::ImageWords> {
        self.imp().image_over.borrow().clone()
    }

    pub(crate) fn set_translation(&self, models: Option<Translation>) {
        self.imp().translation.replace(models);
    }

    pub(crate) fn translation(&self) -> Option<Translation> {
        self.imp().translation.borrow().clone()
    }

    pub(crate) fn set_form_frame(&self, frame: Option<cef::Frame>) {
        self.imp().form_frame.replace(frame);
    }

    /// Fills the form the user is in, if that is still `origin`'s: values by
    /// the names of HTML's autocomplete (see [`crate::FormEvent::Field`]).
    pub fn fill_form(&self, origin: &str, values: &std::collections::BTreeMap<String, String>) {
        if let Some(frame) = self.imp().form_frame.borrow().as_ref() {
            crate::forms::fill(frame, origin, values);
        }
    }

    /// Another page of the same session (private, Tor).
    pub fn new_sibling(&self) -> Self {
        match (self.is_tor(), self.is_private()) {
            (true, _) => Self::new_tor(),
            (_, true) => Self::new_private(),
            _ => Self::new_in_profile(&self.imp().profile.borrow()),
        }
    }

    pub fn stop_loading(&self) {
        if let Some(b) = self.imp().browser.borrow().as_ref() {
            b.stop_load();
        }
    }

    /// Closes the page unless it asks "Leave site?" and the user stays:
    /// `close-refused` instead of `closed` then.
    pub fn try_close(&self) {
        let imp = self.imp();
        let Some(host) = self.host() else { return self.close() };
        if !imp.closed.get() && !imp.close_requested.get() && !imp.close_asked.replace(true) {
            host.close_browser(0);
        }
    }

    /// The user stays on the page, which asked before it closed.
    pub(crate) fn close_refused(&self) {
        if self.imp().close_asked.replace(false) {
            self.emit_by_name::<()>("close-refused", &[]);
        }
    }

    /// It closes whatever the page says, which is not asked.
    pub(crate) fn must_close(&self) -> bool {
        self.imp().close_requested.get()
    }

    /// Whether the page is asked if it can close.
    pub fn is_asked_to_close(&self) -> bool {
        self.imp().close_asked.get()
    }

    pub fn connect_close_refused<F: Fn(&Self) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_local("close-refused", false, move |values| {
            f(&values[0].get::<Self>().expect("WebView"));
            None
        })
    }

    /// Shows this page to the user (its tab selected, its window raised).
    pub fn request_show(&self) {
        self.emit_by_name::<()>("show-requested", &[]);
    }

    /// Closes the page, without asking it. `closed` is emitted once the
    /// browser is gone (immediately if it never started).
    pub fn close(&self) {
        let imp = self.imp();
        if imp.closed.get() || imp.close_requested.replace(true) {
            return;
        }
        match self.host() {
            Some(host) => host.close_browser(1),
            // CEF is making it: closed in attach_browser
            None if imp.creating.get() && imp.requested.get() => {}
            // still waiting (for Tor, say): it is never made
            None => self.browser_closed(),
        }
    }

    /// The user has this page in front: it is the active tab to extensions
    /// (with SplashOS's CEF, see `extension_tabs`).
    pub fn set_active_for_extensions(&self) {
        match self.cef_browser() {
            Some(b) => {
                crate::extension_tabs::set_active_tab(b.identifier());
            }
            None => self.imp().active_for_extensions.set(true),
        }
    }

    /// This page is no tab to extensions (an extension's popup). Call before
    /// loading.
    pub fn hide_from_extensions(&self) {
        self.imp().hidden_from_extensions.set(true);
        if let Some(b) = self.cef_browser() {
            crate::extension_tabs::hide_from_extensions(b.identifier());
        }
    }

    /// CEF's id of this page's browser, once it exists.
    pub fn browser_id(&self) -> Option<i32> {
        self.cef_browser().map(|b| b.identifier())
    }

    /// Runs `f` once the browser exists (now, if it does).
    pub fn on_browser_ready(&self, f: impl FnOnce(&Self) + 'static) {
        if self.cef_browser().is_some() {
            f(self);
        } else {
            self.imp().ready_callbacks.borrow_mut().push(Box::new(f));
        }
    }

    /// Tells an extension its toolbar button was clicked with this page in
    /// front (`action.onClicked`); false when this CEF cannot.
    pub fn run_extension_action(&self, extension_id: &str) -> bool {
        self.cef_browser().is_some_and(|b| crate::extension_tabs::action_clicked(b.identifier(), extension_id))
    }

    /// A page wants `uri` in a new tab: `select` it, or open it behind the
    /// current one (middle click, Ctrl+click).
    pub fn connect_new_tab_requested<F: Fn(&Self, &str, bool) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_local("new-tab-requested", false, move |values| {
            let view = values[0].get::<Self>().expect("WebView");
            let uri = values[1].get::<String>().expect("uri");
            let select = values[2].get::<bool>().expect("select");
            f(&view, &uri, select);
            None
        })
    }

    /// A page opened a window: show `popup` (a tab), selected or behind. Its
    /// page has `window.opener`, which sign-in and payment windows report
    /// back to. Without a handler, "new-tab-requested" gets the address.
    pub fn connect_page_opened<F: Fn(&Self, &Self, bool) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_local("page-opened", false, move |values| {
            let view = values[0].get::<Self>().expect("WebView");
            let popup = values[1].get::<Self>().expect("popup");
            f(&view, &popup, values[2].get().expect("select"));
            None
        })
    }

    /// Asks `f` before the page opens a window at an address ("" or
    /// about:blank: the page fills it). False: it is not opened, and nothing
    /// of it is loaded; `f` may hand the address to another app.
    pub fn set_window_filter(&self, f: impl Fn(&Self, &str) -> bool + 'static) {
        self.imp().window_filter.replace(Some(std::rc::Rc::new(f)));
    }

    pub(crate) fn may_open(&self, uri: &str) -> bool {
        let filter = self.imp().window_filter.borrow().clone();
        filter.is_none_or(|f| f(self, uri))
    }

    /// Whether a page opened this one: its address may stay about:blank
    /// while the opener writes into it.
    pub fn opened_by_page(&self) -> bool {
        self.imp().opened_by_page.get()
    }

    /// The view for a window the page opens, if the UI shows such.
    pub(crate) fn open_page(&self, select: bool, prepare: impl FnOnce(&Self)) -> bool {
        use glib::translate::IntoGlib as _;
        let signal = glib::subclass::SignalId::lookup("page-opened", Self::static_type()).expect("a signal");
        // SAFETY: a live object and a signal of its type
        let handled = unsafe {
            glib::gobject_ffi::g_signal_has_handler_pending(
                glib::translate::ToGlibPtr::<*mut glib::gobject_ffi::GObject>::to_glib_none(
                    self.upcast_ref::<glib::Object>(),
                )
                .0,
                signal.into_glib(),
                0,
                glib::ffi::GFALSE,
            )
        } != glib::ffi::GFALSE;
        if !handled {
            return false;
        }
        let popup = Self::new_popup(self);
        popup.imp().opened_by_page.set(true);
        prepare(&popup);
        self.emit_by_name::<()>("page-opened", &[&popup, &select]);
        true
    }

    /// A page's video went to Picture-in-Picture: `popup` shows it, to be
    /// put in a small window (closing that ends it); the video is
    /// `width`×`height`. See pip.rs.
    pub fn connect_picture_in_picture_window<F: Fn(&Self, &Self, i32, i32) + 'static>(
        &self,
        f: F,
    ) -> glib::SignalHandlerId {
        self.connect_local("picture-in-picture-window", false, move |values| {
            let view = values[0].get::<Self>().expect("WebView");
            let popup = values[1].get::<Self>().expect("popup");
            f(&view, &popup, values[2].get().expect("width"), values[3].get().expect("height"));
            None
        })
    }

    /// The user wants this page shown (its tab selected, its window raised).
    pub fn connect_show_requested<F: Fn(&Self) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_local("show-requested", false, move |values| {
            f(&values[0].get::<Self>().expect("WebView"));
            None
        })
    }

    /// Picture-in-Picture for the page's video (the one playing `source`, or
    /// the largest), or back out of it.
    pub fn toggle_picture_in_picture(&self, source: Option<&str>) {
        let imp = self.imp();
        let script = crate::pip::toggle_js(source);
        let js = cef::CefString::from(script.as_str());
        let host = self.host();
        let run = |frame: &cef::Frame| {
            // Opening the window needs a user gesture (Alt+P, a toolbar
            // button are not page input): DevTools can give one
            if let (true, Some(host), Some(mut params)) = (frame.is_main() == 1, &host, cef::dictionary_value_create())
            {
                params.set_string(Some(&"expression".into()), Some(&js));
                params.set_bool(Some(&"userGesture".into()), 1);
                if host.execute_dev_tools_method(0, Some(&"Runtime.evaluate".into()), Some(&mut params)) > 0 {
                    return;
                }
            }
            self.run_as_clicked(frame.clone(), script.clone())
        };
        if imp.is_picture_in_picture.get() {
            if let Some(frame) = imp.pip_frame.borrow().as_ref().filter(|f| f.is_valid() == 1) {
                run(frame);
                return;
            }
            self.close_picture_in_picture();
            return;
        }
        let frames: Vec<cef::Frame> =
            imp.video_frames.borrow().values().filter(|f| f.is_valid() == 1).cloned().collect();
        if source.is_some() {
            // the frame that has it says so
            frames.iter().for_each(run);
        } else if let Some(frame) = frames.iter().find(|f| f.is_main() == 1).or(frames.first()) {
            run(frame);
        }
    }

    fn close_picture_in_picture(&self) {
        if let Some(popup) = self.imp().pip_popup.upgrade() {
            popup.close();
        }
    }

    /// A view for a window a page opens (CEF makes its browser right after).
    pub(crate) fn new_popup(opener: &Self) -> Self {
        let view = Self::new();
        view.imp().private.set(opener.is_private());
        view.imp().tor.set(opener.is_tor());
        view.imp().profile.replace(opener.imp().profile.borrow().clone());
        view.imp().creating.set(true);
        view.imp().requested.set(true);
        view
    }

    pub(crate) fn picture_in_picture_window(&self, popup: &Self, (width, height): (i32, i32)) {
        // one at a time, as in other browsers
        self.close_picture_in_picture();
        self.imp().pip_popup.set(Some(popup));
        self.emit_by_name::<()>("picture-in-picture-window", &[popup, &width, &height]);
    }

    /// The site's certificate, for HTTPS pages.
    pub fn certificate(&self) -> Option<crate::Certificate> {
        self.imp().certificate.borrow().clone()
    }

    /// Whether the user continued past a certificate error on this site.
    pub fn has_certificate_exception(&self) -> bool {
        let Some(host) = host_of(&self.uri()) else { return false };
        let private = self.session();
        CERT_EXCEPTIONS.lock().is_ok_and(|e| e.iter().any(|(p, h, _)| *p == private && *h == host))
    }

    /// Forgets this site's certificate exceptions (the page is reloaded).
    pub fn revoke_certificate_exception(&self) {
        let Some(host) = host_of(&self.uri()) else { return };
        let private = self.session();
        if let Ok(mut e) = CERT_EXCEPTIONS.lock() {
            e.retain(|(p, h, _)| !(*p == private && *h == host));
        }
        // Chromium remembers the choice as well, and keeps using the
        // connection it has. (All sites' go; for the others ours, above,
        // answers when it asks again.)
        if let Some(context) = self.host().and_then(|h| h.request_context()) {
            crate::clear::forget_certificates(&context);
        }
        self.reload();
    }

    fn update_security(&self) {
        let imp = self.imp();
        let Some(browser) = self.cef_browser() else { return };
        let uri = self.uri();
        let cert_error = is_certificate_error(imp.load_error.get());
        let (security, cert) = crate::security::of(&browser, &uri, cert_error, self.has_certificate_exception());
        let changed = *imp.certificate.borrow() != cert;
        imp.certificate.replace(cert);
        if imp.security.replace(security) != security || changed {
            self.notify_security();
        }
    }

    pub(crate) fn https_upgrade(&self) -> Option<String> {
        self.imp().https_upgrade.borrow().clone()
    }

    pub(crate) fn set_https_upgrade(&self, http: Option<String>) {
        self.imp().https_upgrade.replace(http);
    }

    /// The https:// version of `http` doesn't work (`why`): the UI asks.
    pub(crate) fn https_upgrade_failed(&self, http: &str, why: &str) {
        self.set_https_upgrade(None);
        self.set_load_error(crate::HTTPS_UNAVAILABLE, http, why);
    }

    /// After [`crate::HTTPS_UNAVAILABLE`]: open the site over http://, and
    /// its other pages too, until the browser closes.
    pub fn continue_over_http(&self) {
        let uri = self.load_error_uri();
        if self.load_error() == crate::HTTPS_UNAVAILABLE {
            crate::https_first::allow(&uri, self.session());
            self.load_uri(&uri);
        }
    }

    /// After a dangerous site warning: open it anyway, and its other pages
    /// too, until the browser closes.
    pub fn continue_to_dangerous_site(&self) {
        let uri = self.load_error_uri();
        if matches!(self.load_error(), crate::DANGEROUS_MALWARE | crate::DANGEROUS_PHISHING) {
            crate::safe_browsing::allow(&uri, self.session());
            self.load_uri(&uri);
        }
    }

    /// After a certificate error: load the page anyway, and accept this
    /// error from this site until the browser closes.
    pub fn continue_despite_certificate_error(&self) {
        let code = self.load_error();
        let uri = self.load_error_uri();
        let Some(host) = host_of(&uri).filter(|_| is_certificate_error(code)) else { return };
        if let Ok(mut e) = CERT_EXCEPTIONS.lock() {
            e.push((self.session(), host, code));
        }
        self.load_uri(&uri);
    }

    pub(crate) fn set_load_error(&self, code: i32, uri: &str, text: &str) {
        let imp = self.imp();
        if imp.load_error.get() == code && *imp.load_error_uri.borrow() == uri {
            return;
        }
        *imp.load_error_uri.borrow_mut() = uri.to_string();
        *imp.load_error_text.borrow_mut() = text.to_string();
        imp.load_error.set(code);
        if code != 0 && !uri.is_empty() {
            // the address that failed, not Chromium's error page
            self.set_uri(uri);
            let title = self.title();
            self.set_title(&title);
        }
        self.notify("load-error");
        self.update_security();
    }

    /// The page's process ended; the UI says so, with Reload.
    pub(crate) fn crashed(&self, out_of_memory: bool) {
        let imp = self.imp();
        imp.video_frames.borrow_mut().clear();
        self.set_bool(&imp.has_video, "has-video", false);
        let uri = self.uri();
        self.set_load_error(if out_of_memory { PAGE_OUT_OF_MEMORY } else { PAGE_CRASHED }, &uri, "");
    }

    /// This page comes back (a restored or reopened tab): what plays by
    /// itself waits for the user. Set before it loads.
    pub fn start_quiet(&self) {
        self.imp().quiet.set(true);
    }

    pub(crate) fn is_quiet(&self) -> bool {
        self.imp().quiet.get()
    }

    /// The user clicked, touched or typed in the page.
    pub(crate) fn end_quiet(&self) {
        if self.imp().quiet.replace(false)
            && let Some(browser) = self.cef_browser()
        {
            crate::quiet::end(&browser);
        }
    }

    /// Shows `uri` and `title` as this page's, but loads it only once it is
    /// shown: the tabs that come back with a session.
    pub fn load_when_shown(&self, uri: &str, title: &str) {
        self.imp().deferred.replace(Some(uri.to_owned()));
        self.set_uri(uri);
        self.set_title(title);
        if self.is_mapped() {
            self.load_deferred();
        }
    }

    /// Waits to be shown before it loads (see [`WebView::load_when_shown`]).
    pub fn is_deferred(&self) -> bool {
        self.imp().deferred.borrow().is_some()
    }

    fn load_deferred(&self) {
        let uri = self.imp().deferred.take();
        if let Some(uri) = uri {
            self.load_uri(&uri);
        }
    }

    pub(crate) fn pip_report(&self, frame: cef::Frame, what: &str) {
        let imp = self.imp();
        let id = cef::CefString::from(&frame.identifier()).to_string();
        match what {
            "video" => {
                imp.video_frames.borrow_mut().insert(id, frame);
            }
            "gone" => {
                imp.video_frames.borrow_mut().remove(&id);
            }
            "enter" => {
                *imp.pip_frame.borrow_mut() = Some(frame);
                self.set_bool(&imp.is_picture_in_picture, "is-picture-in-picture", true);
            }
            "exit" => {
                imp.pip_frame.borrow_mut().take();
                self.set_bool(&imp.is_picture_in_picture, "is-picture-in-picture", false);
                self.close_picture_in_picture();
            }
            "back" => self.emit_by_name::<()>("show-requested", &[]),
            _ => {}
        }
        self.video_frames_changed();
    }

    fn set_bool(&self, cell: &Cell<bool>, property: &str, value: bool) {
        if cell.replace(value) != value {
            self.notify(property);
        }
    }

    pub fn connect_closed<F: Fn(&Self) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_local("closed", false, move |values| {
            f(&values[0].get::<Self>().expect("WebView"));
            None
        })
    }

    // ---- browser lifecycle (crate) ----------------------------------------

    pub(crate) fn host(&self) -> Option<cef::BrowserHost> {
        self.imp().browser.borrow().as_ref().and_then(|b| b.host())
    }

    pub(crate) fn cef_host(&self) -> Option<cef::BrowserHost> {
        self.host()
    }

    pub(crate) fn cef_browser(&self) -> Option<cef::Browser> {
        self.imp().browser.borrow().clone()
    }

    fn ensure_browser(&self) {
        let imp = self.imp();
        if imp.browser.borrow().is_some() || imp.creating.replace(true) {
            return;
        }
        let weak = self.downgrade();
        let create = move || {
            if let Some(view) = weak.upgrade().filter(WebView::wants_browser) {
                let uri = view.imp().pending_uri.take().unwrap_or_else(|| "about:blank".into());
                crate::client::create_browser(&view, &uri);
            }
        };
        let tor = self.is_tor();
        crate::runtime::when_ready(move || {
            // a Tor page never starts before Tor can carry it
            if tor { crate::tor::when_connected(create) } else { create() }
        });
    }

    /// Whether a browser is still wanted: not when the page was closed
    /// while it waited (for the runtime, or for Tor to connect).
    pub(crate) fn wants_browser(&self) -> bool {
        let imp = self.imp();
        !imp.closed.get() && !imp.close_requested.get()
    }

    /// CEF is asked for the browser now: closing waits for it.
    pub(crate) fn browser_requested(&self) {
        self.imp().requested.set(true);
    }

    pub(crate) fn dmabuf_mode(&self) -> bool {
        self.imp().mode.get() == FrameMode::Dmabuf
    }

    /// Drive CEF's frame production from the GDK frame clock (vsync).
    /// SURF_BEGIN_FRAME=cef lets CEF time frames itself.
    pub(crate) fn external_begin_frame(&self) -> bool {
        std::env::var("SURF_BEGIN_FRAME").map_or(true, |v| v != "cef")
    }

    pub(crate) fn logical_size(&self) -> (i32, i32) {
        self.imp().size.get()
    }

    pub(crate) fn scale(&self) -> f64 {
        self.imp().scale.get()
    }

    pub(crate) fn attach_browser(&self, browser: cef::Browser) {
        VIEWS.with_borrow_mut(|v| {
            v.retain(|w| w.upgrade().is_some());
            v.push(self.downgrade());
        });
        let imp = self.imp();
        imp.creating.set(false);
        imp.requested.set(false);
        log::debug!("browser {} created, frame mode {:?}", browser.identifier(), imp.mode.get());
        let id = browser.identifier();
        let view = self.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(view) = view.upgrade() {
                view.plug_in_page();
            }
        });
        *imp.browser.borrow_mut() = Some(browser);
        if let Some((min, max)) = imp.auto_resize.get() {
            self.apply_auto_resize(min, max);
        }
        if imp.hidden_from_extensions.get() {
            crate::extension_tabs::hide_from_extensions(id);
        }
        if imp.active_for_extensions.take() {
            crate::extension_tabs::set_active_tab(id);
        }
        if self.is_tor() {
            crate::page_look::tor_page(self);
        }
        let ready = imp.ready_callbacks.take();
        for f in ready {
            f(self);
        }
        let Some(host) = self.host() else { return };
        if !self.is_mapped() {
            host.was_hidden(true as _);
        }
        if imp.close_requested.get() {
            // (not here, in CEF's callback: it goes on with the browser)
            glib::idle_add_local_once(move || host.close_browser(1));
            return;
        }
        host.was_resized();
        if self.has_focus() {
            host.set_focus(1);
        }
        if let Some(uri) = imp.pending_uri.take() {
            self.load_uri(&uri);
        }
    }

    pub(crate) fn browser_closed(&self) {
        self.unplug_page();
        let imp = self.imp();
        imp.browser.borrow_mut().take();
        imp.login_frame.take();
        imp.form_frame.take();
        imp.creating.set(false);
        imp.requested.set(false);
        if !imp.closed.replace(true) {
            imp.blitter.borrow_mut().take();
            if let Some(p) = imp.picture.get() {
                p.set_texture(None, 1.0);
            }
            crate::prompts::page_left(self);
            self.emit_by_name::<()>("closed", &[]);
        }
    }

    /// Let the page decide the view's size, between `min` and `max`, as
    /// Chrome does for extension popups: Blink lays the page out at the
    /// least size and measures it (FrameViewAutoSizeInfo), and
    /// "auto-resized" tells the size; the widget should then be given it.
    pub fn set_auto_resize(&self, min: (i32, i32), max: (i32, i32)) {
        self.imp().auto_resize.set(Some((min, max)));
        self.apply_auto_resize(min, max);
    }

    fn apply_auto_resize(&self, min: (i32, i32), max: (i32, i32)) {
        if let Some(h) = self.host() {
            let (min, max) = (cef::Size { width: min.0, height: min.1 }, cef::Size { width: max.0, height: max.1 });
            h.set_auto_resize_enabled(1, Some(&min), Some(&max));
        }
    }

    pub(crate) fn auto_resized(&self, width: i32, height: i32) {
        self.emit_by_name::<()>("auto-resized", &[&width, &height]);
    }

    pub(crate) fn show_context_menu(&self, menu: ContextMenu) {
        self.imp().context_menu.replace(Some(menu));
        self.emit_by_name::<()>("context-menu", &[]);
    }

    pub(crate) fn request_new_tab(&self, uri: &str, select: bool) {
        self.emit_by_name::<()>("new-tab-requested", &[&uri.to_owned(), &select]);
    }

    // ---- state from CEF (crate) -------------------------------------------

    pub(crate) fn set_uri(&self, uri: &str) {
        if *self.imp().uri.borrow() != uri {
            self.imp().uri.replace(uri.to_owned());
            self.notify_uri();
        }
        self.update_security();
    }

    pub(crate) fn set_video_area(&self, area: Option<(Instant, crate::video_area::Area)>) {
        self.imp().video_area.set(area);
    }

    /// The page goes to fullscreen or leaves it. As in Chrome that is one
    /// step on screen: the page gets its new size together with the news
    /// (CEF asks for the size right after this), its last frame stays, and
    /// only when the new one is there `is-fullscreen` tells the window. For a
    /// video the window is told at once: its picture is zoomed meanwhile.
    pub(crate) fn set_fullscreen(&self, fullscreen: bool) {
        let imp = self.imp();
        if imp.wants_fullscreen.replace(fullscreen) == fullscreen {
            return;
        }
        let picture = imp.picture.get().unwrap();
        let now = (picture.width(), picture.height());
        if fullscreen && !picture.is_switching() {
            imp.windowed_size.set(now);
        }
        let to = if fullscreen { self.monitor_size() } else { Some(imp.windowed_size.get()) };
        let Some(to) = to.filter(|s| self.is_mapped() && s.0 > 0 && s.1 > 0) else {
            picture.set_fit(fullscreen);
            self.follow_fullscreen();
            return;
        };
        let area = crate::video_area::fresh(imp.video_area.get()).filter(|_| fullscreen);
        let at_once = picture.start_switch(to, fullscreen, area);
        imp.size.set(to);
        if at_once {
            // (not in CEF's callback: it asks for the size first)
            let weak = self.downgrade();
            glib::idle_add_local_full(glib::Priority::HIGH, move || {
                if let Some(view) = weak.upgrade() {
                    view.follow_fullscreen();
                }
                glib::ControlFlow::Break
            });
        }
        let switch = imp.fullscreen_switches.get().wrapping_add(1);
        imp.fullscreen_switches.set(switch);
        // a page too busy to draw: without it
        let weak = self.downgrade();
        let current = move || weak.upgrade().filter(|v| v.imp().fullscreen_switches.get() == switch);
        let view = current.clone();
        glib::timeout_add_local_once(FULLSCREEN_WAIT, move || {
            if let Some(view) = view() {
                view.follow_fullscreen();
            }
        });
        // a window that does not change its size
        glib::timeout_add_local_once(FULLSCREEN_WAIT * 3, move || {
            if let Some(view) = current() {
                view.end_fullscreen_switch();
            }
        });
    }

    fn end_fullscreen_switch(&self) {
        if let Some(picture) = self.imp().picture.get() {
            picture.end_switch();
        }
        self.follow_fullscreen();
    }

    fn follow_fullscreen(&self) {
        let wanted = self.imp().wants_fullscreen.get();
        if self.imp().is_fullscreen.replace(wanted) != wanted {
            self.notify_is_fullscreen();
        }
    }

    fn monitor_size(&self) -> Option<(i32, i32)> {
        let surface = self.native()?.surface()?;
        let area = surface.display().monitor_at_surface(&surface)?.geometry();
        Some((area.width(), area.height()))
    }

    /// Leaves the page's fullscreen (the window left fullscreen, or the
    /// user switched tabs).
    pub fn exit_fullscreen(&self) {
        if let Some(host) = self.host().filter(|h| h.is_fullscreen() == 1) {
            // whether the page gets another size: told so, it waits for that
            // (with the browser in fullscreen too, it stays the same)
            let resizes = self.imp().size.get() != self.imp().windowed_size.get();
            host.exit_fullscreen(resizes.into());
        }
        self.set_fullscreen(false);
        if let Some(host) = self.host() {
            host.was_resized();
        }
    }

    pub(crate) fn set_favicon(&self, icon: Option<gdk::Texture>) {
        self.imp().favicon.replace(icon);
        self.notify_favicon();
    }

    /// Another page loads: frames that are gone have no video and play
    /// nothing (a page left while it played may not have got to say so).
    pub(crate) fn forget_gone_frames(&self, browser: &cef::Browser) {
        let mut ids = cef::CefStringList::new();
        browser.frame_identifiers(Some(&mut ids));
        let ids = crate::media::string_list(&mut ids);
        let gone: Vec<String> =
            self.imp().audible_frames.borrow().iter().filter(|f| !ids.contains(f)).cloned().collect();
        for frame in gone {
            self.set_frame_audible(&frame, false);
        }
        // (one kept to go back to tells again when it is shown)
        self.imp().video_frames.borrow_mut().retain(|id, _| ids.contains(id));
        self.video_frames_changed();
    }

    fn video_frames_changed(&self) {
        let imp = self.imp();
        let has = imp.video_frames.borrow().values().any(|f| f.is_valid() == 1);
        self.set_bool(&imp.has_video, "has-video", has);
    }

    pub(crate) fn set_frame_audible(&self, frame: &str, audible: bool) {
        log::debug!("frame {frame} is {}", if audible { "audible" } else { "silent" });
        let imp = self.imp();
        let now = {
            let mut frames = imp.audible_frames.borrow_mut();
            if audible {
                frames.insert(frame.to_owned());
            } else {
                frames.remove(frame);
            }
            !frames.is_empty()
        };
        if imp.is_playing_audio.replace(now) != now {
            self.notify_is_playing_audio();
        }
    }

    pub(crate) fn set_title(&self, title: &str) {
        // not Chromium's error page title ("Privacy error"): the site's name
        let host = (self.imp().load_error.get() != 0).then(|| host_of(&self.load_error_uri())).flatten();
        let title = host.as_deref().unwrap_or(title);
        if *self.imp().title.borrow() != title {
            self.imp().title.replace(title.to_owned());
            self.notify_title();
        }
    }

    pub(crate) fn set_loading_state(&self, loading: bool, back: bool, forward: bool) {
        let imp = self.imp();
        if imp.is_loading.replace(loading) != loading {
            self.notify_is_loading();
        }
        if imp.can_go_back.replace(back) != back {
            self.notify_can_go_back();
        }
        if imp.can_go_forward.replace(forward) != forward {
            self.notify_can_go_forward();
        }
        self.update_security();
    }

    pub(crate) fn set_page_cursor(&self, name: &str) {
        self.set_cursor_from_name(Some(name));
    }

    pub(crate) fn popup_show(&self, show: bool) {
        let popup = self.imp().popup.get().unwrap();
        popup.set_visible(show);
        if !show {
            popup.set_paintable(None::<&gdk::Paintable>);
        }
    }

    pub(crate) fn popup_move(&self, x: i32, y: i32, w: i32, h: i32) {
        let imp = self.imp();
        let popup = imp.popup.get().unwrap();
        imp.popup_layer.get().unwrap().move_(popup, x as f64, y as f64);
        popup.set_size_request(w, h);
    }

    /// A small picture of the page: as it is now when it is on screen, else
    /// as it was when it was last shown. None for a page never shown.
    pub fn thumbnail(&self) -> Option<gdk::Texture> {
        if self.is_mapped() {
            self.keep_thumbnail();
        }
        self.imp().thumbnail.borrow().clone()
    }

    /// Scales the shown frame down to [`THUMBNAIL_WIDTH`] on the GPU.
    fn keep_thumbnail(&self) {
        let imp = self.imp();
        let Some(texture) = imp.picture.get().and_then(|p| p.texture()) else {
            return;
        };
        let Some(renderer) = self.native().and_then(|n| n.renderer()) else { return };
        let (w, h) = (texture.width() as f32, texture.height() as f32);
        if w < 1.0 || h < 1.0 {
            return;
        }
        let tw = THUMBNAIL_WIDTH.min(w);
        let bounds = gtk::graphene::Rect::new(0.0, 0.0, tw, (h * tw / w).round().max(1.0));
        let node = gtk::gsk::TextureScaleNode::new(&texture, &bounds, gtk::gsk::ScalingFilter::Trilinear);
        *imp.thumbnail.borrow_mut() = Some(renderer.render_texture(node, Some(&bounds)));
    }

    fn show_texture(&self, popup: bool, texture: &gdk::Texture) {
        let imp = self.imp();
        if popup {
            imp.popup.get().unwrap().set_paintable(Some(texture));
        } else {
            let first = imp.picture.get().unwrap().set_texture(Some(texture), imp.scale.get());
            if first {
                // (not in CEF's paint callback)
                let weak = self.downgrade();
                glib::idle_add_local_full(glib::Priority::HIGH, move || {
                    if let Some(view) = weak.upgrade() {
                        view.follow_fullscreen();
                    }
                    glib::ControlFlow::Break
                });
            }
        }
    }

    pub(crate) fn on_cpu_frame(&self, popup: bool, pixels: &[u8], width: i32, height: i32) {
        if no_frames_test() {
            return;
        }
        let start = Instant::now();
        let texture = frames::cpu_texture(pixels, width, height);
        self.show_texture(popup, &texture);
        let imp = self.imp();
        let first = imp.cpu_stats.borrow().total == 0;
        imp.cpu_stats.borrow_mut().frame(start.elapsed());
        // the engine gave up on GPU frames by itself, if late: the pages
        // open now are shown, without a restart
        if first && imp.mode.get() == FrameMode::Dmabuf && GPU_FRAMES_FAILED.load(Ordering::Relaxed) {
            tell_failed(false);
        }
    }

    pub(crate) fn on_dmabuf_frame(&self, popup: bool, info: &cef::AcceleratedPaintInfo) {
        if no_frames_test() {
            return;
        }
        let imp = self.imp();
        let start = Instant::now();
        let mut planes = imp.planes.borrow_mut();
        let frame = frames::cef_frame(info, &mut planes);
        if imp.dmabuf_stats.borrow().total == 0 {
            log::info!("first dmabuf frame from CEF: {frame:?}");
        }
        // the first frames of a page are checked: a GPU process that hands
        // over buffers it never drew into gives black pages
        let check = !popup && imp.judge.borrow().wants_check();
        let result = {
            let mut blitter = imp.blitter.borrow_mut();
            let Some(blitter) = blitter.as_mut() else { return };
            blitter.copy(&WidgetExt::display(self), &frame, check)
        };
        match result {
            Ok(Some((texture, _, empty))) => {
                self.show_texture(popup, &texture);
                imp.dmabuf_stats.borrow_mut().frame(start.elapsed());
                let all_empty = imp.judge.borrow_mut().frame(check.then_some(empty));
                if check && !empty {
                    gpu_frames_work();
                } else if all_empty && !GPU_FRAMES_WORKED.load(Ordering::Relaxed) {
                    gpu_frames_failed(&format!("{EMPTY_CHECKS} empty frames ({frame:?})"));
                }
            }
            Ok(None) => imp.dmabuf_stats.borrow_mut().dropped(),
            Err(e) => {
                log::warn!("dmabuf frame failed: {e}");
                if imp.judge.borrow_mut().error(start) {
                    gpu_frames_failed(&e);
                }
            }
        }
    }

    // ---- setup -------------------------------------------------------------

    /// SURF_FRAMES=cpu forces CPU frames, SURF_FRAMES=dmabuf shared
    /// textures. Otherwise CEF is asked for shared textures when there is a
    /// real GPU; when its GPU process cannot share buffers it falls back to
    /// OnPaint by itself, and both callbacks are handled.
    fn choose_frame_mode(&self) {
        let imp = self.imp();
        let forced = std::env::var("SURF_FRAMES").unwrap_or_default();
        if forced == "cpu" || (forced != "dmabuf" && GPU_FRAMES_FAILED.load(Ordering::Relaxed)) {
            imp.mode.set(FrameMode::Cpu);
            return;
        }
        match Blitter::new(&WidgetExt::display(self)) {
            Ok(blitter) if forced != "dmabuf" && failed_before(&blitter.renderer) => {
                log::info!("GPU frames failed with {} before: using CPU frames", blitter.renderer);
                GPU_FRAMES_FAILED.store(true, Ordering::Relaxed);
                imp.mode.set(FrameMode::Cpu);
            }
            Ok(blitter) if forced != "dmabuf" && software_gl(&blitter.renderer) => {
                // A GPU without 3D (virtio without virgl, no driver): CEF's
                // GPU process renders in software into buffers that reach us
                // empty (black pages), and sharing saves nothing anyway.
                log::info!("software GL ({}): using CPU frames", blitter.renderer);
                imp.mode.set(FrameMode::Cpu);
            }
            Ok(blitter) => {
                log::info!("GPU frames ({})", blitter.renderer);
                *FAILED_RENDERER.lock().unwrap_or_else(|e| e.into_inner()) = blitter.renderer.clone();
                imp.mode.set(FrameMode::Dmabuf);
                *imp.blitter.borrow_mut() = Some(blitter);
                // no frames at all from a page on screen: the GPU process
                // cannot draw for us
                // (counted from when the page exists and is on screen)
                let weak = self.downgrade();
                let waited = Cell::new(0u32);
                let ticks = Cell::new(0u64);
                glib::timeout_add_seconds_local(1, move || {
                    let Some(view) = weak.upgrade() else { return glib::ControlFlow::Break };
                    let imp = view.imp();
                    let frames = imp.dmabuf_stats.borrow().total > 0 || imp.cpu_stats.borrow().total > 0;
                    if frames || GPU_FRAMES_WORKED.load(Ordering::Relaxed) {
                        return glib::ControlFlow::Break;
                    }
                    // only seconds in which the window was drawn (and so asked
                    // for frames) count, and none of waiting for a slow site
                    let drawn = imp.ticks.get() > ticks.replace(imp.ticks.get()) + 10;
                    if !drawn || !view.is_mapped() || view.host().is_none() || view.is_loading() {
                        return glib::ControlFlow::Continue;
                    }
                    waited.set(waited.get() + 1);
                    if waited.get() < NO_FRAMES_SECONDS {
                        return glib::ControlFlow::Continue;
                    }
                    gpu_frames_failed(&format!("no frames in {NO_FRAMES_SECONDS} s"));
                    glib::ControlFlow::Break
                });
            }
            Err(e) => {
                log::info!("dmabuf frames unavailable ({e}), using CPU frames");
                imp.mode.set(FrameMode::Cpu);
            }
        }
    }

    /// Once per GTK frame: asks CEF for a frame (external begin frame) and
    /// passes on size and scale changes.
    fn track_size(&self) {
        let begin_frames = self.external_begin_frame();
        self.add_tick_callback(move |view, _| {
            view.imp().ticks.set(view.imp().ticks.get() + 1);
            if let (true, Some(host)) = (begin_frames, view.host()) {
                host.send_external_begin_frame();
            }
            view.update_size();
            glib::ControlFlow::Continue
        });
    }

    /// Passes a new size or scale on to the page.
    fn update_size(&self) {
        let imp = self.imp();
        let host = self.host();
        let size = (self.width(), self.height());
        let scale = self.native().and_then(|n| n.surface()).map_or(1.0, |s| s.scale());
        // (on the way to or from fullscreen the page has its next size)
        let switching = imp.picture.get().is_some_and(PageFrame::is_switching);
        if !switching {
            self.follow_fullscreen();
        }
        if !switching && size.0 > 0 && size.1 > 0 && size != imp.size.get() {
            imp.size.set(size);
            if let Some(host) = &host {
                host.was_resized();
            }
        }
        if (scale - imp.scale.get()).abs() > f64::EPSILON {
            imp.scale.set(scale);
            if let Some(host) = &host {
                host.notify_screen_info_changed();
                host.was_resized();
            }
        }
    }

    // ---- input -------------------------------------------------------------

    fn mouse_event(&self, x: f64, y: f64, state: gdk::ModifierType) -> cef::MouseEvent {
        cef::MouseEvent { x: x as i32, y: y as i32, modifiers: keys::modifiers(state) }
    }

    fn send_key(&self, kind: cef::sys::cef_key_event_type_t, vk: i32, native: u32, ch: u16, state: gdk::ModifierType) {
        let Some(host) = self.host() else { return };
        let event = cef::KeyEvent {
            type_: cef::KeyEventType::from(kind),
            modifiers: keys::modifiers(state),
            windows_key_code: vk,
            native_key_code: native as i32,
            is_system_key: 0,
            character: ch,
            unmodified_character: ch,
            focus_on_editable_field: 0,
            ..Default::default()
        };
        // (not for Shift, Ctrl and Alt by themselves, nor for shortcuts)
        let shortcut = state.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK);
        if kind == cef::sys::cef_key_event_type_t::KEYEVENT_RAWKEYDOWN && !matches!(vk, 0x10..=0x12) && !shortcut {
            self.end_quiet();
        }
        host.send_key_event(Some(&event));
    }

    /// Copy, cut and paste keys, done through GTK's clipboard. True when
    /// the key is one (and must not reach the page as well: a paste would
    /// happen twice, a cut would delete before the copy).
    fn clipboard_key(&self, keyval: gdk::Key, state: gdk::ModifierType) -> bool {
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        if state.contains(gdk::ModifierType::ALT_MASK) {
            return false;
        }
        if crate::clipboard::ready() {
            // the page's own keys, but for "paste as plain text"
            let plain = ctrl && shift && keyval.to_lower() == gdk::Key::v;
            if plain {
                self.paste_text();
            }
            return plain;
        }
        match keyval.to_lower() {
            gdk::Key::v if ctrl => self.paste(),
            gdk::Key::Insert if shift && !ctrl => self.paste(),
            gdk::Key::x if ctrl && !shift => self.cut(),
            gdk::Key::Delete if shift && !ctrl => self.cut(),
            // the page still sees the key (its copy event), then the selection
            // goes to the desktop's clipboard
            gdk::Key::c | gdk::Key::Insert if ctrl && !shift => {
                self.copy();
                return false;
            }
            _ => return false,
        }
        true
    }

    /// One key press as cefclient's GTK port sends it: RAWKEYDOWN, then CHAR.
    fn key_press(&self, keyval: gdk::Key, keycode: u32, state: gdk::ModifierType) {
        use cef::sys::cef_key_event_type_t as K;
        if self.clipboard_key(keyval, state) {
            return;
        }
        let vk = self.windows_key_code(keyval, keycode);
        self.send_key(K::KEYEVENT_RAWKEYDOWN, vk, keycode, 0, state);
        let ch = keys::character(keyval);
        let shortcut = state.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK);
        if ch != 0 && !shortcut {
            self.send_key(K::KEYEVENT_CHAR, ch as i32, keycode, ch, state);
        }
    }

    fn key_release(&self, keyval: gdk::Key, keycode: u32, state: gdk::ModifierType) {
        let vk = self.windows_key_code(keyval, keycode);
        self.send_key(cef::sys::cef_key_event_type_t::KEYEVENT_KEYUP, vk, keycode, 0, state);
    }

    fn windows_key_code(&self, keyval: gdk::Key, keycode: u32) -> i32 {
        // Prefer the unshifted keysym of the layout's first group, so that
        // Shift+1 is still VK_1.
        let base = WidgetExt::display(self)
            .translate_key(keycode, gdk::ModifierType::empty(), 0)
            .map(|(key, ..)| key)
            .unwrap_or(keyval);
        match keys::windows_key_code(base.into_glib()) {
            0 => keys::windows_key_code(keyval.to_lower().into_glib()),
            vk => vk,
        }
    }

    fn connect_input(&self) {
        self.connect_touch();
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |c, x, y| {
                view.imp().pointer.set((x, y));
                if let Some(host) = view.host() {
                    host.send_mouse_move_event(Some(&view.mouse_event(x, y, c.current_event_state())), 0);
                }
            }
        ));
        motion.connect_leave(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |c| {
                if let Some(host) = view.host() {
                    host.send_mouse_move_event(Some(&view.mouse_event(-1.0, -1.0, c.current_event_state())), 1);
                }
            }
        ));
        self.add_controller(motion);

        let click = gtk::GestureClick::builder().button(0).build();
        fn send_click(view: &WebView, g: &gtk::GestureClick, n: i32, x: f64, y: f64, up: bool) {
            use cef::sys::cef_mouse_button_type_t as B;
            let button = match g.current_button() {
                1 => B::MBT_LEFT,
                2 => B::MBT_MIDDLE,
                3 => B::MBT_RIGHT,
                // back/forward and other extra buttons: the window's
                _ => return,
            };
            if let Some(host) = view.host() {
                view.end_quiet();
                let ev = view.mouse_event(x, y, g.current_event_state());
                host.send_mouse_click_event(Some(&ev), cef::MouseButtonType::from(button), up as i32, n.clamp(1, 3));
            }
        }
        click.connect_pressed(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |g, n, x, y| {
                view.grab_focus();
                send_click(&view, g, n, x, y, false);
            }
        ));
        click.connect_released(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |g, n, x, y| {
                send_click(&view, g, n, x, y, true);
            }
        ));
        self.add_controller(click);

        // (kinetic: only touchpads report the speed the fingers leave with)
        let scroll = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::BOTH_AXES | gtk::EventControllerScrollFlags::KINETIC,
        );
        scroll.connect_scroll_begin(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |_| view.scroll_begins()
        ));
        scroll.connect_scroll_end(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |_| view.scroll_ends(true)
        ));
        scroll.connect_decelerate(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |c, vx, vy| view.fling(vx, vy, c.current_event_state())
        ));
        scroll.connect_scroll(glib::clone!(
            #[weak(rename_to = view)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |c, dx, dy| {
                let Some(host) = view.host() else { return glib::Propagation::Proceed };
                // Wheel clicks become 100px steps, like Chromium on Linux;
                // touchpads already report pixels. Positive deltas scroll up/left.
                let step = if c.unit() == gdk::ScrollUnit::Wheel { 100.0 } else { 1.0 };
                let (x, y) = view.imp().pointer.get();
                let ev = view.mouse_event(x, y, c.current_event_state());
                host.send_mouse_wheel_event(Some(&ev), (-dx * step) as i32, (-dy * step) as i32);
                view.scrolled(dx * step);
                glib::Propagation::Stop
            }
        ));
        self.add_controller(scroll);

        let key = gtk::EventControllerKey::new();
        key.connect_key_pressed(glib::clone!(
            #[weak(rename_to = view)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |c, keyval, keycode, state| {
                let taken = c
                    .current_event()
                    .is_some_and(|e| matches!(view.ime_key(&e, keys::character(keyval)), crate::ime::Key::Taken));
                if !taken {
                    view.key_press(keyval, keycode, state);
                }
                glib::Propagation::Stop
            }
        ));
        key.connect_key_released(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |c, keyval, keycode, state| {
                // the input method sees releases too; the page always does
                if let Some(e) = c.current_event() {
                    view.ime_key(&e, 0);
                }
                view.key_release(keyval, keycode, state);
            }
        ));
        self.add_controller(key);

        let focus = gtk::EventControllerFocus::new();
        focus.connect_enter(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |_| {
                if let Some(h) = view.host() {
                    h.set_focus(1);
                }
                view.update_ime_focus(true);
            }
        ));
        focus.connect_leave(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |_| {
                view.update_ime_focus(false);
                if let Some(h) = view.host() {
                    h.set_focus(0);
                }
            }
        ));
        self.add_controller(focus);
    }
}

/// GL renderers that run on the CPU (Mesa's llvmpipe/softpipe/swrast,
/// Vulkan's lavapipe, Chromium's SwiftShader).
fn software_gl(renderer: &str) -> bool {
    let r = renderer.to_ascii_lowercase();
    ["llvmpipe", "softpipe", "swrast", "lavapipe", "swiftshader"].iter().any(|s| r.contains(s))
}

#[cfg(test)]
mod tests {
    use super::software_gl;

    #[test]
    fn software_renderers() {
        assert!(software_gl("llvmpipe (LLVM 19.1.7, 256 bits)"));
        assert!(software_gl("Google SwiftShader"));
        assert!(!software_gl("AMD Radeon Graphics (radeonsi, renoir, LLVM 19.1.7, DRM 3.61, 6.12.0)"));
        assert!(!software_gl("Mesa Intel(R) UHD Graphics 620 (KBL GT2)"));
        assert!(!software_gl("virgl (AMD Radeon Graphics)"));
    }

    #[test]
    fn marker_needs_the_same_build() {
        use super::{build_stamp, failed_everywhere, marker_text};
        let gpu = "AMD Radeon 890M Graphics (radeonsi, strix1)";
        let build = build_stamp();
        let one = ["/dev/dri/renderD128".to_string()];
        let now = marker_text(gpu, &build, &[]);
        assert!(failed_everywhere(&now, gpu, &build, &one));
        assert!(failed_everywhere(&now, &format!(" {gpu}"), &build, &one));
        // an older build, a marker from before builds were written, another GPU
        assert!(!failed_everywhere(&marker_text(gpu, "1 2", &[]), gpu, &build, &one));
        assert!(!failed_everywhere(gpu, gpu, &build, &one));
        assert!(!failed_everywhere(&now, "Mesa Intel(R) UHD Graphics 620", &build, &one));
        assert!(!build.starts_with("0 "));
    }

    #[test]
    fn what_frames_say() {
        use super::{EMPTY_CHECKS, FAILED_FRAMES, FAILING_FOR, FrameJudge};
        let start = std::time::Instant::now();
        // blank at first, then something: no failure
        let mut page = FrameJudge::default();
        assert!((1..EMPTY_CHECKS).all(|_| !page.frame(Some(true))) && !page.frame(Some(false)));
        assert!(!page.wants_check() && !page.frame(None));
        // never anything
        let mut page = FrameJudge::default();
        assert_eq!((0..EMPTY_CHECKS).filter(|_| page.frame(Some(true))).count(), 1);
        // errors around a resize, all at once
        let mut page = FrameJudge::default();
        assert!((0..FAILED_FRAMES * 4).all(|_| !page.error(start)));
        // (one that came through starts the count again)
        page.frame(None);
        assert!(!page.error(start + FAILING_FOR * 2));
        // errors that stay
        assert!((0..FAILED_FRAMES).any(|_| page.error(start + FAILING_FOR * 4)));
    }

    /// (of the tests: two graphics cards, a cache of their own)
    fn test_dir() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("surf-gpu-frames-{}", std::process::id()))
    }

    pub(super) fn cache_dir() -> std::path::PathBuf {
        test_dir().join("cache")
    }

    pub(super) fn dri_dir() -> std::path::PathBuf {
        test_dir().join("dri")
    }

    /// The frames themselves, in buffers as the graphics card's.
    #[gtk::test]
    fn frames_of_the_graphics_card() {
        use super::*;
        use std::os::fd::AsRawFd;
        assert_eq!(choose_render_node(None), None); // (no card)
        std::fs::create_dir_all(dri_dir()).unwrap();
        let cards = ["renderD128", "renderD129"].map(|n| dri_dir().join(n).to_string_lossy().into_owned());
        std::fs::write(&cards[0], "").unwrap();
        assert_eq!(choose_render_node(None), None); // (no choice)
        std::fs::write(&cards[1], "").unwrap();
        std::fs::write(dri_dir().join("card0"), "").unwrap();
        assert_eq!(choose_render_node(None).as_ref(), Some(&cards[0]));
        assert_eq!(choose_render_node(Some(cards[1].clone())).as_ref(), Some(&cards[1]));

        let view = WebView::new();
        let blitter = match Blitter::new(&WidgetExt::display(&view)) {
            Ok(b) => b,
            Err(e) => return eprintln!("skipped: {e}"),
        };
        let buffers = [crate::selftest::make_udmabuf(true), crate::selftest::make_udmabuf(false)];
        let [Ok((drawn, stride)), Ok((blank, _))] = buffers else {
            return eprintln!("skipped: no /dev/udmabuf");
        };
        // (software drawing has no card)
        assert!(crate::egl::draws_on(&WidgetExt::display(&view)).is_none_or(|n| n.starts_with("/dev/dri/")));
        *FAILED_RENDERER.lock().unwrap() = blitter.renderer.clone();
        *view.imp().blitter.borrow_mut() = Some(blitter);
        let told: Rc<RefCell<Vec<bool>>> = Rc::default();
        let t = told.clone();
        connect_gpu_frames_failed(move |failed| t.borrow_mut().push(failed));
        let frame = |fd: i32| {
            let mut info = cef::AcceleratedPaintInfo { plane_count: 1, ..Default::default() };
            info.planes[0].fd = fd;
            info.planes[0].stride = stride;
            info.extra.coded_size = cef::Size { width: crate::selftest::W as i32, height: crate::selftest::H as i32 };
            info
        };
        let (drawn_frame, blank_frame) = (frame(drawn.as_raw_fd()), frame(blank.as_raw_fd()));

        // one with something in it: this card is the one to use
        view.on_dmabuf_frame(false, &drawn_frame);
        assert_eq!(view.imp().picture.get().unwrap().texture().map(|t| t.width()), Some(crate::selftest::W as i32));
        assert_eq!(std::fs::read_to_string(good_node_file()).unwrap(), cards[1]);
        view.on_dmabuf_frame(false, &drawn_frame);
        view.on_dmabuf_frame(true, &drawn_frame);
        assert!(view.imp().popup.get().unwrap().paintable().is_some());
        assert_eq!(choose_render_node(None).as_ref(), Some(&cards[1]));

        // nothing but blank ones: not this card, the other at the next start
        GPU_FRAMES_WORKED.store(false, Ordering::Relaxed);
        view.imp().judge.replace(FrameJudge::default());
        for _ in 0..EMPTY_CHECKS {
            assert!(told.borrow().is_empty());
            view.on_dmabuf_frame(false, &blank_frame);
        }
        assert_eq!(*told.borrow(), [true]);
        assert!(!good_node_file().exists() && !failed_before(&FAILED_RENDERER.lock().unwrap().clone()));
        gpu_frames_failed("told once"); // (nothing more)
        assert_eq!(choose_render_node(Some(cards[1].clone())).as_ref(), Some(&cards[0]));

        // that one fails too: none is left
        GPU_FRAMES_FAILED.store(false, Ordering::Relaxed);
        gpu_frames_failed("a test");
        assert!(failed_before(&FAILED_RENDERER.lock().unwrap().clone()));
        assert_eq!(choose_render_node(None), None);

        // it draws after all, once
        RENDER_NODE.lock().unwrap().replace(cards[0].clone());
        view.on_dmabuf_frame(false, &drawn_frame);
        assert_eq!(*told.borrow(), [true, true, false]);
        assert_eq!(choose_render_node(None).as_ref(), Some(&cards[0]));
        GPU_FRAMES_FAILED.store(true, Ordering::Relaxed);
        RENDER_NODE.lock().unwrap().replace(cards[1].clone());
        view.on_dmabuf_frame(false, &drawn_frame);
        assert!(!marker().exists());

        // no buffer at all, for long enough
        let broken = frame(-1);
        view.on_dmabuf_frame(false, &broken);
        assert!(!GPU_FRAMES_FAILED.load(Ordering::Relaxed));
        std::thread::sleep(FAILING_FOR);
        for _ in 0..FAILED_FRAMES {
            view.on_dmabuf_frame(false, &broken);
        }
        assert!(GPU_FRAMES_FAILED.load(Ordering::Relaxed) && marker().exists());
        GPU_FRAMES_FAILED.store(false, Ordering::Relaxed);
        std::fs::remove_dir_all(test_dir()).unwrap();
    }

    #[test]
    fn a_failure_taken_back() {
        use super::{marker_text, marker_without};
        let nodes = ["/a".to_string(), "/b".to_string()];
        assert_eq!(marker_without(&marker_text("gpu", "1 2", &[]), None), None);
        assert_eq!(marker_without(&marker_text("gpu", "1 2", &nodes[..1]), Some("/a")), None);
        assert_eq!(
            marker_without(&marker_text("gpu", "1 2", &nodes), Some("/a")),
            Some(marker_text("gpu", "1 2", &nodes[1..]))
        );
        assert_eq!(marker_without("", None), None);
    }

    #[test]
    fn two_gpus() {
        use super::{failed_everywhere, failed_nodes, marker_text};
        let gpu = "AMD Radeon 890M Graphics";
        let nodes = ["/dev/dri/renderD128".to_string(), "/dev/dri/renderD129".to_string()];
        let m = marker_text(gpu, "5 6", &nodes[1..]);
        assert_eq!(failed_nodes(&m, "5 6"), ["/dev/dri/renderD129"]);
        assert!(failed_nodes(&m, "7 8").is_empty());
        // the other GPU is still to be tried
        assert!(!failed_everywhere(&m, gpu, "5 6", &nodes));
        assert!(failed_everywhere(&marker_text(gpu, "5 6", &nodes), gpu, "5 6", &nodes));
    }
}

#[cfg(test)]
mod zoom_tests {
    #[test]
    fn levels() {
        for p in super::ZOOM_STEPS {
            assert_eq!(super::level_to_percent(super::percent_to_level(p)), p);
        }
        assert_eq!(super::level_to_percent(1.0), 120);
    }
}
