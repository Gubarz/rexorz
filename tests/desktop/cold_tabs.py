"""Keep showing the outgoing tab while a private relay stalls the incoming terminal."""

from contextlib import suppress
from select import select
from socket import AF_UNIX, SOCK_STREAM, socket
from socketserver import BaseRequestHandler, ThreadingUnixStreamServer
from threading import Event, Thread
from time import sleep


class DataGate:
    def __init__(self):
        self.requested = Event()
        self.released = Event()
        self.released.set()

    def pause(self):
        self.requested.clear()
        self.released.clear()


def relay(directory, endpoint, cleanup):
    gate = DataGate()

    class Handler(BaseRequestHandler):
        def handle(self):
            line = bytearray()
            while len(line) < 256 and not line.endswith(b"\n"):
                byte = self.request.recv(1)
                if not byte:
                    return
                line.extend(byte)
            if line.startswith(b"GET /api/data ") and not gate.released.is_set():
                gate.requested.set()
                if not gate.released.wait(5):
                    return
            with (
                suppress(BrokenPipeError, ConnectionResetError),
                socket(AF_UNIX, SOCK_STREAM) as upstream,
            ):
                upstream.connect(str(endpoint))
                upstream.sendall(line)
                peers = {upstream: self.request, self.request: upstream}
                while True:
                    readable, _, _ = select(peers, [], [])
                    for source in readable:
                        message = source.recv(8192)
                        if not message:
                            return
                        peers[source].sendall(message)

    path = directory / "frame-gate.sock"
    server = ThreadingUnixStreamServer(str(path), Handler)
    server.daemon_threads = True
    worker = Thread(target=server.serve_forever, daemon=True)
    worker.start()
    cleanup.callback(server.server_close)
    cleanup.callback(server.shutdown)
    cleanup.callback(gate.released.set)
    return path, gate


def check_cold_tabs(gate, tabs, key, paint, painted, until):
    first, second, third = (tab["focused_block_id"] for tab in tabs)
    first_color = (186, 61, 87)
    second_color = (53, 143, 133)
    third_color = (164, 115, 55)
    for block, color in [
        (first, first_color),
        (second, second_color),
        (third, third_color),
    ]:
        paint(block, color)
    until("outgoing terminal visible", lambda: painted(first_color, 0))

    gate.pause()
    key("Super_L", "2")
    assert gate.requested.wait(5), "second tab must open a fresh data stream"
    sleep(0.09)
    assert painted(
        first_color, 0
    ), "the cold tab replaced the outgoing pixels too early"
    gate.released.set()
    until(
        "second tab presented after its first frame", lambda: painted(second_color, 0)
    )

    gate.pause()
    key("Super_L", "3")
    assert gate.requested.wait(5), "third tab must open a fresh data stream"
    until(
        "outgoing pixels are released even when the new stream stalls",
        lambda: not painted(second_color, 0),
        seconds=2,
    )
    gate.released.set()
    until(
        "third tab presents frames after the deadline", lambda: painted(third_color, 0)
    )
