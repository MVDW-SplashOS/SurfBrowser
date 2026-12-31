//! V8's heap snapshots: every object of a page's JavaScript and what holds
//! it, read to tell how much there is of each kind, how much goes when an
//! object goes, and why it does not go: the way to it from the page.

use std::collections::{HashMap, VecDeque};

use serde::Deserialize;
use serde_json::Value;

const NONE: u32 = u32::MAX;

#[derive(Deserialize)]
struct Snapshot {
    snapshot: Head,
    /// A row of numbers for each object, one after the other.
    nodes: Vec<u64>,
    /// The same for what they refer to, in the objects' order.
    #[serde(default)]
    edges: Vec<u64>,
    strings: Vec<String>,
}

#[derive(Deserialize)]
struct Head {
    meta: Meta,
}

#[derive(Deserialize)]
struct Meta {
    node_fields: Vec<String>,
    /// For the first field the names of its values, for others a word.
    node_types: Vec<Value>,
    #[serde(default)]
    edge_fields: Vec<String>,
    #[serde(default)]
    edge_types: Vec<Value>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Held {
    pub count: i64,
    pub bytes: i64,
}

pub(super) type Kinds = HashMap<String, Held>;

#[derive(Clone, Copy, PartialEq)]
enum Link {
    /// By a name or a number.
    Property,
    Element,
    Variable,
    Internal,
    Weak,
}

struct Edge {
    link: Link,
    name: u32,
    to: u32,
}

struct Node {
    /// The number of its kind's name.
    kind: u32,
    name: u32,
    /// V8's number for it, the same in all snapshots.
    id: u64,
    size: u64,
    /// Its edges begin there, and end where the next one's do.
    edges: u32,
    text: bool,
    synthetic: bool,
}

/// An object, as the panel lists it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Object {
    pub at: usize,
    pub id: u64,
    pub name: String,
    pub size: u64,
    /// What goes when it goes.
    pub retained: u64,
}

pub(super) struct Heap {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    strings: Vec<String>,
    kind_names: Vec<String>,
    retained: Vec<u64>,
    /// The edge each is reached by on the shortest way from the page, and
    /// the object that has it.
    reached: Vec<(u32, u32)>,
}

fn names(types: &[Value], at: usize) -> Vec<&str> {
    let list = types.get(at).and_then(Value::as_array).into_iter().flatten();
    list.map(|t| t.as_str().unwrap_or("")).collect()
}

impl Heap {
    pub fn read(text: &str) -> Result<Self, String> {
        let s: Snapshot = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let meta = &s.snapshot.meta;
        let field = |name: &str| meta.node_fields.iter().position(|f| f == name);
        let (Some(kind), Some(name), Some(size)) = (field("type"), field("name"), field("self_size")) else {
            return Err("an unknown kind of snapshot".into());
        };
        let (id, count) = (field("id"), field("edge_count"));
        let types = names(&meta.node_types, kind);
        let width = meta.node_fields.len();
        let mut kind_names: Vec<String> = Vec::new();
        let mut known: HashMap<String, u32> = HashMap::new();
        let mut first = 0u32;
        let mut nodes = Vec::with_capacity(s.nodes.len() / width);
        for node in s.nodes.chunks_exact(width) {
            let type_name = types.get(node[kind] as usize).copied().unwrap_or("");
            let label = match type_name {
                "object" | "native" => s.strings.get(node[name] as usize).map_or("", String::as_str),
                "string" | "concatenated string" | "sliced string" => "(text)",
                "closure" => "(functions)",
                "array" => "(arrays)",
                "code" => "(compiled code)",
                "number" | "heap number" => "(numbers)",
                "regexp" => "(regular expressions)",
                _ => "(internal)",
            };
            // (`<div class="…">`: by their tag)
            let tag = label.split_once(' ').filter(|(tag, _)| tag.starts_with('<')).map(|(tag, _)| format!("{tag}>"));
            let label = tag.as_deref().unwrap_or(label);
            let number = known.get(label).copied().unwrap_or_else(|| {
                kind_names.push(label.to_string());
                known.insert(label.to_string(), kind_names.len() as u32 - 1);
                kind_names.len() as u32 - 1
            });
            nodes.push(Node {
                kind: number,
                name: node[name] as u32,
                id: id.map_or(0, |id| node[id]),
                size: node[size],
                edges: first,
                text: label == "(text)",
                synthetic: type_name == "synthetic",
            });
            first = first.saturating_add(count.map_or(0, |c| node[c] as u32));
        }
        let mut heap = Self {
            edges: edges(&s.edges, meta, width, nodes.len()),
            retained: nodes.iter().map(|n| n.size).collect(),
            reached: vec![(NONE, NONE); nodes.len()],
            nodes,
            strings: s.strings,
            kind_names,
        };
        // (cut short: its objects alone)
        if heap.edges.len() < first as usize {
            heap.edges.clear();
            heap.nodes.iter_mut().for_each(|n| n.edges = 0);
        }
        heap.find_ways();
        heap.add_retained();
        Ok(heap)
    }

