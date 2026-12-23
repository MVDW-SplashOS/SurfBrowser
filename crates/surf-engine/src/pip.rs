//! Picture-in-Picture.
//!
//! Chromium's own Picture-in-Picture needs browser windows a windowless CEF
//! does not have: `requestPictureInPicture()` fails with "not available". So
//! the page's API is replaced. A request opens a popup (`window.open`, named
//! `surf-pip:<width>x<height>`) and fills it with the video alone and its
//! controls: the frames come from `video.captureStream()` (a canvas copy
//! when that is refused), so the popup shows the same playback while the
//! page stays as it is in its tab. The browser hosts the popup in a small
//! window of its own (`picture-in-picture-window` signal).
//!
//! Script in the page tells the browser what happens (`report`): "video" (a
//! video loaded: the toolbar button lights up), "enter", "exit" and "back"
//! (the user wants the tab). Closing the window pauses the video, as in
//! Chrome; "back to tab" and `exitPictureInPicture()` do not.
//!
//! Extension content scripts get the replacement too (the Google
//! Picture-in-Picture extension calls the API from one). The DOM is what
//! worlds share, so the chosen video carries a `data-surf-pip` marker.

use cef::*;

use crate::webview::WebView;

const REPORT: &str = "surf-pip";

/// Prefix of the popup's window name, which carries the video's size.
pub(crate) const WINDOW_NAME: &str = "surf-pip:";

