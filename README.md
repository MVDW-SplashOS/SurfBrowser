# Surf

<p align="center"><img src="data/com.splashos.Surf.svg" width="128" alt="Surf's logo: a surfer riding a wave"></p>

Surf is the SplashOS browser: Chromium (through CEF, windowless) under a native Rust
GTK4/libadwaita interface, with built-in content blocking. The engine will be
built from source with ungoogled-chromium and selected Brave patches. For now
it runs on CEF's prebuilt binaries.

Status: early. It browses with tabs, the address bar, back/forward/reload and
content blocking, with its settings in SplashOS Settings. Downloads and
saving pages (`Ctrl+S`, videos included) go through SplashOS Downloads. It
has bookmarks with site icons and folders (`Ctrl+D`, a bookmarks bar with
`Ctrl+Shift+B`; right-click the bar for its menu; drag a bookmark onto a
folder to move it in, or onto the tab strip to open it in a new tab), page zoom (`Ctrl++`,
`Ctrl+-`, `Ctrl+0`, or the top of the main menu; kept per site, as in
Chrome), a new tab page with
the eight most visited sites (right-click a tile to remove it), tab icons, a speaker on
tabs playing sound (click it to mute), video fullscreen (a pill names
the site and has an exit button; the pointer at the top edge brings it back), the browser in
fullscreen (`F11`, or beside the zoom in the menu; `Ctrl+L` shows its bars), the mouse's
back/forward buttons, middle click for a background tab, private
windows (`Ctrl+Shift+N`), Tor windows (`Alt+Shift+N`, below), copy and paste with the desktop clipboard, a
right-click menu (Copy Image puts the image itself on the clipboard: the
page's own copy, from any site, as PNG for every app and in its own format,
`surf-engine/src/copy_image.rs`), tab groups (right-click a tab; click a group's chip to
collapse it), and Chrome extensions from the Chrome Web Store.

### Find, print, reopen

- **Find in page** (Ctrl+F): Enter, F3 or Ctrl+G for the next match, with
  Shift for the one before, Escape to close (`surf-ui/src/find_bar.rs`).
- **Print** (Ctrl+P, or a page's own button): the system's print dialog,
  then the page as a PDF for the chosen paper; "Print to File" saves it.
  `window.print()` in a frame prints that frame's document, and a page that
  prints and closes itself stays until its PDF is made
  (`surf-engine/src/print.rs`).
- **Back and Forward**: right click for the pages the tab was on (middle click
  there opens one in a new tab)
- **Reopen Closed Tab** (Ctrl+Shift+T): the last 25 closed tabs and windows
  where they were, without their back history (CEF cannot restore it), and
  after those the windows of the last time Surf ran. A private window has
  its own list, gone with it.
- **The tabs of the last time** (`surf-ui/src/session.rs`): the normal
  windows' tabs, pins and groups are kept in `session.json`. After a crash a
  bar offers to restore them; Settings → On Startup → Continue Where You Left
  Off opens them every time (after two crashes in a row it asks first).
  Restored tabs load when you go to them, and what plays by itself in them
  (or in a reopened tab) waits until you click or type in the page.
- **Reload** (Ctrl+R, F5): right-click the button for Hard Reload
  (Ctrl+Shift+R, Shift+F5: nothing from the cache) and Empty Cache and Hard
  Reload (the cache of all sites; cookies and site data stay).

### Touch, copying, screen readers

- **Touchscreens and touchpads** (`surf-engine/src/touch.rs`,
  `surf-ui/src/swipe.rs`): tap, drag to scroll with momentum, pinch to zoom,
  and two fingers sideways (one on a touchscreen) for back and forward, with
  an arrow that shows when letting go does it.
- **Copying from pages** (`clipboard.rs`): what a page copies itself (a site's
  Copy button, YouTube's "Copy video URL at current time") goes to the
  desktop's clipboard, and pages paste text, HTML, images and files from it.
  Chromium's own Wayland clipboard only works in a window of its own with the
  keyboard in it, which a windowless page never has; our CEF keeps the pages'
  clipboard itself and Surf passes it to and from GTK's.
- **Screen readers** (`accessibility.rs`): with a screen reader on, pages are
  part of Surf's window for it (AT-SPI): headings, links, tables, form fields,
  what is typed, live regions, and pressing buttons. With SplashOS's CEF, Orca
  has its browse mode in them, speaks live messages, and hears menus and
  bubbles over a page. Off otherwise, as it costs
  time in every page; `SURF_ACCESSIBILITY=0` or `1` decides instead.
- **Reading aloud** (`speechSynthesis`): the voices of Speech Dispatcher, when
  the system has it.
- **Push notifications** arrive through Google's push service, as in Chromium;
  Surf connects to it only once a site you allowed asks for them.

Swiping back and forward, copying, screen readers and push need SplashOS's CEF.

### Secure DNS

Settings → Secure DNS looks addresses up over HTTPS (`dns.rs`): automatic (when
the system's DNS server can), off, or always, with a provider or a server of
your own. Tor windows are not affected: Tor looks theirs up.

### Crashes, sign-in dialogs, clearing data

- A page whose process crashed, or ran out of memory, says so, with Reload;
  one that stops answering can be stopped.
- **Sign-in dialogs** (HTTP authentication: routers, NAS boxes, proxies) show
  which site asks, fill in the saved password and offer to save a new one.
  Extensions answer first, as in Chrome (`webRequest.onAuthRequired`).
- **Client certificates**: a site that wants one gets a dialog with those that
  fit, from the NSS database (`~/.pki/nssdb`), or goes on without.
- **Clear Browsing Data** (Ctrl+Shift+Delete, main menu): the history,
  cookies and site data, the cache and the list of downloads, of the last
  hour up to all of it. Site Settings clears one site
  (`surf-ui/src/clear_data.rs`; cookies and cache need our CEF's
  `clear_data`).

### Spelling

Misspelled words in text fields are underlined, and the right-click menu
has suggestions and "Add to Dictionary". The languages are the system's
unless Settings names others (codes, such as `en-US, nl`); Chromium
downloads a language's dictionary from Google once. Tor windows do not
check spelling (`surf-engine/src/spelling.rs`).

### Passwords

After signing in to a site, Surf offers to save the password; in a sign-in
field it lists the site's accounts, and fills in the one you pick (never by
itself: scripts on a page cannot collect them). On SplashOS the right-click
menu of a sign-in field, also one for a one-time code, has "Passwords…": it
searches the logins of the Passwords app, with those of password managers, and
that app types the chosen one (`surf-ui/src/passwords/others.rs`). An https sign-in is offered
on other addresses of the same site too, which the list names. Passwords
(main menu → Passwords and Autofill) shows, copies, changes and deletes them, and imports the CSV
files other browsers and password managers export. Private windows fill in
but save nothing; Tor windows do neither.

They are kept in the desktop's keyring (the Secret Service: GNOME Keyring,
KWallet, KeePassXC…), each as an item with the schema
`com.splashos.Surf.Password`. Without one, they are in
`$XDG_DATA_HOME/surf-browser/passwords.json`, not encrypted but readable by
the user only, which the questions and the Passwords window say; they move
into a keyring once there is one. The code: `surf-engine/src/logins.rs`
(forms in pages), `surf-ui/src/passwords/` and `keyring.rs`.
`SURF_KEYRING=none` tests the second case; the ignored test
`keeps_in_the_keyring` wants a session with a keyring of its own.

### Passkeys and security keys

When a site asks for a passkey (to sign in, or to make one), Surf shows the
steps: where the passkey is (a USB security key, or a phone or tablet),
touching the key, its PIN, which account, and what went wrong. A phone or
tablet scans the QR code shown and is reached over Bluetooth (Chromium's
hybrid transport; not tested yet, as the test machine has no Bluetooth). Chromium does the
work; with SplashOS's CEF it reports each step to Surf (`surf-engine/src/webauthn.rs`,
`surf-ui/src/webauthn.rs`). Sites that offer passkeys in a sign-in field
(conditional mediation) get them in the list of accounts there: "Use a
Passkey…".

