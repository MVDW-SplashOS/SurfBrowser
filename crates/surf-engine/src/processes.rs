//! The browser's processes, for a task manager, and chrome://flags'
//! Relaunch.

use std::cell::RefCell;

use serde_json::{Value, json};

use crate::extension_tabs::query_host;

/// A page (or another site's frame in one) a renderer shows.
#[derive(Clone, Debug, PartialEq)]
pub struct ProcessPage {
    /// The tab's browser id (0 for none, such as an extension's background).
    pub browser: i32,
    pub title: String,
    pub url: String,
    /// Another site's frame inside the page.
    pub subframe: bool,
    /// The extension the page belongs to.
    pub extension: Option<String>,
}

/// One of the engine's processes.
#[derive(Clone, Debug, PartialEq)]
pub struct ChildProcess {
    pub pid: u32,
    /// "renderer", or Chromium's name of the kind: "GPU", "Utility", ...
    pub kind: String,
    /// What a utility process does ("Network Service", "Audio Service").
    pub name: String,
    pub pages: Vec<ProcessPage>,
}

fn parse(v: &Value) -> Vec<ChildProcess> {
    let text = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
    v["processes"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|p| {
                    Some(ChildProcess {
                        pid: p["pid"].as_u64().filter(|&pid| pid > 0)? as u32,
                        kind: text(p, "kind"),
                        name: text(p, "name"),
                        pages: p["tabs"]
                            .as_array()
                            .map(|tabs| {
                                tabs.iter()
                                    .map(|t| ProcessPage {
                                        browser: t["browser"].as_i64().unwrap_or(0) as i32,
                                        title: text(t, "title"),
                                        url: text(t, "url"),
                                        subframe: t["subframe"] == true,
                                        extension: t["extension"].as_str().map(str::to_string),
                                    })
                                    .collect()
                            })
                            .unwrap_or_default(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The engine's child processes now (empty with an engine without them).
pub fn child_processes() -> Vec<ChildProcess> {
    query_host(&json!({"type": "processes"})).map(|v| parse(&v)).unwrap_or_default()
}

/// The processes to end for a tab that does not answer: the page's own when
/// that hangs, else those of other sites' frames in it (none, when the frame
/// that hung is gone).
pub(crate) fn to_stop(processes: &[ChildProcess], browser: i32, page_hangs: bool) -> Vec<u32> {
    let shows = |p: &&ChildProcess| p.pages.iter().any(|t| t.browser == browser && t.subframe != page_hangs);
    processes.iter().filter(|p| p.kind == "renderer").filter(shows).map(|p| p.pid).collect()
}

impl crate::WebView {
    /// Memory saver: unloads the page of this hidden, silent tab; it loads
    /// again (from its address, with its history) when shown. False when
    /// the engine cannot (shown, playing sound, nothing loaded yet).
    pub fn discard(&self) -> bool {
        self.browser_id()
            .is_some_and(|id| crate::extension_tabs::post_host_message(&json!({"type": "discard", "browser": id})))
    }
}

type Handler = Box<dyn Fn()>;

thread_local! {
    static RESTART: RefCell<Option<Handler>> = const { RefCell::new(None) };
}

/// `f` runs when chrome://flags asks for a restart.
pub fn set_restart_handler(f: impl Fn() + 'static) {
    RESTART.with_borrow_mut(|h| *h = Some(Box::new(f)));
}

pub(crate) fn on_restart() {
    gtk::glib::idle_add_local_once(|| RESTART.with_borrow(|h| h.as_ref().map(|f| f())).unwrap_or_default());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_processes() {
        let v = json!({"processes": [
            {"pid": 12, "kind": "renderer", "tabs": [{"browser": 2, "title": "A", "url": "https://a/", "subframe": false},
                {"browser": 2, "title": "A", "url": "https://ads.b", "subframe": true}]},
            {"pid": 0, "kind": "GPU"},
            {"pid": 14, "kind": "Utility", "name": "Network Service"}]});
        let p = parse(&v);
        assert_eq!(p.len(), 2);
        assert_eq!((p[0].pid, p[0].pages.len(), p[0].pages[1].subframe), (12, 2, true));
        assert_eq!((p[1].kind.as_str(), p[1].name.as_str(), p[1].pages.len()), ("Utility", "Network Service", 0));
    }

    #[test]
    fn which_to_stop() {
        let page = |browser, subframe| json!({"browser": browser, "title": "", "url": "", "subframe": subframe});
        let p = parse(&json!({"processes": [
            {"pid": 1, "kind": "renderer", "tabs": [page(2, false)]},
            {"pid": 2, "kind": "renderer", "tabs": [page(2, true)]},
            {"pid": 3, "kind": "renderer", "tabs": [page(3, false), page(3, true)]},
            {"pid": 4, "kind": "GPU"}]}));
        assert_eq!(to_stop(&p, 2, true), [1]);
        assert_eq!(to_stop(&p, 2, false), [2]);
        assert!(to_stop(&p, 4, true).is_empty());
    }
}
