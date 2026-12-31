//! Translating pages: a button in the address bar of pages in a language
//! the user does not read, and its popover. The translating is done on this
//! computer (surf-engine's translate.rs) with models downloaded from
//! Mozilla, so no page's text goes anywhere. Not in Tor windows: their
//! pages would be the only ones with such downloads beside them.

mod models;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use surf_engine::{ImageBlock, ImageWords, TranslationEvent, WebView};

use crate::prefs::Prefs;
use models::{LANGUAGES, Plan};

const OFFER: &str = "translate-offer";
const ALWAYS: &str = "translate-always";

#[derive(Clone, Debug, Default, PartialEq)]
enum Status {
    #[default]
    Original,
    /// Getting the models: percent.
    Downloading(u8),
    Translating,
    Translated,
    Failed(String),
}

#[derive(Clone, Default)]
struct Page {
    language: Option<String>,
    status: Status,
    /// What it was translated with.
    to: Option<String>,
    /// Counts pages and requests: a download for an earlier one is late.
    turn: u32,
}

type Listener = Rc<dyn Fn(&WebView)>;

thread_local! {
    static PAGES: RefCell<Vec<(glib::WeakRef<WebView>, Page)>> = const { RefCell::new(Vec::new()) };
    static LISTENERS: RefCell<Vec<Listener>> = const { RefCell::new(Vec::new()) };
}

fn page(view: &WebView) -> Page {
    PAGES.with_borrow(|p| p.iter().find(|(v, _)| v.upgrade().as_ref() == Some(view)).map(|(_, p)| p.clone()))
        .unwrap_or_default()
}

fn update(view: &WebView, f: impl FnOnce(&mut Page)) {
    PAGES.with_borrow_mut(|pages| {
        pages.retain(|(v, _)| v.upgrade().is_some());
        match pages.iter_mut().find(|(v, _)| v.upgrade().as_ref() == Some(view)) {
            Some((_, p)) => f(p),
            None => {
                let mut p = Page::default();
                f(&mut p);
                pages.push((view.downgrade(), p));
            }
        }
    });
    let listeners: Vec<_> = LISTENERS.with_borrow(|l| l.clone());
    for f in listeners {
        f(view);
    }
}

pub fn install() {
    surf_engine::set_translation_handler(|view, event| {
        // not inside CEF's callback
        let view = view.clone();
        glib::idle_add_local_once(move || on_event(&view, event));
    });
}

fn on_event(view: &WebView, event: TranslationEvent) {
    match event {
        TranslationEvent::Page(language) => {
            update(view, |p| *p = Page { language: language.clone(), turn: p.turn + 1, ..Page::default() });
            // text of an image, opened as a page for this
            if let Some(text) = splash_ocr_client::saved_text(&view.uri()).filter(|_| !view.is_tor()) {
                return translate_text(view, language, &text);
            }
            if let Some(from) = language.filter(|l| always().contains(l)) {
                let to = own_language();
                if from != to {
                    translate(view, &from, &to);
                }
            }
        }
        TranslationEvent::Translated => {
            if page(view).status != Status::Translated {
                update(view, |p| p.status = Status::Translated);
            }
        }
        TranslationEvent::Failed(why) => update(view, |p| p.status = Status::Failed(why)),
    }
}

/// To the user's language, or asks when it is not sure what it is in.
fn translate_text(view: &WebView, language: Option<String>, text: &str) {
    let guess = surf_engine::guess_language(text).filter(|(l, _)| models::name(l).is_some());
    let sure = language.is_some() || guess.as_ref().is_some_and(|g| g.1);
    let to = own_language();
    match language.or(guess.map(|g| g.0)) {
        Some(from) if sure && from != to => translate(view, &from, &to),
        from => {
            update(view, |p| p.language = from);
            let _ = view.activate_action("win.translate", None);
        }
    }
}

// ---- languages -------------------------------------------------------------

/// The languages of the user's system, as the models name them.
fn own_languages() -> Vec<String> {
    languages_of(&glib::language_names())
}

fn languages_of(names: &[impl AsRef<str>]) -> Vec<String> {
    let mut found = Vec::new();
    for l in names.iter().map(AsRef::as_ref) {
        let l = l.to_lowercase();
        let short = l.split(['_', '.', '@', '-']).next().unwrap_or_default();
        let code = match short {
            "no" | "nn" => "nb",
            "zh" if l.contains("tw") || l.contains("hk") || l.contains("hant") => "zh-Hant",
            "zh" => "zh-Hans",
            other => other,
        };
        if models::name(code).is_some() && !found.iter().any(|f| f == code) {
            found.push(code.to_string());
        }
    }
    found
}