/// Installs the API replacement.
const PIP_JS: &str = r#"(function (report) {
  const MARK = 'data-surf-pip';
  let state = null;
  let sawVideo = false;
  document.addEventListener('loadedmetadata', e => {
    if (!sawVideo && e.target instanceof HTMLVideoElement) { sawVideo = true; report('video'); }
  }, true);
  // (a page that was left can be kept, to go back to)
  addEventListener('pageshow', () => { if (sawVideo) report('video'); });
  const marked = () => document.querySelector('video[' + MARK + ']');
  const NS = 'http://www.w3.org/2000/svg';
  const PATHS = {
    play: 'M8 5v14l11-7z',
    pause: 'M6 19h4V5H6v14zm8-14v14h4V5h-4z',
    replay: 'M12 5V1L7 6l5 5V7c3.31 0 6 2.69 6 6s-2.69 6-6 6-6-2.69-6-6H4c0 4.42 3.58 8 8 8s8-3.58 8-8-3.58-8-8-8z',
    volume: 'M3 9v6h4l5 5V4L7 9H3zm13.5 3c0-1.77-1.02-3.29-2.5-4.03v8.05c1.48-.73 2.5-2.25 2.5-4.02zM14 3.23v2.06c2.89.86 5 3.54 5 6.71s-2.11 5.85-5 6.71v2.06c4.01-.91 7-4.49 7-8.77s-2.99-7.86-7-8.77z',
    muted: 'M16.5 12c0-1.77-1.02-3.29-2.5-4.03v2.21l2.45 2.45c.03-.2.05-.41.05-.63zm2.5 0c0 .94-.2 1.82-.54 2.64l1.51 1.51C20.63 14.91 21 13.5 21 12c0-4.28-2.99-7.86-7-8.77v2.06c2.89.86 5 3.54 5 6.71zM4.27 3L3 4.27 7.73 9H3v6h4l5 5v-6.73l4.25 4.25c-.67.52-1.42.93-2.25 1.18v2.06c1.38-.31 2.63-.95 3.69-1.81L19.73 21 21 19.73l-9-9L4.27 3zM12 4L9.91 6.09 12 8.18V4z',
    back: 'M19 11h-8v6h8v-6zm4 8V4.98C23 3.88 22.1 3 21 3H3c-1.1 0-2 .88-2 1.98V19c0 1.1.9 2 2 2h18c1.1 0 2-.9 2-2zm-2 .02H3V4.97h18v14.05z',
  };
  const time = s => {
    if (!isFinite(s)) return '';
    s = Math.floor(s);
    const h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60, x = String(s % 60).padStart(2, '0');
    return h ? h + ':' + String(m).padStart(2, '0') + ':' + x : m + ':' + x;
  };

  function finish(how) {
    const st = state;
    if (!st) return;
    state = null;
    st.abort.abort();
    clearInterval(st.poll);
    // closed by its window's close button: pause, as Chrome does; an exit
    // asked for by script or "back to tab" keeps playing
    const asked = st.video.getAttribute(MARK) === 'exit';
    if (how === 'closed' && !asked) st.video.pause();
    if (st.stream) for (const t of st.stream.getTracks()) t.stop();
    try { if (!st.win.closed) st.win.close(); } catch (e) {}
    st.video.removeAttribute(MARK);
    st.video.dispatchEvent(new Event('leavepictureinpicture', { bubbles: true }));
    report('exit');
  }

  function open(video) {
    const old = marked();
    if (old && old !== video) old.setAttribute(MARK, 'exit');
    finish('replaced');
    const vw = video.videoWidth || 16, vh = video.videoHeight || 9;
    let win = null;
    try { win = window.open('', 'surf-pip:' + vw + 'x' + vh, 'popup'); } catch (e) {}
    if (!win) throw new DOMException('Picture-in-Picture is not available', 'NotAllowedError');
    const d = win.document;
    const abort = new AbortController();
    const on = (target, type, f) => target.addEventListener(type, f, { signal: abort.signal });
    const el = (tag, style, parent) => {
      const e = d.createElement(tag);
      Object.assign(e.style, style || {});
      (parent || d.body).appendChild(e);
      return e;
    };
    const icon = (button, name, size) => {
      while (button.firstChild) button.firstChild.remove();
      const svg = d.createElementNS(NS, 'svg');
      svg.setAttribute('viewBox', '0 0 24 24');
      svg.setAttribute('width', size || 24);
      svg.setAttribute('height', size || 24);
      const path = d.createElementNS(NS, 'path');
      path.setAttribute('d', PATHS[name]);
      path.setAttribute('fill', '#fff');
      svg.appendChild(path);
      button.appendChild(svg);
    };
    const button = (parent, name, title, size, style) => {
      const b = el('button', Object.assign({ background: 'none', border: '0', padding: '6px', margin: '0', cursor: 'pointer',
        borderRadius: '50%', display: 'flex', lineHeight: '0', filter: 'drop-shadow(0 0 2px #000)' }, style || {}), parent);
      b.title = title;
      icon(b, name, size);
      return b;
    };
    d.title = document.title || 'Picture-in-Picture';
    Object.assign(d.documentElement.style, { height: '100%', background: '#000' });
    Object.assign(d.body.style, { margin: '0', height: '100%', overflow: 'hidden', background: '#000', color: '#fff',
      font: '13px system-ui, sans-serif', userSelect: 'none', cursor: 'default' });
    const fill = { position: 'absolute', left: '0', top: '0', width: '100%', height: '100%', objectFit: 'contain' };

    // the picture
    let stream = null, screen;
    try { stream = video.captureStream(); } catch (e) {}
    if (stream) {
      screen = el('video', fill);
      screen.muted = true;
      screen.srcObject = stream;
      screen.play().catch(() => {});
    } else {
      // refused (a video from another origin): copy frames instead
      screen = el('canvas', fill);
      const ctx = screen.getContext('2d');
      const draw = () => {
        if (win.closed) return;
        if (video.videoWidth && (screen.width !== video.videoWidth || screen.height !== video.videoHeight)) {
          screen.width = video.videoWidth;
          screen.height = video.videoHeight;
        }
        try { ctx.drawImage(video, 0, 0, screen.width, screen.height); } catch (e) {}
        win.requestAnimationFrame(draw);
      };
      win.requestAnimationFrame(draw);
    }

    // the controls, shown while the pointer moves or the video is paused
    const shade = { position: 'absolute', left: '0', right: '0', display: 'flex', alignItems: 'center', gap: '4px',
      padding: '6px 10px', transition: 'opacity .2s', opacity: '0' };
    const top = el('div', Object.assign({}, shade, { top: '0', justifyContent: 'flex-start',
      background: 'linear-gradient(rgba(0,0,0,.55), transparent)' }));
    const middle = el('div', Object.assign({}, shade, { top: '50%', transform: 'translateY(-50%)', justifyContent: 'center',
      gap: '18px', pointerEvents: 'none' }));
    const bottom = el('div', Object.assign({}, shade, { bottom: '0', background: 'linear-gradient(transparent, rgba(0,0,0,.65))' }));
    const back = button(top, 'back', 'Back to tab', 22);
    const replay = button(middle, 'replay', 'Back 10 seconds', 30, { pointerEvents: 'auto' });
    const play = button(middle, 'pause', 'Pause', 44, { pointerEvents: 'auto', background: 'rgba(0,0,0,.35)', padding: '10px' });
    const forward = button(middle, 'replay', 'Forward 10 seconds', 30, { pointerEvents: 'auto', transform: 'scaleX(-1)' });
    const clock = el('span', { minWidth: '84px', fontVariantNumeric: 'tabular-nums', textShadow: '0 0 2px #000' }, bottom);
    const seek = el('input', { flex: '1', accentColor: '#fff', cursor: 'pointer' }, bottom);
    seek.type = 'range';
    seek.min = 0;
    seek.max = 1000;
    seek.title = 'Seek';
    const mute = button(bottom, 'volume', 'Mute', 22);

    const bars = [top, middle, bottom];
    let hideTimer = 0;
    const hide = () => { if (!video.paused) for (const s of bars) s.style.opacity = '0'; };
    const show = () => {
      for (const s of bars) s.style.opacity = '1';
      clearTimeout(hideTimer);
      hideTimer = setTimeout(hide, 2500);
    };
    let seeking = false;
    const update = () => {
      icon(play, video.paused ? 'play' : 'pause', 44);
      play.title = video.paused ? 'Play' : 'Pause';
      icon(mute, video.muted || video.volume === 0 ? 'muted' : 'volume', 22);
      mute.title = video.muted ? 'Unmute' : 'Mute';
      const live = !isFinite(video.duration);
      seek.style.visibility = replay.style.visibility = forward.style.visibility = live ? 'hidden' : 'visible';
      if (!seeking && !live) seek.value = video.duration ? Math.round(video.currentTime / video.duration * 1000) : 0;
      clock.textContent = live ? 'Live' : time(video.currentTime) + ' / ' + time(video.duration);
      if (video.paused) show();
    };
    const toggle = () => { video.paused ? video.play() : video.pause(); };
    for (const e of ['play', 'pause', 'timeupdate', 'durationchange', 'volumechange', 'ended', 'seeked']) on(video, e, update);
    on(d, 'mousemove', show);
    on(d.documentElement, 'mouseleave', hide);
    on(play, 'click', toggle);
    on(screen, 'click', toggle);
    on(replay, 'click', () => { video.currentTime = Math.max(0, video.currentTime - 10); });
    on(forward, 'click', () => { video.currentTime = Math.min(video.duration, video.currentTime + 10); });
    on(mute, 'click', () => { video.muted = !video.muted; if (!video.muted && video.volume === 0) video.volume = 1; });
    on(seek, 'input', () => { seeking = true; clock.textContent = time(seek.value / 1000 * video.duration) + ' / ' + time(video.duration); });
    on(seek, 'change', () => { seeking = false; video.currentTime = seek.value / 1000 * video.duration; });
    on(back, 'click', () => {
      video.setAttribute(MARK, 'exit');
      report('back');
      finish('back');
    });
    on(d, 'keydown', e => {
      if (e.key === ' ' || e.key === 'k') { toggle(); e.preventDefault(); }
      else if (e.key === 'ArrowLeft') video.currentTime = Math.max(0, video.currentTime - 5);
      else if (e.key === 'ArrowRight') video.currentTime = Math.min(video.duration, video.currentTime + 5);
      else if (e.key === 'm') video.muted = !video.muted;
    });
    update();
    show();

    // what the page gets: a PictureInPictureWindow
    const pw = new EventTarget();
    // (the window gets its size from the browser a moment later)
    const size = () => win.closed ? [0, 0] : win.innerWidth > 1 ? [win.innerWidth, win.innerHeight] : [480, Math.round(480 * vh / vw)];
    Object.defineProperty(pw, 'width', { get: () => size()[0] });
    Object.defineProperty(pw, 'height', { get: () => size()[1] });
    pw.onresize = null;
    on(win, 'resize', () => {
      const ev = new Event('resize');
      pw.dispatchEvent(ev);
      if (typeof pw.onresize === 'function') pw.onresize(ev);
    });
    const poll = setInterval(() => { if (win.closed) finish('closed'); }, 250);
    state = { video, win, abort, poll, stream };
    video.setAttribute(MARK, '');
    report('enter');
    setTimeout(() => video.dispatchEvent(Object.assign(new Event('enterpictureinpicture', { bubbles: true }), { pictureInPictureWindow: pw })), 0);
    return pw;
  }

  HTMLVideoElement.prototype.requestPictureInPicture = function () {
    if (this.readyState === 0) return Promise.reject(new DOMException('No video data yet', 'InvalidStateError'));
    try { return Promise.resolve(open(this)); } catch (e) { return Promise.reject(e); }
  };
  Object.defineProperty(Document.prototype, 'pictureInPictureElement', { configurable: true, get: marked });
  Object.defineProperty(Document.prototype, 'pictureInPictureEnabled', { configurable: true, get: () => true });
  Document.prototype.exitPictureInPicture = function () {
    const v = marked();
    if (!v) return Promise.reject(new DOMException('Not in Picture-in-Picture', 'InvalidStateError'));
    v.setAttribute(MARK, 'exit');
    if (state) finish('exit');
    else report('exit'); // another world's: the browser closes the window
    return Promise.resolve();
  };
})"#;

