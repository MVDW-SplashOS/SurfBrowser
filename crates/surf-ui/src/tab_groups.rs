//! Tab groups, as in Chrome: tabs side by side under a named, colored group.
//! A group's chip sits at the start of the tab strip: click it to collapse
//! or expand the group, right-click it to rename, recolor, ungroup or close
//! it. Grouped tabs carry a dot of the group's color.
//!
//! This file has the model and the widgets; the window (window.rs) keeps the
//! tabs in order and moves collapsed groups' tabs out of the tab bar.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

pub type GroupId = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Grey,
    Blue,
    Red,
    Yellow,
    Green,
    Pink,
    Purple,
    Cyan,
    Orange,
}

impl Color {
    pub const ALL: [Color; 9] = [
        Color::Grey,
        Color::Blue,
        Color::Red,
        Color::Yellow,
        Color::Green,
        Color::Pink,
        Color::Purple,
        Color::Cyan,
        Color::Orange,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Color::Grey => "Grey",
            Color::Blue => "Blue",
            Color::Red => "Red",
            Color::Yellow => "Yellow",
            Color::Green => "Green",
            Color::Pink => "Pink",
            Color::Purple => "Purple",
            Color::Cyan => "Cyan",
            Color::Orange => "Orange",
        }
    }

    fn rgb(self) -> (u8, u8, u8) {
        match self {
            Color::Grey => (0x80, 0x86, 0x8b),
            Color::Blue => (0x4c, 0x8b, 0xf5),
            Color::Red => (0xe6, 0x4a, 0x3d),
            Color::Yellow => (0xf9, 0xab, 0x00),
            Color::Green => (0x1e, 0x9e, 0x4a),
            Color::Pink => (0xe5, 0x3e, 0x9a),
            Color::Purple => (0xa1, 0x42, 0xf4),
            Color::Cyan => (0x12, 0xa4, 0xaf),
            Color::Orange => (0xfa, 0x90, 0x3e),
        }
    }

    fn class(self) -> String {
        format!("group-{}", self.name().to_lowercase())
    }

    /// The color for the `n`th group made, so neighbours differ.
    /// By its name in lower case, as extensions write it.
    pub fn by_name(name: &str) -> Option<Color> {
        Self::ALL.into_iter().find(|c| c.name().eq_ignore_ascii_case(name))
    }

    pub fn nth(n: usize) -> Color {
        Color::ALL[1 + n % (Color::ALL.len() - 1)]
    }
}

#[derive(Clone, Debug)]
pub struct Group {
    pub id: GroupId,
    pub name: String,
    pub color: Color,
    /// Collapsed: its tabs are out of the tab bar; `at` is where they were.
    pub collapsed: Option<u32>,
}

/// The colors' CSS (chips and swatches). Call once.
pub fn style() {
    let mut css = String::from(
        ".tab-group-chip { border-radius: 8px; padding: 2px 10px; min-height: 0; min-width: 12px; \
            font-weight: bold; color: white; margin: 6px 2px; }
         .tab-group-chip.collapsed { opacity: 0.75; }
         .tab-group-swatch { border-radius: 99px; min-width: 22px; min-height: 22px; padding: 0; }
         .tab-group-swatch:checked { box-shadow: inset 0 0 0 2px @window_bg_color, 0 0 0 2px @accent_color; }\n",
    );
    for c in Color::ALL {
        let (r, g, b) = c.rgb();
        css.push_str(&format!(
            ".{0}.tab-group-chip, .{0}.tab-group-swatch {{ background: rgb({r},{g},{b}); }}
             .{0}.tab-group-chip:hover {{ background: mix(rgb({r},{g},{b}), white, 0.15); }}\n",
            c.class()
        ));
    }
    crate::ui::style(&css);
}

