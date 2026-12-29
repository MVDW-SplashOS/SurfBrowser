//! The window's actions, with their keys.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use super::{Inner, Session};
use crate::bookmarks::Target;
use crate::{bookmarks, devtools, downloads, extensions, history, prefs, ui, web_apps};

impl Inner {
    /// Tabs, and finding in the page.
    pub(super) fn connect_tab_actions(self: &Rc<Self>, app: &adw::Application) {
        let w = &self.window;
        let this = Rc::downgrade(self);
        let with = move |f: fn(&Rc<Inner>)| {
            let this = this.clone();
            move || {
                if let Some(this) = this.upgrade() {
                    f(&this)
                }
            }
        };
        ui::action(
            app,
            w,
            "win",
            "new-tab",
            &["<Control>t"],
            with(|s| {
                let s = s.tab_window();
                s.add_tab(&s.new_tab_address(), true);
                s.focus_address();
                s.window.present();
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "close-tab",
            &["<Control>w"],
            with(|s| {
                if let Some(page) = s.tab_view.selected_page() {
                    s.tab_view.close_page(&page);
                }
            }),
        );
        ui::action(app, w, "win", "close-window", &["<Control><Shift>w"], with(|s| s.window.close()));
        ui::action(app, w, "win", "search-tabs", &["<Control><Shift>a"], with(|s| s.search_tabs()));
        ui::action(app, w, "win", "reopen-tab", &["<Control><Shift>t"], with(|s| s.reopen_closed()));
        ui::action(
            app,
            w,
            "win",
            "find",
            &["<Control>f"],
            with(|s| {
                if let Some(v) = s.current() {
                    s.find.open(&v);
                }
            }),
        );
        for (name, keys, forward) in
            [("find-next", ["<Control>g", "F3"], true), ("find-previous", ["<Control><Shift>g", "<Shift>F3"], false)]
        {
            let this = Rc::downgrade(self);
            ui::action(app, w, "win", name, &keys, move || {
                if let Some(this) = this.upgrade()
                    && let Some(v) = this.current()
                {
                    this.find.again(&v, forward);
                }
            });
        }
    }

    /// The page, downloads and history.
    pub(super) fn connect_page_actions(self: &Rc<Self>, app: &adw::Application) {
        let w = &self.window;
        let this = Rc::downgrade(self);
        let with = move |f: fn(&Rc<Inner>)| {
            let this = this.clone();
            move || {
                if let Some(this) = this.upgrade() {
                    f(&this)
                }
            }
        };
        ui::action(
            app,
            w,
            "win",
            "cast",
            &[],
            with(|s| {
                if let Some(v) = s.current()
                    && !v.open_cast()
                {
                    crate::cast::unavailable(&v);
                }
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "print",
            &["<Control>p"],
            with(|s| {
                if let Some(v) = s.current() {
                    crate::print::print(s.window.upcast_ref(), &v, "");
                }
            }),
        );
        // as Chrome's: Shift+Esc
        ui::action(app, w, "win", "task-manager", &["<Shift>Escape"], with(|s| crate::task_manager::show(&s.window)));
        // the page, or the video on it (SplashOS Downloads)
        ui::action(
            app,
            w,
            "win",
            "save-page",
            &["<Control>s"],
            with(|s| {
                if let Some(v) = s.current() {
                    downloads::save_page(s.window.upcast_ref(), &v)
                }
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "zoom-in",
            &["<Control>plus", "<Control>equal", "<Control>KP_Add"],
            with(|s| s.zoom(Some(true))),
        );
        ui::action(
            app,
            w,
            "win",
            "zoom-out",
            &["<Control>minus", "<Control>KP_Subtract"],
            with(|s| s.zoom(Some(false))),
        );
        ui::action(app, w, "win", "zoom-reset", &["<Control>0", "<Control>KP_0"], with(|s| s.zoom(None)));
        ui::action(
            app,
            w,
            "win",
            "downloads",
            &["<Control>j", "<Control><Shift>y"],
            with(|s| downloads::show_manager(s.window.upcast_ref())),
        );
        ui::action(
            app,
            w,
            "win",
            "history",
            &["<Control>h"],
            with(|s| {
                let this = Rc::downgrade(s);
                let open: Rc<dyn Fn(&str)> = Rc::new(move |url| {
                    if let Some(this) = this.upgrade() {
                        this.open_here(url);
                    }
                });
                history::show(&s.window, open);
            }),
        );
    }

    /// New circuits, in Tor windows.
    pub(super) fn connect_tor_actions(self: &Rc<Self>, app: &adw::Application) {
        let w = &self.window;
        let this = Rc::downgrade(self);
        let with = move |f: fn(&Rc<Inner>)| {
            let this = this.clone();
            move || {
                if let Some(this) = this.upgrade() {
                    f(&this)
                }
            }
        };
        // Tor windows: new circuits, then the page again over them
        if self.session == Session::Tor {
            ui::action(app, w, "win", "new-site-circuit", &["<Control><Shift>l"], with(|s| s.new_site_circuit()));
            if let Some(button) = &self.circuit {
                let this = Rc::downgrade(self);
                button.connect_clicked(move |button| {
                    let Some(this) = this.upgrade() else { return };
                    let Some(view) = this.current() else { return };
                    let t = Rc::downgrade(&this);
                    let new_circuit: Rc<dyn Fn()> = Rc::new(move || {
                        if let Some(t) = t.upgrade() {
                            t.new_site_circuit();
                        }
                    });
                    crate::tor_page::show_circuit(button, &view, new_circuit);
                });
            }
            ui::action(
                app,
                w,
                "win",
                "new-tor-circuits",
                &[],
                with(|s| {
                    let this = Rc::downgrade(s);
                    surf_engine::new_tor_circuits(move |ok| {
                        log::info!("new Tor circuits: {}", if ok { "yes" } else { "Tor refused" });
                        if let (true, Some(v)) = (ok, this.upgrade().and_then(|t| t.current())) {
                            v.reload();
                        }
                    });
                }),
            );
        }
    }

    /// Settings, moving through the tab's pages, developer tools.
    pub(super) fn connect_browser_actions(self: &Rc<Self>, app: &adw::Application) {
        let w = &self.window;
        let this = Rc::downgrade(self);
        let with = move |f: fn(&Rc<Inner>)| {
            let this = this.clone();
            move || {
                if let Some(this) = this.upgrade() {
                    f(&this)
                }
            }
        };
        // the browser's settings are a page of SplashOS Settings; elsewhere
        // a dialog of its own
        ui::action(
            app,
            w,
            "win",
            "settings",
            &["<Control>comma"],
            // (another profile's settings are in its own file: Surf's dialog)
            with(|s| match crate::on_splashos() && crate::profiles::current().is_none() {
                true => prefs::open_in_settings(),
                false => crate::settings_dialog::show(&s.window, &s.prefs),
            }),
        );
        ui::action(app, w, "win", "shortcuts", &["<Control>question"], with(|s| crate::shortcuts::show(&s.window)));
        ui::action(app, w, "win", "focus-address", &["<Control>l", "F6"], with(|s| s.focus_address()));
        // the page's video in a small window of its own (Alt+P, as the
        // Google Picture-in-Picture extension in Chrome)
        ui::action(
            app,
            w,
            "win",
            "picture-in-picture",
            &["<Alt>p"],
            with(|s| {
                if let Some(v) = s.current() {
                    v.toggle_picture_in_picture(None);
                }
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "reload",
            &["<Control>r", "F5"],
            with(|s| {
                if let Some(v) = s.current() {
                    v.reload()
                }
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "hard-reload",
            &["<Control><Shift>r", "<Shift>F5", "<Control>F5"],
            with(|s| {
                if let Some(v) = s.current() {
                    v.reload_ignore_cache()
                }
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "empty-cache-reload",
            &[],
            with(|s| {
                if let Some(v) = s.current() {
                    v.empty_cache_and_reload()
                }
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "back",
            &["<Alt>Left"],
            with(|s| {
                if let Some(v) = s.current() {
                    v.go_back()
                }
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "forward",
            &["<Alt>Right"],
            with(|s| {
                if let Some(v) = s.current() {
                    v.go_forward()
                }
            }),
        );

        ui::action(app, w, "win", "fullscreen", &["F11"], with(|s| s.toggle_fullscreen()));
        ui::action(app, w, "win", "bookmark-page", &["<Control>d"], with(|s| s.bookmark_current()));
        ui::action(
            app,
            w,
            "win",
            "devtools",
            &["F12", "<Control><Shift>i"],
            with(|s| s.devtools(devtools::Open::Toggle)),
        );
        ui::action(
            app,
            w,
            "win",
            "devtools-console",
            &["<Control><Shift>j"],
            with(|s| s.devtools(devtools::Open::Console)),
        );
        ui::action(app, w, "win", "devtools-pick", &["<Control><Shift>c"], with(|s| s.devtools(devtools::Open::Pick)));
    }

    /// The bookmarks bar and manager. The action that shows the bar.
    pub(super) fn connect_bookmarks(self: &Rc<Self>, app: &adw::Application) -> gio::SimpleAction {
        let w = &self.window;
        let store = bookmarks::store();
        let bar_action = gio::SimpleAction::new_stateful("bookmarks-bar", None, &store.bar_visible().to_variant());
        bar_action.connect_activate(|a, _| {
            let on = !a.state().and_then(|s| s.get::<bool>()).unwrap_or(false);
            bookmarks::store().set_bar_visible(on);
        });
        w.add_action(&bar_action);
        app.set_accels_for_action("win.bookmarks-bar", &["<Control><Shift>b"]);
        let open_bookmark = gio::SimpleAction::new("open-bookmark", Some(glib::VariantTy::STRING));
        let this = Rc::downgrade(self);
        open_bookmark.connect_activate(move |_, url| {
            if let (Some(this), Some(url)) = (this.upgrade(), url.and_then(|u| u.get::<String>())) {
                this.open_target(&url, Target::Here);
            }
        });
        w.add_action(&open_bookmark);
        let this = Rc::downgrade(self);
        let open: bookmarks::Open = Rc::new(move |url, target| {
            if let Some(this) = this.upgrade() {
                this.open_target(url, target);
            }
        });
        self.toolbar.add_top_bar(&bookmarks::bar(open.clone(), self.private));
        let (window, private) = (w.downgrade(), self.private);
        ui::action(app, w, "win", "bookmarks", &["<Control><Shift>o"], move || {
            if let Some(window) = window.upgrade() {
                crate::bookmarks_manager::show(&window, open.clone(), private);
            }
        });
        bar_action
    }

    /// The extensions' buttons, and what is not in private windows.
    pub(super) fn connect_extensions(self: &Rc<Self>, app: &adw::Application) {
        let w = &self.window;
        let this = Rc::downgrade(self);
        let with = move |f: fn(&Rc<Inner>)| {
            let this = this.clone();
            move || {
                if let Some(this) = this.upgrade() {
                    f(&this)
                }
            }
        };
        // extensions: toolbar buttons (in private windows of those allowed
        // there), the Extensions dialog, and the restart banner
        let this = Rc::downgrade(self);
        let open_tab: Rc<dyn Fn(&str)> = Rc::new(move |url| {
            if let Some(this) = this.upgrade() {
                if this.private {
                    crate::extension_host::open_in_normal_window(url);
                } else {
                    this.add_tab(url, true);
                }
            }
        });
        let this = Rc::downgrade(self);
        let manage: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(this) = this.upgrade() {
                this.show_extensions();
            }
        });
        if self.session != Session::Tor {
            let this = Rc::downgrade(self);
            extensions::set_current_tab_source(self.window.upcast_ref(), move || {
                this.upgrade().and_then(|t| t.current())
            });
            let buttons = extensions::toolbar(open_tab, manage.clone(), self.private);
            buttons.insert_before(&self.nav, Some(&self.menu_button));
        }
        if !self.private {
            ui::action(app, w, "win", "extensions", &[], move || manage());
            ui::action(
                app,
                w,
                "win",
                "install-app",
                &[],
                with(|s| {
                    let Some(view) = s.current().filter(|v| v.uri().starts_with("http")) else { return };
                    let w = s.window.downgrade();
                    web_apps::ask_install(&view, move |app| {
                        if let Some(w) = w.upgrade() {
                            let _ = WidgetExt::activate_action(&w, "app.open-web-app", Some(&app.id.to_variant()));
                        }
                    });
                }),
            );
            let (window, this) = (self.window.downgrade(), Rc::downgrade(self));
            ui::action(app, w, "win", "passwords", &[], move || {
                if let Some(window) = window.upgrade() {
                    let this = this.clone();
                    let open: Rc<dyn Fn(&str)> = Rc::new(move |url| {
                        if let Some(this) = this.upgrade() {
                            this.add_tab(url, true);
                        }
                    });
                    crate::passwords::show(&window, open);
                }
            });
            let window = self.window.downgrade();
            ui::action(app, w, "win", "forms", &[], move || {
                if let Some(window) = window.upgrade() {
                    crate::forms::show(&window);
                }
            });
            let window = self.window.downgrade();
            ui::action(app, w, "win", "clear-data", &["<Control><Shift>Delete"], move || {
                if let Some(window) = window.upgrade() {
                    crate::clear_data::show(&window);
                }
            });
            let window = self.window.downgrade();
            ui::action(app, w, "win", "import", &[], move || {
                if let Some(window) = window.upgrade() {
                    crate::import::show(window.upcast_ref(), false);
                }
            });
        }
    }

    /// Every window follows the shared list
    pub(super) fn follow_bookmarks(self: &Rc<Self>, bar_action: &gio::SimpleAction) {
        let this = Rc::downgrade(self);
        let bar = bar_action.clone();
        bookmarks::store().connect_changed(move || {
            let Some(this) = this.upgrade() else { return };
            this.bookmarks_stale.set(true);
            bar.set_state(&bookmarks::store().bar_visible().to_variant());
            this.sync_star();
        });
    }
}
