#!/usr/bin/env python3
"""Import I Still Don't Care About Cookies (ISDCAC, GPL-3.0) into surf-cookies.

    python3 -I crates/surf-cookies/tools/import_isdcac.py <isdcac-source-dir> [commit]

Reads an ISDCAC source tree (github.com/OhMyGuus/I-Still-Dont-Care-About-Cookies)
and writes crates/surf-cookies/isdcac/:

- rules.json: src/data/rules.js as JSON (site rules, the common CSS rules,
  the click handlers by number, the URLs to block), with the version and
  the commit it came from;
- handlers.json: what its page scripts (data/js/*.js) know per site, as data
  for run.rs: what to click, store, or set as a cookie. A click rule is a
  selector, or a small expression (see `Code`);
- common.css, LICENSE.

The code around those tables is Rust (surf-cookies' run.rs). It is checked
here against the text this importer knows: when ISDCAC changes it the import
stops, and run.rs needs a look first. So does anything in a rule that is not
understood.

Only reads the source tree; runs no code from it.
"""

import hashlib
import json
import re
import shutil
import sys
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "isdcac"

# sha256 of the scripts without their tables, which run.rs mirrors
KNOWN = {
    "0_defaultClickHandler": "f58599efcf4fba47f9a721a05dfedfa9b909acd7a1d18712fb3d8cb4694a57c5",
    "2_sessionStorageHandler": "adde70a47da230fc70589084326fcc8b3e5f06156e72651de4459000500a9851",
    "3_localStorageHandler": "973655ffd909ac98b2450d99f4e70d6ade79f5950882b2ea141c05dff56078b3",
    "5_clickHandler": "4c854910c75acf924e267ae0341889f52c50db246df4e980e1968a3b593b26e1",
    "6_cookieHandler": "6ce7afcfe563f3c1e507a78974b043c228a164793ae673d72d71f8eb64b0b236",
    "8_googleHandler": "47ea8ded28bea613f82e87322e6aceeb3f8a41e83f8c6ff4240ea913a21cc13f",
    "embedsHandler": "a6ba775291b73d1b6274ee21c5a42b31ea389682a1cd2a728514a361fd787ad5",
}


class Parser:
    """A JavaScript literal: objects, arrays, strings, numbers, regular
    expressions, true/false/null. Nothing else (that is an error)."""

    def __init__(self, text, pos=0, names=None):
        self.s, self.i, self.names = text, pos, names or {}

    def error(self, what):
        line = self.s.count("\n", 0, self.i) + 1
        raise SystemExit(f"import_isdcac: line {line}: {what}: {self.s[self.i:self.i + 60]!r}")

    def ws(self):
        while self.i < len(self.s):
            c = self.s[self.i]
            if c in " \t\r\n":
                self.i += 1
            elif self.s.startswith("//", self.i):
                end = self.s.find("\n", self.i)
                self.i = len(self.s) if end < 0 else end
            elif self.s.startswith("/*", self.i):
                self.i = self.s.index("*/", self.i) + 2
            else:
                break

    def peek(self):
        self.ws()
        return self.s[self.i] if self.i < len(self.s) else ""

    def eat(self, c):
        if self.peek() != c:
            self.error(f"expected {c!r}")
        self.i += 1

    def value(self):
        c = self.peek()
        if c == "{":
            return self.obj()
        if c == "[":
            return self.arr()
        if c in "\"'`":
            out = self.string()
            # "a" + "b"
            while self.peek() == "+":
                self.i += 1
                if self.peek() not in "\"'":
                    self.error("a string after +")
                out += self.string()
            return out
        if c == "/":
            return self.regex()
        m = re.compile(r"-?\d+(\.\d+)?").match(self.s, self.i)
        if m:
            self.i = m.end()
            return float(m.group()) if m.group(1) else int(m.group())
        m = re.compile(r"[A-Za-z_$][\w$]*(\[[^\]]+\])*").match(self.s, self.i)
        if m:
            self.i = m.end()
            word = m.group()
            if word in ("true", "false", "null"):
                return {"true": True, "false": False, "null": None}[word]
            if word in self.names:
                return self.names[word]
            self.error("an expression")
        self.error("a value")

    def string(self):
        q = self.s[self.i]
        self.i += 1
        out = []
        while self.s[self.i] != q:
            c = self.s[self.i]
            if c == "\\":
                n = self.s[self.i + 1]
                self.i += 2
                if n == "\n":
                    continue
                if n == "u":
                    out.append(chr(int(self.s[self.i:self.i + 4], 16)))
                    self.i += 4
                else:
                    out.append({"n": "\n", "t": "\t", "r": "\r", "b": "\b", "f": "\f", "v": "\v", "0": "\0"}.get(n, n))
                continue
            if q == "`" and self.s.startswith("${", self.i):
                self.error("a plain string")
            out.append(c)
            self.i += 1
        self.i += 1
        return "".join(out)

    def regex(self):
        start = self.i + 1
        self.i = start
        in_class = False
        while True:
            c = self.s[self.i]
            if c == "\\":
                self.i += 2
                continue
            if c == "\n":
                self.error("an unfinished regular expression")
            if c == "[":
                in_class = True
            elif c == "]":
                in_class = False
            elif c == "/" and not in_class:
                break
            self.i += 1
        source = self.s[start:self.i]
        self.i += 1
        flags = re.compile(r"[a-z]*").match(self.s, self.i).group()
        if flags:
            self.error(f"regular expression flags {flags!r}")
        return source

    def key(self):
        c = self.peek()
        if c in "\"'":
            return self.string()
        m = re.compile(r"[A-Za-z_$][\w$]*|\d+").match(self.s, self.i)
        if not m:
            self.error("a key")
        self.i = m.end()
        return m.group()

    def obj(self):
        self.eat("{")
        out = {}
        while self.peek() != "}":
            k = self.key()
            self.eat(":")
            out[k] = self.value()
            if self.peek() == ",":
                self.i += 1
        self.i += 1
        return out

    def arr(self):
        self.eat("[")
        out = []
        while self.peek() != "]":
            out.append(self.value())
            if self.peek() == ",":
                self.i += 1
        self.i += 1
        return out



