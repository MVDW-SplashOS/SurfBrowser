//! The task manager (Shift+Esc), as Chrome's: the browser's processes,
//! what each shows (tabs, extensions, another site's frames), their memory
//! and CPU, and End Process. The engine names the processes
//! (surf_engine::child_processes); their use is read from /proc.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::glib;
use surf_engine::ChildProcess;

/// A process's use, read from /proc.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Usage {
    /// Its own memory (not shared with others), bytes.
    memory: u64,
    /// CPU time so far, in clock ticks.
    ticks: u64,
}

/// Its own memory from smaps_rollup: private pages and swapped ones, as
/// Chrome's "memory footprint".
fn private_memory(smaps_rollup: &str) -> Option<u64> {
    let mut total = 0;
    let mut found = false;
    for line in smaps_rollup.lines() {
        let mut parts = line.split_whitespace();
        let (Some(key), Some(value)) = (parts.next(), parts.next()) else { continue };
        if matches!(key, "Private_Clean:" | "Private_Dirty:" | "Swap:") {
            total += value.parse::<u64>().ok()? * 1024;
            found = true;
        }
    }
    found.then_some(total)
}

/// From statm, when smaps_rollup cannot be read: resident pages not shared.
fn statm_memory(statm: &str, page: u64) -> Option<u64> {
    let mut f = statm.split_whitespace().skip(1);
    let resident: u64 = f.next()?.parse().ok()?;
    let shared: u64 = f.next()?.parse().ok()?;
    Some(resident.saturating_sub(shared) * page)
}

/// utime + stime from /proc/pid/stat (the name in parentheses can hold
/// spaces).
fn cpu_ticks(stat: &str) -> Option<u64> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    // fields 14 and 15 of stat; here from the state (field 3)
    Some(f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?)
}

fn usage(pid: u32) -> Option<Usage> {
    let dir = format!("/proc/{pid}");
    let ticks = cpu_ticks(&std::fs::read_to_string(format!("{dir}/stat")).ok()?)?;
    let memory = std::fs::read_to_string(format!("{dir}/smaps_rollup"))
        .ok()
        .and_then(|s| private_memory(&s))
        .or_else(|| statm_memory(&std::fs::read_to_string(format!("{dir}/statm")).ok()?, 4096))?;
    Some(Usage { memory, ticks })
}

/// A row: what the process is, in words.
#[derive(Clone, Debug, PartialEq)]
struct Task {
    pid: u32,
    name: String,
    /// More of what it shows.
    detail: String,
    icon: &'static str,
    /// Ending it would end the browser.
    is_browser: bool,
}

fn page_name(p: &surf_engine::ProcessPage) -> String {
    if let Some(extension) = &p.extension {
        return format!("Extension: {extension}");
    }
    if p.subframe {
        return format!("Subframe: {}", p.url);
    }
    let title = if p.title.is_empty() { &p.url } else { &p.title };
    format!("Tab: {title}")
}

fn tasks(processes: &[ChildProcess]) -> Vec<Task> {
    let mut list = vec![Task {
        pid: std::process::id(),
        name: "Browser".into(),
        detail: String::new(),
        icon: "web-browser-symbolic",
        is_browser: true,
    }];
    for p in processes {
        let (name, detail, icon) = if p.kind == "renderer" {
            // the page first, then its other-site frames
            let mut pages: Vec<_> = p.pages.iter().collect();
            pages.sort_by_key(|p| p.subframe);
            match pages.split_first() {
                None => ("Spare Renderer".to_string(), String::new(), "applications-system-symbolic"),
                Some((first, rest)) => (
                    page_name(first),
                    rest.iter().map(|p| page_name(p)).collect::<Vec<_>>().join("\n"),
                    if first.extension.is_some() { "application-x-addon-symbolic" } else { "tab-new-symbolic" },
                ),
            }
        } else {
            let name = match p.kind.as_str() {
                "GPU" => "GPU Process".to_string(),
                _ if !p.name.is_empty() => {
                    if p.kind == "Utility" {
                        format!("Utility: {}", p.name)
                    } else {
                        p.name.clone()
                    }
                }
                kind => kind.to_string(),
            };
            (name, String::new(), "applications-system-symbolic")
        };
        list.push(Task { pid: p.pid, name, detail, icon, is_browser: false });
    }
    list
}

fn size(bytes: u64) -> String {
    glib::format_size(bytes).to_string()
}

