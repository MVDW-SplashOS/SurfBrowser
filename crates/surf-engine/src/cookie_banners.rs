//! Cookie banners in the renderer: hides them with CSS and clicks them away
//! (surf-cookies' [`Run`]), on the page's own objects through V8. No script
//! goes into the page.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};

use cef::*;
use surf_cookies::{Dom, Page, PageValue, Run};

type Value = PageValue<V8Value>;

/// The page's objects, in the context it was made in (which is entered).
#[derive(Clone)]
struct V8Dom {
    window: V8Value,
    /// (from before the page's scripts: they can replace it)
    reflect: V8Value,
}

fn text(s: &str) -> Option<V8Value> {
    v8_value_create_string(Some(&s.into()))
}

fn to_v8(v: &Value) -> Option<V8Value> {
    match v {
        PageValue::Null => v8_value_create_null(),
        PageValue::Bool(b) => v8_value_create_bool((*b).into()),
        PageValue::Number(n) => v8_value_create_int(*n),
        PageValue::Text(t) => text(t),
        PageValue::Object(o) => Some(o.clone()),
    }
}

fn from_v8(v: Option<V8Value>) -> Value {
    let Some(v) = v.filter(|v| v.is_valid() == 1 && v.is_null() == 0 && v.is_undefined() == 0) else {
        return PageValue::Null;
    };
    if v.is_string() == 1 {
        PageValue::Text(CefString::from(&v.string_value()).to_string())
    } else if v.is_bool() == 1 {
        PageValue::Bool(v.bool_value() == 1)
    } else if v.is_int() == 1 || v.is_uint() == 1 {
        PageValue::Number(v.int_value())
    } else if v.is_object() == 1 {
        PageValue::Object(v)
    } else {
        PageValue::Null
    }
}

/// `of.property`; None too when reading it threw.
fn get(of: &V8Value, property: &str) -> Option<V8Value> {
    let value = of.value_bykey(Some(&property.into()));
    if of.has_exception() == 1 {
        of.clear_exception();
        return None;
    }
    value
}

/// `of.method(arguments)`; None too when it threw.
fn call(of: &V8Value, method: &str, arguments: &[Option<V8Value>]) -> Option<V8Value> {
    let function = get(of, method).filter(|f| f.is_function() == 1)?;
    let value = function.execute_function(Some(&mut of.clone()), Some(arguments));
    if function.has_exception() == 1 {
        function.clear_exception();
        return None;
    }
    value
}

impl V8Dom {
    /// `Reflect.method(...)`: setters and `new`, which CEF has no call for.
    fn reflect(&self, method: &str, arguments: &[Option<V8Value>]) -> Option<V8Value> {
        call(&self.reflect, method, arguments)
    }

    fn construct(&self, class: &str, arguments: &[Option<V8Value>]) -> Option<V8Value> {
        let list = v8_value_create_array(arguments.len() as _)?;
        for (i, a) in arguments.iter().enumerate() {
            list.set_value_byindex(i as _, a.clone().as_mut());
        }
        self.reflect("construct", &[get(&self.window, class), Some(list)])
    }

    /// Adds the stylesheet. False when there is no document to add it to yet.
    fn style(&self, css: &str) -> bool {
        let Some(document) = get(&self.window, "document") else { return true };
        let object = |v: Option<V8Value>| v.filter(|v| v.is_object() == 1);
        let Some(root) = object(get(&document, "documentElement")) else { return false };
        let Some(style) = call(&document, "createElement", &[text("style")]) else { return true };
        self.set(&style, "id", PageValue::Text("surf-cookie-banners".into()));
        self.set(&style, "textContent", PageValue::Text(css.into()));
        call(&object(get(&document, "head")).unwrap_or(root), "appendChild", &[Some(style)]);
        true
    }
}

impl Dom for V8Dom {
    type Node = V8Value;

    fn window(&self) -> V8Value {
        self.window.clone()
    }

    fn get(&self, of: &V8Value, property: &str) -> Value {
        from_v8(get(of, property))
    }

    fn set(&self, of: &V8Value, property: &str, value: Value) {
        self.reflect("set", &[Some(of.clone()), text(property), to_v8(&value)]);
    }

    fn call(&self, of: &V8Value, method: &str, arguments: &[Value]) -> Value {
        let arguments: Vec<_> = arguments.iter().map(to_v8).collect();
        from_v8(call(of, method, &arguments))
    }

    fn event(&self, kind: &str, bubbles: bool) -> Value {
        let Some(init) = v8_value_create_object(None, None) else { return PageValue::Null };
        self.set(&init, "bubbles", PageValue::Bool(bubbles));
        from_v8(self.construct("Event", &[text(kind), Some(init)]))
    }
}

/// A document's banner work, from its start to when it is left.
struct Work {
    context: V8Context,
    dom: V8Dom,
    page: Page,
    /// Once the document is there.
    run: Option<Run<V8Dom>>,
    /// Which [`Step`] is the next. None while the page is left, but kept
    /// for going back to it.
    turn: Option<u64>,
}

thread_local! {
    static WORK: RefCell<HashMap<u64, Work>> = RefCell::default();
    static LAST: Cell<u64> = const { Cell::new(0) };
}

