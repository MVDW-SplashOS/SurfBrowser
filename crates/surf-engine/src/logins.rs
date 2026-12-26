//! Sign-in forms. Chromium's password manager lives in its browser windows,
//! which windowless CEF has none of, so a script in each web page tells the
//! UI ([`set_login_handler`]) when the user goes into a sign-in field, what
//! a form was sent with, and whether the sign-in seems done; the UI offers
//! saved passwords and puts one in ([`WebView::fill_login`]).
//!
//! Nothing is given to a page until the user picks an account: scripts on
//! the page cannot ask for one. The site is the frame's address as the
//! browser process knows it, never what the page says, and the script that
//! fills checks it again in the page.

use std::cell::RefCell;

use cef::*;

use crate::webview::WebView;

const LOGIN: &str = "surf-login";

/// What a page's sign-in form does.
#[derive(Clone, Debug, PartialEq)]
pub enum LoginEvent {
    /// The user went into a sign-in field, at this place in the view (None:
    /// in a frame of another site).
    Field { origin: String, at: Option<(i32, i32, i32, i32)> },
    /// Out of it again, or typing.
    Left,
    /// A right click: what the field there asks for (`password`, `user`, `both`
    /// for a user name with a password next to it, `code` for a one-time code),
    /// or nothing.
    Menu { origin: String, asks: String },
    /// The user name of a sign-in that asks for the password on its next
    /// page.
    Username { origin: String, username: String },
    /// A form was sent with a password.
    Submitted { origin: String, username: String, password: String },
    /// The form that was sent went away without a new page.
    Gone,
    /// A new page: whether it asks for a password. `main`: not a frame.
    Page { origin: String, main: bool, password: bool },
}

type Handler = Box<dyn Fn(&WebView, LoginEvent)>;

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
}

/// Who keeps the passwords (normal and private pages; never Tor's).
pub fn set_login_handler(f: impl Fn(&WebView, LoginEvent) + 'static) {
    HANDLER.with_borrow_mut(|h| *h = Some(Box::new(f)));
}

/// Finding the fields, for watching and for filling.
pub(crate) const FIELDS_JS: &str = r#"
  const type = i => (i.type || '').toLowerCase();
  const auto = i => (i.getAttribute('autocomplete') || '').toLowerCase();
  const hint = i => (auto(i) + ' ' + i.name + ' ' + i.id).toLowerCase();
  const visible = i => {
    const r = i.getBoundingClientRect();
    return i.isConnected && r.width > 0 && r.height > 0 && getComputedStyle(i).visibility !== 'hidden';
  };
  const place = i => {
    const r = i.getBoundingClientRect();
    let x = r.x, y = r.y;
    for (let w = window; w !== w.top; w = w.parent) {
      let frame = null;
      try { frame = w.frameElement; } catch (e) {}
      if (!frame) return null;
      const f = frame.getBoundingClientRect();
      x += f.x + frame.clientLeft;
      y += f.y + frame.clientTop;
    }
    return [x, y, r.width, r.height].map(v => v * devicePixelRatio);
  };
  const inputs = scope => [...scope.querySelectorAll('input')];
  const scopeOf = i => i.form || i.getRootNode();
  const textual = i => ['text', 'email', 'tel', ''].includes(type(i)) && !shown.has(i)
    && !/search|otp|one-time|captcha/.test(hint(i));
  const passwords = scope => inputs(scope).filter(i =>
    (type(i) === 'password' || shown.has(i)) && visible(i) && !/one-time|cc-/.test(auto(i)));
  const userFor = (scope, password) => {
    const all = inputs(scope);
    const before = all.slice(0, all.indexOf(password)).filter(textual);
    return before.find(i => /\busername\b/.test(auto(i))) || before.filter(visible).pop()
      || before.filter(i => /user|mail|login/.test(hint(i))).pop() || null;
  };
"#;

