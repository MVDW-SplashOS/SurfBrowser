//! Browsing history: pages (address, title) and each visit, in the
//! browser's database (`db.rs`: tables `pages` and `visits`). Shown and
//! searched as one entry per address (title, visits, last visit), newest
//! first, kept in memory too. Private windows add nothing. The address
//! bar's suggestions come from here (see omnibox.rs).

use std::cell::{OnceCell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use adw::prelude::*;
use gtk::glib;
use rusqlite::{Connection, params};
use serde_json::Value;

use crate::{db, favicons};

/// Kept at most; the oldest go.
const LIMIT: usize = 20_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub url: String,
    pub title: String,
    pub visits: u32,
    /// Unix time, seconds.
    pub last: i64,
}

impl Entry {
    /// The title, or the address when the page had none.
    pub fn label(&self) -> &str {
        if self.title.is_empty() { &self.url } else { &self.title }
    }
}

struct Inner {
    db: Rc<Connection>,
    entries: RefCell<Vec<Entry>>,
    listeners: RefCell<Vec<Rc<dyn Fn()>>>,
}

/// The history. Clones share it.
#[derive(Clone)]
pub struct History(Rc<Inner>);

thread_local! {
    static STORE: OnceCell<History> = const { OnceCell::new() };
}

pub fn store() -> History {
    STORE.with(|s| {
        s.get_or_init(|| {
            let db = db::shared();
            // the history.json of earlier versions
            db::import_once("history.json", |text| import_json(&db, text));
            History::with(db)
        })
        .clone()
    })
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Pages worth remembering: web pages and files, not blank or inner pages.
fn worth_keeping(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://") || url.starts_with("file://")
}

impl History {
    /// The history in the database at `path` (for tests).
    pub fn at(path: &Path) -> Self {
        History::with(Rc::new(db::open_or_memory(path)))
    }

    fn with(db: Rc<Connection>) -> Self {
        // the oldest pages go once there are too many
        db::check(
            "trim the history",
            db.execute(
                "DELETE FROM pages WHERE id NOT IN
                   (SELECT page FROM visits GROUP BY page ORDER BY MAX(time) DESC LIMIT ?1)",
                [LIMIT as i64],
            ),
        );
        let entries = load(&db);
        Self(Rc::new(Inner { db, entries: RefCell::new(entries), listeners: RefCell::new(Vec::new()) }))
    }

    /// Newest first.
    pub fn entries(&self) -> Vec<Entry> {
        self.0.entries.borrow().clone()
    }

    /// A visit to `url` (now).
    pub fn record(&self, url: &str, title: &str) {
        self.record_at(url, title, now());
    }

    fn record_at(&self, url: &str, title: &str, when: i64) {
        if !worth_keeping(url) {
            return;
        }
        {
            let mut entries = self.0.entries.borrow_mut();
            let mut entry = match entries.iter().position(|e| e.url == url) {
                Some(i) => entries.remove(i),
                None => Entry { url: url.to_string(), title: String::new(), visits: 0, last: when },
            };
            entry.visits = entry.visits.saturating_add(1);
            entry.last = when;
            if !title.is_empty() {
                entry.title = title.to_string();
            }
            // newest first
            let at = entries.iter().position(|e| e.last <= when).unwrap_or(entries.len());
            entries.insert(at, entry);
            entries.truncate(LIMIT);
        }
        let db = &self.0.db;
        db::check(
            "record a visit",
            db.execute(
                "INSERT INTO pages (url, title) VALUES (?1, ?2)
                 ON CONFLICT (url) DO UPDATE SET title = CASE WHEN ?2 = '' THEN title ELSE ?2 END",
                params![url, title],
            )
            .and_then(|_| {
                db.execute(
                    "INSERT INTO visits (page, time) SELECT id, ?2 FROM pages WHERE url = ?1",
                    params![url, when],
                )
            }),
        );
        self.changed();
    }

    /// The page at `url` got its title.
    pub fn set_title(&self, url: &str, title: &str) {
        if title.is_empty() {
            return;
        }
        let changed = {
            let mut entries = self.0.entries.borrow_mut();
            match entries.iter_mut().find(|e| e.url == url) {
                Some(e) if e.title != title => {
                    e.title = title.to_string();
                    true
                }
                _ => false,
            }
        };
        if changed {
            db::check(
                "set a title",
                self.0.db.execute("UPDATE pages SET title = ?2 WHERE url = ?1", params![url, title]),
            );
            self.changed();
        }
    }

    pub fn remove(&self, url: &str) {
        self.0.entries.borrow_mut().retain(|e| e.url != url);
        db::check("remove a page", self.0.db.execute("DELETE FROM pages WHERE url = ?1", [url]));
        self.changed();
    }

    /// Forgets the visits since `since` (Unix time; 0: all of them), and
    /// pages that have no visits left. A page visited before keeps those
    /// visits.
    pub fn clear_since(&self, since: i64) {
        let db = &self.0.db;
        db::check(
            "clear the history",
            db.execute("DELETE FROM visits WHERE time >= ?1", [since])
                .and_then(|_| db.execute("DELETE FROM pages WHERE id NOT IN (SELECT page FROM visits)", [])),
        );
        *self.0.entries.borrow_mut() = load(db);
        self.changed();
    }

    /// Entries matching every word of `query` (in the address or title),
    /// best first: addresses that start with what was typed, then by how
    /// often and how lately they were visited.
    pub fn search(&self, query: &str, limit: usize) -> Vec<Entry> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        if words.is_empty() {
            return Vec::new();
        }
        let typed = query.trim().to_lowercase();
        let now = now();
        // the best `limit`, smallest score first
        let mut found: Vec<(f64, usize)> = Vec::with_capacity(limit + 1);
        let entries = self.0.entries.borrow();
        for (i, e) in entries.iter().enumerate() {
            if !words.iter().all(|w| contains_ci(&e.url, w) || contains_ci(&e.title, w)) {
                continue;
            }
            let days = (now - e.last).max(0) as f64 / 86_400.0;
            let mut score = (1.0 + e.visits as f64).ln() + 2.0 / (1.0 + days);
            let b = bare(&e.url);
            if starts_ci(b, &typed) {
                score += 10.0;
                // the site itself before its pages
                score += 2.0 / (1.0 + b.trim_end_matches('/').matches('/').count() as f64);
            } else if starts_ci(&e.title, &typed) {
                score += 3.0;
            }
            if found.len() == limit && found.first().is_some_and(|f| f.0 >= score) {
                continue;
            }
            let at = found.partition_point(|f| f.0 < score);
            found.insert(at, (score, i));
            if found.len() > limit {
                found.remove(0);
            }
        }
        found.iter().rev().map(|&(_, i)| entries[i].clone()).collect()
    }

    /// Completes `typed` to the address of a visited site, Chrome's way:
    /// "yout" → "youtube.com/". `None` when no site starts with it.
    pub fn complete(&self, typed: &str) -> Option<String> {
        let t = typed.to_lowercase();
        if t.is_empty() || t.contains(char::is_whitespace) {
            return None;
        }
        let entries = self.0.entries.borrow();
        complete_in(entries.iter().map(|e| bare(&e.url)), &t).map(|c| format!("{typed}{}", &c[typed.len()..]))
    }

    /// Adds another browser's visits (url, title, unix time); a visit that is
    /// already here (same page, same second) is not added twice. Returns
    /// the number of pages it has visits for.
    pub fn import(&self, visits: &[(String, String, i64)]) -> usize {
        let db = &self.0.db;
        let run = || -> rusqlite::Result<usize> {
            let tx = db.unchecked_transaction()?;
            let mut pages = std::collections::HashSet::new();
            {
                let mut page = tx.prepare(
                    "INSERT INTO pages (url, title) VALUES (?1, ?2)
                     ON CONFLICT (url) DO UPDATE SET title = CASE WHEN title = '' THEN ?2 ELSE title END",
                )?;
                let mut visit = tx.prepare(
                    "INSERT INTO visits (page, time) SELECT id, ?2 FROM pages p WHERE url = ?1
                     AND NOT EXISTS (SELECT 1 FROM visits v WHERE v.page = p.id AND v.time = ?2)",
                )?;
                for (url, title, time) in visits {
                    if !worth_keeping(url) {
                        continue;
                    }
                    page.execute(params![url, title])?;
                    visit.execute(params![url, time])?;
                    pages.insert(url.as_str());
                }
            }
            tx.execute(
                "DELETE FROM pages WHERE id NOT IN
                   (SELECT page FROM visits GROUP BY page ORDER BY MAX(time) DESC LIMIT ?1)",
                [LIMIT as i64],
            )?;
            let n = pages.len();
            tx.commit()?;
            Ok(n)
        };
        let n = db::check("import history", run()).unwrap_or(0);
        *self.0.entries.borrow_mut() = load(db);
        self.changed();
        n
    }

    /// Tells the listeners to look again (history itself unchanged).
    pub fn touch(&self) {
        let listeners: Vec<_> = self.0.listeners.borrow().clone();
        for f in listeners {
            f();
        }
    }

    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.0.listeners.borrow_mut().push(Rc::new(f));
    }

    fn changed(&self) {
        let listeners: Vec<_> = self.0.listeners.borrow().clone();
        for f in listeners {
            f();
        }
    }
}

