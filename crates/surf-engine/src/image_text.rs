//! Text in images, selected by dragging over it as any text of the page
//! (image_text.js). The script in each page notices the image the pointer
//! rests on; the browser process gets the image's pixels the way Copy Image
//! does and has the UI read them ([`set_image_reader`]).
//!
//! The answer goes to the script's own function, not through the page: what
//! an image of another site says is not for the page to know, until the user
//! selects it.
//!
//! Many can be asked for, one after the other as the pointer goes over them.
//! Which one goes first can change until they are read ([`ImageOrder`]).
//!
//! Messages: `surf-image-text` [id, json] to the browser ({"src"}, {"first": id}
//! for one that goes first now, {"gone": id} when the user left its page), the same
//! name [id, json] back ("" when it was not read), and `surf-image-words` [json]:
//! to the browser what is selected or which translation the pointer is over,
//! back what to do with a translation (`told` in the script).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use cef::*;
use gtk::gdk;
use gtk::prelude::*;

use crate::webview::WebView;

const TEXT: &str = "surf-image-text";
const WORDS: &str = "surf-image-words";

/// What is known of an image, for the script (`splash_ocr_client::Text::json`).
pub enum ImageSays {
    /// Where there is text, before it is read; more comes. (`"places"` in it
    /// is 1, or 2 when that is all of it.)
    Places(String),
    /// "{}" when nothing.
    Text(String),
    /// It is to be asked again.
    Later,
}

pub type ImageAnswer = std::rc::Rc<dyn Fn(ImageSays)>;

/// How an image that was asked for compares to the others; the pointer decides.
#[derive(Clone)]
pub struct ImageOrder(Rc<Asked>);

struct Asked {
    /// the frame's name and the number of the request
    by: (String, i32),
    frame: Option<Frame>,
    /// the highest goes first; 0: nobody waits for it any longer
    turn: Cell<u64>,
}

/// Those nobody points at yet are below this, the first of them the highest.
const POINTED: u64 = 1 << 32;

impl ImageOrder {
    /// The highest goes first.
    pub fn turn(&self) -> u64 {
        self.0.turn.get()
    }

    /// Whether the pointer was not on it yet: it is only likely to be next.
    pub fn is_ahead(&self) -> bool {
        self.turn() < POINTED
    }

    /// Whether its page is still there.
    pub fn wanted(&self) -> bool {
        self.turn() > 0 && self.0.frame.as_ref().is_none_or(|f| f.is_valid() == 1)
    }

    fn new(by: (String, i32), frame: Option<Frame>, ahead: bool) -> ImageOrder {
        let turn = if ahead {
            AHEAD.set(AHEAD.get() - 1);
            AHEAD.get()
        } else {
            next_turn()
        };
        let order = ImageOrder(Rc::new(Asked { by, frame, turn: Cell::new(turn) }));
        ASKED.with_borrow_mut(|a| {
            a.retain(|a| a.strong_count() > 0);
            a.push(Rc::downgrade(&order.0));
        });
        order
    }
}

fn next_turn() -> u64 {
    TURN.set(TURN.get() + 1);
    TURN.get()
}

/// The request goes first from now on, or (`gone`) not at all.
fn reorder(by: &(String, i32), gone: bool) {
    let Some(asked) = ASKED.with_borrow(|a| a.iter().filter_map(Weak::upgrade).find(|a| a.by == *by)) else { return };
    asked.turn.set(if gone { 0 } else { next_turn() });
    REORDERED.with_borrow(|r| r.iter().for_each(|r| r()));
}

type Reader = Box<dyn Fn(&WebView, gdk::Texture, ImageOrder, ImageAnswer)>;

thread_local! {
    static READER: RefCell<Option<Reader>> = const { RefCell::new(None) };
    static WANTED: RefCell<Option<Box<dyn Fn() -> bool>>> = const { RefCell::new(None) };
    /// Told when the order of what was asked is another one.
    static REORDERED: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    static ASKED: RefCell<Vec<Weak<Asked>>> = const { RefCell::new(Vec::new()) };
    static TURN: Cell<u64> = const { Cell::new(POINTED) };
    static AHEAD: Cell<u64> = const { Cell::new(POINTED) };
    /// Renderer: who waits for an answer.
    static WAITING: RefCell<HashMap<i32, (V8Context, V8Value)>> = RefCell::default();
    static NEXT: Cell<i32> = const { Cell::new(1) };
    /// Renderer: what each page's script returned.
    static TOLD: RefCell<Vec<(V8Context, V8Value)>> = const { RefCell::new(Vec::new()) };
}

