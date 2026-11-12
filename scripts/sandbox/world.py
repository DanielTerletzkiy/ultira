#!/usr/bin/env python3
"""Generates a sandboxed Ultira world:

  SBX/world.json         everything the fake services (mock.py) serve: Jira, Bitbucket, GitHub,
                         the Claude Code sessions sbx starts, and the timeline of world events
  SBX/home/              the fake $HOME: git repos under Projects/, JetBrains/VS Code history,
                         ~/.claude, ~/.gitconfig, Applications -> the real ~/Applications (read-only)
  SBX/remotes/           bare repositories that pushes land in (Bitbucket "acme/…", GitHub "sam-rivera/…")
  SBX/bin/               stand-ins for open/osascript/pbcopy/gh/claude/ssh that only log to actions.log
  SBX/home/Library/Application Support/ultira/config.json + SBX/vault.json  (profile "configured")

    python3 world.py --sbx /…/target/sbx/NAME --profile fresh|configured

Normally run through `sbx new`. Python 3.9+ standard library only; git is /usr/bin/git.
"""

import argparse
import datetime as dt
import hashlib
import json
import os
import pwd
import re
import shutil
import sqlite3
import subprocess
import sys
import uuid
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.dont_write_bytecode = True  # keep scripts/sandbox free of __pycache__

import content as C  # noqa: E402
import repos as R  # noqa: E402
import sbxlib  # noqa: E402

GIT = "/usr/bin/git" if Path("/usr/bin/git").exists() else (shutil.which("git") or "git")
NS = uuid.UUID("6f1c3b52-8e0a-4a7d-9c1e-2b5d7a9e4f10")


def uid(*parts):
    return str(uuid.uuid5(NS, "/".join(map(str, parts))))


# ============================================================================================ time

def local_zone():
    try:
        from zoneinfo import ZoneInfo
        target = os.path.realpath("/etc/localtime")
        return ZoneInfo(target.split("/zoneinfo/", 1)[1])
    except Exception:
        return dt.datetime.now().astimezone().tzinfo


TZ = local_zone()
NOW = dt.datetime.now(TZ).replace(microsecond=0)


def workday(days):
    """The date `days` working days (Mon–Fri) before today; negative: after today; 0: today."""
    day, step = NOW.date(), (-1 if days > 0 else 1)
    for _ in range(abs(days)):
        day += dt.timedelta(days=step)
        while day.weekday() >= 5:
            day += dt.timedelta(days=step)
    return day


def t(days=0, at=None, hours=0, minutes=0):
    """`days` working days ago at `at` (HH:MM local), or hours/minutes ago.

    Counting working days keeps every event in order whatever weekday the world is generated on:
    t(3, …) is always before t(2, …), and nothing lands on a weekend. (Moving weekend dates to the
    Friday before made t(2, "10:41") older than t(3, "18:10") on Mondays to Wednesdays.)"""
    if at is not None:
        h, m = (int(x) for x in at.split(":"))
        second = int(hashlib.md5(f"{days}/{at}".encode()).hexdigest(), 16) % 60
        base = dt.datetime.combine(workday(days), dt.time(h, m, second), tzinfo=TZ)
        return min(base, NOW - dt.timedelta(minutes=1))
    return NOW - dt.timedelta(days=days, hours=hours, minutes=minutes)


def iso(x):
    return x.isoformat() if x is not None else None


# ============================================================================================ ADF

EMOJI = {
    ":warning:": ("atlassian-warning", "⚠️"), ":white_check_mark:": ("2705", "✅"), ":rocket:": ("1f680", "🚀"),
    ":thinking:": ("1f914", "🤔"), ":tada:": ("1f389", "🎉"), ":eyes:": ("1f440", "👀"), ":fire:": ("1f525", "🔥"),
    ":+1:": ("1f44d", "👍"), ":bug:": ("1f41b", "🐛"),
}

INLINE = re.compile(r"""
    (?P<code>`[^`\n]+`)
  | (?P<strong>\*\*(?=\S).+?(?<=\S)\*\*)
  | (?P<strike>~~(?=\S).+?(?<=\S)~~)
  | (?P<em>(?<![\w])_(?=\S).+?(?<=\S)_(?![\w]))
  | (?P<link>\[[^\]\n]+\]\([^)\s]+\))
  | (?P<mention>@\[[^\]\n]+\])
  | (?P<status>\{status:[a-z]+:[^}]+\})
  | (?P<date>\{date:[^}]+\})
  | (?P<color>\{color:\#[0-9a-fA-F]{6}\}.+?\{color\})
  | (?P<card><https?://[^>\s]+>)
  | (?P<emoji>:[a-z0-9_+]+:)
""", re.X)

BLOCK_START = re.compile(r"^(#{1,6} |[-*] |\d+\. |\[[ x]\] |<> |```|:::|> |---$|\||!media |<card )")


