"""Verify pane lifetime and Rex target navigation on a private server."""

import json

from Xlib import X
from prior_settings import settings_click, settings_words


def check_server_actions(w):
    def wait_focus(block):
        w.until("window presents the focused pane", lambda: w.shown_block() == block)

    def wait_word(term):
        w.until(
            f"visible {term}",
            lambda: any(
                term in text for text, _, _ in settings_words(w.window, w.display)
            ),
        )

    original = w.block()
    wait_focus(original)
    w.action("pane.split.right")
    pane = w.until("second terminal", lambda: (b := w.block()) != original and b)
    wait_focus(pane)
    target = ("-s", w.session, "-b", pane)
    w.rex("send", *target, "rex_test=survived; echo ready\n")
    w.until("shell ready", lambda: "ready" in w.rex("capture", *target).splitlines())
    w.action("rexorz.block.detach")
    w.until(
        "detached pane still listed",
        lambda: any(
            b["block_id"] == pane and b["placement"] == "detached"
            for b in w.api("session.list_blocks")["blocks"]
        ),
    )
    wait_focus(original)
    w.action("rexorz.block.reattach")
    wait_word("reattach")
    w.key("Return")
    w.until(
        "reattached to the window",
        lambda: any(
            b["block_id"] == pane
            for layer in w.view()["layers"]
            for b in layer["blocks"]
        ),
    )
    w.rex("send", *target, 'echo "$rex_test"\n')
    w.until(
        "same live shell", lambda: "survived" in w.rex("capture", *target).splitlines()
    )
    print("PASS reattached a running pane with its original shell state", flush=True)

    w.focus(pane)
    w.action("rexorz.target.goto")
    wait_word("position")
    w.text(original[-6:])
    w.key("Return")
    w.until("resolved original pane by short ID", lambda: w.block() == original)
    wait_focus(original)
    print("PASS target selection by short ID", flush=True)

    w.action("client.settings")
    settings = w.until("Settings", lambda: w.titled_window("Rexorz Settings"))
    settings.configure(x=0, y=0, width=930, height=720, stack_mode=X.Above)
    w.display.sync()

    def find(label, sidebar=False):
        def locate():
            words = settings_words(settings, w.display)
            for word, x, y in words:
                if word == label and (x < 218) == sidebar:
                    return x, y
            if not sidebar:
                for _ in range(3):
                    settings_click(w.display, 792, 646, 5)

        return w.until(label, locate, seconds=18)

    settings_click(w.display, *find("general", True))
    settings_click(w.display, *find("list"))
    settings_click(w.display, *find("inspect"))
    find("filter")
    print("PASS inspected advertised client actions", flush=True)
    settings_click(w.display, *find("server", True))
    script = w.directory / "newtab.lua"
    script.write_text('rex.bind("ctrl+g", "client.tab.new")\n')
    (w.directory / "choose.json").write_text(json.dumps([str(script)]))
    settings_click(w.display, *find("choose"))
    find("unload")
    w.dismiss(settings)
    w.until("Settings closed", lambda: not w.titled_window("Rexorz Settings"))
    w.window.set_input_focus(X.RevertToParent, X.CurrentTime)
    w.display.sync()
    w.key("Control_L", "g")
    w.until(
        "client script shortcut", lambda: len(w.api("session.view")["windows"]) == 2
    )
    print("PASS loaded a Lua shortcut on the active client", flush=True)