/// Who reads images, and whether that works here; `reordered` is called when
/// another one goes first, or one is not wanted any longer.
pub fn set_image_reader(
    wanted: impl Fn() -> bool + 'static,
    read: impl Fn(&WebView, gdk::Texture, ImageOrder, ImageAnswer) + 'static,
    reordered: impl Fn() + 'static,
) {
    REORDERED.with_borrow_mut(|r| *r = Some(Box::new(reordered)));
    WANTED.with_borrow_mut(|w| *w = Some(Box::new(wanted)));
    READER.with_borrow_mut(|r| *r = Some(Box::new(read)));
}

/// Text selected in an image: as the page's selection says it, and its lines,
/// each with whether the next one is of the same paragraph.
#[derive(Clone, Default)]
pub struct ImageWords {
    text: String,
    pub parts: Vec<(String, bool)>,
    /// All that the image says: what language it is in is clearer from that.
    pub all: String,
    /// The script's number for it, and where that is.
    n: i64,
    frame: Option<Frame>,
}

/// New text for an image: which of the selected parts it takes the place of,
/// and its pieces, each with whether a space comes after it.
pub struct ImageBlock {
    pub parts: std::ops::Range<usize>,
    pub words: Vec<(String, bool)>,
}

impl ImageWords {
    fn tell(&self, v: serde_json::Value) {
        if let Some(frame) = self.frame.as_ref().filter(|f| f.is_valid() == 1) {
            send(frame, ProcessId::RENDERER, WORDS, None, &v.to_string());
        }
    }

    /// The same selection, or the translation of it.
    pub fn is_same(&self, other: &ImageWords) -> bool {
        let of = |w: &ImageWords| w.frame.as_ref().map(|f| CefString::from(&f.identifier()).to_string());
        self.n == other.n && of(self) == of(other)
    }

    /// A translation is coming (or not after all).
    pub fn set_busy(&self, busy: bool) {
        self.tell(serde_json::json!({"n": self.n, "busy": busy}));
    }

    /// Puts it in the place of what was selected. `back`: from right to left.
    pub fn replace(&self, blocks: &[ImageBlock], back: bool) {
        let blocks: Vec<_> = blocks
            .iter()
            .map(|b| serde_json::json!({"parts": [b.parts.start, b.parts.end], "words": b.words}))
            .collect();
        self.tell(serde_json::json!({"n": self.n, "blocks": blocks, "back": back}));
    }

    /// The image as it was.
    pub fn restore(&self) {
        self.tell(serde_json::json!({"n": self.n, "away": true}));
    }
}

impl WebView {
    /// What `selection` (as in the menu) is, when it is text of an image.
    pub fn image_selection(&self, selection: &str) -> Option<ImageWords> {
        let same = |a: &str, b: &str| a.split_whitespace().eq(b.split_whitespace());
        self.image_words().filter(|w| same(&w.text, selection))
    }

    /// The translation in an image that the pointer is over.
    pub fn image_translation(&self) -> Option<ImageWords> {
        self.image_over().filter(|w| w.frame.as_ref().is_some_and(|f| f.is_valid() == 1))
    }
}

fn parse(json: &str) -> Option<ImageWords> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let part = |p: &serde_json::Value| Some((p[0].as_str()?.to_string(), p[1].as_bool()?));
    Some(ImageWords {
        text: v["text"].as_str()?.into(),
        parts: v["parts"].as_array()?.iter().filter_map(part).collect(),
        all: v["all"].as_str().unwrap_or_default().into(),
        n: v["n"].as_i64().unwrap_or_default(),
        frame: None,
    })
}

