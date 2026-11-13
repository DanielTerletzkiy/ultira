#!/usr/bin/env python3
"""Fake Jira Cloud, Bitbucket Cloud and GitHub for sandboxed Ultira runs.

    python3 mock.py --sbx SBX [--port 0] [--time-scale 1.0] [--no-timeline]

Serves on 127.0.0.1 only:
  /rest/...              Jira Cloud REST v3 + the development panel (dev-status)
  /bitbucket/2.0/...     Bitbucket Cloud REST 2.0
  /github/...            GitHub REST
  /bitbucket-server/...  404 (Acme has no Bitbucket Data Center)
  /__control/...         state, ratelimit?on=1|0|auto, jira?fail=401|403|429|503|slow|off,
                         mergeability?fail=403|404|500|off, event?name=…, events, log?n=…  (no auth)

Starts from SBX/world.json (or SBX/state.json from an earlier run of the same world) and keeps all
changes in memory, flushed to SBX/state.json. Writes SBX/mock.json ({port, pid, url}) once
listening and logs every request to SBX/mock.log. Any Basic/Bearer credentials work except the
token "wrong". Timeline events (content.py) fire relative to the first start; --time-scale 0.01
makes a 3-minute event fire after 1.8 s. Besides the timeline, it plays Claude Code for the sessions:
the busy world agent's transcript moves every 45 s, stand-in sessions the app registers when a tester
starts an agent ("sbx-…") read, run commands and end their turn with a question after ~3.5 minutes,
permission prompts run the PermissionRequest hooks in SBX/home/.claude/settings.json (Ultira's asks
the app), and what the app types into a session's tab (logged as terminal-input) answers it.
"""

import argparse
import base64
import copy
import datetime as dt
import json
import os
import re
import signal
import subprocess
import sys
import threading
import time
import traceback
import urllib.parse
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.dont_write_bytecode = True  # keep scripts/sandbox free of __pycache__
import sbxlib  # noqa: E402
from sbxlib import bitbucket_time, github_time, jira_time, parse  # noqa: E402

GIT = "/usr/bin/git" if Path("/usr/bin/git").exists() else "git"
BB_API = "https://api.bitbucket.org/2.0"
GH_API = "https://api.github.com"
# The merge strategies a Bitbucket destination branch offers here (Bitbucket has more: the rebase ones).
BB_STRATEGIES = ["merge_commit", "squash", "fast_forward", "squash_fast_forward"]
# GitHub's merge methods and the repository flag that allows each.
GH_METHODS = {"merge": ("allow_merge_commit", "Merge commits"), "squash": ("allow_squash_merge", "Squash merges"), "rebase": ("allow_rebase_merge", "Rebase merges")}


class ApiError(Exception):
    def __init__(self, status, body, headers=None):
        super().__init__(f"{status}")
        self.status, self.body, self.headers = status, body, headers or {}


def jira_error(status, *messages, errors=None):
    return ApiError(status, {"errorMessages": list(messages), "errors": errors or {}})


def bb_error(status, message, fields=None, detail=None):
    error = {"message": message}
    if fields:
        error["fields"] = fields
    if detail:
        error["detail"] = detail
    return ApiError(status, {"type": "error", "error": error})


def gh_error(status, message, errors=None):
    body = {"message": message, "documentation_url": "https://docs.github.com/rest", "status": str(status)}
    if errors:
        body["errors"] = errors
    return ApiError(status, body)


def now():
    return dt.datetime.now().astimezone()


def head_branch(path):
    """The branch checked out at `path` (a checkout or linked worktree), read from HEAD like Ultira."""
    try:
        for folder in [Path(path), *Path(path).parents]:
            dot_git = folder / ".git"
            if dot_git.is_dir():
                head = dot_git / "HEAD"
            elif dot_git.is_file():
                target = dot_git.read_text().strip().removeprefix("gitdir:").strip()
                head = (folder / target if not os.path.isabs(target) else Path(target)) / "HEAD"
            else:
                continue
            ref = head.read_text().strip()
            return ref[len("ref: refs/heads/"):] if ref.startswith("ref: refs/heads/") else ""
    except (OSError, ValueError):
        pass
    return ""


def mentions_key(text, key):
    """ABC-12 in feature/ABC-12-x but not in ABC-123 or XABC-12 (as Ultira matches)."""
    for m in re.finditer(re.escape(key), text or ""):
        before = text[m.start() - 1] if m.start() > 0 else ""
        after = text[m.end()] if m.end() < len(text) else ""
        if not (before.isascii() and before.isalnum()) and not after.isdigit():
            return True
    return False


def adf_text(node):
    """Plain text of an ADF document, for text search."""
    if isinstance(node, list):
        return " ".join(adf_text(n) for n in node)
    if not isinstance(node, dict):
        return ""
    parts = []
    if isinstance(node.get("text"), str):
        parts.append(node["text"])
    attrs = node.get("attrs") or {}
    if node.get("type") in ("mention", "status", "emoji") and isinstance(attrs.get("text"), str):
        parts.append(attrs["text"])
    if node.get("type") in ("inlineCard", "blockCard") and isinstance(attrs.get("url"), str):
        parts.append(attrs["url"])
    parts.append(adf_text(node.get("content") or []))
    return " ".join(p for p in parts if p)


def adf_mentions(node):
    """Account ids of the mention nodes in an ADF document."""
    if isinstance(node, list):
        return [m for n in node for m in adf_mentions(n)]
    if not isinstance(node, dict):
        return []
    own = [node["attrs"]["id"]] if node.get("type") == "mention" and isinstance((node.get("attrs") or {}).get("id"), str) else []
    return own + adf_mentions(node.get("content") or [])


def stem(word):
    """English endings folded away, as Jira's text search does (plurals, -ing, -ed), so "retrying"
    matches "retry" and "webhooks" matches "webhook"."""
    w = word.lower()
    if len(w) <= 3:
        return w
    for suffix, repl in (("ies", "y"), ("ied", "y"), ("sses", "ss")):
        if w.endswith(suffix) and len(w) - len(suffix) >= 3:
            return w[: -len(suffix)] + repl
    if w.endswith(("ses", "xes", "zes", "ches", "shes")):
        w = w[:-2]
    elif w.endswith("s") and not w.endswith(("ss", "us", "is")):
        w = w[:-1]
    else:
        for suffix in ("ing", "ed"):
            if w.endswith(suffix) and len(w) - len(suffix) >= 3:
                w = w[: -len(suffix)]
                if len(w) >= 4 and w[-1] == w[-2] and w[-1] not in "aeioulsz":
                    w = w[:-1]
                break
    return w[:-1] if w.endswith("e") and len(w) > 3 else w


# ============================================================================================ Jira constants

STATUSES = {
    "Backlog": ("10000", "new"), "Selected for Development": ("10001", "new"), "In Progress": ("3", "indeterminate"),
    "In Code Review": ("10002", "indeterminate"), "QA": ("10003", "indeterminate"), "Done": ("10004", "done"), "Rejected": ("10005", "done"),
}
CATEGORIES = {"new": (2, "blue-gray", "To Do"), "indeterminate": (4, "yellow", "In Progress"), "done": (3, "green", "Done")}
# Acme's software workflow: what each status can move to (transition id, name, target).
WORKFLOW = {
    "Backlog": [("11", "Select for development", "Selected for Development"), ("21", "Start progress", "In Progress"), ("91", "Reject", "Rejected")],
    "Selected for Development": [("21", "Start progress", "In Progress"), ("31", "Back to backlog", "Backlog"), ("91", "Reject", "Rejected")],
    "In Progress": [("41", "Request review", "In Code Review"), ("51", "Stop progress", "Selected for Development"), ("31", "Back to backlog", "Backlog")],
    "In Code Review": [("61", "Ready for QA", "QA"), ("71", "Changes needed", "In Progress")],
    "QA": [("81", "Done", "Done"), ("72", "Failed QA", "In Progress")],
    "Done": [("101", "Reopen", "Selected for Development")],
    "Rejected": [("102", "Reopen", "Backlog")],
}
TYPES = {"Epic": ("10000", 1), "Story": ("10001", 0), "Task": ("10002", 0), "Sub-task": ("10003", -1), "Bug": ("10004", 0)}
PRIORITIES = {"Highest": "1", "High": "2", "Medium": "3", "Low": "4", "Lowest": "5"}
ISSUE_EXPAND = "renderedFields,names,schema,operations,editmeta,changelog,versionedRepresentations"


# ============================================================================================ JQL

class JqlError(Exception):
    pass


JQL_TOKEN = re.compile(r"""
    (?P<ws>\s+)
  | (?P<lp>\() | (?P<rp>\)) | (?P<comma>,)
  | (?P<op>!=|!~|>=|<=|=|~|>|<)
  | (?P<str>"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')
  | (?P<bad>["'])
  | (?P<word>[^\s(),=!~<>"']+)
""", re.X)

JQL_FIELDS = {
    "project": "project", "key": "key", "issuekey": "key", "issue": "key", "id": "key", "summary": "summary",
    "description": "description", "comment": "comment", "text": "text", "status": "status", "statuscategory": "statusCategory",
    "assignee": "assignee", "reporter": "reporter", "creator": "reporter", "watcher": "watcher", "watchers": "watcher",
    "priority": "priority", "type": "type", "issuetype": "type", "labels": "labels", "label": "labels", "created": "created",
    "createddate": "created", "updated": "updated", "updateddate": "updated", "resolved": "resolved", "resolutiondate": "resolved",
    "resolution": "resolution", "parent": "parent", "lastviewed": "lastViewed", "rank": "key",
}
OPERATORS = "The valid operators are '=', '!=', '<', '>', '<=', '>=', '~', '!~', 'IN', 'NOT IN', 'IS' and 'IS NOT'."


class Jql:
    """A JQL subset: AND/OR/NOT, parentheses, = != ~ !~ < > <= >= IN, NOT IN, IS [NOT] EMPTY,
    functions currentUser(), issueHistory(), now(), startOfDay/Week/Month(), endOfDay/Week/Month(),
    relative dates (-7d, -2w, -4h), ORDER BY with ASC/DESC."""

    def __init__(self, text):
        self.text = text or ""
        self.tokens = []
        pos = 0
        while pos < len(self.text):
            m = JQL_TOKEN.match(self.text, pos)
            if not m or m.lastgroup == "bad":
                raise JqlError(f"Error in the JQL Query: The quoted string '{self.text[pos:pos + 20]}' has not been completed. (line 1, character {pos + 1})")
            if m.lastgroup != "ws":
                value = m.group()
                if m.lastgroup == "str":
                    value = re.sub(r"\\(.)", r"\1", value[1:-1])
                self.tokens.append((m.lastgroup, value, pos + 1))
            pos = m.end()
        self.i = 0
        self.where = None
        self.order = []
        if self.tokens and not self.at_word("order"):
            self.where = self.or_expr()
        if self.at_word("order"):
            self.next()
            if not self.at_word("by"):
                raise self.expect("'BY'")
            self.next()
            while True:
                kind, value, _ = self.next() or (None, None, None)
                if kind not in ("word", "str"):
                    raise self.expect("a field name")
                field = self.field_name(value)
                direction = "asc"
                if self.at_word("asc") or self.at_word("desc"):
                    direction = self.next()[1].lower()
                self.order.append((field, direction))
                if self.peek() and self.peek()[0] == "comma":
                    self.next()
                    continue
                break
        if self.peek():
            kind, value, pos = self.peek()
            raise JqlError(f"Error in the JQL Query: Expecting either 'OR' or 'AND' but got '{value}'. (line 1, character {pos})")

    # -- tokens
    def peek(self):
        return self.tokens[self.i] if self.i < len(self.tokens) else None

    def next(self):
        tok = self.peek()
        if tok:
            self.i += 1
        return tok

    def at_word(self, word):
        tok = self.peek()
        return bool(tok and tok[0] == "word" and tok[1].lower() == word)

    def expect(self, what):
        tok = self.peek()
        if not tok:
            return JqlError(f"Error in the JQL Query: Expecting {what} but reached the end of the query. (line 1, character {len(self.text) + 1})")
        return JqlError(f"Error in the JQL Query: Expecting {what} but got '{tok[1]}'. (line 1, character {tok[2]})")

    @staticmethod
    def field_name(name):
        field = JQL_FIELDS.get(name.lower().replace(" ", ""))
        if not field:
            raise JqlError(f"Field '{name}' does not exist or you do not have permission to view it.")
        return field

    # -- grammar
    def or_expr(self):
        terms = [self.and_expr()]
        while self.at_word("or"):
            self.next()
            terms.append(self.and_expr())
        return terms[0] if len(terms) == 1 else ("or", terms)

    def and_expr(self):
        terms = [self.not_expr()]
        while self.at_word("and"):
            self.next()
            terms.append(self.not_expr())
        return terms[0] if len(terms) == 1 else ("and", terms)

    def not_expr(self):
        if self.at_word("not"):
            self.next()
            return ("not", self.not_expr())
        tok = self.peek()
        if tok and tok[0] == "lp":
            self.next()
            inner = self.or_expr()
            if not (self.peek() and self.peek()[0] == "rp"):
                raise self.expect("')'")
            self.next()
            return inner
        return self.clause()

    def clause(self):
        tok = self.next()
        if not tok or tok[0] not in ("word", "str"):
            self.i -= 1 if tok else 0
            raise self.expect("a field name")
        field = self.field_name(tok[1])
        op_tok = self.peek()
        if op_tok and op_tok[0] == "op":
            op = self.next()[1]
        elif self.at_word("in"):
            self.next()
            op = "in"
        elif self.at_word("not"):
            self.next()
            if not self.at_word("in"):
                raise self.expect("'IN'")
            self.next()
            op = "not in"
        elif self.at_word("is"):
            self.next()
            op = "is"
            if self.at_word("not"):
                self.next()
                op = "is not"
        else:
            raise self.expect(f"operator") if not op_tok else JqlError(
                f"Error in the JQL Query: Expecting operator but got '{op_tok[1]}'. {OPERATORS} (line 1, character {op_tok[2]})")
        if op in ("in", "not in"):
            tok = self.peek()
            if tok and tok[0] == "lp":
                self.next()
                values = [self.value()]
                while self.peek() and self.peek()[0] == "comma":
                    self.next()
                    values.append(self.value())
                if not (self.peek() and self.peek()[0] == "rp"):
                    raise self.expect("')'")
                self.next()
            else:
                values = [self.value()]
            return ("cmp", field, op, values)
        if op in ("is", "is not"):
            if not (self.at_word("empty") or self.at_word("null")):
                raise self.expect("'EMPTY' or 'NULL'")
            self.next()
            return ("cmp", field, op, [("empty",)])
        return ("cmp", field, op, [self.value()])

    def value(self):
        tok = self.next()
        if not tok or tok[0] not in ("word", "str"):
            if tok:
                self.i -= 1
            raise self.expect("either a value, list or function")
        if tok[0] == "word" and tok[1].lower() in ("and", "or", "order"):
            self.i -= 1
            raise self.expect("either a value, list or function")
        if tok[0] == "word" and self.peek() and self.peek()[0] == "lp":
            self.next()
            args = []
            while self.peek() and self.peek()[0] != "rp":
                kind, value, _ = self.next()
                if kind in ("word", "str"):
                    args.append(value)
            if not self.peek():
                raise self.expect("')'")
            self.next()
            return ("fn", tok[1], args)
        if tok[0] == "word" and tok[1].lower() in ("empty", "null"):
            return ("empty",)
        return ("lit", tok[1])


# ============================================================================================ BBQL

BBQL_TOKEN = re.compile(r"""
    (?P<ws>\s+) | (?P<lp>\() | (?P<rp>\))
  | (?P<op>!=|!~|>=|<=|=|~|>|<)
  | (?P<str>"(?:[^"\\]|\\.)*")
  | (?P<word>[A-Za-z0-9_.:+\-{}]+)
""", re.X)


def bbql(text):
    """Bitbucket's query language: field op value, AND/OR, parentheses → a predicate over PR JSON."""
    tokens, pos = [], 0
    while pos < len(text):
        m = BBQL_TOKEN.match(text, pos)
        if not m:
            raise bb_error(400, f"Invalid query string: unexpected character at position {pos}: {text[pos:pos + 10]!r}", fields={"q": ["invalid query"]})
        if m.lastgroup != "ws":
            value = m.group()
            if m.lastgroup == "str":
                value = re.sub(r"\\(.)", r"\1", value[1:-1])
            tokens.append((m.lastgroup, value))
        pos = m.end()
    i = 0

    def peek():
        return tokens[i] if i < len(tokens) else (None, None)

    def take():
        nonlocal i
        tok = peek()
        i += 1
        return tok

    def fail(what):
        where = f"near {peek()[1]!r}" if peek()[1] is not None else "at the end of the query"
        return bb_error(400, f"Invalid query string: expected {what} {where}", fields={"q": ["invalid query"]})

    def expr():
        left = term()
        while peek()[0] == "word" and peek()[1].upper() == "OR":
            take()
            right = term()
            left = (lambda a, b: lambda pr: a(pr) or b(pr))(left, right)
        return left

    def term():
        left = factor()
        while peek()[0] == "word" and peek()[1].upper() == "AND":
            take()
            right = factor()
            left = (lambda a, b: lambda pr: a(pr) and b(pr))(left, right)
        return left

    def factor():
        if peek()[0] == "lp":
            take()
            inner = expr()
            if peek()[0] != "rp":
                raise fail("')'")
            take()
            return inner
        kind, field = take()
        if kind != "word":
            raise fail("a field")
        kind, op = take()
        if kind != "op":
            raise fail("an operator")
        kind, value = take()
        if kind == "str":
            target = value
        elif kind == "word":
            target = {"null": None, "true": True, "false": False}.get(value.lower(), value)
            if isinstance(target, str) and re.fullmatch(r"-?\d+(\.\d+)?", target):
                target = float(target) if "." in target else int(target)
        else:
            raise fail("a value")
        path = field.split(".")
        return lambda pr: compare(resolve(pr, path), op, target)

    def resolve(obj, path):
        if not path:
            return [obj]
        if isinstance(obj, list):
            return [v for x in obj for v in resolve(x, path)]
        if isinstance(obj, dict) and path[0] in obj:
            return resolve(obj[path[0]], path[1:])
        return [None] if isinstance(obj, dict) else []

    def compare(values, op, target):
        for v in values or [None]:
            if op == "=" and v == target:
                return True
            if op == "!=" and v != target:
                return True
            if op in ("~", "!~"):
                hit = isinstance(v, str) and isinstance(target, str) and target.lower() in v.lower()
                if (op == "~") == hit:
                    return True
            if op in (">", ">=", "<", "<=") and v is not None and target is not None:
                try:
                    a, b = (parse(v), parse(target)) if isinstance(v, str) and isinstance(target, str) and "T" in v else (v, target)
                    if {">": a > b, ">=": a >= b, "<": a < b, "<=": a <= b}[op]:
                        return True
                except (TypeError, ValueError):
                    pass
        return False

    predicate = expr()
    if i < len(tokens):
        raise fail("AND or OR")
    return predicate


# ============================================================================================ the mock

