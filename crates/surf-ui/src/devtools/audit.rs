//! The Audit panel: what is wrong with the page, for the people who cannot
//! see or hear it, for search engines, for everybody who waits for it; with
//! a score for each, as Lighthouse gives them. Below: what Chromium itself
//! finds wrong while the page is used (its issues).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;
use serde_json::{Value, json};
use surf_engine::DevTools;

use super::page::Page;

const AUDIT: &str = include_str!("audit.js");
/// The page is looked at this long after it has loaded.
const SETTLE: Duration = Duration::from_secs(3);
/// A page that never finishes loading is looked at all the same.
const PATIENCE: Duration = Duration::from_secs(45);
/// Issues listed.
const MAX_ISSUES: usize = 200;

const GROUPS: [&str; 4] = ["Speed", "Accessibility", "Good Practice", "Search Engines"];

/// How a figure of loading counts: its key, its name, its weight, and the
/// values that score 90 and 50, on a phone and on a computer (Lighthouse's).
struct Metric {
    key: &'static str,
    name: &'static str,
    weight: f64,
    phone: (f64, f64),
    computer: (f64, f64),
}

const METRICS: [Metric; 4] = [
    Metric {
        key: "paint",
        name: "First Contentful Paint",
        weight: 10.0,
        phone: (1800.0, 3000.0),
        computer: (934.0, 1600.0),
    },
    Metric {
        key: "largest",
        name: "Largest Contentful Paint",
        weight: 25.0,
        phone: (2500.0, 4000.0),
        computer: (1200.0, 2400.0),
    },
    Metric {
        key: "blocked",
        name: "Total Blocking Time",
        weight: 30.0,
        phone: (200.0, 600.0),
        computer: (150.0, 350.0),
    },
    Metric { key: "shift", name: "Layout Shift", weight: 25.0, phone: (0.1, 0.25), computer: (0.1, 0.25) },
];

/// Abramowitz and Stegun's approximation (7.1.26).
fn erf(x: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.3275911 * x.abs());
    let sum = t * (0.254829592 + t * (-0.284496736 + t * (1.421413741 + t * (-1.453152027 + t * 1.061405429))));
    x.signum() * (1.0 - sum * (-x * x).exp())
}

/// 0 to 1: how a value does among those of the web, by the values that score
/// 0.9 and 0.5 (the curve is a log-normal one).
fn score(value: f64, (good, middle): (f64, f64)) -> f64 {
    if value <= 0.0 {
        return 1.0;
    }
    // (the inverse of erfc at 1/5)
    let x = (value / middle).ln() * 0.9061938024368232 / -(good / middle).ln();
    ((1.0 - erf(x)) / 2.0).clamp(0.0, 1.0)
}

/// The scores of the groups, 0 to 100 (None: nothing to go by).
fn scores(result: &Value, phone: bool) -> [Option<u32>; 4] {
    let whole = |parts: Vec<(f64, f64)>| {
        let weight: f64 = parts.iter().map(|p| p.0).sum();
        (weight > 0.0).then(|| (parts.iter().map(|(w, s)| w * s).sum::<f64>() / weight * 100.0).round() as u32)
    };
    GROUPS.map(|group| {
        if group == GROUPS[0] {
            let of = |m: &Metric| {
                let value = result["metrics"][m.key].as_f64()?;
                Some((m.weight, score(value, if phone { m.phone } else { m.computer })))
            };
            // (a page that painted nothing was not measured)
            return result["metrics"]["paint"].as_f64().and_then(|_| whole(METRICS.iter().filter_map(of).collect()));
        }
        let checks = result["checks"].as_array().into_iter().flatten().filter(|c| c["group"] == group);
        whole(checks.map(|c| (c["weight"].as_f64().unwrap_or(0.0), f64::from(u8::from(fine(c))))).collect())
    })
}

fn fine(check: &Value) -> bool {
    check["found"].as_array().is_none_or(Vec::is_empty)
}

/// Chromium's name of an issue in words, and what it is about.
fn issue(i: &Value) -> (String, String) {
    let code = i["code"].as_str().unwrap_or("");
    let details = i["details"].as_object().and_then(|d| d.values().next()).cloned().unwrap_or_default();
    let of = |key: &str| details[key].as_str().unwrap_or("");
    let title = match code {
        "MixedContentIssue" => "Insecure content in a secure page".to_string(),
        "CookieIssue" => {
            format!("A cookie is refused or soon will be: {}", details["cookie"]["name"].as_str().unwrap_or(""))
        }
        "ContentSecurityPolicyIssue" => format!("Against the content security policy: {}", of("violatedDirective")),
        "CorsIssue" => "Refused by the other site (CORS)".into(),
        "BlockedByResponseIssue" => "The other site does not let this page have it".into(),
        "DeprecationIssue" => format!("Something that will go: {}", words(of("type"))),
        "QuirksModeIssue" => "Laid out as pages of the nineties (no doctype)".into(),
        "HeavyAdIssue" => "An advertisement took too much".into(),
        "GenericIssue" => words(of("errorType")),
        code => words(code.trim_end_matches("Issue")),
    };
    // the first address in it
    fn address(v: &Value) -> Option<String> {
        match v {
            Value::String(s) if s.contains("://") => Some(s.clone()),
            Value::Object(o) => o.values().find_map(address),
            Value::Array(a) => a.iter().find_map(address),
            _ => None,
        }
    }
    (title.trim_end_matches(": ").to_string(), address(&details).unwrap_or_default())
}

