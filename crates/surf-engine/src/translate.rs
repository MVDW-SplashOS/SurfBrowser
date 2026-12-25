//! Translating pages on this computer, with Mozilla's translation engine
//! (the one in Firefox; `translate/` in this crate) and its models, which
//! the UI downloads. No text leaves the computer.
//!
//! The engine is a WebAssembly program, so it runs in a browser of its own
//! that nobody sees: `translate/host.js`, with files only that browser can
//! ask for. A page that is translated gets `translate/page.js`, which sends
//! its paragraphs here and puts the translations in their place.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cef::*;
use gtk::glib;
use gtk::prelude::*;
use serde_json::{Value, json};

use crate::webview::WebView;

const TRANSLATE: &str = "surf-translate";
const HOST: &str = "surf-translator";
/// Only the hidden browser gets an answer from here.
const BASE: &str = "https://surf-translator.invalid/";
/// The engine takes a few hundred MB: gone when unused this long.
const IDLE: Duration = Duration::from_secs(180);

const GLUE: &[u8] = include_bytes!("../translate/bergamot-translator.js");
const WASM: &[u8] = include_bytes!("../translate/bergamot-translator.wasm.zst");
const WORKER: &[u8] = include_bytes!("../translate/worker.js");

/// The files that translate from one language to another.
#[derive(Clone, Debug, PartialEq)]
pub struct TranslationModel {
    pub from: String,
    pub to: String,
    pub model: PathBuf,
    pub lex: PathBuf,
    /// One for both languages, or one for each.
    pub vocabs: Vec<PathBuf>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TranslationEvent {
    /// A new page, and the language it is in if that is clear.
    Page(Option<String>),
    /// The first translated text is in the page.
    Translated,
    Failed(String),
}

type Handler = Box<dyn Fn(&WebView, TranslationEvent)>;

enum Job {
    /// Paragraphs of a page, and the page's name for them.
    Page {
        view: glib::WeakRef<WebView>,
        frame: Frame,
        id: Value,
    },
    Texts(TextsAnswer),
}

/// What [`translate_texts`] is told.
type TextsAnswer = Box<dyn FnOnce(Result<Vec<String>, String>)>;

#[derive(Default)]
struct Host {
    browser: Option<Browser>,
    asked: bool,
    ready: bool,
    waiting: Vec<String>,
    jobs: HashMap<u64, Job>,
    next: u64,
}

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
    static TRANSLATOR: RefCell<Host> = RefCell::default();
    static IDLE_TIMER: RefCell<Option<glib::SourceId>> = const { RefCell::new(None) };
}

/// The model files the hidden page may ask for, by name.
static FILES: Mutex<Option<HashMap<String, PathBuf>>> = Mutex::new(None);

pub fn set_translation_handler(f: impl Fn(&WebView, TranslationEvent) + 'static) {
    HANDLER.with_borrow_mut(|h| *h = Some(Box::new(f)));
}

fn tell(view: &WebView, event: TranslationEvent) {
    HANDLER.with_borrow(|h| {
        if let Some(h) = h {
            h(view, event);
        }
    });
}

// ---- pages -----------------------------------------------------------------

impl WebView {
    /// Translates the page with these models: one, or two by way of a
    /// language between (English).
    pub fn translate(&self, models: Vec<TranslationModel>) {
        let Some(frame) = self.cef_browser().and_then(|b| b.main_frame()) else { return };
        self.set_translation(Some(models.into()));
        let page = include_str!("../translate/page.js");
        run(&frame, &format!("document.dispatchEvent(new CustomEvent('surf-translate', {{ detail: {page} }}))"));
    }

    pub fn show_original(&self) {
        self.set_translation(None);
        if let Some(frame) = self.cef_browser().and_then(|b| b.main_frame()) {
            run(&frame, "window.surfTranslation && window.surfTranslation.stop()");
        }
    }

    pub fn is_translated(&self) -> bool {
        self.translation().is_some()
    }
}

fn run(frame: &Frame, code: &str) {
    frame.execute_java_script(Some(&code.into()), Some(&TRANSLATE.into()), 1);
}

/// Renderer: a new document.
pub(crate) fn on_context_created(frame: &mut Frame, context: &mut V8Context) {
    if frame.is_main() != 1 {
        return;
    }
    let url = CefString::from(&frame.url()).to_string();
    if url == BASE {
        let code = format!("report => {}(report, '{BASE}')", include_str!("../translate/host.js").trim_end());
        crate::logins::watch(frame, context, HOST, &code.replacen("report => (", "(report) => (", 1));
    } else if url.starts_with("http") || url.starts_with("file:") {
        crate::logins::watch(frame, context, TRANSLATE, include_str!("../translate/watch.js"));
    }
}

