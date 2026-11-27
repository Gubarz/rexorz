import base64
import hashlib
import os
from pathlib import Path
import sys
import time


control = Path(sys.argv[1])
fixture_arg = sys.argv[2]
token = os.environ.get("OSC7577_TOKEN")
if token is None:
    sys.exit("Rex did not enable Program Resume")

print(f"RESUME_FIXTURE_ACTIVE {os.getpid()}", flush=True)
previous = None
while True:
    mode = control.read_text().strip()
    if mode == "exit":
        break
    if mode != previous and mode in ("ready", "blocked", "clear"):
        if mode == "clear":
            report = "clear=1"
        else:
            program = "python3" if mode == "ready" else "printf"
            args = (program, __file__, str(control), fixture_arg)
            encoded = ",".join(base64.b64encode(arg.encode()).decode() for arg in args)
            report = f"argv={encoded}"
        body = f"pid={os.getpid()}:time={int(time.time())}:{report}"
        digest = hashlib.sha256(f"{body}:{token}".encode()).hexdigest()
        print(f"\x1b]7577;{body}:mac={digest}\x1b\\", end="", flush=True)
        previous = mode
    time.sleep(0.025)