/// Browser: a page's message. True when it was one.
pub(crate) fn on_browser_message(view: Option<WebView>, frame: Option<&Frame>, message: &ProcessMessage) -> bool {
    let name = CefString::from(&message.name()).to_string();
    if name != TEXT && name != WORDS {
        return false;
    }
    let (Some(view), Some(frame), Some(args)) = (view, frame, message.argument_list()) else { return true };
    if name == WORDS {
        let json = CefString::from(&args.string(0)).to_string();
        let over = serde_json::from_str::<serde_json::Value>(&json).ok().and_then(|v| v["over"].as_i64());
        let frame = Some(frame.clone());
        match over {
            Some(n) => view.set_image_over((n > 0).then(|| ImageWords { n, frame, ..ImageWords::default() })),
            None => view.set_image_words(parse(&json).map(|w| ImageWords { frame, ..w })),
        }
        return true;
    }
    let (id, json) = (args.int(0), CefString::from(&args.string(1)).to_string());
    let json: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
    let name = CefString::from(&frame.identifier()).to_string();
    for (what, gone) in [("first", false), ("gone", true)] {
        if let Some(id) = json[what].as_i64() {
            // (what it starts or stops is not for inside CEF's callback)
            gtk::glib::idle_add_local_once(move || reorder(&(name, id as i32), gone));
            return true;
        }
    }
    let src = json["src"].as_str().map(String::from);
    let ahead = json["ahead"] == true;
    let order = ImageOrder::new((name, id), Some(frame.clone()), ahead);
    let frame = frame.clone();
    let answer: ImageAnswer = Rc::new(move |says| {
        let (text, more) = match says {
            ImageSays::Places(p) => (p, true),
            ImageSays::Text(t) => (t, false),
            ImageSays::Later => (String::new(), false),
        };
        send(&frame, ProcessId::RENDERER, TEXT, Some((id, more)), &text);
    });
    let wanted = WANTED.with_borrow(|w| w.as_ref().is_some_and(|w| w()));
    let Some(src) = src.filter(|_| wanted) else {
        answer(ImageSays::Text("{}".into()));
        return true;
    };
    let weak = view.downgrade();
    // not inside CEF's callback
    gtk::glib::idle_add_local_once(move || {
        let Some(view) = weak.upgrade() else { return };
        view.image_texture(&src, !ahead, move |image| match (weak.upgrade(), image) {
            (Some(view), Ok(image)) => READER.with_borrow(|r| match r {
                Some(read) => read(&view, image, order, answer),
                None => answer(ImageSays::Text("{}".into())),
            }),
            (_, image) => {
                if let Err(e) = image {
                    log::info!("text in image: {e}");
                }
                answer(if ahead { ImageSays::Later } else { ImageSays::Text("{}".into()) });
            }
        });
    });
    true
}

/// `id`: of the request, and whether more is to come for it.
fn send(frame: &Frame, to: ProcessId, name: &str, id: Option<(i32, bool)>, text: &str) {
    let Some(mut message) = process_message_create(Some(&name.into())) else { return };
    if let Some(args) = message.argument_list() {
        if let Some((id, more)) = id {
            args.set_int(0, id);
            args.set_bool(2, more as _);
        }
        args.set_string(id.is_some() as _, Some(&text.into()));
    }
    frame.send_process_message(to, Some(&mut message));
}

/// Renderer: a new document.
pub(crate) fn on_context_created(frame: &Frame, context: &mut V8Context) {
    let url = CefString::from(&frame.url()).to_string();
    if !["http://", "https://", "file:", "blob:", "about:srcdoc"].iter().any(|s| url.starts_with(s)) {
        return;
    }
    let (mut ask, mut report) = (Ask::new(frame.clone()), Report::new(frame.clone()));
    let ask = v8_value_create_function(Some(&"ask".into()), Some(&mut ask));
    let report = v8_value_create_function(Some(&"report".into()), Some(&mut report));
    let (mut watch, mut exception) = (None, None);
    let code = include_str!("image_text.js");
    context.eval(Some(&code.into()), Some(&TEXT.into()), 1, Some(&mut watch), Some(&mut exception));
    if let Some(e) = exception {
        log::warn!("{TEXT}: {}", CefString::from(&e.message()));
    }
    let told = watch.and_then(|w| w.execute_function(None, Some(&[report, ask]))).filter(|t| t.is_function() == 1);
    if let Some(told) = told {
        TOLD.with_borrow_mut(|t| t.push((context.clone(), told)));
    }
}

