"""Exercise native pairing controls through a private server API fixture."""

import asyncio
from contextlib import suppress
from datetime import UTC, datetime, timedelta
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

from PIL import ImageGrab
from Xlib import X

from prior_settings import settings_click, settings_words, words

LINK = "rex://pair?a=fixture.example&n=Studio&t=one-time-fixture-token"
DEVICE = "nodekey:" + "a" * 64


def save(path, value):
    temporary = path.with_suffix(".new")
    temporary.write_text(json.dumps(value))
    temporary.replace(path)


async def proxy(root, upstream):
    import websockets
    from websockets.exceptions import ConnectionClosed

    state_file = root / "pairing-state.json"

    def perform(method, args):
        state = json.loads(state_file.read_text())
        with (root / "pairing-calls.jsonl").open("a") as calls:
            calls.write(json.dumps({"method": method, "args": args}) + "\n")
        if method == "server.pairing.open":
            state["state"] = "on"
            state["open_until"] = (datetime.now(UTC) + timedelta(minutes=5)).isoformat()
            state.pop("request", None)
        elif method == "server.pairing.close":
            state.pop("open_until", None)
            state.pop("request", None)
        elif method in ("server.pairing.confirm", "server.pairing.reject"):
            request = state.pop("request")
            assert args == {"device_id": request["device_id"]}
            if method.endswith("confirm"):
                state["devices"].append(
                    {
                        "id": request["device_id"],
                        "name": request["name"],
                        "connected": True,
                    }
                )
                state.pop("open_until", None)
        elif method == "server.pairing.remove":
            assert args == {"device_id": DEVICE}
            state["devices"] = [
                device
                for device in state["devices"]
                if device["id"] != args["device_id"]
            ]
        if not state["devices"] and "open_until" not in state:
            state["state"] = "off"
        save(state_file, state)
        response = {"pairing": state}
        if method == "server.pairing.open":
            response["link"] = LINK
        return response

    async def connection(client):
        async with websockets.unix_connect(
            str(upstream),
            uri="ws://localhost" + client.request.path,
            subprotocols=[client.subprotocol] if client.subprotocol else None,
            max_size=None,
        ) as server:
            statuses = set()

            async def requests():
                async for message in client:
                    if client.subprotocol == "rex.control.v1":
                        request = json.loads(message)
                        method = request.get("method", "")
                        if method.startswith("server.pairing."):
                            payload = perform(method, request["payload"])
                            delay = root / "pairing-open-delay"
                            if method == "server.pairing.open" and delay.exists():
                                await asyncio.sleep(float(delay.read_text()))
                            await client.send(
                                json.dumps(
                                    {
                                        "type": "response",
                                        "id": request["id"],
                                        "seq": 1,
                                        "payload": payload,
                                    }
                                )
                            )
                            continue
                        if method == "server.status":
                            statuses.add(request["id"])
                    await server.send(message)

            async def responses():
                async for message in server:
                    if client.subprotocol == "rex.control.v1":
                        response = json.loads(message)
                        if response.get("id") in statuses and "payload" in response:
                            statuses.remove(response["id"])
                            response["payload"]["pairing"] = json.loads(
                                state_file.read_text()
                            )
                            message = json.dumps(response)
                    await client.send(message)

            tasks = [asyncio.create_task(requests()), asyncio.create_task(responses())]
            done, pending = await asyncio.wait(
                tasks, return_when=asyncio.FIRST_COMPLETED
            )
            for task in pending:
                task.cancel()
            for task in done:
                with suppress(ConnectionClosed):
                    task.result()
            await asyncio.gather(*pending, return_exceptions=True)

    async with websockets.unix_serve(
        connection,
        str(root / "pairing.sock"),
        select_subprotocol=lambda _, offers: offers[0] if offers else None,
        max_size=None,
    ):
        await asyncio.Future()


