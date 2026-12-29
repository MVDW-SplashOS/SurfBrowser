//! The pages a tab was on before and after the one it shows. Chromium's
//! DevTools protocol tells them and goes to one by its number, which stays
//! the page's own whatever the tab did meanwhile (CEF itself lists them, but
//! goes one step at a time).

use serde_json::Value;

use crate::cdp;
use crate::webview::WebView;

#[derive(Clone, Debug, PartialEq)]
pub struct HistoryPage {
    /// For [`WebView::go_to_page`].
    pub id: i64,
    pub url: String,
    pub title: String,
}

/// The pages behind (`back`) or ahead of the current one, the nearest first.
fn pages(answer: &Value, back: bool) -> Vec<HistoryPage> {
    let entries = answer["entries"].as_array().map(Vec::as_slice).unwrap_or_default();
    let Some(current) = answer["currentIndex"].as_u64().map(|i| i as usize).filter(|i| *i < entries.len()) else {
        return Vec::new();
    };
    let page = |e: &Value| {
        let text = |k: &str| e[k].as_str().unwrap_or_default().to_string();
        Some(HistoryPage { id: e["id"].as_i64()?, url: text("url"), title: text("title") })
    };
    if back {
        entries[..current].iter().rev().filter_map(page).collect()
    } else {
        entries[current + 1..].iter().filter_map(page).collect()
    }
}

impl WebView {
    /// The pages Back (or Forward) goes to, the nearest first.
    pub fn pages_to_go(&self, back: bool, done: impl FnOnce(Vec<HistoryPage>) + 'static) {
        let Some(browser) = self.cef_browser() else { return done(Vec::new()) };
        cdp::call(
            &browser,
            "Page.getNavigationHistory",
            &[],
            Box::new(move |answer| {
                done(match answer {
                    Ok(answer) => pages(&answer, back),
                    Err(e) => {
                        log::warn!("the tab's history: {e}");
                        Vec::new()
                    }
                })
            }),
        );
    }

    /// Goes to one of [`WebView::pages_to_go`]; the ones between stay.
    pub fn go_to_page(&self, id: i64) {
        let Some(browser) = self.cef_browser() else { return };
        let done = |answer: Result<Value, String>| {
            if let Err(e) = answer {
                log::warn!("cannot go to that page: {e}");
            }
        };
        cdp::call(&browser, "Page.navigateToHistoryEntry", &[("entryId", id.into())], Box::new(done));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_nearest_first() {
        let entry = |id: i64| json!({"id": id, "url": format!("https://{id}.example/"), "title": format!("Page {id}")});
        let answer = json!({"currentIndex": 2, "entries": [entry(4), entry(5), entry(7), entry(8), entry(9)]});
        let ids = |back| pages(&answer, back).iter().map(|p| p.id).collect::<Vec<_>>();
        assert_eq!((ids(true), ids(false)), (vec![5, 4], vec![8, 9]));
        let first = &pages(&answer, true)[0];
        assert_eq!((first.url.as_str(), first.title.as_str()), ("https://5.example/", "Page 5"));
        // the ends, and answers that make no sense
        assert!(pages(&json!({"currentIndex": 0, "entries": [entry(1)]}), true).is_empty());
        assert!(pages(&json!({"currentIndex": 0, "entries": [entry(1)]}), false).is_empty());
        assert!(pages(&json!({"currentIndex": 3, "entries": [entry(1)]}), true).is_empty());
        assert!(pages(&json!({"currentIndex": -1, "entries": []}), false).is_empty());
        assert!(pages(&Value::Null, true).is_empty());
    }
}
