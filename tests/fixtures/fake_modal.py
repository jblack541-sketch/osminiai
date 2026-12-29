#!/usr/bin/env python3
"""Fake Modal CLI for tests. Never contacts Modal. State lives in $FAKE_MODAL_STATE."""
import json, os, sys, time

state_dir = os.environ["FAKE_MODAL_STATE"]
os.makedirs(state_dir, exist_ok=True)
log = os.path.join(state_dir, "calls.log")
with open(log, "a") as f:
    f.write(" ".join(sys.argv[1:]) + "\n")

def path(name):
    return os.path.join(state_dir, name)

def load(name, default):
    try:
        return json.load(open(path(name)))
    except Exception:
        return default

def save(name, value):
    json.dump(value, open(path(name), "w"))

args = sys.argv[1:]
if args[:2] == ["billing", "summary"]:
    if os.path.exists(path("billing_fail")):
        print("billing unavailable", file=sys.stderr)
        sys.exit(1)
    b = load("billing.json", {"metered_cost": "1.00", "credits": "-1.00", "billed_cost": "0"})
    print(json.dumps({"metered_cost": b["metered_cost"], "billed_cost": b["billed_cost"], "adjustments": {"credits": b["credits"]}}))
    sys.exit(0)
if args[:2] == ["container", "list"]:
    print(json.dumps(load("containers.json", [])))
    sys.exit(0)
if args[:2] == ["container", "stop"]:
    cid = args[2]
    save("containers.json", [c for c in load("containers.json", []) if c.get("container_id") != cid])
    sys.exit(0)
if args[:2] == ["app", "list"]:
    print(json.dumps(load("apps.json", [])))
    sys.exit(0)
if args[:1] == ["deploy"]:
    print("deploy is not allowed", file=sys.stderr)
    sys.exit(3)
if args[:1] == ["run"]:
    script = os.path.basename(args[1])
    app = "osminiai-job-chat" if "llm" in script else "osminiai-job-3d"
    mode = os.environ.get("FAKE_MODAL_MODE", "success")
    containers = load("containers.json", [])
    containers.append({"container_id": "ta-fake-" + app, "app_name": app, "start_time": "now"})
    save("containers.json", containers)
    def out_path():
        return args[args.index("--out") + 1]
    if mode == "fail":
        # leave the container behind to prove cleanup stops it
        print("startup failed", file=sys.stderr)
        sys.exit(1)
    if mode in ("hang", "leak"):
        time.sleep(600)
    if app == "osminiai-job-chat":
        json.dump({"model": "openai/gpt-oss-20b", "reply": "Red, blue and yellow."}, open(out_path(), "w"))
    else:
        open(out_path(), "wb").write(b"glTF" + b"\x02\x00\x00\x00" + b"\x00" * 16)
    if mode != "leak_success":
        save("containers.json", [c for c in load("containers.json", []) if c.get("app_name") != app])
    b = load("billing.json", {"metered_cost": "1.00", "credits": "-1.00", "billed_cost": "0"})
    b["metered_cost"] = "%.2f" % (float(b["metered_cost"]) + 0.15)
    save("billing.json", b)
    print("OSMINIAI_JOB_DONE")
    sys.exit(0)
print("unknown", args, file=sys.stderr)
sys.exit(2)
