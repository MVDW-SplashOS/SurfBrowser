//! What a recording of a page says (Chromium's trace events): what its main
//! thread did when, one call within another, with the JavaScript that was
//! sampled meanwhile; its requests; and the moments that matter.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Value, json};

/// The categories of events that are recorded.
pub(super) const CATEGORIES: [&str; 9] = [
    "devtools.timeline",
    "disabled-by-default-devtools.timeline",
    "disabled-by-default-v8.cpu_profiler",
    "disabled-by-default-v8.compile",
    "disabled-by-default-devtools.screenshot",
    "v8.execute",
    "blink.user_timing",
    "loading",
    "v8",
];

/// Longer than that a page does not answer the user.
pub(super) const LONG: f64 = 50.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Kind {
    Script,
    Layout,
    Paint,
    Load,
    Other,
}

pub(super) const KINDS: [(Kind, &str); 5] = [
    (Kind::Script, "Scripts"),
    (Kind::Layout, "Styles and Layout"),
    (Kind::Paint, "Painting"),
    (Kind::Load, "Loading"),
    (Kind::Other, "Other"),
];

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Call {
    pub name: String,
    pub kind: Kind,
    /// Milliseconds since the recording began.
    pub start: f64,
    pub length: f64,
    /// Its time without that of the calls in it.
    pub own: f64,
    pub depth: usize,
    /// Its script: URL, line and column.
    pub place: Option<(String, u32, u32)>,
}

#[derive(Debug, Default)]
pub(super) struct Track {
    pub name: String,
    /// In order; those that contain others before them.
    pub calls: Vec<Call>,
}

#[derive(Debug, PartialEq)]
pub(super) struct Request {
    pub url: String,
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Default)]
pub(super) struct Timeline {
    pub length: f64,
    /// The page's main thread first.
    pub tracks: Vec<Track>,
    pub requests: Vec<Request>,
    /// Moments: when, and what.
    pub marks: Vec<(f64, String)>,
    /// Pictures of the page: when, and a JPEG in base64.
    pub pictures: Vec<(f64, String)>,
    /// The samples of the main thread, as the profiler has them.
    pub profile: Value,
}

/// What an event is called, for those that are shown.
fn title(name: &str) -> Option<(&'static str, Kind)> {
    use Kind::*;
    Some(match name {
        "RunTask" | "ThreadControllerImpl::RunTask" => ("Task", Other),
        "EvaluateScript" => ("Run Script", Script),
        "v8.evaluateModule" => ("Run Module", Script),
        "v8.compile" | "v8.compileModule" => ("Compile Script", Script),
        "FunctionCall" => ("Function Call", Script),
        "TimerFire" => ("Timer", Script),
        "EventDispatch" => ("Event", Script),
        "FireAnimationFrame" => ("Animation Frame", Script),
        "FireIdleCallback" => ("Idle Callback", Script),
        "RunMicrotasks" => ("Promises", Script),
        "XHRReadyStateChange" | "XHRLoad" => ("Request Answered", Script),
        "MinorGC" | "MajorGC" | "V8.GCScavenger" | "V8.GCFinalizeMC" | "V8.GCIncrementalMarking" => {
            ("Collect Garbage", Script)
        }
        "ParseHTML" => ("Parse HTML", Load),
        "ParseAuthorStyleSheet" => ("Parse Styles", Load),
        "UpdateLayoutTree" => ("Update Styles", Layout),
        "Layout" => ("Layout", Layout),
        "HitTest" => ("Find Element at a Point", Layout),
        "PrePaint" => ("Prepare Painting", Layout),
        "IntersectionObserverController::computeIntersections" => ("Find What Is in View", Layout),
        "Paint" => ("Paint", Paint),
        "Layerize" => ("Make Layers", Paint),
        "Commit" => ("Hand to the Compositor", Paint),
        "RasterTask" => ("Draw", Paint),
        "Decode Image" | "ImageDecodeTask" => ("Decode Image", Paint),
        _ => return None,
    })
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}

fn number(v: &Value, key: &str) -> f64 {
    v[key].as_f64().unwrap_or(0.0)
}

/// Where code is, by lines that count from `from`: 1 in events, 0 in samples.
fn place(data: &Value, from: f64) -> Option<(String, u32, u32)> {
    let url = Some(text(data, "url")).filter(|u| !u.is_empty())?;
    let of = |key: &str| (number(data, key) - from).max(0.0) as u32;
    Some((url.to_string(), of("lineNumber"), of("columnNumber")))
}