/// The language of a page that says `lang` and has this text. What it says
/// is often left at a template's "en", so clear text counts for more.
fn language(lang: &str, text: &str) -> Option<String> {
    let said = lang.split(['-', '_', ',']).next().unwrap_or_default().trim().to_lowercase();
    let said = (2..=3).contains(&said.len()).then(|| match said.as_str() {
        "no" => "nb".to_string(),
        "zh" if ["tw", "hk", "hant"].iter().any(|r| lang.to_lowercase().contains(r)) => "zh-Hant".to_string(),
        "zh" => "zh-Hans".to_string(),
        _ => said,
    });
    let found = whatlang::detect(text).filter(|i| i.is_reliable() && text.chars().count() > 150);
    let found = found.and_then(|i| code(i.lang()));
    match (found, &said) {
        // (which Chinese it is only the page knows)
        (Some("zh-Hans"), Some(s)) if s.starts_with("zh") => said,
        (Some(f), _) => Some(f.to_string()),
        (None, _) => said,
    }
}

/// What language a few words are in, and whether that is certain.
pub fn guess_language(text: &str) -> Option<(String, bool)> {
    let found = whatlang::detect(text)?;
    Some((code(found.lang())?.to_string(), found.is_reliable()))
}

fn code(lang: whatlang::Lang) -> Option<&'static str> {
    use whatlang::Lang::*;
    Some(match lang {
        Eng => "en",
        Rus => "ru",
        Cmn => "zh-Hans",
        Spa => "es",
        Por => "pt",
        Ita => "it",
        Ben => "bn",
        Fra => "fr",
        Deu => "de",
        Ukr => "uk",
        Ara => "ar",
        Hin => "hi",
        Jpn => "ja",
        Heb => "he",
        Pol => "pl",
        Kor => "ko",
        Vie => "vi",
        Tur => "tr",
        Tam => "ta",
        Pes => "fa",
        Tha => "th",
        Guj => "gu",
        Kan => "kn",
        Mal => "ml",
        Tel => "te",
        Mar => "mr",
        Nld => "nl",
        Hun => "hu",
        Ell => "el",
        Ces => "cs",
        Bul => "bg",
        Bel => "be",
        Aze => "az",
        Cat => "ca",
        Dan => "da",
        Nob => "nb",
        Swe => "sv",
        Ron => "ro",
        Lit => "lt",
        Lav => "lv",
        Est => "et",
        Fin => "fi",
        Hrv => "hr",
        Slk => "sk",
        Slv => "sl",
        Srp => "sr",
        Ind => "id",
        Urd => "ur",
        Afr => "af",
        _ => return None,
    })
}

/// Browser: a page's message. True when it was one.
pub(crate) fn on_browser_message(view: Option<WebView>, frame: Option<&Frame>, message: &ProcessMessage) -> bool {
    if CefString::from(&message.name()).to_string() != TRANSLATE {
        return false;
    }
    let (Some(view), Some(frame), Some(args)) = (view, frame, message.argument_list()) else { return true };
    if view.is_tor() {
        return true;
    }
    let text = CefString::from(&args.string(0)).to_string();
    let Ok(v) = serde_json::from_str::<Value>(&text) else { return true };
    match v["kind"].as_str() {
        Some("page") => {
            view.set_translation(None);
            let text = |k: &str| v[k].as_str().unwrap_or_default();
            tell(&view, TranslationEvent::Page(language(text("lang"), text("text"))));
        }
        // (a page can only have itself translated, and only when the user did)
        Some("texts") => {
            if let Some(models) = view.translation() {
                translate(&view, frame, &models, &v);
            }
        }
        _ => {}
    }
    true
}

// ---- the translator --------------------------------------------------------

fn translate(view: &WebView, frame: &Frame, models: &[TranslationModel], v: &Value) {
    ask(Job::Page { view: view.downgrade(), frame: frame.clone(), id: v["id"].clone() }, models, &v["texts"]);
}