/// One entry per page, newest first.
fn load(db: &Connection) -> Vec<Entry> {
    let query = |db: &Connection| -> rusqlite::Result<Vec<Entry>> {
        let mut st = db.prepare(
            "SELECT url, title, COUNT(*), MAX(time) FROM pages JOIN visits ON visits.page = pages.id
             GROUP BY pages.id ORDER BY MAX(time) DESC LIMIT ?1",
        )?;
        let rows = st.query_map([LIMIT as i64], |r| {
            Ok(Entry {
                url: r.get(0)?,
                title: r.get(1)?,
                visits: r.get::<_, i64>(2)?.clamp(0, u32::MAX as i64) as u32,
                last: r.get(3)?,
            })
        })?;
        rows.collect()
    };
    db::check("read the history", query(db)).unwrap_or_default()
}

/// The history.json of earlier versions: {"entries": [{url, title, visits,
/// last}]}. Its visits all count at the last one (no more than 100).
fn import_json(db: &Connection, text: &str) {
    let Ok(value) = serde_json::from_str::<Value>(text) else { return };
    let run = || -> rusqlite::Result<()> {
        let tx = db.unchecked_transaction()?;
        for e in value["entries"].as_array().into_iter().flatten() {
            let Some(url) = e["url"].as_str() else { continue };
            let title = e["title"].as_str().unwrap_or_default();
            let last = e["last"].as_i64().unwrap_or(0);
            tx.execute(
                "INSERT INTO pages (url, title) VALUES (?1, ?2) ON CONFLICT (url) DO NOTHING",
                params![url, title],
            )?;
            for _ in 0..e["visits"].as_u64().unwrap_or(1).clamp(1, 100) {
                tx.execute(
                    "INSERT INTO visits (page, time) SELECT id, ?2 FROM pages WHERE url = ?1",
                    params![url, last],
                )?;
            }
        }
        tx.commit()
    };
    db::check("import history.json", run());
}

