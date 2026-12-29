//! Computers with more than one graphics card: which one the engine draws
//! on (see `choose_render_node`), and another when that goes away while Surf
//! runs (a module that comes loose, an external card, a driver that loses
//! it). Pages stood still then: Chromium started its GPU process again on
//! the card that was gone, where it hung.

use std::io::Read;
use std::path::PathBuf;

use cef::{CefString, ImplCommandLine};

use crate::webview::RENDER_NODE;

const SWITCH: &str = "render-node-override";
const LOOK_SECONDS: u32 = 2;

#[cfg(not(test))]
fn sys_dir() -> PathBuf {
    "/sys/class/drm".into()
}

#[cfg(test)]
use tests::sys_dir;

/// Mesa's compressed buffers for screens have a plane more than the picture
/// (AMD's DCC), and Chromium drops frames in those ("Unable to allocate
/// frame"; media/base/video_frame.cc compares the planes): no page was drawn
/// on a Radeon 890M. Before any GL, in the process all others come from.
pub fn plain_buffers() {
    let set = std::env::var("AMD_DEBUG").unwrap_or_default();
    // SAFETY: called before any other thread runs (see the caller)
    unsafe { std::env::set_var("AMD_DEBUG", with_option(&set, "nodisplaydcc")) };
}

fn with_option(set: &str, option: &str) -> String {
    match set.split(',').any(|o| o == option) {
        true => set.to_string(),
        false if set.is_empty() => option.to_string(),
        false => format!("{set},{option}"),
    }
}

/// Whether the card of this render node (/dev/dri/renderD…) is gone. Its
/// files can stay when it is: a PCI device that does not answer reads as
/// ones only. A card that sleeps is left alone (reading would wake it).
fn gone(node: &str) -> bool {
    #[cfg(debug_assertions)]
    if std::env::var_os("SURF_TEST_LOST_CARD")
        .is_some_and(|f| std::fs::read_to_string(f).is_ok_and(|n| n.trim() == node))
    {
        return true;
    }
    if !std::path::Path::new(node).exists() {
        return true;
    }
    let Some(name) = node.rsplit('/').next() else { return false };
    let device = sys_dir().join(name).join("device");
    if std::fs::read_to_string(device.join("power/runtime_status")).is_ok_and(|s| s.trim() != "active") {
        return false;
    }
    let mut vendor = [0; 2];
    let read = std::fs::File::open(device.join("config")).and_then(|mut f| f.read_exact(&mut vendor));
    read.is_ok() && vendor == [0xff; 2]
}

/// The card to go on with when the engine's is gone: one that did not fail
/// before, if there is one.
fn instead(node: &str) -> Option<String> {
    let there: Vec<_> = crate::webview::render_nodes().into_iter().filter(|n| n != node && !gone(n)).collect();
    let failed = crate::webview::nodes_that_failed();
    there.iter().find(|n| !failed.contains(n)).or(there.first()).cloned()
}

/// Moves the engine to another card if its own is gone; true: it did.
fn move_on() -> bool {
    let mut node = RENDER_NODE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(old) = node.clone().filter(|n| gone(n)) else { return false };
    let Some(new) = instead(&old) else { return false };
    log::warn!("the graphics card of {old} is gone: pages are drawn on {new} now");
    *node = Some(new);
    true
}

/// Chromium starts a process: the GPU process gets the card there is now.
pub(crate) fn child_starts(command: &mut impl ImplCommandLine) {
    if CefString::from(&command.switch_value(Some(&"type".into()))).to_string() != "gpu-process" {
        return;
    }
    move_on();
    let node = RENDER_NODE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(node) = node {
        command.append_switch_with_value(Some(&SWITCH.into()), Some(&node.as_str().into()));
    }
}

/// Looks after the card. Without this Chromium noticed after half a minute
/// (its GPU process waits for the card).
pub(crate) fn watch() {
    if RENDER_NODE.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
        return; // (one card: nothing to move to)
    }
    gtk::glib::timeout_add_seconds_local(LOOK_SECONDS, || {
        if move_on() {
            for p in crate::child_processes().iter().filter(|p| p.kind == "GPU") {
                // SAFETY: ends a child process of ours; Chromium starts another
                unsafe { libc::kill(p.pid as i32, libc::SIGKILL) };
            }
        }
        gtk::glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn sys_dir() -> PathBuf {
        std::env::temp_dir().join(format!("surf-cards-{}", std::process::id()))
    }

    #[test]
    fn a_card_that_is_gone() {
        let node = sys_dir().join("renderD200");
        let node = node.to_str().unwrap();
        assert!(gone(node)); // (no such file)
        let device = sys_dir().join("renderD200/device");
        std::fs::create_dir_all(device.join("power")).unwrap();
        let is = |status: &str, config: &[u8]| {
            std::fs::write(device.join("power/runtime_status"), status).unwrap();
            std::fs::write(device.join("config"), config).unwrap();
            gone(node)
        };
        assert!(!is("active\n", &[0x02, 0x10, 0x80, 0x74]));
        assert!(is("active\n", &[0xff; 4]));
        assert!(!is("suspended\n", &[0xff; 4]));
        // not on PCI, or nothing to be read
        assert!(!is("active\n", &[]));
        std::fs::remove_dir_all(sys_dir()).unwrap();
    }

    #[test]
    fn options_are_kept() {
        assert_eq!(with_option("", "nodisplaydcc"), "nodisplaydcc");
        assert_eq!(with_option("nohyperz", "nodisplaydcc"), "nohyperz,nodisplaydcc");
        assert_eq!(with_option("nodisplaydcc,info", "nodisplaydcc"), "nodisplaydcc,info");
    }
}
