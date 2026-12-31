//! Password Checkup, as Chrome's: saved passwords that leaked in a data
//! breach, that are used on more than one site, or that are weak.
//!
//! Leaks are looked up in Have I Been Pwned's Pwned Passwords: only the
//! first 5 characters of a password's SHA-1 go out (k-anonymity), and the
//! service answers with every leaked hash that starts with them, padded so
//! the answer's size tells nothing either. It runs when the user asks.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};

use super::store::{self, Entry};

const RANGE_API: &str = "https://api.pwnedpasswords.com/range/";

/// What was found for one saved sign-in.
#[derive(Clone, Debug, Default, PartialEq)]
struct Finding {
    /// Times the password was seen in breaches.
    leaked: u64,
    /// Other sign-ins with the same password.
    reused: usize,
    weak: bool,
}

/// The SHA-1 of a password, as the service writes it (upper-case hex).
fn sha1_hex(password: &str) -> String {
    sha1_smol::Sha1::from(password).digest().to_string().to_uppercase()
}

/// How often `suffix` (the hash after its first 5 characters) appears in
/// a range answer ("SUFFIX:COUNT" lines; padding has count 0).
fn count_in(answer: &str, suffix: &str) -> u64 {
    answer
        .lines()
        .filter_map(|l| l.trim().split_once(':'))
        .find(|(s, _)| s.eq_ignore_ascii_case(suffix))
        .and_then(|(_, n)| n.trim().parse().ok())
        .unwrap_or(0)
}

/// Easy to guess: short, or of one kind of character and not long.
fn is_weak(password: &str) -> bool {
    let n = password.chars().count();
    let kinds = [
        password.chars().any(|c| c.is_lowercase()),
        password.chars().any(|c| c.is_uppercase()),
        password.chars().any(|c| c.is_ascii_digit()),
        password.chars().any(|c| !c.is_alphanumeric()),
    ]
    .iter()
    .filter(|k| **k)
    .count();
    let one_char = password.chars().collect::<HashSet<_>>().len() <= 2;
    n < 8 || (n < 12 && kinds <= 1) || one_char
}

/// Reused passwords: for each entry (by index), how many others share it.
fn reuse(hashes: &[Option<String>]) -> Vec<usize> {
    let mut by: HashMap<&str, usize> = HashMap::new();
    for h in hashes.iter().flatten() {
        *by.entry(h).or_default() += 1;
    }
    hashes.iter().map(|h| h.as_deref().map_or(0, |h| by[h] - 1)).collect()
}

/// Runs off the main thread: reads the passwords, asks for the leaks.
/// `progress` gets (done, all). Passwords stay in here; only the counts
/// come out.
fn check(entries: &[Entry], progress: impl Fn(usize, usize)) -> Result<Vec<Finding>, String> {
    let mut hashes = Vec::new();
    let mut weak = Vec::new();
    for e in entries {
        match store::password(e) {
            Ok(p) if !p.is_empty() => {
                weak.push(is_weak(&p));
                hashes.push(Some(sha1_hex(&p)));
            }
            _ => {
                weak.push(false);
                hashes.push(None);
            }
        }
    }
    let prefixes: Vec<String> =
        hashes.iter().flatten().map(|h| h[..5].to_string()).collect::<HashSet<_>>().into_iter().collect();
    let agent = crate::http::agent(crate::http::Timeouts { whole: Some(15), ..Default::default() }, Some("Surf"));
    let mut answers = HashMap::new();
    for (i, prefix) in prefixes.iter().enumerate() {
        progress(i, prefixes.len());
        let answer = crate::http::get(&agent, &format!("{RANGE_API}{prefix}"), &[("Add-Padding", "true")])
            .map_err(|e| format!("the leak service did not answer ({e})"))?
            .into_body()
            .read_to_string()
            .map_err(|e| e.to_string())?;
        answers.insert(prefix.clone(), answer);
    }
    let reused = reuse(&hashes);
    Ok(hashes
        .iter()
        .zip(weak)
        .zip(reused)
        .map(|((h, weak), reused)| Finding {
            leaked: h.as_ref().map_or(0, |h| answers.get(&h[..5]).map_or(0, |a| count_in(a, &h[5..]))),
            reused,
            weak,
        })
        .collect())
}

/// 52373976 -> "52,373,976"
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn host(origin: &str) -> &str {
    origin.split("://").nth(1).unwrap_or(origin).trim_end_matches('/')
}