/// An address without its scheme and "www.".
/// Whether `hay` contains `needle` (lowercase), ignoring case, without
/// copying `hay` (search runs over all of history on every key).
fn contains_ci(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if !hay.is_ascii() || !needle.is_ascii() {
        return hay.to_lowercase().contains(needle);
    }
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

/// Whether `hay` starts with `prefix` (lowercase), ignoring case.
fn starts_ci(hay: &str, prefix: &str) -> bool {
    match hay.get(..prefix.len()) {
        Some(p) if hay.is_ascii() => p.eq_ignore_ascii_case(prefix),
        _ => hay.to_lowercase().starts_with(prefix),
    }
}

/// [`History::complete`] over the visited addresses (bare, newest first)
/// for `t` (lowercase): the site (or page) starting with `t` that has the
/// most visits under it. One sort, so a long history (an imported one)
/// doesn't make typing wait.
fn complete_in<'a>(addresses: impl Iterator<Item = &'a str>, t: &str) -> Option<String> {
    // only addresses starting with what was typed can be or count for a candidate
    let starts = |b: &str| b.get(..t.len()).is_some_and(|p| p.eq_ignore_ascii_case(t));
    let near: Vec<&str> = addresses.filter(|b| starts(b)).collect();
    let host = |b: &'a str| &b[..b.find('/').unwrap_or(b.len())];
    if near.iter().all(|b| t.len() <= host(b).len()) {
        // a site is being typed: its visits are those of its pages
        let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        let mut order = Vec::new();
        for &b in &near {
            let n = counts.entry(host(b)).or_insert(0);
            if *n == 0 {
                order.push(host(b));
            }
            *n += 1;
        }
        let mut best: Option<(usize, &str)> = None;
        for h in order {
            let candidate = format!("{h}/");
            if candidate.len() > t.len() && starts_ci(&candidate, t) && best.is_none_or(|(v, _)| counts[h] > v) {
                best = Some((counts[h], h));
            }
        }
        return best.map(|(_, h)| format!("{h}/"));
    }
    let mut sorted = near.clone();
    sorted.sort_unstable();
    let under = |prefix: &str| {
        let from = sorted.partition_point(|x| *x < prefix);
        sorted[from..].partition_point(|x| x.starts_with(prefix))
    };
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut best: Option<(usize, String)> = None;
    for b in near {
        let host_end = b.find('/').unwrap_or(b.len());
        // complete to the site, or to the page when more was typed
        let site = t.len() <= host_end;
        let key = if site { &b[..host_end] } else { b };
        if !seen.insert(key) {
            continue;
        }
        let candidate = if site { format!("{key}/") } else { key.to_string() };
        if candidate.len() <= t.len() || !starts_ci(&candidate, t) {
            continue;
        }
        let visits = under(candidate.trim_end_matches('/'));
        if best.as_ref().is_none_or(|(v, _)| visits > *v) {
            best = Some((visits, candidate));
        }
    }
    best.map(|(_, c)| c)
}