/// The dot on a grouped tab: the group's color.
pub fn dot(color: Color) -> gdk::Texture {
    const SIZE: usize = 16;
    let (r, g, b) = color.rgb();
    let mut pixels = Vec::with_capacity(SIZE * SIZE * 4);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let d = ((x as f32 + 0.5 - 8.0).powi(2) + (y as f32 + 0.5 - 8.0).powi(2)).sqrt();
            let a = (5.5 - d).clamp(0.0, 1.0);
            // premultiplied
            let p = |c: u8| (c as f32 * a) as u8;
            pixels.extend_from_slice(&[p(r), p(g), p(b), (a * 255.0) as u8]);
        }
    }
    gdk::MemoryTexture::new(
        SIZE as i32,
        SIZE as i32,
        gdk::MemoryFormat::R8g8b8a8Premultiplied,
        &glib::Bytes::from_owned(pixels),
        SIZE * 4,
    )
    .upcast()
}

/// The chip of a group, `count` tabs in it.
pub fn chip(group: &Group, count: usize) -> gtk::Button {
    let label = match (group.name.is_empty(), group.collapsed.is_some()) {
        (true, false) => String::new(),
        (true, true) => count.to_string(),
        (false, false) => group.name.clone(),
        (false, true) => format!("{} · {count}", group.name),
    };
    let tooltip = match (group.name.is_empty(), group.collapsed.is_some()) {
        (_, true) => format!(
            "{} — {count} tabs, collapsed. Click to expand",
            if group.name.is_empty() { "Group" } else { &group.name }
        ),
        (true, false) => "Group — click to collapse, right-click to edit".into(),
        (false, false) => format!("{} — click to collapse, right-click to edit", group.name),
    };
    let button = gtk::Button::builder()
        .label(label)
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .css_classes(["tab-group-chip", &group.color.class()])
        .build();
    if group.collapsed.is_some() {
        button.add_css_class("collapsed");
    }
    button
}

/// A change made in a group's editor.
pub enum Edit {
    Rename(String),
    Recolor(Color),
    NewTab,
    Ungroup,
    Close,
}

/// The group editor, under its chip.
pub fn editor(chip: &gtk::Widget, group: &Group, on: Rc<dyn Fn(Edit)>) {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(8)
        .margin_end(8)
        .build();
    let name = gtk::Entry::builder().text(&group.name).placeholder_text("Name this group").build();
    content.append(&name);
    let swatches = gtk::Box::builder().spacing(6).halign(gtk::Align::Center).build();
    let mut first: Option<gtk::ToggleButton> = None;
    for c in Color::ALL {
        let swatch = gtk::ToggleButton::builder()
            .tooltip_text(c.name())
            .active(c == group.color)
            .css_classes(["tab-group-swatch", &c.class()])
            .build();
        match &first {
            Some(f) => swatch.set_group(Some(f)),
            None => first = Some(swatch.clone()),
        }
        let on = on.clone();
        swatch.connect_toggled(move |s| {
            if s.is_active() {
                on(Edit::Recolor(c));
            }
        });
        swatches.append(&swatch);
    }
    content.append(&swatches);
    let actions = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["menu"]).build();
    let popover = gtk::Popover::builder().child(&content).build();
    for (label, edit) in [("New Tab in Group", 0), ("Ungroup", 1), ("Close Group", 2)] {
        let button = gtk::Button::builder().label(label).css_classes(["flat"]).build();
        if let Some(l) = button.child().and_downcast::<gtk::Label>() {
            l.set_xalign(0.0);
        }
        let (on, p) = (on.clone(), popover.downgrade());
        button.connect_clicked(move |_| {
            if let Some(p) = p.upgrade() {
                p.popdown();
            }
            on(match edit {
                0 => Edit::NewTab,
                1 => Edit::Ungroup,
                _ => Edit::Close,
            });
        });
        actions.append(&button);
    }
    content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    content.append(&actions);

    let p = popover.downgrade();
    name.connect_activate(move |_| {
        if let Some(p) = p.upgrade() {
            p.popdown();
        }
    });
    let (on2, n) = (on.clone(), name.clone());
    let before = group.name.clone();
    popover.connect_closed(move |p| {
        let text = n.text().trim().to_string();
        if text != before {
            on2(Edit::Rename(text));
        }
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    popover.set_parent(chip);
    popover.popup();
    name.grab_focus();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_groups_get_differing_colors() {
        assert_ne!(Color::nth(0), Color::nth(1));
        assert_ne!(Color::nth(0), Color::Grey);
        assert_eq!(Color::nth(0), Color::nth(Color::ALL.len() - 1));
    }
}