struct Manager {
    dialog: adw::Dialog,
    list: gtk::ListBox,
    /// Keep the figures under their headings.
    columns: [gtk::SizeGroup; 3],
    end: gtk::Button,
    /// The last reading of each process, and when.
    before: RefCell<HashMap<u32, (Usage, Instant)>>,
    /// The rows shown, by pid, to update them in place.
    rows: RefCell<Vec<(Task, adw::ActionRow, gtk::Label, gtk::Label)>>,
    selected: RefCell<Option<u32>>,
}

thread_local! {
    static OPEN: RefCell<Option<Rc<Manager>>> = const { RefCell::new(None) };
}

/// A fixed-width figure for a column.
fn column(width: i32) -> gtk::Label {
    gtk::Label::builder().width_chars(width).xalign(1.0).css_classes(["numeric"]).build()
}

/// Opens the task manager (or raises the open one).
pub fn show(parent: &impl IsA<gtk::Widget>) {
    if let Some(open) = OPEN.with_borrow(Clone::clone) {
        open.dialog.present(Some(parent));
        return;
    }
    let list = gtk::ListBox::builder().css_classes(["boxed-list"]).selection_mode(gtk::SelectionMode::Single).build();
    // (as far apart as the figures in the rows)
    let heading = gtk::Box::builder().spacing(6).margin_start(12).margin_end(12).build();
    let task = gtk::Label::builder().label("Task").xalign(0.0).hexpand(true).css_classes(["heading"]).build();
    heading.append(&task);
    let columns = [10, 6, 10].map(|width| (width, gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal)));
    for (text, (width, group)) in ["Memory", "CPU", "Process ID"].into_iter().zip(&columns) {
        let l = column(*width);
        group.add_widget(&l);
        l.set_label(text);
        l.add_css_class("heading");
        heading.append(&l);
    }
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
    content.append(&heading);
    content.append(&list);
    let end = gtk::Button::builder().label("End Process").sensitive(false).css_classes(["destructive-action"]).build();
    let header = adw::HeaderBar::new();
    header.pack_end(&end);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&crate::ui::list_page(&content)));
    let (width, height) = crate::ui::LIST_DIALOG;
    let dialog =
        adw::Dialog::builder().title("Task Manager").content_width(width).content_height(height).child(&view).build();
    let manager = Rc::new(Manager {
        dialog,
        list,
        columns: columns.map(|(_, group)| group),
        end,
        before: RefCell::default(),
        rows: RefCell::default(),
        selected: RefCell::default(),
    });
    let weak = Rc::downgrade(&manager);
    manager.list.connect_row_selected(move |_, row| {
        let Some(m) = weak.upgrade() else { return };
        let task = row.and_then(|row| {
            m.rows.borrow().iter().find(|r| r.1.upcast_ref::<gtk::ListBoxRow>() == row).map(|r| r.0.clone())
        });
        *m.selected.borrow_mut() = task.as_ref().map(|t| t.pid);
        m.end.set_sensitive(task.is_some_and(|t| !t.is_browser));
    });
    let weak = Rc::downgrade(&manager);
    manager.end.connect_clicked(move |_| {
        let Some(m) = weak.upgrade() else { return };
        let Some(pid) = *m.selected.borrow() else { return };
        // only the engine's own child processes
        if pid != std::process::id() && surf_engine::child_processes().iter().any(|p| p.pid == pid) {
            log::info!("task manager: ending process {pid}");
            // SAFETY: kill(2) with a pid the engine reported as its child
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
            // (the button turns off: the keys stay in the dialog, for Escape)
            m.list.grab_focus();
            glib::timeout_add_local_once(Duration::from_millis(300), {
                let weak = Rc::downgrade(&m);
                move || {
                    if let Some(m) = weak.upgrade() {
                        m.refresh();
                    }
                }
            });
        }
    });
    manager.refresh();
    let weak = Rc::downgrade(&manager);
    glib::timeout_add_local(Duration::from_secs(1), move || match weak.upgrade() {
        Some(m) => {
            m.refresh();
            glib::ControlFlow::Continue
        }
        None => glib::ControlFlow::Break,
    });
    manager.dialog.connect_closed(|_| OPEN.with_borrow_mut(|o| *o = None));
    OPEN.with_borrow_mut(|o| *o = Some(manager.clone()));
    manager.dialog.present(Some(parent));
}

