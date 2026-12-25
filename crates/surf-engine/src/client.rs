//! Per-browser CEF handlers. All but the request handler run on the CEF UI
//! thread (= GTK main thread) and update their WebView through a weak ref.
//! The request handler runs on Chromium's network thread and holds no view.

#![allow(clippy::too_many_arguments)] // the wrap_client! constructor takes every handler

use std::cell::RefCell;
use std::rc::Rc;

use cef::*;
use gtk::glib;
use gtk::prelude::*;

use crate::webview::WebView;

type View = glib::WeakRef<WebView>;

thread_local! {
    /// The in-memory profile private views share while any is open (one
    /// session, as in other browsers: closing the last private window ends it).
    static PRIVATE: std::cell::RefCell<Option<RequestContext>> = const { std::cell::RefCell::new(None) };
    /// Profiles next to the default one, by name (`WebView::new_in_profile`).
    static PROFILES: RefCell<std::collections::HashMap<String, RequestContext>> = RefCell::default();
    /// The Tor session: in memory as the private one, but its own (sites
    /// see neither session from the other) and behind tor's SOCKS port.
    static TOR: std::cell::RefCell<TorContext> = const { std::cell::RefCell::new(TorContext::None) };
}

/// The Tor session's context: CEF initializes a new one asynchronously,
/// and its proxy can only be set after that.
enum TorContext {
    None,
    /// Waiting for CEF: what to run with it (or with nothing: it failed).
    Starting(RequestContext, Vec<Box<dyn FnOnce(Option<RequestContext>)>>),
    Ready(RequestContext),
}

fn private_context() -> Option<RequestContext> {
    PRIVATE.with_borrow_mut(|ctx| {
        if ctx.is_none() {
            // An empty cache path: nothing of it is written to disk.
            let mut handler = PrivateContextHandler::new();
            // SplashOS's CEF takes this (without a meaning in memory) as:
            // extensions the user allowed in private windows may come in.
            // Never for Tor's context.
            let settings = RequestContextSettings { persist_session_cookies: 1, ..Default::default() };
            *ctx = request_context_create_context(Some(&settings), Some(&mut handler));
        }
        ctx.clone()
    })
}

/// The private session's, while there is one.
pub(crate) fn open_private_context() -> Option<RequestContext> {
    PRIVATE.with_borrow(Clone::clone)
}

/// The profile's context; its files are in a folder of that name.
fn profile_context(name: &str) -> Option<RequestContext> {
    PROFILES.with_borrow_mut(|all| {
        if !all.contains_key(name) {
            let path = crate::runtime::profile_dir(name)?;
            // its settings are the private session's: nothing is off
            let mut handler = PrivateContextHandler::new();
            let settings = RequestContextSettings {
                cache_path: path.to_string_lossy().as_ref().into(),
                persist_session_cookies: 1,
                ..Default::default()
            };
            all.insert(name.into(), request_context_create_context(Some(&settings), Some(&mut handler))?);
        }
        all.get(name).cloned()
    })
}

/// Every context that takes the user's settings: the default profile's, the
/// others that are open, and the private session's.
pub(crate) fn contexts() -> Vec<RequestContext> {
    let mut all: Vec<RequestContext> = request_context_get_global_context().into_iter().collect();
    all.extend(PROFILES.with_borrow(|p| p.values().cloned().collect::<Vec<_>>()));
    all.extend(open_private_context());
    all
}

/// Before CEF goes: it wants no context left.
pub(crate) fn end_profiles() {
    PROFILES.with_borrow_mut(|p| p.clear());
}

wrap_request_context_handler! {
    struct PrivateContextHandler {}

    impl RequestContextHandler {
        fn on_request_context_initialized(&self, context: Option<&mut RequestContext>) {
            if let Some(context) = context {
                crate::spelling::apply(context);
                crate::page_look::apply(context);
            }
        }
    }
}

/// Forgets the private session: its cookies, storage and cache. Private
/// views opened later start a new one.
pub fn end_private_session() {
    PRIVATE.with_borrow_mut(|ctx| ctx.take());
}

pub(crate) fn set_preference(context: &RequestContext, name: &str, value: Option<Value>) -> bool {
    let Some(mut value) = value else { return false };
    // CEF needs storage to write an error into: a null string fails the call
    let mut error = CefString::from(" ");
    let ok = context.set_preference(Some(&name.into()), Some(&mut value), Some(&mut error)) == 1;
    if !ok {
        log::error!("cannot set {name}: {}", error.to_string().trim());
    }
    ok
}

