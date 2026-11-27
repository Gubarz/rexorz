"""Resize an interactive Bash/Readline prompt through a real pane divider."""

import os
from pathlib import Path
import pty
import pwd
import shlex
import signal
import shutil
import sys
import termios
import time

from Xlib import X, XK
from Xlib.ext import xtest


def prepare_bash(directory):
    # This HOME is shared only by the private server and the desktop under test.
    (directory / ".bash_profile").write_text('source "$HOME/.bashrc"\n')
    (directory / ".bashrc").write_text(
        f"[[ $HOME == {shlex.quote(str(directory))} ]] || exit 78\n"
        + "unset HISTFILE\n"
        + r"PS1='\[\e[35m\]root@fedora\[\e[0m\]:~# '"
        + "\n"
        + 'record() { printf "%s" "$1" > "$HOME/resize-proof"; }\n'
        + "printf 'saved\\n'\n"
    )


def nested_pty(argv):
    # A nested login (e.g. sudo with use_pty) has a separate PTY. Propagate the
    # outer Rex window size before passing the nested shell's first output on.
    nested_master = None

    def resize(*_):
        termios.tcsetwinsize(nested_master, termios.tcgetwinsize(0))

    def read(master):
        nonlocal nested_master
        if nested_master is None:
            nested_master = master
            signal.signal(signal.SIGWINCH, resize)
            resize()
        return os.read(master, 65536)

    return os.waitstatus_to_exitcode(pty.spawn(argv, master_read=read))


def check_bash_sessions(
    rex, session, existing, display, view, perform, read_clipboard, directory, until
):
    original_tab = view()["window_id"]
    try:
        login_shell = pwd.getpwuid(os.geteuid()).pw_shell
    except KeyError:
        login_shell = ""
    if Path(login_shell).name == "bash":
        perform("client.tab.new")
        until("GUI created a new tab", lambda: view()["window_id"] != original_tab)
        first = view()["focused_block_id"]
        perform("pane.split.right")
        second = until(
            "GUI created a split terminal",
            lambda: (block := view()["focused_block_id"]) != first and block,
        )
        for block, right in ((first, False), (second, True)):
            check_bash_resize(
                rex,
                session,
                block,
                display,
                view,
                perform,
                read_clipboard,
                directory,
                until,
                right,
            )
        perform("client.tab.goto", index=1)
        until("original Bash tab restored", lambda: view()["window_id"] == original_tab)
    else:
        print(
            f"The account shell is {login_shell or 'unknown'}. Checking the manually sourced Bash workflow."
        )

    # A shell that predates the desktop can opt in without replacing its process.
    helper = Path(__file__).resolve().parents[2] / "shell-integration/rex.bash"
    args = ("-s", session, "-b", existing)
    before = rex("capture", *args, "--trim", "--unwrap").splitlines()
    assert before[0] == "saved", before
    rex("send", *args, f"source {shlex.quote(str(helper))} && printf 'loaded\\n'\n")

    def sourced():
        lines = rex("capture", *args, "--trim", "--unwrap").splitlines()
        return lines if lines[-2:] == ["loaded", "root@fedora:~#"] else None

    after = until("existing Bash sourced the integration", sourced)
    assert after[:1] == before[:1], after
    # Reset just the fixture screen for the same exact-text checks as a new tab.
    rex("send", *args, "clear; printf 'ready\\n'\n")
    check_bash_resize(
        rex,
        session,
        existing,
        display,
        view,
        perform,
        read_clipboard,
        directory,
        until,
        history="ready",
    )

    # Start a second Bash after this client has attached. Like Fedora's
    # systemd shell hook, this prompt marks the shell and its commands via
    # OSC 3008. The nested process has never sourced Rex's own integration.
    rc = directory / "nested.bashrc"
    rc.write_text(
        f"[[ $HOME == {shlex.quote(str(directory))} ]] || exit 78\n"
        + "unset HISTFILE\n"
        + r"PS1='\[\e[35m\]root@fedora\[\e[0m\]:~# '"
        + "\n"
        + r"""PROMPT_COMMAND='printf "\e]3008;start=shell;user=root;hostname=fedora;type=shell;cwd=/root\e\\"'
PS0='\e]3008;start=command;type=command;cwd=/root\e\\'
record() { printf "%s" "$1" > "$HOME/resize-proof"; }
printf '\e[2J\e[H\e[3Jnested\n'
"""
    )
    command = [
        "exec",
        "env",
        f"HOME={directory}",
        "HISTFILE=/dev/null",
        sys.executable,
        str(Path(__file__).resolve()),
        shutil.which("bash"),
        "--noprofile",
        "--rcfile",
        str(rc),
        "-i",
    ]
    rex("send", *args, shlex.join(command) + "\n")
    check_bash_resize(
        rex,
        session,
        existing,
        display,
        view,
        perform,
        read_clipboard,
        directory,
        until,
        history="nested",
        nested=True,
    )


