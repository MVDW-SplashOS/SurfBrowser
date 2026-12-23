//! Links for other apps, as in Chrome: "Open Steam?", with "Always allow"
//! per site and kind of link (in `site_permissions`, next to the camera's;
//! Site Settings lists them). A page that was told no asks again only once
//! the user clicks or types in it.

use std::cell::RefCell;

use adw::prelude::*;
use gtk::{gio, glib};
use surf_engine::{AppLink, WebView};

use crate::prompts::{self, site_name};

/// Opened without asking, as in Chrome: they only start a message.
const NO_QUESTION: [&str; 1] = ["mailto"];

thread_local! {
    /// Pages with a question open.
    static ASKING: RefCell<Vec<glib::WeakRef<WebView>>> = const { RefCell::new(Vec::new()) };
    /// Pages that were told no.
    static REFUSED: RefCell<Vec<glib::WeakRef<WebView>>> = const { RefCell::new(Vec::new()) };
}

pub fn install() {
    surf_engine::set_app_link_handler(|view, link| {
        let v = view.downgrade();
        prompts::when_shown(view, move || {
            if let Some(view) = v.upgrade() {
                on_link(&view, link);
            }
        });
    });
}

/// What the app for `scheme` is, and its name.
fn app_for(scheme: &str) -> Option<(gio::AppInfo, String)> {
    let app = gio::AppInfo::default_for_uri_scheme(scheme)?;
    let name = app.display_name().to_string();
    Some((app, name))
}

/// The app's name, for Site Settings.
pub(crate) fn name_of(scheme: &str) -> String {
    app_for(scheme).map_or_else(|| format!("“{scheme}” links"), |(_, name)| name)
}

/// Told no, and the user has not touched the page since?
fn refused(view: &WebView) -> bool {
    REFUSED.with_borrow(|r| r.iter().any(|v| v.upgrade().as_ref() == Some(view)))
}

/// No more questions until the user clicks or types in the page.
fn refuse(view: &WebView) {
    if refused(view) {
        return;
    }
    REFUSED.with_borrow_mut(|r| {
        r.retain(|v| v.upgrade().is_some());
        r.push(view.downgrade());
    });
    let input = gtk::EventControllerLegacy::new();
    input.set_propagation_phase(gtk::PropagationPhase::Capture);
    input.connect_event(|input, event| {
        use gtk::gdk::EventType::*;
        if matches!(event.event_type(), ButtonPress | KeyPress | TouchBegin)
            && let Some(view) = input.widget()
        {
            REFUSED.with_borrow_mut(|r| r.retain(|v| v.upgrade().is_some_and(|v| v.upcast::<gtk::Widget>() != view)));
            // (not while it is handling an event)
            let input = input.clone();
            glib::idle_add_local_once(move || view.remove_controller(&input));
        }
        glib::Propagation::Proceed
    });
    view.add_controller(input);
}

fn on_link(view: &WebView, link: AppLink) {
    // one question at a time, and no asking over and over
    let open = ASKING.with_borrow_mut(|a| {
        a.retain(|v| v.upgrade().is_some());
        a.iter().any(|v| v.upgrade().as_ref() == Some(view))
    });
    if open || (!link.clicked && refused(view)) {
        log::info!("a {}: link again: not asked", link.scheme);
        return;
    }
    let Some((app, name)) = app_for(&link.scheme) else {
        log::warn!("no app opens {}: links", link.scheme);
        refuse(view);
        let dialog = adw::AlertDialog::builder()
            .heading("No App for This Link")
            .body(format!("No installed app opens “{}” links. Install the app, then try again.", link.scheme))
            .build();
        dialog.add_response("close", "Close");
        return present(view, &dialog);
    };
    // an app goes around Tor: always a question there
    let quiet = !view.is_tor()
        && (NO_QUESTION.contains(&link.scheme.as_str())
            || (link.own_site && prompts::app_allowed(view, &link.origin, &link.scheme)));
    if quiet {
        return launch(view, &app, &link);
    }
    let mut body = match link.origin.as_str() {
        "" => format!("This link opens in {name}."),
        origin => format!("{} wants to open this app.", site_name(origin)),
    };
    if view.is_tor() {
        body.push_str(" It does not use Tor, so sites can see who you are.");
    }
    let dialog = adw::AlertDialog::builder().heading(format!("Open {name}?")).body(body).build();
    let always = (link.own_site && !link.origin.is_empty() && !view.is_tor())
        .then(|| gtk::CheckButton::with_label(&format!("Always allow {} to open it", site_name(&link.origin))));
    dialog.set_extra_child(always.as_ref());
    dialog.add_responses(&[("cancel", "Cancel"), ("open", "Open")]);
    dialog.set_response_appearance("open", adw::ResponseAppearance::Suggested);
    // (a page can ask while the user types)
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let v = view.downgrade();
    dialog.connect_response(None, move |_, response| {
        let Some(view) = v.upgrade() else { return };
        if response != "open" {
            return refuse(&view);
        }
        if always.as_ref().is_some_and(|a| a.is_active()) {
            prompts::allow_app(&view, &link.origin, &link.scheme, true);
        }
        launch(&view, &app, &link);
    });
    present(view, &dialog);
}

fn present(view: &WebView, dialog: &adw::AlertDialog) {
    ASKING.with_borrow_mut(|a| a.push(view.downgrade()));
    let v = view.downgrade();
    dialog.connect_closed(move |_| ASKING.with_borrow_mut(|a| a.retain(|w| *w != v)));
    dialog.present(Some(view));
}

fn launch(view: &WebView, app: &gio::AppInfo, link: &AppLink) {
    log::info!("a {}: link: to {}", link.scheme, app.display_name());
    // (with a token, so its window may come to the front)
    let context = view.display().app_launch_context();
    if let Err(e) = app.launch_uris(&[&link.url], Some(&context)) {
        log::warn!("{} did not start: {e}", app.display_name());
        let dialog = adw::AlertDialog::builder()
            .heading("Could Not Open the App")
            .body(format!("{} did not start.", app.display_name()))
            .build();
        dialog.add_response("close", "Close");
        present(view, &dialog);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gtk::test]
    fn an_app_that_does_not_start() {
        adw::init().unwrap();
        let view = WebView::new();
        let window = adw::Window::builder().content(&view).build();
        window.present();
        let app =
            gio::AppInfo::create_from_commandline("/nonexistent/app %u", Some("Gone"), gio::AppInfoCreateFlags::NONE)
                .unwrap();
        let link = AppLink {
            scheme: "gone".into(),
            url: "gone:x".into(),
            origin: String::new(),
            own_site: false,
            clicked: true,
        };
        launch(&view, &app, &link);
        let dialog = window.visible_dialog().and_downcast::<adw::AlertDialog>().unwrap();
        assert_eq!(dialog.heading().as_deref(), Some("Could Not Open the App"));
        dialog.force_close();
        window.destroy();
        // told no twice is told no once
        refuse(&view);
        refuse(&view);
        assert!(refused(&view));
        assert_eq!(REFUSED.with_borrow(|r| r.len()), 1);
    }
}