/// "FormLabelForNameError" → "Form label for name error".
fn words(name: &str) -> String {
    let mut text = String::new();
    let mut before = ' ';
    for c in name.chars() {
        if c.is_uppercase() && before.is_lowercase() {
            text.push(' ');
            text.extend(c.to_lowercase());
        } else {
            text.push(c);
        }
        before = c;
    }
    text
}

type Reveal = Box<dyn Fn(&Rc<DevTools>, &Value)>;

pub(crate) struct Audit {
    pub root: gtk::Box,
    page: Rc<Page>,
    run: gtk::Button,
    status: gtk::Label,
    result: gtk::Box,
    issues: gtk::ListBox,
    issue_count: Cell<usize>,
    /// An audit waits for the page to load. Counts them.
    waiting: Cell<Option<u32>>,
    number: Cell<u32>,
    /// Shows an element (a remote object) in Elements.
    pub reveal: RefCell<Option<Reveal>>,
    /// Whether the page is a phone's.
    pub phone: RefCell<Option<Box<dyn Fn() -> bool>>>,
}

fn heading(text: &str) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).css_classes(["heading"]).build()
}

fn wrapped(text: &str, classes: &[&str]) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar);
    label.css_classes(classes.iter().map(|c| c.to_string()).collect::<Vec<_>>()).build()
}

