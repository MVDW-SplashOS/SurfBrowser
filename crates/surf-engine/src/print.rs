//! Printing. Chromium's print preview needs its own browser windows, so the
//! UI shows the system's print dialog and the page is made a PDF for the
//! chosen paper ([`WebView::print_to_pdf`]).
//!
//! `window.print()` is replaced: it asks the UI. A frame that prints itself
//! (shops and banks print invoices from a hidden frame) sends its document
//! along, since only whole pages can be made a PDF.

use std::cell::RefCell;
use std::path::Path;

use cef::*;

use crate::webview::WebView;

const PRINT: &str = "surf-print";

/// The paper, in inches as it is fed (wider than high: landscape).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paper {
    pub width: f64,
    pub height: f64,
}

const PRINT_JS: &str = r#"(function (report) {
  // once per turn, as a page whose onload and button both print
  let asked = false;
  let closeAt = 0;
  const nativeClose = window.close;
  window.close = function close() {
    const wait = closeAt - Date.now();
    if (wait > 0) setTimeout(() => nativeClose.call(window), wait); else nativeClose.call(window);
  };
  const print = function print() {
    if (asked) return;
    asked = true;
    setTimeout(() => { asked = false; }, 0);
    // print() used to wait for the dialog: a close() right after it must
    // not overtake the request (the browser then keeps the page: hold_open)
    closeAt = Date.now() + 500;
    let html = '';
    if (window !== window.top && document.documentElement) {
      const copy = document.documentElement.cloneNode(true);
      for (const s of copy.querySelectorAll('script, noscript')) s.remove();
      const base = document.createElement('base');
      base.href = document.baseURI;
      const head = copy.querySelector('head') || copy;
      head.prepend(base);
      if (!copy.querySelector('title')) {
        head.prepend(Object.assign(document.createElement('title'), { textContent: document.title || 'Page' }));
      }
      html = '<!DOCTYPE html>' + copy.outerHTML;
    }
    report(html);
  };
  window.print = print;
})"#;

/// Renderer: replaces a new document's `window.print`.
pub(crate) fn on_context_created(frame: &mut Frame, context: &mut V8Context) {
    let mut handler = Report::new(frame.clone());
    let Some(report) = v8_value_create_function(Some(&"report".into()), Some(&mut handler)) else { return };
    let (mut install, mut exception) = (None, None);
    context.eval(Some(&PRINT_JS.into()), Some(&PRINT.into()), 1, Some(&mut install), Some(&mut exception));
    if let Some(install) = install {
        install.execute_function(None, Some(&[Some(report)]));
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
            let html = arguments
                .and_then(|a| a.first()?.as_ref().map(|v| CefString::from(&v.string_value()).to_string()))
                .unwrap_or_default();
            if let Some(mut message) = process_message_create(Some(&PRINT.into())) {
                if let Some(args) = message.argument_list() {
                    args.set_string(0, Some(&html.as_str().into()));
                }
                self.frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            }
            1
        }
    }
}

/// Browser: a page wants to be printed. True when the message was that.
pub(crate) fn on_browser_message(view: Option<WebView>, message: &ProcessMessage) -> bool {
    if CefString::from(&message.name()).to_string() != PRINT {
        return false;
    }
    if let (Some(view), Some(args)) = (view, message.argument_list()) {
        view.print_requested(&CefString::from(&args.string(0)).to_string());
    }
    true
}

pub(crate) type Done = Box<dyn FnOnce(bool)>;

pub(crate) fn to_pdf(host: &BrowserHost, path: &Path, paper: Paper, done: Done) {
    let settings = PdfPrintSettings {
        paper_width: paper.width,
        paper_height: paper.height,
        generate_document_outline: 1,
        ..Default::default()
    };
    let mut callback = PdfDone::new(std::rc::Rc::new(RefCell::new(Some(done))));
    host.print_to_pdf(Some(&path.to_string_lossy().as_ref().into()), Some(&settings), Some(&mut callback));
}

wrap_pdf_print_callback! {
    struct PdfDone {
        done: std::rc::Rc<RefCell<Option<Done>>>,
    }

    impl PdfPrintCallback {
        fn on_pdf_print_finished(&self, _path: Option<&CefString>, ok: ::std::os::raw::c_int) {
            if let Some(done) = self.done.borrow_mut().take() {
                done(ok != 0);
            }
        }
    }
}