class Adf:
    """The markup described in content.py → Atlassian Document Format."""

    def __init__(self, account_ids):
        self.account_ids = account_ids  # display name → accountId
        self.counter = 0

    def local_id(self):
        self.counter += 1
        return uid("adf", self.counter)

    def doc(self, text):
        if text is None:
            return None
        lines = text.strip("\n").split("\n")
        return {"type": "doc", "version": 1, "content": self.blocks(lines)}

    # -- inline
    def inline(self, text, marks=()):
        nodes, pos = [], 0

        def plain(s):
            if s:
                node = {"type": "text", "text": s}
                if marks:
                    node["marks"] = [dict(m) for m in marks]
                nodes.append(node)

        for m in INLINE.finditer(text):
            plain(text[pos:m.start()])
            kind, s = m.lastgroup, m.group()
            if kind == "code":
                nodes.append({"type": "text", "text": s[1:-1], "marks": [{"type": "code"}] + [dict(x) for x in marks if x["type"] == "link"]})
            elif kind in ("strong", "strike"):
                nodes += self.inline(s[2:-2], marks + ({"type": kind},))
            elif kind == "em":
                nodes += self.inline(s[1:-1], marks + ({"type": "em"},))
            elif kind == "link":
                label, href = re.match(r"\[([^\]]+)\]\(([^)]+)\)", s).groups()
                nodes += self.inline(label, marks + ({"type": "link", "attrs": {"href": href}},))
            elif kind == "mention":
                name = s[2:-1]
                nodes.append({"type": "mention", "attrs": {"id": self.account_ids.get(name, uid("unknown", name)), "text": "@" + name, "accessLevel": ""}})
            elif kind == "status":
                _, color, label = s[1:-1].split(":", 2)
                nodes.append({"type": "status", "attrs": {"text": label, "color": color, "localId": self.local_id(), "style": ""}})
            elif kind == "date":
                nodes.append({"type": "date", "attrs": {"timestamp": str(self.date_millis(s[6:-1]))}})
            elif kind == "color":
                color, inner = re.match(r"\{color:(#[0-9a-fA-F]{6})\}(.+?)\{color\}", s).groups()
                nodes += self.inline(inner, marks + ({"type": "textColor", "attrs": {"color": color.lower()}},))
            elif kind == "card":
                nodes.append({"type": "inlineCard", "attrs": {"url": s[1:-1]}})
            elif kind == "emoji":
                if s in EMOJI:
                    eid, char = EMOJI[s]
                    nodes.append({"type": "emoji", "attrs": {"shortName": s, "id": eid, "text": char}})
                else:
                    plain(s)
            pos = m.end()
        plain(text[pos:])
        return nodes

    @staticmethod
    def date_millis(spec):
        """+5d / -3d working days from today (like t()), or YYYY-MM-DD: midnight UTC, like Jira's date nodes."""
        spec = spec.strip()
        if re.fullmatch(r"[+-]\d+d", spec):
            day = workday(-int(spec[:-1]))
        else:
            day = dt.date.fromisoformat(spec)
        return int(dt.datetime(day.year, day.month, day.day, tzinfo=dt.timezone.utc).timestamp() * 1000)

    def paragraph(self, lines):
        content = []
        for i, line in enumerate(lines):
            if i:
                content.append({"type": "hardBreak"})
            content += self.inline(line.strip())
        return {"type": "paragraph", "content": content}

    # -- blocks
    def blocks(self, lines):
        out, i = [], 0
        while i < len(lines):
            line = lines[i]
            s = line.strip()
            if not s:
                i += 1
                continue
            if s.startswith("```"):
                lang = s[3:].strip()
                j = i + 1
                while j < len(lines) and lines[j].strip() != "```":
                    j += 1
                node = {"type": "codeBlock", "content": [{"type": "text", "text": "\n".join(lines[i + 1:j])}]}
                if lang:
                    node["attrs"] = {"language": lang}
                out.append(node)
                i = j + 1
            elif s.startswith(":::") and len(s) > 3:
                kind = s[3:].strip()
                depth, j = 1, i + 1
                while j < len(lines):
                    inner = lines[j].strip()
                    if inner == ":::":
                        depth -= 1
                        if depth == 0:
                            break
                    elif inner.startswith(":::"):
                        depth += 1
                    j += 1
                body = self.blocks(lines[i + 1:j])
                if kind.startswith("expand"):
                    out.append({"type": "expand", "attrs": {"title": kind[6:].strip()}, "content": body})
                else:
                    out.append({"type": "panel", "attrs": {"panelType": kind}, "content": body})
                i = j + 1
            elif re.match(r"#{1,6} ", s):
                level = len(s) - len(s.lstrip("#"))
                out.append({"type": "heading", "attrs": {"level": level}, "content": self.inline(s[level + 1:])})
                i += 1
            elif s == "---":
                out.append({"type": "rule"})
                i += 1
            elif s.startswith("> "):
                j = i
                quoted = []
                while j < len(lines) and lines[j].strip().startswith(">"):
                    quoted.append(lines[j].strip()[1:].lstrip())
                    j += 1
                out.append({"type": "blockquote", "content": self.blocks(quoted)})
                i = j
            elif s.startswith("|"):
                j = i
                rows = []
                while j < len(lines) and lines[j].strip().startswith("|"):
                    rows.append([c.strip() for c in lines[j].strip().strip("|").split("|")])
                    j += 1
                header = len(rows) > 1 and all(re.fullmatch(r":?-+:?", c) for c in rows[1])
                if header:
                    rows.pop(1)
                table_rows = []
                for r, cells in enumerate(rows):
                    kind = "tableHeader" if header and r == 0 else "tableCell"
                    table_rows.append({"type": "tableRow", "content": [
                        {"type": kind, "attrs": {}, "content": [{"type": "paragraph", "content": self.inline(c)}]} for c in cells]})
                out.append({"type": "table", "attrs": {"isNumberColumnEnabled": False, "layout": "default", "localId": self.local_id()}, "content": table_rows})
                i = j
            elif re.match(r"\[[ x]\] ", s) or s.startswith("<> "):
                decision = s.startswith("<> ")
                j = i
                items = []
                while j < len(lines):
                    item = lines[j].strip()
                    if decision and item.startswith("<> "):
                        items.append({"type": "decisionItem", "attrs": {"localId": self.local_id(), "state": "DECIDED"}, "content": self.inline(item[3:])})
                    elif not decision and re.match(r"\[[ x]\] ", item):
                        items.append({"type": "taskItem", "attrs": {"localId": self.local_id(), "state": "DONE" if item[1] == "x" else "TODO"}, "content": self.inline(item[4:])})
                    else:
                        break
                    j += 1
                out.append({"type": "decisionList" if decision else "taskList", "attrs": {"localId": self.local_id()}, "content": items})
                i = j
            elif re.match(r"([-*]|\d+\.) ", s):
                node, i = self.list(lines, i, len(line) - len(line.lstrip()))
                out.append(node)
            elif s.startswith("!media "):
                name = s[7:].strip()
                out.append({"type": "mediaSingle", "attrs": {"layout": "center"}, "content": [
                    {"type": "media", "attrs": {"id": uid("media", name), "type": "file", "collection": "", "width": 1440, "height": 900, "alt": name}}]})
                i += 1
            elif s.startswith("<card "):
                out.append({"type": "blockCard", "attrs": {"url": s[6:].rstrip(">").strip()}})
                i += 1
            else:
                j = i
                para = []
                while j < len(lines) and lines[j].strip() and (j == i or not BLOCK_START.match(lines[j].strip())):
                    para.append(lines[j])
                    j += 1
                out.append(self.paragraph(para))
                i = j
        return out

    def list(self, lines, i, indent):
        ordered = bool(re.match(r"\d+\. ", lines[i].strip()))
        items = []
        while i < len(lines):
            line = lines[i]
            s = line.strip()
            ind = len(line) - len(line.lstrip())
            is_item = re.match(r"([-*]|\d+\.) ", s)
            if not s or not is_item or ind < indent:
                break
            if ind > indent:
                sub, i = self.list(lines, i, ind)
                if items:
                    items[-1]["content"].append(sub)
                continue
            if bool(re.match(r"\d+\. ", s)) != ordered:
                break
            text = re.sub(r"^([-*]|\d+\.) ", "", s)
            items.append({"type": "listItem", "content": [{"type": "paragraph", "content": self.inline(text)}]})
            i += 1
        node = {"type": "orderedList" if ordered else "bulletList", "content": items}
        if ordered:
            node["attrs"] = {"order": 1}
        return node, i


