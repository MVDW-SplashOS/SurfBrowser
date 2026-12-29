//! The menu of a tab (right click).

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use super::Inner;
use crate::tab_groups::Group;
use crate::{tab_groups, ui};

impl Inner {
    /// The tabs' right-click menu (rebuilt for the tab it opens on).
    pub(super) fn connect_tab_menu(self: &Rc<Self>) {
        let actions = gio::SimpleActionGroup::new();
        type TabAction = Box<dyn Fn(&Rc<Inner>, &adw::TabPage, Option<&glib::Variant>)>;
        let add = |name: &str, param: Option<&glib::VariantTy>, f: TabAction| {
            let action = gio::SimpleAction::new(name, param);
            let this = Rc::downgrade(self);
            action.connect_activate(move |_, arg| {
                let Some(this) = this.upgrade() else { return };
                let Some(page) = this.menu_page.borrow().clone() else { return };
                if this.tab_for_page(&page).is_some() {
                    f(&this, &page, arg);
                }
            });
            actions.add_action(&action);
        };
        add(
            "new-right",
            None,
            Box::new(|s, page, _| {
                let group = s.group_of(page);
                let at = s.tab_view.page_position(page);
                let tab = s.add_tab(&s.new_tab_address(), true);
                let new = s.page_of(tab);
                s.move_page(&new, at + 1);
                s.place_in_group(&new, group);
                s.focus_address();
            }),
        );
        add(
            "reload",
            None,
            Box::new(|s, page, _| {
                if let Some(v) = s.tab_for_page(page) {
                    v.reload();
                }
            }),
        );
        add(
            "duplicate",
            None,
            Box::new(|s, page, _| {
                let Some(view) = s.tab_for_page(page) else { return };
                let (group, at) = (s.group_of(page), s.tab_view.page_position(page));
                let tab = s.add_tab(&view.uri(), true);
                let new = s.page_of(tab);
                s.move_page(&new, at + 1);
                s.place_in_group(&new, group);
            }),
        );
        add(
            "pin",
            None,
            Box::new(|s, page, _| {
                if !page.is_pinned() && s.group_of(page).is_some() {
                    s.place_in_group(page, None);
                }
                s.tab_view.set_page_pinned(page, !page.is_pinned());
            }),
        );
        add("group-new", None, Box::new(|s, page, _| s.new_group(page)));
        add(
            "group-add",
            Some(glib::VariantTy::UINT32),
            Box::new(|s, page, arg| {
                if let Some(id) = arg.and_then(|a| a.get::<u32>()) {
                    s.set_group(page, Some(id));
                }
            }),
        );
        add(
            "group-remove",
            None,
            Box::new(|s, page, _| {
                // out of the group's run of tabs, after its last one
                let Some(id) = s.group_of(page) else { return };
                let others: Vec<_> = s.members(id).into_iter().filter(|p| p != page).collect();
                if let Some(last) = others.last() {
                    let (at, last) = (s.tab_view.page_position(page), s.tab_view.page_position(last));
                    s.move_page(page, if at > last { at } else { last });
                }
                s.place_in_group(page, None);
            }),
        );
        add(
            "close",
            None,
            Box::new(|s, page, _| {
                s.tab_view.close_page(page);
            }),
        );
        add(
            "close-others",
            None,
            Box::new(|s, page, _| {
                let tv = &s.tab_view;
                let others: Vec<_> =
                    (0..tv.n_pages()).map(|i| tv.nth_page(i)).filter(|p| p != page && !p.is_pinned()).collect();
                for p in others {
                    tv.close_page(&p);
                }
            }),
        );
        add(
            "close-right",
            None,
            Box::new(|s, page, _| {
                let tv = &s.tab_view;
                let right: Vec<_> = (tv.page_position(page) + 1..tv.n_pages()).map(|i| tv.nth_page(i)).collect();
                for p in right {
                    tv.close_page(&p);
                }
            }),
        );
        self.window.insert_action_group("tab", Some(&actions));

        let menu = gio::Menu::new();
        self.tab_view.set_menu_model(Some(&menu));
        // (libadwaita makes one and keeps it)
        let shown: Rc<glib::WeakRef<gtk::PopoverMenu>> = Rc::default();
        let this = Rc::downgrade(self);
        self.tab_view.connect_setup_menu(move |tv, page| {
            let Some(this) = this.upgrade() else { return };
            // None when the menu closes; the actions may still run after it
            let Some(page) = page else {
                // closed in its submenu, it leaves the focus nowhere: no
                // shortcut worked, nor any key in the menu the next time
                let this = Rc::downgrade(&this);
                glib::timeout_add_local_once(std::time::Duration::from_millis(100), move || {
                    let Some(this) = this.upgrade() else { return };
                    let focus = gtk::prelude::GtkWindowExt::focus(&this.window);
                    if focus.is_none_or(|f| !f.is_mapped() || f.ancestor(gtk::PopoverMenu::static_type()).is_some())
                        && let Some(view) = this.current()
                    {
                        view.grab_focus();
                    }
                });
                return;
            };
            *this.menu_page.borrow_mut() = Some(page.clone());
            // (libadwaita opens it after this)
            let (window, s) = (this.window.downgrade(), shown.clone());
            glib::idle_add_local_once(move || {
                if let Some(menu) = window.upgrade().and_then(|w| ui::open_menu(&w)) {
                    ui::arrows_stay_in(&menu);
                    s.set(Some(&menu));
                }
            });
            menu.remove_all();
            let first = gio::Menu::new();
            first.append(Some("New Tab to the Right"), Some("tab.new-right"));
            menu.append_section(None, &first);
            let groups = gio::Menu::new();
            let own = this.group_of(page);
            if !page.is_pinned() {
                groups.append(Some("Add Tab to New Group"), Some("tab.group-new"));
                let others: Vec<Group> = this.groups.borrow().iter().filter(|g| Some(g.id) != own).cloned().collect();
                if !others.is_empty() {
                    let sub = gio::Menu::new();
                    for (i, g) in others.iter().enumerate() {
                        let label = if g.name.is_empty() {
                            format!("{} group {}", g.color.name(), i + 1)
                        } else {
                            g.name.clone()
                        };
                        let item = gio::MenuItem::new(Some(&label), None);
                        item.set_action_and_target_value(Some("tab.group-add"), Some(&g.id.to_variant()));
                        item.set_icon(&tab_groups::dot(g.color));
                        sub.append_item(&item);
                    }
                    groups.append_submenu(Some("Add Tab to Group"), &sub);
                }
                if own.is_some() {
                    groups.append(Some("Remove from Group"), Some("tab.group-remove"));
                }
                menu.append_section(None, &groups);
            }
            let tab = gio::Menu::new();
            tab.append(Some("Reload"), Some("tab.reload"));
            tab.append(Some("Duplicate"), Some("tab.duplicate"));
            tab.append(Some(if page.is_pinned() { "Unpin" } else { "Pin" }), Some("tab.pin"));
            menu.append_section(None, &tab);
            let close = gio::Menu::new();
            close.append(Some("Reopen Closed Tab"), Some("win.reopen-tab"));
            close.append(Some("Close Tab"), Some("tab.close"));
            close.append(Some("Close Other Tabs"), Some("tab.close-others"));
            if tv.page_position(page) + 1 < tv.n_pages() {
                close.append(Some("Close Tabs to the Right"), Some("tab.close-right"));
            }
            menu.append_section(None, &close);
            if let Some(shown) = shown.upgrade() {
                ui::fill_again(&shown, &menu);
            }
        });

        let this = Rc::downgrade(self);
        self.tab_view.connect_page_reordered(move |_, page, position| {
            if let Some(this) = this.upgrade() {
                this.on_tab_dragged(page, position);
            }
        });
    }
}