impl Audit {
    pub fn new(page: Rc<Page>, reload_page: impl Fn() + 'static) -> Rc<Self> {
        let run = gtk::Button::builder().label("Reload and Audit").css_classes(["suggested-action"]).build();
        run.set_halign(gtk::Align::Start);
        let status = wrapped(
            "Loads the page again and looks at how fast that is, whether everybody can use it, and what search engines make of it. \
             Choose a phone in Device to have it judged as one.",
            &["dim-label"],
        );
        let result = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).visible(false).build();
        let issues = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["card"]).build();
        let none = wrapped("Chromium has found nothing wrong", &["dim-label"]);
        none.set_margin_top(6);
        none.set_margin_bottom(6);
        none.set_margin_start(8);
        issues.set_placeholder(Some(&none));
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_start(12)
            .margin_end(12)
            .margin_top(12)
            .margin_bottom(12)
            .build();
        content.append(&run);
        content.append(&status);
        content.append(&result);
        content.append(&heading("Issues"));
        content.append(&issues);
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        let scroller = gtk::ScrolledWindow::builder().child(&content).vexpand(true);
        root.append(&scroller.hscrollbar_policy(gtk::PolicyType::Never).build());
        let audit = Rc::new(Self {
            root,
            page,
            run,
            status,
            result,
            issues,
            issue_count: Cell::new(0),
            waiting: Cell::new(None),
            number: Cell::new(0),
            reveal: RefCell::default(),
            phone: RefCell::default(),
        });
        let weak = Rc::downgrade(&audit);
        audit.root.connect_map(move |_| {
            if let Some(a) = weak.upgrade() {
                a.page.send_documents("Audits.enable", json!({}));
            }
        });
        let weak = Rc::downgrade(&audit);
        audit.run.connect_clicked(move |_| {
            let Some(a) = weak.upgrade() else { return };
            a.begin();
            reload_page();
        });
        audit
    }

    fn begin(self: &Rc<Self>) {
        let number = self.number.get() + 1;
        self.number.set(number);
        self.waiting.set(Some(number));
        self.run.set_sensitive(false);
        self.result.set_visible(false);
        self.status.set_label("Loading the page…");
        self.look_after(PATIENCE, number);
    }

    fn look_after(self: &Rc<Self>, time: Duration, number: u32) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(time, move || {
            if let Some(a) = weak.upgrade().filter(|a| a.waiting.get() == Some(number)) {
                a.waiting.set(None);
                a.look();
            }
        });
    }

    /// The page has loaded.
    pub fn loaded(self: &Rc<Self>) {
        if let Some(number) = self.waiting.get() {
            self.status.set_label("Looking at the page…");
            self.look_after(SETTLE, number);
        }
    }

    /// Another page: its own issues.
    pub fn navigated(&self) {
        super::empty(&self.issues);
        self.issue_count.set(0);
    }

    fn look(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        // (a page whose policy forbids it is looked at as well: this is no
        // script of the page)
        let params = json!({ "expression": AUDIT, "awaitPromise": true, "returnByValue": true });
        self.page.session.call("Runtime.evaluate", params, move |r| {
            let Some(a) = weak.upgrade() else { return };
            a.run.set_sensitive(true);
            match r {
                Ok(r) if r.get("exceptionDetails").is_none() => a.show(&r["result"]["value"]),
                Ok(r) => {
                    let why = r["exceptionDetails"]["exception"]["description"].as_str().unwrap_or("").to_string();
                    a.status.set_label(&format!("The page cannot be looked at: {why}"));
                }
                Err(e) => a.status.set_label(&format!("The page cannot be looked at: {e}")),
            }
        });
    }

    fn show(self: &Rc<Self>, result: &Value) {
        while let Some(c) = self.result.first_child() {
            self.result.remove(&c);
        }
        let phone = self.phone.borrow().as_ref().is_some_and(|p| p());
        self.status.set_label(if phone { "Judged as a phone's page." } else { "Judged as a computer's page." });
        let grid = gtk::Grid::builder().column_spacing(12).row_spacing(8).column_homogeneous(true).build();
        for (i, (group, score)) in GROUPS.iter().zip(scores(result, phone)).enumerate() {
            let cell = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
            cell.append(&wrapped(group, &["caption", "dim-label"]));
            let class = match score {
                Some(90..) => "success",
                Some(50..) => "warning",
                Some(_) => "error",
                None => "dim-label",
            };
            let text = score.map_or("–".into(), |s| s.to_string());
            cell.append(
                &gtk::Label::builder().label(text).xalign(0.0).css_classes(["title-1", "numeric", class]).build(),
            );
            grid.attach(&cell, (i % 2) as i32, (i / 2) as i32, 1, 1);
        }
        self.result.append(&grid);
        for group in GROUPS {
            self.result.append(&heading(group));
            let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["card"]).build();
            let add =
                |child: &gtk::Widget| list.append(&gtk::ListBoxRow::builder().child(child).activatable(false).build());
            if group == GROUPS[0] {
                for m in &METRICS {
                    let Some(value) = result["metrics"][m.key].as_f64() else { continue };
                    let good = value <= if phone { m.phone.0 } else { m.computer.0 };
                    let text = if m.key == "shift" { format!("{value:.3}") } else { format!("{value:.0} ms") };
                    let row = row(good, m.name);
                    row.append(&gtk::Label::builder().label(text).css_classes(["numeric"]).build());
                    add(row.upcast_ref());
                }
            }
            let checks = result["checks"].as_array().into_iter().flatten().filter(|c| c["group"] == group);
            let (well, wrong): (Vec<&Value>, Vec<&Value>) = checks.partition(|c| fine(c));
            wrong.into_iter().for_each(|c| add(self.wrong(c).upcast_ref()));
            for check in well {
                add(row(true, check["title"].as_str().unwrap_or("")).upcast_ref());
            }
            self.result.append(&list);
        }
        self.result.set_visible(true);
    }

    /// A check with what it found, to open.
    fn wrong(self: &Rc<Self>, check: &Value) -> gtk::Expander {
        let found = check["found"].as_array().cloned().unwrap_or_default();
        let title = format!("{} ({})", check["title"].as_str().unwrap_or(""), found.len());
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).margin_start(24).build();
        content.set_margin_bottom(6);
        content.append(&wrapped(check["why"].as_str().unwrap_or(""), &["dim-label"]));
        for one in found {
            let text = one["text"].as_str().unwrap_or("");
            let Some(selector) = one["element"].as_str().map(str::to_string) else {
                content.append(&super::code::line(text));
                continue;
            };
            let label = super::code::line(
                if text.is_empty() { selector.clone() } else { format!("{text}  {selector}") }.as_str(),
            );
            label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            let button = gtk::Button::builder()
                .child(&label)
                .tooltip_text(format!("Show {selector}"))
                .css_classes(["flat", "devtools-declaration"])
                .build();
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(a) = weak.upgrade() {
                    a.show_element(&selector);
                }
            });
            content.append(&button);
        }
        let expander = gtk::Expander::builder().label_widget(&row(false, &title)).child(&content).build();
        expander.set_margin_start(8);
        expander
    }

    fn show_element(self: &Rc<Self>, selector: &str) {
        let weak = Rc::downgrade(self);
        let expression = format!("document.querySelector({})", json!(selector));
        self.page.session.call("Runtime.evaluate", json!({ "expression": expression }), move |r| {
            if let (Some(a), Ok(r)) = (weak.upgrade(), r)
                && let Some(reveal) = &*a.reveal.borrow()
            {
                reveal(&a.page.session, &r["result"]);
            }
        });
    }

    pub fn on_event(&self, method: &str, p: &Value) {
        if method != "Audits.issueAdded" || self.issue_count.get() >= MAX_ISSUES {
            return;
        }
        let (title, address) = issue(&p["issue"]);
        let row = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_start(8).margin_end(8).build();
        row.set_margin_top(4);
        row.set_margin_bottom(4);
        row.append(&wrapped(&title, &[]));
        if !address.is_empty() {
            let label = super::code::line(&address);
            label.set_tooltip_text(Some(&address));
            label.add_css_class("dim-label");
            label.add_css_class("caption");
            row.append(&label);
        }
        // (the same again and again: once)
        let key = format!("{title}\n{address}");
        let mut there = self.issues.first_child();
        while let Some(r) = there {
            if r.widget_name() == key {
                return;
            }
            there = r.next_sibling();
        }
        let list_row = gtk::ListBoxRow::builder().child(&row).activatable(false).build();
        list_row.set_widget_name(&key);
        self.issues.append(&list_row);
        self.issue_count.set(self.issue_count.get() + 1);
    }
}