/// Translates texts that are not a page's.
pub fn translate_texts(
    models: &[TranslationModel],
    texts: &[String],
    answer: impl FnOnce(Result<Vec<String>, String>) + 'static,
) {
    let answer = |r: Result<Vec<String>, String>| answer(r.map(|t| t.iter().map(|t| plain(t)).collect()));
    let texts: Vec<_> = texts.iter().map(|t| marked_up(t)).collect();
    ask(Job::Texts(Box::new(answer)), models, &json!(texts));
}

/// The translator takes and gives HTML.
fn marked_up(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn plain(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let name = rest.find(';').filter(|end| *end <= 9).map(|end| &rest[1..end]);
        let sign = name.and_then(|n| match n {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            _ => {
                let n = n.strip_prefix('#')?;
                let code =
                    n.strip_prefix(['x', 'X']).map_or_else(|| n.parse().ok(), |x| u32::from_str_radix(x, 16).ok());
                char::from_u32(code?)
            }
        });
        out.push(sign.unwrap_or('&'));
        rest = &rest[if sign.is_some() { name.map_or(0, str::len) + 2 } else { 1 }..];
    }
    out + rest
}

fn ask(job: Job, models: &[TranslationModel], texts: &Value) {
    let mut named = Vec::new();
    if let Ok(mut files) = FILES.lock() {
        let files = files.get_or_insert_default();
        for m in models {
            let name = format!("{}-{}", m.from, m.to);
            let mut file = |kind: &str, path: &PathBuf| {
                let file = format!("{name}/{kind}");
                files.insert(file.clone(), path.clone());
                file
            };
            let vocabs: Vec<_> = m.vocabs.iter().enumerate().map(|(i, p)| file(&format!("vocab{i}"), p)).collect();
            let alphas = !m.model.to_string_lossy().ends_with("intgemm8.bin");
            named.push(json!({
                "model": file("model", &m.model), "lex": file("lex", &m.lex), "vocabs": vocabs,
                "name": name, "from": m.from, "to": m.to, "alphas": alphas,
            }));
        }
    }
    let code = TRANSLATOR.with_borrow_mut(|h| {
        h.next += 1;
        h.jobs.insert(h.next, job);
        format!("surfTranslate({})", json!({"job": h.next, "models": named, "texts": texts}))
    });
    let ready = TRANSLATOR.with_borrow_mut(|h| {
        let frame = h.browser.as_ref().filter(|_| h.ready).and_then(|b| b.main_frame());
        if frame.is_none() {
            h.waiting.push(code.clone());
        }
        frame
    });
    match ready {
        Some(frame) => run(&frame, &code),
        None => start(),
    }
    keep();
}

/// Starts the hidden browser.
fn start() {
    if TRANSLATOR.with_borrow_mut(|h| std::mem::replace(&mut h.asked, true)) {
        return;
    }
    log::info!("translate: starting the translator");
    let info = WindowInfo { windowless_rendering_enabled: 1, ..Default::default() };
    let settings = BrowserSettings { windowless_frame_rate: 1, ..Default::default() };
    let mut client = TranslatorClient::new(
        TranslatorRender::new(),
        TranslatorDisplay::new(),
        TranslatorLife::new(),
        TranslatorRequests::new(),
    );
    let ok =
        browser_host_create_browser(Some(&info), Some(&mut client), Some(&BASE.into()), Some(&settings), None, None);
    if ok != 1 {
        failed("the translator does not start");
    }
}

/// (Re)starts the time until the translator stops.
fn keep() {
    let timer = glib::timeout_add_local_once(IDLE, || {
        IDLE_TIMER.take();
        if TRANSLATOR.with_borrow(|h| h.jobs.is_empty()) { close() } else { keep() }
    });
    if let Some(old) = IDLE_TIMER.replace(Some(timer)) {
        old.remove();
    }
}

fn close() {
    let browser = TRANSLATOR.with_borrow_mut(|h| h.browser.take());
    if let Some(host) = browser.and_then(|b| b.host()) {
        log::info!("translate: the translator stops");
        host.close_browser(1);
    }
}