/// The checkup's dialog; `open` opens a site (to change its password).
pub fn show(parent: &impl IsA<gtk::Widget>, open: Rc<dyn Fn(&str)>) {
    let start = gtk::Button::builder()
        .label("Check Passwords")
        .halign(gtk::Align::Center)
        .css_classes(["pill", "suggested-action"])
        .build();
    let intro = adw::StatusPage::builder()
        .icon_name("security-high-symbolic")
        .title("Password Checkup")
        .description(
            "Finds saved passwords that leaked in a data breach, that you use on more than one site, or that are \
             easy to guess.\n\nLeaks are looked up in Have I Been Pwned: only the first 5 characters of a \
             scrambled form (hash) of each password are sent, never the password.",
        )
        .child(&start)
        .vexpand(true)
        .build();
    let spinner = adw::StatusPage::builder()
        .paintable(&adw::SpinnerPaintable::new(None::<&gtk::Widget>))
        .title("Checking…")
        .vexpand(true)
        .build();
    let stack = gtk::Stack::new();
    stack.add_named(&intro, Some("intro"));
    stack.add_named(&spinner, Some("busy"));
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&stack));
    let (width, height) = crate::ui::LIST_DIALOG;
    let dialog = adw::Dialog::builder()
        .title("Password Checkup")
        .content_width(width)
        .content_height(height)
        .child(&view)
        .build();

    let (d, st, sp) = (dialog.downgrade(), stack.downgrade(), spinner.downgrade());
    start.connect_clicked(move |_| {
        let (d, st, sp, open) = (d.clone(), st.clone(), sp.clone(), open.clone());
        if let Some(st) = st.upgrade() {
            st.set_visible_child_name("busy");
        }
        super::with_loaded(true, move |loaded| {
            let entries = match loaded {
                Ok(l) => l.entries.clone(),
                Err(e) => return failed(&d, &st, &e),
            };
            // (done, all), from the lookup's thread
            let progress = std::sync::Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
            let shown = progress.clone();
            let sp2 = sp.clone();
            glib::timeout_add_local(Duration::from_millis(200), move || match sp2.upgrade() {
                Some(sp) if sp.is_mapped() || shown[1].load(Ordering::Relaxed) == 0 => {
                    let (done, all) = (shown[0].load(Ordering::Relaxed), shown[1].load(Ordering::Relaxed));
                    if all > 0 {
                        sp.set_description(Some(&format!("Looked up {done} of {all}")));
                    }
                    glib::ControlFlow::Continue
                }
                _ => glib::ControlFlow::Break,
            });
            glib::spawn_future_local(async move {
                let list = entries.clone();
                let result = gio::spawn_blocking(move || {
                    check(&list, |done, all| {
                        progress[0].store(done, Ordering::Relaxed);
                        progress[1].store(all, Ordering::Relaxed);
                    })
                })
                .await
                .unwrap_or_else(|_| Err("stopped".into()));
                match result {
                    Ok(findings) => {
                        log::info!(
                            "password checkup: {} leaked, {} reused, {} weak of {}",
                            findings.iter().filter(|f| f.leaked > 0).count(),
                            findings.iter().filter(|f| f.reused > 0).count(),
                            findings.iter().filter(|f| f.weak).count(),
                            findings.len()
                        );
                        if let Some(st) = st.upgrade() {
                            if let Some(old) = st.child_by_name("results") {
                                st.remove(&old);
                            }
                            st.add_named(&fill(&entries, &findings, &open), Some("results"));
                            st.set_visible_child_name("results");
                        }
                    }
                    Err(e) => failed(&d, &st, &e),
                }
            });
        });
    });
    dialog.present(Some(parent));
}

fn failed(dialog: &glib::WeakRef<adw::Dialog>, stack: &glib::WeakRef<gtk::Stack>, why: &str) {
    log::warn!("password checkup: {why}");
    if let Some(stack) = stack.upgrade() {
        stack.set_visible_child_name("intro");
    }
    if let Some(d) = dialog.upgrade() {
        super::failed(&d, "Could Not Check the Passwords", why);
    }
}

