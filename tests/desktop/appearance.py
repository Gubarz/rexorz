"""Verify both Merino extended palettes using a running terminal on the private display."""


def check_extended_palettes(perform, rex, session, block, painted, until):
    # ANSI index 18 differs between Merino Light, Merino Dark and the xterm cube.
    merino = {"light": (0xBA, 0xBC, 0xFD), "dark": (0x2B, 0x47, 0x6C)}
    xterm = (0, 0, 0x87)
    target = ("-s", session, "-b", block)
    rex("send-key", *target, "ctrl+c")
    rex("send", *target, "printf '\\033[48;5;18m                    \\033[0m\\n'\n")

    def extended(mode, enabled):
        perform(f"client.setting.themes.{mode}.extended_palette", value=enabled)

    initial = until(
        "indexed Merino terminal swatch",
        lambda: next((mode for mode, rgb in merino.items() if painted(rgb, 0)), None),
    )
    opposite = "dark" if initial == "light" else "light"
    for current, other in [(initial, opposite), (opposite, initial)]:
        until(
            f"Merino {current} is active",
            lambda current=current: painted(merino[current], 0),
        )
        extended(other, False)
        perform("client.appearance.switch_mode")
        until(
            f"inactive {other} choice takes effect on switching",
            lambda: painted(xterm, 0),
        )
        perform("client.appearance.switch_mode")
        until(
            f"independent {current} palette retained",
            lambda current=current: painted(merino[current], 0),
        )
        extended(current, False)
        until(f"xterm replaces {current} index 18", lambda: painted(xterm, 0))
        extended(current, True)
        until(
            f"Merino {current} index 18 restored",
            lambda current=current: painted(merino[current], 0),
        )
        extended(other, True)
        perform("client.appearance.switch_mode")
    until(
        "original indexed terminal swatch restored", lambda: painted(merino[initial], 0)
    )