fn string_value(s: &str) -> Option<Value> {
    let value = value_create()?;
    value.set_string(Some(&s.into()));
    Some(value)
}

type WithContext = Box<dyn FnOnce(Option<RequestContext>)>;

/// Runs `f` with the Tor session's context once its proxy is set (creates
/// it if needed); with `None` if that failed.
fn with_tor_context(f: impl FnOnce(Option<RequestContext>) + 'static) {
    let f: WithContext = Box::new(f);
    let ready = TOR.with_borrow_mut(|tor| match tor {
        TorContext::Ready(context) => Some((f, Some(context.clone()))),
        TorContext::Starting(_, waiting) => {
            waiting.push(f);
            None
        }
        TorContext::None => Some((f, None)),
    });
    let Some((f, context)) = ready else { return };
    if context.is_some() {
        return f(context);
    }
    // a new one (outside the borrow: CEF may call the handler meanwhile)
    let mut handler = TorContextHandler::new();
    match request_context_create_context(Some(&RequestContextSettings::default()), Some(&mut handler)) {
        Some(context) => TOR.with_borrow_mut(|tor| *tor = TorContext::Starting(context, vec![f])),
        None => f(None),
    }
}

wrap_request_context_handler! {
    struct TorContextHandler {}

    impl RequestContextHandler {
        fn on_request_context_initialized(&self, _context: Option<&mut RequestContext>) {
            // after with_tor_context stored the context
            glib::idle_add_local_once(tor_context_initialized);
        }
    }
}

fn tor_context_initialized() {
    let TorContext::Starting(context, waiting) = TOR.replace(TorContext::None) else { return };
    let proxy = crate::tor::proxy_server().and_then(|server| {
        let mut dict = dictionary_value_create()?;
        dict.set_string(Some(&"mode".into()), Some(&"fixed_servers".into()));
        dict.set_string(Some(&"server".into()), Some(&server.as_str().into()));
        // no exceptions: even localhost goes to tor (which refuses it)
        dict.set_string(Some(&"bypass_list".into()), Some(&"<-loopback>".into()));
        let value = value_create()?;
        value.set_dictionary(Some(&mut dict));
        Some(value)
    });
    // never a page without the proxy (nor WebRTC around it)
    let ok = set_preference(&context, "proxy", proxy)
        && set_preference(&context, "webrtc.ip_handling_policy", string_value("disable_non_proxied_udp"));
    // no preconnects or DNS prefetches (as Brave's Tor windows): pages
    // only open the connections they use (2: never predict)
    let never = value_create().inspect(|v| {
        v.set_int(2);
    });
    set_preference(&context, "net.network_prediction_options", never);
    crate::spelling::turn_off(&context);
    crate::page_look::turn_off(&context);
    let context = ok.then_some(context);
    if let Some(c) = &context {
        TOR.replace(TorContext::Ready(c.clone()));
        log::info!("Tor session ready");
    }
    for f in waiting {
        f(context.clone());
    }
}

/// Forgets the Tor session (as [`end_private_session`]) and stops tor.
pub fn end_tor_session() {
    TOR.replace(TorContext::None);
    crate::tor::stop();
}

/// New Tor circuits for the Tor session: tor builds new ones for new
/// connections and the session's open connections are closed, so pages
/// loaded after this do not share circuits with earlier ones. `done` runs
/// when that is over (with whether tor took it).
pub fn new_tor_circuits(done: impl FnOnce(bool) + 'static) {
    crate::tor::new_identity(move |ok| {
        let context = TOR.with_borrow(|t| match t {
            TorContext::Ready(c) => Some(c.clone()),
            _ => None,
        });
        let Some(context) = context else { return done(ok) };
        // CEF calls the callback unchecked: it must not be null
        let done: Once = Rc::new(RefCell::new(Some(Box::new(move || done(ok)))));
        context.close_all_connections(Some(&mut ConnectionsClosed::new(done)));
    });
}

