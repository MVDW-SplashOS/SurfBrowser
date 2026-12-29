//! The window's tab groups: which tabs are in them, their chips, and the tabs
//! of collapsed ones (the model and the widgets are in tab_groups.rs).

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use surf_engine::WebView;

use super::{Inner, TabId};
use crate::tab_groups;
use crate::tab_groups::{Edit, Group, GroupId};

impl Inner {
    pub(super) fn join_group_of(self: &Rc<Self>, id: TabId, opener: &WebView) {
        let group = self.tabs.borrow().iter().find(|t| &t.view == opener).and_then(|t| t.group);
        if let Some(group) = group {
            self.set_group(&self.page_of(id), Some(group));
        }
    }

    pub(super) fn group_of(&self, page: &adw::TabPage) -> Option<GroupId> {
        self.tabs.borrow().iter().find(|t| &t.page == page).and_then(|t| t.group)
    }

    pub(super) fn group(&self, id: GroupId) -> Option<Group> {
        self.groups.borrow().iter().find(|g| g.id == id).cloned()
    }

    /// The group's tabs, in order (in the tab bar, or parked when collapsed).
    pub(super) fn members(&self, id: GroupId) -> Vec<adw::TabPage> {
        let tv = if self.group(id).is_some_and(|g| g.collapsed.is_some()) { &self.parking } else { &self.tab_view };
        (0..tv.n_pages()).map(|i| tv.nth_page(i)).filter(|p| self.group_of(p) == Some(id)).collect()
    }

    pub(super) fn move_page(&self, page: &adw::TabPage, position: i32) {
        self.reordering.set(true);
        self.tab_view.reorder_page(page, position);
        self.reordering.set(false);
    }

    /// Puts `page` in a group (next to its other tabs) or takes it out.
    pub(super) fn set_group(self: &Rc<Self>, page: &adw::TabPage, group: Option<GroupId>) {
        if let Some(id) = group {
            self.expand(id);
            if page.is_pinned() {
                self.tab_view.set_page_pinned(page, false);
            }
            let others: Vec<_> = self.members(id).into_iter().filter(|p| p != page).collect();
            if let Some(last) = others.last() {
                let (at, last) = (self.tab_view.page_position(page), self.tab_view.page_position(last));
                self.move_page(page, if at > last { last + 1 } else { last });
            }
        }
        self.place_in_group(page, group);
    }

    /// Group membership only (the tab stays where it is).
    pub(super) fn place_in_group(self: &Rc<Self>, page: &adw::TabPage, group: Option<GroupId>) {
        if let Some(tab) = self.tabs.borrow_mut().iter_mut().find(|t| &t.page == page) {
            tab.group = group;
        }
        self.sync_indicator(page);
        self.groups_changed();
    }

    /// A tab's indicator: a speaker while it plays sound (click: mute),
    /// otherwise its group's dot.
    pub(super) fn sync_indicator(&self, page: &adw::TabPage) {
        let Some(view) = self.tab_for_page(page) else { return };
        if view.is_playing_audio() {
            let (icon, tip) = if view.muted() {
                ("audio-volume-muted-symbolic", "Unmute Tab")
            } else {
                ("audio-volume-high-symbolic", "Mute Tab")
            };
            page.set_indicator_icon(Some(&gio::ThemedIcon::new(icon)));
            page.set_indicator_tooltip(tip);
            page.set_indicator_activatable(true);
        } else {
            let group = self.group_of(page).and_then(|id| self.group(id));
            page.set_indicator_icon(group.as_ref().map(|g| tab_groups::dot(g.color)).as_ref());
            page.set_indicator_tooltip(&group.map(|g| g.name).unwrap_or_default());
            page.set_indicator_activatable(false);
        }
    }

