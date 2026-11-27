"""Render Kitty pictures written by a shell through a real Rex data stream."""

import base64
from io import BytesIO
import os
import shlex
import shutil
import subprocess
import time

from PIL import Image, ImageGrab


def check_inline_images(
    directory, rex, session, workspace, close_window, painted, until
):
    def terminal_output(name, data):
        path = directory / name
        path.write_bytes(data)
        rex("send", "-s", session, "cat " + shlex.quote(str(path)) + "\n")

    def kitty(data, fmt, image_id):
        command = f"\x1b_Ga=T,f={fmt},i={image_id},s=16,v=16,c=7,r=3,q=2;".encode()
        return command + base64.b64encode(data) + b"\x1b\\"

    first = (223, 41, 73)
    second = (29, 187, 136)
    third = (109, 73, 227)
    png = BytesIO()
    Image.new("RGB", (16, 16), first).save(png, format="PNG")
    terminal_output(
        "before-attachment",
        b"\x1b[2J\x1b[H" + kitty(png.getvalue(), 100, 71) + b"\x1b[8;1Himage-ready\r\n",
    )
    until(
        "terminal wrote an image before attachment",
        lambda: "image-ready" in rex("capture", "-s", session, "--trim"),
    )
    process, window = workspace("--session", session)
    until("PNG restored in the terminal snapshot", lambda: painted(first, 0))

    terminal_output(
        "during-attachment",
        b"\x1b_Ga=d,d=A,q=2\x1b\\\x1b[H" + kitty(bytes(second) * (16 * 16), 24, 72),
    )
    until(
        "live Kitty image replaced previous pixels",
        lambda: painted(second, 0) and not painted(first, 0),
    )
    live_png = BytesIO()
    Image.new("RGBA", (16, 16), (*third, 255)).save(live_png, format="PNG")
    terminal_output(
        "live-png",
        b"\x1b_Ga=d,d=A,q=2\x1b\\\x1b[H" + kitty(live_png.getvalue(), 100, 73),
    )
    until(
        "live Kitty PNG decoded and replaced the RGB image",
        lambda: painted(third, 0) and not painted(second, 0),
    )
    terminal_output("remove-image", b"\x1b_Ga=d,d=A,q=2\x1b\\")
    until("Kitty deletion removed the live picture", lambda: not painted(third, 0))

    # Put opaque patches directly over old pixels, as a scrolling browser can.
    # Reverse transmission order so it cannot stand in for the Kitty stacking order.
    for label, foreground, top_id, top_z, bottom_id in (
        ("z-index", second, 81, 3, 82),
        ("image-id", third, 84, 0, 83),
    ):
        pictures = bytearray(b"\x1b_Ga=d,d=A,q=2\x1b\\")
        layers = ((foreground, top_id, top_z), (first, bottom_id, 0))
        for row, order in ((2, (0, 1)), (6, (1, 0))):
            for index in order:
                color, image_id, z = layers[index]
                pictures.extend(f"\x1b[{row};1H".encode())
                pictures.extend(
                    kitty(bytes(color) * (16 * 16), 24, image_id + row * 10).replace(
                        b",q=2;", f",z={z},C=1,q=2;".encode(), 1
                    )
                )
        terminal_output("layers-" + label, pictures)
        until(
            f"Kitty {label} keeps the old image covered",
            lambda foreground=foreground: painted(foreground, 0)
            and not painted(first, 0),
        )
    terminal_output("remove-layered-images", b"\x1b_Ga=d,d=A,q=2\x1b\\")
    until("Kitty deletion removed the layered pictures", lambda: not painted(third, 0))

    clear_images = b"\x1b_Ga=d,d=A,q=2\x1b\\\x1b[H"
    terminal_output(
        "complete-frame", clear_images + kitty(bytes(first) * (16 * 16), 24, 91)
    )
    until("the initial frame is visible", lambda: painted(first, 0))
    terminal_output(
        "begin-frame",
        b"\x1b[?2026h" + clear_images + kitty(bytes(second) * (16 * 16), 24, 92),
    )
    # Stop between PTY writes, just as a large redraw can span data messages.
    while_held = time.monotonic() + 0.25
    while time.monotonic() < while_held:
        assert painted(first, 0) and not painted(
            second, 0
        ), "an unfinished frame reached the screen"
        time.sleep(0.015)
    terminal_output(
        "end-frame",
        clear_images + kitty(bytes(third) * (16 * 16), 24, 93) + b"\x1b[?2026l",
    )
    until("the completed redraw replaces the initial frame", lambda: painted(third, 0))
    terminal_output(
        "begin-adjacent-frame",
        b"\x1b[?2026h" + clear_images + kitty(bytes(second) * (16 * 16), 24, 95),
    )
    terminal_output(
        "coalesced-redraws",
        b"\x1b[?2026l\x1b[?2026h"
        + clear_images
        + kitty(bytes(first) * (16 * 16), 24, 96),
    )
    until(
        "the complete frame is visible while the next redraw is still open",
        lambda: painted(second, 0) and not painted(first, 0),
    )
    terminal_output("end-adjacent-frame", b"\x1b[?2026l")
    until(
        "the next complete frame is visible",
        lambda: painted(first, 0) and not painted(second, 0),
    )
    terminal_output(
        "interrupted-frame",
        b"\x1b[?2026h" + clear_images + kitty(bytes(second) * (16 * 16), 24, 94),
    )
    until("a missing end marker recovers on timeout", lambda: painted(second, 0))
    terminal_output("remove-synchronized-images", b"\x1b[?2026l" + clear_images)
    until("synchronized graphics were removed", lambda: not painted(second, 0))

    # A browser-sized set of hidden strips is about 39 MiB when decoded.
    # Reposition a cached, previously hidden strip after uploading the rest.
    def transmit_strip(image_id, payload):
        return f"\x1b_Ga=t,f=100,i={image_id},q=2;".encode() + payload + b"\x1b\\"

    payloads = []
    for color in (first, second, third):
        encoded = BytesIO()
        Image.new("RGBA", (1880, 128), (*color, 255)).save(encoded, format="PNG")
        payloads.append(base64.b64encode(encoded.getvalue()))

    place_old = b"\x1b[2;1H\x1b_Ga=p,C=1,i=2000,p=1,c=25,r=3,q=2\x1b\\"
    terminal_output("first-strip", transmit_strip(2000, payloads[0]) + place_old)
    until("the reusable strip was displayed initially", lambda: painted(first, 0))
    terminal_output(
        "cache-visible-strips",
        b"\x1b[?2026h\x1b_Ga=d,d=i,i=2000,p=1,q=2\x1b\\"
        + b"".join(transmit_strip(i, payloads[1]) for i in range(2001, 2041))
        + transmit_strip(2041, payloads[2])
        + place_old
        + b"\x1b[6;1H\x1b_Ga=p,C=1,i=2041,p=1,c=25,r=3,q=2\x1b\\\x1b[?2026l",
    )
    until("the most recent strip is visible", lambda: painted(third, 0))
    assert painted(first, 0), "Rex evicted a strip the program still expects to reuse"
    terminal_output("clear-cached-strips", b"\x1b_Ga=d,d=R,x=2000,y=2041,q=2\x1b\\")
    until(
        "the cached test strips were removed",
        lambda: not painted(first, 0) and not painted(third, 0),
    )

    # The producer exits immediately after transmitting the frames. Subsequent
    # pixel changes come from the client's animation clock, without PTY output.
    terminal_output(
        "animation",
        b"\x1b[H"
        + kitty(bytes(first) * (16 * 16), 24, 74)
        + b"\x1b_Ga=f,f=24,i=74,s=16,v=16,z=520,q=2;"
        + base64.b64encode(bytes(second) * (16 * 16))
        + b"\x1b\\"
        + b"\x1b_Ga=a,i=74,r=1,z=520,q=2\x1b\\"
        + b"\x1b_Ga=a,i=74,s=3,v=1,q=2\x1b\\",
    )
    until("idle animation renders the added frame", lambda: painted(second, 0))
    until("idle animation loops back to the root frame", lambda: painted(first, 0))
    terminal_output("stop-animation", b"\x1b_Ga=a,i=74,s=1,c=2,q=2\x1b\\")
    until("animation stopped on the selected frame", lambda: painted(second, 0))
    time.sleep(0.65)
    assert painted(second, 0) and not painted(first, 0)
    terminal_output("remove-animation", b"\x1b_Ga=d,d=A,q=2\x1b\\")
    until(
        "deleting the animation removed its final frame", lambda: not painted(second, 0)
    )

    if shutil.which("chafa"):
        preview = directory / "watched.png"
        Image.new("RGB", (128, 64), first).save(preview)
        terminal_output("clear-for-live-preview", b"\x1b[2J\x1b[H")
        help_text = subprocess.check_output(["chafa", "--help"], text=True)
        options = [
            "--format=kitty",
            "--watch",
            "--duration=15",
            "--size=12x4",
            "--scale=max",
        ]
        if "--probe=" in help_text:
            options.append("--probe=off")
        if "--passthrough=" in help_text:
            options.append("--passthrough=none")
        rex("send", "-s", session, shlex.join(["chafa", *options, str(preview)]) + "\n")

        def preview_has(color):
            # Chafa can round individual color channels when it scales PNGs.
            screen = ImageGrab.grab(
                (0, 42, 450, 420), xdisplay=os.environ["DISPLAY"]
            ).convert("RGB")
            return any(
                n > 200
                and max(abs(a - b) for a, b in zip(pixel, color, strict=True)) <= 2
                for n, pixel in screen.getcolors(screen.width * screen.height)
            )

        try:
            until("Chafa rendered the watched PNG", lambda: preview_has(first))
        except AssertionError as error:
            raise AssertionError(rex("capture", "-s", session, "--trim")) from error
        replacement = directory / "watched-new.png"
        Image.new("RGB", (128, 64), third).save(replacement)
        replacement.replace(preview)
        until("Chafa live preview reflected the new PNG", lambda: preview_has(third))
        rex("send-key", "-s", session, "ctrl+c")
        print("PASS Kitty live preview updates from Chafa")

    close_window(process, window)
    print(
        "PASS static Kitty images, idle animation loops, frame selection, stop and deletion"
    )
