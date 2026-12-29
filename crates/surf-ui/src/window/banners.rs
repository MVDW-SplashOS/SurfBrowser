//! The banners above the page.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use super::Inner;
use crate::{extensions, session, ui, widevine};

thread_local! {
    /// The banner about the graphics card in every window: closed in all.
    static GPU_BANNERS: RefCell<Vec<glib::WeakRef<adw::Banner>>> = const { RefCell::new(Vec::new()) };
}

impl Inner {
    /// The banners above the page.
    pub(super) fn connect_banners(self: &Rc<Self>) {
        let banner = adw::Banner::builder()
            .title("Restart the browser to finish changing extensions")
            .button_label("Restart")
            .action_name(extensions::RESTART_ACTION)
            .revealed(extensions::restart_needed())
            .build();
        self.toolbar.add_top_bar(&ui::closable(&banner, extensions::restart_later));
        extensions::connect_changed(glib::clone!(
            #[weak]
            banner,
            move || banner.set_revealed(extensions::restart_needed())
        ));
        // the graphics card could not draw pages for us: CPU frames, for the
        // pages open now after a restart
        let gpu = adw::Banner::builder()
            .title("Pages could not be shown with the graphics card. Restart Surf to show them another way")
            .button_label("Restart")
            .action_name(extensions::RESTART_ACTION)
            .build();
        GPU_BANNERS.with_borrow_mut(|all| {
            all.retain(|b| b.upgrade().is_some());
            all.push(gpu.downgrade());
        });
        self.toolbar.add_top_bar(&ui::closable(&gpu, || {
            let all: Vec<_> = GPU_BANNERS.with_borrow(|all| all.iter().filter_map(|b| b.upgrade()).collect());
            all.iter().for_each(|b| b.set_revealed(false));
        }));
        surf_engine::connect_gpu_frames_failed(glib::clone!(
            #[weak]
            gpu,
            move |failed| gpu.set_revealed(failed)
        ));
        if !self.private {
            self.toolbar.add_top_bar(&ui::closable(&crate::update::banner(), crate::update::close));
        }
        // after a crash: the tabs that were open
        if !self.private && session::crashed() {
            let banner = adw::Banner::builder()
                .title("Surf did not close properly last time")
                .button_label("Restore Tabs")
                .revealed(true)
                .build();
            self.toolbar.add_top_bar(&ui::closable(&banner, session::decline));
            let this = Rc::downgrade(self);
            banner.connect_button_clicked(move |banner| {
                banner.set_revealed(false);
                let Some(this) = this.upgrade() else { return };
                let fresh = this.is_fresh();
                if session::restore() && fresh {
                    this.window.close();
                }
            });
            let b = banner.downgrade();
            session::connect_restored(move || {
                if let Some(b) = b.upgrade() {
                    b.set_revealed(false);
                }
            });
        }
        let widevine = adw::Banner::builder()
            .title("Protected video is ready to play after a restart")
            .button_label("Restart")
            .action_name(extensions::RESTART_ACTION)
            .revealed(widevine::restart_needed())
            .build();
        self.toolbar.add_top_bar(&ui::closable(&widevine, widevine::restart_later));
        widevine::connect_changed(glib::clone!(
            #[weak]
            widevine,
            move || widevine.set_revealed(widevine::restart_needed())
        ));
    }
}