    fn edges_of(&self, at: usize) -> std::ops::Range<usize> {
        let end = self.nodes.get(at + 1).map_or(self.edges.len(), |n| n.edges as usize);
        self.nodes[at].edges as usize..end
    }

    /// The shortest way to each object. First from what the page has (its
    /// window), then from V8's own roots, which say little.
    fn find_ways(&mut self) {
        if self.nodes.is_empty() {
            return;
        }
        let mut found = vec![false; self.nodes.len()];
        found[0] = true;
        let roots = self.edges_of(0);
        for own in [false, true] {
            let mut queue = VecDeque::new();
            for e in roots.clone() {
                let to = self.edges[e].to as usize;
                if !found[to] && (own || !self.nodes[to].synthetic) {
                    found[to] = true;
                    self.reached[to] = (0, e as u32);
                    queue.push_back(to);
                }
            }
            while let Some(at) = queue.pop_front() {
                for e in self.edges_of(at) {
                    let to = self.edges[e].to as usize;
                    if self.edges[e].link != Link::Weak && !found[to] {
                        found[to] = true;
                        self.reached[to] = (at as u32, e as u32);
                        queue.push_back(to);
                    }
                }
            }
        }
    }

    /// Adds to each object what only it keeps (Cooper, Harvey and Kennedy's
    /// "A Simple, Fast Dominance Algorithm").
    fn add_retained(&mut self) {
        let count = self.nodes.len();
        if count == 0 {
            return;
        }
        // the objects in the order they are left, without recursion
        let mut order = Vec::with_capacity(count);
        let mut number = vec![NONE; count];
        let mut seen = vec![false; count];
        let mut stack = vec![(0usize, self.edges_of(0))];
        seen[0] = true;
        while let Some((at, rest)) = stack.last_mut() {
            let at = *at;
            match rest.next() {
                Some(e) => {
                    let edge = &self.edges[e];
                    let to = edge.to as usize;
                    // (the root's weak ones are roots as well)
                    if !seen[to] && (edge.link != Link::Weak || at == 0) {
                        seen[to] = true;
                        stack.push((to, self.edges_of(to)));
                    }
                }
                None => {
                    number[at] = order.len() as u32;
                    order.push(at);
                    stack.pop();
                }
            }
        }
        // who refers to each, by those numbers
        let mut starts = vec![0u32; order.len() + 1];
        let each = |f: &mut dyn FnMut(usize, usize)| {
            for &at in &order {
                for e in self.edges_of(at) {
                    let edge = &self.edges[e];
                    let to = number[edge.to as usize];
                    if to != NONE && (edge.link != Link::Weak || at == 0) {
                        f(number[at] as usize, to as usize);
                    }
                }
            }
        };
        each(&mut |_, to| starts[to + 1] += 1);
        for i in 0..order.len() {
            starts[i + 1] += starts[i];
        }
        let mut next = starts.clone();
        let mut from = vec![0u32; starts[order.len()] as usize];
        each(&mut |at, to| {
            from[next[to] as usize] = at as u32;
            next[to] += 1;
        });
        let root = order.len() - 1;
        let mut above = vec![NONE; order.len()];
        above[root] = root as u32;
        let mut changed = true;
        while changed {
            changed = false;
            for at in (0..root).rev() {
                let mut new = NONE;
                for &by in &from[starts[at] as usize..starts[at + 1] as usize] {
                    if above[by as usize] == NONE {
                        continue;
                    }
                    if new == NONE {
                        new = by;
                        continue;
                    }
                    let (mut a, mut b) = (by, new);
                    while a != b {
                        while a < b {
                            a = above[a as usize];
                        }
                        while b < a {
                            b = above[b as usize];
                        }
                    }
                    new = a;
                }
                if above[at] != new {
                    above[at] = new;
                    changed = true;
                }
            }
        }
        for at in 0..root {
            if above[at] != NONE {
                let bytes = self.retained[order[at]];
                self.retained[order[above[at] as usize]] += bytes;
            }
        }
    }

