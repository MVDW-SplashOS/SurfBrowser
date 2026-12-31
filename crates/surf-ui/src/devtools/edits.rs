//! Changes to the page's files: what was typed is given to the page in place
//! of what the server sends, each time it loads until the tools close.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gtk::glib;
use serde_json::{Value, json};
use surf_engine::DevTools;

use super::page::Page;

pub(crate) struct Edits {
    page: Rc<Page>,
    /// The new texts, by address.
    texts: RefCell<BTreeMap<String, String>>,
}

/// An address without what follows a "#", which is not sent.
fn sent(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

/// An address as a pattern that fits it alone.
fn pattern(url: &str) -> String {
    let mut out = String::new();
    for c in url.chars() {
        if matches!(c, '*' | '?' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The headers of an answer whose text is another now.
fn headers(old: &Value) -> Vec<Value> {
    let gone = ["content-length", "content-encoding", "content-security-policy-report-only", "etag", "last-modified"];
    let mut headers = Vec::new();
    for h in old.as_array().into_iter().flatten() {
        let name = h["name"].as_str().unwrap_or("").to_lowercase();
        if gone.contains(&name.as_str()) || name == "cache-control" {
            continue;
        }
        if name == "content-type" {
            let kind = h["value"].as_str().unwrap_or("").split(';').next().unwrap_or("").trim().to_string();
            headers.push(json!({ "name": "Content-Type", "value": format!("{kind}; charset=utf-8") }));
        } else {
            headers.push(h.clone());
        }
    }
    // (or it would be there still when the tools are gone)
    headers.push(json!({ "name": "Cache-Control", "value": "no-store" }));
    headers
}

impl Edits {
    pub fn new(page: Rc<Page>) -> Self {
        Self { page, texts: RefCell::default() }
    }

    pub fn get(&self, url: &str) -> Option<String> {
        self.texts.borrow().get(sent(url)).cloned()
    }

    pub fn any(&self) -> bool {
        !self.texts.borrow().is_empty()
    }

    pub fn urls(&self) -> Vec<String> {
        self.texts.borrow().keys().cloned().collect()
    }

    pub fn set(&self, url: &str, text: Option<String>) {
        match text {
            Some(text) => self.texts.borrow_mut().insert(sent(url).into(), text),
            None => self.texts.borrow_mut().remove(sent(url)),
        };
        // (what the cache has would not be asked for)
        self.page.edited.set(!self.texts.borrow().is_empty());
        self.page.all().iter().for_each(|s| self.watch(s));
    }

    /// Asks for the answers to change.
    pub fn watch(&self, session: &DevTools) {
        let texts = self.texts.borrow();
        self.page.tell_cache(session);
        if texts.is_empty() {
            return session.send("Fetch.disable", json!({}));
        }
        let patterns: Vec<Value> =
            texts.keys().map(|url| json!({ "urlPattern": pattern(url), "requestStage": "Response" })).collect();
        session.send("Fetch.enable", json!({ "patterns": patterns }));
    }

    /// `Fetch.requestPaused`: the answer waits to go on.
    pub fn paused(&self, session: &DevTools, p: &Value) {
        let id = &p["requestId"];
        // (an error, or a redirect, stays as it is)
        let there = p["responseStatusCode"].as_i64().filter(|s| (200..300).contains(s));
        let text = there.and_then(|_| self.get(p["request"]["url"].as_str().unwrap_or("")));
        match text {
            Some(text) => session.send(
                "Fetch.fulfillRequest",
                json!({
                    "requestId": id, "responseCode": 200, "responseHeaders": headers(&p["responseHeaders"]),
                    "body": glib::base64_encode(text.as_bytes()).as_str(),
                }),
            ),
            None => session.send("Fetch.continueRequest", json!({ "requestId": id })),
        }
    }

    /// Before the tools go.
    pub fn forget(&self) {
        if !self.texts.take().is_empty() {
            self.page.edited.set(false);
            self.page.all().iter().for_each(|s| self.watch(s));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_for_one() {
        assert_eq!(pattern("https://a.example/x?y=*"), "https://a.example/x\\?y=\\*");
    }

    #[test]
    fn what_is_said_of_a_new_text() {
        let old = json!([{"name": "content-type", "value": "text/html; charset=latin1"},
            {"name": "Content-Encoding", "value": "br"}, {"name": "X-A", "value": "1"}, {"name": "Cache-Control", "value": "max-age=9"}]);
        let names: Vec<String> = headers(&old)
            .iter()
            .map(|h| format!("{}: {}", h["name"].as_str().unwrap(), h["value"].as_str().unwrap()))
            .collect();
        assert_eq!(names, ["Content-Type: text/html; charset=utf-8", "X-A: 1", "Cache-Control: no-store"]);
    }

    #[test]
    fn texts_by_address() {
        let edits = Edits::new(Page::new(DevTools::without_page()));
        edits.set("https://a.example/#top", Some("new".into()));
        assert_eq!(edits.get("https://a.example/").as_deref(), Some("new"));
        assert_eq!(edits.urls(), ["https://a.example/"]);
        edits.set("https://a.example/", None);
        assert!(edits.urls().is_empty());
    }
}