fn own_language() -> String {
    own_languages().into_iter().next().unwrap_or_else(|| "en".into())
}

fn always() -> Vec<String> {
    let text = Prefs::load().get(ALWAYS).as_str().unwrap_or_default().to_string();
    text.split([',', ' ']).filter(|l| !l.is_empty()).map(str::to_string).collect()
}

fn set_always(language: &str, on: bool) {
    let mut all = always();
    all.retain(|l| l != language);
    if on {
        all.push(language.to_string());
    }
    Prefs::load().set(ALWAYS, all.join(", ").into());
}

// ---- translating -----------------------------------------------------------

fn translate(view: &WebView, from: &str, to: &str) {
    if view.is_translated() {
        view.show_original();
    }
    update(view, |p| {
        p.turn += 1;
        p.status = Status::Downloading(0);
        p.to = Some(to.to_string());
    });
    let turn = page(view).turn;
    let (from, to, weak) = (from.to_string(), to.to_string(), view.downgrade());
    log::info!("translate: from {from} to {to}");
    glib::spawn_future_local(async move {
        let current = || weak.upgrade().filter(|v| page(v).turn == turn);
        let stopped = |_| Err("stopped".to_string());
        let plan = gio::spawn_blocking(move || Plan::new(&from, &to)).await.unwrap_or_else(stopped);
        let (Some(view), plan) = (current(), plan) else { return };
        let plan = match plan {
            Ok(plan) => plan,
            Err(e) => return update(&view, |p| p.status = Status::Failed(e)),
        };
        let (size, done) = (plan.size(), Arc::new(AtomicU64::new(0)));
        if size > 0 {
            let (count, weak) = (done.clone(), weak.clone());
            glib::timeout_add_local(Duration::from_millis(250), move || {
                let view = weak.upgrade().filter(|v| {
                    let p = page(v);
                    p.turn == turn && matches!(p.status, Status::Downloading(_))
                });
                let Some(view) = view else { return glib::ControlFlow::Break };
                let percent = (count.load(Ordering::Relaxed) * 100 / size).min(100) as u8;
                if page(&view).status != Status::Downloading(percent) {
                    update(&view, |p| p.status = Status::Downloading(percent));
                }
                glib::ControlFlow::Continue
            });
        } else {
            update(&view, |p| p.status = Status::Translating);
        }
        drop(view);
        let models = gio::spawn_blocking(move || plan.fetch(&done)).await.unwrap_or_else(|_| Err("stopped".into()));
        let Some(view) = current() else { return };
        match models {
            Ok(models) => {
                update(&view, |p| p.status = Status::Translating);
                view.translate(models);
            }
            Err(e) => {
                log::warn!("translate: {e}");
                update(&view, |p| p.status = Status::Failed(e));
            }
        }
    });
}

// ---- text in images --------------------------------------------------------

thread_local! {
    /// What the last ones say, for the menu.
    static OF_IMAGES: RefCell<Vec<(ImageWords, String)>> = const { RefCell::new(Vec::new()) };
}

/// The translation that the pointer is over.
pub fn of_image(translation: &ImageWords) -> Option<String> {
    OF_IMAGES.with_borrow(|all| all.iter().find(|(w, _)| w.is_same(translation)).map(|(_, t)| t.clone()))
}

pub fn restore_image(translation: &ImageWords) {
    translation.restore();
    OF_IMAGES.with_borrow_mut(|all| all.retain(|(w, _)| !w.is_same(translation)));
}

/// What the words of an image are in: they say so, or the rest of it does.
fn language_of(text: &str, all: &str) -> Option<String> {
    let few = |t: &str| splash_ocr_client::language(t).map(str::to_string);
    let many = |t: &str| surf_engine::guess_language(t).filter(|(_, sure)| *sure).map(|g| g.0);
    let language = many(text).or_else(|| few(text)).or_else(|| many(all)).or_else(|| few(all));
    language.filter(|l| models::name(l).is_some())
}