class Mock:
    def __init__(self, sbx, time_scale=1.0, timeline=True):
        self.sbx = Path(sbx).resolve()
        self.world = sbxlib.read_json(self.sbx / "world.json")
        if not self.world:
            raise SystemExit(f"mock: no world.json in {self.sbx} (run `sbx new` first)")
        self.time_scale = time_scale
        self.timeline_on = timeline
        self.lock = threading.RLock()
        self.log_lock = threading.Lock()
        self.dirty = False
        self.port = None
        self.started = time.time()
        self.cache = {}
        self.standins = set()  # app-started stand-in sessions whose script has started
        self.scripts = {}  # session id -> what it writes next (see play)
        self.prompts = {}  # session id -> the permission prompt it shows
        self.queued = {}  # session id -> messages typed while it worked
        self.actions_at = None  # how far actions.log was read for typing into sessions
        self.people = self.world["people"]
        self.me = self.world["me"]
        self.site = self.world["jira"]["site"]
        self.git_env = {"PATH": "/usr/bin:/bin", "HOME": str(self.sbx / "home"), "GIT_CONFIG_NOSYSTEM": "1", "LANG": "en_US.UTF-8"}
        saved = sbxlib.read_json(self.sbx / "state.json")
        if saved and saved.get("world_id") == self.world["id"]:
            self.state = saved
            self.log_line("MOCK", "resumed from state.json")
        else:
            self.state = self.initial_state()
        # The timeline counts from the first start that runs it: earlier --no-timeline runs (a look
        # around before the real session) must not make every event fire at once later.
        if self.timeline_on and not self.state.get("timeline_ran"):
            self.state["origin"] = time.time()
            self.state["timeline_ran"] = True
            self.touch()

    # ---------------------------------------------------------------- state
    def initial_state(self):
        w = self.world
        return {
            "world_id": w["id"], "origin": time.time(), "fired": {},
            "ratelimit": {"manual": None, "timeline": False},
            "issues": {i["key"]: copy.deepcopy(i) for i in w["jira"]["issues"]},
            "history": copy.deepcopy(w["jira"]["history"]),
            "next_issue_id": w["jira"]["next_issue_id"], "next_comment_id": w["jira"]["next_comment_id"],
            "prs": {f"{p['repo']}#{p['id']}": copy.deepcopy(p) for p in w["bitbucket"]["prs"]},
            "gh_prs": {f"{p['repo']}#{p['number']}": copy.deepcopy(p) for p in w["github"]["prs"]},
            "agents": {},
            "pipeline": 2300,
        }

    def touch(self):
        self.dirty = True

    def flush(self):
        with self.lock:
            if not self.dirty:
                return
            data = json.loads(json.dumps(self.state))
            self.dirty = False
        sbxlib.write_json(self.sbx / "state.json", data)

    def log_line(self, *fields):
        line = "\t".join([sbxlib.rfc3339()] + [str(f) for f in fields]) + "\n"
        with self.log_lock:
            with open(self.sbx / "mock.log", "a", encoding="utf-8") as f:
                f.write(line)

    def person_by_name(self, name):
        name = (name or "").strip().lower()
        for key, p in self.people.items():
            if name in (p["name"].lower(), p["email"].lower(), p["jira_account_id"].lower(), p["email"].split("@")[0].lower(),
                        (p.get("bb_uuid") or "").lower(), (p.get("bb_nickname") or "").lower(), (p.get("github") or "").lower()):
                return key
        return None

    # ---------------------------------------------------------------- git (read-only, bare repos)
    def git(self, bare, *args, env=None):
        try:
            out = subprocess.run([GIT, "--git-dir", str(bare), *args], capture_output=True, text=True, timeout=15, env={**self.git_env, **(env or {})})
            return out.returncode, out.stdout
        except (OSError, subprocess.SubprocessError):
            return 1, ""

    def cached(self, key, ttl, compute):
        hit = self.cache.get(key)
        if hit and time.time() - hit[0] < ttl:
            return hit[1]
        value = compute()
        self.cache[key] = (time.time(), value)
        return value

    def branch_sha(self, bare, branch):
        def compute():
            code, out = self.git(bare, "rev-parse", "--verify", "--quiet", f"refs/heads/{branch}^{{commit}}")
            return out.strip() if code == 0 else None
        return self.cached(("sha", str(bare), branch), 2, compute)

    def is_ancestor(self, bare, older, newer):
        code, _ = self.git(bare, "merge-base", "--is-ancestor", f"refs/heads/{older}", f"refs/heads/{newer}")
        return code == 0

    def ahead_count(self, bare, base, head):
        code, out = self.git(bare, "rev-list", "--count", f"refs/heads/{base}..refs/heads/{head}")
        return int(out.strip()) if code == 0 and out.strip().isdigit() else 0

    # ---------------------------------------------------------------- dispatch
    def dispatch(self, method, raw_path, headers, body):
        url = urllib.parse.urlsplit(raw_path)
        path = urllib.parse.unquote(url.path)
        query = urllib.parse.parse_qs(url.query, keep_blank_values=True)
        host = headers.get("Host") or f"127.0.0.1:{self.port}"
        if path.startswith("/__control"):
            return self.control(path[len("/__control"):] or "/", query)
        if path.startswith("/bitbucket-server"):
            # Acme has no Bitbucket Data Center: whatever URL was configured, nothing is there.
            raise ApiError(404, {"errors": [{"context": None, "message": "Not Found", "exceptionName": None}]})
        if path.startswith("/bitbucket/2.0"):
            return self.bitbucket(method, path[len("/bitbucket/2.0"):] or "/", query, body, headers, f"http://{host}/bitbucket/2.0", url.query)
        if path.startswith("/github"):
            return self.github(method, path[len("/github"):] or "/", query, body, headers)
        if path.startswith("/rest/"):
            return self.jira(method, path, query, body, headers)
        if path == "/":
            return 200, {"service": "Ultira sandbox mock", "jira": f"http://{host}", "bitbucket": f"http://{host}/bitbucket/2.0",
                         "github": f"http://{host}/github", "control": f"http://{host}/__control/state"}, {}
        if path.startswith("/secure/") or path.startswith("/__img"):
            return 200, PNG_1PX, {"Content-Type": "image/png"}
        raise ApiError(404, {"errorMessages": [f"No resource at {path}"], "errors": {}})

    @staticmethod
    def credentials(headers):
        auth = headers.get("Authorization") or ""
        if auth.startswith("Basic "):
            try:
                user, _, secret = base64.b64decode(auth[6:]).decode("utf-8", "replace").partition(":")
                return user, secret
            except ValueError:
                return None, None
        if auth.startswith("Bearer ") or auth.startswith("token "):
            return None, auth.split(" ", 1)[1].strip()
        return None, None

    # ============================================================================================ Jira
    def jira_outage(self):
        """What `/__control/jira?fail=` makes every Jira request answer, like Jira Cloud does."""
        fail = self.state.get("jira_fail")
        if fail == 401:  # the saved token was revoked or expired
            return ApiError(401, {"errorMessages": ["Client must be authenticated to access this resource."], "errors": {}},
                            {"WWW-Authenticate": 'OAuth realm="https%3A%2F%2Facme.atlassian.net"', "X-Seraph-LoginReason": "AUTHENTICATED_FAILED"})
        if fail == 403:  # too many failed logins: Atlassian wants a captcha in the browser first
            return ApiError(403, {"errorMessages": ["CAPTCHA_CHALLENGE: log in to Jira in a browser to continue."], "errors": {}},
                            {"X-Seraph-LoginReason": "AUTHENTICATION_DENIED", "X-Authentication-Denied-Reason": "CAPTCHA_CHALLENGE; login-url=https://acme.atlassian.net/login.jsp"})
        if fail == 429:
            return ApiError(429, {"errorMessages": ["Rate limit exceeded."], "errors": {}}, {"Retry-After": "120", "X-RateLimit-NearLimit": "true"})
        if fail == 503:
            return ApiError(503, {"errorMessages": ["Service Unavailable"], "errors": {}})
        if fail == "slow":  # a slow VPN: everything answers, two seconds late
            time.sleep(2)
        return None

    def jira(self, method, path, query, body, headers):
        outage = self.jira_outage()
        if outage:
            raise outage
        user, secret = self.credentials(headers)
        if not secret or secret.strip() == "wrong":
            raise ApiError(401, {"errorMessages": ["Client must be authenticated to access this resource."], "errors": {}},
                           {"WWW-Authenticate": 'OAuth realm="https%3A%2F%2Facme.atlassian.net"', "X-Seraph-LoginReason": "AUTHENTICATED_FAILED"})
        q = lambda name, default=None: (query.get(name) or [default])[0]  # noqa: E731
        if path in ("/rest/dev-status/latest/issue/detail", "/rest/dev-status/1.0/issue/detail"):
            return 200, self.dev_status(q("issueId", ""), q("applicationType", ""), q("dataType", "pullrequest")), {}
        with self.lock:
            if path == "/rest/api/3/myself":
                return 200, self.jira_user(self.me, full=True), {}
            if path == "/rest/api/3/serverInfo":
                return 200, {"baseUrl": self.site, "version": "1001.0.0-SNAPSHOT", "deploymentType": "Cloud", "buildNumber": 100285, "serverTitle": "Acme Jira"}, {}
            if path in ("/rest/api/3/search", "/rest/api/2/search"):
                raise jira_error(410, "The requested API has been removed. Please migrate to the /rest/api/3/search/jql API. A full migration guideline is available at https://developer.atlassian.com/changelog/#CHANGE-2046")
            if path == "/rest/api/3/search/jql":
                if method == "POST":
                    payload = body if isinstance(body, dict) else {}
                    fields = payload.get("fields")
                    return 200, self.search(payload.get("jql", ""), fields, payload.get("maxResults", 50), payload.get("nextPageToken")), {}
                fields = q("fields")
                return 200, self.search(q("jql", ""), fields.split(",") if fields else None, int(q("maxResults", 50) or 50), q("nextPageToken")), {}
            if path == "/rest/api/3/project/search":
                return 200, self.project_search(query), {}
            if path in ("/rest/api/3/user/viewissue/search", "/rest/api/3/user/search"):
                return 200, self.user_search(path, q), {}
            if path == "/rest/api/3/user":
                key = self.person_by_name(q("accountId", ""))
                if not key:
                    raise jira_error(404, f"Specified user does not exist or you do not have required permissions")
                return 200, self.jira_user(key), {}
            m = re.fullmatch(r"/rest/api/[23]/project/([^/]+)", path)
            if m:
                space = next((s for s in self.world["jira"]["spaces"] if m.group(1) in (s["key"], s["id"])), None)
                if not space or space["archived"]:
                    raise jira_error(404, f"No project could be found with key '{m.group(1)}'.")
                return 200, self.project_json(space, insight=True), {}
            m = re.fullmatch(r"/rest/api/[23]/issue/([^/]+)(/transitions|/comment|/assignee)?", path)
            if m:
                issue = self.find_issue(m.group(1))
                sub = m.group(2)
                if sub is None and method == "GET":
                    fields = q("fields")
                    self.view(issue)
                    return 200, self.issue_json(issue, fields.split(",") if fields else None), {}
                if sub == "/transitions" and method == "GET":
                    return 200, {"expand": "transitions", "transitions": [self.transition_json(t) for t in self.transitions_for(issue)]}, {}
                if sub == "/transitions" and method == "POST":
                    self.post_transition(issue, body)
                    return 204, None, {}
                if sub == "/comment" and method == "GET":
                    comments = [self.comment_json(issue, c) for c in issue["comments"]]
                    return 200, {"startAt": 0, "maxResults": len(comments), "total": len(comments), "comments": comments}, {}
                if sub == "/comment" and method == "POST":
                    return 201, self.post_comment(issue, body), {}
                if sub == "/assignee" and method == "PUT":
                    self.put_assignee(issue, body)
                    return 204, None, {}
                raise jira_error(405, f"Method {method} is not allowed here.")
        raise jira_error(404, "The requested resource could not be found.")

    # -- rendering
    def jira_user(self, key, full=False):
        if not key:
            return None
        p = self.people[key]
        user = {"self": f"{self.site}/rest/api/3/user?accountId={p['jira_account_id']}", "accountId": p["jira_account_id"],
                "displayName": p["name"], "active": True, "timeZone": p.get("tz") or "UTC", "accountType": "app" if p["bot"] else "atlassian"}
        if full:
            user.update(emailAddress=p["email"], locale="en_US", expand="groups,applicationRoles",
                        groups={"size": 3, "items": []}, applicationRoles={"size": 1, "items": []})
        return user

    def status_json(self, name):
        sid, cat = STATUSES[name]
        cid, color, cname = CATEGORIES[cat]
        return {"self": f"{self.site}/rest/api/3/status/{sid}", "description": "", "iconUrl": f"{self.site}/images/icons/statuses/generic.png",
                "name": name, "id": sid,
                "statusCategory": {"self": f"{self.site}/rest/api/3/statuscategory/{cid}", "id": cid, "key": cat, "colorName": color, "name": cname}}

    def space(self, key):
        return next((s for s in self.world["jira"]["spaces"] if s["key"] == key), None)

    def project_json(self, space, insight=False):
        p = {"expand": "description,lead,issueTypes,url,projectKeys,permissions,insight", "self": f"{self.site}/rest/api/3/project/{space['id']}",
             "id": space["id"], "key": space["key"], "name": space["name"], "projectTypeKey": "software", "simplified": False,
             "style": "classic", "isPrivate": False, "properties": {}}
        if space.get("archived"):
            p.update(archived=True, archivedDate=jira_time(parse(space["archived_at"])), archivedBy=self.jira_user(space["lead"]))
        if insight:
            updates = [parse(i["updated"]) for i in self.state["issues"].values() if i["key"].rsplit("-", 1)[0] == space["key"]]
            p["insight"] = {"totalIssueCount": len(updates)}
            if updates:
                p["insight"]["lastIssueUpdateTime"] = jira_time(max(updates))
        return p

    def issue_fields(self, issue):
        status = issue["status"]
        done = STATUSES[status][1] == "done"
        space = self.space(issue["key"].rsplit("-", 1)[0])
        type_id, level = TYPES[issue["type"]]
        fields = {
            "summary": issue["summary"],
            "status": self.status_json(status),
            "issuetype": {"self": f"{self.site}/rest/api/3/issuetype/{type_id}", "id": type_id, "description": "",
                          "iconUrl": f"{self.site}/rest/api/2/universal_avatar/view/type/issuetype/avatar/{type_id}?size=medium",
                          "name": issue["type"], "subtask": issue["type"] == "Sub-task", "hierarchyLevel": level},
            "priority": {"self": f"{self.site}/rest/api/3/priority/{PRIORITIES[issue['priority']]}", "iconUrl": f"{self.site}/images/icons/priorities/{issue['priority'].lower()}.svg",
                         "name": issue["priority"], "id": PRIORITIES[issue["priority"]]} if issue.get("priority") else None,
            "assignee": self.jira_user(issue.get("assignee")),
            "reporter": self.jira_user(issue.get("reporter")),
            "creator": self.jira_user(issue.get("reporter")),
            "created": jira_time(parse(issue["created"])),
            "updated": jira_time(parse(issue["updated"])),
            "statuscategorychangedate": jira_time(parse(issue.get("status_changed") or issue["updated"])),
            "project": {"self": f"{self.site}/rest/api/3/project/{space['id']}", "id": space["id"], "key": space["key"], "name": space["name"],
                        "projectTypeKey": "software", "simplified": False},
            "description": issue.get("description"),
            "labels": list(issue.get("labels") or []),
            "resolution": ({"self": f"{self.site}/rest/api/3/resolution/10000", "id": "10000", "description": "Work has been completed on this issue.", "name": "Done"}
                           if status == "Done" else {"self": f"{self.site}/rest/api/3/resolution/10001", "id": "10001", "description": "This issue won't be actioned.", "name": "Won't Do"}
                           if status == "Rejected" else None),
            "resolutiondate": jira_time(parse(issue.get("status_changed") or issue["updated"])) if done else None,
            "duedate": None,
            "watches": {"self": f"{self.site}/rest/api/3/issue/{issue['key']}/watchers", "watchCount": len(issue.get("watchers") or []),
                        "isWatching": self.me in (issue.get("watchers") or [])},
            "comment": {"comments": [self.comment_json(issue, c) for c in issue["comments"]], "self": f"{self.site}/rest/api/3/issue/{issue['id']}/comment",
                        "maxResults": len(issue["comments"]), "total": len(issue["comments"]), "startAt": 0},
            "subtasks": [self.issue_ref(sub) for sub in self.state["issues"].values() if sub.get("parent") == issue["key"] and sub["type"] == "Sub-task"],
            "issuelinks": [],
        }
        if issue.get("parent") and issue["parent"] in self.state["issues"]:
            fields["parent"] = self.issue_ref(self.state["issues"][issue["parent"]])
        return fields

    def issue_ref(self, issue):
        return {"id": issue["id"], "key": issue["key"], "self": f"{self.site}/rest/api/3/issue/{issue['id']}",
                "fields": {"summary": issue["summary"], "status": self.status_json(issue["status"]),
                           "priority": {"name": issue["priority"], "id": PRIORITIES.get(issue["priority"], "3")},
                           "issuetype": {"id": TYPES[issue["type"]][0], "name": issue["type"], "subtask": issue["type"] == "Sub-task", "hierarchyLevel": TYPES[issue["type"]][1]}}}

    def issue_json(self, issue, fields):
        all_fields = self.issue_fields(issue)
        wanted = [f.strip() for f in fields or ["*all"] if f and f.strip()]
        if any(f in ("*all", "*navigable") for f in wanted):
            selected = dict(all_fields)
            for f in wanted:
                if f.startswith("-"):
                    selected.pop(f[1:], None)
        else:
            selected = {f: all_fields[f] for f in wanted if f in all_fields}
        out = {"expand": ISSUE_EXPAND, "id": issue["id"], "self": f"{self.site}/rest/api/3/issue/{issue['id']}", "key": issue["key"]}
        if selected or fields:
            out["fields"] = selected
        return out

    def comment_json(self, issue, c):
        return {"self": f"{self.site}/rest/api/3/issue/{issue['id']}/comment/{c['id']}", "id": c["id"], "author": self.jira_user(c["author"]),
                "body": c["body"], "updateAuthor": self.jira_user(c["author"]), "created": jira_time(parse(c["created"])),
                "updated": jira_time(parse(c.get("updated") or c["created"])), "jsdPublic": True}

    def transition_json(self, t):
        tid, name, target = t
        return {"id": tid, "name": name, "to": self.status_json(target), "hasScreen": False, "isGlobal": False, "isInitial": False,
                "isAvailable": True, "isConditional": False, "isLooped": False}

    # -- behaviour
    def find_issue(self, key_or_id):
        ref = key_or_id.upper()
        issue = self.state["issues"].get(ref) or next((i for i in self.state["issues"].values() if i["id"] == key_or_id), None)
        if not issue:
            raise jira_error(404, "Issue does not exist or you do not have permission to see it.")
        return issue

    def archived(self, issue):
        space = self.space(issue["key"].rsplit("-", 1)[0])
        return bool(space and space.get("archived"))

    def view(self, issue):
        """Jira's "recently viewed" list (issueHistory()) records every issue you open."""
        history = [h for h in self.state["history"] if h[0] != issue["key"]]
        self.state["history"] = [[issue["key"], now().isoformat()]] + history[:49]
        self.touch()

    def transitions_for(self, issue):
        return [] if self.archived(issue) else WORKFLOW.get(issue["status"], [])

    def post_transition(self, issue, body):
        tid = str(((body or {}).get("transition") or {}).get("id", ""))
        if self.archived(issue):
            raise jira_error(400, f"{issue['key']} is in an archived space and can't be changed.")
        if not tid:
            raise jira_error(400, "Missing 'transition' identifier")
        match = next((t for t in self.transitions_for(issue) if t[0] == tid), None)
        if not match:
            raise jira_error(400, f"Transition id '{tid}' is not valid for this issue.")
        self.set_status(issue, match[2])

    def put_assignee(self, issue, body):
        if self.archived(issue):
            raise jira_error(400, f"{issue['key']} is in an archived space and can't be changed.")
        account = (body or {}).get("accountId")
        person = self.person_by_name(account) if account else None
        if account and not person:
            raise jira_error(400, errors={"assignee": f"User '{account}' cannot be assigned issues."})
        issue["assignee"] = person
        issue["updated"] = now().isoformat()
        self.touch()

    def set_status(self, issue, status):
        issue["status"] = status
        issue["updated"] = issue["status_changed"] = now().isoformat()
        self.touch()

    def user_search(self, path, q):
        """Users whose display name or email starts with the query (at any word of the name), as Jira's
        user searches answer; `viewissue/search` also wants the issue or project they must see."""
        if path.endswith("/viewissue/search"):
            key, project = q("issueKey"), q("projectKey")
            if not key and not project:
                raise jira_error(400, "Either issueKey or projectKey is required.")
            if key:
                self.find_issue(key)
            elif not self.space(project.upper()):
                raise jira_error(404, f"No project could be found with key '{project}'.")
        query = (q("query") or q("username") or "").strip().lower()
        start, size = int(q("startAt", 0) or 0), max(1, min(int(q("maxResults", 50) or 50), 1000))
        found = []
        for key, p in self.people.items():
            words = p["name"].lower().split() + [p["email"].lower()]
            if not query or p["name"].lower().startswith(query) or any(w.startswith(query) for w in words):
                found.append(self.jira_user(key))
        found.sort(key=lambda u: u["displayName"].lower())
        return found[start:start + size]

    def post_comment(self, issue, body):
        if self.archived(issue):
            raise jira_error(403, "You do not have permission to comment on this issue.")
        doc = (body or {}).get("body")
        if not isinstance(doc, dict) or doc.get("type") != "doc" or not adf_text(doc).strip():
            raise jira_error(400, errors={"comment": "Comment body can not be empty!"})
        comment = self.add_comment(issue, self.me, doc)
        for account in sorted(set(adf_mentions(doc))):
            person = self.person_by_name(account)
            self.log_line("JIRA", f"{issue['key']} comment {comment['id']} mentions {self.people[person]['name'] if person else 'unknown ' + account}")
        return self.comment_json(issue, comment)

    def add_comment(self, issue, author, doc):
        cid = str(self.state["next_comment_id"])
        self.state["next_comment_id"] += 1
        at = now().isoformat()
        comment = {"id": cid, "author": author, "created": at, "updated": at, "body": doc}
        issue["comments"].append(comment)
        issue["updated"] = at
        if author not in issue.setdefault("watchers", []) and not self.people[author]["bot"]:
            issue["watchers"].append(author)
        self.touch()
        return comment

    # -- search
    def search(self, jql, fields, max_results, token):
        try:
            parsed = Jql(jql)
            if parsed.where is None:
                raise JqlError("Unbounded JQL queries are not allowed here. Please add a search restriction to your query.")
            matches = [i for i in self.state["issues"].values() if parsed.where is None or self.jql_match(parsed.where, i)]
        except JqlError as err:
            raise ApiError(400, {"errorMessages": [str(err)], "errors": {}, "warningMessages": []})
        matches = self.jql_sort(matches, parsed.order or [("created", "desc")])
        try:
            start = int(base64.b64decode(token).decode()) if token else 0
        except ValueError:
            raise jira_error(400, "The provided next page token is invalid or expired.")
        size = max(1, min(int(max_results or 50), 100))
        page = matches[start:start + size]
        out = {"issues": [self.issue_json(i, fields if fields is not None else ["id"]) for i in page], "isLast": start + size >= len(matches)}
        if not out["isLast"]:
            out["nextPageToken"] = base64.b64encode(str(start + size).encode()).decode()
        return out

    def history_time(self, key):
        return next((parse(at) for k, at in self.state["history"] if k == key), None)

    def users_for(self, value, field="assignee"):
        """JQL user values → person keys (None for EMPTY)."""
        if value[0] == "empty":
            return [None]
        if value[0] == "fn":
            if value[1].lower() == "currentuser":
                return [self.me]
            raise JqlError(f"Unable to find JQL function '{value[1]}()'.")
        key = self.person_by_name(value[1])
        if not key:
            raise JqlError(f"The value '{value[1]}' does not exist for the field '{field}'.")
        return [key]

    def date_for(self, value):
        if value[0] == "fn":
            name = value[1].lower()
            arg = value[2][0] if value[2] else "0"
            offset = self.relative(arg) if arg not in ("0", "") else dt.timedelta(0)
            base = now() + offset
            day = base.replace(hour=0, minute=0, second=0, microsecond=0)
            if name == "now":
                return base
            if name == "startofday":
                return day
            if name == "endofday":
                return day + dt.timedelta(days=1) - dt.timedelta(microseconds=1)
            if name == "startofweek":
                return day - dt.timedelta(days=day.weekday())
            if name == "endofweek":
                return day - dt.timedelta(days=day.weekday()) + dt.timedelta(days=7) - dt.timedelta(microseconds=1)
            if name == "startofmonth":
                return day.replace(day=1)
            if name == "endofmonth":
                nxt = (day.replace(day=28) + dt.timedelta(days=4)).replace(day=1)
                return nxt - dt.timedelta(microseconds=1)
            raise JqlError(f"Unable to find JQL function '{value[1]}()'.")
        text = value[1]
        rel = self.relative(text)
        if rel is not None:
            return now() + rel
        for fmt in ("%Y-%m-%d %H:%M", "%Y/%m/%d %H:%M", "%Y-%m-%d", "%Y/%m/%d"):
            try:
                return dt.datetime.strptime(text, fmt).astimezone()
            except ValueError:
                continue
        raise JqlError(f"Date value '{text}' for field is invalid. Valid formats include: 'yyyy/MM/dd HH:mm', 'yyyy-MM-dd HH:mm', 'yyyy/MM/dd', 'yyyy-MM-dd', or a period format e.g. '-5d', '4w 2d'.")

    @staticmethod
    def relative(text):
        m = re.fullmatch(r"([+-]?)((?:\d+[wdhm]\s*)+)", text.strip())
        if not m:
            return None
        total = dt.timedelta(0)
        for n, unit in re.findall(r"(\d+)([wdhm])", m.group(2)):
            total += {"w": dt.timedelta(weeks=int(n)), "d": dt.timedelta(days=int(n)), "h": dt.timedelta(hours=int(n)), "m": dt.timedelta(minutes=int(n))}[unit]
        return -total if m.group(1) == "-" else total

    def jql_match(self, node, issue):
        kind = node[0]
        if kind == "and":
            return all(self.jql_match(n, issue) for n in node[1])
        if kind == "or":
            return any(self.jql_match(n, issue) for n in node[1])
        if kind == "not":
            return not self.jql_match(node[1], issue)
        _, field, op, values = node
        if op in ("!=", "not in") and field in ("assignee", "reporter", "priority", "parent") and not issue.get(field):
            return False  # like Jira: "assignee != x" doesn't match unassigned tickets
        negative = op in ("!=", "not in", "is not", "!~")
        hit = self.jql_clause(field, op.replace("!=", "=").replace("not in", "in").replace("is not", "is").replace("!~", "~"), values, issue)
        return not hit if negative else hit

    def jql_clause(self, field, op, values, issue):
        if field in ("summary", "description", "comment", "text"):
            if op == "is":
                return not (issue.get(field) if field == "description" else True)
            if op != "~":
                raise JqlError(f"The operator '{op}' is not supported by the '{field}' field.")
            parts = {"summary": [issue["summary"]], "description": [adf_text(issue.get("description"))],
                     "comment": [adf_text(c["body"]) for c in issue["comments"]]}
            texts = parts.get(field) or parts["summary"] + parts["description"] + parts["comment"]
            haystack = " ".join(texts).lower()
            stems = {stem(w) for w in re.findall(r"[a-z0-9]+", haystack)}
            needle = (values[0][1] if values[0][0] == "lit" else "").lower()
            phrases = re.findall(r'"([^"]+)"', needle)
            words = re.sub(r'"[^"]+"', " ", needle).replace("*", " ").split()
            return all(p in haystack for p in phrases) and all(
                re.search(r"(?<![a-z0-9])" + re.escape(w), haystack) or stem(w) in stems for w in words)

        def lits(kind_name):
            out = []
            for v in values:
                if v[0] == "fn" and v[1].lower() == "issuehistory" and field == "key":
                    out += [k for k, _ in self.state["history"]]
                elif v[0] == "fn" and field not in ("assignee", "reporter", "watcher", "created", "updated", "resolved", "lastViewed"):
                    raise JqlError(f"Unable to find JQL function '{v[1]}()'.")
                elif v[0] == "empty":
                    out.append(None)
                elif v[0] == "lit":
                    out.append(v[1])
            return out

        if field in ("assignee", "reporter"):
            targets = [u for v in values for u in self.users_for(v, field)]
            if op in ("=", "in", "is"):
                return issue.get(field) in targets
            raise JqlError(f"The operator '{op}' is not supported by the '{field}' field.")
        if field == "watcher":
            targets = [u for v in values for u in self.users_for(v, field)]
            return any(t in (issue.get("watchers") or []) for t in targets if t)
        if field in ("created", "updated", "resolved", "lastViewed"):
            actual = {"created": parse(issue["created"]), "updated": parse(issue["updated"]),
                      "resolved": parse(issue.get("status_changed") or issue["updated"]) if STATUSES[issue["status"]][1] == "done" else None,
                      "lastViewed": self.history_time(issue["key"])}[field]
            if op == "is":
                return actual is None
            if actual is None:
                return False
            targets = [self.date_for(v) for v in values if v[0] != "empty"]
            if op in ("=", "in"):
                return any(actual.date() == t.date() for t in targets)
            target = targets[0]
            return {">": actual > target, ">=": actual >= target, "<": actual < target, "<=": actual <= target}.get(op, False)

        targets = lits(field)
        if field == "project":
            keys = []
            for value in targets:
                space = next((s for s in self.world["jira"]["spaces"] if value and value.lower() in (s["key"].lower(), s["name"].lower(), s["id"])), None)
                if value and not space:
                    raise JqlError(f"The value '{value}' does not exist for the field 'project'.")
                keys.append(space["key"] if space else None)
            actual = issue["key"].rsplit("-", 1)[0]
        elif field == "key":
            for v in values:
                literal = v[1].upper() if v[0] == "lit" else None
                if literal and literal not in self.state["issues"] and not any(i["id"] == literal for i in self.state["issues"].values()):
                    raise JqlError(f"An issue with key '{literal}' does not exist for field 'key'.")
            keys = [str(v).upper() for v in targets if v]
            actual = issue["key"]
            if op in (">", ">=", "<", "<="):
                try:
                    a = int(actual.rsplit("-", 1)[1])
                    b = int(keys[0].rsplit("-", 1)[1])
                except (ValueError, IndexError):
                    return False
                return actual.rsplit("-", 1)[0] == keys[0].rsplit("-", 1)[0] and {">": a > b, ">=": a >= b, "<": a < b, "<=": a <= b}[op]
            return (actual in keys or issue["id"] in keys) if op in ("=", "in") else False
        elif field == "status":
            keys = []
            for value in targets:
                name = next((s for s, (sid, _) in STATUSES.items() if value and value.lower() in (s.lower(), sid)), None)
                if value and not name:
                    raise JqlError(f"The value '{value}' does not exist for the field 'status'.")
                keys.append(name)
            actual = issue["status"]
        elif field == "statusCategory":
            keys = []
            for value in targets:
                cat = next((k for k, (cid, _, name) in CATEGORIES.items() if value and value.lower() in (k, name.lower(), str(cid))), None)
                if value and not cat:
                    raise JqlError(f"The value '{value}' does not exist for the field 'statusCategory'.")
                keys.append(cat)
            actual = STATUSES[issue["status"]][1]
        elif field == "priority":
            order = list(PRIORITIES)
            keys = []
            for value in targets:
                name = next((p for p, pid in PRIORITIES.items() if value and value.lower() in (p.lower(), pid)), None)
                if value and not name:
                    raise JqlError(f"The value '{value}' does not exist for the field 'priority'.")
                keys.append(name)
            actual = issue.get("priority")
            if op in (">", ">=", "<", "<=") and actual and keys and keys[0]:
                a, b = order.index(actual), order.index(keys[0])  # lower index = higher priority
                return {">": a < b, ">=": a <= b, "<": a > b, "<=": a >= b}[op]
        elif field == "type":
            keys = []
            for value in targets:
                name = next((t for t in TYPES if value and value.lower() in (t.lower(), t.lower().replace("-", ""), TYPES[t][0])), None)
                if value and not name:
                    raise JqlError(f"The value '{value}' does not exist for the field 'type'.")
                keys.append(name)
            actual = issue["type"]
        elif field == "labels":
            labels = issue.get("labels") or []
            if op == "is":
                return not labels
            return any(t in labels for t in targets if t)
        elif field == "resolution":
            actual = "Done" if issue["status"] == "Done" else "Won't Do" if issue["status"] == "Rejected" else None
            keys = [None if (t or "").lower() in ("unresolved", "") else t for t in targets]
            return any((actual or "").lower() == (k or "").lower() if k else actual is None for k in keys)
        elif field == "parent":
            keys = [str(t).upper() if t else None for t in targets]
            actual = issue.get("parent")
        else:
            raise JqlError(f"Field '{field}' does not exist or you do not have permission to view it.")
        if op == "is":
            return actual is None
        if op in ("=", "in"):
            return actual in keys
        raise JqlError(f"The operator '{op}' is not supported by the '{field}' field.")

    def jql_sort(self, issues, order):
        for field, direction in reversed(order):
            reverse = direction == "desc"
            if field == "lastViewed":
                seen = [i for i in issues if self.history_time(i["key"])]
                unseen = [i for i in issues if not self.history_time(i["key"])]
                seen.sort(key=lambda i: self.history_time(i["key"]), reverse=reverse)
                issues = seen + unseen
                continue
            def key(i, field=field):
                if field in ("created", "updated"):
                    return parse(i[field]).timestamp()
                if field == "priority":
                    return -int(PRIORITIES.get(i.get("priority"), "3"))
                if field == "key":
                    project, number = i["key"].rsplit("-", 1)
                    return (project, int(number))
                if field == "status":
                    return list(STATUSES).index(i["status"])
                if field in ("assignee", "reporter"):
                    return self.people[i[field]]["name"] if i.get(field) else "~"
                if field == "summary":
                    return i["summary"].lower()
                if field == "type":
                    return i["type"]
                return parse(i["updated"]).timestamp()
            issues = sorted(issues, key=key, reverse=reverse)
        return issues

    # -- spaces
    def project_search(self, query):
        statuses = [s.lower() for s in query.get("status", [])]
        expand = ",".join(query.get("expand", []))
        archived_only = "archived" in statuses or "deleted" in statuses
        live = not statuses or "live" in statuses
        spaces = [s for s in self.world["jira"]["spaces"] if (s["archived"] and "archived" in statuses) or (not s["archived"] and live and not archived_only)]
        keys = [k for v in query.get("keys", []) for k in v.split(",")]
        if keys:
            spaces = [s for s in spaces if s["key"] in keys]
        start = int((query.get("startAt") or ["0"])[0] or 0)
        size = max(1, min(int((query.get("maxResults") or ["50"])[0] or 50), 100))
        page = spaces[start:start + size]
        last = start + size >= len(spaces)
        out = {"self": f"{self.site}/rest/api/3/project/search?startAt={start}&maxResults={size}", "maxResults": size, "startAt": start,
               "total": len(spaces), "isLast": last, "values": [self.project_json(s, insight="insight" in expand) for s in page]}
        if not last:
            out["nextPage"] = f"{self.site}/rest/api/3/project/search?startAt={start + size}&maxResults={size}"
        return out

    # -- development panel
    def dev_status(self, issue_id, app, data_type):
        """The development panel: PRs from the mock's state, branches and commits from the bare repos."""
        with self.lock:
            issue = next((i for i in self.state["issues"].values() if i["id"] == issue_id), None)
            key = issue["key"] if issue else ""
            prs = [self.dev_pr(p) for p in self.state["prs"].values() if key and (mentions_key(p["title"], key) or mentions_key(p["source"], key))]
        if not re.fullmatch(r"[A-Z][A-Z0-9]+-\d+", key) or app != "bitbucket":
            return {"errors": [], "detail": []}
        instance = {"singleInstance": True, "baseUrl": "https://bitbucket.org", "name": "Bitbucket Cloud", "typeName": "Bitbucket Cloud", "id": "bitbucket", "type": "bitbucket"}
        detail = {"branches": [], "pullRequests": [], "repositories": [], "_instance": instance}
        if data_type in ("pullrequest", "branch"):
            detail["pullRequests"] = prs
        if data_type == "branch":
            detail["branches"] = self.dev_branches(key)
        if data_type == "repository":
            detail = {"repositories": self.dev_commits(key), "_instance": instance}
        return {"errors": [], "detail": [detail]}

    def dev_pr(self, p):
        repo = p["repo"]
        status = "DRAFT" if p["state"] == "OPEN" and p.get("draft") else p["state"]
        return {
            "author": {"name": self.people[p["author"]]["name"]}, "id": f"#{p['id']}", "name": p["title"], "commentCount": p["comment_count"],
            "source": {"branch": p["source"], "url": f"https://bitbucket.org/acme/{repo}/branch/{p['source']}"},
            "destination": {"branch": p["destination"], "url": f"https://bitbucket.org/acme/{repo}/branch/{p['destination']}"},
            "reviewers": [{"name": self.people[r["user"]]["name"], "approved": r["state"] == "approved"} for r in p["reviewers"]],
            "status": status, "url": f"https://bitbucket.org/acme/{repo}/pull-requests/{p['id']}", "lastUpdate": jira_time(parse(p["updated"])),
            "repositoryId": self.world["bitbucket"]["repos"][repo]["uuid"], "repositoryName": f"acme/{repo}", "repositoryUrl": f"https://bitbucket.org/acme/{repo}",
        }

    def repo_refs(self, name, bare):
        def compute():
            code, out = self.git(bare, "for-each-ref", "--format=%(refname:short)%09%(objectname)%09%(authorname)%09%(authordate:iso-strict)%09%(parent)%09%(subject)", "refs/heads")
            rows = []
            for line in out.splitlines() if code == 0 else []:
                parts = line.split("\t", 5)
                if len(parts) == 6:
                    rows.append(parts)
            return rows
        return self.cached(("refs", name), 5, compute)

    def dev_commit(self, repo, sha, author, when, parents, message):
        return {"id": sha, "displayId": sha[:11], "authorTimestamp": jira_time(parse(when)), "url": f"https://bitbucket.org/acme/{repo}/commits/{sha}",
                "author": {"name": author}, "fileCount": 0, "merge": len(parents.split()) > 1, "message": message, "files": []}

    def dev_branches(self, key):
        out = []
        for name, info in self.world["bitbucket"]["repos"].items():
            for branch, sha, author, when, parents, subject in self.repo_refs(name, info["bare"]):
                if mentions_key(branch, key):
                    out.append({"name": branch, "url": f"https://bitbucket.org/acme/{name}/branch/{branch}",
                                "createPullRequestUrl": f"https://bitbucket.org/acme/{name}/pull-requests/new?source={urllib.parse.quote(branch, safe='')}&t=1",
                                "repository": {"id": info["uuid"], "name": f"acme/{name}", "url": f"https://bitbucket.org/acme/{name}"},
                                "lastCommit": self.dev_commit(name, sha, author, when, parents, subject)})
        return out

    def dev_commits(self, key):
        repos = []
        for name, info in self.world["bitbucket"]["repos"].items():
            def compute(info=info):
                code, out = self.git(info["bare"], "log", "--all", "-E", f"--grep=(^|[^A-Z0-9]){key}([^0-9]|$)", "--format=%H%x09%an%x09%aI%x09%P%x09%B%x1e")
                return out if code == 0 else ""
            raw = self.cached(("log", name, key), 5, compute)
            commits = []
            for record in raw.split("\x1e"):
                parts = record.strip("\n").split("\t", 4)
                if len(parts) == 5:
                    sha, author, when, parents, message = parts
                    commits.append(self.dev_commit(name, sha, author, when, parents, message.strip()))
            if commits:
                repos.append({"name": f"acme/{name}", "url": f"https://bitbucket.org/acme/{name}", "avatar": "", "commits": commits})
        return repos

    # ============================================================================================ Bitbucket
    def rate_limited(self):
        rl = self.state["ratelimit"]
        return rl["manual"] if rl["manual"] is not None else rl["timeline"]

    def bitbucket(self, method, path, query, body, headers, base, raw_query):
        if self.rate_limited():
            raise ApiError(429, {"type": "error", "error": {"message": "Rate limit for this resource has been exceeded"}}, {"Retry-After": "60"})
        _, secret = self.credentials(headers)
        if not headers.get("Authorization") and path.startswith("/repositories/"):
            # Like Bitbucket for a private repository asked without credentials (a client that
            # dropped its token on a redirect sees this).
            raise bb_error(404, "You may not have access to this repository or it no longer exists in this workspace. If you think this repository exists and you have access, make sure you are authenticated.")
        if not secret or secret.strip() == "wrong":
            raise ApiError(401, {"type": "error", "error": {"message": "Token is invalid, expired, or not supported for this endpoint."}},
                           {"WWW-Authenticate": 'Basic realm="Bitbucket.org HTTP"'})
        ws = self.world["bitbucket"]["workspace"]["slug"]
        with self.lock:
            fields = (query.get("fields") or [None])[0]
            if path in ("/user", "/user/"):
                return 200, self.project(self.bb_me(), fields), {}
            m = re.fullmatch(r"/workspaces/([^/]+)/pullrequests/([^/]+)/?", path)
            if m:
                self.bb_workspace(m.group(1))
                user = self.person_by_name(m.group(2))
                if not user:
                    raise bb_error(404, f"User {m.group(2)} not found")
                prs = [p for p in self.state["prs"].values() if p["author"] == user]
                return 200, self.bb_page(prs, query, base, path, raw_query, fields), {}
            m = re.fullmatch(r"/repositories/([^/]+)/?", path)
            if m:
                self.bb_workspace(m.group(1))
                values = [self.bb_repo_json(n) for n in self.world["bitbucket"]["repos"]]
                return 200, self.project(self.paginate(values, query, base, path, raw_query, 10), fields), {}
            m = re.fullmatch(r"/repositories/([^/]+)/([^/]+)(/.*)?", path)
            if not m:
                raise bb_error(404, "Resource not found", detail="There is no API hosted at this URL.\n\nFor information about our API's, please refer to the documentation at: https://developer.atlassian.com/bitbucket/api/2/reference/")
            self.bb_workspace(m.group(1))
            repo, rest = m.group(2), (m.group(3) or "").rstrip("/")
            if repo not in self.world["bitbucket"]["repos"]:
                raise bb_error(404, "You may not have access to this repository or it no longer exists in this workspace. If you think this repository exists and you have access, make sure you are authenticated.")
            if rest == "":
                return 200, self.project(self.bb_repo_json(repo), fields), {}
            # What a PR changes (the PR page).
            m = re.fullmatch(r"/pullrequests/(\d+)/(diff|diffstat|commits)", rest)
            if m and method == "GET":
                pr = self.state["prs"].get(f"{repo}#{m.group(1)}")
                if not pr:
                    raise bb_error(404, "Pull request not found")
                if m.group(2) in ("diff", "diffstat"):
                    # Like Bitbucket: a redirect to the repository's diff(stat) of the two commits. A
                    # client that drops its token on the redirect gets the private-repository 404.
                    _, base_sha, head_sha = self.bb_shas(pr)
                    keep = [(k, v) for k, v in urllib.parse.parse_qsl(raw_query, keep_blank_values=True)]
                    params = urllib.parse.urlencode(keep + [("from_pullrequest_id", m.group(1)), ("topic", "true")])
                    spec = f"{ws}/{repo}:{(head_sha or '')[:12]}%0D{(base_sha or '')[:12]}"
                    return 302, None, {"Location": f"{base}/repositories/{ws}/{repo}/{m.group(2)}/{spec}?{params}"}
                return 200, self.project(self.paginate(self.bb_commits(pr), query, base, path, raw_query, 10, cap=100), fields), {}
            # The repository's diff(stat) a PR's redirects to (the PR from `from_pullrequest_id`).
            m = re.fullmatch(r"/(diff|diffstat)/.+", rest)
            if m and method == "GET":
                pr = self.state["prs"].get(f"{repo}#{(query.get('from_pullrequest_id') or [''])[0]}")
                if not pr:
                    raise bb_error(404, "Commit not found")
                if m.group(1) == "diff":
                    bare, base_sha, head_sha = self.bb_shas(pr)
                    return 200, self.diff_text(bare, base_sha, head_sha).encode("utf-8"), {"Content-Type": "text/plain; charset=utf-8"}
                return 200, self.project(self.paginate(self.bb_diffstat(pr), query, base, path, raw_query, 500, cap=500), fields), {}
            if rest == "/pullrequests" and method == "GET":
                prs = [p for p in self.state["prs"].values() if p["repo"] == repo]
                q = (query.get("q") or [None])[0]
                if q:
                    predicate = bbql(q)
                    prs = [p for p in prs if predicate(self.bb_pr_json(p))]
                return 200, self.bb_page(prs, query, base, path, raw_query, fields), {}
            if rest == "/pullrequests" and method == "POST":
                pr = self.bb_create(repo, body if isinstance(body, dict) else {})
                return 201, self.bb_pr_json(pr), {"Location": f"{BB_API}/repositories/{ws}/{repo}/pullrequests/{pr['id']}"}
            m = re.fullmatch(r"/pullrequests/(\d+)(/tasks|/statuses|/comments|/activity|/approve|/request-changes|/decline|/merge|/mergeability/checks)?", rest)
            if m:
                pr = self.state["prs"].get(f"{repo}#{m.group(1)}")
                if not pr:
                    raise bb_error(404, "Pull request not found")
                sub = m.group(2)
                data = body if isinstance(body, dict) else {}
                if not sub and method == "PUT":
                    return 200, self.bb_update(pr, data), {}
                if not sub:
                    return 200, self.project(self.bb_pr_json(pr), fields), {}
                if sub == "/tasks":
                    return 200, self.project(self.paginate([self.bb_task_json(pr, n, t) for n, t in enumerate(pr["tasks"], 1)], query, base, path, raw_query, 10, cap=100), fields), {}
                if sub == "/statuses":
                    return 200, self.project(self.paginate([self.bb_status_json(pr, s) for s in pr["statuses"]], query, base, path, raw_query, 10, cap=100), fields), {}
                if sub == "/comments" and method == "POST":
                    return 201, self.bb_comment(pr, data), {}
                if sub == "/activity" and method == "GET":
                    return 200, self.project(self.paginate(self.bb_activity(pr), query, base, path, raw_query, 10, cap=50), fields), {}
                if sub == "/comments":
                    comments = self.bb_comments(pr)
                    if (query.get("sort") or [""])[0] == "-created_on":
                        comments.reverse()
                    return 200, self.project(self.paginate(comments, query, base, path, raw_query, 10, cap=100), fields), {}
                if sub in ("/approve", "/request-changes") and method in ("POST", "DELETE"):
                    return self.bb_verdict(pr, sub[1:], method)
                if sub == "/decline" and method == "POST":
                    return 200, self.bb_decline(pr, data), {}
                if sub == "/mergeability/checks" and method == "GET":
                    fail = self.state.get("mergeability_fail")
                    if fail == 403:
                        raise bb_error(403, "Your credentials lack one or more required privilege scopes.", detail="read:pullrequest:bitbucket")
                    if fail == 404:
                        raise bb_error(404, "Resource not found")
                    if fail == 500:
                        raise bb_error(500, "Custom merge check results are not available right now.")
                    checks = [{k: v for k, v in c.items() if k != "label"} for c in self.bb_merge_checks(pr)]
                    return 200, {"size": len(checks), "values": checks}, {}
                if sub == "/merge" and method == "POST":
                    if pr["state"] != "OPEN" or pr.get("draft"):
                        raise bb_error(400, "This pull request can't be merged: it is a draft or not open.")
                    # Like Bitbucket with "Prevent a merge with unresolved merge checks": the
                    # message counts them, `fields` names them.
                    failed = [c for c in self.bb_merge_checks(pr) if c["type"] == "standard_merge_check" and c["blocking"]]
                    if failed:
                        n = len(failed)
                        raise bb_error(400, f"{n} failed merge check{'' if n == 1 else 's'}", fields={"merge_checks": [c["label"] for c in failed]})
                    options = body if isinstance(body, dict) else {}
                    strategy = options.get("merge_strategy") or self.bb_default_strategy(repo)
                    if strategy not in BB_STRATEGIES:
                        raise bb_error(400, f"merge_strategy: {strategy} is not a valid merge strategy for {pr['destination']}",
                                       fields={"merge_strategy": [f"Valid strategies are: {', '.join(BB_STRATEGIES)}"]})
                    bare = self.world["bitbucket"]["repos"][repo]["bare"]
                    if strategy.endswith("fast_forward") and not self.is_ancestor(bare, pr["destination"], pr["source"]):
                        raise bb_error(400, f"Unable to merge: {pr['destination']} has commits {pr['source']} doesn't have, so it can't be fast-forwarded.")
                    close = options.get("close_source_branch", pr.get("close_source_branch", True))
                    self.apply_op({"op": "pr_merge", "repo": repo, "id": pr["id"], "by": self.me, "strategy": strategy, "close": close})
                    return 200, self.bb_pr_json(pr), {}
                if method != "GET":
                    raise bb_error(405, "Method not allowed")
                return 200, self.project(self.paginate([], query, base, path, raw_query, 10), fields), {}
        raise bb_error(404, "Resource not found", detail="There is no API hosted at this URL.\n\nFor information about our API's, please refer to the documentation at: https://developer.atlassian.com/bitbucket/api/2/reference/")

    def bb_verdict(self, pr, what, method):
        """POST/DELETE …/approve and …/request-changes as Sam: one verdict at a time (approving
        replaces a change request and the other way round), never on his own PRs."""
        noun = "approve" if what == "approve" else "request changes on"
        if pr["state"] != "OPEN":
            raise bb_error(400, f"You can't {noun} a pull request that isn't open.")
        if pr["author"] == self.me:
            raise bb_error(400, f"You can't {noun} your own pull request.")
        state = "approved" if what == "approve" else "changes_requested"
        if method == "DELETE":
            mine = next((r for r in pr["reviewers"] if r["user"] == self.me), None)
            if mine and mine["state"] == state:
                self.apply_op({"op": "pr_review", "repo": pr["repo"], "id": pr["id"], "user": self.me, "state": None})
                self.log_line("PR", f"{pr['repo']}#{pr['id']}: {self.me} took back {state}")
            return 204, None, {}
        self.apply_op({"op": "pr_review", "repo": pr["repo"], "id": pr["id"], "user": self.me, "state": state})
        self.log_line("PR", f"{pr['repo']}#{pr['id']}: {self.me} {state}")
        return 200, {"type": "participant", "user": self.bb_user(self.me), "role": "REVIEWER", "approved": state == "approved", "state": state}, {}

    def bb_comment(self, pr, body):
        """POST …/comments as Sam: `content.raw`, plus `parent.id` to answer in that comment's thread."""
        raw = ((body.get("content") or {}).get("raw") or "").strip()
        if not raw:
            raise bb_error(400, "content.raw: This field is required.", fields={"content.raw": ["This field is required."]})
        parent = (body.get("parent") or {}).get("id")
        if parent is not None and not any(c["id"] == parent for c in self.bb_comments(pr)):
            raise bb_error(400, f"parent: comment {parent} doesn't exist on this pull request.")
        at = now().isoformat()
        pr.setdefault("added", []).append([self.me, raw, at, parent])
        pr["comment_count"] += 1
        pr["updated"] = at
        self.touch()
        self.log_line("PR", f"{pr['repo']}#{pr['id']}: {self.me} commented" + (f" under {parent}" if parent else ""))
        return self.bb_comments(pr)[-1]

    def bb_decline(self, pr, body):
        """POST …/decline: an open PR only; its branch stays."""
        if pr["state"] != "OPEN":
            raise bb_error(400, "You can't decline a pull request that isn't open.")
        at = now().isoformat()
        source_commit = self.branch_sha(self.world["bitbucket"]["repos"][pr["repo"]]["bare"], pr["source"])
        pr.update(state="DECLINED", closed_by=self.me, updated=at, closed=at, reason=body.get("message") or "", source_commit=source_commit or pr.get("source_commit"))
        self.touch()
        self.log_line("PR", f"declined {pr['repo']}#{pr['id']}")
        return self.bb_pr_json(pr)

    def bb_update(self, pr, body):
        """PUT …/pullrequests/{id}: title, description, draft, close_source_branch and reviewers
        (`{uuid}`s, the author never among them); open PRs only."""
        if pr["state"] != "OPEN":
            raise bb_error(400, "Only open pull requests can be updated.")
        if "title" in body and not (body.get("title") or "").strip():
            raise bb_error(400, "title: This field is required.", fields={"title": ["This field is required."]})
        for field in ("title", "description"):
            if field in body:
                pr[field] = body[field] or ""
        if "draft" in body:
            pr["draft"] = bool(body["draft"])
        if "reviewers" in body:
            keys = []
            for r in body["reviewers"] or []:
                key = self.person_by_name(r.get("uuid") or r.get("account_id") or "")
                if not key:
                    raise bb_error(400, f"reviewers: {r.get('uuid') or r} is not a valid user.")
                if key == pr["author"]:
                    raise bb_error(400, f"{self.people[key]['name']} is the author and cannot be included as a reviewer.")
                keys.append(key)
            pr["reviewers"] = [next((r for r in pr["reviewers"] if r["user"] == k), {"user": k, "state": None, "at": None}) for k in keys]
        pr["updated"] = now().isoformat()
        self.touch()
        self.log_line("PR", f"updated {pr['repo']}#{pr['id']}: {', '.join(sorted(body))}")
        return self.bb_pr_json(pr)

    def bb_workspace(self, slug):
        ws = self.world["bitbucket"]["workspace"]
        if slug not in (ws["slug"], ws["uuid"]):
            raise bb_error(404, f"No workspace with identifier '{slug}'.")

    def bb_user(self, key):
        p = self.people[key]
        quoted = urllib.parse.quote(p["bb_uuid"], safe="")
        return {"display_name": p["name"], "links": {"self": {"href": f"{BB_API}/users/{quoted}"}, "html": {"href": f"https://bitbucket.org/{quoted}/"}},
                "type": "user", "uuid": p["bb_uuid"], "account_id": p["bb_account_id"], "nickname": p["bb_nickname"]}

    def bb_me(self):
        me = self.bb_user(self.me)
        me.update(created_on="2019-04-02T08:15:43.102938+00:00", is_staff=False, account_status="active", location=None, has_2fa_enabled=None)
        return me

    def bb_repo_json(self, name):
        info = self.world["bitbucket"]["repos"][name]
        return {"type": "repository", "full_name": f"acme/{name}", "name": name, "slug": name, "uuid": info["uuid"], "is_private": True,
                "description": info.get("description", ""), "language": info.get("language", ""), "mainbranch": {"name": info["default"], "type": "branch"},
                "links": {"self": {"href": f"{BB_API}/repositories/acme/{name}"}, "html": {"href": f"https://bitbucket.org/acme/{name}"},
                          "clone": [{"name": "ssh", "href": f"git@bitbucket.org:acme/{name}.git"}, {"name": "https", "href": f"https://bitbucket.org/acme/{name}.git"}]},
                "workspace": {"type": "workspace", "slug": "acme", "name": "Acme", "uuid": self.world["bitbucket"]["workspace"]["uuid"]}}

    def repo_ref(self, name):
        info = self.world["bitbucket"]["repos"][name]
        return {"type": "repository", "full_name": f"acme/{name}", "name": name, "uuid": info["uuid"],
                "links": {"self": {"href": f"{BB_API}/repositories/acme/{name}"}, "html": {"href": f"https://bitbucket.org/acme/{name}"}}}

    def resolve_statuses(self, pr):
        """Pipelines started by the mock finish on their own after `resolve_after` seconds."""
        changed = False
        for s in pr["statuses"]:
            if s.get("resolve_at") and time.time() >= s["resolve_at"]:
                s["state"] = s.pop("final", "SUCCESSFUL")
                s["updated"] = dt.datetime.fromtimestamp(s.pop("resolve_at")).astimezone().isoformat()
                changed = True
        if changed:
            self.touch()

    def bb_pr_json(self, p):
        self.resolve_statuses(p)
        repo, bare = p["repo"], self.world["bitbucket"]["repos"][p["repo"]]["bare"]
        src_sha = (self.branch_sha(bare, p["source"]) if p["state"] == "OPEN" else None) or p.get("source_commit") or ""
        dst_sha = self.branch_sha(bare, p["destination"]) or ""
        commit = lambda sha: {"type": "commit", "hash": sha[:12], "links": {"self": {"href": f"{BB_API}/repositories/acme/{repo}/commit/{sha[:12]}"}, "html": {"href": f"https://bitbucket.org/acme/{repo}/commits/{sha[:12]}"}}} if sha else None  # noqa: E731
        api = f"{BB_API}/repositories/acme/{repo}/pullrequests/{p['id']}"
        description = p.get("description") or ""
        return {
            "comment_count": p["comment_count"], "task_count": sum(1 for t in p["tasks"] if t["state"] == "UNRESOLVED"),
            "type": "pullrequest", "id": p["id"], "title": p["title"], "description": description,
            "rendered": {"title": {"type": "rendered", "raw": p["title"], "markup": "markdown", "html": f"<p>{p['title']}</p>"},
                         "description": {"type": "rendered", "raw": description, "markup": "markdown", "html": f"<p>{description}</p>"}},
            "summary": {"type": "rendered", "raw": description, "markup": "markdown", "html": f"<p>{description}</p>"},
            "state": p["state"], "draft": bool(p.get("draft")),
            "merge_commit": commit(p["merge_commit"]) if p.get("merge_commit") else None,
            "close_source_branch": p.get("close_source_branch", True), "closed_by": self.bb_user(p["closed_by"]) if p.get("closed_by") and p["state"] != "OPEN" else None,
            "author": self.bb_user(p["author"]), "reason": p.get("reason") or "",
            "created_on": bitbucket_time(parse(p["created"])), "updated_on": bitbucket_time(parse(p["updated"])),
            "destination": {"branch": {"name": p["destination"], "merge_strategies": BB_STRATEGIES, "default_merge_strategy": self.bb_default_strategy(repo)},
                            "commit": commit(dst_sha), "repository": self.repo_ref(repo)},
            "source": {"branch": {"name": p["source"]}, "commit": commit(src_sha), "repository": self.repo_ref(repo)},
            "reviewers": [self.bb_user(r["user"]) for r in p["reviewers"]],
            "participants": [{"type": "participant", "user": self.bb_user(r["user"]), "role": "REVIEWER", "approved": r["state"] == "approved",
                              "state": r["state"], "participated_on": bitbucket_time(parse(r["at"])) if r.get("at") else None} for r in p["reviewers"]]
                            + [{"type": "participant", "user": self.bb_user(u), "role": "PARTICIPANT", "approved": False, "state": None,
                                "participated_on": bitbucket_time(parse(p["updated"]))} for u in p.get("participants") or []],
            "links": {"self": {"href": api}, "html": {"href": f"https://bitbucket.org/acme/{repo}/pull-requests/{p['id']}"},
                      "commits": {"href": f"{api}/commits"}, "approve": {"href": f"{api}/approve"}, "diff": {"href": f"{api}/diff"},
                      "diffstat": {"href": f"{api}/diffstat"}, "comments": {"href": f"{api}/comments"}, "activity": {"href": f"{api}/activity"},
                      "merge": {"href": f"{api}/merge"}, "decline": {"href": f"{api}/decline"}, "statuses": {"href": f"{api}/statuses"}},
        }

    def bb_default_strategy(self, repo):
        return self.world["bitbucket"]["repos"][repo].get("merge_strategy") or "merge_commit"

    def bb_merge_checks(self, pr):
        """GET …/mergeability/checks: the state, permission and Git checks, then one
        standard_merge_check per merge check the repository sets (content.py `merge_checks`),
        evaluated now. `label` is the mock's own (what a failed merge names in `fields`)."""
        repo = pr["repo"]
        info = self.world["bitbucket"]["repos"][repo]
        rules = info.get("merge_checks") or {}
        enforced = bool(rules.get("enforce", True))
        self.resolve_statuses(pr)
        open_ = pr["state"] == "OPEN" and not pr.get("draft")
        state = "DRAFT" if pr.get("draft") and pr["state"] == "OPEN" else pr["state"]
        checks = [
            {"type": "pullrequest_state_check", "status": "PASSED" if open_ else "FAILED", "state": state, "blocking": not open_, "required": True},
            {"type": "current_user_permission_check", "status": "PASSED", "blocking": False, "required": True},
            {"type": "git_mergeability_check", "status": "PASSED", "reason": "clean", "blocking": False, "required": True},
        ]
        approved = [r for r in pr["reviewers"] if r["state"] == "approved"]
        defaults = set(info.get("default_reviewers") or [])
        builds = sum(1 for s in pr["statuses"] if s["state"] == "SUCCESSFUL")
        open_tasks = sum(1 for t in pr["tasks"] if t["state"] == "UNRESOLVED")
        bare = info["bare"]
        behind = self.ahead_count(bare, pr["source"], pr["destination"]) if pr["state"] == "OPEN" else 0

        def standard(kind, label, ok, requirement, observed):
            checks.append({"type": "standard_merge_check", "status": "PASSED" if ok else "FAILED", "required": enforced,
                           "blocking": enforced and not ok, "check": {"type": "standard_merge_check_definition", "kind": kind},
                           "requirement": requirement, "observed": observed, "label": label})

        if "minimum_approvals" in rules:
            n = rules["minimum_approvals"]
            standard("minimum_approvals", f"{n}+ approval{'' if n == 1 else 's'}", len(approved) >= n, {"minimum_approvals": n}, {"approval_count": len(approved)})
        if "maximum_commits_behind" in rules:
            n = rules["maximum_commits_behind"]
            standard("maximum_commits_behind", f"Up to {n} commits behind the destination branch", behind <= n, {"maximum_commits_behind": n}, {"commits_behind": behind})
        if "minimum_default_reviewer_approvals" in rules:
            n = rules["minimum_default_reviewer_approvals"]
            have = sum(1 for r in approved if r["user"] in defaults)
            standard("minimum_default_reviewer_approvals", f"{n}+ approval{'' if n == 1 else 's'} from default reviewers", have >= n,
                     {"minimum_default_reviewer_approvals": n}, {"approval_count": have})
        if "minimum_successful_builds" in rules:
            n = rules["minimum_successful_builds"]
            standard("minimum_successful_builds", f"{n}+ successful build{'' if n == 1 else 's'}", builds >= n, {"minimum_successful_builds": n}, {"successful_build_count": builds})
        if rules.get("no_changes_requested"):
            requested = sum(1 for r in pr["reviewers"] if r["state"] == "changes_requested")
            standard("no_changes_requested", "No changes requested", requested == 0, {}, {"changes_requested_count": requested})
        if rules.get("resolved_comments"):
            unresolved = pr.get("unresolved_comments", 0)
            standard("resolved_comments", "All comments resolved", unresolved == 0, {}, {"unresolved_count": unresolved})
        if rules.get("resolved_tasks"):
            standard("resolved_tasks", "All tasks resolved", open_tasks == 0, {}, {"unresolved_count": open_tasks})
        return checks

    @staticmethod
    def thread(pr, count, people):
        """(who, text, when, parent) of a PR's `count` comments, oldest first: its own `said`, then
        filler from `people`, spread between its creation and `commented` (when the world was made,
        so they keep their times when the PR changes later), then those `added` since (by the
        timeline, or by Sam: with the comment they answer)."""
        filler = ["Looks good to me.", "Small nit inline, otherwise fine.", "Can you add a test for this?", "Done, thanks for the review.",
                  "Rebased on main.", "Works on staging."]
        said = [tuple(c) for c in pr.get("said") or []]
        added = pr.get("added") or []
        made = count - len(added)
        start, end = parse(pr["created"]), parse(pr.get("commented") or pr["updated"])
        out = []
        for n in range(made):
            who, text = said[n] if n < len(said) else (people[n % len(people)], filler[n % len(filler)])
            out.append((who, text, start + (end - start) * (n + 1) / (made + 1), None))
        return out + [(who, text, parse(at), (rest or [None])[0]) for who, text, at, *rest in added]

    def bb_comments(self, pr):
        """`comment_count` comments, oldest first (see `thread`)."""
        people = [r["user"] for r in pr["reviewers"]] + [pr["author"]]
        out = []
        for n, (who, text, at, parent) in enumerate(self.thread(pr, pr["comment_count"], people)):
            comment = {"id": pr["id"] * 1000 + n + 1, "type": "pullrequest_comment", "created_on": bitbucket_time(at), "updated_on": bitbucket_time(at),
                       "content": {"type": "rendered", "raw": text, "markup": "markdown", "html": f"<p>{text}</p>"},
                       "user": self.bb_user(who), "deleted": False, "pending": False,
                       "links": {"html": {"href": f"https://bitbucket.org/acme/{pr['repo']}/pull-requests/{pr['id']}#comment-{pr['id'] * 1000 + n + 1}"}}}
            if parent:
                comment["parent"] = {"id": parent, "links": {"html": {"href": f"https://bitbucket.org/acme/{pr['repo']}/pull-requests/{pr['id']}#comment-{parent}"}}}
            out.append(comment)
        out += self.bb_inline_comments(pr, pr["id"] * 1000 + 500)
        out.sort(key=lambda c: parse(c["created_on"]))
        return out

    def bb_task_json(self, pr, n, t):
        created = parse(pr["created"])
        return {"id": pr["id"] * 100 + n, "created_on": bitbucket_time(created), "updated_on": bitbucket_time(parse(pr["updated"])),
                "state": t["state"], "content": {"type": "rendered", "raw": t["content"], "markup": "markdown", "html": f"<p>{t['content']}</p>"},
                "creator": self.bb_user(next((r["user"] for r in pr["reviewers"]), pr["author"])), "pending": False,
                "resolved_on": bitbucket_time(parse(pr["updated"])) if t["state"] == "RESOLVED" else None,
                "resolved_by": self.bb_user(pr["author"]) if t["state"] == "RESOLVED" else None,
                "links": {"self": {"href": f"{BB_API}/repositories/acme/{pr['repo']}/pullrequests/{pr['id']}/tasks/{pr['id'] * 100 + n}"}}}

    def bb_status_json(self, pr, s):
        repo, bare = pr["repo"], self.world["bitbucket"]["repos"][pr["repo"]]["bare"]
        sha = self.branch_sha(bare, pr["source"]) or pr.get("source_commit") or ""
        number = re.search(r"#(\d+)", s.get("name", "")) or None
        return {"key": s["key"], "type": "build", "state": s["state"], "name": s.get("name") or s["key"], "refname": pr["source"],
                "description": s.get("description") or {"SUCCESSFUL": "Passed", "FAILED": "Failed", "INPROGRESS": "Running", "STOPPED": "Stopped"}.get(s["state"], ""),
                "url": f"https://bitbucket.org/acme/{repo}/pipelines/results/{number.group(1) if number else 1}",
                "created_on": bitbucket_time(parse(pr["created"])), "updated_on": bitbucket_time(parse(s.get("updated") or pr["updated"])),
                "commit": {"type": "commit", "hash": sha}, "links": {"commit": {"href": f"{BB_API}/repositories/acme/{repo}/commit/{sha}"}}}

    # ---------------------------------------------------------------- what a PR changes (from the bare repos)
    def pr_shas(self, bare, target, head, merge_commit=None):
        """(base, head) of what a PR changes: a merged one its merge commit against its first parent,
        an open (or declined) one its head against the merge base with its target branch."""
        if merge_commit:
            code, out = self.git(bare, "rev-parse", "--verify", "--quiet", f"{merge_commit}^1")
            if code == 0 and out.strip():
                return out.strip(), merge_commit
        target_sha = self.branch_sha(bare, target)
        if not head or not target_sha:
            return None, None
        code, out = self.git(bare, "merge-base", target_sha, head)
        return (out.strip() if code == 0 and out.strip() else target_sha), head

    def bb_shas(self, pr):
        bare = self.world["bitbucket"]["repos"][pr["repo"]]["bare"]
        head = (self.branch_sha(bare, pr["source"]) if pr["state"] == "OPEN" else None) or pr.get("source_commit")
        return (bare, *self.pr_shas(bare, pr["destination"], head, pr.get("merge_commit") if pr["state"] == "MERGED" else None))

    def gh_shas(self, pr):
        bare = self.world["github"]["repos"][pr["repo"]]["bare"]
        return (bare, *self.pr_shas(bare, pr["base"], self.gh_head_sha(pr), pr.get("merge_commit") if pr.get("merged") else None))

    def diff_text(self, bare, base, head):
        if not base or not head:
            return ""
        return self.cached(("diff", str(bare), base, head), 60, lambda: self.git(bare, "diff", "--no-color", "-M", base, head)[1])

    def diff_files(self, bare, base, head):
        """[{status, path, old, added, removed, binary}] of a diff (`git diff --name-status/--numstat -M`)."""
        if not base or not head:
            return []

        def compute():
            _, names = self.git(bare, "diff", "--name-status", "-M", "-z", base, head)
            _, nums = self.git(bare, "diff", "--numstat", "-M", "-z", base, head)
            files, tokens = [], names.split("\0")
            i = 0
            while i < len(tokens) and tokens[i]:
                status = tokens[i][0]
                if status in "RC":
                    files.append({"status": status, "old": tokens[i + 1], "path": tokens[i + 2]})
                    i += 3
                else:
                    files.append({"status": status, "old": None, "path": tokens[i + 1]})
                    i += 2
            counts, tokens = {}, nums.split("\0")
            i = 0
            while i < len(tokens) and tokens[i]:
                added, removed, path = tokens[i].split("\t", 2)
                if path == "":  # a rename: old and new path follow
                    path = tokens[i + 2]
                    i += 3
                else:
                    i += 1
                counts[path] = (added, removed)
            for f in files:
                added, removed = counts.get(f["path"], ("0", "0"))
                f["binary"] = added == "-"
                f["added"], f["removed"] = (0, 0) if f["binary"] else (int(added), int(removed))
            return files
        return self.cached(("files", str(bare), base, head), 60, compute)

    @staticmethod
    def file_patches(text):
        """{path: patch from its first hunk} of a git diff."""
        out = {}
        for section in re.split(r"(?m)^(?=diff --git )", text):
            if not section.startswith("diff --git "):
                continue
            m = re.search(r"(?m)^\+\+\+ b/(.*)$", section) or re.search(r"(?m)^rename to (.*)$", section) or re.search(r" b/(.*)$", section.splitlines()[0])
            hunk = section.find("\n@@")
            out[m.group(1)] = section[hunk + 1:] if hunk >= 0 else ""
        return out

    @staticmethod
    def added_line(patch, nth=1):
        """The new-side number of the `nth` added line of a patch, or None."""
        new, seen = 0, 0
        for line in patch.splitlines():
            m = re.match(r"@@ -\d+(?:,\d+)? \+(\d+)", line)
            if m:
                new = int(m.group(1))
                continue
            if line.startswith("+"):
                seen += 1
                if seen == nth:
                    return new
                new += 1
            elif line.startswith(" ") or line == "":
                new += 1
        return None

    def log_commits(self, bare, base, head):
        """[(sha, author name, ISO date, subject)] of base..head, oldest first."""
        if not base or not head:
            return []
        _, out = self.git(bare, "log", "--reverse", "--format=%H%x1f%an%x1f%aI%x1f%s%x1e", f"{base}..{head}")
        return [tuple(rec.strip("\n").split("\x1f")) for rec in out.split("\x1e") if rec.strip()]

    def bb_inline_comments(self, pr, first_id):
        """The world's comments on diff lines (`inline`: who, path, text, nth added line, replies), each
        on the nth added line of its file in the PR's diff, at fixed times like `thread`."""
        bare, base, head = self.bb_shas(pr)
        patches = self.file_patches(self.diff_text(bare, base, head))
        start, end = parse(pr["created"]), parse(pr.get("commented") or pr["updated"])
        out, n = [], 0
        for k, (who, path, text, nth, replies) in enumerate(pr.get("inline") or []):
            line = self.added_line(patches.get(path, ""), nth)
            root = None
            for j, (author, words) in enumerate([(who, text), *replies]):
                n += 1
                at = start + (end - start) * (0.3 + 0.1 * k + 0.03 * j)
                cid = first_id + n
                comment = {"id": cid, "type": "pullrequest_comment", "created_on": bitbucket_time(at), "updated_on": bitbucket_time(at),
                           "content": {"type": "rendered", "raw": words, "markup": "markdown", "html": f"<p>{words}</p>"},
                           "user": self.bb_user(author), "deleted": False, "pending": False,
                           "inline": {"path": path, "to": line, "from": None},
                           "links": {"html": {"href": f"https://bitbucket.org/acme/{pr['repo']}/pull-requests/{pr['id']}#comment-{cid}"}}}
                if root:
                    comment["parent"] = {"id": root}
                root = root or cid
                out.append(comment)
        return out

    def bb_diffstat(self, pr):
        bare, base, head = self.bb_shas(pr)
        status = {"A": "added", "D": "removed", "M": "modified", "R": "renamed", "C": "added"}
        return [{"type": "diffstat", "status": status.get(f["status"], "modified"), "lines_added": f["added"], "lines_removed": f["removed"],
                 "old": {"path": f["old"] or f["path"], "type": "commit_file"} if f["status"] != "A" else None,
                 "new": {"path": f["path"], "type": "commit_file"} if f["status"] != "D" else None}
                for f in self.diff_files(bare, base, head)]

    def bb_commits(self, pr):
        bare, base, head = self.bb_shas(pr)
        out = []
        for sha, name, date, subject in reversed(self.log_commits(bare, base, head)):
            who = self.person_by_name(name)
            email = self.people[who]["email"] if who else "unknown@acme.dev"
            out.append({"type": "commit", "hash": sha, "date": date, "message": subject + "\n",
                        "author": {"type": "author", "raw": f"{name} <{email}>", **({"user": self.bb_user(who)} if who else {})},
                        "links": {"html": {"href": f"https://bitbucket.org/acme/{pr['repo']}/commits/{sha}"}}})
        return out

    def bb_activity(self, pr):
        """The PR's activity, newest first: opened, verdicts, comments, merged or declined."""
        ref = {"type": "pullrequest", "id": pr["id"], "title": pr["title"]}
        items = [(parse(pr["created"]), {"update": {"state": "OPEN", "date": bitbucket_time(parse(pr["created"])), "author": self.bb_user(pr["author"]),
                                                    "title": pr["title"], "description": pr.get("description") or "", "reason": ""}})]
        for r in pr["reviewers"]:
            if r["state"] in ("approved", "changes_requested") and r.get("at"):
                key = "approval" if r["state"] == "approved" else "changes_requested"
                items.append((parse(r["at"]), {key: {"date": bitbucket_time(parse(r["at"])), "user": self.bb_user(r["user"]), "pullrequest": ref}}))
        for c in self.bb_comments(pr):
            items.append((parse(c["created_on"]), {"comment": c}))
        if pr["state"] in ("MERGED", "DECLINED"):
            at = parse(pr.get("closed") or pr["updated"])
            items.append((at, {"update": {"state": pr["state"], "date": bitbucket_time(at), "author": self.bb_user(pr.get("closed_by") or pr["author"]),
                                          "title": pr["title"], "reason": pr.get("reason") or ""}}))
        items.sort(key=lambda item: item[0], reverse=True)
        return [{**item, "pull_request": ref} for _, item in items]

    def gh_files(self, pr):
        bare, base, head = self.gh_shas(pr)
        patches = self.file_patches(self.diff_text(bare, base, head))
        status = {"A": "added", "D": "removed", "M": "modified", "R": "renamed", "C": "copied"}
        out = []
        for f in self.diff_files(bare, base, head):
            item = {"sha": head, "filename": f["path"], "status": status.get(f["status"], "modified"), "additions": f["added"], "deletions": f["removed"],
                    "changes": f["added"] + f["removed"], "blob_url": f"https://github.com/{pr['repo']}/blob/{head}/{f['path']}"}
            if f["old"]:
                item["previous_filename"] = f["old"]
            if not f["binary"] and patches.get(f["path"]):
                item["patch"] = patches[f["path"]].rstrip("\n")
            out.append(item)
        return out

    def gh_timeline(self, pr):
        """The issue timeline: commits, conversation comments, reviews, merged or closed."""
        full = pr["repo"]
        bare, base, head = self.gh_shas(pr)
        items = []
        for sha, name, date, subject in self.log_commits(bare, base, head):
            items.append((parse(date), {"event": "committed", "sha": sha, "node_id": f"C_{sha[:12]}", "message": subject,
                                        "author": {"name": name, "email": "", "date": date}, "committer": {"name": name, "email": "", "date": date},
                                        "html_url": f"https://github.com/{full}/commit/{sha}"}))
        for c in self.gh_comments(pr):
            items.append((parse(c["created_at"]), {**c, "event": "commented", "actor": c["user"]}))
        for n, r in enumerate(pr.get("reviews") or [], 1):
            review = self.gh_review_json(pr, r, n)
            items.append((parse(review["submitted_at"]), {**review, "event": "reviewed"}))
        if pr.get("closed"):
            at = parse(pr["closed"])
            actor = self.gh_user(pr.get("closed_by") or pr["author"])
            if pr.get("merged"):
                items.append((at, {"event": "merged", "actor": actor, "created_at": github_time(at), "commit_id": pr.get("merge_commit")}))
            items.append((at, {"event": "closed", "actor": actor, "created_at": github_time(at)}))
        items.sort(key=lambda item: item[0])
        return [item for _, item in items]


    def bb_page(self, prs, query, base, path, raw_query, fields):
        states = [s.upper() for s in query.get("state", [])] or ["OPEN"]
        prs = [p for p in prs if p["state"] in states]
        sort = (query.get("sort") or ["-id"])[0]
        field, reverse = sort.lstrip("-"), sort.startswith("-")
        keyfn = {"updated_on": lambda p: parse(p["updated"]).timestamp(), "created_on": lambda p: parse(p["created"]).timestamp(),
                 "id": lambda p: p["id"], "title": lambda p: p["title"].lower()}.get(field, lambda p: p["id"])
        prs = sorted(prs, key=keyfn, reverse=reverse)
        page = self.paginate([self.bb_pr_json(p) for p in prs], query, base, path, raw_query, 10, cap=50)
        return self.project(page, fields)

    def paginate(self, values, query, base, path, raw_query, default, cap=100):
        try:
            size = max(1, min(int((query.get("pagelen") or [default])[0]), cap))
            page = max(1, int((query.get("page") or ["1"])[0]))
        except ValueError:
            raise bb_error(400, "Invalid pagelen or page")
        chunk = values[(page - 1) * size:page * size]
        out = {"pagelen": size, "size": len(values), "page": page, "values": chunk}
        params = [(k, v) for k, v in urllib.parse.parse_qsl(raw_query, keep_blank_values=True) if k != "page"]
        link = f"{base}{urllib.parse.quote(path, safe='/')}?"
        if page * size < len(values):
            out["next"] = link + urllib.parse.urlencode(params + [("page", str(page + 1))], safe=",")
        if page > 1:
            out["previous"] = link + urllib.parse.urlencode(params + [("page", str(page - 1))], safe=",")
        return out

    @staticmethod
    def project(obj, fields):
        """Bitbucket's partial responses: fields=a,b.c (whitelist), +x (add), -y (remove), * (all at a level)."""
        if not fields:
            return obj
        specs = [f.strip() for f in fields.split(",") if f.strip()]
        include = [f for f in specs if not f.startswith(("+", "-"))]
        exclude = [f[1:] for f in specs if f.startswith("-")]

        def tree(paths):
            root = {}
            for path in paths:
                node = root
                for part in path.split("."):
                    node = node.setdefault(part, {})
            return root

        def keep(value, node):
            if not node or "*" in node and len(node) == 1:
                return value
            if isinstance(value, list):
                return [keep(v, node) for v in value]
            if isinstance(value, dict):
                out = {}
                for k, sub in node.items():
                    if k == "*":
                        for kk, vv in value.items():
                            out.setdefault(kk, vv)
                    elif k in value:
                        out[k] = keep(value[k], sub)
                return out
            return value

        def drop(value, node):
            if isinstance(value, list):
                return [drop(v, node) for v in value]
            if isinstance(value, dict):
                out = dict(value)
                for k, sub in node.items():
                    if k in out:
                        if sub:
                            out[k] = drop(out[k], sub)
                        else:
                            del out[k]
                return out
            return value

        result = keep(obj, tree(include)) if include else obj
        return drop(result, tree(exclude)) if exclude else result

    def bb_create(self, repo, body):
        info = self.world["bitbucket"]["repos"][repo]
        title = (body.get("title") or "").strip()
        source = ((body.get("source") or {}).get("branch") or {}).get("name")
        destination = ((body.get("destination") or {}).get("branch") or {}).get("name") or info["default"]
        if not title:
            raise bb_error(400, "title: This field is required.", fields={"title": ["This field is required."]})
        if not source:
            raise bb_error(400, "source: This field is required.", fields={"source": ["This field is required."]})
        if not self.branch_sha(info["bare"], source):
            self.cache.pop(("sha", info["bare"], source), None)
            if not self.branch_sha(info["bare"], source):
                raise bb_error(400, f"source: Branch not found: {source}", fields={"source": [f"Branch not found: {source}"]})
        if not self.branch_sha(info["bare"], destination):
            raise bb_error(400, f"destination: Branch not found: {destination}", fields={"destination": [f"Branch not found: {destination}"]})
        if source == destination or self.ahead_count(info["bare"], destination, source) == 0:
            raise bb_error(400, "There are no changes to be pulled", fields={"source": ["There are no changes to be pulled"]})
        existing = next((p for p in self.state["prs"].values() if p["repo"] == repo and p["state"] == "OPEN" and p["source"] == source and p["destination"] == destination), None)
        if existing:
            raise bb_error(400, f"There is already an open pull request from {source} to {destination}: #{existing['id']}.",
                           fields={"source": [f"There is already an open pull request from {source} to {destination}."]})
        number = max([p["id"] for p in self.state["prs"].values() if p["repo"] == repo] + [0]) + 1
        reviewers = []
        for r in body.get("reviewers") or []:
            key = self.person_by_name(r.get("uuid") or r.get("account_id") or r.get("nickname") or "")
            if key and key != self.me:
                reviewers.append(key)
        if not reviewers:
            reviewers = [u for u in info.get("default_reviewers", []) if u != self.me]
        at = now().isoformat()
        self.state["pipeline"] += 1
        pr = {"repo": repo, "id": number, "title": title, "author": self.me, "state": "OPEN", "draft": bool(body.get("draft")),
              "close_source_branch": bool(body.get("close_source_branch")),
              "source": source, "destination": destination, "created": at, "updated": at, "description": body.get("description") or "",
              "reviewers": [{"user": u, "state": None, "at": None} for u in reviewers], "participants": [], "comment_count": 0, "tasks": [],
              "statuses": [{"key": "build", "name": f"Pipeline #{self.state['pipeline']} · build", "state": "INPROGRESS", "resolve_at": time.time() + 120, "final": "SUCCESSFUL"}],
              "closed_by": None, "reason": "", "source_commit": self.branch_sha(info["bare"], source), "merge_commit": None, "created_by_tester": True}
        self.state["prs"][f"{repo}#{number}"] = pr
        self.touch()
        self.log_line("PR", f"created {repo}#{number} {source} -> {destination}")
        return pr

    # ============================================================================================ GitHub
    def github(self, method, path, query, body, headers):
        _, secret = self.credentials(headers)
        if not secret or secret.strip() == "wrong":
            raise gh_error(401, "Bad credentials")
        gh = self.world["github"]
        with self.lock:
            if path in ("/user", "/user/"):
                return 200, self.gh_user_full(), {}
            if path == "/rate_limit":
                return 200, {"resources": {"core": {"limit": 5000, "used": 12, "remaining": 4988, "reset": int(time.time()) + 3600}}}, {}
            if path == "/search/issues":
                return 200, self.gh_search((query.get("q") or [""])[0], int((query.get("per_page") or ["30"])[0] or 30)), {}
            if path == "/graphql" and method == "POST":
                return 200, self.gh_graphql(body if isinstance(body, dict) else {}), {}
            m = re.fullmatch(r"/repos/([^/]+)/([^/]+)(/.*)?", path)
            if m:
                full = f"{m.group(1)}/{m.group(2)}"
                if full not in gh["repos"]:
                    raise gh_error(404, "Not Found")
                rest = (m.group(3) or "").rstrip("/")
                if rest == "":
                    return 200, self.gh_repo_json(full), {}
                if rest.startswith("/rules/branches/") and method == "GET":
                    return 200, [], {}
                if rest == "/pulls" and method == "POST":
                    pr = self.gh_create(full, body if isinstance(body, dict) else {})
                    return 201, self.gh_pr_json(pr), {"Location": f"{GH_API}/repos/{full}/pulls/{pr['number']}"}
                if rest == "/pulls":
                    state = (query.get("state") or ["open"])[0]
                    prs = [p for p in self.state["gh_prs"].values() if p["repo"] == full and (state == "all" or p["state"] == state)]
                    return 200, [self.gh_pr_json(p) for p in sorted(prs, key=lambda p: -p["number"])], {}
                m2 = re.fullmatch(r"/pulls/(\d+)(?:/(reviews|merge|comments|files)(?:/(\d+)/(dismissals|replies))?)?", rest)
                if m2:
                    pr = self.state["gh_prs"].get(f"{full}#{m2.group(1)}")
                    if not pr:
                        raise gh_error(404, "Not Found")
                    sub, item, action = m2.group(2), m2.group(3), m2.group(4)
                    data = body if isinstance(body, dict) else {}
                    if sub == "files" and method == "GET":
                        return self.gh_page(self.gh_files(pr), query, f"{GH_API}/repos/{full}/pulls/{pr['number']}/files")
                    if sub == "merge" and method == "PUT":
                        return 200, self.gh_merge(full, pr, data), {}
                    if sub == "merge":
                        if pr.get("merged"):
                            return 204, None, {}
                        raise gh_error(404, "Not Found")
                    if sub == "reviews" and action == "dismissals" and method == "PUT":
                        return 200, self.gh_dismiss(pr, int(item), data), {}
                    if sub == "reviews" and not item and method == "POST":
                        return 200, self.gh_review(pr, data), {}
                    if sub == "reviews" and not item:
                        reviews = [self.gh_review_json(pr, r, n) for n, r in enumerate(pr.get("reviews") or [], 1)]
                        return self.gh_page(reviews, query, f"{GH_API}/repos/{full}/pulls/{pr['number']}/reviews")
                    if sub == "comments" and action == "replies" and method == "POST":
                        return 201, self.gh_reply(pr, int(item), data), {}
                    if sub == "comments" and not item:
                        comments = self.gh_review_comments(pr)
                        # Like GitHub: `direction` only counts along with `sort`.
                        if (query.get("sort") or [""])[0] in ("created", "updated") and (query.get("direction") or ["asc"])[0] == "desc":
                            comments.reverse()
                        return self.gh_page(comments, query, f"{GH_API}/repos/{full}/pulls/{pr['number']}/comments")
                    if not sub and method == "PATCH":
                        return 200, self.gh_update(pr, data), {}
                    if not sub:
                        return 200, self.gh_pr_json(pr), {}
                    raise gh_error(404, "Not Found")
                m2 = re.fullmatch(r"/issues/(\d+)(/comments|/timeline)?", rest)
                if m2:
                    pr = self.state["gh_prs"].get(f"{full}#{m2.group(1)}")
                    if not pr:
                        raise gh_error(404, "Not Found")
                    if not m2.group(2):
                        return 200, self.gh_issue_json(pr), {}
                    if m2.group(2) == "/timeline":
                        return self.gh_page(self.gh_timeline(pr), query, f"{GH_API}/repos/{full}/issues/{pr['number']}/timeline")
                    return self.gh_page(self.gh_comments(pr), query, f"{GH_API}/repos/{full}/issues/{pr['number']}/comments")
                m2 = re.fullmatch(r"/commits/([0-9a-f]{7,40})/check-runs", rest)
                if m2:
                    pr = next((p for p in self.state["gh_prs"].values() if p["repo"] == full and (p.get("head_sha") or "").startswith(m2.group(1))), None)
                    runs = [self.gh_check_json(pr, c, n) for n, c in enumerate(pr["checks"], 1)] if pr else []
                    return 200, {"total_count": len(runs), "check_runs": runs}, {}
        raise gh_error(404, "Not Found")

    def gh_user(self, login):
        gh_user = self.world["github"]["user"]
        uid = gh_user["id"] if login == gh_user["login"] else 49699333 if login == "dependabot[bot]" else 1000 + sum(map(ord, login))
        return {"login": login, "id": uid, "node_id": f"U_kgDO{uid}", "html_url": f"https://github.com/{login}", "url": f"{GH_API}/users/{login}",
                "type": "Bot" if login.endswith("[bot]") else "User", "site_admin": False}

    def gh_user_full(self):
        u = self.world["github"]["user"]
        out = self.gh_user(u["login"])
        out.update(name=u["name"], company="@acme", blog="", location="Berlin", email=None, bio=None, public_repos=7, followers=23, following=31,
                   created_at="2016-03-14T09:12:44Z", updated_at=github_time(now()))
        return out

    def gh_repo_json(self, full):
        info = self.world["github"]["repos"][full]
        return {"id": info["id"], "name": info["name"], "full_name": full, "private": False, "owner": self.gh_user(info["owner"]),
                "html_url": f"https://github.com/{full}", "description": info.get("description"), "default_branch": info["default"],
                "url": f"{GH_API}/repos/{full}", "archived": False,
                # Only for those who may push, like the token's owner here.
                **{flag: info.get(flag, True) for flag, _ in GH_METHODS.values()}}

    def gh_head_sha(self, p):
        bare = self.world["github"]["repos"][p["repo"]]["bare"]
        return (self.branch_sha(bare, p["head"]) if p["state"] == "open" else None) or p.get("head_sha") or ""

    def gh_pr_json(self, p):
        full = p["repo"]
        bare = self.world["github"]["repos"][full]["bare"]
        merged_at = github_time(parse(p["closed"])) if p.get("merged") and p.get("closed") else None
        return {
            "url": f"{GH_API}/repos/{full}/pulls/{p['number']}", "id": 2100000000 + p["number"], "node_id": self.gh_node_id(p), "html_url": f"https://github.com/{full}/pull/{p['number']}",
            "number": p["number"], "state": p["state"], "locked": False, "title": p["title"], "user": self.gh_user(p["author"]), "body": p.get("body") or "",
            "created_at": github_time(parse(p["created"])), "updated_at": github_time(parse(p["updated"])),
            "closed_at": github_time(parse(p["closed"])) if p.get("closed") else None, "merged_at": merged_at,
            "merge_commit_sha": p.get("merge_commit"), "requested_reviewers": [self.gh_user(r) for r in p.get("requested_reviewers") or []],
            "draft": bool(p.get("draft")), "merged": bool(p.get("merged")), "comments": p.get("comments", 0), "review_comments": len(self.gh_review_comments(p)),
            "merged_by": self.gh_user(p["closed_by"]) if p.get("merged") and p.get("closed_by") else None,
            "commits": 1, "additions": 12, "deletions": 3, "changed_files": 1,
            # Personal repository without rules: only drafts and closed PRs aren't clean.
            "mergeable": p["state"] == "open" or None, "mergeable_state": ("draft" if p.get("draft") else "clean") if p["state"] == "open" else "unknown",
            "head": {"label": f"{full.split('/')[0]}:{p['head']}", "ref": p["head"], "sha": self.gh_head_sha(p), "repo": self.gh_repo_json(full)},
            "base": {"label": f"{full.split('/')[0]}:{p['base']}", "ref": p["base"], "sha": self.branch_sha(bare, p["base"]) or "", "repo": self.gh_repo_json(full)},
        }

    def gh_issue_json(self, p):
        """A PR as GitHub's issues API (and its search) shows it."""
        full, me = p["repo"], self.world["github"]["user"]["login"]
        return {
            "url": f"{GH_API}/repos/{full}/issues/{p['number']}", "repository_url": f"{GH_API}/repos/{full}", "html_url": f"https://github.com/{full}/pull/{p['number']}",
            "id": 2200000000 + p["number"], "number": p["number"], "title": p["title"], "user": self.gh_user(p["author"]), "labels": [],
            "state": p["state"], "locked": False, "assignee": None, "comments": p.get("comments", 0), "created_at": github_time(parse(p["created"])),
            "updated_at": github_time(parse(p["updated"])), "closed_at": github_time(parse(p["closed"])) if p.get("closed") else None,
            "closed_by": self.gh_user(p["closed_by"]) if p["state"] == "closed" and p.get("closed_by") else None,
            "author_association": "OWNER" if p["author"] == me else "CONTRIBUTOR", "draft": bool(p.get("draft")), "body": p.get("body") or "",
            "pull_request": {"url": f"{GH_API}/repos/{full}/pulls/{p['number']}", "html_url": f"https://github.com/{full}/pull/{p['number']}",
                             "merged_at": github_time(parse(p["closed"])) if p.get("merged") and p.get("closed") else None},
        }

    def gh_comments(self, pr):
        """The PR's `comments` issue comments, oldest first like the real API (see `thread`)."""
        full, me = pr["repo"], self.world["github"]["user"]["login"]
        out = []
        for n, (who, text, at, _) in enumerate(self.thread(pr, pr.get("comments", 0), [pr["author"], *(pr.get("requested_reviewers") or [])]), 1):
            cid = 1900000000 + pr["number"] * 1000 + n
            out.append({"id": cid, "node_id": f"IC_kwDO{cid}", "url": f"{GH_API}/repos/{full}/issues/comments/{cid}",
                        "html_url": f"https://github.com/{full}/pull/{pr['number']}#issuecomment-{cid}", "issue_url": f"{GH_API}/repos/{full}/issues/{pr['number']}",
                        "user": self.gh_user(who), "body": text, "created_at": github_time(at), "updated_at": github_time(at),
                        "author_association": "OWNER" if who == me else "CONTRIBUTOR"})
        return out

    @staticmethod
    def gh_page(values, query, url):
        """One page of a GitHub list (`per_page` up to 100, `page`), with its `Link` header."""
        try:
            per_page, page = max(1, min(int((query.get("per_page") or ["30"])[0]), 100)), max(1, int((query.get("page") or ["1"])[0]))
        except ValueError:
            raise gh_error(422, "Validation Failed")
        last = max(1, -(-len(values) // per_page))
        rels = [("next", page + 1)] * (page < last) + [("last", last)] * (page < last) + [("first", 1)] * (page > 1) + [("prev", page - 1)] * (page > 1)
        link = ", ".join(f'<{url}?per_page={per_page}&page={n}>; rel="{rel}"' for rel, n in rels)
        return 200, values[(page - 1) * per_page:page * per_page], {"Link": link} if link else {}

    @staticmethod
    def gh_node_id(p):
        return f"PR_kwDO{2100000000 + p['number']}"

    def gh_review_comments(self, pr):
        """The PR's comments on the diff, oldest first: the world's `review_said` (who, file, text)
        at fixed times like `thread`, then the replies written since."""
        full, me = pr["repo"], self.world["github"]["user"]["login"]
        start, end = parse(pr["created"]), parse(pr.get("commented") or pr["updated"])
        said = pr.get("review_said") or []
        rows = [(who, path, text, start + (end - start) * (n + 1) / (len(said) + 1), None) for n, (who, path, text) in enumerate(said)]
        rows += [(who, path, text, parse(at), reply_to) for who, path, text, at, reply_to in pr.get("review_added") or []]
        sha = self.gh_head_sha(pr)
        bare, base, head = self.gh_shas(pr)
        patches = self.file_patches(self.diff_text(bare, base, head))
        out = []
        for n, (who, path, text, at, reply_to) in enumerate(rows, 1):
            cid = 2500000000 + pr["number"] * 1000 + n
            comment = {"id": cid, "node_id": f"PRRC_kwDO{cid}", "pull_request_review_id": 3100000 + pr["number"] * 100 + n, "diff_hunk": "@@ -1,4 +1,6 @@",
                       "path": path, "position": 1, "line": self.added_line(patches.get(path, "")) or 1, "side": "RIGHT", "commit_id": sha, "original_commit_id": sha, "user": self.gh_user(who),
                       "body": text, "created_at": github_time(at), "updated_at": github_time(at), "author_association": "OWNER" if who == me else "CONTRIBUTOR",
                       "html_url": f"https://github.com/{full}/pull/{pr['number']}#discussion_r{cid}", "pull_request_url": f"{GH_API}/repos/{full}/pulls/{pr['number']}"}
            if reply_to:
                comment["in_reply_to_id"] = reply_to
            out.append(comment)
        return out

    def gh_review(self, pr, body):
        """POST /pulls/N/reviews as Sam, submitted at once (`event`): no verdict on his own PRs, and
        REQUEST_CHANGES and COMMENT say something. Asking him for a review ends with it."""
        me = self.world["github"]["user"]["login"]
        event = body.get("event")
        state = {"APPROVE": "APPROVED", "REQUEST_CHANGES": "CHANGES_REQUESTED", "COMMENT": "COMMENTED"}.get(event)
        if not state:
            raise gh_error(422, "Unprocessable Entity", ["The sandbox only takes reviews submitted with an event (APPROVE, REQUEST_CHANGES, COMMENT)"])
        text = (body.get("body") or "").strip()
        if pr["author"] == me and event == "APPROVE":
            raise gh_error(422, "Unprocessable Entity", ["Can not approve your own pull request"])
        if pr["author"] == me and event == "REQUEST_CHANGES":
            raise gh_error(422, "Unprocessable Entity", ["Can not request changes on your own pull request"])
        if event != "APPROVE" and not text:
            raise gh_error(422, "Unprocessable Entity", [f"Body is required for an event of {event}"])
        at = now().isoformat()
        pr.setdefault("reviews", []).append({"user": me, "state": state, "body": text, "at": at})
        pr["requested_reviewers"] = [r for r in pr.get("requested_reviewers") or [] if r != me]
        pr["updated"] = at
        self.touch()
        self.log_line("PR", f"{pr['repo']}#{pr['number']}: {me} {state}")
        return self.gh_review_json(pr, pr["reviews"][-1], len(pr["reviews"]))

    def gh_dismiss(self, pr, review_id, body):
        """PUT /pulls/N/reviews/{id}/dismissals: a verdict only, with a message (Sam may: the
        repository is his)."""
        reviews = pr.get("reviews") or []
        n = review_id - 3000000
        if not 1 <= n <= len(reviews):
            raise gh_error(404, "Not Found")
        if not (body.get("message") or "").strip():
            raise gh_error(422, "Validation Failed", [{"resource": "PullRequestReview", "field": "message", "code": "missing_field"}])
        review = reviews[n - 1]
        if review["state"] not in ("APPROVED", "CHANGES_REQUESTED"):
            raise gh_error(422, "Unprocessable Entity", [f"Can not dismiss a {review['state'].lower()} pull request review"])
        review["state"] = "DISMISSED"
        pr["updated"] = now().isoformat()
        self.touch()
        self.log_line("PR", f"{pr['repo']}#{pr['number']}: dismissed review {review_id}")
        return self.gh_review_json(pr, review, n)

    def gh_reply(self, pr, comment_id, body):
        """POST /pulls/N/comments/{id}/replies: under a thread's first comment only (GitHub takes no
        replies to replies)."""
        me = self.world["github"]["user"]["login"]
        to = next((c for c in self.gh_review_comments(pr) if c["id"] == comment_id), None)
        if not to:
            raise gh_error(404, "Not Found")
        if to.get("in_reply_to_id"):
            raise gh_error(422, "Validation Failed", [{"resource": "PullRequestReviewComment", "field": "in_reply_to", "code": "invalid"}])
        text = (body.get("body") or "").strip()
        if not text:
            raise gh_error(422, "Validation Failed", [{"resource": "PullRequestReviewComment", "field": "body", "code": "missing_field"}])
        at = now().isoformat()
        pr.setdefault("review_added", []).append([me, to["path"], text, at, comment_id])
        pr["updated"] = at
        self.touch()
        self.log_line("PR", f"{pr['repo']}#{pr['number']}: {me} replied under {comment_id}")
        return self.gh_review_comments(pr)[-1]

    def gh_update(self, pr, body):
        """PATCH /pulls/N: title, body, and `state` closed or open again (not once merged)."""
        if "state" in body:
            if body["state"] not in ("open", "closed"):
                raise gh_error(422, "Validation Failed", [{"resource": "PullRequest", "field": "state", "code": "invalid"}])
            if pr.get("merged"):
                raise gh_error(422, "Validation Failed", [{"resource": "PullRequest", "code": "custom", "message": "Merged pull requests can't be reopened or closed"}])
            if body["state"] != pr["state"]:
                pr.update(head_sha=self.gh_head_sha(pr) or pr.get("head_sha"))
                pr.update(state=body["state"], closed=now().isoformat() if body["state"] == "closed" else None)
        for field in ("title", "body"):
            if field in body:
                pr[field] = body[field] or ""
        pr["updated"] = now().isoformat()
        self.touch()
        self.log_line("PR", f"updated {pr['repo']}#{pr['number']}: {', '.join(sorted(body))}")
        return self.gh_pr_json(pr)

    def gh_graphql(self, body):
        """POST /graphql, the markPullRequestReadyForReview mutation only. Like GitHub, a failure is
        a 200 with `errors`."""
        query, variables = body.get("query") or "", body.get("variables") or {}
        if "markPullRequestReadyForReview" not in query:
            return {"errors": [{"message": "The sandbox only knows the markPullRequestReadyForReview mutation."}]}
        node = variables.get("id")
        pr = next((p for p in self.state["gh_prs"].values() if self.gh_node_id(p) == node), None)
        if not pr:
            return {"data": {"markPullRequestReadyForReview": None}, "errors": [{"type": "NOT_FOUND", "path": ["markPullRequestReadyForReview"],
                                                                                   "message": f"Could not resolve to a node with the global id of '{node}'"}]}
        if pr["state"] != "open":
            return {"data": {"markPullRequestReadyForReview": None}, "errors": [{"path": ["markPullRequestReadyForReview"], "message": "Pull request is closed"}]}
        pr.update(draft=False, updated=now().isoformat())
        self.touch()
        self.log_line("PR", f"{pr['repo']}#{pr['number']} ready for review")
        return {"data": {"markPullRequestReadyForReview": {"pullRequest": {"isDraft": False}}}}

    def gh_review_json(self, pr, r, n):
        return {"id": 3000000 + n, "user": self.gh_user(r["user"]), "body": r.get("body", ""), "state": r["state"],
                "submitted_at": github_time(parse(r.get("at") or pr["updated"])), "commit_id": self.gh_head_sha(pr)}

    def gh_check_json(self, pr, c, n):
        name, status, conclusion = c
        return {"id": 40000000 + pr["number"] * 10 + n, "name": name, "status": status, "conclusion": conclusion, "head_sha": self.gh_head_sha(pr),
                "started_at": github_time(parse(pr["updated"])), "completed_at": github_time(parse(pr["updated"])) if status == "completed" else None,
                "html_url": f"https://github.com/{pr['repo']}/actions/runs/{9000 + pr['number']}", "app": {"slug": "github-actions", "name": "GitHub Actions"}}

    def gh_search(self, q, per_page):
        me = self.world["github"]["user"]["login"]
        terms = re.findall(r'-?[\w.-]+:"[^"]*"|-?[\w.-]+:\S+|"[^"]*"|\S+', q)
        prs = list(self.state["gh_prs"].values())

        def keep(p, term):
            negate = term.startswith("-") and ":" in term
            term = term[1:] if negate else term
            if ":" in term and not term.startswith('"'):
                key, value = term.split(":", 1)
                value = value.strip('"')
                value = me if value == "@me" else value
                owner = p["repo"].split("/")[0]
                result = {
                    "is": lambda: {"pr": True, "issue": False, "open": p["state"] == "open", "closed": p["state"] == "closed",
                                   "merged": bool(p.get("merged")), "draft": bool(p.get("draft"))}.get(value, True),
                    "state": lambda: p["state"] == value, "archived": lambda: value == "false", "type": lambda: value == "pr",
                    "author": lambda: p["author"] == value, "review-requested": lambda: value in (p.get("requested_reviewers") or []),
                    "reviewed-by": lambda: any(r["user"] == value for r in p.get("reviews") or []), "user": lambda: owner == value,
                    "org": lambda: owner == value, "repo": lambda: p["repo"] == value, "involves": lambda: p["author"] == value or value in (p.get("requested_reviewers") or []),
                }.get(key, lambda: True)()
                return not result if negate else result
            needle = term.strip('"').lower()
            return needle in (p["title"] + " " + (p.get("body") or "") + " " + p["head"]).lower()

        hits = [p for p in prs if all(keep(p, term) for term in terms)]
        hits.sort(key=lambda p: parse(p["updated"]), reverse=True)
        items = [{**self.gh_issue_json(p), "score": 1.0} for p in hits[:max(1, min(per_page, 100))]]
        return {"total_count": len(hits), "incomplete_results": False, "items": items}

    def gh_merge(self, full, pr, body):
        """PUT /pulls/N/merge: refuses a head that moved since `sha` and methods the repository doesn't allow."""
        info = self.world["github"]["repos"][full]
        if pr["state"] != "open" or pr.get("draft"):
            raise gh_error(405, "Pull Request is not mergeable")
        if body.get("sha") and not self.gh_head_sha(pr).startswith(body["sha"]):
            raise gh_error(409, "Head branch was modified. Review and try the merge again.")
        method = body.get("merge_method") or "merge"
        if method not in GH_METHODS:
            raise gh_error(422, "Validation Failed", [{"resource": "PullRequest", "field": "merge_method", "code": "invalid"}])
        flag, what = GH_METHODS[method]
        if not info.get(flag, True):
            raise gh_error(405, f"{what} are not allowed on this repository.")
        message = f"{pr['title']} (#{pr['number']})" if method == "squash" else f"Merge pull request #{pr['number']} from {full.split('/')[0]}/{pr['head']}\n\n{pr['title']}"
        strategy = {"merge": "merge_commit", "squash": "squash", "rebase": "rebase"}[method]
        head_sha = self.gh_head_sha(pr)
        sha = self.merge_refs(info["bare"], pr["head"], pr["base"], strategy, message, self.me, f"{full}#{pr['number']}")
        at = now().isoformat()
        pr.update(state="closed", merged=True, closed=at, closed_by=self.world["github"]["user"]["login"], updated=at, merge_commit=sha, head_sha=head_sha)
        self.touch()
        self.log_line("PR", f"merged {full}#{pr['number']} ({method})")
        return {"sha": sha, "merged": True, "message": "Pull Request successfully merged"}

    def gh_create(self, full, body):
        info = self.world["github"]["repos"][full]
        head, base = (body.get("head") or "").split(":")[-1], body.get("base") or info["default"]
        title = (body.get("title") or "").strip()
        if not title:
            raise gh_error(422, "Validation Failed", [{"resource": "PullRequest", "field": "title", "code": "missing_field"}])
        if not head or not self.branch_sha(info["bare"], head):
            self.cache.pop(("sha", info["bare"], head), None)
            if not head or not self.branch_sha(info["bare"], head):
                raise gh_error(422, "Validation Failed", [{"resource": "PullRequest", "field": "head", "code": "invalid"}])
        if not self.branch_sha(info["bare"], base):
            raise gh_error(422, "Validation Failed", [{"resource": "PullRequest", "field": "base", "code": "invalid"}])
        if self.ahead_count(info["bare"], base, head) == 0:
            raise gh_error(422, "Validation Failed", [{"resource": "PullRequest", "code": "custom", "message": f"No commits between {base} and {head}"}])
        if any(p["repo"] == full and p["state"] == "open" and p["head"] == head for p in self.state["gh_prs"].values()):
            raise gh_error(422, "Validation Failed", [{"resource": "PullRequest", "code": "custom", "message": f"A pull request already exists for {full.split('/')[0]}:{head}."}])
        number = max([p["number"] for p in self.state["gh_prs"].values() if p["repo"] == full] + [0]) + 1
        at = now().isoformat()
        pr = {"repo": full, "number": number, "title": title, "author": self.world["github"]["user"]["login"], "state": "open", "merged": False,
              "head": head, "base": base, "created": at, "updated": at, "draft": bool(body.get("draft")), "comments": 0, "requested_reviewers": [],
              "reviews": [], "checks": [["shellcheck", "queued", None]], "body": body.get("body") or "", "head_sha": self.branch_sha(info["bare"], head), "closed": None}
        self.state["gh_prs"][f"{full}#{number}"] = pr
        self.touch()
        self.log_line("PR", f"created {full}#{number} {head} -> {base}")
        return pr

    # ============================================================================================ timeline
    def events(self):
        return self.world.get("timeline") or []

    def fire(self, event, manual=False):
        with self.lock:
            if event["name"] in self.state["fired"]:
                return False
            for op in event["ops"]:
                try:
                    self.apply_op(op)
                except Exception:
                    self.log_line("ERROR", f"event {event['name']} op {op.get('op')}: {traceback.format_exc().strip()}")
            self.state["fired"][event["name"]] = now().isoformat()
            self.touch()
        self.log_line("EVENT", event["name"], ("manual: " if manual else "") + event.get("summary", ""))
        return True

    def apply_op(self, op):
        kind = op["op"]
        at = now().isoformat()
        if kind == "pr_create":
            pr = copy.deepcopy(op["pr"])
            bare = self.world["bitbucket"]["repos"][pr["repo"]]["bare"]
            if any(p["repo"] == pr["repo"] and p["state"] == "OPEN" and p["source"] == pr["source"] for p in self.state["prs"].values()):
                return  # someone (the tester?) already opened a PR for this branch
            # The next free number: the tester may have opened PRs in this repository meanwhile.
            pr["id"] = max([p["id"] for p in self.state["prs"].values() if p["repo"] == pr["repo"]] + [0]) + 1
            pr.update(state="OPEN", created=at, updated=at, participants=pr.get("participants") or [], closed_by=None, reason="",
                      source_commit=self.branch_sha(bare, pr["source"]), merge_commit=None)
            for s in pr["statuses"]:
                if s.get("resolve_after"):
                    s["resolve_at"] = time.time() + s.pop("resolve_after") * self.time_scale
            self.state["prs"][f"{pr['repo']}#{pr['id']}"] = pr
        elif kind == "pr_merge":
            pr = self.state["prs"][f"{op['repo']}#{op['id']}"]
            if pr["state"] != "OPEN":
                return
            who = op.get("by") or pr["author"]
            source_commit = self.branch_sha(self.world["bitbucket"]["repos"][pr["repo"]]["bare"], pr["source"])
            close = op.get("close", pr.get("close_source_branch", True))
            merge_commit = self.merge_in_remote(pr, who, op.get("strategy") or self.bb_default_strategy(pr["repo"]), close)
            pr.update(state="MERGED", closed_by=who, updated=at, closed=at, merge_commit=merge_commit, source_commit=source_commit or pr.get("source_commit"))
        elif kind == "pr_decline":
            pr = self.state["prs"][f"{op['repo']}#{op['id']}"]
            if pr["state"] != "OPEN":
                return
            source_commit = self.branch_sha(self.world["bitbucket"]["repos"][pr["repo"]]["bare"], pr["source"])
            pr.update(state="DECLINED", closed_by=op.get("by") or pr["author"], reason=op.get("reason") or "", updated=at, closed=at,
                      source_commit=source_commit or pr.get("source_commit"))
        elif kind == "pr_reviewers":
            pr = self.state["prs"][f"{op['repo']}#{op['id']}"]
            pr["reviewers"] = [r for r in pr["reviewers"] if r["user"] not in op.get("remove", [])]
            pr["reviewers"] += [{"user": u, "state": None, "at": None} for u in op.get("add", []) if all(r["user"] != u for r in pr["reviewers"])]
            pr["updated"] = at
        elif kind == "pr_review":
            pr = self.state["prs"][f"{op['repo']}#{op['id']}"]
            reviewer = next((r for r in pr["reviewers"] if r["user"] == op["user"]), None)
            if reviewer is None:
                reviewer = {"user": op["user"], "state": None, "at": None}
                pr["reviewers"].append(reviewer)
            reviewer.update(state=op["state"], at=at)
            pr["updated"] = at
        elif kind == "pr_comments":
            pr = self.state["prs"][f"{op['repo']}#{op['id']}"]
            pr.setdefault("added", []).extend([who, text, at] for who, text in op["said"])
            pr["comment_count"] += len(op["said"])
            pr["updated"] = at
        elif kind == "pr_status":
            pr = self.state["prs"][f"{op['repo']}#{op['id']}"]
            status = next((s for s in pr["statuses"] if s["key"] == op["key"]), None)
            if status is None:
                status = {"key": op["key"], "name": op["key"]}
                pr["statuses"].append(status)
            status.pop("resolve_at", None)
            status.pop("final", None)
            status.update(state=op["state"], updated=at, description=op.get("description"))
        elif kind == "jira_transition":
            self.set_status(self.state["issues"][op["key"]], op["to"])
        elif kind == "jira_comment":
            self.add_comment(self.state["issues"][op["key"]], op["author"], op["body"])
        elif kind == "jira_create":
            issue = copy.deepcopy(op["issue"])
            issue.update(created=at, updated=at, comments=issue.get("comments") or [])
            self.state["issues"][issue["key"]] = issue
        elif kind == "ratelimit":
            self.state["ratelimit"]["timeline"] = bool(op["on"])
        elif kind == "agent_status":
            self.agent_status(op["agent"], op["status"], op.get("say") or [])
        elif kind == "agent_permission":
            agent = self.agent(op["agent"])
            if op.get("say"):
                sbxlib.append_transcript(self.sbx, agent, [("assistant", op["say"])])
            self.ask_permission(agent, op["tool"], op["input"], op.get("output") or "ok", op.get("allowed") or [], op.get("denied") or [])
        elif kind == "agent_end":
            self.agent_end(op["agent"])
        else:
            raise ValueError(f"unknown op {kind}")
        self.touch()

    def merge_in_remote(self, pr, who, strategy="merge_commit", close=True):
        """Merges the PR in the bare repository like Bitbucket does with `strategy` (a merge commit,
        one squashed commit, or a fast-forward), the source branch deleted when `close` (the PR's
        close_source_branch), so branches, commits and the development panel stay consistent."""
        bare = self.world["bitbucket"]["repos"][pr["repo"]]["bare"]
        src, dst = pr["source"], pr["destination"]
        _, subjects = self.git(bare, "log", "--reverse", "--format=%s", f"refs/heads/{dst}..refs/heads/{src}")
        approvers = [self.people[r["user"]]["name"] for r in pr["reviewers"] if r["state"] == "approved"]
        message = f"Merged in {src} (pull request #{pr['id']})\n\n{pr['title']}\n\n" + "\n\n".join(f"* {line}" for line in subjects.splitlines() if line)
        if approvers:
            message += "\n\n" + "\n".join(f"Approved-by: {a}" for a in approvers)
        commit = self.merge_refs(bare, src, dst, strategy, message, who, f"{pr['repo']}#{pr['id']}")
        if commit and close:
            self.git(bare, "update-ref", "-d", f"refs/heads/{src}")
            self.cache.clear()
        return commit

    def merge_refs(self, bare, src, dst, strategy, message, who, label):
        """Brings `src` into `dst` in a bare repository: `merge_commit` (two parents), `squash`
        (one commit with the combined change), `fast_forward` (dst moves to src), `rebase` (src's
        commits replayed on dst). Returns dst's new tip, or None when git couldn't."""
        if strategy == "fast_forward":
            sha = self.branch_sha(bare, src)
            self.git(bare, "update-ref", f"refs/heads/{dst}", sha)
            self.cache.clear()
            return sha
        person = self.people[who]
        stamp = now().isoformat()
        ident = {"GIT_AUTHOR_NAME": person["name"], "GIT_AUTHOR_EMAIL": person["email"], "GIT_AUTHOR_DATE": stamp,
                 "GIT_COMMITTER_NAME": person["name"], "GIT_COMMITTER_EMAIL": person["email"], "GIT_COMMITTER_DATE": stamp}
        if strategy == "rebase":
            _, picks = self.git(bare, "rev-list", "--reverse", f"refs/heads/{dst}..refs/heads/{src}")
            tip = self.branch_sha(bare, dst)
            for pick in picks.split():
                code, out = self.git(bare, "merge-tree", "--write-tree", f"--merge-base={pick}^", tip, pick)
                _, text = self.git(bare, "log", "-1", "--format=%B", pick)
                if code == 0 and out.strip():
                    code, out = self.git(bare, "commit-tree", out.split()[0], "-p", tip, "-m", text.strip(), env=ident)
                if code != 0 or not out.strip():
                    self.log_line("ERROR", f"merge {label}: rebasing {pick[:7]} failed")
                    return None
                tip = out.strip()
            self.git(bare, "update-ref", f"refs/heads/{dst}", tip)
            self.cache.clear()
            return tip
        code, out = self.git(bare, "merge-tree", "--write-tree", f"refs/heads/{dst}", f"refs/heads/{src}")
        if code != 0 or not out.strip():
            self.log_line("ERROR", f"merge {label}: merge-tree failed, PR marked merged without touching git")
            return None
        tree = out.split()[0]
        parents = ["-p", f"refs/heads/{dst}"] + (["-p", f"refs/heads/{src}"] if strategy == "merge_commit" else [])
        code, commit = self.git(bare, "commit-tree", tree, *parents, "-m", message, env=ident)
        if code != 0:
            self.log_line("ERROR", f"merge {label}: commit-tree failed")
            return None
        commit = commit.strip()
        self.git(bare, "update-ref", f"refs/heads/{dst}", commit)
        self.cache.clear()
        return commit

    def agent(self, agent_id):
        return next(a for a in self.world["agents"] if a["id"] == agent_id)

    def session_agent(self, sid, data):
        """What the mock knows about session `sid`: the world's agent, or a stand-in's folder."""
        known = next((a for a in self.world["agents"] if a["sessionId"] == sid), None)
        cwd = (data or {}).get("cwd") or ""
        return known or {"cwd": cwd, "sessionId": sid, "branch": head_branch(cwd), "name": (data or {}).get("name") or ""}

    def set_session(self, agent, status, waiting_for=None):
        """Writes a session's status as Claude Code does (`waitingFor` while a prompt is up); a world
        agent's also goes into state.json for the next `sbx start`. A turn that ends takes the
        messages typed meanwhile, as Claude Code does with queued ones."""
        if agent.get("id"):
            with self.lock:
                self.state["agents"].setdefault(agent["id"], {}).update(status=status, waiting_for=waiting_for)
                self.touch()
        path, data = sbxlib.find_session(self.sbx, agent["sessionId"])
        if path and data:
            stamp = sbxlib.millis(now())
            data.update(status=status, updatedAt=stamp, statusUpdatedAt=stamp)
            if status == "waiting":
                data["waitingFor"] = waiting_for or "permission prompt"
            else:
                data.pop("waitingFor", None)
            tmp = path.with_suffix(".tmp")
            tmp.write_text(json.dumps(data), encoding="utf-8")
            os.replace(tmp, path)
        if status == "idle":
            with self.lock:
                queued = self.queued.pop(agent["sessionId"], [])
            if queued:
                self.prompted(agent, " ".join(queued))

    def agent_status(self, agent_id, status, say):
        agent = self.agent(agent_id)
        if say:
            sbxlib.append_transcript(self.sbx, agent, [tuple(s) for s in say])
        self.set_session(agent, status)

    def agent_end(self, agent_id):
        """The session's process exits (as when the user closes the terminal): its pid dies and its file goes."""
        self.end_session(self.agent(agent_id)["sessionId"])

    def end_session(self, sid):
        """Ends a session: its process (when sbx or the app started it) and its file."""
        path, data = sbxlib.find_session(self.sbx, sid)
        known = next((a for a in self.world["agents"] if a["sessionId"] == sid), None)
        if known:
            with self.lock:
                self.state["agents"].setdefault(known["id"], {})["ended"] = True
                self.touch()
        with self.lock:
            self.scripts.pop(sid, None)
            self.prompts.pop(sid, None)
            self.queued.pop(sid, None)
        pids = sbxlib.read_json(self.sbx / "pids.json", {}) or {}
        ours = {int(p) for p in (pids.get("agents") or {}).values()}
        try:
            ours |= {int(p) for p in (self.sbx / "agent-pids").read_text().split() if p.strip().isdigit()}
        except OSError:
            pass
        if data and int(data.get("pid", 0)) in ours:
            try:
                os.kill(int(data["pid"]), signal.SIGTERM)
            except OSError:
                pass
        if path:
            try:
                path.unlink()
            except OSError:
                pass

    # Permission prompts. Like Claude Code, a session that needs permission shows the prompt
    # (status "waiting", waitingFor "permission prompt", the call in its transcript) and runs every
    # PermissionRequest hook in the user settings while the prompt is up. The first decision
    # answers it; the mock reads the hooks each time, so turning Ultira's on applies at once.
    def permission_hooks(self, tool):
        settings = sbxlib.read_json(sbxlib.claude_home(self.sbx) / "settings.json", {}) or {}
        hooks = []
        for group in ((settings.get("hooks") or {}).get("PermissionRequest") or []) if isinstance(settings, dict) else []:
            matcher = group.get("matcher") or "*"
            if matcher != "*" and not re.fullmatch(matcher, tool):
                continue
            hooks += [(h["command"], h.get("timeout") or 600) for h in group.get("hooks") or [] if h.get("type") == "command" and h.get("command")]
        return hooks

    def ask_permission(self, agent, tool, tool_input, output, allowed, denied):
        call = "toolu_" + uuid.uuid4().hex[:24]
        sbxlib.append_transcript(self.sbx, agent, [("call", call, tool, tool_input)])
        with self.lock:
            self.prompts[agent["sessionId"]] = {"call": call, "agent": agent, "output": output, "allowed": allowed, "denied": denied}
        self.set_session(agent, "waiting", "permission prompt")
        hooks = self.permission_hooks(tool)
        self.log_line("AGENT", f"{agent['sessionId']}: permission prompt for {tool}, {len(hooks)} hook(s) asked")
        for command, timeout in hooks:
            threading.Thread(target=self.run_hook, args=(agent, call, tool, tool_input, command, timeout), daemon=True).start()

    def run_hook(self, agent, call, tool, tool_input, command, timeout):
        """One PermissionRequest hook, run like Claude Code runs it: the request on stdin, the
        decision (if any) on stdout. Here its environment points `ultira hook` at the sandbox's socket."""
        request = {"session_id": agent["sessionId"], "transcript_path": str(sbxlib.transcript_path(self.sbx, agent)), "cwd": agent["cwd"],
                   "permission_mode": "default", "hook_event_name": "PermissionRequest", "tool_name": tool, "tool_input": tool_input,
                   "permission_suggestions": []}
        env = {"HOME": str(self.sbx / "home"), "PATH": f"{self.sbx / 'bin'}:/usr/bin:/bin", "LANG": "en_US.UTF-8", "TMPDIR": f"{self.sbx / 'tmp'}/",
               "CLAUDE_CONFIG_DIR": str(sbxlib.claude_home(self.sbx)), "CLAUDE_PROJECT_DIR": agent["cwd"], "ULTIRA_MCP_SOCKET": str(self.sbx / "mcp.sock")}
        try:
            out = subprocess.run(["/bin/sh", "-c", command], input=json.dumps(request), capture_output=True, text=True, timeout=timeout, env=env,
                                 cwd=agent["cwd"] if os.path.isdir(agent["cwd"]) else str(self.sbx))
        except subprocess.TimeoutExpired:
            self.log_line("HOOK", f"{agent['sessionId']}: {command} timed out after {timeout} s")
            return
        except OSError as err:
            self.log_line("HOOK", f"{agent['sessionId']}: {command} failed: {err}")
            return
        try:
            decision = json.loads(out.stdout.strip() or "null")["hookSpecificOutput"]["decision"]
        except (ValueError, TypeError, KeyError):
            decision = None
        self.log_line("HOOK", f"{agent['sessionId']}: {command} exited {out.returncode}, decision {json.dumps(decision)}")
        if isinstance(decision, dict) and decision.get("behavior") in ("allow", "deny"):
            self.answer_prompt(agent["sessionId"], call, decision["behavior"], decision.get("message"), "hook")

    def answer_prompt(self, sid, call, behavior, message, via):
        with self.lock:
            prompt = self.prompts.get(sid)
            if not prompt or prompt["call"] != call:
                self.log_line("AGENT", f"{sid}: {behavior} from the {via} came after the prompt was answered: dropped")
                return
            del self.prompts[sid]
        agent = prompt["agent"]
        if behavior == "allow":
            sbxlib.append_transcript(self.sbx, agent, [("result", call, prompt["output"], False)])
        else:
            sbxlib.append_transcript(self.sbx, agent, [("result", call, message or "The user doesn't want to proceed with this tool use.", True)])
        self.log_line("AGENT", f"{sid}: {behavior} from the {via}")
        self.set_session(agent, "busy")
        self.play(agent, prompt["allowed"] if behavior == "allow" else prompt["denied"], note=message or "")

    # What the app typed into a session's tab ("terminal-input" in actions.log, where the sandbox
    # intercepts it) reaches the session here, as it would reach Claude Code: a line and Return
    # is your next message (queued while it works), Esc interrupts it. In an open prompt Return
    # picks the first option (Yes) and Esc says no. "agent-stop" ends a session.
    TYPED = re.compile(r"session (\S+) · (?:types “(.*)”, then Return|(presses Esc))$")

    def follow_terminals(self):
        log = self.sbx / "actions.log"
        try:
            size = log.stat().st_size
        except OSError:
            return
        if self.actions_at is None or size < self.actions_at:
            self.actions_at = size if self.actions_at is None else 0
        if size == self.actions_at:
            return
        with open(log, "rb") as f:
            f.seek(self.actions_at)
            chunk = f.read()
        chunk = chunk[:chunk.rfind(b"\n") + 1]
        self.actions_at += len(chunk)
        for line in chunk.decode("utf-8", errors="replace").splitlines():
            fields = line.split("\t", 2)
            if len(fields) < 3:
                continue
            if fields[1] == "terminal-input" and (m := self.TYPED.search(fields[2])):
                self.typed(m.group(1), m.group(2), bool(m.group(3)))
            elif fields[1] == "agent-stop" and (m := re.search(r"session (\S+) ", fields[2])):
                self.log_line("AGENT", f"{m.group(1)}: stopped from the app")
                self.end_session(m.group(1))

    def typed(self, sid, text, esc):
        _, data = sbxlib.find_session(self.sbx, sid)
        if not data or not sbxlib.alive(data.get("pid")):
            self.log_line("AGENT", f"{sid}: typed into a session that isn't running")
            return
        agent = self.session_agent(sid, data)
        status = data.get("status")
        with self.lock:
            prompt = self.prompts.get(sid)
        if status == "waiting":
            if prompt:
                self.answer_prompt(sid, prompt["call"], "deny" if esc else "allow", None, "terminal")
            return
        if esc:
            if status == "busy":
                with self.lock:
                    self.scripts.pop(sid, None)
                    self.queued.pop(sid, None)
                call = sbxlib.open_call(self.sbx, agent)
                rejected = [("result", call, "The user doesn't want to proceed with this tool use. The tool use was rejected.", True)] if call else []
                sbxlib.append_transcript(self.sbx, agent, rejected + [("user", "[Request interrupted by user for tool use]" if call else "[Request interrupted by user]")])
                self.log_line("AGENT", f"{sid}: interrupted")
                self.set_session(agent, "idle")
            return
        if status == "busy":
            with self.lock:
                self.queued.setdefault(sid, []).append(text)
            self.log_line("AGENT", f"{sid}: message queued until the turn ends")
            return
        self.prompted(agent, text)

    def prompted(self, agent, text):
        """Your next message: the session works on it and plays its reply script."""
        sbxlib.append_transcript(self.sbx, agent, [("user", text)])
        self.log_line("AGENT", f"{agent['sessionId']}: got a message")
        self.set_session(agent, "busy")
        steps = agent.get("on_reply") or (self.STANDIN_REPLY if agent["sessionId"].startswith("sbx-") else self.GENERIC_REPLY)
        self.play(agent, steps)

    # Scripts: what a session writes after a start, an answer or your message, as (seconds after the
    # start, transcript entries, status to switch to or None). A session showing a prompt waits.
    def play(self, agent, steps, note="", t0=None):
        cwd = agent.get("cwd") or ""
        key = re.search(r"\b[A-Z][A-Z0-9]+-\d+\b", agent.get("name") or "") or re.search(r"[A-Z][A-Z0-9]+-\d+", cwd)
        fmt = {"key": key.group() if key else "this task", "note": note}
        with self.lock:
            self.scripts[agent["sessionId"]] = {"agent": agent, "steps": steps, "t0": t0 or time.time(), "i": 0, "fmt": fmt}

    def run_scripts(self):
        with self.lock:
            scripts = list(self.scripts.items())
        for sid, script in scripts:
            if script["i"] >= len(script["steps"]):
                with self.lock:
                    if self.scripts.get(sid) is script:
                        del self.scripts[sid]
                continue
            at, entries, status = script["steps"][script["i"]]
            if time.time() - script["t0"] < at * max(self.time_scale, 0.02):
                continue
            _, data = sbxlib.find_session(self.sbx, sid)
            if not data or not sbxlib.alive(data.get("pid")):
                with self.lock:
                    self.scripts.pop(sid, None)
                continue
            if data.get("status") == "waiting":
                continue
            script["i"] += 1
            agent = script["agent"]
            sbxlib.append_transcript(self.sbx, agent, [tuple(x.format(**script["fmt"]) if isinstance(x, str) else x for x in e) for e in entries])
            if status:
                self.set_session(agent, status)
            self.log_line("AGENT", f"{sid}: step {script['i']}" + (f" -> {status}" if status else ""))

    def timeline_loop(self):
        while True:
            time.sleep(0.25 if self.time_scale < 1 else 1.0)
            try:
                elapsed = time.time() - self.state["origin"]
                for event in self.events():
                    if event["name"] not in self.state["fired"] and elapsed >= event["at"] * self.time_scale:
                        self.fire(event)
            except Exception:
                self.log_line("ERROR", "timeline: " + traceback.format_exc().strip())

    def heartbeat_loop(self):
        """Keeps the busy agents' transcripts moving, so Ultira sees them working (not stalled)."""
        beats = 0
        while True:
            time.sleep(45)
            try:
                for agent in self.world["agents"]:
                    if not agent.get("heartbeat") or self.state["agents"].get(agent["id"], {}).get("ended"):
                        continue
                    _, data = sbxlib.find_session(self.sbx, agent["sessionId"])
                    if not data or data.get("status") != "busy" or not sbxlib.alive(data.get("pid")):
                        continue
                    lines = agent.get("heartbeat_lines") or ["Working…"]
                    sbxlib.append_transcript(self.sbx, agent, [("assistant", lines[beats % len(lines)])])
                beats += 1
            except Exception:
                self.log_line("ERROR", "heartbeat: " + traceback.format_exc().strip())

    # Agents a tester starts from Ultira: in a sandbox the app registers a stand-in session
    # ("sbx-<pid>-<ms>", status busy, a sleeping process) instead of launching Claude Code. Left
    # alone it would show "Stalled" after 10 silent minutes; like a real session it reads, runs
    # a command and ends its turn asking whether to go ahead (Your turn); a reply sets it off again.
    STANDIN_SCRIPT = [
        (20, [("assistant", "Starting on {key}: reading the ticket and the code it touches first.")], None),
        (45, [("tool", "Bash", "git status --short && git log --oneline -10")], None),
        (90, [("tool", "Read", "README.md"), ("assistant", "Found where this needs to change. Checking how it is tested.")], None),
        (150, [("tool", "Bash", "git grep -n TODO -- . | head -20")], None),
        (200, [("assistant", "My plan for {key} is above: three small steps, nothing committed yet. Shall I go ahead?")], "idle"),
    ]
    STANDIN_REPLY = [
        (8, [("assistant", "Going ahead with {key}: step 1 of 3.")], None),
        (30, [("tool", "Bash", "git diff --stat")], None),
        (60, [("assistant", "The three steps for {key} are done and nothing is committed yet: have a look at the changes first.")], "idle"),
    ]
    # After a prompt `sbx ctl NAME ask` raised: it carries on, or takes the no (and the note) and asks.
    ASKED_ALLOWED = [
        (5, [("assistant", "That ran fine. Carrying on with the rest.")], None),
        (30, [("assistant", "All done for now.")], "idle"),
    ]
    ASKED_DENIED = [
        (4, [("assistant", "OK, I won't run it. Your note: {note}")], None),
        (8, [("assistant", "Should I try another way?")], "idle"),
    ]
    # A world agent's answer to your message, unless content.py gives it its own (`on_reply`).
    GENERIC_REPLY = [
        (6, [("assistant", "Got it, working on that.")], None),
        (40, [("assistant", "Done with that. Nothing else is open on my side.")], "idle"),
    ]

    def standins_loop(self):
        while True:
            time.sleep(1)
            try:
                self.follow_terminals()
                self.start_standins()
                self.run_scripts()
            except Exception:
                self.log_line("ERROR", "stand-ins: " + traceback.format_exc().strip())

    def start_standins(self):
        folder = sbxlib.claude_home(self.sbx) / "sessions"
        for path in sorted(folder.glob("*.json")) if folder.is_dir() else []:
            data = sbxlib.read_json(path)
            if not isinstance(data, dict) or not str(data.get("sessionId", "")).startswith("sbx-"):
                continue
            sid = data["sessionId"]
            if sid in self.standins or data.get("status") != "busy" or not sbxlib.alive(data.get("pid")):
                continue
            self.standins.add(sid)
            started = data.get("startedAt")
            first = started / 1000 if isinstance(started, (int, float)) and started > 0 else time.time()
            self.play(self.session_agent(sid, data), self.STANDIN_SCRIPT, t0=min(first, time.time()))

    def flush_loop(self):
        while True:
            time.sleep(2)
            try:
                self.flush()
            except Exception:
                self.log_line("ERROR", "flush: " + traceback.format_exc().strip())

    # ============================================================================================ control
    def control(self, path, query):
        q = lambda name, default=None: (query.get(name) or [default])[0]  # noqa: E731
        path = path.rstrip("/") or "/"
        if path in ("/", "/state"):
            return 200, self.dump(), {}
        if path == "/events":
            return 200, {"events": self.timeline_view()}, {}
        if path == "/ratelimit":
            on = (q("on", "") or "").lower()
            with self.lock:
                if on in ("1", "true", "on", "yes"):
                    self.state["ratelimit"]["manual"] = True
                elif on in ("0", "false", "off", "no"):
                    self.state["ratelimit"]["manual"] = False
                elif on == "auto":
                    self.state["ratelimit"]["manual"] = None
                self.touch()
                self.log_line("CONTROL", f"ratelimit manual={self.state['ratelimit']['manual']}")
                return 200, {"ok": True, "ratelimited": self.rate_limited(), "ratelimit": self.state["ratelimit"]}, {}
        if path == "/jira":
            fail = (q("fail", "") or "").lower()
            if fail not in ("401", "403", "429", "503", "slow", "off"):
                raise ApiError(400, {"ok": False, "error": "jira?fail=401|403|429|503|slow|off"})
            with self.lock:
                self.state["jira_fail"] = None if fail == "off" else fail if fail == "slow" else int(fail)
                self.touch()
                self.log_line("CONTROL", f"jira fail={self.state['jira_fail']}")
                return 200, {"ok": True, "jira_fail": self.state["jira_fail"]}, {}
        if path == "/mergeability":
            fail = (q("fail", "") or "").lower()
            if fail not in ("403", "404", "500", "off"):
                raise ApiError(400, {"ok": False, "error": "mergeability?fail=403|404|500|off"})
            with self.lock:
                self.state["mergeability_fail"] = None if fail == "off" else int(fail)
                self.touch()
                self.log_line("CONTROL", f"mergeability fail={self.state['mergeability_fail']}")
                return 200, {"ok": True, "mergeability_fail": self.state["mergeability_fail"]}, {}
        if path == "/event":
            name = q("name", "")
            event = next((e for e in self.events() if e["name"] == name), None)
            if not event:
                raise ApiError(404, {"ok": False, "error": f"no event {name!r}", "events": [e["name"] for e in self.events()]})
            fired = self.fire(event, manual=True)
            return 200, {"ok": True, "event": name, "fired": fired, "already": not fired}, {}
        if path == "/ask":
            wanted = q("agent", "")
            _, data = sbxlib.find_session(self.sbx, wanted)
            known = next((a for a in self.world["agents"] if a["id"] == wanted or a["sessionId"] == wanted), None)
            if known:
                _, data = sbxlib.find_session(self.sbx, known["sessionId"])
            if not data or not sbxlib.alive(data.get("pid")):
                raise ApiError(404, {"ok": False, "error": f"no running session {wanted!r} (a world agent id like a-pay311, or a session id)"})
            if data.get("status") == "waiting":
                raise ApiError(409, {"ok": False, "error": "it shows a prompt already"})
            command = q("command", "") or "npm test"
            agent = known or self.session_agent(data["sessionId"], data)
            self.ask_permission(agent, "Bash", {"command": command, "description": "Run the command you asked for"}, "ok", self.ASKED_ALLOWED, self.ASKED_DENIED)
            return 200, {"ok": True, "session": data["sessionId"], "asks": command}, {}
        if path == "/log":
            n = int(q("n", "200") or 200)
            try:
                lines = (self.sbx / "mock.log").read_text(encoding="utf-8").splitlines()[-n:]
            except OSError:
                lines = []
            return 200, {"lines": lines}, {}
        raise ApiError(404, {"ok": False, "error": "control endpoints: state, events, ratelimit?on=1|0|auto, jira?fail=401|403|429|503|slow|off, event?name=…, ask?agent=…&command=…, log?n=…"})

    def timeline_view(self):
        elapsed = time.time() - self.state["origin"]
        return [{"name": e["name"], "at_s": round(e["at"] * self.time_scale, 2), "due_in_s": max(0, round(e["at"] * self.time_scale - elapsed)),
                 "fired_at": self.state["fired"].get(e["name"]), "summary": e.get("summary", "")} for e in self.events()]

    def dump(self):
        with self.lock:
            for p in self.state["prs"].values():
                self.resolve_statuses(p)
            return {
                "port": self.port, "pid": os.getpid(), "world": self.world["id"], "profile": self.world.get("profile"),
                "elapsed_s": round(time.time() - self.state["origin"]), "time_scale": self.time_scale, "timeline_running": self.timeline_on,
                "ratelimited": self.rate_limited(), "ratelimit": self.state["ratelimit"], "timeline": self.timeline_view(),
                "issues": [{"key": i["key"], "status": i["status"], "assignee": i.get("assignee"), "updated": i["updated"], "comments": len(i["comments"])}
                           for i in sorted(self.state["issues"].values(), key=lambda i: i["id"])],
                "history": self.state["history"][:15],
                "prs": [{"pr": k, "state": p["state"], "draft": p.get("draft"), "author": p["author"], "source": p["source"], "updated": p["updated"],
                         "reviewers": {r["user"]: r["state"] for r in p["reviewers"]}, "comments": p["comment_count"],
                         "builds": {s["key"]: s["state"] for s in p["statuses"]}} for k, p in self.state["prs"].items()],
                "github_prs": [{"pr": k, "state": p["state"], "draft": p.get("draft"), "author": p["author"], "reviews": [[r["user"], r["state"]] for r in p.get("reviews") or []],
                                "review_comments": len(p.get("review_said") or []) + len(p.get("review_added") or [])} for k, p in self.state["gh_prs"].items()],
                "agents": self.state["agents"],
            }


PNG_1PX = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mN8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==")
MOCK = None


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = "sbx-mock/1.0"
    timeout = 120

    def log_message(self, *_):
        pass

    def do_GET(self):
        self.serve("GET")

    def do_POST(self):
        self.serve("POST")

    def do_PUT(self):
        self.serve("PUT")

    def do_DELETE(self):
        self.serve("DELETE")

    def do_PATCH(self):
        self.serve("PATCH")

    def do_HEAD(self):
        self.serve("HEAD")

    def read_body(self):
        if "chunked" in (self.headers.get("Transfer-Encoding") or "").lower():
            data = b""
            while True:
                size = int(self.rfile.readline().strip() or b"0", 16)
                if size == 0:
                    self.rfile.readline()
                    break
                data += self.rfile.read(size)
                self.rfile.readline()
            return data
        length = int(self.headers.get("Content-Length") or 0)
        return self.rfile.read(length) if length else b""

    def serve(self, method):
        start = time.time()
        status, headers = 500, {}
        try:
            raw = self.read_body()
            body = None
            if raw:
                try:
                    body = json.loads(raw.decode("utf-8"))
                except ValueError:
                    body = raw
            status, payload, headers = MOCK.dispatch(method, self.path, self.headers, body)
        except ApiError as err:
            status, payload, headers = err.status, err.body, err.headers
        except Exception:
            trace = traceback.format_exc()
            MOCK.log_line("ERROR", self.path, trace.strip().replace("\n", " | "))
            # Looks like a real server error to the app; the traceback is in mock.log (ERROR).
            status, payload, headers = 500, {"errorMessages": ["Internal server error"], "errors": {}, "message": "Internal server error"}, {}
        try:
            if isinstance(payload, (bytes, bytearray)):
                data = bytes(payload)
                ctype = headers.pop("Content-Type", "application/octet-stream")
            elif payload is None:
                data, ctype = b"", None
            else:
                data, ctype = json.dumps(payload, ensure_ascii=False).encode("utf-8"), "application/json;charset=UTF-8"
            self.send_response(status)
            if ctype:
                self.send_header("Content-Type", ctype)
            for k, v in (headers or {}).items():
                self.send_header(k, v)
            if status not in (204, 304):  # RFC 9110: no Content-Length on 204 (e.g. a Jira transition)
                self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            if method != "HEAD" and data:
                self.wfile.write(data)
        except (BrokenPipeError, ConnectionResetError):
            pass
        finally:
            MOCK.log_line(method, self.path, status, f"{int((time.time() - start) * 1000)}ms")


def main():
    global MOCK
    parser = argparse.ArgumentParser(description="Fake Jira/Bitbucket/GitHub for a sandbox (normally started by `sbx start`).")
    parser.add_argument("--sbx", required=True)
    parser.add_argument("--port", type=int, default=0)
    parser.add_argument("--time-scale", type=float, default=1.0, help="multiply timeline offsets (0.01: a 3-minute event fires after 1.8 s)")
    parser.add_argument("--no-timeline", action="store_true")
    args = parser.parse_args()
    MOCK = Mock(args.sbx, args.time_scale, not args.no_timeline)
    server = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    server.daemon_threads = True
    MOCK.port = server.server_address[1]
    sbxlib.write_json(MOCK.sbx / "mock.json", {"pid": os.getpid(), "port": MOCK.port, "url": f"http://127.0.0.1:{MOCK.port}", "started": sbxlib.rfc3339()})
    MOCK.log_line("MOCK", f"listening on 127.0.0.1:{MOCK.port} (time scale {args.time_scale}, timeline {'on' if MOCK.timeline_on else 'off'})")
    threads = [MOCK.flush_loop, MOCK.heartbeat_loop, MOCK.standins_loop] + ([MOCK.timeline_loop] if MOCK.timeline_on else [])
    for target in threads:
        threading.Thread(target=target, daemon=True).start()

    def stop(*_):
        try:
            MOCK.flush()
        finally:
            MOCK.log_line("MOCK", "stopped")
            os._exit(0)

    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    server.serve_forever()


if __name__ == "__main__":
    main()
