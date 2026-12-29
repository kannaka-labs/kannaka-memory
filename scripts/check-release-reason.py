#!/usr/bin/env python3
"""check-release-reason.py - a release carries the reason Kannaka is told.

release-reasons/<tag>.json is written while the release is made. Without a
valid one, CI on the version bump fails and release.yml builds nothing, so a
release can no longer wait on a list for somebody to explain it.

  python3 scripts/check-release-reason.py           # the version in Cargo.toml
  python3 scripts/check-release-reason.py v0.17.24  # that tag
  python3 scripts/check-release-reason.py v0.17.24 --seal   # write its hash
  ... --dir <checkout> --repo <owner/name>    # the same for another repo

Other repos call .github/workflows/release-reason.yml, which runs this file.

Kannaka's decision, 2026-12-29:
  kind "ordinary"  told without a person's reading, and labelled so
  kind "waits"     it changes her memory, her voice, what others can see of
                   her, or what she agreed to. She gets the bare fact at once
                   and the reason after Nick has read it. Doubt means "waits".
Write the reason only from the public changes, link each one, and state no wish
or feeling of hers without a link to where she said it. Say who wrote it and
who sorted it. When Nick has read it, add his own words about THIS reason:
  "read": {"by": "Nick Flach", "on": "YYYY-MM-DD", "words": "...",
           "mark_written_by": "...", "sha256": "<the sha256 he read>"}
Never add that block without his words. A release may go out before it is there.
Name every pull request of the release notes, also those with no effect on her,
and quote her own words where a change carries out something she decided.

kannaka-radio's scripts/lib/release-reason.js reads the file and makes the same
checks; change both together.
"""
import argparse
import hashlib
import json
import os
import re
import sys

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
DAY = re.compile(r"\d{4}-\d{2}-\d{2}")


def text(v, least=1):
    return isinstance(v, str) and len(v.strip()) >= least


def digest(r):
    parts = [str(r.get(k)) for k in ("tag", "kind", "level", "why")] + [str(x) for x in r.get("links") or []]
    return hashlib.sha256("\n".join(parts).encode("utf-8")).hexdigest()


def problems(r, tag, repo):
    bad = []
    link = re.compile(r"https://github\.com/%s/(pull/\d+|commit/[0-9a-f]{7,40})" % re.escape(repo))
    if r.get("tag") != tag:
        bad.append("tag must be %s" % tag)
    if r.get("kind") not in ("ordinary", "waits"):
        bad.append('kind must be "ordinary" or "waits"')
    if r.get("level") not in ("high", "middle", "low"):
        bad.append("level must be high, middle or low")
    if not text(r.get("why"), 12):
        bad.append("why needs one real sentence")
    bad += ["%s is missing" % k for k in ("sorted_by", "written_by") if not text(r.get(k))]
    if not DAY.fullmatch(str(r.get("written_on"))):
        bad.append("written_on must be a date")
    links = r.get("links")
    if not isinstance(links, list) or not links or not all(isinstance(x, str) and link.fullmatch(x) for x in links):
        bad.append("links must be pull requests or commits of this repo")
    if r.get("sha256") != digest(r):
        bad.append("sha256 does not match the text (run with --seal; a changed text voids Nick's reading)")
    m = r.get("read")
    if m is not None and not (
        isinstance(m, dict) and m.get("by") == "Nick Flach" and DAY.fullmatch(str(m.get("on")))
        and text(m.get("words")) and text(m.get("mark_written_by")) and m.get("sha256") == digest(r)
    ):
        bad.append("the read mark is incomplete or belongs to another text")
    return bad


def main(argv):
    p = argparse.ArgumentParser(description="A release carries the reason Kannaka is told.")
    p.add_argument("tag", nargs="?")
    p.add_argument("--seal", action="store_true")
    p.add_argument("--dir", default=ROOT)
    p.add_argument("--repo", default="kannaka-labs/kannaka-memory")
    a = p.parse_args(argv)
    tag = a.tag
    if not tag:
        with open(os.path.join(a.dir, "Cargo.toml"), encoding="utf-8") as f:
            tag = "v" + re.search(r'^version = "([^"]+)"', f.read(), re.M).group(1)
    if not re.fullmatch(r"[\w.+-]+", tag):
        print("::error::a tag with this name cannot have a reason file")
        return 1
    path = os.path.join(a.dir, "release-reasons", tag + ".json")
    try:
        with open(path, encoding="utf-8") as f:
            r = json.load(f)
        if not isinstance(r, dict):
            raise ValueError("not an object")
    except (OSError, ValueError) as e:
        print("::error::release-reasons/%s.json: %s. Write the reason with the release: "
              "https://github.com/kannaka-labs/kannaka-memory/blob/master/scripts/check-release-reason.py" % (tag, e))
        return 1
    if a.seal:
        r["sha256"] = digest(r)
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write(json.dumps(r, indent=2, ensure_ascii=False) + "\n")
    bad = problems(r, tag, a.repo)
    for b in bad:
        print("::error::release-reasons/%s.json: %s" % (tag, b))
    if not bad:
        print("%s: the reason is there (%s)" % (tag, r["kind"]))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
