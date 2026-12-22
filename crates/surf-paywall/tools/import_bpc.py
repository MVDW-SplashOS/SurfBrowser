#!/usr/bin/env python3
"""Import Bypass Paywalls Clean (BPC, MIT) into surf-paywall.

    python3 -I crates/surf-paywall/tools/import_bpc.py <bpc-source-dir>

Reads a BPC (Firefox edition) source tree and writes crates/surf-paywall/bpc/:

- rules.json: the site rules of sites.js (regular expressions as strings),
  and what background.js decides with code: the per-site URL restrictions,
  the "custom flex" groups, the sites without a fix, the sites that get
  contentScript_once_var.js. BPC's own updates (sites_updated.json) are
  JSON already and are read as they are.
- the page scripts as BPC ships them: contentScript*.js, cs_local/*.js,
  lib/purify.min.js; the LICENSE; sites_updated.json as of this version.

Parts of background.js are code that surf-paywall carries in Rust (which
language script a site gets, the restriction loops). They are checked here
against the text this importer knows: when BPC changes them the import
stops, and the Rust side (rules.rs) needs a look first.

Only reads the source tree; runs no code from it.
"""

import hashlib
import json
import re
import shutil
import sys
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "bpc"

# sha256 of code in background.js that rules.rs mirrors (see the module doc)
KNOWN = {
    "cs_local": "985601bb43f534eba235e15424f890390bf0b243329a25c6111f649766d822fb",
    "restriction_loops": "32820ddf3c3ec16def79c8ce744906129629bbf010c1017c1272df23eafbc46c",
}


class Parser:
    """A JavaScript literal: objects, arrays, strings, numbers, regular
    expressions, true/false/null. Nothing else (that is an error)."""

    def __init__(self, text, pos=0, names=None):
        self.s, self.i, self.names = text, pos, names or {}

    def error(self, what):
        line = self.s.count("\n", 0, self.i) + 1
        raise SystemExit(f"import_bpc: line {line}: {what}: {self.s[self.i:self.i + 60]!r}")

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
        if c in "\"'":
            return self.string()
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
                if n == "u":
                    out.append(chr(int(self.s[self.i:self.i + 4], 16)))
                    self.i += 4
                else:
                    out.append({"n": "\n", "t": "\t", "r": "\r", "b": "\b", "f": "\f", "v": "\v", "0": "\0"}.get(n, n))
                continue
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
        m = re.compile(r"[A-Za-z_$][\w$]*").match(self.s, self.i)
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


def literal_after(text, marker, names=None):
    at = text.find(marker)
    if at < 0:
        raise SystemExit(f"import_bpc: {marker!r} not found")
    p = Parser(text, at + len(marker), names)
    return p.value(), p.i


def checked(name, code):
    digest = hashlib.sha256(code.encode()).hexdigest()
    if "--learn" in sys.argv:
        print(f'    "{name}": "{digest}",')
    elif KNOWN[name] != digest:
        raise SystemExit(
            f"import_bpc: background.js changed its {name} code; update rules.rs to match, "
            "then run with --learn and put the new sums in KNOWN"
        )


def between(text, start, end):
    a = text.index(start)
    return text[a:text.index(end, a) + len(end)]


# headers and settings that log in somewhere (rules.rs leaves them out of
# BPC's updates too)
LOGINS = ("authorization", "request_body", "resource_key", "x-access-token", "x-api-key")


def without_logins(text):
    """A page script without the publishers' logins BPC has in it: Surf does
    not ship them. What needs one finds none."""
    names = "|".join(LOGINS)
    text = re.sub(
        rf"""(cs_param(?:\.|\[['"])(?:{names})(?:['"]\])?) \|\| (?:atob\()?(["'])[^"'\n]*\2\)?""", r"\1 || ''", text
    )
    left = re.search(r"""eyJ[\w-]{20}|Basic [\w+/=]{12}|(?:key|token|secret)\w*['"]?\s*[:=][^;\n]*['"][\w-]{20,}['"]""", text)
    if left:
        raise SystemExit(f"import_bpc: a login? {text[left.start() - 80 : left.end()]!r}")
    return text


def rules_without_logins(value):
    if isinstance(value, dict):
        return {k: rules_without_logins(v) for k, v in value.items() if k.lower() not in LOGINS}
    return [rules_without_logins(v) for v in value] if isinstance(value, list) else value


def main():
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    src = Path(sys.argv[1])
    manifest = json.loads((src / "manifest.json").read_text())
    sites_js = (src / "sites.js").read_text()
    background = (src / "background.js").read_text()

    sites, _ = literal_after(sites_js, "var defaultSites =")
    # the Chromium edition's New York Post rule (sites.js: `if (ext_chromium)`)
    nyp_title, _ = literal_after(sites_js, "var nyp_title =")
    old_nyp = sites.get(nyp_title, {})
    nyp, _ = literal_after(
        sites_js, "defaultSites[nyp_title] =", {"defaultSites[nyp_title]['cs_param']": old_nyp.get("cs_param")}
    )
    sites[nyp_title] = nyp

    custom_flex_not, _ = literal_after(sites_js, "var custom_flex_not =")
    nofix, _ = literal_after(sites_js, "var nofix_sites_obj =")
    restrictions, _ = literal_after(background, "var restrictions =")

    checked("cs_local", between(background, "let cs_local = 'en';", "let cs_local_file"))
    checked(
        "restriction_loops",
        between(background, "for (let domain of grouped_sites['###_au_news_corp'])", "// Don't remove cookies"),
    )
    m = re.search(r"var set_var_sites = (\[[^\]]*\])\.concat\(grouped_sites\['([^']+)'\]\);", background)
    if not m:
        raise SystemExit("import_bpc: set_var_sites changed")
    set_var_sites = Parser(m.group(1)).value()
    set_var_group = m.group(2)

    rules = {
        "version": manifest["version"],
        "sites": sites,
        "restrictions": restrictions,
        "custom_flex_not": custom_flex_not,
        "nofix_sites": sorted({d for v in nofix.values() for d in v}
                              | set(custom_flex_not["###_wp_leaky_paywall"])
                              | set(custom_flex_not["###_uk_axate.io"])),
        "set_var_sites": set_var_sites,
        "set_var_group": set_var_group,
    }
    if "--learn" in sys.argv:
        return

    if OUT.exists():
        shutil.rmtree(OUT)
    (OUT / "cs_local").mkdir(parents=True)
    (OUT / "lib").mkdir()
    (OUT / "rules.json").write_text(json.dumps(rules_without_logins(rules), indent=1, ensure_ascii=False) + "\n")
    for name in ["sites_updated.json", "LICENSE", "lib/purify.min.js"]:
        shutil.copyfile(src / name, OUT / name)
    for name in ["contentScript.js", "contentScript_once.js", "contentScript_once_var.js"]:
        (OUT / name).write_text(without_logins((src / name).read_text()))
    for f in sorted((src / "cs_local").glob("contentScript_*.js")):
        (OUT / "cs_local" / f.name).write_text(without_logins(f.read_text()))
    print(f"BPC {manifest['version']}: {len(sites)} rules, {len(restrictions)} restrictions -> {OUT}")


main()