/// Puts calls into each other by their times: gives each its depth and its
/// own time. One that ends after the one it began in is cut there (samples
/// come only now and then).
fn nest(calls: &mut [Call]) {
    calls.sort_by(|a, b| a.start.total_cmp(&b.start).then(b.length.total_cmp(&a.length)));
    let mut open: Vec<usize> = Vec::new();
    for at in 0..calls.len() {
        let start = calls[at].start;
        while open.last().is_some_and(|o| calls[*o].start + calls[*o].length <= start) {
            open.pop();
        }
        if let Some(&by) = open.last() {
            let end = calls[by].start + calls[by].length;
            calls[at].length = calls[at].length.min(end - start);
            let length = calls[at].length;
            calls[by].own -= length;
        }
        calls[at].depth = open.len();
        calls[at].own = calls[at].length;
        open.push(at);
    }
    calls.iter_mut().for_each(|c| c.own = c.own.max(0.0));
}

type Thread = (i64, i64);

/// The samples of a thread, as `Profiler.stop` gives them, with the time of
/// the first.
#[derive(Default)]
struct Samples {
    thread: Thread,
    start: f64,
    /// id → parent, and what runs there.
    nodes: BTreeMap<i64, (i64, Value)>,
    samples: Vec<i64>,
    deltas: Vec<f64>,
}

impl Samples {
    fn add(&mut self, data: &Value) {
        for node in data["cpuProfile"]["nodes"].as_array().into_iter().flatten() {
            let id = node["id"].as_i64().unwrap_or(0);
            self.nodes.insert(id, (node["parent"].as_i64().unwrap_or(0), node["callFrame"].clone()));
        }
        let samples = data["cpuProfile"]["samples"].as_array().into_iter().flatten();
        self.samples.extend(samples.filter_map(Value::as_i64));
        self.deltas.extend(data["timeDeltas"].as_array().into_iter().flatten().filter_map(Value::as_f64));
    }

    fn profile(&self) -> Value {
        let mut children: HashMap<i64, Vec<i64>> = HashMap::new();
        for (id, (parent, _)) in &self.nodes {
            children.entry(*parent).or_default().push(*id);
        }
        let node = |(id, (_, frame)): (&i64, &(i64, Value))| json!({ "id": id, "callFrame": frame, "children": children.get(id).cloned().unwrap_or_default() });
        let nodes: Vec<Value> = self.nodes.iter().map(node).collect();
        json!({ "nodes": nodes, "samples": self.samples, "timeDeltas": self.deltas })
    }

    /// The functions a sample was in, the outermost first.
    fn stack(&self, mut at: i64) -> Vec<i64> {
        let mut stack = Vec::new();
        while let Some((parent, frame)) = self.nodes.get(&at) {
            // ("(root)", "(program)", "(idle)", …)
            if !text(frame, "functionName").starts_with('(') {
                stack.push(at);
            }
            if stack.len() > 500 || *parent == at {
                break;
            }
            at = *parent;
        }
        stack.reverse();
        stack
    }

    /// The functions as calls, while `scripts` ran (from, to; in order).
    fn calls(&self, base: f64, scripts: &[(f64, f64)]) -> Vec<Call> {
        let mut done = Vec::new();
        // open: the function and when it began
        let mut open: Vec<(i64, f64)> = Vec::new();
        let mut time = (self.start - base) / 1000.0;
        let (mut within, mut last) = (usize::MAX, time);
        let close = |open: &mut Vec<(i64, f64)>, keep: usize, end: f64, done: &mut Vec<Call>| {
            for (id, start) in open.drain(keep.min(open.len())..) {
                let frame = &self.nodes[&id].1;
                let name = match text(frame, "functionName") {
                    "" => "(anonymous)",
                    name => name,
                };
                let (length, place) = ((end - start).max(0.0), place(frame, 0.0));
                done.push(Call { name: name.into(), kind: Kind::Script, start, length, own: 0.0, depth: 0, place });
            }
        };
        for (sample, delta) in self.samples.iter().zip(&self.deltas) {
            time += delta / 1000.0;
            let at = scripts.partition_point(|(from, _)| *from <= time).wrapping_sub(1);
            let there = scripts.get(at).filter(|(_, to)| time < *to);
            if at != within || there.is_none() {
                // (not further than what ran them)
                let end = scripts.get(within).map_or(last, |(_, to)| to.min(time));
                close(&mut open, 0, end, &mut done);
                within = if there.is_some() { at } else { usize::MAX };
            }
            last = time;
            if there.is_none() {
                continue;
            }
            let stack = self.stack(*sample);
            let same = open.iter().zip(&stack).take_while(|((a, _), b)| a == *b).count();
            close(&mut open, same, time, &mut done);
            open.extend(stack[same..].iter().map(|id| (*id, time)));
        }
        let end = scripts.get(within).map_or(last, |(_, to)| *to);
        close(&mut open, 0, end, &mut done);
        done
    }
}