/// Toggles Picture-in-Picture in a frame: leaves it, or starts it for the
/// video with source `SRC` (or, without one, the largest that has data).
const TOGGLE_JS: &str = r#"(() => {
  if (document.pictureInPictureElement) { document.exitPictureInPicture(); return; }
  const src = SRC;
  const videos = [...document.querySelectorAll('video')].filter(v => v.readyState > 0);
  const area = v => v.offsetWidth * v.offsetHeight;
  const v = src ? videos.find(v => v.currentSrc === src) : videos.sort((a, b) => area(b) - area(a))[0];
  if (v) v.requestPictureInPicture();
})()"#;

pub(crate) fn toggle_js(source: Option<&str>) -> String {
    TOGGLE_JS.replace("SRC", &serde_json::to_string(&source.unwrap_or_default()).unwrap_or_default())
}

/// Renderer: every web page gets the replacement.
pub(crate) fn on_context_created(frame: &mut Frame, context: &mut V8Context) {
    let url = CefString::from(&frame.url()).to_string();
    if !(url.starts_with("http") || url.starts_with("file:")) {
        return;
    }
    let mut handler = Report::new(frame.clone());
    let Some(report) = v8_value_create_function(Some(&"report".into()), Some(&mut handler)) else { return };
    let (mut install, mut exception) = (None, None);
    context.eval(Some(&PIP_JS.into()), Some(&"surf-pip".into()), 1, Some(&mut install), Some(&mut exception));
    if let Some(install) = install {
        install.execute_function(None, Some(&[Some(report)]));
    }
}

