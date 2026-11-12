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
CLAUDE_VERSION = "2.1.267"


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


MODEL = "claude-opus-4-5-20251101"
# What every reply reads before the conversation itself: Claude Code's system prompt, its tools and CLAUDE.md.
BASE_CONTEXT = 18_400


def _tokens(text):
    """About four characters per token, as the API counts English and code."""
    return max(1, len(str(text)) // 4)


def _line(agent, at, parent, **fields):
    return {
        "parentUuid": parent, "isSidechain": False, "userType": "external", "cwd": agent["cwd"],
        "sessionId": agent["sessionId"], "version": CLAUDE_VERSION, "gitBranch": agent.get("branch") or "",
        **fields,
        "uuid": str(uuid.uuid4()), "timestamp": at.astimezone(dt.timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z"),
    }


def _tool_input(agent, name, arg):
    key = {"Bash": "command", "Read": "file_path", "Edit": "file_path", "Write": "file_path"}.get(name, "input")
    return {key: arg if key == "command" else os.path.join(agent["cwd"], arg) if key == "file_path" else arg}


def _tool_result(agent, name, arg):
    """What a tool call gave back, about as long as the real thing (a read file is most of a transcript)."""
    if name == "Bash":
        return f"$ {(arg.splitlines() or [''])[0]}\n" + "\n".join(f"  ok   step {n}" for n in range(1, 25))
    if name == "Read":
        return "\n".join(f"{n:>6}\t    // {arg}, line {n} as Claude Code reads it back" for n in range(1, 161))
    if name in ("Edit", "Write"):
        return f"The file {os.path.join(agent['cwd'], arg)} has been updated successfully."
    return "Done."


def transcript_lines(agent, entries, times, context, parent=None, waiting=False):
    """Claude Code transcript lines for `entries` at `times`: (role, text), ("tool", name, arg) with
    arg the command or a path in the agent's folder, ("call", id, name, input) for a call with its
    own id and input, which stays open until a ("result", id, text, is_error) answers it.
    As Claude Code writes them, a reply (its text, then its tool calls) is one line per part, all
    with the reply's message id and usage, the output count growing to the final one on the last
    part; then come the "tool" calls' results, except for a last reply still `waiting` on its tool
    calls (running them, or asking permission). `context`: the conversation's tokens so far (all
    cached)."""
    lines, reply = [], []
    cached, fresh = context, 0

    def add(line):
        nonlocal parent
        parent = line["uuid"]
        lines.append(line)

    def flush(last):
        nonlocal cached, fresh
        if not reply:
            return
        message_id, request_id = "msg_01" + uuid.uuid4().hex[:22], "req_011C" + uuid.uuid4().hex[:20]
        output = 24 + sum(_tokens(e[1]) if e[0] == "assistant" else _tokens(e[-1]) + 12 for e, _ in reply)
        calls = []
        for n, (entry, at) in enumerate(reply):
            if entry[0] == "assistant":
                part = {"type": "text", "text": entry[1]}
            elif entry[0] == "call":
                part = {"type": "tool_use", "id": entry[1], "name": entry[2], "input": entry[3]}
            else:
                part = {"type": "tool_use", "id": "toolu_01" + uuid.uuid4().hex[:22], "name": entry[1], "input": _tool_input(agent, entry[1], entry[2])}
                calls.append((part["id"], entry, at))
            final = n == len(reply) - 1
            usage = {"input_tokens": 4, "cache_creation_input_tokens": fresh, "cache_read_input_tokens": cached,
                     "cache_creation": {"ephemeral_5m_input_tokens": fresh, "ephemeral_1h_input_tokens": 0},
                     "output_tokens": output if final else min(output, 8 * (n + 1)), "service_tier": "standard"}
            message = {"model": MODEL, "id": message_id, "type": "message", "role": "assistant", "content": [part],
                       "stop_reason": ("tool_use" if part["type"] == "tool_use" else "end_turn") if final else None, "stop_sequence": None, "usage": usage}
            add(_line(agent, at, parent, message=message, requestId=request_id, type="assistant"))
        # The reply is part of the next prompt, not cached yet; so are the results that follow.
        cached, fresh = cached + fresh, output
        if not (last and waiting):
            for tool_id, entry, at in calls:
                result = _tool_result(agent, entry[1], entry[2])
                add(_line(agent, at, parent, type="user", message={"role": "user", "content": [{"tool_use_id": tool_id, "type": "tool_result", "content": result}]}))
                fresh += _tokens(result)
        reply.clear()

    for entry, at in zip(entries, times):
        if entry[0] == "user":
            flush(False)
            add(_line(agent, at, parent, type="user", message={"role": "user", "content": entry[1]}))
            fresh += _tokens(entry[1])
            continue
        if entry[0] == "result":
            flush(False)
            content = [{"tool_use_id": entry[1], "type": "tool_result", "content": entry[2], "is_error": bool(entry[3])}]
            add(_line(agent, at, parent, type="user", message={"role": "user", "content": content}))
            fresh += _tokens(entry[2])
            continue
        # Text after a tool call starts the next reply.
        if entry[0] == "assistant" and reply and reply[-1][0][0] in ("tool", "call"):
            flush(False)
        reply.append((entry, at))
    flush(True)
    return lines


def _tail_lines(path):
    """The transcript's last lines, parsed (the first one read may be cut and is skipped)."""
    try:
        with open(path, "rb") as f:
            f.seek(0, os.SEEK_END)
            f.seek(max(0, f.tell() - 65536))
            raw = f.read().decode("utf-8", "replace").splitlines()
    except OSError:
        return []
    out = []
    for text in raw:
        try:
            out.append(json.loads(text))
        except ValueError:
            continue
    return out


def write_transcript(sbx, agent, start, end):
    """Writes the agent's transcript with timestamps spread between start and end; mtime = end. One
    that ends on tool calls is waiting on them (busy running them, or asking permission)."""
    path = transcript_path(sbx, agent)
    path.parent.mkdir(parents=True, exist_ok=True)
    entries = agent["transcript"]
    step = (end - start) / max(len(entries), 1)
    lines = transcript_lines(agent, entries, [start + step * (i + 1) for i in range(len(entries))], BASE_CONTEXT, waiting=True)
    path.write_text("".join(json.dumps(line) + "\n" for line in lines), encoding="utf-8")
    os.utime(path, (end.timestamp(), end.timestamp()))
    return path


def append_transcript(sbx, agent, entries, at=None):
    """Appends what the session does next. Tool calls the transcript ended on get their results
    first: the session ran them before going on."""
    path = transcript_path(sbx, agent)
    path.parent.mkdir(parents=True, exist_ok=True)
    at = at or now()
    tail = _tail_lines(path)
    last = tail[-1] if tail else {}
    # The last reply's parts: the lines with its message id.
    reply_id = last.get("message", {}).get("id") if last.get("type") == "assistant" else None
    reply = []
    for line in reversed(tail):
        if not reply_id or line.get("type") != "assistant" or line.get("message", {}).get("id") != reply_id:
            break
        reply[:0] = [p for p in line["message"].get("content") or [] if isinstance(p, dict) and p.get("type") == "tool_use"]
    usage = next((line["message"]["usage"] for line in reversed(tail) if isinstance(line.get("message"), dict) and line["message"].get("usage")), None)
    context = sum(usage.get(k, 0) for k in ("input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens", "output_tokens")) if usage else BASE_CONTEXT
    parent, out = last.get("uuid"), []
    # The last reply's calls ran, unless `entries` say how one ended (a permission prompt's).
    answered = {e[1] for e in entries if e[0] == "result"}
    for call in (c for c in reply if c.get("id") not in answered):
        name, arg = call.get("name", ""), next(iter((call.get("input") or {}).values()), "")
        shown = os.path.relpath(arg, agent["cwd"]) if name in ("Read", "Edit", "Write") and os.path.isabs(str(arg)) else str(arg)
        result = _line(agent, at, parent, type="user", message={"role": "user", "content": [{"tool_use_id": call.get("id"), "type": "tool_result", "content": _tool_result(agent, name, shown)}]})
        parent = result["uuid"]
        out.append(result)
    lines = transcript_lines(agent, entries, [at] * len(entries), context, parent, waiting=True)
    with open(path, "a", encoding="utf-8") as f:
        for line in out + lines:
            f.write(json.dumps(line) + "\n")


def open_call(sbx, agent):
    """The id of the agent's last tool call without a result in its transcript, if any."""
    try:
        lines = transcript_path(sbx, agent).read_text(encoding="utf-8").splitlines()
    except OSError:
        return None
    calls = []
    for line in lines:
        try:
            content = json.loads(line).get("message", {}).get("content")
        except ValueError:
            continue
        for part in content if isinstance(content, list) else []:
            if part.get("type") == "tool_use":
                calls.append(part.get("id"))
            elif part.get("type") == "tool_result" and part.get("tool_use_id") in calls:
                calls.remove(part["tool_use_id"])
    return calls[-1] if calls else None


def session_file(sbx, pid):
    return claude_home(sbx) / "sessions" / f"{pid}.json"


def write_session(sbx, agent, pid, status, started, updated, waiting_for=None):
    """~/.claude/sessions/<pid>.json as Claude Code writes it for a running session; a waiting one says
    what it shows (`waitingFor`: "permission prompt", "input needed", …)."""
    entry = {
        "pid": pid, "sessionId": agent["sessionId"], "cwd": agent["cwd"], "name": agent["name"], "status": status,
        "kind": "interactive", "entrypoint": agent["entrypoint"], "version": CLAUDE_VERSION,
        "startedAt": millis(started), "updatedAt": millis(updated), "statusUpdatedAt": millis(updated),
    }
    if status == "waiting":
        entry["waitingFor"] = waiting_for or "permission prompt"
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