/// Translates what is selected in an image, in its place. `ask`: when it is
/// not clear what language it is in, or when it is the user's own.
pub fn translate_image(words: &ImageWords, ask: impl FnOnce() + 'static) {
    let paragraphs = splash_ocr_client::joined_with(words.parts.clone());
    let (texts, parts): (Vec<String>, Vec<_>) = paragraphs.into_iter().unzip();
    let to = own_language();
    let from = language_of(&texts.join("\n"), &words.all).filter(|l| *l != to);
    let Some(from) = from else { return ask() };
    log::info!("translate: text of an image from {from} to {to}");
    words.set_busy(true);
    let words = words.clone();
    let back = ["ar", "fa", "he", "ug", "ur"].contains(&to.as_str());
    glib::spawn_future_local(async move {
        let work = move || Plan::new(&from, &to)?.fetch(&AtomicU64::new(0));
        let models = gio::spawn_blocking(work).await.unwrap_or_else(|_| Err("stopped".into()));
        let models = match models {
            Ok(models) => models,
            Err(e) => {
                log::warn!("translate: {e}");
                words.set_busy(false);
                // (its popover says what is wrong, and tries again)
                return ask();
            }
        };
        let old = texts.clone();
        surf_engine::translate_texts(&models, &texts, move |r| match r {
            Ok(new) => {
                // (a number, a name: nothing to put over it)
                let changed = new.iter().zip(&old).zip(parts).filter(|((n, o), _)| !n.trim().is_empty() && n != o);
                let blocks = changed
                    .map(|((n, _), parts)| ImageBlock { parts, words: splash_ocr_client::pieces(n) })
                    .collect::<Vec<_>>();
                if blocks.is_empty() {
                    return words.set_busy(false);
                }
                words.replace(&blocks, back);
                OF_IMAGES.with_borrow_mut(|all| {
                    all.push((words, new.join("\n")));
                    let many = all.len().saturating_sub(50);
                    all.drain(..many);
                });
            }
            Err(_) => {
                words.set_busy(false);
                ask();
            }
        });
    });
}

fn show_original(view: &WebView) {
    view.show_original();
    update(view, |p| {
        p.turn += 1;
        p.status = Status::Original;
    });
}

// ---- the button ------------------------------------------------------------

/// The button for the address bar of a window; `current` is its page.
pub fn button(current: impl Fn() -> Option<WebView> + 'static) -> gtk::MenuButton {
    let button = gtk::MenuButton::builder()
        .icon_name("surf-translate-symbolic")
        .tooltip_text("Translate This Page")
        .visible(false)
        .build();
    let popover = gtk::Popover::new();
    button.set_popover(Some(&popover));
    let current = Rc::new(current);
    let c = current.clone();
    // (before it shows: an empty popover closed again at once, every other time)
    button.set_create_popup_func(move |b| {
        if let Some(p) = b.popover().and_downcast::<gtk::Popover>() {
            p.set_child(c().map(|view| content(&view)).as_ref());
        }
    });
    // (not while the page is being looked up: the content goes with it)
    popover.connect_closed(|p| p.set_child(gtk::Widget::NONE));
    let weak = button.downgrade();
    LISTENERS.with_borrow_mut(|l| {
        l.push(Rc::new(move |view| {
            if let Some(button) = weak.upgrade().filter(|_| current().as_ref() == Some(view)) {
                sync(&button, view);
            }
        }))
    });
    button
}

/// The window shows `view`: whether there is something to translate.
pub fn sync(button: &gtk::MenuButton, view: &WebView) {
    let p = page(view);
    let foreign = p.language.as_ref().is_some_and(|l| models::name(l).is_some() && !own_languages().contains(l));
    let offer = foreign && Prefs::load().get(OFFER).as_bool() != Some(false);
    let open = button.popover().is_some_and(|p| p.is_visible());
    button.set_visible(!view.is_tor() && (offer || p.status != Status::Original || open));
    if p.status == Status::Translated { button.add_css_class("accent") } else { button.remove_css_class("accent") }
}

/// "Translate Page…" in the menu: any page, also one not offered.
pub fn open(button: &gtk::MenuButton) {
    button.set_visible(true);
    button.popup();
}

