# Protocol peer for lifecycle faults that do not require plugin APIs.
import json, os, sys, time

mode = sys.argv[1]

def emit(kind, **fields):
    print(json.dumps(dict(v="1", type=kind, **fields)), flush=True)

for line in sys.stdin:
    req = json.loads(line)
    method = req["method"]
    call = req["id"]
    if method == "init":
        with open("starts", "a") as f:
            f.write(str(os.getpid()) + "\n")
        if mode == "silent":
            time.sleep(30)
        for i, spec in enumerate(req["params"]["plugins"]):
            emit("progress", id=call, index=i, phase="import", done=False)
            if spec["spec"] == "fatal":
                sys.exit(1)
            emit("progress", id=call, index=i, phase="import", done=True)
        emit("initialized", id=call, plugins=[dict(spec=p["spec"], ok=True, provides=["p"], reason=None) for p in req["params"]["plugins"]])
    elif method == "setProviderOptions":
        if mode == "crash":
            sys.exit(1)
        if mode in ("hung", "slow", "late"):
            continue
        if mode in ("renew", "heavy", "never"):
            emit("renewing", count=2)
        if mode == "heavy":
            emit("heavy", count=700)
        emit("optionsSet", id=call)
    elif method == "ping" and mode == "slow":
        emit("optionsSet", id=call-1)
        emit("pong", id=call)
    elif method == "ping" and mode == "late":
        emit("pong", id=call)
        emit("optionsSet", id=call-1)
        emit("load", provider="late", account=None, loads={"seen": 1})
    elif method == "shutdown":
        if mode == "no-stop":
            time.sleep(30)
        if mode == "retire" and spec["spec"] == "previous":
            emit("load", provider="old", account=None, loads={"stale": 99})
            emit("optionsSet", id=2)
        if mode in ("renew", "heavy", "never"):
            emit("renewing", count=1)
            if mode == "never":
                time.sleep(30)
            # This frame follows the renewal on the same pipe. The test waits
            # for every retiring host before crossing the normal deadline.
            emit("load", provider="test", account=None, loads={"saving": 1})
            deadline = time.monotonic() + 10
            while not os.path.exists("release-save"):
                if time.monotonic() >= deadline:
                    sys.exit(2)
                time.sleep(.01)
            with open(f"saved-{os.getpid()}", "w", newline="\n") as f:
                f.write("saved\n")
            emit("renewing", count=0)
            time.sleep(.04)
            print("saved by", os.getpid(), file=sys.stderr, flush=True)
        emit("stopped", id=call)
        if mode in ("renew", "heavy"):
            time.sleep(.02)
            with open(f"exited-{os.getpid()}", "w", newline="\n") as f:
                f.write(str(os.getpid()) + "\n")
        break
