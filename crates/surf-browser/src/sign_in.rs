//! `surf-browser --sign-in=FILE`: a window with Google's own sign-in page,
//! for the Accounts page of SplashOS Settings. When YouTube opens signed in,
//! its cookies go to FILE (Netscape's format, as curl reads it; for the user
//! only) and the window closes.
//!
//! Only what a request to www.youtube.com carries is kept, not Google's own
//! cookies: with those a program could read the person's mail. The window
//! has a profile of its own that is deleted afterwards, so the session in
//! FILE is used by nobody else (Google ends sessions that two browsers
//! renew).
//!
//! Exit codes: 0 signed in, 1 it went wrong, 2 the window was closed.

use std::cell::Cell;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use surf_engine::{SiteCookie, WebView};

const START: &str = "https://accounts.google.com/ServiceLogin?service=youtube&passive=true&continue=https%3A%2F%2Fwww.youtube.com%2Fsignin%3Faction_handle_signin%3Dtrue%26app%3Ddesktop%26next%3D%252F";
const SITE: &str = "https://www.youtube.com/";

const CANCELLED: u8 = 2;

pub fn run(file: PathBuf) -> ExitCode {
    if let Err(e) = adw::init() {
        eprintln!("cannot start GTK: {e}");
        return ExitCode::FAILURE;
    }
    let runtime = match surf_engine::Runtime::start(super::plain_engine_config()) {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("cannot start the web engine: {e}");
            return ExitCode::FAILURE;
        }
    };
    surf_ui::prompts::install();
    surf_ui::webauthn::install();

    let view = WebView::new();
    // whose page asks for the password must be plain to see
    let title = adw::WindowTitle::new("Sign In", "");
    let spinner = adw::Spinner::builder().visible(false).build();
    let header = adw::HeaderBar::builder().title_widget(&title).build();
    header.pack_end(&spinner);
    let content = adw::ToolbarView::builder().content(&view).build();
    content.add_top_bar(&header);
    let window =
        adw::Window::builder().title("Sign In").default_width(520).default_height(720).content(&content).build();

    let main = glib::MainLoop::new(None, false);
    let status = Rc::new(Cell::new(CANCELLED));
    view.connect_uri_notify(glib::clone!(
        #[weak]
        title,
        move |v| title.set_subtitle(&origin(&v.uri()))
    ));
    // links that want a window of their own
    view.connect_new_tab_requested(|v, uri, _| v.load_uri(uri));
    view.connect_page_opened(|v, page, _| {
        let (v, page) = (v.clone(), page.clone());
        page.connect_uri_notify(move |p| {
            let uri = p.uri();
            if uri.starts_with("https://") {
                v.load_uri(&uri);
                p.close();
            }
        });
    });
    let (s, w) = (status.clone(), window.downgrade());
    view.connect_is_loading_notify(move |v| {
        spinner.set_visible(v.is_loading());
        if v.is_loading() || !v.uri().starts_with(SITE) {
            return;
        }
        let (s, w, file) = (s.clone(), w.clone(), file.clone());
        surf_engine::site_cookies(SITE, move |cookies| {
            if !signed_in(&cookies) || s.get() != CANCELLED {
                return;
            }
            s.set(match save(&file, &cookies) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("surf-browser: {}: {e}", file.display());
                    1
                }
            });
            if let Some(w) = w.upgrade() {
                w.close();
            }
        });
    });
    // the page closes first, then the engine
    let (v, m) = (view.clone(), main.clone());
    window.connect_close_request(move |w| {
        w.set_visible(false);
        let m = m.clone();
        v.connect_closed(move |_| m.quit());
        v.close();
        glib::Propagation::Stop
    });
    let w = window.downgrade();
    glib_unix::unix_signal_add_local(15, move || {
        if let Some(w) = w.upgrade() {
            w.close();
        }
        glib::ControlFlow::Continue
    });
    view.load_uri(START);
    window.present();
    main.run();

    window.destroy();
    drop((view, window));
    runtime.shutdown();
    surf_ui::profiles::end_sign_in();
    ExitCode::from(status.get())
}

/// `https://accounts.google.com` of an address.
fn origin(uri: &str) -> String {
    let end = uri.find("://").map_or(0, |i| i + 3);
    let end = uri[end..].find(['/', '?', '#']).map_or(uri.len(), |i| end + i);
    uri[..end].to_string()
}

/// YouTube sets LOGIN_INFO for who is signed in; the other one signs what
/// is asked of it.
fn signed_in(cookies: &[SiteCookie]) -> bool {
    let has = |name: &str| cookies.iter().any(|c| c.name == name && !c.value.is_empty());
    has("LOGIN_INFO") && (has("SAPISID") || has("__Secure-3PAPISID"))
}

fn jar(cookies: &[SiteCookie]) -> String {
    let flag = |on: bool| if on { "TRUE" } else { "FALSE" };
    let mut text = String::from("# Netscape HTTP Cookie File\n# Your YouTube session: keep this file to yourself.\n");
    for c in cookies {
        // (a tab or a line's end would make another cookie of it)
        if [&c.domain, &c.path, &c.name, &c.value].iter().any(|s| s.contains(['\t', '\n', '\r'])) {
            continue;
        }
        text += &format!(
            "{}{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            if c.http_only { "#HttpOnly_" } else { "" },
            c.domain,
            flag(c.domain.starts_with('.')),
            c.path,
            flag(c.secure),
            c.expires.unwrap_or(0),
            c.name,
            c.value
        );
    }
    text
}

fn save(file: &Path, cookies: &[SiteCookie]) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    let mut new = file.as_os_str().to_owned();
    new.push(".new");
    let new = PathBuf::from(new);
    let _ = std::fs::remove_file(&new);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?;
    f.write_all(jar(cookies).as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&new, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie(name: &str, value: &str) -> SiteCookie {
        SiteCookie {
            domain: ".youtube.com".into(),
            name: name.into(),
            value: value.into(),
            path: "/".into(),
            secure: true,
            http_only: true,
            expires: Some(12),
        }
    }

    #[test]
    fn origins() {
        assert_eq!(origin("https://accounts.google.com/v3/signin?x=https://a.b/"), "https://accounts.google.com");
        assert_eq!(origin("https://accounts.google.com"), "https://accounts.google.com");
        assert_eq!(origin(""), "");
    }

    #[test]
    fn who_is_signed_in() {
        assert!(!signed_in(&[cookie("SAPISID", "a")]));
        assert!(!signed_in(&[cookie("LOGIN_INFO", ""), cookie("SAPISID", "a")]));
        assert!(signed_in(&[cookie("LOGIN_INFO", "b"), cookie("__Secure-3PAPISID", "a")]));
    }

    #[test]
    fn jars() {
        let mut here = cookie("b", "2");
        (here.domain, here.http_only, here.secure, here.expires) = ("www.youtube.com".into(), false, false, None);
        let text = jar(&[cookie("a", "1"), here, cookie("bad", "x\ny")]);
        let lines: Vec<&str> = text.lines().skip(2).collect();
        assert_eq!(
            lines,
            ["#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t12\ta\t1", "www.youtube.com\tFALSE\t/\tFALSE\t0\tb\t2"]
        );
    }
}
