"""Helpers shared by sbx, mock.py and world.py: sandbox locations, Claude Code session files and
transcripts, timestamps in the formats each fake service uses. Python 3.9+ standard library only."""

import datetime as dt
import json
import os
import re
import subprocess
import uuid
from pathlib import Path

HERE = Path(__file__).resolve().parent
NAME_RE = re.compile(r"^[a-z0-9][a-z0-9_-]{0,31}$")
RESERVED = {"bin"}  # target/sbx/bin holds the app binary
MARKER = ".sbx-sandbox"  # written by world.py first: sbx only ever deletes folders that have it
CLAUDE_VERSION = "2.1.30"


def repo_root():
    """The main checkout of this repository (also when the scripts run from a linked worktree)."""
    try:
        out = subprocess.run(["git", "-C", str(HERE), "rev-parse", "--path-format=absolute", "--git-common-dir"],
                             capture_output=True, text=True, timeout=10)
        if out.returncode == 0 and out.stdout.strip():
            return Path(out.stdout.strip()).parent
    except (OSError, subprocess.SubprocessError):
        pass
    text = str(HERE)
    if "/.claude/worktrees/" in text:
        return Path(text.split("/.claude/worktrees/", 1)[0])
    return HERE.parent.parent


def sbx_root():
    return Path(os.environ["SBX_ROOT"]).resolve() if os.environ.get("SBX_ROOT") else repo_root() / "target" / "sbx"


def app_binary():
    return Path(os.environ.get("SBX_BIN") or (sbx_root() / "bin" / "ultira"))


def ignored_build(binary):
    """A build of the linked worktree the caller works in (or these scripts run from) that is
    newer than `binary`, when SBX_BIN isn't set: a sign the caller meant to test it (each shell
    call starts without the export)."""
    if os.environ.get("SBX_BIN"):
        return None
    trees = []
    try:
        out = subprocess.run(["git", "rev-parse", "--show-toplevel"], capture_output=True, text=True, timeout=10)
        if out.returncode == 0 and out.stdout.strip():
            trees.append(Path(out.stdout.strip()))
    except (OSError, subprocess.SubprocessError):
        pass
    trees.append(HERE.parent.parent)
    built = binary.stat().st_mtime if binary.exists() else 0
    for tree in trees:
        if tree.resolve() == repo_root().resolve():
            continue
        for candidate in (tree / "target" / "debug" / "ultira", tree / "target" / "release" / "ultira"):
            if candidate.exists() and candidate.stat().st_mtime > built:
                return candidate
    return None


def sbx_path(name):
    return sbx_root() / name


# ------------------------------------------------------------------------------------- time

def now():
    return dt.datetime.now().astimezone()


def parse(iso):
    """ISO 8601 with offset (as stored in world.json) → aware datetime."""
    if iso is None:
        return None
    if isinstance(iso, dt.datetime):
        return iso
    text = iso.replace("Z", "+00:00")
    return dt.datetime.fromisoformat(text)


def jira_time(t):
    """Jira Cloud: 2026-11-09T14:22:31.123+0100 (site timezone)."""
    t = t.astimezone()
    return t.strftime("%Y-%m-%dT%H:%M:%S.") + f"{t.microsecond // 1000:03d}" + t.strftime("%z")


def bitbucket_time(t):
    """Bitbucket Cloud: 2026-11-09T13:22:31.123456+00:00 (UTC, microseconds)."""
    return t.astimezone(dt.timezone.utc).isoformat(timespec="microseconds")


