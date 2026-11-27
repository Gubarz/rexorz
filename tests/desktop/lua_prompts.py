"""Answer a real server Lua action through the rendered workspace prompts."""

import subprocess

from prior_settings import settings_click, settings_words


def check_prompts(w):
    (w.directory / "init.lua").write_text("""
rex.action{ name="auditprompts", title="Audit prompts", run=function()
    local who = rex.ui.input{title="Nickname",placeholder="Planet"}
    assert(who == "river", "wrong nickname")
    local pick = rex.ui.pick{title="Palette", items={{id="r",title="Ruby"},{id="b",title="Blue"}}}
    assert(pick == "b", "wrong single selection")
    local many = rex.ui.pick{title="Basket", multiple=true, items={
        {id="one",title="Orange",selected=true},{id="two",title="Pear"},{id="three",title="Plum"}}}
    assert(#many == 2 and many[1] == "one" and many[2] == "three", "wrong multiple selection")
    assert(rex.ui.input{title="Cancel",placeholder="Mountain"} == nil, "cancelled input returned a value")
    return "all answers reached the server"
end }
""")
    w.rex("config", "reload")
    command = [
        "rex",
        "--autostart=false",
        "-S",
        w.directory / "server.sock",
        "do",
        "--timeout",
        "45s",
        "-s",
        w.session,
        "auditprompts",
    ]

    def word(label):
        def position():
            if child.poll() is not None:
                raise AssertionError(child.communicate()[0])
            words = settings_words(w.window, w.display)
            return next(((x, y) for text, x, y in words if text == label.lower()), None)

        return w.until("visible Lua prompt " + label, position)

    child = subprocess.Popen(
        command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True
    )
    try:
        word("Planet")
        w.text("river")
        w.key("Return")
        settings_click(w.display, *word("Blue"))
        settings_click(w.display, *word("Plum"))
        w.key("Super_L", "Return")
        word("Mountain")
        w.key("Escape")
        output, _ = child.communicate(timeout=5)
        assert (
            child.returncode == 0 and "all answers reached the server" in output
        ), output
    finally:
        if child.poll() is None:
            child.kill()
        child.wait()
    print(
        "PASS real Lua input, mouse single choice, multiple selections and Escape returned to the initiating CLI"
    )