/// A new Tor circuit for `host`'s site only (as Tor Browser): its circuits
/// close, and with them the session's connections to it. `done` gets
/// whether the site had one.
pub fn new_tor_circuit_for_site(host: &str, done: impl FnOnce(bool) + 'static) {
    crate::tor::close_site_circuits(host, move |had| {
        let context = TOR.with_borrow(|t| match t {
            TorContext::Ready(c) => Some(c.clone()),
            _ => None,
        });
        let Some(context) = context else { return done(had) };
        // pooled connections ran over the closed circuits
        let done: Once = Rc::new(RefCell::new(Some(Box::new(move || done(had)))));
        context.close_all_connections(Some(&mut ConnectionsClosed::new(done)));
    });
}

type Once = Rc<RefCell<Option<Box<dyn FnOnce()>>>>;

wrap_completion_callback! {
    struct ConnectionsClosed {
        done: Once,
    }

    impl CompletionCallback {
        fn on_complete(&self) {
            if let Some(f) = self.done.borrow_mut().take() {
                f();
            }
        }
    }
}

fn window_info(view: &WebView) -> WindowInfo {
    WindowInfo {
        windowless_rendering_enabled: true as _,
        shared_texture_enabled: view.dmabuf_mode() as _,
        // Frames are requested from GTK's frame clock (WebView::track_size).
        external_begin_frame_enabled: view.external_begin_frame() as _,
        ..Default::default()
    }
}

fn client(view: &WebView) -> Client {
    let weak = view.downgrade();
    SurfClient::new(
        SurfRenderHandler::new(weak.clone()),
        SurfDisplayHandler::new(weak.clone()),
        SurfLoadHandler::new(weak.clone()),
        SurfLifeSpanHandler::new(weak.clone()),
        SurfRequestHandler::new(weak.clone()),
        crate::downloads::SurfDownloadHandler::new(view.downgrade()),
        crate::menu::handler(weak.clone()),
        crate::file_dialog::SurfDialogHandler::new(view.downgrade()),
        crate::prompts::SurfJsDialogHandler::new(view.downgrade()),
        crate::prompts::SurfPermissionHandler::new(view.downgrade()),
        SurfFindHandler::new(weak.clone()),
        weak,
    )
}

pub(crate) fn create_browser(view: &WebView, uri: &str) {
    if view.is_tor() {
        let (weak, uri) = (view.downgrade(), uri.to_owned());
        return with_tor_context(move |context| {
            if let Some(view) = weak.upgrade().filter(WebView::wants_browser) {
                create_browser_in(&view, &uri, context);
            }
        });
    }
    let profile = view.profile();
    let context = match &profile {
        _ if view.is_private() => private_context(),
        Some(name) => profile_context(name),
        None => None,
    };
    create_browser_in(view, uri, context);
}

fn create_browser_in(view: &WebView, uri: &str, mut context: Option<RequestContext>) {
    let window_info = window_info(view);
    let settings = BrowserSettings {
        windowless_frame_rate: 60,
        // Opaque white until the page paints; avoids transparent first frames.
        background_color: 0xffff_ffff,
        ..Default::default()
    };
    let mut client = client(view);
    let mut extra_info = crate::adblock::browser_extra_info();
    crate::paywall::add_extra_info(&mut extra_info);
    crate::shields::add_extra_info(&mut extra_info);
    crate::quiet::add_extra_info(&mut extra_info, view.is_quiet());
    crate::notes::add_extra_info(&mut extra_info, view);
    if (view.is_private() || view.profile().is_some()) && context.is_none() {
        // never fall back to the user's profile (or a page without Tor)
        let session = view.profile().unwrap_or_else(|| if view.is_tor() { "Tor" } else { "private" }.into());
        log::error!("cannot create the {session} session");
        view.browser_closed();
        return;
    }
    view.browser_requested();
    let ok = browser_host_create_browser(
        Some(&window_info),
        Some(&mut client),
        Some(&uri.into()),
        Some(&settings),
        extra_info.as_mut(),
        context.as_mut(),
    );
    if ok != 1 {
        log::error!("browser creation failed");
        view.browser_closed();
    }
}