/// Before CEF shuts down: every browser has to be closed.
pub(crate) fn shutdown() {
    if let Some(timer) = IDLE_TIMER.take() {
        timer.remove();
    }
    close();
    let until = std::time::Instant::now() + Duration::from_secs(3);
    while TRANSLATOR.with_borrow(|h| h.asked) && std::time::Instant::now() < until {
        do_message_loop_work();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Nothing that waits will come.
fn failed(why: &str) {
    log::warn!("translate: {why}");
    let jobs = TRANSLATOR.with_borrow_mut(|h| {
        h.waiting.clear();
        std::mem::take(&mut h.jobs)
    });
    let mut told: Vec<WebView> = Vec::new();
    for job in jobs.into_values() {
        let view = match job {
            Job::Page { view, .. } => view.upgrade(),
            Job::Texts(answer) => {
                answer(Err(why.into()));
                None
            }
        };
        if let Some(view) = view.filter(|v| !told.contains(v)) {
            view.show_original();
            tell(&view, TranslationEvent::Failed(why.into()));
            told.push(view);
        }
    }
}

fn answered(v: &Value) {
    if v["ready"] == true {
        let (frame, waiting) = TRANSLATOR.with_borrow_mut(|h| {
            h.ready = true;
            (h.browser.as_ref().and_then(|b| b.main_frame()), std::mem::take(&mut h.waiting))
        });
        if let Some(frame) = frame {
            waiting.iter().for_each(|code| run(&frame, code));
        }
        return;
    }
    if let Some(e) = v["error"].as_str() {
        failed(e);
        return close();
    }
    let job = v["job"].as_u64().and_then(|id| TRANSLATOR.with_borrow_mut(|h| h.jobs.remove(&id)));
    let (view, frame, id) = match job {
        Some(Job::Page { view, frame, id }) => (view, frame, id),
        Some(Job::Texts(answer)) => {
            let texts = v["texts"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(String::from));
            return answer(Ok(texts.collect()));
        }
        None => return,
    };
    if let Some(view) = view.upgrade().filter(|v| v.is_translated()) {
        let detail = json!({"id": id, "texts": v["texts"]});
        run(&frame, &format!("document.dispatchEvent(new CustomEvent('surf-translated', {{ detail: {detail} }}))"));
        tell(&view, TranslationEvent::Translated);
    }
}

wrap_client! {
    struct TranslatorClient {
        render: RenderHandler,
        display: DisplayHandler,
        life: LifeSpanHandler,
        requests: RequestHandler,
    }

    impl Client {
        fn display_handler(&self) -> Option<DisplayHandler> { Some(self.display.clone()) }
        fn render_handler(&self) -> Option<RenderHandler> { Some(self.render.clone()) }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> { Some(self.life.clone()) }
        fn request_handler(&self) -> Option<RequestHandler> { Some(self.requests.clone()) }

        fn on_process_message_received(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _source_process: ProcessId,
            message: Option<&mut ProcessMessage>,
        ) -> ::std::os::raw::c_int {
            let Some(message) = message else { return 0 };
            if CefString::from(&message.name()).to_string() != HOST {
                return 0;
            }
            let text = message.argument_list().map(|a| CefString::from(&a.string(0)).to_string());
            log::debug!("translate: the translator says {:.200}", text.as_deref().unwrap_or_default());
            if let Some(v) = text.and_then(|t| serde_json::from_str(&t).ok()) {
                answered(&v);
            }
            1
        }
    }
}

wrap_render_handler! {
    struct TranslatorRender {}

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            if let Some(rect) = rect {
                *rect = Rect { x: 0, y: 0, width: 1, height: 1 };
            }
        }
    }
}

wrap_display_handler! {
    struct TranslatorDisplay {}

    impl DisplayHandler {
        fn on_console_message(
            &self,
            _browser: Option<&mut Browser>,
            _level: LogSeverity,
            message: Option<&CefString>,
            _source: Option<&CefString>,
            line: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            log::warn!("translate: the translator's line {line}: {}", message.map(ToString::to_string).unwrap_or_default());
            1
        }
    }
}

wrap_life_span_handler! {
    struct TranslatorLife {}

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            let Some(browser) = browser else { return };
            crate::extension_tabs::hide_from_extensions(browser.identifier());
            TRANSLATOR.with_borrow_mut(|h| h.browser = Some(browser.clone()));
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            let next = TRANSLATOR.with_borrow(|h| h.next);
            let old = TRANSLATOR.replace(Host { next, ..Host::default() });
            // asked for while it stopped
            if !old.jobs.is_empty() {
                TRANSLATOR.with_borrow_mut(|h| h.jobs = old.jobs);
                failed("the translator stopped");
            }
        }
    }
}

