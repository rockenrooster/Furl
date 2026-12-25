"""The test data that everybody measures with, and what it is for. `bench/sets.json` lists the sets, tools/corpora.py makes, checks and restores them.

tune    changes may be tried and chosen with these
check   only to see whether a change that was chosen with the others holds here as well: whoever looks at them while choosing spoils them
"""
import json, os

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# Where the sets lie: on an ordinary disk, never in a pool, as programs that are being worked on read them.
DATA = os.environ.get("FURL_DATA", "S:/furl-test")
LAB = os.environ.get("FURL_LAB", os.path.join(DATA, "lab"))


def load():
    with open(os.path.join(ROOT, "bench", "sets.json"), encoding="utf-8") as f:
        return json.load(f)["sets"]


def path_of(name, sets=None):
    return os.path.join(DATA, (sets or load())[name]["path"]).replace("\\", "/")


def chosen(names, sets, usual):
    """Sets by name, by the beginning of their names with a star at the end, or by role."""
    if not names:
        return [n for n, s in sets.items() if usual(s)]
    out = []
    for word in names.split(","):
        found = [n for n, s in sets.items() if n == word or (word.endswith("*") and n.startswith(word[:-1])) or s["role"] == word]
        if not found:
            raise SystemExit(f"there is no set {word}: {', '.join(sets)}")
        out += [n for n in found if n not in out]
    return out