class Code(Parser):
    """The JavaScript of the site rules, as JSON for run.rs.

    Expressions: "text", true, false, or a list with its kind first:
    ["sl", selector, root, all] (one element, or all), ["ev", xpath, root],
    ["id", id], ["shadow", selector], ["parent", e], ["chain", ...],
    ["if", condition, ...], ["if_else", condition, [...], [...]],
    ["get", e, property], ["call", e, method, ...], ["event", type, bubbles],
    ["and", a, b], ["or", a, b], ["not", a], ["?", condition, a, b],
    ["cat", a, b], ["var", name], ["class"] (the mark of what was clicked),
    ["host", name], ["host-part", label], ["hostname-has", text],
    ["path-starts", text], ["path-has", text].

    A rule with statements is {"do": [...]}: ["return", e], ["let", name, e],
    ["put", e, property, e], ["run", e], ["when", condition, [...], [...]],
    ["each", list, name, [...]].
    """

    CALLS = {
        "_sl": ("sl", 1, 3), "_ev": ("ev", 1, 2), "_id": ("id", 1, 1), "_parent": ("parent", 1, 1),
        "_chain": ("chain", 1, 99), "_if": ("if", 2, 99), "_if_else": ("if_else", 3, 3),
        "shadowQuerySelector": ("shadow", 1, 1),
    }  # fmt: skip

    def __init__(self, text, pos=0):
        super().__init__(text, pos)
        self.vars = {"e"}

    def word(self):
        self.ws()
        m = re.compile(r"[A-Za-z_$][\w$]*").match(self.s, self.i)
        return m.group() if m else ""

    def take(self, token):
        self.ws()
        if not self.s.startswith(token, self.i):
            return False
        end = self.i + len(token)
        if token[-1].isalnum() and re.match(r"[\w$]", self.s[end : end + 1]):
            return False
        self.i = end
        return True

    def want(self, token):
        if not self.take(token):
            self.error(f"expected {token!r}")

    # statements

    def block(self):
        """`{ ... }` or one statement, as a list."""
        if not self.take("{"):
            return self.statement()
        out = []
        while not self.take("}"):
            out += self.statement()
        return out

    def statement(self):
        if self.peek() == "{":
            return self.block()
        if self.take(";"):
            return []
        if self.take("return"):
            value = self.expr()
            self.take(";")
            return [["return", value]]
        if self.take("if"):
            self.want("(")
            condition = self.expr()
            self.want(")")
            yes = self.block()
            return [["when", condition, yes, self.block() if self.take("else") else []]]
        declared = self.take("const") or self.take("let")
        start, name = self.i, self.word()
        if name and (declared or name in self.vars):
            self.i += len(name)
            if self.peek() == "=" and self.s[self.i + 1] != "=":
                self.i += 1
                self.vars.add(name)
                value = self.expr()
                self.take(";")
                return [["let", name, value]]
            if declared:
                self.error("a declaration")
            self.i = start
        value = self.expr()
        if self.take("+="):
            if value[0] != "get":
                self.error("+= on a property")
            out = ["put", value[1], value[2], ["cat", value, self.expr()]]
        elif self.peek() == "=" and self.s[self.i + 1] != "=":
            self.i += 1
            if value[0] != "get":
                self.error("= on a property")
            out = ["put", value[1], value[2], self.expr()]
        elif value[0] == "each":
            out = value
        elif value[0] == "call":
            out = ["run", value]
        else:
            self.error("a statement")
        self.take(";")
        return [out]

    # expressions

    def expr(self):
        condition = self.either()
        if not self.take("?"):
            return condition
        yes = self.expr()
        self.want(":")
        return ["?", condition, yes, self.expr()]

    def either(self):
        out = self.both()
        while self.take("||"):
            out = ["or", out, self.both()]
        return out

    def both(self):
        out = self.equal()
        while self.take("&&"):
            out = ["and", out, self.equal()]
        return out

    def equal(self):
        left = self.sum()
        for op in ("==", "!="):
            if self.take(op):
                right = self.sum()
                out = None
                if left == ["get", ["host"], "full"] and isinstance(right, str):
                    out = ["host", right]
                elif right == -1 and left[0] == "call" and left[2] == "indexOf" and op == "!=":
                    if left[1] == ["get", ["host"], "parts"]:
                        return ["host-part", left[3]]
                    if left[1] == ["get", ["get", ["document"], "location"], "hostname"]:
                        return ["hostname-has", left[3]]
                if out is None:
                    self.error("a comparison")
                return out if op == "==" else ["not", out]
        return left

    def sum(self):
        out = self.unary()
        while self.peek() == "+" and self.s[self.i + 1] != "=":
            self.i += 1
            right = self.unary()
            out = out + right if isinstance(out, str) and isinstance(right, str) else ["cat", out, right]
        return out

    def unary(self):
        self.ws()
        if self.peek() == "!" and self.s[self.i + 1] != "=":
            self.i += 1
            return ["not", self.unary()]
        out = self.primary()
        while True:
            if self.take("."):
                name = self.word() or self.error("a property")
                self.i += len(name)
                if self.peek() != "(":
                    out = ["get", out, name]
                    continue
                if name == "forEach":
                    return self.each(out)
                args = self.args()
                if isinstance(out, dict):  # a regular expression
                    if name != "test" or args != [["get", ["get", ["document"], "location"], "pathname"]]:
                        self.error("a regular expression's use")
                    out = self.path(out["regex"])
                else:
                    out = ["call", out, name, *args]
            else:
                return out

    def each(self, items):
        self.want("(")
        self.want("function")
        self.want("(")
        name = self.word()
        self.i += len(name)
        self.vars.add(name)
        self.want(")")
        body = self.block()
        self.want(")")
        return ["each", items, name, body]

    def path(self, regex):
        text = re.sub(r"\\/", "/", regex)
        kind = "path-starts" if text.startswith("^") else "path-has"
        text = text.removeprefix("^")
        if re.search(r"[\\^$.*+?()\[\]{}|]", text):
            self.error(f"the regular expression {regex!r}")
        return [kind, text]

    def args(self):
        self.want("(")
        out = []
        while not self.take(")"):
            out.append(self.expr())
            if self.peek() != ")":
                self.want(",")
        return out

    def primary(self):
        c = self.peek()
        if c in "\"'":
            return self.string()
        if c == "/":
            return {"regex": self.regex()}
        if c == "(":
            self.i += 1
            out = self.expr()
            self.want(")")
            return out
        if c == "[":
            return self.arr()
        if self.take("-1"):
            return -1
        if self.take("new"):
            self.want("Event")
            self.want("(")
            kind, bubbles = self.string(), False
            if self.take(","):
                bubbles = self.obj() == {"bubbles": True}
            self.want(")")
            return ["event", kind, bubbles]
        name = self.word()
        if not name:
            self.error("an expression")
        self.i += len(name)
        if name in ("true", "false"):
            return name == "true"
        if name in ("host", "document"):
            return [name]
        if name == "classname":
            return ["class"]
        if name in self.CALLS:
            kind, least, most = self.CALLS[name]
            args = self.args()
            if not least <= len(args) <= most:
                self.error(f"the arguments of {name}")
            return [kind, *args]
        if name in self.vars:
            return ["var", name]
        self.error(f"the name {name!r}")