/// Reads a recording.
pub(super) fn read(events: &[Value]) -> Timeline {
    let mut names: HashMap<Thread, &str> = HashMap::new();
    // the processes the page was in (one that goes elsewhere may change)
    let (mut own, mut others): (Vec<i64>, Vec<(i64, String)>) = Default::default();
    for e in events {
        let data = &e["args"]["data"];
        match text(e, "name") {
            "thread_name" => {
                names.insert(thread(e), text(&e["args"], "name"));
            }
            "TracingStartedInBrowser" => {
                for f in data["frames"].as_array().into_iter().flatten() {
                    add_frame(f, &mut own, &mut others);
                }
            }
            "FrameCommittedInBrowser" => add_frame(data, &mut own, &mut others),
            _ => {}
        }
    }
    let shown = |t: Thread| {
        let main = names.get(&t).is_some_and(|n| n.starts_with("CrRendererMain"));
        match main {
            true if own.contains(&t.0) => Some((0, "Main".to_string())),
            true => others.iter().find(|(pid, _)| *pid == t.0).map(|(_, name)| (1, format!("Frame: {name}"))),
            false if names.get(&t).is_some_and(|n| n.starts_with("DedicatedWorker")) && own.contains(&t.0) => {
                Some((2, "Worker".to_string()))
            }
            false => None,
        }
    };
    let timed = events.iter().filter(|e| e["ph"] != "M" && number(e, "ts") > 0.0);
    let base = timed.clone().filter(|e| e["name"] == "TracingStartedInBrowser").map(|e| number(e, "ts")).next();
    let base = base.or_else(|| timed.clone().map(|e| number(e, "ts")).min_by(f64::total_cmp)).unwrap_or(0.0);
    let at = |ts: f64| (ts - base) / 1000.0;

    let mut line = Timeline::default();
    let mut calls: BTreeMap<(u8, Thread), (String, Vec<Call>)> = BTreeMap::new();
    let mut begun: HashMap<(Thread, &str), Vec<&Value>> = HashMap::new();
    let mut samples: HashMap<(i64, String), Samples> = HashMap::new();
    let mut requests: HashMap<&str, usize> = HashMap::new();
    for e in timed {
        let (name, t, ts) = (text(e, "name"), thread(e), number(e, "ts"));
        let data = &e["args"]["data"];
        line.length = line.length.max(at(ts + number(e, "dur")));
        let key = || (t.0, e["id"].as_str().unwrap_or("").to_string());
        match name {
            "Profile" => {
                let s = samples.entry(key()).or_default();
                (s.thread, s.start) = (t, number(data, "startTime"));
            }
            "ProfileChunk" => samples.entry(key()).or_default().add(data),
            "ResourceSendRequest" => {
                requests.insert(text(data, "requestId"), line.requests.len());
                line.requests.push(Request { url: text(data, "url").into(), start: at(ts), end: f64::NAN });
            }
            "ResourceFinish" => {
                if let Some(r) = requests.get(text(data, "requestId")) {
                    line.requests[*r].end = at(ts);
                }
            }
            "Screenshot" => line.pictures.push((at(ts), text(&e["args"], "snapshot").into())),
            _ => {}
        }
        if own.contains(&t.0)
            && let Some(mark) = moment(e)
            && at(ts) >= 0.0
        {
            line.marks.push((at(ts), mark));
        }
        let Some((title, kind)) = title(name) else { continue };
        let (from, length) = match e["ph"].as_str() {
            Some("X") => (e, number(e, "dur")),
            Some("B") => {
                begun.entry((t, name)).or_default().push(e);
                continue;
            }
            Some("E") => match begun.get_mut(&(t, name)).and_then(Vec::pop) {
                Some(b) => (b, ts - number(b, "ts")),
                None => continue,
            },
            _ => continue,
        };
        let Some((order, track)) = shown(t) else { continue };
        let data = &from["args"]["data"];
        let detail = [text(data, "type"), text(data, "functionName")].into_iter().find(|t| !t.is_empty());
        let name = match (name, detail) {
            ("EventDispatch" | "FunctionCall", Some(detail)) => format!("{title}: {detail}"),
            _ => title.to_string(),
        };
        let place = place(data, 1.0);
        let start = at(number(from, "ts"));
        let call = Call { name, kind, start, length: length / 1000.0, own: 0.0, depth: 0, place };
        calls.entry((order, t)).or_insert_with(|| (track, Vec::new())).1.push(call);
    }
    for ((_, thread), (name, mut calls)) in calls {
        nest(&mut calls);
        // the outermost that run scripts
        let mut scripts: Vec<(f64, f64)> = Vec::new();
        for c in calls.iter().filter(|c| c.kind == Kind::Script) {
            if scripts.last().is_none_or(|(_, to)| c.start >= *to) {
                scripts.push((c.start, c.start + c.length));
            }
        }
        for s in samples.values().filter(|s| s.thread == thread) {
            calls.extend(s.calls(base, &scripts));
            if line.tracks.is_empty() {
                line.profile = s.profile();
            }
        }
        nest(&mut calls);
        line.tracks.push(Track { name, calls });
    }
    let length = line.length;
    line.requests.iter_mut().filter(|r| r.end.is_nan()).for_each(|r| r.end = length);
    line.marks.sort_by(|a, b| a.0.total_cmp(&b.0));
    line
}