wrap_client! {
    struct SurfClient {
        render: RenderHandler,
        display: DisplayHandler,
        load: LoadHandler,
        life_span: LifeSpanHandler,
        request: RequestHandler,
        download: DownloadHandler,
        menu: ContextMenuHandler,
        dialog: DialogHandler,
        jsdialog: JsdialogHandler,
        permission: PermissionHandler,
        find: FindHandler,
        view: View,
    }

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> { Some(self.render.clone()) }
        fn display_handler(&self) -> Option<DisplayHandler> { Some(self.display.clone()) }
        fn load_handler(&self) -> Option<LoadHandler> { Some(self.load.clone()) }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> { Some(self.life_span.clone()) }
        fn request_handler(&self) -> Option<RequestHandler> { Some(self.request.clone()) }
        fn download_handler(&self) -> Option<DownloadHandler> { Some(self.download.clone()) }
        fn context_menu_handler(&self) -> Option<ContextMenuHandler> { Some(self.menu.clone()) }
        fn dialog_handler(&self) -> Option<DialogHandler> { Some(self.dialog.clone()) }
        fn jsdialog_handler(&self) -> Option<JsdialogHandler> { Some(self.jsdialog.clone()) }
        fn find_handler(&self) -> Option<FindHandler> { Some(self.find.clone()) }
        fn permission_handler(&self) -> Option<PermissionHandler> { Some(self.permission.clone()) }

        fn on_process_message_received(
            &self,
            browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _source_process: ProcessId,
            message: Option<&mut ProcessMessage>,
        ) -> ::std::os::raw::c_int {
            let Some(message) = message else { return 0 };
            let mut frame = frame;
            if crate::paywall::on_browser_message(browser.as_deref(), frame.as_deref_mut(), message) {
                return 1;
            }
            (crate::query::on_browser_message(message)
                || crate::media::on_browser_message(self.view.upgrade(), frame.as_deref(), message)
                || crate::print::on_browser_message(self.view.upgrade(), message)
                || crate::notes::on_browser_message(self.view.upgrade(), message)
                || crate::logins::on_browser_message(self.view.upgrade(), frame.as_deref(), message)
                || crate::forms::on_browser_message(self.view.upgrade(), frame.as_deref(), message)
                || crate::translate::on_browser_message(self.view.upgrade(), frame.as_deref(), message)
                || crate::image_text::on_browser_message(self.view.upgrade(), frame.as_deref(), message)
                || crate::video_area::on_browser_message(self.view.upgrade(), message)
                || crate::pip::on_browser_message(self.view.upgrade(), frame.as_deref(), message)
                || crate::store::on_browser_message(self.view.upgrade(), frame, message)) as _
        }
    }
}

wrap_render_handler! {
    struct SurfRenderHandler {
        view: View,
    }

    impl RenderHandler {
        fn start_dragging(
            &self,
            _browser: Option<&mut Browser>,
            drag_data: Option<&mut DragData>,
            allowed_ops: DragOperationsMask,
            x: ::std::os::raw::c_int,
            y: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            let (Some(view), Some(data)) = (self.view.upgrade(), drag_data) else { return 0 };
            view.start_drag(data, allowed_ops, x, y) as _
        }

        fn update_drag_cursor(&self, _browser: Option<&mut Browser>, operation: DragOperationsMask) {
            if let Some(view) = self.view.upgrade() {
                view.drag_operation(operation);
            }
        }

        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            let (w, h) = self.view.upgrade().map_or((800, 600), |v| v.logical_size());
            if let Some(rect) = rect {
                *rect = Rect { x: 0, y: 0, width: w.max(1), height: h.max(1) };
            }
        }

        fn screen_info(
            &self,
            _browser: Option<&mut Browser>,
            screen_info: Option<&mut ScreenInfo>,
        ) -> ::std::os::raw::c_int {
            let (Some(info), Some(view)) = (screen_info, self.view.upgrade()) else { return 0 };
            let (w, h) = view.logical_size();
            info.device_scale_factor = view.scale() as f32;
            info.depth = 24;
            info.depth_per_component = 8;
            info.rect = Rect { x: 0, y: 0, width: w.max(1), height: h.max(1) };
            info.available_rect = info.rect.clone();
            1
        }

        fn on_scroll_offset_changed(&self, _browser: Option<&mut Browser>, x: f64, y: f64) {
            if let Some(view) = self.view.upgrade() {
                view.scrolled_to(x, y);
            }
        }

        fn on_popup_show(&self, _browser: Option<&mut Browser>, show: ::std::os::raw::c_int) {
            if let Some(view) = self.view.upgrade() {
                view.popup_show(show != 0);
            }
        }

        fn on_popup_size(&self, _browser: Option<&mut Browser>, rect: Option<&Rect>) {
            if let (Some(view), Some(r)) = (self.view.upgrade(), rect) {
                view.popup_move(r.x, r.y, r.width, r.height);
            }
        }

        fn on_paint(
            &self,
            _browser: Option<&mut Browser>,
            type_: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            buffer: *const u8,
            width: ::std::os::raw::c_int,
            height: ::std::os::raw::c_int,
        ) {
            let Some(view) = self.view.upgrade() else { return };
            if buffer.is_null() || width <= 0 || height <= 0 {
                return;
            }
            let len = width as usize * height as usize * 4;
            // SAFETY: CEF guarantees width*height*4 bytes of BGRA for this call.
            let pixels = unsafe { std::slice::from_raw_parts(buffer, len) };
            view.on_cpu_frame(is_popup(&type_), pixels, width, height);
        }

        fn on_accelerated_paint(
            &self,
            _browser: Option<&mut Browser>,
            type_: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            info: Option<&AcceleratedPaintInfo>,
        ) {
            if let (Some(view), Some(info)) = (self.view.upgrade(), info) {
                view.on_dmabuf_frame(is_popup(&type_), info);
            }
        }
    }
}

