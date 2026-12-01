#!/usr/bin/env python3
"""Agente ACP de mentira para probar los subagentes de Real sin un motor real."""
import json, os, re, sys, threading, time

lock = threading.Lock()
cancel = threading.Event()
pending = {}
state = {"n": 0, "turns": 0}

def send(obj):
    with lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()

def update(sid, upd):
    send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": upd}})

def say(sid, text):
    update(sid, {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})

def ask_permission(sid, title, kind):
    state["n"] += 1
    rid = "perm-%d" % state["n"]
    ev = threading.Event()
    pending[rid] = [ev, None]
    send({"jsonrpc": "2.0", "id": rid, "method": "session/request_permission", "params": {
        "sessionId": sid, "toolCall": {"title": title, "kind": kind},
        "options": [{"optionId": "yes", "kind": "allow_once"}, {"optionId": "no", "kind": "reject_once"}]}})
    ev.wait(10)
    return (pending.pop(rid)[1] or {}).get("outcome", {}).get("optionId", "none")

def prompt(mid, p):
    sid = p["sessionId"]
    text = "".join(b.get("text", "") for b in p["prompt"])
    task = text.split("Task:\n", 1)[-1].strip()
    state["turns"] += 1
    cancel.clear()
    if "CRASH" in task:
        sys.stderr.write("fake agent: no session, run login first\n"); sys.stderr.flush()
        os._exit(3)
    update(sid, {"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "read", "rawInput": {"path": "src/main.rs"}})
    update(sid, {"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed"})
    m = re.search(r"SLEEP:(\d+(?:\.\d+)?)", task)
    if m:
        end = time.time() + float(m.group(1))
        while time.time() < end:
            if cancel.is_set():
                send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "cancelled"}})
                return
            if "CHATTY" in task:
                say(sid, ".")
                time.sleep(0.05)
            else:
                time.sleep(0.05)
    if "PERM" in task:
        got = ask_permission(sid, "bash rm -rf build", "execute")
        got2 = ask_permission(sid, "grep TODO", "search")
        say(sid, "permission bash=%s grep=%s. " % (got, got2))
    if "NOTEXT" in task and "final report" not in text:
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
        return
    if "final report" in text:
        say(sid, "late report after nudge")
    elif "[Mensajes de otros agentes]" in text:
        say(sid, "follow-up answer turn %d: %s" % (state["turns"], text.split("From ", 1)[-1][:80].replace("\n", " ")))
    else:
        say(sid, "report for: %s" % task.splitlines()[0][:80])
    send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "max_tokens" if "TRUNC" in task else "end_turn"}})

for line in sys.stdin:
    try:
        msg = json.loads(line)
    except Exception:
        continue
    mid, method, p = msg.get("id"), msg.get("method"), msg.get("params", {})
    if method is None:
        if mid in pending:
            pending[mid][1] = msg.get("result"); pending[mid][0].set()
        continue
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1, "agentCapabilities": {}, "authMethods": []}})
    elif method == "session/new":
        log = os.environ.get("FAKE_LOG")
        if log:
            with open(log, "a") as f:
                f.write(json.dumps([s.get("name") for s in p.get("mcpServers", [])]) + "\n")
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": "s-%d" % os.getpid(), "configOptions": [
            {"id": "llm", "category": "model", "options": [{"value": "m1"}]}]}})
    elif method == "session/set_config_option":
        log = os.environ.get("FAKE_LOG")
        if log:
            with open(log, "a") as f:
                f.write("config %s=%s\n" % (p.get("configId"), p.get("value")))
        if p.get("value") == "bad-model":
            send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32602, "message": "unknown model"}})
        else:
            send({"jsonrpc": "2.0", "id": mid, "result": {}})
    elif method == "session/prompt":
        threading.Thread(target=prompt, args=(mid, p), daemon=True).start()
    elif method == "session/cancel":
        cancel.set()
    elif mid is not None:
        send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32601, "message": "no such method"}})