def switch(code, head):
    """The cases of the switch that starts with `head`: {label: rule}, and
    the text around them."""
    start = code.s.index(head) + len(head)
    code.i = start
    code.ws()
    out, labels = {}, []
    while not code.take("}"):
        code.want("case")
        code.ws()
        labels.append(code.string())
        code.want(":")
        if code.word() == "case":
            continue
        body = []
        while code.word() not in ("case", "default") and code.peek() != "}":
            body += code.statement()
        if not returns(body):
            code.error("a case that goes on into the next one")
        rule = body[0][1] if len(body) == 1 and body[0][0] == "return" else {"do": body}
        for label in labels:
            out.setdefault(label, rule)  # (the first one counts)
        labels = []
    return out, start, code.i


def returns(body):
    """Whether these statements always return."""
    if not body:
        return False
    last = body[-1]
    return last[0] == "return" or last[0] == "when" and returns(last[2]) and returns(last[3])


def cases(code, head, convert):
    """As `switch`, for rules that are plain values."""
    start = code.s.index(head) + len(head)
    code.i = start
    out, labels = {}, []
    while not code.take("}"):
        code.want("case")
        code.ws()
        labels.append(code.string())
        code.want(":")
        if code.word() == "case":
            continue
        code.want("return")
        value = convert(code.value())
        code.take(";")
        for label in labels:
            out.setdefault(label, value)
        labels = []
    return out, start, code.i