def github_time(t):
    """GitHub: 2026-11-09T13:22:31Z."""
    return t.astimezone(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def rfc3339(t=None):
    return (t or now()).isoformat(timespec="microseconds")


def millis(t):
    return int(t.timestamp() * 1000)


# ------------------------------------------------------------------------------------- actions.log

def log_action(sbx, kind, detail):
    """Appends a line like the app's sandbox interceptor does: <rfc3339>\\t<kind>\\t<detail>."""
    line = f"{rfc3339()}\t{kind}\t{detail.replace(chr(10), ' · ')}\n"
    with open(Path(sbx) / "actions.log", "a", encoding="utf-8") as f:
        f.write(line)


# ------------------------------------------------------------------------------------- Claude Code

def claude_home(sbx):
    return Path(sbx) / "home" / ".claude"


def slug(cwd):
    """Claude Code's project folder name: every character but ASCII letters and digits becomes '-'."""
    return "".join(c if (c.isascii() and c.isalnum()) else "-" for c in str(cwd))


def transcript_path(sbx, agent):
    return claude_home(sbx) / "projects" / slug(agent["cwd"]) / f"{agent['sessionId']}.jsonl"


def transcript_line(agent, entry, at, parent=None):
    """One JSONL line in Claude Code's transcript format. entry: (role, text) or ("tool", name, arg)."""
    base = {
        "parentUuid": parent, "isSidechain": False, "userType": "external", "cwd": agent["cwd"],
        "sessionId": agent["sessionId"], "version": CLAUDE_VERSION, "gitBranch": agent.get("branch") or "",
        "uuid": str(uuid.uuid4()), "timestamp": at.astimezone(dt.timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z"),
    }
    role = entry[0]
    if role == "user":
        base.update(type="user", message={"role": "user", "content": entry[1]})
    elif role == "tool":
        name, arg = entry[1], entry[2]
        key = {"Bash": "command", "Read": "file_path", "Edit": "file_path", "Write": "file_path"}.get(name, "input")
        value = arg if key == "command" else os.path.join(agent["cwd"], arg) if key == "file_path" else arg
        base.update(type="assistant", message={
            "id": "msg_" + uuid.uuid4().hex[:24], "type": "message", "role": "assistant", "model": "claude-opus-4-5",
            "content": [{"type": "tool_use", "id": "toolu_" + uuid.uuid4().hex[:24], "name": name, "input": {key: value}}],
            "stop_reason": "tool_use"})
    else:
        base.update(type="assistant", message={
            "id": "msg_" + uuid.uuid4().hex[:24], "type": "message", "role": "assistant", "model": "claude-opus-4-5",
            "content": [{"type": "text", "text": entry[1]}], "stop_reason": "end_turn"})
    return base


def write_transcript(sbx, agent, start, end):
    """Writes the agent's transcript with timestamps spread between start and end; mtime = end."""
    path = transcript_path(sbx, agent)
    path.parent.mkdir(parents=True, exist_ok=True)
    entries = agent["transcript"]
    step = (end - start) / max(len(entries), 1)
    parent = None
    lines = []
    for i, entry in enumerate(entries):
        line = transcript_line(agent, entry, start + step * (i + 1), parent)
        parent = line["uuid"]
        lines.append(json.dumps(line))
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    os.utime(path, (end.timestamp(), end.timestamp()))
    return path


def append_transcript(sbx, agent, entries, at=None):
    path = transcript_path(sbx, agent)
    path.parent.mkdir(parents=True, exist_ok=True)
    at = at or now()
    with open(path, "a", encoding="utf-8") as f:
        for entry in entries:
            f.write(json.dumps(transcript_line(agent, entry, at)) + "\n")


def session_file(sbx, pid):
    return claude_home(sbx) / "sessions" / f"{pid}.json"


def write_session(sbx, agent, pid, status, started, updated):
    """~/.claude/sessions/<pid>.json as Claude Code writes it for a running session."""
    entry = {
        "pid": pid, "sessionId": agent["sessionId"], "cwd": agent["cwd"], "name": agent["name"], "status": status,
        "kind": "interactive", "entrypoint": agent["entrypoint"], "version": CLAUDE_VERSION,
        "startedAt": millis(started), "updatedAt": millis(updated), "statusUpdatedAt": millis(updated),
    }
    if agent["entrypoint"] == "claude-desktop":
        entry["hostSessionId"] = agent["hostSessionId"]
    path = session_file(sbx, pid)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(entry), encoding="utf-8")
    os.replace(tmp, path)
    return path


def find_session(sbx, session_id):
    """(path, data) of the session file for session_id, if any."""
    folder = claude_home(sbx) / "sessions"
    for path in folder.glob("*.json") if folder.is_dir() else []:
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            continue
        if data.get("sessionId") == session_id:
            return path, data
    return None, None


# ------------------------------------------------------------------------------------- processes

def alive(pid):
    if not pid:
        return False
    try:
        os.kill(int(pid), 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    except (OSError, ValueError):
        return False


def command_of(pid):
    try:
        out = subprocess.run(["ps", "-p", str(int(pid)), "-o", "command="], capture_output=True, text=True, timeout=5)
        return out.stdout.strip()
    except (OSError, ValueError, subprocess.SubprocessError):
        return ""


def read_json(path, default=None):
    try:
        return json.loads(Path(path).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return default


def write_json(path, data):
    path = Path(path)
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(json.dumps(data, indent=2, ensure_ascii=False), encoding="utf-8")
    os.replace(tmp, path)
