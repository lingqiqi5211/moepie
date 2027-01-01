# Protocol peer for lifecycle faults that do not require plugin APIs.
import json, os, sys, time

mode = sys.argv[1]

def emit(kind, **fields):
    print(json.dumps(dict(v="1", type=kind, **fields)), flush=True)

def wait_for_release(phase):
    # Announce the transition on the same pipe as the preceding renewal.
    emit("load", provider="test", account=None, loads={phase: 1})
    deadline = time.monotonic() + 10
    while not os.path.exists(f"release-{phase}"):
        if time.monotonic() >= deadline:
            sys.exit(2)
        time.sleep(.01)

for line in sys.stdin:
    req = json.loads(line)
    method = req["method"]
    call = req["id"]
    if method == "init":
        with open("starts", "a") as f:
            f.write(str(os.getpid()) + "\n")
        if mode == "diagnostics":
            # The first line exceeds the 4 MiB reader limit by more than one buffer.
            sys.stderr.buffer.write("界".encode() * 1_420_000)
            sys.stderr.buffer.write(b"discard\nnext\x07line account=fixture-row\n")
            sys.stderr.buffer.flush()
        if mode == "silent":
            time.sleep(30)
        for i, spec in enumerate(req["params"]["plugins"]):
            emit("progress", id=call, index=i, phase="import", done=False)
            if spec["spec"] == "fatal":
                sys.exit(1)
            emit("progress", id=call, index=i, phase="import", done=True)
        emit("initialized", id=call, plugins=[dict(spec=p["spec"], ok=True, provides=["p"], reason=None) for p in req["params"]["plugins"]])
    elif method == "providers" and mode in ("lapse-crash", "lapse-heavy", "login-relist"):
        binding = f"fixture-{os.getpid()}"
        methods = []
        missing = False
        if mode == "login-relist":
            # Keep the same facts across processes so only the host identity changes.
            binding = "fixture-binding"
            missing = os.path.exists("drop-seat")
            if os.path.exists("rotate-binding"):
                binding += "-rotated"
            kind = "oauth" if os.path.exists("change-method") else "api"
            methods = [dict(type=kind, label="Synthetic", placeholder="", keyless=False)]
        emit("providers", id=call, providers=[dict(
            id="p", spec=spec["spec"], name="Synthetic", npm="", api="", single=False,
            icon="", maxConcurrency=0, maxAccounts=0, methods=methods, options=[], models=[],
            usage=False, checkin=False, fellBack=False, decide=False, searches=False,
            accounts=[] if missing else [dict(
                key="p", binding=binding, seat="" if mode == "login-relist" else "fixture-seat",
                accountId="fixture", type="api", models=None, fellBack=False)],
        )])
    elif mode == "login-relist" and method in ("apiKey", "commitLogin", "signOut", "cancelLogin"):
        with open("login-calls", "a", newline="\n") as calls:
            calls.write(method + "\n")
        if method in ("apiKey", "signOut"):
            assert req["params"]["account"] == "p"
            assert req["params"]["binding"] == "fixture-binding"
        if method in ("commitLogin", "signOut"):
            assert req["guard"]["before"] > 0
        if method == "apiKey":
            emit("prepared", id=call, handle="fixture-attempt", account="p")
        elif method == "commitLogin":
            assert req["handle"] == "fixture-attempt"
            emit("saved", id=call, account="p")
        else:
            emit("ack", id=call)
    elif method == "setProviderOptions":
        if mode in ("crash", "lapse-crash"):
            sys.exit(1)
        if mode in ("hung", "slow", "late"):
            continue
        if mode in ("renew", "heavy", "never"):
            emit("renewing", count=2)
        if mode in ("heavy", "lapse-heavy"):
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
            wait_for_release("saving")
            with open(f"saved-{os.getpid()}", "w", newline="\n") as f:
                f.write("saved\n")
            emit("renewing", count=0)
            wait_for_release("flushing")
            print("saved by", os.getpid(), file=sys.stderr, flush=True)
        if mode == "diagnostics":
            sys.stderr.buffer.write(b"last line")  # Only EOF ends this line.
            sys.stderr.buffer.flush()
        emit("stopped", id=call)
        if mode in ("renew", "heavy"):
            time.sleep(.02)
            with open(f"exited-{os.getpid()}", "w", newline="\n") as f:
                f.write(str(os.getpid()) + "\n")
        break