const WATCH_JS: &str = r#"(function (report) {
  // password fields a "show password" button made text fields
  const shown = new WeakSet();
  FIELDS
  const send = (kind, data) => report(JSON.stringify({ kind, ...data }));
  const isInput = e => e instanceof HTMLInputElement;
  // a user name asked for before the password's page
  const firstStep = i => textual(i) && (/\b(username|webauthn)\b/.test(auto(i))
    || (/user|mail|login/.test(hint(i)) && /log.?in|sign.?in|auth/i.test(location.pathname + ' ' + location.hostname)));
  const isField = i => {
    if (!isInput(i)) return false;
    const scope = scopeOf(i), all = passwords(scope);
    if (type(i) === 'password') return !/new-password|one-time|cc-/.test(auto(i)) && all.length === 1;
    if (!textual(i)) return false;
    return all.length ? all.length === 1 && !/new-password/.test(auto(all[0])) && userFor(scope, all[0]) === i : firstStep(i);
  };
  let inField = null;
  const enter = e => {
    const i = e.composedPath()[0];
    if (isInput(i) && type(i) === 'password') shown.add(i);
    // (not a page focusing its own form)
    if (!e.isTrusted || (e.type === 'focusin' && !navigator.userActivation.isActive)) return;
    if (isField(i)) { inField = i; send('field', { at: place(i) }); } else leave();
  };
  const leave = () => { if (inField) { inField = null; send('left'); } };
  // what a password manager could put in here (the words are those people read:
  // a field for a code often has no name that tells)
  const asks = i => {
    if (!isInput(i)) return '';
    const words = [hint(i), i.placeholder, i.getAttribute('aria-label') || '', ...[...i.labels || []].map(l => l.textContent)]
      .join(' ').toLowerCase();
    if (/cc-|new-password|captcha/.test(auto(i) + ' ' + i.name)) return '';
    if (['text', 'tel', 'number', 'password', ''].includes(type(i)) && (/one-?time|\botp|totp|2fa|mfa/.test(words)
      || (/code|kode|codice|código|codigo/.test(words)
        && ((i.maxLength >= 4 && i.maxLength <= 10) || /auth|verif|secur|factor|digit|cijfer|ziffer|chiffre|log.?in|sign/.test(words))
        && !/post|zip|promo|coupon|country|land|area|gift|cadeau|discount|korting|voucher|refer|invit/.test(words)))) return 'code';
    if (type(i) === 'password' || shown.has(i)) return 'password';
    if (!textual(i)) return '';
    const all = passwords(scopeOf(i));
    if (all.length) return userFor(scopeOf(i), all[0]) === i ? 'both' : '';
    return firstStep(i) ? 'user' : '';
  };
  document.addEventListener('contextmenu', e => {
    if (e.isTrusted) send('menu', { asks: asks(e.composedPath()[0]) });
  }, true);
  document.addEventListener('focusin', enter, true);
  document.addEventListener('click', enter, true);
  document.addEventListener('focusout', leave, true);
  document.addEventListener('input', leave, true);
  document.addEventListener('scroll', leave, true);

  // which of several passwords is the one to keep: the new one
  const chosen = all => {
    const marked = all.find(i => /new-password/.test(auto(i)));
    if (marked) return marked;
    return all.find((i, n) => all.some((o, m) => m !== n && o.value === i.value)) || all[Math.min(1, all.length - 1)];
  };
  let last = '', watching = 0, answered = false;
  const sent = scope => {
    const all = passwords(scope).filter(i => i.value);
    if (!all.length) {
      const user = inputs(scope).find(i => visible(i) && i.value && firstStep(i));
      if (user) send('user', { username: user.value });
      return;
    }
    const password = chosen(all), username = (userFor(scope, all[0]) || {}).value || '';
    answered = true;
    const now = username + '\n' + password.value;
    if (now !== last) { last = now; send('sent', { username, password: password.value }); }
    // gone twice in a row: not just a spinner in its place
    clearInterval(watching);
    let gone = 0, left = 60;
    watching = setInterval(() => {
      gone = visible(password) ? 0 : gone + 1;
      if (gone === 2) { last = ''; send('gone'); }
      if (gone === 2 || !--left) clearInterval(watching);
    }, 500);
  };
  document.addEventListener('submit', e => { if (e.isTrusted) sent(e.composedPath()[0]); }, true);
  document.addEventListener('keydown', e => {
    const i = e.composedPath()[0];
    if (e.isTrusted && e.key === 'Enter' && isInput(i)) sent(scopeOf(i));
  }, true);
  document.addEventListener('click', e => {
    if (!e.isTrusted) return;
    const b = e.composedPath().find(n => n instanceof Element
      && n.matches('button, input[type=submit], input[type=button], input[type=image], [role=button], a'));
    if (b) sent(b.form || b.closest('form') || b.getRootNode());
  }, true);
  // (not one that was answered within that second: it would say that it asks
  // again, and the sign-in was not offered for saving)
  const page = () => setTimeout(() => answered || send('page', {
    main: window === window.top,
    password: passwords(document).some(i => !/new-password/.test(auto(i))),
  }), 1000);
  if (document.readyState === 'complete') page(); else window.addEventListener('load', page);
})"#;

