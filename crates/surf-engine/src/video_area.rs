//! Where a page's video is, told at each click and key: the one that may
//! put it in fullscreen. Its picture then fills the screen at once, while
//! the page still makes its first frame of that size (page_frame.rs).

use std::time::{Duration, Instant};

use cef::*;
use serde_json::Value;

use crate::webview::WebView;

const MESSAGE: &str = "surf-video-area";
/// A click or key this long ago did not ask for it.
const FRESH: Duration = Duration::from_secs(3);

/// x, y, width and height in device pixels of the page's frame.
pub type Area = (f64, f64, f64, f64);

const WATCH_JS: &str = r#"(function (report) {
  if (window !== window.top) return;
  const tell = e => {
    if (!e.isTrusted || document.fullscreenElement) return;
    let best = null, most = innerWidth * innerHeight * 0.1;
    for (const v of document.querySelectorAll('video')) {
      const r = v.getBoundingClientRect();
      const w = Math.min(r.right, innerWidth) - Math.max(r.left, 0);
      const h = Math.min(r.bottom, innerHeight) - Math.max(r.top, 0);
      if (w > 0 && h > 0 && w * h > most && v.readyState > 1) { most = w * h; best = r; }
    }
    const d = devicePixelRatio;
    report(JSON.stringify(best && [best.left * d, best.top * d, best.width * d, best.height * d]));
  };
  addEventListener('pointerdown', tell, true);
  addEventListener('keydown', tell, true);
})"#;

pub(crate) fn on_context_created(frame: &mut Frame, context: &mut V8Context) {
    let url = CefString::from(&frame.url()).to_string();
    if frame.is_main() == 1 && (url.starts_with("http") || url.starts_with("file:")) {
        crate::logins::watch(frame, context, MESSAGE, WATCH_JS);
    }
}

pub(crate) fn on_browser_message(view: Option<WebView>, message: &ProcessMessage) -> bool {
    if CefString::from(&message.name()).to_string() != MESSAGE {
        return false;
    }
    let json = message.argument_list().map(|a| CefString::from(&a.string(0)).to_string()).unwrap_or_default();
    if let Some(view) = view {
        view.set_video_area(parse(&json).map(|area| (Instant::now(), area)));
    }
    true
}

fn parse(json: &str) -> Option<Area> {
    let value: Value = serde_json::from_str(json).ok()?;
    let mut n = value.as_array()?.iter().map(Value::as_f64);
    let area = (n.next()??, n.next()??, n.next()??, n.next()??);
    (area.2 >= 1.0 && area.3 >= 1.0).then_some(area)
}

pub(crate) fn fresh(told: Option<(Instant, Area)>) -> Option<Area> {
    told.filter(|(at, _)| at.elapsed() < FRESH).map(|(_, area)| area)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas() {
        assert_eq!(parse("[1,2.5,30,40]"), Some((1.0, 2.5, 30.0, 40.0)));
        assert_eq!(parse("[1,2,0,40]"), None);
        assert_eq!(parse("null"), None);
        assert_eq!(parse("[1,2]"), None);
    }
}