wrap_request_handler! {
    struct TranslatorRequests {}

    impl RequestHandler {
        fn resource_request_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _is_navigation: ::std::os::raw::c_int,
            _is_download: ::std::os::raw::c_int,
            _request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut ::std::os::raw::c_int>,
        ) -> Option<ResourceRequestHandler> {
            Some(TranslatorFiles::new())
        }

        fn on_render_process_terminated(
            &self,
            _browser: Option<&mut Browser>,
            _status: TerminationStatus,
            _error_code: ::std::os::raw::c_int,
            _error_string: Option<&CefString>,
        ) {
            // (out of memory, most likely)
            failed("the translator stopped");
            close();
        }
    }
}

wrap_resource_request_handler! {
    struct TranslatorFiles {}

    impl ResourceRequestHandler {
        // (the default is to cancel)
        fn on_before_resource_load(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            ReturnValue::CONTINUE
        }

        fn resource_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
        ) -> Option<ResourceHandler> {
            let url = CefString::from(&request?.url()).to_string();
            let name = url.strip_prefix(BASE)?;
            let (mime, body) = match name {
                // (a page without a script would get no host.js)
                "" => ("text/html", b"<!doctype html><script>0</script>".to_vec()),
                "bergamot-translator.js" => ("text/javascript", GLUE.to_vec()),
                "worker.js" => ("text/javascript", worker()),
                "bergamot-translator.wasm" => ("application/wasm", unpack(WASM)?),
                _ => {
                    let path = FILES.lock().ok()?.as_ref()?.get(name)?.clone();
                    let body = std::fs::read(&path).inspect_err(|e| log::warn!("translate: {}: {e}", path.display()));
                    ("application/octet-stream", body.ok()?)
                }
            };
            Some(crate::adblock::respond(mime, Arc::new(body)))
        }
    }
}

/// (tests: another, that needs no real models)
fn worker() -> Vec<u8> {
    let other = std::env::var_os("SURF_TEST_TRANSLATOR").filter(|_| cfg!(debug_assertions));
    other.and_then(|path| std::fs::read(path).ok()).unwrap_or_else(|| WORKER.to_vec())
}

/// Unpacks a zstd file.
pub fn unpack(packed: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    let read = ruzstd::decoding::StreamingDecoder::new(packed).ok()?.read_to_end(&mut out);
    read.inspect_err(|e| log::warn!("translate: cannot unpack: {e}")).ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_as_html() {
        assert_eq!(plain(&marked_up("a < b && \"c\" > d;")), "a < b && \"c\" > d;");
        assert_eq!(plain("l&#39;eau &amp;lt; &#xE9;t&eacute; R&D & co"), "l'eau &lt; ét&eacute; R&D & co");
    }

    #[test]
    fn languages() {
        let dutch = "De gemeente heeft besloten dat de werkzaamheden aan de brug pas volgend jaar beginnen. \
            Bewoners van de wijk krijgen hierover binnenkort een brief, waarin staat hoe zij kunnen reageren.";
        // a template's "en" on a Dutch page
        assert_eq!(language("en", dutch).as_deref(), Some("nl"));
        assert_eq!(language("nl-NL", "Menu").as_deref(), Some("nl"));
        assert_eq!(language("zh-TW", "").as_deref(), Some("zh-Hant"));
        assert_eq!(language("no", "").as_deref(), Some("nb"));
        assert_eq!(language("", "Menu"), None);
        assert_eq!(guess_language(dutch), Some(("nl".into(), true)));
        assert_eq!(guess_language("12 + 3"), None);
    }

    #[test]
    fn detected_languages_have_a_code_of_their_own() {
        let known: Vec<&str> = whatlang::Lang::all().iter().filter_map(|l| code(*l)).collect();
        assert!(known.len() > 45 && known.iter().all(|c| c.len() == 2 || *c == "zh-Hans"));
        let twice = known.iter().filter(|c| known.iter().filter(|k| k == c).count() > 1).count();
        assert_eq!(twice, 0);
        // the page knows which Chinese it is
        let chinese =
            "\u{4eca}\u{5929}\u{5929}\u{6c23}\u{5f88}\u{597d}\u{6211}\u{5011}\u{53bb}\u{516c}\u{5712}".repeat(20);
        assert_eq!(language("zh-HK", &chinese).as_deref(), Some("zh-Hant"));
        assert_eq!(language("zh", "").as_deref(), Some("zh-Hans"));
    }

    #[test]
    fn the_engine_unpacks() {
        assert!(unpack(WASM).unwrap().starts_with(b"\0asm"));
        assert!(unpack(b"nothing").is_none());
    }
}