fn thread(e: &Value) -> Thread {
    (e["pid"].as_i64().unwrap_or(0), e["tid"].as_i64().unwrap_or(0))
}

fn add_frame(f: &Value, own: &mut Vec<i64>, others: &mut Vec<(i64, String)>) {
    let Some(pid) = f["processId"].as_i64() else { return };
    if f.get("parent").is_none() {
        if !own.contains(&pid) {
            own.push(pid);
        }
    } else if !others.iter().any(|(p, _)| *p == pid) {
        let url = text(f, "url");
        let host = url.split_once("://").map_or(url, |(_, rest)| rest.split('/').next().unwrap_or(rest));
        others.push((pid, host.to_string()));
    }
}

/// What an event says happened then, for those that matter.
fn moment(e: &Value) -> Option<String> {
    let name = text(e, "name");
    let main = e["args"]["data"]["isOutermostMainFrame"] != false && e["args"]["data"]["isMainFrame"] != false;
    let known = match name {
        "firstContentfulPaint" => "First Contentful Paint",
        "largestContentfulPaint::Candidate" => "Largest Contentful Paint",
        "domContentLoadedEventEnd" | "MarkDOMContent" => "DOM Ready",
        "loadEventEnd" | "MarkLoad" => "Loaded",
        "LayoutShift" => "Layout Shift",
        _ => "",
    };
    if !known.is_empty() {
        return main.then(|| known.to_string());
    }
    // the page's own (performance.mark and measure)
    let own = text(e, "cat").contains("blink.user_timing") && e["args"]["data"].get("startTime").is_some()
        || text(e, "cat").contains("blink.user_timing") && e["ph"] == "b";
    own.then(|| name.to_string())
}

impl Timeline {
    /// How long the main thread did each kind of thing.
    pub fn totals(&self) -> Vec<(Kind, f64)> {
        let calls = self.tracks.first().map_or(&[][..], |t| &t.calls);
        let of = |kind: Kind| calls.iter().filter(|c| c.kind == kind).map(|c| c.own).sum();
        KINDS.iter().map(|(kind, _)| (*kind, of(*kind))).collect()
    }