const FILL_JS: &str = r#"(function (origin, username, password) {
  if (location.origin !== origin) return;
  const shown = new WeakSet();
  FIELDS
  let target = document.activeElement;
  while (target && target.shadowRoot && target.shadowRoot.activeElement) target = target.shadowRoot.activeElement;
  if (!(target instanceof HTMLInputElement)) return;
  const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
  const put = (i, value) => {
    if (!i || i.readOnly || i.disabled || i.value === value) return;
    set.call(i, value);
    i.dispatchEvent(new InputEvent('input', { bubbles: true, composed: true, inputType: 'insertReplacementText' }));
    i.dispatchEvent(new Event('change', { bubbles: true }));
  };
  const scope = scopeOf(target);
  const field = passwords(scope).find(i => !/new-password/.test(auto(i)));
  const user = field ? userFor(scope, field) : target;
  if (username && user && visible(user)) put(user, username);
  put(field, password);
})"#;

/// Renderer: watches a new document.
pub(crate) fn on_context_created(frame: &mut Frame, context: &mut V8Context) {
    if !CefString::from(&frame.url()).to_string().starts_with("http") {
        return;
    }
    watch(frame, context, LOGIN, &WATCH_JS.replace("FIELDS\n", FIELDS_JS));
    watch(frame, context, crate::forms::FORM, &crate::forms::watch_js());
}

/// Runs `code`, a function that gets one to report to the browser process
/// with (messages of `name`).
pub(crate) fn watch(frame: &Frame, context: &mut V8Context, name: &str, code: &str) {
    let mut handler = Report::new(frame.clone(), name.to_string());
    let Some(report) = v8_value_create_function(Some(&"report".into()), Some(&mut handler)) else { return };
    let (mut watch, mut exception) = (None, None);
    context.eval(Some(&code.into()), Some(&name.into()), 1, Some(&mut watch), Some(&mut exception));
    if let Some(watch) = watch {
        watch.execute_function(None, Some(&[Some(report)]));
    }
}

wrap_v8_handler! {
    struct Report {
        frame: Frame,
        name: String,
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
            let json = arguments.and_then(|a| a.first()?.as_ref().map(|v| CefString::from(&v.string_value())));
            if let (Some(json), Some(mut message)) = (json, process_message_create(Some(&self.name.as_str().into()))) {
                if let Some(args) = message.argument_list() {
                    args.set_string(0, Some(&json));
                }
                self.frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            }
            1
        }
    }
}

/// `https://example.com` of an address; None for anything but web pages.
pub fn web_origin(url: &str) -> Option<String> {
    let uri = gtk::glib::Uri::parse(url, gtk::glib::UriFlags::NONE).ok()?;
    let scheme = uri.scheme().to_string();
    let host = uri.host().filter(|h| !h.is_empty())?.to_lowercase();
    let host = if host.contains(':') { format!("[{host}]") } else { host };
    let default = match scheme.as_str() {
        "https" => 443,
        "http" => 80,
        _ => return None,
    };
    let port = uri.port();
    Some(if port < 0 || port == default { format!("{scheme}://{host}") } else { format!("{scheme}://{host}:{port}") })
}