fn fill(entries: &[Entry], findings: &[Finding], open: &Rc<dyn Fn(&str)>) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    let group = |title: &str, description: &str, pick: &dyn Fn(&Finding) -> Option<String>| {
        let g = adw::PreferencesGroup::builder().title(title).description(description).build();
        let mut n = 0;
        for (e, f) in entries.iter().zip(findings) {
            let Some(why) = pick(f) else { continue };
            n += 1;
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(host(&e.origin)).as_str())
                .subtitle(glib::markup_escape_text(&format!("{} — {why}", e.username)).as_str())
                .build();
            let change = gtk::Button::builder()
                .label("Change Password")
                .valign(gtk::Align::Center)
                .tooltip_text("Open the site to change the password there")
                .build();
            let (open, origin) = (open.clone(), e.origin.clone());
            let r = row.downgrade();
            change.connect_clicked(move |_| {
                open(&origin);
                if let Some(d) = r.upgrade().and_then(|r| r.ancestor(adw::Dialog::static_type())) {
                    d.downcast::<adw::Dialog>().expect("dialog").close();
                }
            });
            row.add_suffix(&change);
            g.add(&row);
        }
        (g, n)
    };
    let (leaked, a) = group("Leaked Passwords", "Found in data breaches: change these first", &|f: &Finding| {
        (f.leaked > 0).then(|| format!("seen {} times in leaks", grouped(f.leaked)))
    });
    let (reused, b) = group("Reused Passwords", "Used on more than one site", &|f: &Finding| {
        (f.reused > 0).then(|| {
            if f.reused == 1 {
                "also used on 1 other site".into()
            } else {
                format!("also used on {} other sites", f.reused)
            }
        })
    });
    let (weak, c) =
        group("Weak Passwords", "Easy to guess", &|f: &Finding| f.weak.then(|| "short or simple".to_string()));
    let summary = adw::PreferencesGroup::new();
    let total = adw::ActionRow::builder()
        .title(if a + b + c == 0 { "Your passwords look safe" } else { "Some passwords need a change" })
        .subtitle(format!("{} checked: {a} leaked, {b} reused, {c} weak", entries.len()))
        .build();
    total.add_prefix(&gtk::Image::from_icon_name(if a > 0 {
        "dialog-warning-symbolic"
    } else {
        "security-high-symbolic"
    }));
    summary.add(&total);
    page.add(&summary);
    for (g, n) in [(leaked, a), (reused, b), (weak, c)] {
        if n > 0 {
            page.add(&g);
        }
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_and_ranges() {
        // the service's own example: "password"
        assert_eq!(sha1_hex("password"), "5BAA61E4C9B93F3F0682250B6CF8331B7EE68FD8");
        let answer = "1E4C9B93F3F0682250B6CF8331B7EE68FD8:3861493\r\n0018A45C4D1DEF81644B54AB7F969B88D65:0\r\n";
        assert_eq!(count_in(answer, "1E4C9B93F3F0682250B6CF8331B7EE68FD8"), 3861493);
        assert_eq!(count_in(answer, "0018A45C4D1DEF81644B54AB7F969B88D65"), 0);
        assert_eq!(count_in(answer, "FFFF"), 0);
        assert_eq!(
            (grouped(52373976), grouped(999), grouped(1000)),
            ("52,373,976".into(), "999".into(), "1,000".into())
        );
    }

    #[test]
    fn weak_and_reused() {
        assert!(is_weak("abc123"));
        assert!(is_weak("sunshineday"));
        assert!(is_weak("aaaaaaaaaaaaaaaa"));
        assert!(!is_weak("correct-Horse-7"));
        assert!(!is_weak("sunshine on the long day"));
        let h = |s: &str| Some(s.to_string());
        assert_eq!(reuse(&[h("a"), h("b"), h("a"), None, h("a")]), [2, 0, 2, 0, 2]);
    }

    #[gtk::test]
    fn what_it_found() {
        use crate::test_widgets::*;
        adw::init().unwrap();
        let entry = |site: &str| Entry::in_file(&format!("https://{site}/"), "ann");
        let entries = [entry("a.example"), entry("b.example"), entry("c.example")];
        let found = |leaked, reused, weak| Finding { leaked, reused, weak };
        let asked = Rc::new(std::cell::RefCell::new(Vec::new()));
        let a = asked.clone();
        let open: Rc<dyn Fn(&str)> = Rc::new(move |url| a.borrow_mut().push(url.to_string()));
        let page = fill(&entries, &[found(1234, 1, false), found(0, 2, true), found(0, 0, false)], &open);
        for text in ["seen 1,234 times", "on 1 other site", "on 2 other sites", "short or simple", "need a change"] {
            assert!(has(&page, text), "{text}: {:?}", texts(&page));
        }
        assert!(has(&page, "3 checked: 1 leaked, 2 reused, 1 weak"));
        button(&page, "Change Password").emit_clicked();
        assert_eq!(*asked.borrow(), ["https://a.example/"]);
        let page = fill(&entries, &[found(0, 0, false), found(0, 0, false), found(0, 0, false)], &open);
        assert!(has(&page, "Your passwords look safe"));
    }
}