fn content(view: &WebView) -> gtk::Widget {
    let p = page(view);
    let own = own_language();
    let from = p.language.clone().unwrap_or_else(|| if own == "en" { "de".into() } else { "en".into() });
    // reading a foreign page in the own language, or the own one in English
    let to = p.to.clone().unwrap_or_else(|| if from == own { "en".into() } else { own });
    let names: Vec<&str> = LANGUAGES.iter().map(|(_, n)| *n).collect();
    let choice = |title: &str, code: &str| {
        let row = adw::ComboRow::builder()
            .title(title)
            .model(&gtk::StringList::new(&names))
            .expression(gtk::PropertyExpression::new(
                gtk::StringObject::static_type(),
                gtk::Expression::NONE,
                "string",
            ))
            .enable_search(true)
            .build();
        row.set_selected(LANGUAGES.iter().position(|(c, _)| *c == code).unwrap_or(0) as u32);
        row
    };
    let code = |row: &adw::ComboRow| LANGUAGES[(row.selected() as usize).min(LANGUAGES.len() - 1)].0;
    let (from_row, to_row) = (choice("From", &from), choice("To", &to));
    let always_row = adw::SwitchRow::new();
    let name_it = {
        let always_row = always_row.downgrade();
        move |row: &adw::ComboRow| {
            let code = LANGUAGES[(row.selected() as usize).min(LANGUAGES.len() - 1)].0;
            if let Some(r) = always_row.upgrade() {
                r.set_title(&format!("Always Translate {}", models::name(code).unwrap_or_default()));
                r.set_active(always().iter().any(|l| l == code));
            }
        }
    };
    name_it(&from_row);
    from_row.connect_selected_notify(name_it);
    let f = from_row.downgrade();
    always_row.connect_active_notify(move |r| {
        if let Some(f) = f.upgrade() {
            let from = code(&f);
            if always().iter().any(|l| l == from) != r.is_active() {
                set_always(from, r.is_active());
            }
        }
    });
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    for r in [from_row.upcast_ref::<gtk::Widget>(), to_row.upcast_ref(), always_row.upcast_ref()] {
        list.append(r);
    }
    let status = gtk::Label::builder()
        .wrap(true)
        .max_width_chars(36)
        .xalign(0.0)
        .css_classes(["dim-label", "caption"])
        .build();
    let bar = gtk::ProgressBar::new();
    let original = gtk::Button::builder().label("Show Original").hexpand(true).build();
    let go = gtk::Button::builder().label("Translate").hexpand(true).css_classes(["suggested-action"]).build();
    let buttons = gtk::Box::builder().spacing(6).homogeneous(true).build();
    buttons.append(&original);
    buttons.append(&go);
    let all = crate::ui::popover_content(crate::ui::LIST_POPOVER);
    for w in [list.upcast_ref::<gtk::Widget>(), status.upcast_ref(), bar.upcast_ref(), buttons.upcast_ref()] {
        all.append(w);
    }
    let v = view.downgrade();
    original.connect_clicked(move |_| {
        if let Some(view) = v.upgrade() {
            show_original(&view);
        }
    });
    let (v, f, t) = (view.downgrade(), from_row.downgrade(), to_row.downgrade());
    go.connect_clicked(move |_| {
        let (Some(view), Some(f), Some(t)) = (v.upgrade(), f.upgrade(), t.upgrade()) else { return };
        if code(&f) != code(&t) {
            translate(&view, code(&f), code(&t));
        }
    });
    // follows the translating as long as it is shown
    let v = view.downgrade();
    let show = move || {
        let Some(view) = v.upgrade() else { return };
        let p = page(&view);
        let (text, part) = match &p.status {
            Status::Original => (
                "Translated on this computer: the text is not sent anywhere. The languages are downloaded once.".into(),
                None,
            ),
            Status::Downloading(percent) => ("Getting the languages from Mozilla…".to_string(), Some(*percent)),
            Status::Translating => ("Translating…".into(), None),
            Status::Translated => ("This page is translated.".into(), None),
            Status::Failed(why) => (format!("Could not translate the page: {why}"), None),
        };
        status.set_label(&text);
        bar.set_visible(part.is_some());
        bar.set_fraction(part.unwrap_or(0) as f64 / 100.0);
        let busy = matches!(p.status, Status::Downloading(_) | Status::Translating);
        go.set_sensitive(!busy);
        original.set_visible(busy || p.status == Status::Translated);
        original.set_label(if busy { "Cancel" } else { "Show Original" });
    };
    show();
    glib::timeout_add_local(
        Duration::from_millis(200),
        glib::clone!(
            #[weak]
            all,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move || {
                if all.parent().is_none() {
                    return glib::ControlFlow::Break;
                }
                show();
                glib::ControlFlow::Continue
            }
        ),
    );
    all.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_of_an_image() {
        let of = |text: &str, all: &str| language_of(text, all);
        assert_eq!(of("Notausgang", "Notausgang").as_deref(), Some("de"));
        assert_eq!(of("Le chat est sur la table", "").as_deref(), Some("fr"));
        // a name says nothing, what is beside it does
        assert_eq!(of("Taxi", "Taxi\nPas op voor de hond, hij is niet lief").as_deref(), Some("nl"));
        assert_eq!(of("Menu", "Menu"), None);
    }

    #[test]
    fn the_systems_languages() {
        assert_eq!(languages_of(&["nn_NO.UTF-8", "no", "zh_TW", "zh_CN", "de_DE@euro", "de", "xx", "C"]), ["nb", "zh-Hant", "zh-Hans", "de"]);
    }
}