/// Renderer: the document went away; its videos with it.
pub(crate) fn on_context_released(frame: &Frame) {
    send(frame, "gone");
}

fn send(frame: &Frame, what: &str) {
    let Some(mut message) = process_message_create(Some(&REPORT.into())) else { return };
    if let Some(args) = message.argument_list() {
        args.set_string(0, Some(&what.into()));
    }
    frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
}

wrap_v8_handler! {
    struct Report {
        frame: Frame,
    }

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            _retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> ::std::os::raw::c_int {
            let what = arguments
                .and_then(|a| a.first()?.as_ref().map(|v| CefString::from(&v.string_value()).to_string()))
                .unwrap_or_default();
            if matches!(what.as_str(), "video" | "enter" | "exit" | "back") {
                send(&self.frame, &what);
            }
            1
        }
    }
}

/// Browser: a frame's report. True when the message was one.
pub(crate) fn on_browser_message(view: Option<WebView>, frame: Option<&Frame>, message: &ProcessMessage) -> bool {
    if CefString::from(&message.name()).to_string() != REPORT {
        return false;
    }
    let (Some(view), Some(frame), Some(args)) = (view, frame, message.argument_list()) else { return true };
    view.pip_report(frame.clone(), &CefString::from(&args.string(0)).to_string());
    true
}

/// The video size a popup's window name carries.
pub(crate) fn window_size(name: &str) -> Option<(i32, i32)> {
    let (w, h) = name.strip_prefix(WINDOW_NAME)?.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

#[cfg(test)]
mod tests {
    #[test]
    fn window_size() {
        assert_eq!(super::window_size("surf-pip:1920x1080"), Some((1920, 1080)));
        assert_eq!(super::window_size("other"), None);
    }
}
