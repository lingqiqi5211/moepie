# Local pipe peer for invalid sequences and withheld acknowledgements.
import base64
import json
import sys


def emit(kind, **fields):
    print(json.dumps(dict(v="1", type=kind, **fields)), flush=True)


def load(key, n=1):
    emit("load", provider="local", loads={key: n})


paths = {}
credits = 0
aborts = 0
asks = 0
for line in sys.stdin:
    frame = json.loads(line)
    method, call = frame["method"], frame["id"]
    if method == "init":
        for done in [False, True]:
            emit("progress", id=call, index=0, phase="import", done=done)
        emit("initialized", id=call, plugins=[dict(spec="fixture", ok=True, provides=["local"], reason=None)])
    elif method == "fetch":
        path = paths[call] = frame["params"]["path"]
        if path == "/ack":
            assert frame["bodyBytes"] == 24 << 20 and "body" not in frame
            continue
        if path == "/before":
            emit("chunk", id=call, data="YQ==")
            continue
        emit("head", id=call, status=200, headers={})
        if path == "/credit":
            emit("chunk", id=call, data="YWJj")
        if path == "/bad":
            emit("chunk", id=call, data="a==")
        if path == "/duplicate":
            emit("head", id=call, status=200, headers={})
        if path == "/over":
            data = base64.b64encode(bytes(65536)).decode()
            for _ in range(8):
                emit("chunk", id=call, data=data)
            load("sent")
    elif method == "upload":
        assert frame["offset"] == 0
        assert len(base64.b64decode(frame["data"])) == 65536
        load("block")
    elif method == "abort":
        if paths.get(call) == "/ack":
            emit("received", id=call, nextOffset=65536)
            emit("end", id=call)
        aborts += 1
        load("aborts", aborts)
    elif method == "credit":
        credits += frame["n"]
        load("credits", credits)
    elif method == "providers":
        asks += 1
        mode = frame.get("proxies", {}).get("local", {}).get("")
        if mode == "stall":
            load("listing", asks)
            continue
        if mode == "reject" or (mode == "twice" and asks <= 2):
            emit("error", id=call, code="interrupted", reason=None)
        else:
            emit("providers", id=call, providers=[])
        if mode:
            load("listing", asks)
    elif method == "setProviderOptions":
        emit("optionsSet", id=call)
    elif method == "shutdown":
        emit("stopped", id=call)
        break