/// Well or not, and what.
fn row(good: bool, text: &str) -> gtk::Box {
    let row = gtk::Box::builder().spacing(8).margin_start(8).margin_end(8).margin_top(4).margin_bottom(4).build();
    let (icon, class, says) = if good {
        ("object-select-symbolic", "success", "Good")
    } else {
        ("dialog-warning-symbolic", "warning", "To improve")
    };
    let image = gtk::Image::builder().icon_name(icon).tooltip_text(says).css_classes([class]).build();
    row.append(&image);
    let label = wrapped(text, &[]);
    label.set_hexpand(true);
    row.append(&label);
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_of_figures() {
        for m in &METRICS {
            for of in [m.phone, m.computer] {
                assert!((score(of.0, of) - 0.9).abs() < 0.001 && (score(of.1, of) - 0.5).abs() < 0.001, "{}", m.name);
            }
        }
        assert_eq!(score(0.0, (1.0, 2.0)), 1.0);
        assert!(score(1e9, (1.0, 2.0)) < 0.001);
    }

    fn result() -> Value {
        let check = |group: &str, weight: u32, found: Value| json!({"group": group, "title": format!("Check {weight}"), "weight": weight, "why": "Because", "found": found});
        json!({"metrics": {"paint": 934, "largest": 1200, "blocked": 0, "shift": 0},
               "checks": [check("Accessibility", 3, json!([])), check("Accessibility", 1, json!([{"element": "#a", "text": "2 : 1"}])),
                          check("Good Practice", 5, json!([{"text": "http://a.example"}]))]})
    }

    #[test]
    fn scores_of_a_page() {
        assert_eq!(scores(&result(), false), [Some(96), Some(75), Some(0), None]);
        assert_eq!(scores(&json!({}), true), [None; 4]);
    }

    #[test]
    fn issues_in_words() {
        assert_eq!(words("FormLabelForNameError"), "Form label for name error");
        let cookie = json!({"code": "CookieIssue", "details": {"cookieIssueDetails": {
            "cookie": {"name": "id"}, "request": {"url": "https://a.example/"}}}});
        assert_eq!(issue(&cookie), ("A cookie is refused or soon will be: id".into(), "https://a.example/".into()));
        assert_eq!(issue(&json!({"code": "SomethingNewIssue"})).0, "Something new");
        assert_eq!(issue(&json!({})), (String::new(), String::new()));
    }

    #[gtk::test]
    fn what_is_shown() {
        adw::init().unwrap();
        let audit = Audit::new(Page::new(DevTools::without_page()), || {});
        audit.show(&result());
        for expander in crate::test_widgets::all::<gtk::Expander>(&audit.root) {
            expander.set_expanded(true);
        }
        for text in ["75", "Check 1 (1)", "2 : 1  #a", "934 ms", "Judged as a computer's page."] {
            assert!(crate::test_widgets::has(&audit.root, text), "{text}");
        }
        let added =
            json!({"issue": {"code": "MixedContentIssue", "details": {"d": {"insecureURL": "http://a.example/x"}}}});
        audit.on_event("Audits.issueAdded", &added);
        audit.on_event("Audits.issueAdded", &added);
        assert_eq!(audit.issue_count.get(), 1);
        assert!(crate::test_widgets::has(&audit.issues, "http://a.example/x"));
        audit.navigated();
        assert_eq!(audit.issue_count.get(), 0);
        // no page: it says so, and can be asked again
        audit.begin();
        assert!(!audit.run.is_sensitive());
        audit.waiting.set(None);
        audit.look();
        assert!(audit.run.is_sensitive() && audit.status.label().starts_with("The page cannot be looked at"));
    }
}