def check_bash_resize(
    rex,
    session,
    block,
    display,
    view,
    perform,
    read_clipboard,
    directory,
    until,
    right=False,
    history="saved",
    nested=False,
):
    def capture():
        return rex("capture", "-s", session, "-b", block, "--trim", "--unwrap").rstrip(
            "\n"
        )

    def stable_text():
        previous = None
        changed = None

        def stable():
            nonlocal previous, changed
            current = capture()
            if current != previous:
                previous, changed = current, time.monotonic()
            elif time.monotonic() - changed > 0.2:
                return current.replace("\n", "")

        return until("Bash finished redrawing after SIGWINCH", stable)

    def send(text):
        rex("send", "-s", session, "-b", block, text)

    def keys(*names):
        for name in names:
            code = display.keysym_to_keycode(XK.string_to_keysym(name))
            assert code, name
            xtest.fake_input(display, X.KeyPress, code)
            xtest.fake_input(display, X.KeyRelease, code)
        display.sync()

    def copy_desktop():
        perform("pane.copy_id")
        until("fresh clipboard for this pane", lambda: read_clipboard(display) == block)
        perform("pane.select_all")
        perform("pane.copy")
        return until(
            "copied the resized Bash line",
            lambda: (value := read_clipboard(display)) != block and value,
        )

    def expect_desktop_lines(lines):
        seen = []

        def copied():
            nonlocal seen
            seen = copy_desktop().rstrip("\n").splitlines()
            return seen == lines

        try:
            until("desktop displayed the typed command at the prompt", copied)
        except AssertionError as error:
            raise AssertionError(
                f"Expected native terminal lines {lines!r}, received {seen!r}"
            ) from error

    def pointer(x, y):
        if right:
            x = 930 - x
        xtest.fake_input(display, X.MotionNotify, x=x, y=y)
        display.sync()

    def divider_at(x):
        center = 930 - x if right else x
        strip = (
            display.screen()
            .root.get_image(center - 9, 300, 19, 1, X.ZPixmap, 0xFFFFFFFF)
            .data
        )
        middle = strip[9 * 4 : 10 * 4]
        return (
            strip[:4] != middle
            and strip[-4:] != middle
            and strip[8 * 4 : 9 * 4] == middle
        )

    def drag(start, end):
        until("native divider ready to grab", lambda: divider_at(start))

        def ratio():
            layer = next(
                layer for layer in view()["layers"] if layer["kind"] == "tiled"
            )
            return layer["layout"]["split"]["ratio"]

        initial = ratio()
        # The native handler preserves the pointer's offset in the divider.
        # This fixture's tiled area spans x=4..926 within a 930 px window.
        delta = (end - start) * (-1 if right else 1) / 922

        def at(phase, fraction):
            expected = initial + fraction * delta
            try:
                until(phase, lambda: abs(ratio() - expected) * 922 < 2)
            except AssertionError as error:
                raise AssertionError(
                    f"{phase}: pointer {start}→{end}, right={right}, initial={initial:.6f}, "
                    f"expected={expected:.6f}, observed={ratio():.6f}"
                ) from error

        pointer(start, 300)
        xtest.fake_input(display, X.ButtonPress, 1)
        display.sync()
        pointer(round(start + (end - start) / 32), 300)
        at("divider moved under the held pointer", 1 / 32)
        for step in range(2, 33):
            pointer(round(start + (end - start) * step / 32), 300)
            time.sleep(0.012)
        xtest.fake_input(display, X.ButtonRelease, 1)
        display.sync()

        at("server received final divider position", 1)

    def prompt_painted():
        strip = display.screen().root.get_image(
            493 if right else 28, 81, 94, 15, X.ZPixmap, 0xFFFFFFFF
        )
        return len(set(strip.data[::4])) > 12

    def painted_prompt():
        # Compare the colored glyphs on the native X11 surface. The green
        # cursor can blink between samples and is excluded by this mask.
        data = (
            display.screen()
            .root.get_image(18, 58, 440, 170, X.ZPixmap, 0xFFFFFFFF)
            .data
        )
        return bytes(
            r > g + 10 and b > g + 10
            for b, g, r in zip(data[::4], data[1::4], data[2::4], strict=True)
        )

    prompt = "root@fedora:~#"
    until(
        "interactive Bash prompt and previous output",
        lambda: capture() == f"{history}\n{prompt}",
    )
    if not nested:
        assert view()["focused_block_id"] != block
    until("native workspace painted the Bash prompt", prompt_painted)
    if nested:
        stable_text()
        before_paint = painted_prompt()
        assert any(before_paint), "nested Bash prompt not visible in the pane"
    # Drag first with the adjacent pane focused, like an idle second shell.
    drag(465, 95)  # Narrow enough that the idle prompt itself wraps.
    narrow_prompt = stable_text()
    drag(95, 465)
    restored_prompt = stable_text()

    if nested:
        after_paint = painted_prompt()
        assert after_paint == before_paint, (
            "nested Bash prompt changed on the painted terminal after widening",
            before_paint.count(1),
            after_paint.count(1),
            restored_prompt,
        )

    argument = "0123456789abcdefghijklmnop"
    command = "record " + argument
    if nested:
        # Check the first keys land on the same row, immediately after the
        # restored prompt. Correct a typo and finish typing the real command.
        assert view()["focused_block_id"] == block
        keys("r", "e", "x")
        expect_desktop_lines([history, prompt + " rex"])
        keys("BackSpace", "c", "o", "r", "d", "space", *argument)
        expect_desktop_lines([history, prompt + " " + command])
    else:
        send(command)
        expected = f"{history}\n{prompt} {command}"
        try:
            until("editable Bash command", lambda: capture() == expected)
        except AssertionError as error:
            raise AssertionError(
                f"Expected editable Bash line {expected!r}, received {capture()!r}"
            ) from error
    send("\x02" * 4)  # Move the Readline cursor into the text before it wraps.
    drag(465, 245)
    server = stable_text()

    # Read the desktop's terminal text independently of the server capture.
    # Readline can hard-wrap on repaint. Keep all characters when joining rows.
    pointer(210 if right else 60, 65)
    xtest.fake_input(display, X.ButtonPress, 1)
    xtest.fake_input(display, X.ButtonRelease, 1)
    display.sync()
    until("resized Bash pane focused", lambda: view()["focused_block_id"] == block)
    desktop = copy_desktop().replace("\n", "")
    # Type through the native client at the saved cursor and execute the line.
    proof = directory / "resize-proof"
    proof.unlink(missing_ok=True)
    keys("x", "y", "z", "Return")
    until("Bash executed the edited command", proof.exists)
    assert proof.read_text() == argument[:-4] + "xyz" + argument[-4:]
    assert desktop == f"{history}{prompt} {command}", (server, desktop)
    if not nested:
        assert narrow_prompt == restored_prompt == history + prompt, (
            narrow_prompt,
            restored_prompt,
        )
        assert server == desktop, (server, desktop)
    drag(245, 465)


if __name__ == "__main__":
    sys.exit(nested_pty(sys.argv[1:]))