pub fn bare(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.strip_prefix("www.").unwrap_or(rest)
}

// ---- the History dialog ----------------------------------------------------

/// Shown at most; search to find older pages.
const SHOWN: usize = 500;

/// The History dialog: pages by day, a search, and Clear History. `open`
/// loads an address.
pub fn show(parent: &impl IsA<gtk::Widget>, open: Rc<dyn Fn(&str)>) {
    let history = store();
    let search = crate::ui::search_entry("Search History");
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let empty = adw::StatusPage::builder()
        .icon_name("document-open-recent-symbolic")
        .title("No History")
        .description("Pages you visit are listed here")
        .vexpand(true)
        .build();
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    content.append(&list);
    let scroller = gtk::ScrolledWindow::builder()
        .child(
            &adw::Clamp::builder()
                .child(&content)
                .maximum_size(720)
                .margin_top(12)
                .margin_bottom(12)
                .margin_start(12)
                .margin_end(12)
                .build(),
        )
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let stack = gtk::Stack::new();
    stack.add_named(&scroller, Some("list"));
    stack.add_named(&empty, Some("empty"));

    let clear = gtk::Button::builder().label("Clear History…").build();
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&search));
    header.pack_end(&clear);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&stack));
    let dialog = adw::Dialog::builder().title("History").content_width(760).content_height(640).child(&view).build();

    let fill: Rc<dyn Fn()> = {
        let (list, search, stack, dialog) = (list.clone(), search.clone(), stack.clone(), dialog.downgrade());
        Rc::new(move || {
            while let Some(c) = list.first_child() {
                list.remove(&c);
            }
            let query = search.text().to_string();
            let entries = if query.trim().is_empty() {
                history.entries().into_iter().take(SHOWN).collect()
            } else {
                let mut e = history.search(&query, SHOWN);
                e.sort_by_key(|e| std::cmp::Reverse(e.last));
                e
            };
            stack.set_visible_child_name(if entries.is_empty() { "empty" } else { "list" });
            let mut day = String::new();
            for e in entries {
                let when = glib::DateTime::from_unix_local(e.last).ok();
                let this_day = when.as_ref().map(day_label).unwrap_or_default();
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(e.label()).as_str())
                    .subtitle(glib::markup_escape_text(bare(&e.url)).as_str())
                    .subtitle_lines(1)
                    .title_lines(1)
                    .activatable(true)
                    .build();
                if this_day != day {
                    // a day's header goes on its first row
                    day = this_day.clone();
                    let label = gtk::Label::builder().label(&this_day).xalign(0.0).css_classes(["heading"]).build();
                    let header_row =
                        gtk::ListBoxRow::builder().child(&label).activatable(false).selectable(false).build();
                    label.set_margin_top(12);
                    label.set_margin_bottom(6);
                    label.set_margin_start(6);
                    header_row.add_css_class("history-day");
                    list.append(&header_row);
                }
                row.add_prefix(&favicons::image(&e.url));
                let time = when.and_then(|w| w.format("%H:%M").ok()).map(|t| t.to_string()).unwrap_or_default();
                row.add_suffix(&gtk::Label::builder().label(&time).css_classes(["dim-label", "numeric"]).build());
                let remove = gtk::Button::builder()
                    .icon_name("user-trash-symbolic")
                    .tooltip_text("Remove from History")
                    .valign(gtk::Align::Center)
                    .css_classes(["flat"])
                    .build();
                let url = e.url.clone();
                remove.connect_clicked(move |_| store().remove(&url));
                row.add_suffix(&remove);
                let (url, open, dialog) = (e.url.clone(), open.clone(), dialog.clone());
                row.connect_activated(move |_| {
                    open(&url);
                    if let Some(d) = dialog.upgrade() {
                        d.close();
                    }
                });
                list.append(&row);
            }
        })
    };
    fill();
    let f = fill.clone();
    search.connect_search_changed(move |_| f());
    // a list of rows with day headers: no boxed look for headers
    list.remove_css_class("boxed-list");
    list.add_css_class("navigation-sidebar");
    let f = Rc::downgrade(&fill);
    // (the dialog keeps the closure; once it is gone this does nothing)
    store().connect_changed(move || {
        if let Some(f) = f.upgrade() {
            f();
        }
    });
    // the closure lives as long as the dialog
    dialog.connect_closed(move |_| {
        let _ = &fill;
    });
    clear.connect_clicked(crate::clear_data::show);
    dialog.present(Some(parent));
    search.grab_focus();
}