fn is_popup(type_: &PaintElementType) -> bool {
    *type_.as_ref() == sys::cef_paint_element_type_t::PET_POPUP
}

wrap_display_handler! {
    struct SurfDisplayHandler {
        view: View,
    }

    impl DisplayHandler {
        fn on_address_change(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            url: Option<&CefString>,
        ) {
            let is_main = frame.is_some_and(|f| f.is_main() == 1);
            let url = url.map(|u| u.to_string()).filter(|u| !u.starts_with("chrome-error:"));
            if let (true, Some(view), Some(url)) = (is_main, self.view.upgrade(), url) {
                view.set_uri(&url);
            }
        }

        fn on_fullscreen_mode_change(&self, _browser: Option<&mut Browser>, fullscreen: ::std::os::raw::c_int) {
            if let Some(view) = self.view.upgrade() {
                view.set_fullscreen(fullscreen == 1);
            }
        }

        fn on_favicon_urlchange(&self, _browser: Option<&mut Browser>, icon_urls: Option<&mut CefStringList>) {
            if let (Some(view), Some(urls)) = (self.view.upgrade(), icon_urls) {
                crate::media::on_favicon_urls(&view, crate::media::string_list(urls));
            }
        }

        fn on_auto_resize(&self, _browser: Option<&mut Browser>, new_size: Option<&Size>) -> ::std::os::raw::c_int {
            if let (Some(view), Some(size)) = (self.view.upgrade(), new_size) {
                let (w, h) = (size.width, size.height);
                // on CEF's UI thread, which is GTK's
                glib::idle_add_local_once(move || view.auto_resized(w, h));
            }
            1
        }

        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            if let (Some(view), Some(title)) = (self.view.upgrade(), title) {
                // (NUL: a page may set it, GTK's strings can't hold it)
                view.set_title(&title.to_string().replace('\0', ""));
            }
        }

        fn on_cursor_change(
            &self,
            _browser: Option<&mut Browser>,
            _cursor: ::std::os::raw::c_ulong,
            type_: CursorType,
            _custom_cursor_info: Option<&CursorInfo>,
        ) -> ::std::os::raw::c_int {
            use sys::cef_cursor_type_t as C;
            let name = match *type_.as_ref() {
                C::CT_HAND => "pointer",
                C::CT_IBEAM => "text",
                C::CT_CROSS => "crosshair",
                C::CT_WAIT => "wait",
                C::CT_PROGRESS => "progress",
                C::CT_HELP => "help",
                C::CT_MOVE => "move",
                C::CT_NOTALLOWED => "not-allowed",
                C::CT_EASTWESTRESIZE | C::CT_COLUMNRESIZE => "ew-resize",
                C::CT_NORTHSOUTHRESIZE | C::CT_ROWRESIZE => "ns-resize",
                C::CT_GRAB => "grab",
                C::CT_GRABBING => "grabbing",
                _ => "default",
            };
            if let Some(view) = self.view.upgrade() {
                view.set_page_cursor(name);
            }
            1
        }
    }
}