    /// How many objects of each kind there are, and how large they are.
    pub fn kinds(&self) -> Kinds {
        let mut held = vec![Held::default(); self.kind_names.len()];
        for node in &self.nodes {
            held[node.kind as usize].count += 1;
            held[node.kind as usize].bytes += node.size as i64;
        }
        self.kind_names.iter().cloned().zip(held).collect()
    }

    fn string(&self, at: u32) -> &str {
        self.strings.get(at as usize).map_or("", String::as_str)
    }

    /// What an object is called.
    fn name(&self, at: usize) -> String {
        let node = &self.nodes[at];
        let cut: String = self.string(node.name).chars().take(100).collect();
        match (node.text, cut.as_str()) {
            (true, cut) => format!("\"{cut}\""),
            (false, "") => self.kind_names[node.kind as usize].clone(),
            _ => cut,
        }
    }

    /// The objects of a kind that keep the most, at most `most`.
    pub fn objects(&self, kind: &str, most: usize) -> Vec<Object> {
        let Some(kind) = self.kind_names.iter().position(|k| k == kind) else { return Vec::new() };
        let mut found: Vec<usize> = (0..self.nodes.len()).filter(|i| self.nodes[*i].kind == kind as u32).collect();
        found.sort_by_key(|i| std::cmp::Reverse(self.retained[*i]));
        found.truncate(most);
        let object = |at: usize| Object {
            at,
            id: self.nodes[at].id,
            name: self.name(at),
            size: self.nodes[at].size,
            retained: self.retained[at],
        };
        found.into_iter().map(object).collect()
    }

    /// Why an object is still there: what refers to it, what refers to that,
    /// up to the page. How each is referred to, and what does.
    pub fn kept_by(&self, at: usize) -> Vec<(String, String)> {
        let mut way = Vec::new();
        let mut at = at as u32;
        while let Some(&(by, edge)) = self.reached.get(at as usize).filter(|(by, _)| *by != NONE) {
            let edge = &self.edges[edge as usize];
            let how = match edge.link {
                Link::Element => format!("[{}]", edge.name),
                Link::Variable => format!("variable {}", self.string(edge.name)),
                Link::Property => format!(".{}", self.string(edge.name)),
                Link::Internal | Link::Weak => format!("({})", self.string(edge.name)),
            };
            let how = if by == 0 { "(root)".into() } else { how };
            way.push((how, self.name(by as usize)));
            at = by;
        }
        way
    }
}