/// Does `f` with the work `id`, in its context. It is out of the map
/// meanwhile: what it does to the page can end it.
fn with(id: u64, f: impl FnOnce(&mut Work)) {
    let Some(mut work) = WORK.with_borrow_mut(|w| w.remove(&id)) else { return };
    if work.context.is_valid() == 0 || work.context.enter() == 0 {
        return;
    }
    let context = work.context.clone();
    f(&mut work);
    let more = work.run.as_ref().is_none_or(|r| r.next().is_some());
    if more {
        WORK.with_borrow_mut(|w| w.insert(id, work));
    } else {
        drop(work);
    }
    context.exit();
}

/// The next step, when it is due.
fn schedule(id: u64, work: &mut Work) {
    let Some(turn) = &mut work.turn else { return };
    if let Some(after) = work.run.as_ref().and_then(Run::next) {
        *turn = LAST.replace(LAST.get() + 1);
        post_delayed_task(ThreadId::RENDERER, Some(&mut Step::new(id, *turn)), after as i64);
    }
}

wrap_task! {
    struct Step {
        id: u64,
        turn: u64,
    }

    impl Task {
        fn execute(&self) {
            with(self.id, |work| {
                if work.turn != Some(self.turn) {
                    return;
                }
                if let Some(run) = &mut work.run {
                    run.step();
                }
                schedule(self.id, work);
            });
        }
    }
}

/// What the page tells.
#[derive(Clone, Copy)]
enum When {
    /// Something was added to the empty document.
    Changed,
    Loaded,
    Left,
    /// Shown, also when gone back to.
    Shown,
}

wrap_v8_handler! {
    struct Listener {
        id: u64,
        when: When,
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
            match self.when {
                When::Changed => with(self.id, |work| {
                    // (its arguments: the changes, the observer)
                    if work.dom.style(&work.page.css)
                        && let Some(observer) = arguments.and_then(|a| a.get(1)?.as_ref())
                    {
                        call(observer, "disconnect", &[]);
                    }
                }),
                When::Loaded => with(self.id, |work| start(self.id, work)),
                When::Left => {
                    let event = arguments.and_then(|a| a.first()?.as_ref());
                    let kept = event.and_then(|e| get(e, "persisted")).is_some_and(|p| p.bool_value() == 1);
                    WORK.with_borrow_mut(|w| match w.get_mut(&self.id) {
                        Some(work) if kept => work.turn = None,
                        _ => {
                            w.remove(&self.id);
                        }
                    });
                }
                When::Shown => with(self.id, |work| {
                    if work.turn.is_none() {
                        work.turn = Some(0);
                        schedule(self.id, work);
                    }
                }),
            }
            1
        }
    }
}

/// A function of the page that tells us. (CEF makes none without a name.)
fn listener(id: u64, when: When) -> Option<V8Value> {
    v8_value_create_function(Some(&"listener".into()), Some(&mut Listener::new(id, when)))
}

/// `target.addEventListener(type, listener)`, from a script of the context.
/// Called without one, the listener is taken for the script's that happens to
/// run: an extension's world can be made while the page's script moves a node
/// into this document. Its function is then of another world than the listener,
/// and Chromium ends the process at the event (a CHECK in
/// JSBasedEventListener::Invoke).
const LISTEN_JS: &str = "(target, type, listener) => target.addEventListener(type, listener)";

/// A class name no site knows.
fn mark() -> String {
    let n = RandomState::new().hash_one(0);
    (0..8).map(|i| (b'a' + (n >> (8 * i)) as u8 % 26) as char).collect()
}

fn start(id: u64, work: &mut Work) {
    work.run = Some(Run::new(work.dom.clone(), work.page.handler, mark()));
    schedule(id, work);
}

/// A frame's new document (its context is entered): `page` is what its
/// banner gets.
pub(crate) fn attach(context: &V8Context, page: Page) {
    let Some(window) = context.global() else { return };
    let Some(document) = get(&window, "document") else { return };
    let id = LAST.replace(LAST.get() + 1);
    let Some(reflect) = get(&window, "Reflect") else { return };
    let (mut listen, mut exception) = (None, None);
    context.eval(Some(&LISTEN_JS.into()), Some(&"surf-cookies".into()), 1, Some(&mut listen), Some(&mut exception));
    let Some(listen) = listen else { return };
    let listen = |target: &V8Value, kind: &str, when: When| {
        listen.execute_function(None, Some(&[Some(target.clone()), text(kind), listener(id, when)]));
    };
    let dom = V8Dom { window, reflect };
    if !dom.style(&page.css) {
        let options = v8_value_create_object(None, None);
        if let Some(options) = &options {
            dom.set(options, "childList", PageValue::Bool(true));
            dom.set(options, "subtree", PageValue::Bool(true));
        }
        if let Some(observer) = dom.construct("MutationObserver", &[listener(id, When::Changed)]) {
            call(&observer, "observe", &[Some(document.clone()), options]);
        }
    }
    let mut work = Work { context: context.clone(), dom: dom.clone(), page, run: None, turn: Some(0) };
    let loading = matches!(dom.get(&document, "readyState"), PageValue::Text(t) if t == "loading");
    if loading {
        listen(&document, "DOMContentLoaded", When::Loaded);
    } else {
        start(id, &mut work);
    }
    listen(&dom.window, "pagehide", When::Left);
    listen(&dom.window, "pageshow", When::Shown);
    WORK.with_borrow_mut(|w| {
        // (of documents that are gone)
        w.retain(|_, work| work.context.is_valid() == 1);
        w.insert(id, work)
    });
}