wrap_load_handler! {
    struct SurfLoadHandler {
        view: View,
    }

    impl LoadHandler {
        fn on_loading_state_change(
            &self,
            _browser: Option<&mut Browser>,
            is_loading: ::std::os::raw::c_int,
            can_go_back: ::std::os::raw::c_int,
            can_go_forward: ::std::os::raw::c_int,
        ) {
            if let Some(view) = self.view.upgrade() {
                view.set_loading_state(is_loading != 0, can_go_back != 0, can_go_forward != 0);
            }
        }

        fn on_load_end(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, _status: ::std::os::raw::c_int) {
            if let (Some(view), Some(frame)) = (self.view.upgrade(), frame)
                && frame.is_main() == 1
            {
                view.set_https_upgrade(None);
                if let Some(browser) = browser {
                    crate::paywall::on_load_end(browser, frame);
                }
            }
        }

        fn on_load_start(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, _transition: TransitionType) {
            if let (Some(view), Some(frame)) = (self.view.upgrade(), frame)
                && frame.is_main() == 1
            {
                view.set_load_error(0, "", "");
                crate::prompts::page_left(&view);
                if let Some(browser) = browser {
                    view.forget_gone_frames(browser);
                }
            }
        }

        fn on_load_error(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            error_code: Errorcode,
            error_text: Option<&CefString>,
            failed_url: Option<&CefString>,
        ) {
            let code = *error_code.as_ref() as i32;
            // ERR_ABORTED: a navigation replaced by another, or stopped
            if code == -3 {
                return;
            }
            if let (Some(view), Some(frame)) = (self.view.upgrade(), frame)
                && frame.is_main() == 1
            {
                // the https:// version of an http:// address failed
                if let Some(http) = view.https_upgrade() {
                    let name = error_text.map(|t| t.to_string()).unwrap_or_default();
                    // a site that doesn't exist, or no network: say that
                    if code == -105 || code == -137 || code == -106 {
                        view.set_https_upgrade(None);
                        view.set_load_error(code, &http, &name);
                    } else {
                        view.https_upgrade_failed(&http, &name);
                    }
                    return;
                }
                let text = error_text.map(|t| t.to_string()).unwrap_or_default();
                view.set_load_error(code, &failed_url.map(|u| u.to_string()).unwrap_or_default(), &text);
            }
        }
    }
}

wrap_life_span_handler! {
    struct SurfLifeSpanHandler {
        view: View,
    }

    impl LifeSpanHandler {
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _popup_id: ::std::os::raw::c_int,
            target_url: Option<&CefString>,
            target_frame_name: Option<&CefString>,
            target_disposition: WindowOpenDisposition,
            user_gesture: ::std::os::raw::c_int,
            _popup_features: Option<&PopupFeatures>,
            window_info: Option<&mut WindowInfo>,
            client: Option<&mut Option<Client>>,
            settings: Option<&mut BrowserSettings>,
            extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            let Some(view) = self.view.upgrade() else { return 1 };
            let select = !is_background(&target_disposition);
            // for an app: no empty tab
            let url = target_url.map(|u| u.to_string()).unwrap_or_default();
            if crate::app_links::hand_over(Some(&view), frame.as_deref(), &url, user_gesture != 0) {
                return 1;
            }
            if let (Some(window_info), Some(client), Some(settings)) = (window_info, client, settings) {
                // Picture-in-Picture (pip.rs)
                let name = target_frame_name.map(|n| n.to_string()).unwrap_or_default();
                if let Some(size) = crate::pip::window_size(&name) {
                    let popup = WebView::new_popup(&view);
                    prepare_popup(&popup, window_info, client, settings, extra_info);
                    settings.background_color = 0xff00_0000;
                    view.picture_in_picture_window(&popup, size);
                    return 0;
                }
                if !view.may_open(&url) {
                    return 1;
                }
                // a real window to the page (window.opener, postMessage, a
                // form's data), which the UI shows as a tab
                if view.open_page(select, |popup| prepare_popup(popup, window_info, client, settings, extra_info)) {
                    return 0;
                }
            }
            if let Some(url) = target_url {
                view.request_new_tab(&url.to_string(), select);
            }
            1
        }

        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let (Some(view), Some(browser)) = (self.view.upgrade(), browser) {
                view.attach_browser(browser.clone());
            }
        }

        /// A page closing itself while it is being printed waits for that.
        fn do_close(&self, _browser: Option<&mut Browser>) -> ::std::os::raw::c_int {
            self.view.upgrade().is_some_and(|v| v.close_must_wait()) as _
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            if let Some(view) = self.view.upgrade() {
                view.browser_closed();
            }
        }
    }
}