fn day_label(when: &glib::DateTime) -> String {
    let today = glib::DateTime::now_local().ok();
    let date = |d: &glib::DateTime| (d.year(), d.day_of_year());
    if let Some(today) = today {
        if date(when) == date(&today) {
            return "Today".into();
        }
        if today.add_days(-1).is_ok_and(|y| date(when) == date(&y)) {
            return "Yesterday".into();
        }
    }
    when.format("%A %-d %B %Y").map(|s| s.to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp() -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("surf-history-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("browser.sqlite")
    }

    #[test]
    fn completes_a_long_history_quickly() {
        let mut urls: Vec<String> = (0..200_000).map(|i| format!("https://www.youtube.com/watch?v={i}")).collect();
        urls.extend((0..1000).map(|i| format!("https://youtu{i}.example/")));
        let start = std::time::Instant::now();
        let got = complete_in(urls.iter().map(|u| bare(u)), "you");
        assert_eq!(got.as_deref(), Some("youtube.com/"));
        let got = complete_in(urls.iter().map(|u| bare(u)), "youtube.com/watch?v=1999");
        assert_eq!(got.as_deref(), Some("youtube.com/watch?v=19990"));
        assert!(start.elapsed() < std::time::Duration::from_secs(2), "{:?}", start.elapsed());
    }

    #[test]
    fn searches_a_long_history_quickly() {
        let h = History::at(&temp());
        *h.0.entries.borrow_mut() = (0..200_000)
            .map(|i| Entry {
                url: format!("https://www.youtube.com/watch?v={i}"),
                title: format!("Video number {i} - YouTube"),
                visits: 1,
                last: i,
            })
            .collect();
        let start = std::time::Instant::now();
        assert_eq!(h.search("youtube", 8).len(), 8);
        eprintln!("search: {:?}", start.elapsed());
        assert_eq!(h.complete("youtube").as_deref(), Some("youtube.com/"));
        eprintln!("search + complete: {:?}", start.elapsed());
        assert!(start.elapsed() < std::time::Duration::from_secs(2), "{:?}", start.elapsed());
    }

    #[test]
    fn records_searches_and_completes() {
        let path = temp();
        let h = History::at(&path);
        h.record_at("about:blank", "", 1);
        h.record_at("https://www.youtube.com/", "YouTube", 100);
        h.record_at("https://www.youtube.com/watch?v=x", "A video", 200);
        h.record_at("https://github.com/rust-lang/rust", "Rust", 150);
        h.record_at("https://www.youtube.com/", "YouTube", 300);
        let e = h.entries();
        assert_eq!(e.len(), 3);
        assert_eq!((e[0].url.as_str(), e[0].visits), ("https://www.youtube.com/", 2));
        assert_eq!(h.search("yout", 5)[0].url, "https://www.youtube.com/");
        assert_eq!(h.search("rust lang", 5).len(), 1);
        assert_eq!(h.search("video", 5)[0].title, "A video");
        assert_eq!(h.complete("yout").as_deref(), Some("youtube.com/"));
        assert_eq!(h.complete("YouT").as_deref(), Some("YouTube.com/"));
        assert_eq!(h.complete("github.com/r").as_deref(), Some("github.com/rust-lang/rust"));
        assert_eq!(h.complete("nothing"), None);
        assert_eq!(h.complete("youtube.com/"), Some("youtube.com/watch?v=x".into()));
        h.set_title("https://github.com/rust-lang/rust", "rust-lang/rust");
        let again = History::at(&path);
        assert_eq!(again.entries(), h.entries());
        // the last hour goes, the visits before it stay
        again.clear_since(250);
        assert_eq!(again.entries().len(), 3);
        assert!(again.entries().iter().all(|e| e.last < 250));
        let youtube = again.entries().into_iter().find(|e| e.url == "https://www.youtube.com/").unwrap();
        assert_eq!((youtube.visits, youtube.last, youtube.title.as_str()), (1, 100, "YouTube"));
        again.remove("https://www.youtube.com/");
        again.clear_since(0);
        assert!(again.entries().is_empty());
        assert!(History::at(&path).entries().is_empty());
    }

    #[test]
    fn imports_the_old_file() {
        let db = db::open_or_memory(Path::new("/nonexistent/dir/x.sqlite"));
        import_json(
            &db,
            r#"{"entries": [{"url": "https://a.example/", "title": "A", "visits": 3, "last": 50},
                            {"url": "https://b.example/", "title": "", "visits": 1, "last": 70}]}"#,
        );
        let h = History::with(Rc::new(db));
        let e = h.entries();
        assert_eq!(e.len(), 2);
        assert_eq!((e[0].url.as_str(), e[1].visits, e[1].title.as_str()), ("https://b.example/", 3, "A"));
    }

    #[test]
    fn days() {
        let now = glib::DateTime::now_local().unwrap();
        assert_eq!(day_label(&now), "Today");
        assert_eq!(day_label(&now.add_days(-1).unwrap()), "Yesterday");
        let old = glib::DateTime::from_local(2020, 3, 5, 12, 0, 0.0).unwrap();
        assert!(day_label(&old).contains(" 5 ") && day_label(&old).ends_with("2020"));
    }

    #[test]
    fn nothing_to_look_for() {
        let h = History::at(&temp());
        assert!(h.search("  ", 5).is_empty());
        assert!(contains_ci("anything", "") && contains_ci("CAF\u{c9}", "caf\u{e9}") && !contains_ci("a", "b"));
        let visits = [("about:blank".to_string(), String::new(), 5), ("https://a.example/".to_string(), "A".into(), 5)];
        assert_eq!(h.import(&visits), 1);
    }
}