# ============================================================================================ git

AUTHORS = {key: (p["name"], p["email"]) for key, p in C.PEOPLE.items()}
AUTHORS["dependabot"] = ("dependabot[bot]", "49699333+dependabot[bot]@users.noreply.github.com")
AUTHORS["github"] = ("GitHub", "noreply@github.com")


class Actor:
    """A working copy that commits as anyone at any time."""

    def __init__(self, world, repo, path):
        self.w, self.r, self.path = world, repo, Path(path)

    def git(self, *args, who=None, at=None, committer=None, check=True):
        return self.w.git(self.path, *args, who=who, at=at, committer=committer, check=check)

    def write(self, files):
        for rel, text in files.items():
            target = self.path / rel
            if text is None:
                if target.exists():
                    target.unlink()
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(text, encoding="utf-8")
            if rel.endswith(".sh"):
                target.chmod(0o755)

    def after_head(self, at):
        """Commit times never go back in time from the parent."""
        stamp = self.git("log", "-1", "--format=%ct", check=False).strip()
        if stamp.isdigit():
            parent = dt.datetime.fromtimestamp(int(stamp), TZ)
            if at <= parent:
                at = parent + dt.timedelta(minutes=7)
        return at

    def commit(self, who, at, message, files=None):
        if files:
            self.write(files)
        self.git("add", "-A")
        empty = not self.git("status", "--porcelain").strip()
        if empty:
            print(f"world: warning: nothing changed for {self.r.name}: {message.splitlines()[0]}", file=sys.stderr)
        self.git("commit", "-q", "--no-verify", *(["--allow-empty"] if empty else []), "-m", message, who=who, at=self.after_head(at))
        return self.tip("HEAD")

    def tip(self, ref):
        return self.git("rev-parse", ref).strip()

    def current(self):
        return self.git("rev-parse", "--abbrev-ref", "HEAD").strip()

    def branch(self, name, start=None):
        """Team: a new branch from the default branch (or `start`) and switch to it."""
        self.git("switch", "-q", "-c", name, start or self.r.default)

    def switch(self, name):
        self.git("switch", "-q", name)

    def push(self, name):
        self.git("push", "-q", "origin", name)

    def push_tags(self):
        self.git("push", "-q", "origin", "--tags")

    def tag(self, name, who, at, message):
        self.git("tag", "-a", name, "-m", message, who=who, at=at)

    def merge_pr(self, number):
        """Merges a pull request the way the provider does, pushes, deletes the source branch."""
        pr = self.w.pr_spec(self.r, number)
        src, dst = pr["source"], pr["destination"]
        self.r.tips[src] = self.tip(src)
        subjects = [s for s in self.git("log", "--reverse", "--format=%s", f"{dst}..{src}").splitlines() if s]
        self.switch(dst)
        if self.r.provider == "github":
            message = f"Merge pull request #{number} from {self.r.owner}/{src}\n\n{pr['title']}"
            who, committer = "sam", "github"
        else:
            approvers = [C.PEOPLE[rv["user"]]["name"] for rv in pr["reviewers"] if rv["state"] == "approved"]
            message = f"Merged in {src} (pull request #{number})\n\n{pr['title']}\n\n" + "\n\n".join(f"* {s}" for s in subjects)
            if approvers:
                message += "\n\n" + "\n".join(f"Approved-by: {a}" for a in approvers)
            who = committer = pr.get("closed_by") or pr["author"]
        at = self.after_head(pr["updated"])
        self.git("merge", "--no-ff", "-q", "-m", message, src, who=who, at=at, committer=committer)
        self.r.merged[number] = {"merge_commit": self.tip("HEAD"), "source_commit": self.r.tips[src]}
        self.push(dst)
        self.git("push", "-q", "origin", "--delete", src)
        self.git("branch", "-q", "-D", src)

    # -- Sam's clone
    def track(self, branch):
        self.git("branch", "-q", "--track", branch, f"origin/{branch}")

    def gone(self, branch, sha=None):
        """A local branch whose upstream was deleted after its PR merged (`git fetch --prune` ran)."""
        self.git("branch", "-q", "--no-track", branch, sha or self.r.tips[branch])
        self.git("config", f"branch.{branch}.remote", "origin")
        self.git("config", f"branch.{branch}.merge", f"refs/heads/{branch}")

    def local_branch(self, name, start):
        self.git("branch", "-q", "--no-track", name, start)

    def reset_branch(self, name, sha):
        if self.current() == name:
            self.git("reset", "-q", "--hard", sha)
        else:
            self.git("branch", "-q", "-f", name, sha)

    def worktree(self, rel, branch=None, start=None, detach=None, delete_folder=False):
        path = self.w.projects / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        if detach:
            self.git("worktree", "add", "-q", "--detach", str(path), detach)
        elif start:
            self.git("worktree", "add", "-q", "-b", branch, str(path), start)
        else:
            self.git("worktree", "add", "-q", str(path), branch)
        if delete_folder:
            self.r.delete_later.append(path)
        return Actor(self.w, self.r, path)

    def exclude(self, pattern):
        info = self.path / ".git" / "info"
        info.mkdir(parents=True, exist_ok=True)
        current = (info / "exclude").read_text() if (info / "exclude").exists() else ""
        if pattern not in current.splitlines():
            (info / "exclude").write_text(current + ("" if current.endswith("\n") or not current else "\n") + pattern + "\n")