wrap_find_handler! {
    struct SurfFindHandler {
        view: View,
    }

    impl FindHandler {
        fn on_find_result(
            &self,
            _browser: Option<&mut Browser>,
            _identifier: ::std::os::raw::c_int,
            count: ::std::os::raw::c_int,
            _selection_rect: Option<&Rect>,
            active_match_ordinal: ::std::os::raw::c_int,
            final_update: ::std::os::raw::c_int,
        ) {
            if let Some(view) = self.view.upgrade() {
                view.find_result(count, active_match_ordinal, final_update != 0);
            }
        }
    }
}

/// What CEF makes a page's popup with, drawn by `popup`.
fn prepare_popup(
    popup: &WebView,
    window_info: &mut WindowInfo,
    client: &mut Option<Client>,
    settings: &mut BrowserSettings,
    extra_info: Option<&mut Option<DictionaryValue>>,
) {
    *window_info = self::window_info(popup);
    *client = Some(self::client(popup));
    settings.windowless_frame_rate = 60;
    settings.background_color = 0xffff_ffff;
    if let Some(extra_info) = extra_info {
        *extra_info = crate::adblock::browser_extra_info();
        crate::paywall::add_extra_info(extra_info);
        crate::shields::add_extra_info(extra_info);
    }
}

fn is_background(disposition: &WindowOpenDisposition) -> bool {
    *disposition.as_ref() == sys::cef_window_open_disposition_t::CEF_WOD_NEW_BACKGROUND_TAB
}

