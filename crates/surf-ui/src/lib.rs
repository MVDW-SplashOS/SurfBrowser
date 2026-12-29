//! SurfBrowser's interface. Knows nothing about CEF: pages are
//! `surf_engine::WebView` widgets.

pub mod address;
pub mod app_links;
pub mod appimage;
mod back_menu;
pub mod background;
pub mod bookmarks;
mod bookmarks_file;
mod bookmarks_manager;
pub mod cast;
mod clear_data;
mod context_menu;
mod db;
mod devtools;
pub mod download_list;
pub mod downloads;
mod error_page;
mod extension_host;
pub mod extensions;
mod favicons;
pub mod file_chooser;
mod find_bar;
pub mod forms;
mod fullscreen_pill;
pub mod history;
pub mod image_text;
pub mod import;
mod keyring;
mod new_tab_page;
mod omnibox;
pub mod page_dialogs;
pub mod passwords;
pub mod prefs;
mod print;
pub mod profile;
pub mod prompts;
pub mod session;
mod settings_dialog;
pub mod shields;
mod shortcuts;
mod side_panel;
mod site_info;
pub mod swipe;
mod tab_groups;
mod tab_search;
#[cfg(test)]
mod test_widgets;
mod tor_page;
// The shared SplashOS template (same file in every app): keep it verbatim.
#[rustfmt::skip]
pub mod translate;
pub mod devices;
pub mod http;
pub mod memory_saver;
pub mod profiles;
pub mod profiles_ui;
pub mod reader;
pub mod task_manager;
pub mod ui;
pub mod update;
pub mod web_apps;
pub mod webauthn;
pub mod widevine;
mod window;

pub use extension_host::{init as init_extension_host, share_bookmarks};
pub use window::{
    BrowserWindow, OPEN_WINDOW, Session, TabId, end_without_asking, open_window, set_empty_window_factory,
    style_private_windows,
};

pub const APP_ID: &str = "com.splashos.Surf";

/// Running on SplashOS: its Settings shows the browser's settings and its
/// Downloads app lists the downloads. Elsewhere the browser has dialogs of
/// its own for both. `SURF_OS=splashos` (or anything else) decides for
/// tests.
pub fn on_splashos() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        if let Ok(os) = std::env::var("SURF_OS") {
            return os == "splashos";
        }
        // the host's, in a Flatpak
        ["/run/host/os-release", "/etc/os-release", "/usr/lib/os-release"]
            .iter()
            .find_map(|p| std::fs::read_to_string(p).ok())
            .is_some_and(|release| is_splashos(&release))
    })
}

fn is_splashos(os_release: &str) -> bool {
    os_release.lines().any(|line| {
        let Some((key, value)) = line.split_once('=') else { return false };
        let value = value.trim().trim_matches(['"', '\'']);
        match key.trim() {
            "ID" => value == "splashos",
            "ID_LIKE" => value.split_whitespace().any(|v| v == "splashos"),
            _ => false,
        }
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn os_release() {
        assert!(super::is_splashos("NAME=\"SplashOS\"\nID=\"splashos\"\nVARIANT_ID=\"desktop\"\n"));
        assert!(super::is_splashos("ID=splashos\n"));
        assert!(super::is_splashos("ID=splashos-kids\nID_LIKE=\"splashos\"\n"));
        assert!(!super::is_splashos("ID=debian\nVERSION_ID=\"13\"\n"));
        assert!(!super::is_splashos("ID=fedora\nID_LIKE=\"rhel splashosx\"\n"));
    }
}