### Text in images

Text in an image is selected as the page's own: drag over it, or click twice
(a word) or three times (the line). Then Ctrl+C copies it, and the menu
searches for it or translates it. Nothing shows that an image is read:
`surf-engine/src/image_text.js` notices the image the pointer rests on, the
browser gets its pixels as Copy Image does, and
[SplashOCR](https://github.com/MVDW-SplashOS/SplashOCR) reads it on this
computer (the program `splash-ocr`; without it images are only images;
`surf-ui/src/image_text.rs`). The image the pointer went to last goes first;
the ones before it stand still, and go on when nothing else is read. A drag
that is faster than that selects as soon as the text is known. Clicks, and drags that do not begin on text, stay the
page's, and a page gets nothing of what an image of another site says until
the user selects it.

Selecting does not wait for the letters. Where there is text is known after
some 60 ms; it can be marked then, and becomes the text once that is read,
also when the button is up already. Once the pointer was on an image, the
others in view are read too, the nearest first, with low priority and not
while saving power: most are read before the pointer gets there. Those the
page would have to load again for it are left out.

Translate in the menu puts the translation in the place of the text, on the
image: line by line, as large as the text was, in its colours, and with what is
behind it (`splash-ocr-client` has the colours from the picture, `lay` in
`image_text.js` does the rest). It stays while the image is there; the menu over
it has "Copy Translation" and "Show Original". The page cannot see any of it.
When it is not clear what language a text is in, or it is the user's own, it
opens as a page that asks.

That page is in the user's runtime folder, and Surf translates it as any other
(`translate/mod.rs`). SplashMedia opens such pages too when it is not sure, and
searches with `surf-browser --search=WORDS`. Tor windows do not translate.

### Devices, task manager, memory saver, reader view

Sites that ask for a USB, serial, HID or Bluetooth device (WebUSB, Web
Serial, WebHID, Web Bluetooth: keyboard configurators, firmware flashers,
microcontroller editors) get Surf's list of the devices Chromium finds, to
pick one or cancel (`devices.rs`). Chromium keeps mice, keyboards and
tablets from sites (HID), as in Chrome.

The task manager (Shift+Esc, or More Tools) lists the browser's processes:
each tab, extension and other site's frame, the GPU and the services, with
their memory (private, from `/proc`) and CPU; End Process stops one (a tab
shows that it crashed, with Reload). Memory saver (Settings → Performance)
puts tabs not shown for a while (1 hour by default) to sleep: Chromium
unloads the page and keeps its history, and showing the tab loads it again.
Tabs playing sound stay awake.

Reader view (the book button in the address bar on articles, or
Ctrl+Alt+R) shows the article alone, with its text size and light, sepia
or dark colours to choose; again shows the page. It finds the article with
Mozilla's Readability, as Firefox does (`reader/`, Apache-2.0).

The media keys and the desktop's media controls (MPRIS) play and pause
what plays, under Surf's name. chrome://flags turns on Chromium's
experiments; its Relaunch restarts Surf.

### Translating pages

A page in a language you do not read gets a translate button in the address
bar ("Translate Page…" in the menu does it for any page). Pages are
translated on this computer, with the engine and models of Firefox, so no
text is sent anywhere; a language is downloaded from Mozilla the first time
(about 25 MB, checked against its checksum, kept in
`$XDG_DATA_HOME/surf-browser/translate`). There are 57 languages, to and from
English; others go by way of English. A language can be translated always,
and the offers can be turned off in Settings. Tor windows do not translate.

`surf-engine/src/translate.rs` runs the engine, a WebAssembly program, in a
hidden browser that stops after three idle minutes. A translated page gets
`translate/page.js`: paragraphs near the screen go first, with links and bold
text as numbered tags; only text changes, so the page keeps working, and what
it adds later is translated too. Frames inside a page are not translated.
`surf-ui/src/translate/` has the button and the downloads.

Password Checkup (the menu in Passwords) finds saved passwords that
leaked in a data breach, that are used on more than one site, or that are
easy to guess, with a button to open each site and change it. Leaks are
looked up in Have I Been Pwned's Pwned Passwords, and only when asked: only
the first 5 characters of each password's SHA-1 go out (k-anonymity), and
the answers are padded.

### Addresses and payment cards

Surf offers to save the address or card a form was sent with, and fills them
in when you click a field (`surf-engine/src/forms.rs`, `surf-ui/src/forms/`;
"Addresses and Cards" in the menu). Fields are recognised by `autocomplete`,
or by their name and label in a few languages; a Dutch or German form with a
field of its own for the house number gets it there. Card numbers are kept in
the keyring (without one in `cards.json`, readable by the user only, which
the question says), only for pages over HTTPS. The security code is never
saved. Never in Tor windows; private windows fill but do not save.

### Tabs, bookmarks, text size

- **Search Tabs** (`Ctrl+Shift+A`, `tab_search.rs`) finds an open tab in any
  window by title or address.
- **All Bookmarks** (`Ctrl+Shift+O`, `bookmarks_manager.rs`) searches and
  edits them, and reads and writes the HTML file every browser knows.
- **Default zoom and text size** are in Settings (`page_look.rs`). Zooming a
  site changes it for that site; `Ctrl+0` goes back to the default. Tor
  windows keep 100 %, as another size would tell them apart.

### Websites as apps

"More Tools", "Install as App…" gives a website its own window and launcher,
with the name and icon of its web app manifest if it has one
(`surf-ui/src/web_apps.rs`; the launcher starts `surf-browser --app=<id>`). It
shares the profile, so you stay signed in. Links to new tabs open in a normal
window, and on another site the title shows which. Removing the launcher, or
"Uninstall" in the app's menu, removes it.

### Casting to a TV

A page's cast button (YouTube's, a video's own) opens Surf's "Cast to a
Device" with the Chromecasts and DIAL TVs on the network, also when one is
busy, with a button to stop it (`surf-engine/src/cast.rs`, `surf-ui/src/cast.rs`).
Chromium finds and drives them. "Cast…" under More Tools does it for any page,
and "Show" chooses what: what the page offers, the tab, or the whole screen
(the desktop asks which). Tor windows never cast.

### Crash reports of the AppImage

On SplashOS the system reports crashes (when that is on in Settings). From
the AppImage, [SplashReport](https://github.com/MVDW-SplashOS/SplashReport)'s
`splash-report app` starts Surf. When Surf crashes it leaves a stack trace
(`crates/surf-browser/src/crash.rs`), and a window shows the whole report and
asks. Only "Send Report" sends it, to diagnostics.splashos.com; account names,
the computer's name, web addresses and network addresses are taken out before
that. A page that crashes only shows its error page. `SPLASH_REPORT=off` in
the environment switches it off.

Chromium's part (`libcef.so`) has no unwind tables, so a trace through it stops
at its first frame.

### Updates of the AppImage

The AppImage looks every ten minutes for a newer one in this repository's release and
says so in a bar; "Install" downloads it, checks its checksum, replaces the
file in place and offers a restart (`surf-ui/src/update.rs`). Settings can
make it install by itself or never look. Main menu → Check for Updates looks
at once, for the filter lists too. Packages are left to the
distribution.

### Importing from another browser

On the first start, Surf welcomes you and offers to bring over what you had
in another browser. Main menu → More Tools → Import Browser Data… does the same at
any time. It finds the profiles of Firefox and LibreWolf, and of Chrome,
Chromium, Brave, Vivaldi, Edge and Opera (including their Flatpak and Snap
installs), and imports:

- bookmarks: the bookmarks toolbar goes to Surf's bar, and every other
  folder becomes a bar folder (Surf's folders are one level deep, so
  nested folders join their top folder); ones Surf already has are skipped;
- history: the last year's visits (up to 100,000), which also fill the new
  tab page's most visited sites;
- site icons of those bookmarks and pages (for sites Surf has none for);
- cookies, so sites keep you signed in. Firefox's are read as they are;
  Chromium browsers encrypt theirs with a password in the desktop's
  keyring (the Secret Service: GNOME Keyring, KeePassXC…), which Surf
  reads (a locked keyring asks to be opened). Cookies of Firefox
  containers stay behind;
- extensions (Chrome-family browsers only), with the usual dialog for each.
  Packaged ones come from the Chrome Web Store when it has them (signed,
  and updated from there); otherwise, as with ungoogled-chromium's or
  sideloaded ones, the other browser's installed copy is added (its key
  keeps its id). Unpacked ones are loaded from their folder, as there.

The other browser's files are only read, from copies, so that browser may
keep running. Outside SplashOS, the last page offers to make Surf the
default browser.

### Deleting the profile

Settings → Profile → Delete Profile… deletes everything Surf keeps about
you: bookmarks, history, cookies and site data, extensions and settings.
Chromium holds its profile while it runs, so Surf restarts and deletes it
before it starts again; then it welcomes you as new. Downloaded files, the
filter lists and the logs stay. (On SplashOS, Surf's settings are a page
of SplashOS Settings, which has no such button yet.)

### Profiles

Profiles keep people (or work and home) apart, as in Chrome: each has its
own bookmarks, history, passwords, addresses and cards, cookies and
sign-ins, extensions and settings. Main menu → Profiles opens a window of a
profile, adds one, or opens a Guest window: a profile that starts empty,
saves no passwords or cards, and is deleted when its windows close. Once
there is more than one, the toolbar shows the window's profile by name,
with the same menu. Manage Profiles renames and deletes them (its
passwords and cards in the keyring go too; close its windows first).

Each profile runs as a Surf process of its own (`--profile=ID`,
`--guest`; application id `com.splashos.Surf.Profile_ID`), as Chromium
opens one profile folder per process. The first profile keeps Surf's
folders as they were; the others live in `profiles/ID` inside them
(`$XDG_DATA_HOME/surf-browser`, `$XDG_CACHE_HOME/surf-browser`), with
their settings in `settings.json` there (Surf's own Settings dialog, also
on SplashOS) and their keyring items marked `surf-profile`. Filter lists,
dangerous site lists, translation models and the GPU's state are shared.
Websites are installed as apps from the first profile only.

Only the user can open Surf's folders (data, cache and logs, mode 0700).
Bookmarks, settings, the lists of profiles, extensions and web apps are JSON
files. One that is damaged is copied to `<name>.damaged` before it is written
again; profiles and Web Store extensions are then found by their folders
(the extensions turned off).

### Extensions

The Chrome Web Store works as in Chrome: "Add to Chrome" downloads the
package, verifies its signature (CRX3; see `surf-extensions`), shows what
the extension may do, and installs it. Adding, removing and switching
extensions on or off takes effect at once (our CEF's `extension_load` and
`extension_unload`, see `engine/README.md`); as in Chrome, a page already open
gets a new extension's scripts when it is reloaded, and an extension that
stops takes its own tabs along. With a CEF that lacks them (Spotify's, the
development tree's) extensions load only at start-up (`--load-extension`) and
a change shows a "Restart" banner. At the next start our CEF does not take
them for newly installed, so they keep their alarms (a missed one goes off
then), registered scripts and rulesets. Installed extensions are in
`$XDG_DATA_HOME/surf-browser/extensions` (`SURF_EXTENSIONS_DIR`), listed in
`registry.json`. An installed copy's manifest loses `use_dynamic_url` (its
per-session resource addresses don't load in CEF's pages, so pictures an
extension puts in a page, like SponsorBlock's player buttons, would break).
Menu → Extensions turns them on and off, removes them, adds
one from the store, or loads an unpacked folder. Store extensions are
checked for updates once a day; an update is used from the next start
(`SURF_NO_EXTENSION_UPDATES` turns this off). The puzzle-piece button lists the
running extensions by what they may do with the page in front, as Chrome does:
Has Access (their host patterns take in the site), Access Requested (they ask
for a page when you use them, `activeTab`) and No Access (`access.rs` in
`surf-extensions`). Sites given to one later (`permissions.request`) count some
seconds after, when Chromium has written them down. Pin one to give it a button
of its own on the toolbar (new ones start unpinned, as in Chrome). In private windows
only those you allow there run; in Tor windows none do.

With SplashOS's CEF build (`engine/patches/splash`) extensions work as in
Chrome:
- **Windows and tabs.** Surf's windows and tabs are Chrome windows
  and tabs to them (`chrome.windows`, tab index, `tabs.create`/`remove`/
  `update`/`move`/`duplicate`/`group`, pinning, `captureVisibleTab`,
  `runtime.openOptionsPage`). Tab groups are Surf's groups (`tabGroups`), and
  `tabs.discard` puts a tab to sleep until it is shown again.
- **Closed tabs.** `sessions` lists and reopens the closed tabs and windows
  of Ctrl+Shift+T.
- **Bookmarks.** `bookmarks` reads and changes Surf's bookmarks. Surf has
  folders one deep and an address once: deeper folders end up next to their
  parent. Chrome's "Other bookmarks" is the folder of that name.
- **New tab page.** An extension's replaces the empty page (not a start page
  you set, and not in private windows).
- **Address bar.** An extension's keyword and a space hand the address bar to
  it (`omnibox`).
- **Sharing and recording.** `desktopCapture` asks what to share: a screen or
  window (the system's picker follows), or a tab. `tabCapture` records the
  tab its button was clicked on.
- **DevTools panels.** The panels and sidebars an extension adds
  (`devtools_page`) are in Surf's DevTools, beside its own. Surf gives them
  `chrome.devtools` itself (`surf-ui/src/devtools/extension_panels.rs`).
- **Popup windows.** `windows.create({type: "popup"})` opens a window with
  only a title.
- **Toolbar buttons.** A button shows the extension's badge, icon and title
  for the tab in front and opens the popup it has now (`action.openPopup`
  too).
- **Context menus.** Items added with `contextMenus` appear in the page's
  right-click menu, under the extension's name when it has several.
- **Keyboard shortcuts.** Manifest `commands` work, `_execute_action`
  included. Change them in Menu → Extensions → ⋮.
- **Private windows and user scripts.** Also in ⋮, both off at first: run in
  private windows (with one background for both, also for extensions that ask
  for a split one), and run user scripts (Tampermonkey and the like need it).
- **Permission requests.** `permissions.request` asks in a dialog.
- **Side panels.** `sidePanel` pages open at the right of the window: from
  the button's right-click menu ("Open Side Panel"), with `sidePanel.open`,
  or on a button click with `openPanelOnActionClick`. A panel opened for one
  tab shows only with that tab.
- **Extensions page.** `chrome://extensions` opens Menu → Extensions.

### Tor windows

As Brave's Private Windows with Tor: Menu → New Tor Window (`Alt+Shift+N`),
or "Open Link in Tor Window", opens a private window whose pages go through
Tor. The browser starts `tor` itself (from PATH; `SURF_TOR` names another)
when the first Tor page needs it. Its state stays in
`$XDG_CACHE_HOME/surf-browser/tor` for faster starts, and it stops when the
last Tor window closes. The blank tab shows the connection's progress, and
pages wait for it. The Tor session is in memory, apart from the private one,
behind tor's SOCKS5 port with remote DNS. WebRTC may only use the proxy,
network prediction is off, and HTTPS-First is always on, except for `.onion`
sites. SplashOS's CEF build (`engine/patches/splash/tor-socks-chromium.patch`)
sends each request's top-frame site as SOCKS credentials to that one port, so
Tor gives every site its own circuit, as Tor Browser and Brave do.
The button next to the padlock shows the page's Tor circuit, as in Tor
Browser: guard, middle relay and exit with their countries (tor's GeoIP,
iso-codes names) and addresses. With Conflux, Tor splits a site's traffic
over two routes to one exit; the view shows the faster one. "New Circuit
for This Site" (`Ctrl+Shift+L`, also in the menu) closes the site's
circuits and reloads it. Menu → New Tor Circuits gets new ones for every
site and reloads the page. As in Brave, this
is not Tor Browser's fingerprinting protection, and the page says so.

History (Ctrl+H) keeps the pages visited outside private windows, with a
search and Clear History (last hour, last day, everything). The address bar
suggests while typing: what Enter does, matching bookmarks and history, and
the search engine's suggestions (a setting; never in private windows). Up and
Down choose; the start of a visited site is completed in place, as in Chrome.

Picture-in-Picture is the browser's own: Chromium's needs browser windows a
windowless CEF lacks, so `requestPictureInPicture()` (from pages or extension
content scripts) opens a popup scripted by the page that shows the video alone
(`captureStream()`), with play/pause, seek, ±10 s, mute and back-to-tab
controls, in a small window; the page stays in its tab
(`surf-engine/src/pip.rs`). Alt+P, a video's right-click menu and the Google
Picture-in-Picture extension's button do it too; that button is greyed out
while the tab has no video.

The store's buttons call Chrome's installer, which shows Chrome's own dialogs
and crashes a windowless browser; `surf-engine/src/store.rs` routes those
calls to Surf instead.

## Getting Surf

- **SplashOS**: it is the system's browser (the `surf_browser` package).
- **Other Linux systems**: the AppImage, `Surf-x86_64.AppImage` on the
  [releases](https://github.com/MVDW-SplashOS/SurfBrowser/releases) page.
  Make it executable and run it. It brings its own GTK, libadwaita and CEF and
  takes glibc from the system (2.41 or newer: Debian 13, Ubuntu 25.04, Fedora
  42 and later). Chromium's sandbox needs unprivileged user namespaces there
  (it cannot carry the setuid helper); where the system forbids them (Ubuntu's
  AppArmor rules, for one) pages run without it and Surf says so on stderr.
  Making the AppImage the default browser points the system at a desktop
  file that starts it: AppImageLauncher's (or Gear Lever's) when there is
  one, else Surf adds `~/.local/share/applications/com.splashos.Surf.desktop`
  with its icon and keeps it pointing at the AppImage. The one inside the
  image only exists while Surf runs, so other apps (and Flatpak apps'
  links, through the portal) could not use it.
  To make one from a checkout, run `packaging/appimage/build-appimage.sh`
  with no arguments: it builds the release binary, downloads SplashOS's CEF
  (the `cef-<version>` release CI packs, once, into `~/.cache/surf-appimage`;
  not `.cef/`, which is Spotify's stock CEF without our patches), and writes
  `Surf-x86_64.AppImage` at the top of the repository (`--help` for the paths it can be given).

Until 0.3.0 Surf was called SplashBrowser (`com.splashos.Browser`). Its
first start moves the old profile, bookmarks, history, cache and settings
(the `splash-browser` folders and the settings file) to Surf's names and
makes Surf the default browser where the old one was; the old browser must
be closed for that, and Surf asks for it when it is not. The engine's own
additions (`engine/patches/splash`, the `cef_splash_*` functions) keep their
names until CEF is built again.

## Layout

```
crates/
  surf-browser/   the binary: startup, single instance, profile paths
  surf-ui/        windows, tabs, address bar (libadwaita); no CEF types
  surf-engine/    WebView widget + CEF runtime: the only crate that touches CEF
  surf-adblock/   content blocking (Brave's adblock-rust), no CEF
  surf-paywall/   paywall bypass: Bypass Paywalls Clean's rules in Rust, no CEF
  surf-cookies/   cookie banners: I Still Don't Care About Cookies' rules in Rust, no CEF
  surf-extensions/ installing Chrome extensions (CRX3, Web Store), no CEF
engine/             Chromium/CEF/ungoogled/Brave version pins, patch-stack tools
spikes/             frozen experiments with results (render, patch-stack,
                    farbling, adblock); the crates grew out of them
```

`surf-engine` exposes a `WebView` widget (properties `uri`, `title`,
`is-loading`, `can-go-back`, `can-go-forward`; signals `new-tab-requested`,
`closed`), plus `Runtime` and `Config`. A Chromium update touches
`surf-engine` and `engine/`, never the UI.

## Building

```sh
cargo build                 # first build fetches CEF into .cef/ (~1.8 GB)
tests/headless.py cargo test --workspace   # (the unit tests need a display; this one is not yours)
tests/e2e/run.py                # the browser itself (see "End-to-end tests")
tests/coverage.sh               # line coverage of both
./target/debug/surf-browser [URL or search ...]
```

Needs GTK ≥ 4.16, libadwaita ≥ 1.6, CMake and a C++ compiler (for CEF's
wrapper library). `libcef.so` is copied next to the binary and found through
its rpath.

### Settings

The browser's settings are a page of SplashOS Settings (Apps → Browser; the
menu's Settings item opens it). `data/settings/com.splashos.Surf.json`
declares them and is installed as
`/usr/share/splashos/settings/com.splashos.Surf.json`. The user's choices
are in `$XDG_CONFIG_HOME/splashos/settings/com.splashos.Surf.json`; the
browser watches that file (`crates/surf-ui/src/prefs.rs`, which takes the
defaults from the same declaration). Today: search engine, start page, and
content blocking. Install `data/com.splashos.Surf.desktop` too: Settings
lists apps by their desktop files.

Not on SplashOS (os-release `ID` is not `splashos`; `SURF_OS=splashos` or
`SURF_OS=other` decides for tests) the menu's Settings item opens the
browser's own dialog (`settings_dialog.rs`). It is built from the same
declaration and writes the same file, plus a Downloads group: where files
go and whether to ask (`LOCAL_DECLARATION` in `prefs.rs`).

HTTPS-First (Always Use Secure Connections, on by default):
http:// addresses load over https:// when the site supports it; else a
page asks before opening the site over http:// (for that site until the
browser closes). Local names and IP addresses are left alone.

### Downloads

Downloads are SplashOS Downloads' job
([SplashDownloads](https://github.com/MVDW-SplashOS/SplashDownloads), the D-Bus
service `com.splashos.Downloads`). Its rules say where a file goes and whether
to ask. The browser downloads the file itself and reports its progress there,
and stops, pauses or resumes it when the user says so there
(`crates/surf-ui/src/downloads.rs`).

A download pauses and resumes (CEF's own pause), and one that fails goes on
from where it stopped (Chromium resumes it with a range request). One cut off
by closing the browser goes on too: Chromium deletes unfinished files at
startup, so the engine keeps a hard link to each (listed in
`Surf Unfinished Downloads` in the profile) and puts it back afterwards;
the rest is fetched with a `Range` request of its own and appended, or
fetched again when the server has a different file
(`crates/surf-engine/src/downloads.rs`).

`Ctrl+S` (menu: Save Page…) asks Downloads what the page can be saved as and
shows the save dialog with that choice: *Video* and *Audio Only* on video
sites (Downloads fetches them with yt-dlp), *Web Page, Single File* (MHTML,
from DevTools' `Page.captureSnapshot`), *Web Page, HTML Only*, or the *File*
when the address is a file. `Ctrl+J` shows the Downloads window.

Torrents and Usenet are Downloads' too: a link to a `magnet:` address opens it in
Downloads' New Download (the engine stops the navigation, see
`set_scheme_handler`), and a `.torrent` or `.nzb` file is fetched into the browser's
cache (with the page's cookies) and opened there the same way.

Not on SplashOS the browser handles downloads itself
(`download_list.rs`): files go to the folder of its Settings (the Downloads
folder by default), its Downloads dialog lists them (`Ctrl+J`) with
progress, Pause/Resume, Cancel, Try Again, Open and Show in Folder, kept in
the browser's database (below). Once something downloads, a toolbar button
shows: a ring around it fills as the running downloads go on, and it drops
down the five newest (by itself when a download starts in that window),
with Show All Downloads and the folder, as in Chrome. Opened by itself it
takes neither clicks nor the keyboard from the page, and goes after 5 s.
Magnet links go to the system's torrent app, and `.torrent` files download
like any other file.

On SplashOS without Downloads running, files go to the Downloads folder
and pages can still be saved, but videos cannot. The save dialog is `GtkFileChooserNative`: the
newer `GtkFileDialog` has no choices.

### The database

History (pages and each visit), the browser's own downloads list and the
sites taken off the new tab page are in one SQLite database,
`$XDG_DATA_HOME/surf-browser/browser.sqlite` (`crates/surf-ui/src/db.rs`;
the schema grows by `PRAGMA user_version` steps). They are written often
or searched; a visit is one row, not the whole file again, and clearing
the last hour forgets only that hour's visits. SQLite is built in
(rusqlite's `bundled`). The JSON files of earlier versions
(`history.json`, `downloads.json`, `new-tab-hidden.json`) are read in at
the first start and kept as `*.json.imported`.

Small documents stay JSON: the bookmarks (`bookmarks.json`, as Chrome
keeps them), the settings (SplashOS Settings' format) and the extension
registry.

### File choosers

Pages' file choosers (`<input type=file>`, with what its `accept` allows as
the filter; folders and Save too) are GTK's file dialog
(`file_chooser.rs`, through the engine's `set_file_chooser`). GTK uses the
desktop portal when there is one, so the desktop's own chooser shows; on
SplashOS the browser also forces that (`GDK_DEBUG=portals`), and SplashOS
points the FileChooser portal at SplashFiles.

### DevTools

DevTools is the browser's own, in GTK and libadwaita
(`surf-ui/src/devtools/`), not Chrome's web front end: docked beside the
page, one per tab, speaking the Chrome DevTools Protocol to it
(`surf-engine/src/devtools.rs`). Frames of other sites and workers, which
Chromium runs apart from the page, have sessions of their own there; the
panels show them with the page's (`page.rs`). F12 or Ctrl+Shift+I opens and closes it
(also Developer Tools in the menu), Ctrl+Shift+J opens the Console,
Ctrl+Shift+C picks an element, and Inspect in the page's menu shows the
element under the pointer.

- Elements: the DOM as a tree, kept current as the page changes; the element
  under the pointer highlighted in the page; a search by text, selector or
  XPath; its matched rules (with their file and line, those of its
  pseudo-elements, and what it inherits), computed style, size, event
  listeners and properties, and what a screen reader says of it. A click on a
  declaration edits it (`styles.rs`), its box switches it off, `+` adds one;
  `:hov` holds the element in a state. Right click: edit it as HTML, copy its
  HTML or a selector for it, scroll to it, pause when it changes, delete it.
- Console: the page's messages (also those from before it opened), errors
  and failed loads, with objects to open; a JavaScript prompt with history
  and the console helpers (`$0` is the selected element). While the page is
  paused, what is typed runs in the call shown in Sources.
  The mouse selects a part of a message, or whole ones when it goes from one
  into others (`console_selection.rs`); Ctrl+A all of them. Right click: copy,
  select all, clear.
- Network: the page's requests from when it opens (reload for all), with
  status, type, size and time, filters, and each one's headers, timing,
  payload, web socket messages and response (images shown, JSON formatted),
  or as a cURL command. Its menu keeps the log over pages, turns the cache
  off, makes the network slow or absent and saves all of it as a HAR file.
- Sources: the page's scripts, with breakpoints (a click on a line's number,
  or Ctrl+B), steps, a pause on uncaught exceptions, and the calls and
  variables where the page is paused. A right click on the number (or
  Ctrl+Alt+B) gives a breakpoint a condition, or has the line write to the
  console instead. Scripts with a source map are shown, and stopped in, as
  they were written (`source_map.rs`); others can be laid out with a
  statement on each line. The page can also pause on requests, events and
  changes to an element (`pauses.rs`). Scripts, style sheets and pages can be
  changed: Ctrl+S gives the page the new text, now and each time it loads
  until DevTools closes (`edits.rs`), and any file can be saved. Chromium's
  debugger runs from when the panel is first looked at until DevTools closes.
- Performance: how busy the page is, how long it took to load, and
  recordings (also of loading the page): a timeline of what each thread did,
  with its pictures, requests and long tasks (`trace.rs`, `timeline.rs`), and
  the time each function takes. They can be saved as a trace.
- Memory: the JavaScript heap (of the page, a frame or a worker), and
  snapshots of it by kind of object, with what grew since the one before, the
  objects of a kind and what keeps each (`heap.rs`); they can be saved.
- Application: local and session storage, cookies, IndexedDB, Cache Storage
  and service workers, to look at, change (the first three) and delete.
- Device: the page at the size of a phone or tablet (or any), with touch and
  what such a device says it is; dark or light, reduced motion, as printed,
  as seen with poor eyesight; a slower processor, another place, time zone
  and language; what is painted and what moves. All of it ends when DevTools
  closes.
- Animations: the animations and transitions that start; all of them slower
  or standing still, or one at any moment of it, again, or with another
  duration and delay.
- Coverage: how much of its scripts and style sheets the page uses, while it
  is used or as it loads; what is not is marked in Sources.
- Audit: how fast the page loads, whether everybody can use it, good practice
  and search engines, with a score for each (`audit.js`), and the issues
  Chromium finds. The speed's scores are figured as Lighthouse does, but
  from this computer and network: they are not Lighthouse's.
- The panels of extensions (React, Vue, …).

### How it looks

Chrome's layout (tabs on top, one address bar with its buttons in it, the main
menu at the end), GNOME's parts and manners
([HIG](https://developer.gnome.org/hig/)). What is alike everywhere:

- Things to manage open as a dialog over the window; Escape closes it, also
  from its search field (`ui::search_entry`). What does not fit in the header
  bar is in one More Options menu.
- Gaps are 6, 12, 18 or 24 px, and 3 between things that belong together
  (a unit test in `ui.rs` finds others): 6 between controls, 12 between the
  parts of a group and around a panel, 24 between groups.
- Dialogs have one of three sizes: `ui::LIST_DIALOG` for a list to look
  through, `ui::FORM_WIDTH` for a few rows (as high as they are), and
  `ui::FOLDERS_DIALOG` for a list beside its folders, which shows one of the
  two at a time in a narrow window.
- Lists are boxed lists, in an `AdwPreferencesPage` or `ui::list_page` (the
  same edges). An empty one shows `ui::empty_page`, a search without results
  `ui::nothing_found`, an empty group `ui::none_row`; in DevTools, where there
  is less room, `nothing` and `no_rows`.
- Popovers of the toolbar are built on `ui::popover_content`, `ui::POPOVER` or
  `ui::LIST_POPOVER` wide; what can be done in them is a `ui::popover_button`,
  which looks like a menu's entry. Buttons in rows are `ui::row_button`
  (flat).
- DevTools has more panels than a view switcher has room for: its tabs are
  icons with tooltips, the open one with its name (`devtools/tabs.rs`).
- Questions are an `AdwAlertDialog`: the button names what it does; one that
  only tells something has Close. Red is only for the button that deletes, not
  for one that asks first. A question a page can bring up while the user types
  (permissions, links for apps) has the harmless answer under Enter.
- Titles, buttons, menu entries, rows and tooltips Have Capitals Like This;
  explanations are sentences. … when it asks for more first. Typographic
  quotes and apostrophes.
- Every banner is in `ui::closable`, which gives it an X; what shows the banner
  keeps it closed, in all windows, until there is something else to say.
- Every action with a key is in `shortcuts.rs` (Ctrl+?), which asks the
  application for the keys.

`tests/e2e/test_design.py` checks what can be checked of this.

### Input methods

Input methods (Chinese, Japanese and Korean IMEs, the compositor's
text-input, GTK's Ctrl+Shift+U and dead keys) work as in Chrome on Linux
(`surf-engine/src/ime.rs`): on only while an editable element has focus, so
page shortcuts stay keys elsewhere; with the password purpose in password
fields; the candidate window at the caret. Keys the input method takes reach
the page as keydown 229 with composition events, like Chrome. Which element
has focus comes from SplashOS's CEF (from `cef-158.0.7.3`); with an older
CEF the input method stays off.

### Drag and drop

Pages take drops as in Chrome (`surf-engine/src/dnd.rs`): files from the
file manager (uploads), links, text and HTML from other apps, read when the
drag enters so the page's `dragover` sees them. What a page drags (a link, an
image, selected text, a `draggable` element) is a real drag with the page's
picture of it, offering the address, text and HTML to other apps; dropped
back into a page it keeps the page's own data (custom `dataTransfer` types,
so sortable lists work). A link dropped where the page does not take it
opens in a new tab, as Chromium does.

### Dialogs and permissions

What pages ask (`prompts.rs`, through the engine's `set_prompts`) shows as in
Chrome: `alert`, `confirm`, `prompt` and "Leave site?" as dialogs over the
tab, headed with the site's name (a background tab's waits until it is in
front); permission requests as a dialog over the tab (like adding an
extension), one at a time, Block or Allow (Escape is "not now"). Chromium keeps the answers
per site; camera, microphone and screen answers it does not keep, so the
browser does (`site_permissions` in the database; a private or Tor window's
until the browser closes). Site Settings (below) lists a site's answers, to
switch them, with Reset Permissions.

Chromium's own questions about files (`page_dialogs.rs` in both crates; from
`cef-158.0.7.20`) show the same way: "Upload 12 files to this site?" after a
folder was chosen, a site that wants to view or edit files in one
(`showDirectoryPicker()`), a folder or file it should not have. "Yes" can be
clicked after half a second and is never the default. An older CEF crashes
over a folder, so there Surf says that it cannot upload one.

A link for another app (`mailto:`, `magnet:`, `steam:`, `roblox-player:`; `app_links.rs`
in both crates) asks "Open Steam?" with the name of the app that has the
`x-scheme-handler`, and "Always allow" per site and kind of link; `mailto:`
opens at once, as in Chrome. A frame of another site is always asked about, a
page that was told no asks again only after a click or key in it, and in a Tor window the
question says that the app goes around Tor. Without an app for it, a dialog
says so.

### Content blocking data

The browser reads `$XDG_DATA_HOME/surf-browser/adblock/` (or the directory in
`SURF_ADBLOCK_DIR`), then `surf-browser/adblock/` in `$XDG_DATA_DIRS`: the
package installs `resources.json` and a copy of the lists in
`/usr/share/surf-browser/adblock/`. A file in the user's folder wins over
the package's file of the same name. Both folders hold:

```
lists/*.txt       filter lists (EasyList, EasyPrivacy, uBO's lists as ubo-*.txt;
                  only ubo-* lists may use trusted scriptlets)
resources.json    scriptlets + redirect resources
```

To make `resources.json` from a uBlock Origin checkout:

```sh
python3 crates/surf-adblock/tools/ubo_resources.py <uBlock> /tmp/ubo-scriptlets.json
cargo run -p surf-adblock --bin surf-adblock-resources -- /tmp/ubo-scriptlets.json <uBlock> resources.json
```

The browser keeps this data fresh itself, at start and then every hour, in
the background, into the user's folder:

- each list in `surf_adblock::update::LISTS` once it is older than its own
  `! Expires:` line says (12 hours for uBO's quick fixes, where YouTube's
  fixes land first; a few days for the others);
- `resources.json` twice a day, from the `adblock-resources` release, which
  the `adblock-resources` workflow rebuilds every six hours from the newest uBlock
  Origin release (lists call scriptlets only new uBO versions have).

The user's own rules (Settings > Apps > Browser > Custom Rules, uBO /
Adblock Plus syntax) are used with the lists, as an untrusted list named
`custom`; changing them rebuilds the filters in the background.
Every line is a rule: a bare address such as `https://www.youtube.com`
blocks everything whose address contains it, the site's own scripts too.

Cosmetic rules may use actions and procedural operators, as in uBO:
`:style(…)`, `:remove()`, `:remove-attr(…)`, `:remove-class(…)`,
`:has-text(…)`, `:upward(…)`, `:matches-attr(…)`, `:matches-css(…)`,
`:matches-path(…)`, `:min-text-length(…)` and `:xpath(…)`. A plain
selector with `:style` goes in the page's style sheet before it paints; the
rest is applied in the page (`cosmetic.js`) and again when it changes.
`cargo run -p surf-adblock --example check_rules -- LIST URL [REQUEST TYPE]…`
shows what the engine makes of a list for a page.

New filters apply at once, to open tabs too (the renderers get them in a
message). A download that fails, or isn't what it should be, leaves the old
copy in place. Main menu → Check for Updates fetches everything at once.
`SURF_NO_LIST_UPDATES` turns off what happens by itself. The package's own
copy is made at the uBlock Origin version in `UBLOCK_VERSION`.

### Site Settings

A button at the end of the address bar opens the page's site's settings:
its tweaks (content blocking, cookie banner blocking and the paywall
bypass, each on or off for that site; the page loads again), its
permissions (each answer it was given, to switch), Reset Permissions, Clear
Cookies and Site Data,
"Report a Broken Site" and the Settings (`shields.rs`). A site's choice holds for its subdomains
and for everything on its pages (frames, requests), and is kept in the
database (`site_shields`); in private and Tor windows it holds until the
browser closes. Its tooltip says so while a tweak is off. A report
opens a new issue on this repository, filled in with the site (the whole
address only if asked), the site's tweaks and the browser's version; the
user reads and sends it, nothing is sent before that. A tweak off in
Settings is off in the menu too.

### Cookie banners

Cookie consent banners are hidden or clicked away with the rules of
[I Still Don't Care About Cookies](https://github.com/OhMyGuus/I-Still-Dont-Care-About-Cookies)
(ISDCAC, GPL-3.0; a fork of I don't care about cookies), on by default
(Settings > Hide Cookie Banners). All of its code is Rust
(`crates/surf-cookies`, used by the engine's `shields.rs` and
`cookie_banners.rs`): consent tools' scripts, stylesheets and XHRs are left
out by address; each page gets ISDCAC's common CSS (and its site's), and
once the document is parsed, in frames too, its handler: the site's (what to
click, or to store or set as a cookie), or the default that finds
"accept"/"close" buttons. The handlers (`run.rs`) work on the page's own
objects through V8; no script goes into the page. Cloudflare's captcha
frames (`challenges.cloudflare.com`) are left alone: it takes a search of
its document for a robot's.

`crates/surf-cookies/isdcac/` is ISDCAC as imported (rules as JSON, the
tables in its page scripts as `handlers.json`, the CSS, licence; the commit
is in `rules.json`). To update (it stops at a rule it does not understand,
and when the scripts' own code, which `run.rs` mirrors, changed):

```sh
python3 -I crates/surf-cookies/tools/import_isdcac.py <I-Still-Dont-Care-About-Cookies> <commit>
```

### Dangerous sites

Before a page opens a site known for phishing or harmful software, Surf
shows a red warning: Close Page (or Go Back), or Visit This Unsafe Site,
which holds for that site until the browser closes (private and Tor windows
ask on their own). Pages that send the browser there are caught too. The
lists are checked on this computer, so no address leaves it: Google's Safe
Browsing needs a Google key and sends address hashes to Google. They are
[malware-filter](https://gitlab.com/malware-filter)'s domain lists (URLhaus
for malware; OpenPhish, PhishTank and PhishStats for phishing), which leave
out popular sites; a listed domain takes its subdomains along. Surf fetches
them into `$XDG_CACHE_HOME/surf-browser/safe-browsing` when they are older
than 12 hours, as often as they change (`SURF_NO_LIST_UPDATES` turns this
off). Settings → Privacy → Warn About Dangerous Sites turns the warnings
off (`surf-engine/src/safe_browsing.rs`).

### Paywalls

News sites' paywalls are bypassed with the rules of
[Bypass Paywalls Clean](https://gitflic.ru/project/magnolia1234/bypass-paywalls-firefox-clean)
(BPC, MIT), on by default for every site BPC knows (Settings > Bypass
Paywalls). BPC is an extension; here its background script is Rust
(`crates/surf-paywall`, used by the engine's `paywall.rs`), as content
blocking is Brave's Rust engine and not uBlock Origin:

- requests: a site's paywall scripts and paywall services (Piano, Poool,
  Zephr, …) are cancelled; sites that let search engines read get
  Googlebot's or Bingbot's user agent and a Google referer; cookies are
  held back where the rule says so; Google AMP pages open the page itself;
- pages whose inline scripts are the paywall get a
  `Content-Security-Policy: script-src *` (a `<meta>` in front of the page,
  as CEF can't change response headers);
- the cookies a site counts articles with go once its page loaded (consent
  cookies stay);
- BPC's page scripts (a fix per site, ~500 KB of JavaScript: they edit the
  page, as uBO's scriptlets do) run when the page loaded, inside a function
  of their own; what they ask the extension for (a fetch, e.g. from
  archive.today, or "this site is part of group X") the browser answers. Its
  fetches carry no cookies, are only made for pages BPC works on and never
  go to this machine or the local network; in Tor windows they go through
  Tor.

`crates/surf-paywall/bpc/` is BPC as imported (rules as JSON, page
scripts, licence), without the publishers' logins BPC has in it (API keys,
app tokens, a client secret): Surf neither ships nor uses those, also not
from BPC's rule updates, so on the few sites that need one their articles
stay locked. To update it, from a BPC source tree:

```sh
python3 -I crates/surf-paywall/tools/import_bpc.py <bypass-paywalls-firefox-clean>
```

The importer stops when the parts of BPC's background script that
`rules.rs` mirrors (which language script a site gets, built-in URL
restrictions) changed. BPC's updated rules (`sites_updated.json`) are fetched
once a day into `$XDG_DATA_HOME/surf-browser/paywall/` (or
`SURF_PAYWALL_DIR`), as BPC does; `SURF_NO_LIST_UPDATES` turns this off.

### Environment

| variable | effect |
|---|---|
| `SURF_PROFILE_DIR` | profile (default `$XDG_DATA_HOME/surf-browser/profile`) |
| `SURF_ADBLOCK_DIR` | filter data (see above) |
| `SURF_PAYWALL_DIR` | BPC's updated rules (see Paywalls) |
| `SURF_SAFE_BROWSING_DIR` | the dangerous site lists (default `$XDG_CACHE_HOME/surf-browser/safe-browsing`) |
| `SURF_MEMORY_SAVER_SECONDS` | Puts hidden tabs to sleep after this many seconds, in place of the setting (0: never) |
| `SURF_EXTENSIONS_DIR` | installed extensions |
| `SURF_FAVICONS_DIR` | site icons for bookmarks (default `$XDG_CACHE_HOME/surf-browser/favicons`) |
| `SURF_BOOKMARKS` | bookmarks file (default `$XDG_DATA_HOME/surf-browser/bookmarks.json`) |
| `SURF_DATABASE` | the browser's database (default `$XDG_DATA_HOME/surf-browser/browser.sqlite`) |
| `SURF_OZONE` | Chromium's Ozone platform, default `wayland` |
| `SURF_CEF_FLAGS` | extra Chromium switches, space-separated |
| `SURF_NO_SANDBOX` | disable Chromium's sandbox (debugging only) |
| `SURF_FRAMES=cpu` / `dmabuf` | CPU frames instead of dmabuf / dmabuf even with software GL or after GPU frames failed |
| `SURF_NO_WELCOME` | no welcome and import dialog on the first start |
| `SURF_TEST_TRANSLATOR` | debug builds: a script in place of the translator (`translate/worker.js`) |
| `SURF_TEST_EVERY` | debug builds: seconds between the checks that come again (filter lists, updates) |
| `SURF_TEST_STOCK_CEF` | debug builds: do without what Surf's own CEF adds |
| `SURF_TEST_NO_FRAMES` | drop frames while GPU frames are tried (tests the fallback) |
| `RUST_LOG` | logging, e.g. `surf_ui=debug`; everything on stderr is also kept in `$XDG_STATE_HOME/surf-browser/surf-browser.log` (the run before as `.old`) |

`surf-browser --sign-in=FILE` is the sign-in window of SplashOS Settings →
Accounts: Google's own page in a profile that is deleted afterwards; YouTube's
cookies (not Google's) go to FILE. `tests/e2e/test_sign_ins.py` tests it with a
stand-in for Google.

`surf-browser --selftest-dmabuf` checks the GPU frame path without CEF.

### End-to-end tests

`tests/e2e/run.py` starts the built browser (`target/debug/surf-browser`) for each test class, in a
virtual display, on a D-Bus session and with a profile of its own: it does not touch your desktop,
profile or keyring. The tests press its buttons through the accessibility bus (AT-SPI), type and
click through X, and look into pages through the DevTools protocol. No test reaches the internet: a
web server in the test answers for every site, as the browser's proxy (`SURF_TEST_CA`, in debug
builds only, makes Surf's own downloads trust its certificate).

```sh
tests/e2e/run.py                # all, a few at a time
tests/e2e/run.py Tabs Find -v   # those with these words in their names
tests/e2e/run.py --cef DIR      # with Surf's own CEF (a release's cef_binary_… unpacked)
tests/coverage.sh --cef DIR --html cov --missing lines.txt
```

They need Xvfb, dbus-run-session, libXtst, openssl, gnome-keyring-daemon, and Python with
GObject introspection (`python3-gi`, `gir1.2-atspi-2.0`). Without `--cef`, those that need Surf's
own CEF are skipped: permission prompts, HTTP sign-in, extensions, Tor, devices, passkeys and the memory saver.
Coverage needs `cargo-llvm-cov` and the `llvm-tools` component.

### Updates

`crate-update.yml` looks for newer crates daily (`tools/crate_update.py`):
the versions Cargo.toml allows, and new major versions of the crates the
manifests name (their newest release on crates.io). It runs clippy and the tests with them, keeps
an issue per kind with what changed and whether the checks pass, and puts
the updated files on the branch `crate-update/compatible` or
`crate-update/breaking` to open a pull request from. Crates pinned with
`=` stay: `cef` comes with the engine (`engine-update.yml`, see
engine/README.md), `adblock` changes its matching between versions.

## Known gaps

- dmabuf (GPU) frames are tested on two real GPUs, a Radeon 890M and an RX 7700S; elsewhere
  only software GL was available (a VM: CPU frames from the start). On a GPU
  whose pages come out empty, no frames arrive while the window is drawn, or
  frames fail to copy (and none ever worked), Surf switches to CPU frames for new pages, shows a
  banner to restart for the open ones, and remembers that for this build of
  Surf (`$XDG_CACHE_HOME/surf-browser/gpu-frames-failed`; a new build tries
  again). With two GPUs the engine draws on one of them
  (`render-node-override`): the one it worked on last
  (`gpu-frames-worked-on`), else the one GTK draws on; when that fails, the
  next start tries the other GPU before CPU frames. When the GPU goes away
  while Surf runs, the pages go on on another one (`cards.rs`, looked at every
  2 seconds; tried by saying that a card is gone, not with one that was). If
  GTK's own GPU goes, the window itself cannot be drawn.
- Chromium drops frames in buffers with more planes than the picture has, as
  AMD's compressed ones for screens: Surf sets `AMD_DEBUG=nodisplaydcc`
  (`cards::plain_buffers`). Other drivers with such buffers would end up on
  CPU frames.
- GTK can crash while Surf closes when something reads the screen: it answers
  a question about a widget that has just gone (seen with GTK 4.18 in about
  one of 40 test runs under load; the pages and the session are saved by then).
- Importing brings bookmarks, history, site icons, cookies, extensions and
  (from Chromium browsers) passwords; not open tabs. Firefox's passwords
  come over as the CSV file it exports (Passwords, the folder button).
  Chromium cookies and passwords need the
  Secret Service: with KWallet (KDE's default for Chrome) they cannot be
  decrypted, and the import says how many stayed behind.
- Extensions: with SplashOS's CEF they work as listed under Extensions.
  Still missing there: `tabs.detectLanguage` reads the page's `lang`
  attribute (CEF has no language detection), `tabs.highlight` selects one
  tab, `identity.getAuthToken` needs Chrome's Google sign-in
  (`launchWebAuthFlow` works), and extensions cannot open private windows.
  With a stock CEF (Spotify's, the development tree's) CEF pages are not
  Chrome tabs: extensions see no windows, their tabs have no index, and
  context menus, shortcuts, permission requests and side panels don't work.
- Profiles: Tor windows of two profiles at once share one Tor (its folder
  is the user's): the second profile's cannot start theirs while the first
  runs. Websites install as apps from the first profile only.
- Casting is tested with emulated TVs only.
- Google Password Manager's passkeys need Chrome's Google sign-in.
- Video decoding on the GPU (VA-API) is Chromium's, built in and on by default;
  it needs GPU frames, `libva` and the GPU's driver with the codecs. Not tested
  yet: no machine so far had all of it. On NVIDIA it is off, as in Chromium
  (feature `VaapiOnNvidiaGPUs`).
- Screen readers: tested with Orca 48 by its speech log (reading, headings,
  links, fields, live messages, switching tabs), not yet by someone who uses
  one every day.
- Dangerous site warnings know the sites on malware-filter's lists only
  (tens of thousands; Google's lists are larger and also cover single pages
  of otherwise good sites). Downloads are not scanned.
- Protected video (Widevine): Chromium downloads the module into the
  profile itself (it may not be shipped), about a minute after the first
  start. On Linux it is loaded only at start-up, so a banner asks for a
  restart when it arrives. Software Widevine only (L3): no HDCP, which
  Chromium does not implement on desktop Linux, so services cap the
  resolution (as in Chrome on Linux). Most services also need H.264 and AAC,
  which Spotify's CEF builds leave out: SplashOS's cef package is our own
  build with them (release `cef-158.0.7.25`, arguments in its notes). The
  development tree (`.cef/`, from cef-dll-sys) still gets Spotify's; unpack
  ours over it to test protected video.
- DevTools: a script that is changed runs once the page loads again
  (Chromium no longer changes one that runs), and one the page names by its
  hash (`integrity`) is refused when changed. Files as they were written
  (from a source map) can be read, not changed.
- Content blocking: uBO's isolated-world scriptlets run in the page's world
  (see `spikes/adblock`); procedural filters work in the page itself, so
  `:remove-attr` and the like are applied just after the page changes, not
  before.

## License

GPL-3.0-or-later. `crates/surf-paywall/bpc/` is Bypass Paywalls Clean
(MIT, magnolia1234), with its DOMPurify (Apache-2.0 / MPL-2.0); their licence
is in that folder. `crates/surf-cookies/isdcac/` is I Still Don't Care
About Cookies (GPL-3.0, OhMyGuus and contributors).
`crates/surf-engine/translate/` has Mozilla's translation engine (MPL-2.0).
