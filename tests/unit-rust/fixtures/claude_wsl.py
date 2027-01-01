#!/usr/bin/python3
"""Synthetic standalone CLI for the opt-in Windows to Ubuntu bridge test."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import signal
import socket
import subprocess
import sys
import time
import tty
from urllib.parse import urlsplit

MODEL = "claude-sonnet-4-6"
CUT = "8a8b7868-bee8-46ab-ad14-086fe29a3a70"


def option(flag):
    index = sys.argv.index(flag) if flag in sys.argv else None
    return sys.argv[index + 1] if index is not None else None


def write(output, value):
    output.write(json.dumps(value) + "\n")
    output.flush()


def read_paste():
    raw = bytearray()
    while not raw.endswith(b"\x1b[201~"):
        piece = sys.stdin.buffer.read(1)
        assert piece and len(raw) < 16_384
        raw.extend(piece)
    assert raw.startswith(b"\x1b[200~")
    return raw[6:-6].decode()


def user_input(print_mode, tools):
    if print_mode:
        assert not sys.stdin.isatty()
        raw = sys.stdin.buffer.readline() if tools else sys.stdin.buffer.read()
        content = json.loads(raw)["message"]["content"]
        return content, "\n".join(item.get("text", "") for item in content)
    assert sys.stdin.isatty() and sys.stdout.isatty()
    with open("/dev/tty", "rb", buffering=0) as terminal:
        assert os.tcgetpgrp(terminal.fileno()) == os.getpgrp()
    tty.setraw(sys.stdin.fileno())
    sys.stdout.write("\x1b[2J\x1b[H────────\r\n❯\r\n────────\r\n")
    sys.stdout.flush()
    text = read_paste()
    content = text
    if "fixture inline" in text:
        path = Path(read_paste())
        assert path.is_absolute() and path.resolve().parent.parent == Path.cwd()
        assert not path.is_symlink() and path.suffix == ".png" and path.read_bytes() == b"red"
        sys.stdout.write("[Image #1]")
        sys.stdout.flush()
        last = read_paste()
        assert last == "fixture after"
        content = [{"type": "text", "text": text + "[Image #1] " + last},
                   {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "cmVk"}}]
    assert sys.stdin.buffer.read(1) in (b"\r", b"\n")
    return content, text


def transcript(config, cwd, session):
    if session is None:
        return None
    project = config / "projects" / re.sub(r"[^A-Za-z0-9]", "-", str(cwd))
    project.mkdir(parents=True, exist_ok=True)
    output = (project / f"{session}.jsonl").open("x", encoding="utf-8")
    if prior := option("--resume"):
        assert prior != session and "--fork-session" in sys.argv
        assert option("--resume-session-at") == CUT
        output.write((project / f"{prior}.jsonl").read_text(encoding="utf-8"))
    return output


def assistant(message_id, content, reason, session, cwd):
    return {"type": "assistant", "sessionId": session, "cwd": str(cwd), "uuid": CUT,
            "message": {"id": message_id, "model": MODEL, "role": "assistant",
                        "type": "message", "stop_reason": reason, "content": content,
                        "usage": {"input_tokens": 7, "output_tokens": 3}}}


def rpc(child, request_id, method, params):
    write(child.stdin, {"jsonrpc": "2.0", "id": request_id, "method": method, "params": params})
    answer = json.loads(child.stdout.readline())
    assert answer["id"] == request_id
    return answer["result"]


@contextmanager
def tool_client(root):
    tools = json.loads(option("--mcp-config"))["mcpServers"]
    assert isinstance(tools, dict)
    if not tools:
        yield None
        return
    spec, = tools.values()
    expected = Path("/var/tmp/moepie-d2-guest/fixture/moepie")
    if (root / "moepie.exe").is_file():
        nonce = Path(os.environ["HOME"]).name.removeprefix("guest-home-")
        assert re.fullmatch(r"[A-Za-z0-9_-]{43}", nonce)
        folder = Path(f"/tmp/moepie-claude-{nonce}")
        assert (folder / "claimed").read_text(encoding="ascii") == nonce
        expected = folder / "moepie"
    assert spec["command"] == str(expected)
    assert spec["args"] == ["--claude-tool-child"]
    with subprocess.Popen([spec["command"], *spec["args"]], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, text=True) as child:
        # The interactive bridge waits for the tools/list acknowledgement before pasting.
        tool, = rpc(child, 1, "tools/list", {})["tools"]
        alias = tool["name"]
        assert option("--allowedTools") == f"mcp__tools__{alias}"
        yield child, alias


def written_call(output, session, cwd):
    fake = {"type": "text", "text": '[tool call lookup id=fabricated args={"item":"wrong"}]'}
    write(output, assistant("msg_wsl_written", [fake], "end_turn", session, cwd))
    write(output, {"type": "result", "subtype": "success"})
    raw = sys.stdin.buffer.readline(4097)
    assert raw.endswith(b"\n") and len(raw) <= 4096
    line = json.loads(raw)
    assert line["type"] == "user" and line["message"]["role"] == "user"
    block, = line["message"]["content"]
    assert block["type"] == "text" and "Text like that runs nothing" in block["text"]


def tool_response(client, output, session, cwd):
    child, alias = client
    args = {"item": "synthetic"}
    use = {"type": "tool_use", "id": "toolu_wsl_fixture", "name": f"mcp__tools__{alias}", "input": args}
    write(output, assistant("msg_wsl_tool", [use], "tool_use", session, cwd))
    answer = rpc(child, 2, "tools/call", {"name": alias, "arguments": args,
                 "_meta": {"claudecode/toolUseId": "toolu_wsl_fixture"}})
    assert not answer["isError"]
    child.stdin.close()
    assert child.wait(timeout=5) == 0
    return answer["content"][0]["text"]


def lifetime(config, marker, exit_early, result_at=None):
    witness = config / f"fixture-{marker}"

    def on_term(*_):
        if result_at is not None:
            elapsed = time.monotonic_ns() - result_at
            (config / f"fixture-{marker}-term").write_text(str(elapsed), encoding="ascii")

    if not exit_early:
        signal.signal(signal.SIGTERM, on_term)
    if os.fork() == 0:
        os.setsid()
        signal.signal(signal.SIGTERM, lambda *_: None)
        stat = Path("/proc/self/stat").read_text().rsplit(")", 1)[1].split()
        witness.write_text(f"{os.getpid()} {stat[19]}", encoding="ascii")
        time.sleep(30)
        os._exit(0)
    until = time.monotonic() + 3
    while not witness.exists():
        assert time.monotonic() < until
        time.sleep(0.01)
    if exit_early:
        sys.exit(24)
    time.sleep(30)
    sys.exit(0)


def check_reaped(config, markers):
    for marker in markers:
        pid, start = (config / f"fixture-{marker}").read_text(encoding="ascii").split()
        try:
            stat = (Path("/proc") / pid / "stat").read_text().rsplit(")", 1)[1].split()
        except FileNotFoundError:
            continue
        assert stat[19] != start, "fixture descendant survived the guest receipt"


def check_proxy():
    address = urlsplit(os.environ["HTTP_PROXY"])
    assert address.scheme == "http" and address.hostname == "127.0.0.1"
    assert address.port and address.port not in (3425, 3430)
    with socket.create_connection((address.hostname, address.port), timeout=2) as proxy:
        proxy.sendall(b"synthetic wsl proxy\n")
        assert proxy.makefile("rb").readline() == b"fixture proxy passed\n"


def run(config, cwd, client):
    assert option("--model") == MODEL and option("--tools") == ""
    print_mode = "-p" in sys.argv
    session = option("--session-id")
    content, text = user_input(print_mode, client)
    if "fixture early" in text:
        lifetime(config, "early", exit_early=True)
    if "fixture cancel" in text:
        lifetime(config, "cancel", exit_early=False)
    if "fixture reaped" in text:
        check_reaped(config, ("early", "cancel"))
    if "fixture print reaped" in text:
        check_reaped(config, ("print-drop", "print-timeout"))
    if "fixture proxy" in text:
        check_proxy()
    if "fixture follow" in text:
        assert option("--resume") and "fixture first" not in text
    mode = "print" if print_mode else "interactive"
    reply = f"synthetic wsl {mode} reply"
    if not print_mode and isinstance(content, list):
        reply = "synthetic wsl image bytes checked"
    saved = transcript(config, cwd, session)
    if saved:
        user = {"type": "user", "cwd": str(cwd), "sessionId": session,
                "message": {"role": "user", "content": content}}
        if not print_mode and isinstance(content, list):
            user["imagePasteIds"] = [1]
        write(saved, user)
    output = sys.stdout if print_mode else saved
    if "fixture written call" in text:
        assert print_mode and client
        written_call(output, session, cwd)
    if client:
        reply = tool_response(client, output, session, cwd)
    done = assistant("msg_wsl_final", [{"type": "text", "text": reply}], "end_turn", session, cwd)
    write(output, done)
    if saved:
        if print_mode:
            write(saved, done)
        write(saved, {"type": "system", "subtype": "turn_duration", "sessionId": session})
        saved.close()
    if print_mode:
        result_at = time.monotonic_ns()
        write(output, {"type": "result", "subtype": "success"})
        for marker in ("print-drop", "print-timeout"):
            if f"fixture {marker}" in text:
                lifetime(config, marker, exit_early=False, result_at=result_at)
        if "fixture written call" in text:
            assert sys.stdin.buffer.read(1) == b""
            (config / "fixture-correction").write_bytes(b"one line then EOF")
        if "fixture slow exit" in text:
            if client:
                assert sys.stdin.buffer.read() == b""
            time.sleep(1.25)
            (config / "fixture-print-cleaned").write_text("complete", encoding="ascii")
        if "fixture nonzero exit" in text:
            sys.exit(24)
    else:
        sys.stdin.buffer.read(1)


def main():
    cwd = Path.cwd()
    config = Path(os.environ["CLAUDE_CONFIG_DIR"])
    home = Path(os.environ["HOME"])
    assert cwd.name.startswith("claude-reply-") and cwd.parent.name == "v2"
    assert cwd.parent.parent.name.startswith("wsl-bridge-")
    assert home.parent == cwd and home.name.startswith("guest-home-")
    assert config.parent.parent == cwd.parent.parent
    oauth = json.loads((config / ".credentials.json").read_text())["claudeAiOauth"]
    assert oauth["accessToken"] == "test-a"
    assert "ANTHROPIC_API_KEY" not in os.environ and "WSLENV" not in os.environ
    with tool_client(cwd.parent.parent) as client:
        run(config, cwd, client)


if __name__ == "__main__":
    main()