fn edges(rows: &[u64], meta: &Meta, node_width: usize, nodes: usize) -> Vec<Edge> {
    let field = |name: &str| meta.edge_fields.iter().position(|f| f == name);
    let (Some(kind), Some(name), Some(to)) = (field("type"), field("name_or_index"), field("to_node")) else {
        return Vec::new();
    };
    let types = names(&meta.edge_types, kind);
    let link = |t: u64| match types.get(t as usize).copied().unwrap_or("") {
        "property" => Link::Property,
        "element" => Link::Element,
        "context" => Link::Variable,
        "weak" => Link::Weak,
        _ => Link::Internal,
    };
    let rows = rows.chunks_exact(meta.edge_fields.len());
    rows.map(|e| Edge {
        link: link(e[kind]),
        name: e[name] as u32,
        // (an object is told by where its numbers begin)
        to: ((e[to] as usize / node_width).min(nodes.saturating_sub(1))) as u32,
    })
    .collect()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use serde_json::json;

    /// Objects as (type, name, bytes, what they refer to: (type, name, to)).
    /// Its type, name, size, and what it holds: how, by what name, which.
    type Kept<'a> = (&'a str, &'a str, u64, &'a [(&'a str, &'a str, usize)]);

    fn snapshot(objects: &[Kept]) -> String {
        let (node_types, edge_types) =
            (["synthetic", "object", "string"], ["context", "element", "property", "internal", "weak"]);
        let mut strings: Vec<String> = Vec::new();
        let (mut nodes, mut edges) = (Vec::new(), Vec::new());
        for (n, (kind, name, size, to)) in objects.iter().enumerate() {
            strings.push(name.to_string());
            let kind = node_types.iter().position(|t| t == kind).unwrap();
            nodes.extend([kind, strings.len() - 1, n * 2 + 1, *size as usize, to.len()]);
            for (kind, name, to) in *to {
                let name = name.parse().unwrap_or_else(|_| {
                    strings.push(name.to_string());
                    strings.len() - 1
                });
                edges.extend([edge_types.iter().position(|t| t == kind).unwrap(), name, to * 5]);
            }
        }
        json!({"snapshot": {"meta": {
                "node_fields": ["type", "name", "id", "self_size", "edge_count"], "node_types": [node_types, "string"],
                "edge_fields": ["type", "name_or_index", "to_node"], "edge_types": [edge_types, "string"]}},
               "nodes": nodes, "edges": edges, "strings": strings})
        .to_string()
    }

    pub fn page() -> String {
        snapshot(&[
            ("synthetic", "", 0, &[("element", "1", 1), ("element", "2", 2)]),
            ("synthetic", "(GC roots)", 0, &[("internal", "x", 3)]),
            ("object", "Window", 10, &[("property", "cache", 3), ("weak", "seen", 6), ("property", "a", 5)]),
            ("object", "Array", 20, &[("element", "0", 4), ("element", "1", 5)]),
            ("object", "Leaked", 30, &[("context", "text", 6)]),
            ("object", "Leaked", 5, &[]),
            ("string", "long", 100, &[("internal", "back", 4)]),
            ("object", "Alone", 1, &[]),
        ])
    }

    #[test]
    fn what_keeps_an_object() {
        let heap = Heap::read(&page()).unwrap();
        assert_eq!(heap.kinds()["Leaked"], Held { count: 2, bytes: 35 });
        let leaked = heap.objects("Leaked", 9);
        assert_eq!((leaked[0].size, leaked[0].retained, leaked[0].id), (30, 130, 9));
        // (two refer to the other one: it is neither's)
        assert_eq!(leaked[1].retained, 5);
        assert_eq!(heap.objects("Array", 9)[0].retained, 150);
        assert_eq!(heap.objects("Leaked", 1).len(), 1);
        let text = &heap.objects("(text)", 1)[0];
        assert_eq!(text.name, "\"long\"");
        let way = heap.kept_by(text.at);
        let way: Vec<(&str, &str)> = way.iter().map(|(how, who)| (how.as_str(), who.as_str())).collect();
        // (by the window, not by V8's roots)
        assert_eq!(
            way,
            [("variable text", "Leaked"), ("[0]", "Array"), (".cache", "Window"), ("(root)", "(internal)")]
        );
        assert!(heap.kept_by(heap.objects("Alone", 1)[0].at).is_empty());
        assert!(heap.objects("None", 1).is_empty());
    }

    #[test]
    fn what_is_no_snapshot() {
        assert!(Heap::read("{}").is_err());
        let empty = r#"{"snapshot": {"meta": {"node_fields": [], "node_types": []}}, "nodes": [], "strings": []}"#;
        assert!(Heap::read(empty).is_err());
        let heap = Heap::read(&snapshot(&[])).unwrap();
        assert!(heap.kinds().is_empty());
        // (its edges are missing)
        let cut = page().replace("\"edges\":", "\"other\":");
        let heap = Heap::read(&cut).unwrap();
        assert_eq!(heap.kinds()["Leaked"].count, 2);
    }
}