class RepoBuild:
    """One repository: bare remote, a team working copy writing its history, Sam's clone."""

    def __init__(self, world, provider, owner, name, default):
        self.w, self.provider, self.owner, self.name, self.default = world, provider, owner, name, default
        if provider == "github":
            self.bare = world.remotes / "github" / owner / f"{name}.git"
            self.remote_url = f"git@github.com:{owner}/{name}.git"
            self.push_prefix, self.push_base = f"git@github.com:{owner}/", str(world.remotes / "github" / owner) + "/"
        else:
            self.bare = world.remotes / owner / f"{name}.git"
            self.remote_url = f"git@bitbucket.org:{owner}/{name}.git"
            self.push_prefix, self.push_base = f"git@bitbucket.org:{owner}/", str(world.remotes / owner) + "/"
        self.local_path = world.projects / name
        self.builder = world.sbx / "tmp" / "build" / name
        self.tips, self.marks, self.merged, self.delete_later = {}, {}, {}, []
        self.index_time = None
        self.bare.parent.mkdir(parents=True, exist_ok=True)
        world.git(world.sbx, "init", "-q", "--bare", "-b", default, str(self.bare))
        self.builder.mkdir(parents=True, exist_ok=True)
        world.git(self.builder, "init", "-q", "-b", default)
        world.git(self.builder, "remote", "add", "origin", str(self.bare))
        self.team = Actor(world, self, self.builder)
        self.local = None

    def mark(self, name, sha):
        self.marks[name] = sha

    def last_used(self, when):
        self.index_time = when

    def clone(self):
        self.w.git(self.w.projects, "clone", "-q", str(self.bare), str(self.local_path))
        self.local = Actor(self.w, self, self.local_path)
        return self.local

    def finish(self):
        L = self.local
        L.git("remote", "set-url", "origin", self.remote_url)
        L.git("config", f"url.{self.push_base}.pushInsteadOf", self.push_prefix)
        L.git("config", "core.sshCommand", str(self.w.bin / "git-ssh"))
        L.git("config", "ssh.variant", "ssh")
        L.git("reflog", "expire", "--expire=now", "--all")
        for path in self.delete_later:
            shutil.rmtree(path)
        shutil.rmtree(self.builder)
        if self.index_time:
            stamp = self.index_time.timestamp()
            os.utime(self.local_path / ".git" / "index", (stamp, stamp))