def stored(value):
    """[[key, value, strict]] (storage holds text only)."""

    def text(v):
        if isinstance(v, bool):
            return str(v).lower()
        return v if isinstance(v, str) else str(v)

    return [[v["key"], text(v["value"]), v["strict"]] for v in (value if isinstance(value, list) else [value])]


def known(name, text, *tables):
    """Stops when the code around the tables changed."""
    for start, end in sorted(tables, reverse=True):
        text = text[:start] + text[end:]
    found = hashlib.sha256(" ".join(text.split()).encode()).hexdigest()
    if found != KNOWN[name]:
        raise SystemExit(f"import_isdcac: {name}.js changed: compare run.rs, then set its hash to {found}")


def handlers(folder):
    def read(name):
        return Code((folder / f"{name}.js").read_text())

    out = {}
    code = read("5_clickHandler")
    parts, *a = switch(code, "switch (host.long[i]) {")
    hosts, *b = switch(code, "switch (host.full) {")
    known("5_clickHandler", code.s, a, b)
    out["clicks"] = {"parts": parts, "hosts": hosts}
    for key, name, convert in (
        ("session", "2_sessionStorageHandler", stored),
        ("local", "3_localStorageHandler", stored),
        ("cookies", "6_cookieHandler", list),
    ):
        code = read(name)
        out[key], *span = cases(code, "switch (hostname) {", convert)
        known(name, code.s, span)
    code = read("0_defaultClickHandler")
    spans = []
    for key, head in (("pairs", "const searchPairs ="), ("groups", "const searchGroups =")):
        start = code.i = code.s.index(head) + len(head)
        value = code.value()
        spans.append((start, code.i))
        out[key] = [[k, v] for k, v in value.items()] if key == "pairs" else value
    known("0_defaultClickHandler", code.s, *spans)
    for name in ("8_googleHandler", "embedsHandler"):
        known(name, read(name).s)
    return out


def literal(text, name):
    m = re.search(r"^const " + name + r" =", text, re.M)
    if not m:
        raise SystemExit(f"import_isdcac: {name} not found")
    return Parser(text, m.end()).value()


def main():
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    src = Path(sys.argv[1]) / "src"
    commit = sys.argv[2] if len(sys.argv) > 2 else ""
    manifest = json.loads((src / "manifest_v3.json").read_text())
    text = (src / "data" / "rules.js").read_text()
    names = literal(text, "commonJSHandlers")
    out = {
        "version": manifest["version"],
        "commit": commit,
        "handlers": names,
        "commons": literal(text, "commons"),
        "rules": literal(text, "rules"),
        "block_urls": literal(text, "blockUrls"),
    }
    unknown = set(names.values()) - set(KNOWN)
    if unknown:
        raise SystemExit(f"import_isdcac: new page scripts: {unknown}")
    pages = handlers(src / "data" / "js")
    if OUT.exists():
        shutil.rmtree(OUT)
    OUT.mkdir(parents=True)
    for name, data in (("rules", out), ("handlers", pages)):
        (OUT / f"{name}.json").write_text(json.dumps(data, ensure_ascii=False, separators=(",", ":")) + "\n")
    shutil.copyfile(src / "data" / "css" / "common.css", OUT / "common.css")
    shutil.copyfile(src.parent / "LICENSE", OUT / "LICENSE")
    print(f"ISDCAC {out['version']}: {len(out['rules'])} site rules -> {OUT}")


main()