/// Renderer: the document went away.
pub(crate) fn on_context_released(context: Option<&mut V8Context>) {
    let Some(context) = context else { return };
    WAITING.with_borrow_mut(|w| w.retain(|_, (c, _)| c.is_same(Some(&mut context.clone())) == 0));
    TOLD.with_borrow_mut(|t| t.retain(|(c, _)| c.is_same(Some(&mut context.clone())) == 0));
}

/// Renderer: an answer. True when it was one.
pub(crate) fn on_renderer_message(frame: Option<&Frame>, message: &ProcessMessage) -> bool {
    let name = CefString::from(&message.name()).to_string();
    if name != TEXT && name != WORDS {
        return false;
    }
    let Some(args) = message.argument_list() else { return true };
    let (to, text) = if name == TEXT {
        let (id, more) = (args.int(0), args.bool(2) == 1);
        (WAITING.with_borrow_mut(|w| if more { w.get(&id).cloned() } else { w.remove(&id) }), args.string(1))
    } else {
        let mut now = frame.and_then(|f| f.v8_context());
        let mut same = |c: &V8Context| now.as_mut().is_some_and(|n| c.is_same(Some(n)) == 1);
        (TOLD.with_borrow(|t| t.iter().find(|(c, _)| same(c)).cloned()), args.string(0))
    };
    let Some((mut context, function)) = to else { return true };
    if context.enter() == 1 {
        let text = v8_value_create_string(Some(&CefString::from(&text)));
        context.exit();
        function.execute_function_with_context(Some(&mut context), None, Some(&[text]));
    }
    true
}

fn string(arguments: Option<&[Option<V8Value>]>) -> Option<String> {
    Some(CefString::from(&arguments?.first()?.as_ref()?.string_value()).to_string())
}

wrap_v8_handler! {
    struct Ask {
        frame: Frame,
    }

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> ::std::os::raw::c_int {
            let (Some(json), Some(context)) = (string(arguments), v8_context_get_current_context()) else { return 0 };
            let Some(answer) = arguments.and_then(|a| a.get(1).cloned().flatten()) else {
                // about one that was asked before
                send(&self.frame, ProcessId::BROWSER, TEXT, Some((0, false)), &json);
                return 1;
            };
            let id = NEXT.get();
            NEXT.set(id.wrapping_add(1).max(1));
            WAITING.with_borrow_mut(|w| w.insert(id, (context, answer)));
            send(&self.frame, ProcessId::BROWSER, TEXT, Some((id, false)), &json);
            if let Some(r) = retval {
                *r = v8_value_create_int(id);
            }
            1
        }
    }
}

wrap_v8_handler! {
    struct Report {
        frame: Frame,
    }

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            _retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> ::std::os::raw::c_int {
            if let Some(json) = string(arguments) {
                send(&self.frame, ProcessId::BROWSER, WORDS, None, &json);
            }
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order() {
        let by = |id| ("frame".to_string(), id);
        let (a, b) = (ImageOrder::new(by(1), None, false), ImageOrder::new(by(2), None, false));
        assert!(a.turn() < b.turn());
        reorder(&by(1), false);
        assert!(a.turn() > b.turn() && b.wanted());
        reorder(&by(2), true);
        assert!(a.wanted() && !b.wanted());
        reorder(&by(3), false);
        // those nobody points at yet: in turn, after all others
        let (c, d) = (ImageOrder::new(by(4), None, true), ImageOrder::new(by(5), None, true));
        assert!(d.wanted() && d.is_ahead() && d.turn() < c.turn() && c.turn() < a.turn());
        reorder(&by(5), false);
        assert!(!d.is_ahead() && d.turn() > a.turn());
    }

    #[test]
    fn words() {
        let w = parse(r#"{"n":3,"text":"a b-\nc","parts":[["a b-",true],["c",false]],"all":"a b-\nc d"}"#).unwrap();
        assert_eq!((w.n, w.text.as_str(), w.all.as_str()), (3, "a b-\nc", "a b-\nc d"));
        assert_eq!(w.parts, [("a b-".to_string(), true), ("c".to_string(), false)]);
        assert!(parse("no").is_none());
    }
}