# ============================================================================================ world

class World:
    def __init__(self, sbx, profile, real_home):
        self.sbx = Path(sbx).resolve()
        self.profile = profile
        self.real_home = real_home
        self.home = self.sbx / "home"
        self.projects = self.home / "Projects"
        self.remotes = self.sbx / "remotes"
        self.bin = self.sbx / "bin"
        self.people = self.identities()
        self.adf = Adf({p["name"]: p["jira_account_id"] for p in self.people.values()})
        self.prs = C.pull_requests(t)
        self.gh_prs = C.github_pull_requests(t)

    # ---------------------------------------------------------------- helpers
    def git(self, cwd, *args, who=None, at=None, committer=None, check=True):
        env = {
            "HOME": str(self.home), "PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "LANG": "en_US.UTF-8", "LC_ALL": "en_US.UTF-8",
            "GIT_CONFIG_NOSYSTEM": "1", "GIT_TERMINAL_PROMPT": "0", "GIT_OPTIONAL_LOCKS": "0",
        }
        if who:
            name, email = AUTHORS[who]
            cname, cemail = AUTHORS[committer or who]
            env.update(GIT_AUTHOR_NAME=name, GIT_AUTHOR_EMAIL=email, GIT_COMMITTER_NAME=cname, GIT_COMMITTER_EMAIL=cemail)
        if at is not None:
            env.update(GIT_AUTHOR_DATE=at.isoformat(), GIT_COMMITTER_DATE=at.isoformat())
        out = subprocess.run([GIT, *args], cwd=str(cwd), env=env, capture_output=True, text=True)
        if check and out.returncode != 0:
            raise SystemExit(f"world: git {' '.join(args)} failed in {cwd}:\n{out.stderr.strip()}")
        return out.stdout

    def pr_spec(self, repo, number):
        if repo.provider == "github":
            p = next(p for p in self.gh_prs if p["repo"] == f"{repo.owner}/{repo.name}" and p["number"] == number)
            return {"title": p["title"], "source": p["head"], "destination": p["base"], "updated": p["updated"], "author": "sam", "reviewers": []}
        return next(p for p in self.prs if p["repo"] == repo.name and p["id"] == number)

    def identities(self):
        people = {}
        for key, p in C.PEOPLE.items():
            bot = p.get("bot", False)
            account = ("557058:" if bot else "712020:") + uid("jira", key)
            people[key] = {
                "key": key, "name": p["name"], "email": p["email"], "bot": bot, "tz": p.get("tz", "UTC"),
                "jira_account_id": account, "bb_uuid": "{" + uid("bitbucket", key) + "}", "bb_account_id": account,
                "bb_nickname": p["name"] if not bot else "acme-pipelines", "github": p.get("github"),
            }
        return people

    # ---------------------------------------------------------------- build
    def build(self):
        for d in (self.home, self.projects, self.remotes, self.bin, self.sbx / "shots", self.sbx / "tmp"):
            d.mkdir(parents=True, exist_ok=True)
        self.write_stubs()
        self.write_gitconfig()
        repos = self.build_repos()
        self.write_ide_history()
        self.write_claude_home()
        self.write_profile()
        world = self.world_json(repos)
        sbxlib.write_json(self.sbx / "world.json", world)
        (self.sbx / "actions.log").touch()
        return world

    def write_stubs(self):
        sbx = str(self.sbx)
        log = (f'stamp() {{ date +%Y-%m-%dT%H:%M:%S%z | sed -E "s/([+-][0-9]{{2}})([0-9]{{2}})$/\\1:\\2/"; }}\n'
               f'record() {{ printf "%s\\t%s\\t%s\\n" "$(stamp)" "$1" "$2" >> "{sbx}/actions.log"; }}\n')

        def stub(name, body):
            path = self.bin / name
            path.write_text(f"#!/bin/bash\n# Sandbox stand-in for `{name}`: nothing outside the sandbox happens, the call is logged.\n{log}{body}\n")
            path.chmod(0o755)

        for name in ("open", "osascript", "code", "cursor", "zed", "idea", "webstorm", "goland", "pycharm", "say", "afplay", "terminal-notifier"):
            stub(name, f'record exec "{name} $*"\nexit 0')
        stub("pbcopy", 'text=$(cat)\nrecord exec "pbcopy ${text:0:300}"\nexit 0')
        stub("gh", 'record exec "gh $*"\necho "You are not logged into any GitHub hosts. To log in, run: gh auth login" >&2\nexit 1')
        claude = ('record exec "claude $*"\n'
                  'case "$1 $2" in\n'
                  '  "mcp add") echo "Added stdio MCP server $5 with command: ${*:7} to user config"; echo "File modified: $HOME/.claude.json";;\n'
                  '  "mcp remove") echo "Removed MCP server $5 from user config";;\n'
                  '  "mcp list") echo "No MCP servers configured.";;\n'
                  f'  *) if [ "$1" = "--version" ]; then echo "{sbxlib.CLAUDE_VERSION} (Claude Code)"; else echo "claude (sandbox stand-in): nothing was started" >&2; fi;;\n'
                  'esac\nexit 0')
        stub("claude", claude)
        local_bin = self.home / ".local" / "bin"
        local_bin.mkdir(parents=True, exist_ok=True)
        shutil.copy2(self.bin / "claude", local_bin / "claude")
        # ssh for git: serves bitbucket.org/github.com repositories from SBX/remotes, never the network.
        ssh = f'''host=""; cmd=""
while [ $# -gt 0 ]; do
  case "$1" in
    -p|-o|-i|-l|-F|-J|-E) shift 2;;
    -G) exit 1;;
    -*) shift;;
    *) if [ -z "$host" ]; then host="$1"; shift; else cmd="$*"; break; fi;;
  esac
done
host="${{host#*@}}"
verb="${{cmd%% *}}"
path=$(printf '%s' "${{cmd#* }}" | tr -d "'\\""); path="${{path#/}}"; path="${{path#\\~/}}"
case "$host" in
  bitbucket.org|ssh.bitbucket.org|altssh.bitbucket.org) local="{sbx}/remotes/$path";;
  github.com|ssh.github.com) local="{sbx}/remotes/github/$path";;
  *) record git-ssh "refused $host $cmd"; echo "ssh: connect to host $host port 22: no network in the sandbox" >&2; exit 255;;
esac
case "$verb" in
  git-upload-pack|git-receive-pack|git-upload-archive) ;;
  *) record git-ssh "refused $host $cmd"; echo "sandbox ssh: only git transport is available" >&2; exit 255;;
esac
if [ ! -d "$local" ]; then
  record git-ssh "missing $host:$path"
  echo "ERROR: Repository not found." >&2
  echo "The requested repository either does not exist or you do not have access." >&2
  exit 128
fi
record git-ssh "$verb $host:$path"
exec /usr/bin/git "${{verb#git-}}" "$local"'''
        stub("git-ssh", ssh)
        shutil.copy2(self.bin / "git-ssh", self.bin / "ssh")

    def write_gitconfig(self):
        sam = self.people["sam"]
        lines = [
            "[user]", f"\tname = {sam['name']}", f"\temail = {sam['email']}",
            "[init]", "\tdefaultBranch = main",
            "[pull]", "\trebase = false",
            "[core]", f"\tsshCommand = {self.bin / 'git-ssh'}", "\texcludesFile = ~/.gitignore_global",
            "[ssh]", "\tvariant = ssh",
            f'[url "{self.remotes / C.WORKSPACE}/"]', f"\tpushInsteadOf = git@bitbucket.org:{C.WORKSPACE}/",
            f'[url "{self.remotes / "github" / "sam-rivera"}/"]', "\tpushInsteadOf = git@github.com:sam-rivera/",
            "[alias]", "\tst = status -sb", "\tlg = log --oneline --graph --decorate -20",
        ]
        (self.home / ".gitconfig").write_text("\n".join(lines) + "\n")
        (self.home / ".gitignore_global").write_text(".DS_Store\n.idea/workspace.xml\n*.swp\n")

    def build_repos(self):
        built = {}
        for name, info in C.REPOS.items():
            r = RepoBuild(self, "bitbucket", C.WORKSPACE, name, info["default"])
            R.BUILDERS[name](r, t)
            r.finish()
            built[name] = r
        r = RepoBuild(self, "github", "sam-rivera", "dotfiles", "main")
        R.build_dotfiles(r, t)
        r.finish()
        built["dotfiles"] = r
        shutil.rmtree(self.sbx / "tmp" / "build", ignore_errors=True)
        return built

    def write_ide_history(self):
        support = self.home / "Library" / "Application Support"
        jetbrains = {
            ("WebStorm2025.2", "WS", "WS-252.26830.93"): [("web-shop", t(minutes=50), "CouponField.tsx"), ("design-system", t(6, "17:05"), "Button.tsx")],
            ("GoLand2025.2", "GO", "GO-252.26830.102"): [("payments-api", t(hours=3), "retry.go")],
        }
        for (folder, code, build), projects in jetbrains.items():
            entries = []
            for name, opened, file in projects:
                ms = int(opened.timestamp() * 1000)
                entries.append(f"""        <entry key="$USER_HOME$/Projects/{name}">
          <value>
            <RecentProjectMetaInfo frameTitle="{name} – {file}" opened="false" projectWorkspaceId="{uid('ws', name)[:26]}">
              <option name="activationTimestamp" value="{ms}" />
              <option name="binFolder" value="$APPLICATION_HOME_DIR$/bin" />
              <option name="build" value="{build}" />
              <option name="buildTimestamp" value="1756857600000" />
              <frame x="0" y="38" width="1512" height="944" />
              <option name="productionCode" value="{code}" />
              <option name="projectOpenTimestamp" value="{ms - 3_600_000}" />
            </RecentProjectMetaInfo>
          </value>
        </entry>""")
            xml = f"""<application>
  <component name="RecentProjectsManager">
    <option name="additionalInfo">
      <map>
{chr(10).join(entries)}
      </map>
    </option>
    <option name="lastOpenedProject" value="$USER_HOME$/Projects/{projects[0][0]}" />
  </component>
</application>
"""
            path = support / "JetBrains" / folder / "options" / "recentProjects.xml"
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(xml)
        # VS Code: dotfiles and infra-ansible, newest first; Ultira dates the newest by the db's mtime.
        db = support / "Code" / "User" / "globalStorage" / "state.vscdb"
        db.parent.mkdir(parents=True, exist_ok=True)
        conn = sqlite3.connect(str(db))
        conn.execute("CREATE TABLE IF NOT EXISTS ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB)")
        recents = {"entries": [{"folderUri": (self.projects / n).as_uri()} for n in ("dotfiles", "infra-ansible")]}
        conn.execute("INSERT INTO ItemTable VALUES (?, ?)", ("history.recentlyOpenedPathsList", json.dumps(recents)))
        conn.commit()
        conn.close()
        stamp = t(2, "19:40").timestamp()
        os.utime(db, (stamp, stamp))
        # Toolbox-installed IDEs live in ~/Applications: link the real one (only ever read).
        apps = self.real_home / "Applications"
        if apps.is_dir():
            os.symlink(apps, self.home / "Applications")

    def write_claude_home(self):
        claude = sbxlib.claude_home(self.sbx)
        (claude / "sessions").mkdir(parents=True, exist_ok=True)
        (claude / "projects").mkdir(parents=True, exist_ok=True)

    def write_profile(self):
        if self.profile != "configured":
            return
        sam = self.people["sam"]
        site = C.SITE
        config = {
            "jira": {"site": site, "email": sam["email"]},
            "context_issue": None,
            "bitbucket_cloud_login": sam["email"],
            "bitbucket_server_url": None,
            "github_use_gh": False,
            "accent": None,
            "open_counts": {str(self.projects / "web-shop"): 14, str(self.projects / "payments-api"): 9, str(self.projects / "infra-ansible"): 3},
            "notifications": True,
            "refresh_secs": 60,
            "agents": {"tool": "claude", "launch": "desktop", "terminal": "iterm2", "stalled_minutes": 10, "notify": "cli"},
            "dormant_days": 90,
        }
        path = self.home / "Library" / "Application Support" / "ultira" / "config.json"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(config, indent=2))
        token = lambda seed: "ATATT3xFfGF0" + hashlib.sha256(seed.encode()).hexdigest()[:40].upper() + "=" + hashlib.md5(seed.encode()).hexdigest()[:8].upper()  # noqa: E731
        vault = {f"jira:{site}:{sam['email']}": token("jira"), f"bitbucket-cloud:{sam['email']}": token("bitbucket")}
        (self.sbx / "vault.json").write_text(json.dumps(vault))

    # ---------------------------------------------------------------- world.json
    def world_json(self, repos):
        issues = sorted(C.issues(t), key=lambda i: i["created"])
        comment_id = 10500
        jira_issues = []
        for n, issue in enumerate(issues):
            comments = []
            for c in sorted(issue["comments"], key=lambda c: c["created"]):
                comment_id += 1
                comments.append({"id": str(comment_id), "author": c["author"], "created": iso(c["created"]), "updated": iso(c["created"]), "body": self.adf.doc(c["body"])})
            watchers = list(dict.fromkeys([*issue["watchers"], issue["reporter"], *( [issue["assignee"]] if issue["assignee"] else []), *[c["author"] for c in issue["comments"]]]))
            jira_issues.append({**issue, "id": str(10100 + n), "created": iso(issue["created"]), "updated": iso(issue["updated"]),
                                "description": self.adf.doc(issue["description"]), "comments": comments,
                                "watchers": [w for w in watchers if not self.people[w]["bot"]]})
        spaces = []
        for s in C.SPACES:
            space = dict(s)
            space["archived_at"] = iso(t(s["archived_days"], "10:00")) if s.get("archived") else None
            space.pop("archived_days", None)
            space.setdefault("archived", False)
            spaces.append(space)

        prs = []
        for p in self.prs:
            r = repos[p["repo"]]
            merged = r.merged.get(p["id"], {})
            source_commit = merged.get("source_commit") or self.git(r.bare, "rev-parse", f"refs/heads/{p['source']}", check=False).strip() or None
            # `commented`: the world's comments were all made by then; the timeline's come later.
            prs.append({**p, "created": iso(p["created"]), "updated": iso(p["updated"]), "commented": iso(p["updated"]),
                        "closed": iso(p["updated"]) if p["state"] in ("MERGED", "DECLINED") else None,
                        "reviewers": [{**rv, "at": iso(rv["at"])} for rv in p["reviewers"]],
                        "source_commit": source_commit, "merge_commit": merged.get("merge_commit")})
        gh_prs = []
        dot = repos["dotfiles"]
        for p in self.gh_prs:
            merged = dot.merged.get(p["number"], {})
            head_sha = merged.get("source_commit") or self.git(dot.bare, "rev-parse", f"refs/heads/{p['head']}", check=False).strip() or None
            gh_prs.append({**p, "created": iso(p["created"]), "updated": iso(p["updated"]), "commented": iso(p["updated"]), "head_sha": head_sha,
                           "merge_commit": merged.get("merge_commit"), "closed": iso(p["updated"]) if p["state"] == "closed" else None})

        agents = []
        for a in C.agents(self.projects):
            agents.append({**a, "sessionId": uid("session", a["id"]), "hostSessionId": "local_" + uid("host", a["id"]) if a["entrypoint"] == "claude-desktop" else None})

        timeline = []
        next_issue_id = 10100 + len(issues)
        for event in C.timeline():
            ops = []
            for op in event["ops"]:
                op = dict(op)
                if op["op"] == "jira_comment":
                    op["body"] = self.adf.doc(op["body"])
                elif op["op"] == "jira_create":
                    issue = dict(op["issue"])
                    issue["id"] = str(next_issue_id)
                    next_issue_id += 1
                    issue["description"] = self.adf.doc(issue["description"])
                    issue["watchers"] = list(dict.fromkeys([*issue["watchers"], issue["reporter"], issue["assignee"]]))
                    op["issue"] = issue
                elif op["op"] == "pr_create":
                    op["pr"] = dict(op["pr"])
                ops.append(op)
            timeline.append({**event, "ops": ops})

        return {
            "version": 1, "id": str(uuid.uuid4()), "generated": iso(NOW), "profile": self.profile, "sbx": str(self.sbx),
            "home": str(self.home), "projects": str(self.projects), "me": C.ME, "people": self.people,
            "jira": {"site": C.SITE, "spaces": spaces, "issues": jira_issues,
                     "history": [[k, iso(at)] for k, at in C.history(t)],
                     "next_issue_id": next_issue_id, "next_comment_id": comment_id + 1000},
            "bitbucket": {
                "workspace": {"slug": C.WORKSPACE, "name": "Acme", "uuid": "{" + uid("workspace", C.WORKSPACE) + "}"},
                "repos": {name: {**info, "uuid": "{" + uid("repo", name) + "}", "bare": str(repos[name].bare), "full_name": f"{C.WORKSPACE}/{name}"}
                          for name, info in C.REPOS.items()},
                "prs": prs,
            },
            "github": {
                "user": {"login": "sam-rivera", "id": 48213907, "name": self.people["sam"]["name"], "email": None},
                "repos": {full: {**info, "id": 812734561, "bare": str(repos["dotfiles"].bare), "owner": full.split("/")[0], "name": full.split("/")[1]}
                          for full, info in C.GITHUB_REPOS.items()},
                "prs": gh_prs,
            },
            "agents": agents,
            "timeline": timeline,
        }


