//! The arrow at the page's edge while two fingers on the touchpad, or one on
//! the screen, swipe back or forward (surf-engine's touch.rs).

use adw::prelude::*;
use gtk::glib;
use surf_engine::WebView;

const CSS: &str = "
.swipe-arrow { border-radius: 9999px; padding: 12px; margin: 0 12px; }
.swipe-arrow.ready { background: @accent_bg_color; color: @accent_fg_color; }
";

thread_local! {
    static ARROWS: std::cell::RefCell<Vec<(glib::WeakRef<WebView>, glib::WeakRef<gtk::Image>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub fn install() {
    surf_engine::set_swipe_handler(|view, swipe| {
        let arrow = ARROWS.with_borrow_mut(|a| {
            a.retain(|(v, _)| v.upgrade().is_some());
            a.iter().find(|(v, _)| v.upgrade().as_ref() == Some(view)).and_then(|(_, i)| i.upgrade())
        });
        let Some(arrow) = arrow else { return };
        let Some((back, progress)) = swipe else { return arrow.set_visible(false) };
        arrow.set_icon_name(Some(if back { "go-previous-symbolic" } else { "go-next-symbolic" }));
        arrow.set_halign(if back { gtk::Align::Start } else { gtk::Align::End });
        arrow.set_opacity((progress * 1.2).clamp(0.0, 1.0));
        if progress >= 1.0 {
            arrow.add_css_class("ready")
        } else {
            arrow.remove_css_class("ready")
        }
        arrow.set_visible(progress > 0.05);
    });
}

/// Puts `view`'s arrow over it.
pub(crate) fn attach(overlay: &gtk::Overlay, view: &WebView) {
    static STYLED: std::sync::Once = std::sync::Once::new();
    STYLED.call_once(|| crate::ui::style(CSS));
    let arrow = gtk::Image::builder()
        .pixel_size(24)
        .valign(gtk::Align::Center)
        .visible(false)
        .can_target(false)
        .css_classes(["osd", "swipe-arrow"])
        .build();
    overlay.add_overlay(&arrow);
    ARROWS.with_borrow_mut(|a| a.push((view.downgrade(), arrow.downgrade())));
}