    pub(super) fn new_group(self: &Rc<Self>, page: &adw::TabPage) {
        let id = self.groups.borrow().iter().map(|g| g.id).max().unwrap_or(0) + 1;
        let color = tab_groups::Color::nth(self.groups_made.get());
        self.groups_made.set(self.groups_made.get() + 1);
        self.groups.borrow_mut().push(Group { id, name: String::new(), color, collapsed: None });
        self.set_group(page, Some(id));
        // name it right away, as in Chrome
        let this = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            let Some(this) = this.upgrade() else { return };
            this.rebuild_chips();
            if let Some(chip) = this.chip(id) {
                this.edit_group(&chip, id);
            }
        });
    }

    fn chip(&self, id: GroupId) -> Option<gtk::Widget> {
        let mut child = self.chips.first_child();
        while let Some(c) = child {
            if c.widget_name() == format!("group-{id}") {
                return Some(c);
            }
            child = c.next_sibling();
        }
        None
    }

    pub(super) fn collapse(self: &Rc<Self>, id: GroupId) {
        let members = self.members(id);
        let Some(first) = members.first() else { return };
        if self.group(id).is_none_or(|g| g.collapsed.is_some()) {
            return;
        }
        let at = self.tab_view.page_position(first);
        // leave the group's tabs for the nearest other tab, or a new one
        if self.tab_view.selected_page().is_some_and(|p| members.contains(&p)) {
            let n = self.tab_view.n_pages();
            let after = at + members.len() as i32;
            let other = if after < n {
                Some(self.tab_view.nth_page(after))
            } else if at > 0 {
                Some(self.tab_view.nth_page(at - 1))
            } else {
                None
            };
            match other {
                Some(p) => self.tab_view.set_selected_page(&p),
                None => {
                    self.add_tab(&self.new_tab_address(), true);
                }
            }
        }
        self.reordering.set(true);
        for page in &members {
            self.tab_view.transfer_page(page, &self.parking, self.parking.n_pages());
        }
        self.reordering.set(false);
        if let Some(g) = self.groups.borrow_mut().iter_mut().find(|g| g.id == id) {
            g.collapsed = Some(at as u32);
        }
        self.groups_changed();
    }

    pub(super) fn expand(self: &Rc<Self>, id: GroupId) {
        let pages = self.members(id);
        let Some(at) = self.groups.borrow_mut().iter_mut().find(|g| g.id == id).and_then(|g| g.collapsed.take()) else {
            return;
        };
        let selected = self.tab_view.selected_page();
        let start = (at as i32).min(self.tab_view.n_pages());
        self.reordering.set(true);
        for (position, page) in (start..).zip(&pages) {
            self.parking.transfer_page(page, &self.tab_view, position);
        }
        self.reordering.set(false);
        if let Some(p) = selected {
            self.tab_view.set_selected_page(&p);
        }
        self.groups_changed();
    }

    pub(super) fn expand_all(self: &Rc<Self>) {
        let ids: Vec<_> = self.groups.borrow().iter().map(|g| g.id).collect();
        for id in ids {
            self.expand(id);
        }
    }

    fn ungroup(self: &Rc<Self>, id: GroupId) {
        self.expand(id);
        for page in self.members(id) {
            self.place_in_group(&page, None);
        }
    }

    fn close_group(self: &Rc<Self>, id: GroupId) {
        self.expand(id);
        for page in self.members(id) {
            self.tab_view.close_page(&page);
        }
    }

    fn edit_group(self: &Rc<Self>, chip: &gtk::Widget, id: GroupId) {
        let Some(group) = self.group(id) else { return };
        let this = Rc::downgrade(self);
        let chip_weak = chip.downgrade();
        tab_groups::editor(
            chip,
            &group,
            Rc::new(move |edit| {
                let Some(this) = this.upgrade() else { return };
                match edit {
                    Edit::Rename(name) => {
                        if let Some(g) = this.groups.borrow_mut().iter_mut().find(|g| g.id == id) {
                            g.name = name.clone();
                        }
                        for page in this.members(id) {
                            this.sync_indicator(&page);
                        }
                        this.groups_changed();
                    }
                    Edit::Recolor(color) => {
                        let Some(old) = this.group(id).map(|g| g.color) else { return };
                        if let Some(g) = this.groups.borrow_mut().iter_mut().find(|g| g.id == id) {
                            g.color = color;
                        }
                        for page in this.members(id) {
                            this.sync_indicator(&page);
                        }
                        // the chip is the editor's parent: restyle it in place
                        if let Some(chip) = chip_weak.upgrade() {
                            chip.remove_css_class(&format!("group-{}", old.name().to_lowercase()));
                            chip.add_css_class(&format!("group-{}", color.name().to_lowercase()));
                        }
                        this.report_to_extensions();
                    }
                    Edit::NewTab => {
                        let tab = this.add_tab(&this.new_tab_address(), true);
                        this.set_group(&this.page_of(tab), Some(id));
                        this.focus_address();
                    }
                    Edit::Ungroup => this.ungroup(id),
                    Edit::Close => this.close_group(id),
                }
            }),
        );
    }

    /// Drops empty groups and redraws the chips (when idle: a chip may be
    /// the parent of the editor that caused the change).
    pub(super) fn groups_changed(self: &Rc<Self>) {
        let used: Vec<GroupId> = self.tabs.borrow().iter().filter_map(|t| t.group).collect();
        self.groups.borrow_mut().retain(|g| used.contains(&g.id));
        if self.chips_pending.replace(true) {
            return;
        }
        let this = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(this) = this.upgrade() {
                this.rebuild_chips();
            }
        });
    }

    fn rebuild_chips(self: &Rc<Self>) {
        self.chips_pending.set(false);
        self.report_to_extensions();
        while let Some(c) = self.chips.first_child() {
            self.chips.remove(&c);
        }
        let mut groups = self.groups.borrow().clone();
        let place = |g: &Group| match g.collapsed {
            Some(at) => at as f64 - 0.5,
            None => self.members(g.id).first().map_or(f64::MAX, |p| self.tab_view.page_position(p) as f64),
        };
        groups.sort_by(|a, b| place(a).total_cmp(&place(b)));
        for g in &groups {
            let count = self.tabs.borrow().iter().filter(|t| t.group == Some(g.id)).count();
            let chip = tab_groups::chip(g, count);
            chip.set_widget_name(&format!("group-{}", g.id));
            let (this, id) = (Rc::downgrade(self), g.id);
            chip.connect_clicked(move |_| {
                let Some(this) = this.upgrade() else { return };
                if this.group(id).is_some_and(|g| g.collapsed.is_some()) {
                    this.expand(id);
                } else {
                    this.collapse(id);
                }
            });
            let menu = gtk::GestureClick::builder().button(3).build();
            let this = Rc::downgrade(self);
            menu.connect_pressed(move |gesture, _, _, _| {
                let (Some(this), Some(chip)) = (this.upgrade(), gesture.widget()) else { return };
                this.edit_group(&chip, id);
            });
            chip.add_controller(menu);
            self.chips.append(&chip);
        }
        self.chips.set_visible(!groups.is_empty());
    }

    /// A tab the user dragged: into the middle of a group, it joins it; out
    /// of its own group's tabs, it leaves it (a group's only tab takes the
    /// group along).
    pub(super) fn on_tab_dragged(self: &Rc<Self>, page: &adw::TabPage, position: i32) {
        if self.reordering.get() || page.is_pinned() {
            return;
        }
        let tv = &self.tab_view;
        let at = |i: i32| (i >= 0 && i < tv.n_pages()).then(|| tv.nth_page(i)).and_then(|p| self.group_of(&p));
        let (own, left, right) = (self.group_of(page), at(position - 1), at(position + 1));
        let new = if own.is_some() && (own == left || own == right) {
            own
        } else if left.is_some() && left == right {
            left
        } else if own.is_some() && self.members(own.unwrap_or_default()).len() == 1 {
            own
        } else {
            None
        };
        if new != own {
            self.place_in_group(page, new);
        } else {
            self.groups_changed();
        }
    }

    pub(super) fn is_parked(&self, page: &adw::TabPage) -> bool {
        (0..self.parking.n_pages()).any(|i| self.parking.nth_page(i) == *page)
    }

    /// Puts tabs of this window in a group (None: a new one).
    pub(crate) fn group_tabs(self: &Rc<Self>, pages: &[adw::TabPage], group: Option<GroupId>) -> Result<(), String> {
        let id = match group {
            Some(id) if self.group(id).is_none() => return Err("No such group".into()),
            Some(id) => id,
            None => {
                let id = self.groups.borrow().iter().map(|g| g.id).max().unwrap_or(0) + 1;
                let color = tab_groups::Color::nth(self.groups_made.get());
                self.groups_made.set(self.groups_made.get() + 1);
                self.groups.borrow_mut().push(Group { id, name: String::new(), color, collapsed: None });
                id
            }
        };
        for page in pages {
            if self.is_parked(page) && self.group_of(page) != Some(id) {
                self.expand_all();
            }
            self.set_group(page, Some(id));
        }
        self.report_to_extensions();
        Ok(())
    }

    pub(crate) fn ungroup_tab(self: &Rc<Self>, page: &adw::TabPage) {
        let Some(id) = self.group_of(page) else { return };
        self.expand(id);
        // out of the middle of its group: after the others
        if let Some(last) = self.members(id).last().filter(|l| *l != page) {
            self.move_page(page, self.tab_view.page_position(last));
        }
        self.place_in_group(page, None);
        self.report_to_extensions();
    }

    pub(crate) fn update_group(
        self: &Rc<Self>,
        id: GroupId,
        title: Option<&str>,
        color: Option<&str>,
        collapsed: Option<bool>,
    ) -> Result<(), String> {
        if self.group(id).is_none() {
            return Err("No such group".into());
        }
        if let Some(g) = self.groups.borrow_mut().iter_mut().find(|g| g.id == id) {
            if let Some(title) = title {
                g.name = title.to_owned();
            }
            if let Some(c) = color.and_then(tab_groups::Color::by_name) {
                g.color = c;
            }
        }
        match collapsed {
            Some(true) => self.collapse(id),
            Some(false) => self.expand(id),
            None => {}
        }
        for page in self.members(id) {
            self.sync_indicator(&page);
        }
        self.groups_changed();
        self.report_to_extensions();
        Ok(())
    }

    /// Moves a whole group to `index` (-1: the end) of `to`.
    pub(crate) fn move_group(self: &Rc<Self>, id: GroupId, to: &Rc<Self>, index: i32) -> Result<(), String> {
        let Some(group) = self.group(id) else { return Err("No such group".into()) };
        self.expand(id);
        let members = self.members(id);
        if Rc::ptr_eq(self, to) {
            let (n, count) = (self.tab_view.n_pages(), members.len() as i32);
            let first = self.tab_view.n_pinned_pages();
            let at = if index < 0 { n - count } else { index.clamp(first, (n - count).max(first)) };
            let from = members.first().map_or(0, |p| self.tab_view.page_position(p));
            // one by one, from the side they go to
            for (i, page) in members.iter().enumerate() {
                self.move_page(page, if at > from { at + count - 1 } else { at + i as i32 });
            }
            self.groups_changed();
        } else {
            for (i, page) in members.iter().enumerate() {
                self.move_tab_to(page, to, if index < 0 { -1 } else { index + i as i32 })?;
            }
            to.group_tabs(&members, None)?;
            let new = members.first().and_then(|p| to.group_of(p)).unwrap_or_default();
            to.update_group(new, Some(&group.name), Some(&group.color.name().to_lowercase()), None)?;
        }
        self.report_to_extensions();
        Ok(())
    }
}