def main():
    parser = argparse.ArgumentParser(description="Generate a sandboxed Ultira world (normally via `sbx new`).")
    parser.add_argument("--sbx", required=True, help="sandbox directory (created; must not exist or be empty)")
    parser.add_argument("--profile", choices=["fresh", "configured"], default="configured")
    args = parser.parse_args()
    sbx = Path(args.sbx).resolve()
    if sbx.exists() and any(sbx.iterdir()):
        raise SystemExit(f"world: {sbx} is not empty")
    real_home = Path(pwd.getpwuid(os.getuid()).pw_dir)
    private = [real_home / "Library", real_home / ".claude", real_home / ".ssh"]
    if sbx in (real_home, Path("/")) or sbx.parent == real_home or any(sbx == p or p in sbx.parents for p in private):
        raise SystemExit(f"world: refusing to build a sandbox at {sbx}")
    sbx.mkdir(parents=True, exist_ok=True)
    (sbx / sbxlib.MARKER).write_text("Ultira sandbox (scripts/sandbox). `sbx rm NAME` deletes it.\n")
    world = World(sbx, args.profile, real_home).build()
    print(f"world: {sbx} ({args.profile}): {len(world['jira']['issues'])} tickets, {len(world['bitbucket']['prs'])} Bitbucket PRs, "
          f"{len(world['bitbucket']['repos']) + 1} repos, {len(world['agents'])} agents, {len(world['timeline'])} timeline events")


if __name__ == "__main__":
    main()