def check_pairing(
    binary,
    directory,
    upstream,
    env,
    launch,
    rex,
    workspace,
    display,
    key,
    titled_window,
    close_window,
    until,
):
    state_file = directory / "pairing-state.json"
    save(state_file, {"state": "off", "devices": []})
    with (directory / "pairing-proxy.log").open("wb") as output:
        launch(
            [sys.executable, "-B", __file__, "--proxy", directory, upstream],
            stdout=output,
            stderr=output,
        )
    until("private pairing proxy", (directory / "pairing.sock").exists)
    session = json.loads(rex("new", "--json"))["session_id"]
    process, window = workspace(
        "--session", session, endpoint=directory / "pairing.sock"
    )

    def client():
        clients = json.loads(rex("api", "call", "client.list", '{"kinds":["app"]}'))[
            "clients"
        ]
        return next((item["client_id"] for item in clients or []), None)

    identity = until("pairing workspace registration", client)

    def open_panel():
        rex("-C", identity, "do", "-s", session, "client.pair_device")
        panel = until("Pair Device window", lambda: titled_window("Pair Device"))
        panel.configure(x=0, y=0, width=520, height=700, stack_mode=X.Above)
        display.sync()
        return panel

    pair = open_panel()

    def word(label):
        point = next(
            (
                (x, y)
                for text, x, y in settings_words(pair, display)
                if text.strip(".,—") == label and x < 520 and y < 700
            ),
            None,
        )
        if point is not None:
            return point
        # A focus outline can make Tesseract treat a short button as an empty box.
        return next(
            (
                (x, y)
                for text, x, y in words((0, 0, 520, 700), psm=11, cutoff=80)
                if text.strip(".,—") == label
            ),
            None,
        )

    def click(label):
        try:
            point = until(label + " pairing control", lambda: word(label))
        except AssertionError as error:
            visible = [text for text, _, _ in settings_words(pair, display)]
            raise AssertionError(
                f"{error}; visible text: {visible}; state: {state()}"
            ) from error
        settings_click(display, *point)

    def calls():
        path = directory / "pairing-calls.jsonl"
        return (
            [json.loads(line) for line in path.read_text().splitlines()]
            if path.exists()
            else []
        )

    def state():
        return json.loads(state_file.read_text())

    def close_panel():
        pair.set_input_focus(X.RevertToParent, X.CurrentTime)
        display.sync()
        key("Escape")
        until("pairing window closed", lambda: not titled_window("Pair Device"))

    def close_calls():
        return sum(call["method"] == "server.pairing.close" for call in calls())

    def asking(name, code):
        status = state()
        status["request"] = {
            "device_id": DEVICE,
            "name": name,
            "code": code,
            "requested_at": datetime.now(UTC).isoformat(),
        }
        save(state_file, status)
        until("pending device code " + code, lambda: word(code))

    click("new")
    until("pairing window opened", lambda: "open_until" in state())
    until("copy pairing link", lambda: word("copy"))
    if shutil.which("zbarimg"):
        png = directory / "pairing-qr.png"

        def decoded():
            ImageGrab.grab((0, 0, 520, 700), xdisplay=env["DISPLAY"]).save(png)
            result = subprocess.run(
                ["zbarimg", "--quiet", "--raw", png],
                capture_output=True,
                text=True,
                timeout=3,
            )
            return result.stdout.strip() == LINK

        until("one-time pairing link QR", decoded)
    asking("Denied Phone", "123456")
    assert all(call["method"] != "server.pairing.confirm" for call in calls())
    artifacts = os.environ.get("REX_DESKTOP_ARTIFACTS")
    if artifacts:
        Path(artifacts).mkdir(parents=True, exist_ok=True)
        ImageGrab.grab((0, 0, 520, 700), xdisplay=env["DISPLAY"]).save(
            Path(artifacts) / "pairing-approval.png"
        )
    click("reject")
    until("pending device rejected", lambda: "request" not in state())
    assert "open_until" in state()
    asking("My Phone", "654321")
    click("match")
    until("matching device paired", lambda: state()["devices"])
    until("paired device connected status", lambda: word("connected"))
    assert not word("copy"), "Confirmed device retained an expired pairing link"
    click("remove")
    until("paired device removed", lambda: not state()["devices"])
    click("new")
    until("second pairing window opened", lambda: "open_until" in state())
    click("stop")
    until("pairing stopped", lambda: "open_until" not in state())
    until("stopped pairing link removed", lambda: not word("copy"))
    click("new")
    until("active pairing window before Escape", lambda: word("copy"))
    closed = close_calls()
    close_panel()
    until("Escape closes enrollment on the server", lambda: close_calls() > closed)
    assert "open_until" not in state()

    delay = directory / "pairing-open-delay"
    delay.write_text("0.5")
    pair = open_panel()
    opened = len(calls())
    closed = close_calls()
    click("new")
    until("delayed pairing open started", lambda: len(calls()) > opened)
    close_panel()
    until("closed panel cleans up delayed enrollment", lambda: close_calls() > closed)
    assert "open_until" not in state()
    delay.unlink()
    print(
        "PASS native pairing cleans up active and pending enrollment after Escape",
        flush=True,
    )

    pair = open_panel()
    click("new")
    until("expiry fixture link rendered", lambda: word("copy"))
    status = state()
    status.pop("open_until")
    save(state_file, status)
    until("poll removed the expired pairing link", lambda: not word("copy"))
    until("expired pairing can be renewed", lambda: word("new"))
    close_panel()
    methods = {call["method"] for call in calls()}
    assert methods == {
        "server.pairing." + name
        for name in ("open", "confirm", "reject", "close", "remove")
    }
    close_window(process, window)
    print(
        "PASS native pairing opens, polls, confirms matching codes, rejects, removes, "
        "stops, expires links and cleans up enrollment after panel closure"
    )


if __name__ == "__main__":
    assert sys.argv[1] == "--proxy"
    asyncio.run(proxy(Path(sys.argv[2]), Path(sys.argv[3])))