/// A field's place in the view.
pub(crate) fn place(at: &serde_json::Value, scale: f64) -> Option<(i32, i32, i32, i32)> {
    let mut n = at.as_array()?.iter().map(|x| x.as_f64().map(|x| (x / scale) as i32));
    Some((n.next()??, n.next()??, n.next()??, n.next()??))
}

fn parse(json: &str, origin: String, scale: f64) -> Option<LoginEvent> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let text = |key: &str| v[key].as_str().unwrap_or_default().to_string();
    Some(match v["kind"].as_str()? {
        "field" => LoginEvent::Field { origin, at: place(&v["at"], scale) },
        "left" => LoginEvent::Left,
        "menu" => LoginEvent::Menu { origin, asks: text("asks") },
        "user" => LoginEvent::Username { origin, username: text("username") },
        "sent" => LoginEvent::Submitted { origin, username: text("username"), password: text("password") },
        "gone" => LoginEvent::Gone,
        "page" => LoginEvent::Page {
            origin,
            main: v["main"].as_bool().unwrap_or(false),
            password: v["password"].as_bool().unwrap_or(false),
        },
        _ => return None,
    })
}

/// Browser: a frame's report. True when the message was one.
pub(crate) fn on_browser_message(view: Option<WebView>, frame: Option<&Frame>, message: &ProcessMessage) -> bool {
    if CefString::from(&message.name()).to_string() != LOGIN {
        return false;
    }
    let (Some(view), Some(frame), Some(args)) = (view, frame, message.argument_list()) else { return true };
    let Some(origin) = web_origin(&CefString::from(&frame.url()).to_string()).filter(|_| !view.is_tor()) else {
        return true;
    };
    let Some(event) = parse(&CefString::from(&args.string(0)).to_string(), origin, view.scale().max(0.1)) else {
        return true;
    };
    if matches!(event, LoginEvent::Field { .. }) {
        view.set_login_frame(Some(frame.clone()));
    }
    HANDLER.with_borrow(|h| {
        if let Some(h) = h {
            h(&view, event);
        }
    });
    true
}

/// Puts a sign-in into the frame whose field the user is in, if it still
/// shows `origin`.
pub(crate) fn fill(frame: &Frame, origin: &str, username: &str, password: &str) {
    if web_origin(&CefString::from(&frame.url()).to_string()).as_deref() != Some(origin) {
        return;
    }
    let args = serde_json::json!([origin, username, password]).to_string();
    let code = format!("{}(...{args})", FILL_JS.replace("FIELDS\n", FIELDS_JS));
    frame.execute_java_script(Some(&code.as_str().into()), Some(&LOGIN.into()), 1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins() {
        assert_eq!(web_origin("https://Example.com/login?x=1").as_deref(), Some("https://example.com"));
        assert_eq!(web_origin("https://example.com:443/").as_deref(), Some("https://example.com"));
        assert_eq!(web_origin("http://localhost:8080/a").as_deref(), Some("http://localhost:8080"));
        assert_eq!(web_origin("data:text/html,x"), None);
        assert_eq!(web_origin("about:blank"), None);
    }

    #[test]
    fn events() {
        let o = || "https://example.com".to_string();
        assert_eq!(
            parse(r#"{"kind":"field","at":[10,20,200,40]}"#, o(), 2.0),
            Some(LoginEvent::Field { origin: o(), at: Some((5, 10, 100, 20)) })
        );
        assert_eq!(parse(r#"{"kind":"field","at":null}"#, o(), 1.0), Some(LoginEvent::Field { origin: o(), at: None }));
        assert_eq!(
            parse(r#"{"kind":"menu","asks":"code"}"#, o(), 1.0),
            Some(LoginEvent::Menu { origin: o(), asks: "code".into() })
        );
        assert_eq!(parse(r#"{"kind":"other"}"#, o(), 1.0), None);
    }
}
