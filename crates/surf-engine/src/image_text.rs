//! Text in images, selected by dragging over it as any text of the page
//! (image_text.js). The script in each page notices the image the pointer
//! rests on; the browser process gets the image's pixels the way Copy Image
//! does and has the UI read them ([`set_image_reader`]).
//!
//! The answer goes to the script's own function, not through the page: what
//! an image of another site says is not for the page to know, until the user
//! selects it.
//!
//! Messages: `surf-image-text` [id, json] to the browser, the same name
//! [id, json] back ("" when it was not read), and `surf-image-words` [json].

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use cef::*;
use gtk::gdk;
use gtk::prelude::*;

use crate::webview::WebView;

const TEXT: &str = "surf-image-text";
const WORDS: &str = "surf-image-words";

/// What an image says, for the script (`splash_ocr_client::Text::json`);
/// "{}" when nothing, None when it is to be asked again.
pub type ImageAnswer = Box<dyn FnOnce(Option<String>)>;

type Reader = Box<dyn Fn(&WebView, gdk::Texture, ImageAnswer)>;

thread_local! {
    static READER: RefCell<Option<Reader>> = const { RefCell::new(None) };
    static WANTED: RefCell<Option<Box<dyn Fn() -> bool>>> = const { RefCell::new(None) };
    /// Renderer: who waits for an answer.
    static WAITING: RefCell<HashMap<i32, (V8Context, V8Value)>> = RefCell::default();
    static NEXT: Cell<i32> = const { Cell::new(1) };
}

/// Who reads images, and whether that works here.
pub fn set_image_reader(
    wanted: impl Fn() -> bool + 'static,
    read: impl Fn(&WebView, gdk::Texture, ImageAnswer) + 'static,
) {
    WANTED.with_borrow_mut(|w| *w = Some(Box::new(wanted)));
    READER.with_borrow_mut(|r| *r = Some(Box::new(read)));
}

/// Text selected in an image: as the page's selection says it, and its lines,
/// each with whether the next one is of the same paragraph.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ImageWords {
    text: String,
    parts: Vec<(String, bool)>,
}

impl WebView {
    /// The lines of `selection` (as in the menu), when it is text of an image:
    /// each with whether the next one is of the same paragraph.
    pub fn image_selection(&self, selection: &str) -> Option<Vec<(String, bool)>> {
        let same = |a: &str, b: &str| a.split_whitespace().eq(b.split_whitespace());
        self.image_words().filter(|w| same(&w.text, selection)).map(|w| w.parts)
    }
}

fn parse(json: &str) -> Option<ImageWords> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let part = |p: &serde_json::Value| Some((p[0].as_str()?.to_string(), p[1].as_bool()?));
    Some(ImageWords {
        text: v["text"].as_str()?.into(),
        parts: v["parts"].as_array()?.iter().filter_map(part).collect(),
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
        view.set_image_words(parse(&CefString::from(&args.string(0)).to_string()));
        return true;
    }
    let (id, json) = (args.int(0), CefString::from(&args.string(1)).to_string());
    let src = serde_json::from_str::<serde_json::Value>(&json).ok().and_then(|v| Some(v["src"].as_str()?.to_string()));
    let frame = frame.clone();
    let answer =
        move |text: Option<String>| send(&frame, ProcessId::RENDERER, TEXT, Some(id), &text.unwrap_or_default());
    let wanted = WANTED.with_borrow(|w| w.as_ref().is_some_and(|w| w()));
    let Some(src) = src.filter(|_| wanted) else {
        answer(Some("{}".into()));
        return true;
    };
    let weak = view.downgrade();
    // not inside CEF's callback
    gtk::glib::idle_add_local_once(move || {
        let Some(view) = weak.upgrade() else { return };
        view.image_texture(&src, move |image| match (weak.upgrade(), image) {
            (Some(view), Ok(image)) => READER.with_borrow(|r| match r {
                Some(read) => read(&view, image, Box::new(answer)),
                None => answer(Some("{}".into())),
            }),
            (_, image) => {
                if let Err(e) = image {
                    log::info!("text in image: {e}");
                }
                answer(Some("{}".into()));
            }
        });
    });
    true
}

fn send(frame: &Frame, to: ProcessId, name: &str, id: Option<i32>, text: &str) {
    let Some(mut message) = process_message_create(Some(&name.into())) else { return };
    if let Some(args) = message.argument_list() {
        if let Some(id) = id {
            args.set_int(0, id);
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
    if let Some(watch) = watch {
        watch.execute_function(None, Some(&[report, ask]));
    }
}

/// Renderer: the document went away.
pub(crate) fn on_context_released(context: Option<&mut V8Context>) {
    let Some(context) = context else { return };
    WAITING.with_borrow_mut(|w| w.retain(|_, (c, _)| c.is_same(Some(&mut context.clone())) == 0));
}

/// Renderer: an answer. True when it was one.
pub(crate) fn on_renderer_message(message: &ProcessMessage) -> bool {
    if CefString::from(&message.name()).to_string() != TEXT {
        return false;
    }
    let Some(args) = message.argument_list() else { return true };
    let Some((mut context, answer)) = WAITING.with_borrow_mut(|w| w.remove(&args.int(0))) else { return true };
    if context.enter() == 1 {
        let text = v8_value_create_string(Some(&CefString::from(&args.string(1))));
        context.exit();
        answer.execute_function_with_context(Some(&mut context), None, Some(&[text]));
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
            _retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> ::std::os::raw::c_int {
            let (Some(json), Some(answer), Some(context)) =
                (string(arguments), arguments.and_then(|a| a.get(1).cloned().flatten()), v8_context_get_current_context())
            else {
                return 0;
            };
            let id = NEXT.get();
            NEXT.set(id.wrapping_add(1).max(1));
            WAITING.with_borrow_mut(|w| w.insert(id, (context, answer)));
            send(&self.frame, ProcessId::BROWSER, TEXT, Some(id), &json);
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
    fn words() {
        let w = parse(r#"{"text":"a b-\nc","parts":[["a b-",true],["c",false]]}"#).unwrap();
        assert_eq!(w, ImageWords { text: "a b-\nc".into(), parts: vec![("a b-".into(), true), ("c".into(), false)] });
        assert_eq!(parse("no"), None);
    }
}