wrap_request_handler! {
    struct SurfRequestHandler {
        view: View,
    }

    impl RequestHandler {
        /// Middle click, Ctrl+click, Shift+click on a link: a new tab
        /// (Chromium would otherwise open it in this one).
        fn on_open_urlfrom_tab(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            target_url: Option<&CefString>,
            target_disposition: WindowOpenDisposition,
            user_gesture: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            use sys::cef_window_open_disposition_t as D;
            let new_tab = matches!(
                *target_disposition.as_ref(),
                D::CEF_WOD_NEW_BACKGROUND_TAB | D::CEF_WOD_NEW_FOREGROUND_TAB | D::CEF_WOD_NEW_WINDOW | D::CEF_WOD_NEW_POPUP
            );
            match (new_tab, self.view.upgrade(), target_url) {
                (true, Some(view), Some(url)) => {
                    let url = url.to_string();
                    if !crate::app_links::hand_over(Some(&view), frame.as_deref(), &url, user_gesture != 0) {
                        view.request_new_tab(&url, !is_background(&target_disposition));
                    }
                    1
                }
                _ => 0,
            }
        }

        /// Invalid certificates: refused (the UI shows its error page)
        /// unless the user chose to continue to that site anyway.
        fn on_certificate_error(
            &self,
            _browser: Option<&mut Browser>,
            cert_error: Errorcode,
            request_url: Option<&CefString>,
            _ssl_info: Option<&mut Sslinfo>,
            callback: Option<&mut Callback>,
        ) -> ::std::os::raw::c_int {
            let code = *cert_error.as_ref() as i32;
            let url = request_url.map(|u| u.to_string()).unwrap_or_default();
            let private = self.view.upgrade().map_or(0, |v| v.session());
            match callback {
                Some(callback) if crate::webview::certificate_allowed(private, &url, code) => {
                    log::warn!("continuing despite certificate error {code} for {url}");
                    callback.cont();
                    1
                }
                _ => 0,
            }
        }

        /// Client certificates: the user picks one, or none.
        fn on_select_client_certificate(
            &self,
            _browser: Option<&mut Browser>,
            is_proxy: ::std::os::raw::c_int,
            host: Option<&CefString>,
            port: ::std::os::raw::c_int,
            certificates: Option<&[Option<X509Certificate>]>,
            callback: Option<&mut SelectClientCertificateCallback>,
        ) -> ::std::os::raw::c_int {
            let Some(callback) = callback else { return 0 };
            let list: Vec<X509Certificate> = certificates.unwrap_or_default().iter().flatten().cloned().collect();
            let host = host.map(|h| h.to_string()).unwrap_or_default();
            log::info!("{host} wants a client certificate: {} fit", list.len());
            // one that tells who a Tor user is
            let view = self.view.upgrade().filter(|v| !v.is_tor());
            let request =
                crate::prompts::ClientCertificateRequest::new(host, port, is_proxy != 0, list, callback.clone());
            // without a page, or a certificate, dropping it goes on with none
            if let Some(view) = view.filter(|_| !request.certificates.is_empty()) {
                crate::prompts::send(Some(view), crate::prompts::PromptEvent::ClientCertificate(request));
            }
            1
        }

        /// HTTP authentication. On the network thread: no view here.
        fn auth_credentials(
            &self,
            browser: Option<&mut Browser>,
            origin_url: Option<&CefString>,
            is_proxy: ::std::os::raw::c_int,
            host: Option<&CefString>,
            port: ::std::os::raw::c_int,
            realm: Option<&CefString>,
            _scheme: Option<&CefString>,
            callback: Option<&mut AuthCallback>,
        ) -> ::std::os::raw::c_int {
            let (Some(browser), Some(callback)) = (browser, callback) else { return 0 };
            let text = |s: Option<&CefString>| s.map(|s| s.to_string()).unwrap_or_default();
            crate::prompts::sign_in_wanted(
                browser.identifier(),
                &text(origin_url),
                is_proxy != 0,
                &text(host),
                port,
                text(realm),
                callback.clone(),
            );
            1
        }

        fn on_render_process_terminated(
            &self,
            _browser: Option<&mut Browser>,
            status: TerminationStatus,
            error_code: ::std::os::raw::c_int,
            _error_string: Option<&CefString>,
        ) {
            let Some(view) = self.view.upgrade() else { return };
            log::warn!("the process of {} ended: {:?} ({error_code})", view.uri(), status);
            crate::prompts::send(Some(view.clone()), crate::prompts::PromptEvent::Responsive);
            view.crashed(status == TerminationStatus::PROCESS_OOM);
        }

        fn on_render_process_unresponsive(
            &self,
            _browser: Option<&mut Browser>,
            callback: Option<&mut UnresponsiveProcessCallback>,
        ) -> ::std::os::raw::c_int {
            let (Some(view), Some(callback)) = (self.view.upgrade(), callback) else { return 0 };
            if !crate::prompts::has_handler() {
                return 0;
            }
            log::warn!("{} does not answer", view.uri());
            let page = crate::prompts::HungPage::new(&view, callback.clone());
            crate::prompts::send(Some(view), crate::prompts::PromptEvent::Hung(page));
            1
        }

        fn on_render_process_responsive(&self, _browser: Option<&mut Browser>) {
            crate::prompts::send(self.view.upgrade(), crate::prompts::PromptEvent::Responsive);
        }

        fn resource_request_handler(
            &self,
            browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _is_navigation: ::std::os::raw::c_int,
            _is_download: ::std::os::raw::c_int,
            request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut ::std::os::raw::c_int>,
        ) -> Option<ResourceRequestHandler> {
            crate::adblock::request_handler(browser.as_deref(), frame.as_deref(), request?, request_initiator)
        }

        fn on_before_browse(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            user_gesture: ::std::os::raw::c_int,
            is_redirect: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            let Some(request) = request else { return 0 };
            let url = CefString::from(&request.url()).to_string();
            // links for apps go to those, not to a page
            let view = self.view.upgrade();
            if crate::app_links::hand_over(view.as_ref(), frame.as_deref(), &url, user_gesture != 0) {
                return 1;
            }
            let (Some(view), Some(frame)) = (view, frame) else { return 0 };
            if frame.is_main() != 1 {
                return 0;
            }
            // a site on the malware or phishing lists (safe_browsing.rs),
            // also when a page sends the browser there
            if let Some(code) = crate::safe_browsing::check(&url, view.session()) {
                view.set_https_upgrade(None);
                view.set_load_error(code, &url, "on the list of dangerous sites");
                return 1;
            }
            // HTTPS-First (https_first.rs)
            if is_redirect != 0 {
                // the https:// version sends us back to http://: no secure site
                if view.https_upgrade().is_some() && url.starts_with("http://") {
                    view.https_upgrade_failed(&url, "the secure site redirects to http://");
                    return 1;
                }
                return 0;
            }
            let method = CefString::from(&request.method()).to_string();
            if !method.eq_ignore_ascii_case("GET") {
                return 0;
            }
            match crate::https_first::upgrade(&url, view.session()) {
                Some(https) => {
                    view.set_https_upgrade(Some(url));
                    frame.load_url(Some(&https.as_str().into()));
                    1
                }
                None => 0,
            }
        }
    }
}