    /// The main thread's tasks the user has to wait for, the longest first.
    pub fn long_tasks(&self) -> Vec<&Call> {
        let calls = self.tracks.first().map_or(&[][..], |t| &t.calls);
        let mut long: Vec<&Call> = calls.iter().filter(|c| c.depth == 0 && c.length >= LONG).collect();
        long.sort_by(|a, b| b.length.total_cmp(&a.length));
        long
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub fn recording() -> Vec<Value> {
        let x = |name: &str, ts: f64, dur: f64, data: Value| json!({"name": name, "ph": "X", "pid": 5, "tid": 1, "ts": ts, "dur": dur, "args": {"data": data}, "cat": "devtools.timeline"});
        let i = |name: &str, ts: f64, cat: &str, data: Value| json!({"name": name, "ph": "I", "pid": 5, "tid": 1, "ts": ts, "args": {"data": data}, "cat": cat});
        let frame = |f: i64, l: i64, name: &str| json!({"functionName": name, "url": "https://a.example/a.js", "lineNumber": l, "columnNumber": f});
        vec![
            json!({"name": "thread_name", "ph": "M", "pid": 5, "tid": 1, "ts": 0, "args": {"name": "CrRendererMain"}}),
            json!({"name": "thread_name", "ph": "M", "pid": 6, "tid": 1, "ts": 0, "args": {"name": "CrRendererMain"}}),
            json!({"name": "TracingStartedInBrowser", "ph": "I", "pid": 1, "tid": 1, "ts": 1e6, "args": {"data": {"frames": [
                {"processId": 5, "url": "https://a.example/"}, {"processId": 6, "parent": "x", "url": "https://b.example/x"}]}}}),
            x("RunTask", 1.01e6, 80e3, Value::Null),
            x(
                "FunctionCall",
                1.02e6,
                40e3,
                json!({"functionName": "go", "url": "https://a.example/a.js", "lineNumber": 3, "columnNumber": 1}),
            ),
            x("Layout", 1.04e6, 10e3, Value::Null),
            x("Unknown", 1.04e6, 10e3, Value::Null),
            json!({"name": "RunTask", "ph": "B", "pid": 6, "tid": 1, "ts": 1.1e6}),
            json!({"name": "RunTask", "ph": "E", "pid": 6, "tid": 1, "ts": 1.12e6}),
            json!({"name": "Profile", "ph": "P", "pid": 5, "tid": 1, "id": "0x1", "ts": 1.0e6, "args": {"data": {"startTime": 1.0e6}}}),
            json!({"name": "ProfileChunk", "ph": "P", "pid": 5, "tid": 9, "id": "0x1", "ts": 1.05e6, "args": {"data": {
                "cpuProfile": {"nodes": [{"id": 1, "callFrame": {"functionName": "(root)"}},
                                         {"id": 2, "parent": 1, "callFrame": frame(1, 3, "go")},
                                         {"id": 3, "parent": 2, "callFrame": frame(5, 9, "")}],
                               "samples": [1, 2, 3, 3, 1]},
                "timeDeltas": [5000, 20000, 5000, 15000, 30000]}}}),
            i(
                "ResourceSendRequest",
                1.03e6,
                "devtools.timeline",
                json!({"requestId": "1", "url": "https://a.example/x"}),
            ),
            i("ResourceFinish", 1.06e6, "devtools.timeline", json!({"requestId": "1"})),
            i(
                "ResourceSendRequest",
                1.07e6,
                "devtools.timeline",
                json!({"requestId": "2", "url": "https://a.example/y"}),
            ),
            i("firstContentfulPaint", 1.08e6, "loading", json!({})),
            i("mine", 1.05e6, "blink.user_timing", json!({"startTime": 50})),
        ]
    }

    #[test]
    fn a_recording() {
        let line = read(&recording());
        assert_eq!(line.tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Main", "Frame: b.example"]);
        let calls: Vec<(&str, usize, f64, f64)> = line.tracks[0]
            .calls
            .iter()
            .map(|c| (c.name.as_str(), c.depth, c.start.round(), c.length.round()))
            .collect();
        assert_eq!(
            calls,
            [
                ("Task", 0, 10.0, 80.0),
                ("Function Call: go", 1, 20.0, 40.0),
                ("go", 2, 25.0, 35.0),
                ("(anonymous)", 3, 30.0, 30.0),
                ("Layout", 4, 40.0, 10.0)
            ]
        );
        assert_eq!(line.tracks[0].calls[3].place, Some(("https://a.example/a.js".into(), 9, 5)));
        assert_eq!((line.tracks[1].calls[0].length, line.length), (20.0, 120.0));
        let totals: Vec<f64> = line.totals().iter().map(|(_, ms)| ms.round()).collect();
        assert_eq!(totals, [30.0, 10.0, 0.0, 0.0, 40.0]);
        assert_eq!(line.long_tasks().len(), 1);
        assert_eq!(line.requests.iter().map(|r| (r.start, r.end)).collect::<Vec<_>>(), [(30.0, 60.0), (70.0, 120.0)]);
        assert_eq!(line.marks, [(50.0, "mine".to_string()), (80.0, "First Contentful Paint".into())]);
        assert_eq!(line.profile["nodes"][1]["children"], json!([3]));
        assert_eq!(line.profile["nodes"][1]["callFrame"]["lineNumber"], 3);
    }

    #[test]
    fn nothing_recorded() {
        let line = read(&[]);
        assert!(line.tracks.is_empty() && line.long_tasks().is_empty() && line.length == 0.0);
        assert!(line.totals().iter().all(|(_, ms)| *ms == 0.0));
    }
}