impl Manager {
    fn refresh(&self) {
        let now = Instant::now();
        let tasks = tasks(&surf_engine::child_processes());
        let ticks_per_second = 100.0;
        let mut readings = Vec::new();
        {
            let before = self.before.borrow();
            for t in &tasks {
                let Some(u) = usage(t.pid) else { continue };
                let cpu = before.get(&t.pid).map(|(b, at)| {
                    let seconds = now.duration_since(*at).as_secs_f64().max(0.001);
                    (u.ticks.saturating_sub(b.ticks)) as f64 / ticks_per_second / seconds * 100.0
                });
                readings.push((t.clone(), u, cpu));
            }
        }
        *self.before.borrow_mut() = readings.iter().map(|(t, u, _)| (t.pid, (*u, now))).collect();
        // the same processes: new figures in the rows shown (in their order)
        let same = {
            let rows = self.rows.borrow();
            rows.len() == readings.len() && readings.iter().all(|(t, _, _)| rows.iter().any(|r| r.0 == *t))
        };
        if !same {
            // the browser first, then by memory
            let n = readings.len();
            readings[1.min(n)..].sort_by_key(|r| std::cmp::Reverse(r.1.memory));
            while let Some(c) = self.list.first_child() {
                self.list.remove(&c);
            }
            let mut rows = Vec::new();
            for (t, _, _) in &readings {
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(&t.name).as_str())
                    .subtitle(glib::markup_escape_text(&t.detail).as_str())
                    .title_lines(1)
                    .build();
                row.add_prefix(&gtk::Image::from_icon_name(t.icon));
                let (memory, cpu, pid) = (column(10), column(6), column(10));
                pid.set_label(&t.pid.to_string());
                for (figure, group) in [&memory, &cpu, &pid].into_iter().zip(&self.columns) {
                    group.add_widget(figure);
                    row.add_suffix(figure);
                }
                self.list.append(&row);
                if *self.selected.borrow() == Some(t.pid) {
                    self.list.select_row(Some(&row));
                }
                rows.push((t.clone(), row, memory, cpu));
            }
            *self.rows.borrow_mut() = rows;
        }
        let rows = self.rows.borrow();
        for (t, u, cpu) in &readings {
            if let Some((_, _, memory, c)) = rows.iter().find(|r| r.0.pid == t.pid) {
                memory.set_label(&size(u.memory));
                c.set_label(&cpu.map(|c| format!("{c:.1}")).unwrap_or_default());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use surf_engine::ProcessPage;

    #[test]
    fn reads_proc() {
        let rollup = "55d0-7ff [rollup]\nRss: 100 kB\nPrivate_Clean: 10 kB\nPrivate_Dirty: 30 kB\nSwap: 2 kB\n";
        assert_eq!(private_memory(rollup), Some(42 * 1024));
        assert_eq!(private_memory("Rss: 1 kB\n"), None);
        assert_eq!(statm_memory("900 300 100 1 0 50 0", 4096), Some(200 * 4096));
        let stat = "1234 (Web Content (x)) S 1 2 3 4 5 6 7 8 9 10 150 25 0 0 20 0";
        assert_eq!(cpu_ticks(stat), Some(175));
        // this process can be read
        assert!(usage(std::process::id()).is_some_and(|u| u.memory > 0));
    }

    #[test]
    fn names_tasks() {
        let page = |title: &str, url: &str, subframe, extension: Option<&str>| ProcessPage {
            browser: 1,
            title: title.into(),
            url: url.into(),
            subframe,
            extension: extension.map(Into::into),
        };
        let processes = vec![
            ChildProcess {
                pid: 10,
                kind: "renderer".into(),
                name: String::new(),
                pages: vec![page("", "https://ads.example", true, None), page("News", "https://n/", false, None)],
            },
            ChildProcess {
                pid: 11,
                kind: "renderer".into(),
                name: String::new(),
                pages: vec![page("", "chrome-extension://x/bg.html", false, Some("uBlock"))],
            },
            ChildProcess { pid: 12, kind: "GPU".into(), name: String::new(), pages: vec![] },
            ChildProcess { pid: 13, kind: "Utility".into(), name: "Network Service".into(), pages: vec![] },
        ];
        let t = tasks(&processes);
        assert!(t[0].is_browser);
        let names: Vec<_> = t[1..].iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Tab: News", "Extension: uBlock", "GPU Process", "Utility: Network Service"]);
        assert_eq!(t[1].detail, "Subframe: https://ads.example");
    }
}
