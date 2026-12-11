"""Exercise appearance commands against the real terminal and native workspace."""

import json
import subprocess
import time
from pathlib import Path

from PIL import ImageChops, ImageGrab
from Xlib import X, display
from Xlib.ext import xtest


def check_theme_color(
    directory,
    perform,
    rex,
    client,
    session,
    painted,
    until,
    key,
    titled_window,
    dismiss_window,
    window,
):
    config = directory / "rexorz"
    preferences = config / "preferences.json"
    before = json.loads(preferences.read_text()) if preferences.exists() else {}
    rex(
        "send",
        "-s",
        session,
        "printf '\\033[48;2;17;34;51m        \\033[0;7m                    \\033[0m\\n'\n",
    )
    until(
        "terminal foreground test swatch is visible", lambda: painted((17, 34, 51), 0)
    )
    action = "client.theme.set_color"
    advertised = json.loads(rex("-C", client, "actions", "--json"))["actions"]
    schema = next(a["args"] for a in advertised if a["name"] == action)
    assert set(schema["required"]) == {"slot", "color"}
    assert set(schema["properties"]["slot"]["type"]) == {"string", "integer"}
    assert schema["properties"]["color"]["type"] == "string"
    reply = json.loads(perform(action, slot="foreground", color="#FF69B4"))
    theme_id = reply["id"]
    assert theme_id.startswith("imported-")
    saved_path = config / "themes" / f"{theme_id}.json"
    saved = json.loads(saved_path.read_text())
    mode, other = ("dark", "light") if saved["dark"] else ("light", "dark")
    catalog = Path(__file__).resolve().parents[2] / "src/bin/desktop/config/themes.json"
    original = next(
        t for t in json.loads(catalog.read_text()) if t["id"] == f"merino-{mode}"
    )
    assert (reply["name"], reply["slot"], reply["color"]) == (
        saved["name"],
        "foreground",
        "#FF69B4",
    )
    assert saved == original | {
        "id": theme_id,
        "name": original["name"] + " Custom",
        "foreground": "#ff69b4",
    }
    until(
        "open terminal repaints its existing foreground swatch hot pink",
        lambda: painted((255, 105, 180), 0),
    )
    reply = json.loads(
        rex("-C", client, "do", "-s", session, action, "slot=42", "color=#34bc78")
    )
    assert (reply["id"], reply["slot"], reply["color"]) == (theme_id, 42, "#34BC78")
    palette = saved["palette"].split()
    palette[42] = "34bc78"
    edited = saved | {"palette": " ".join(palette)}
    assert json.loads(saved_path.read_text()) == edited
    for slot, color in (("missing", "#ffffff"), ("foreground", "hot pink")):
        try:
            perform(action, slot=slot, color=color)
        except subprocess.CalledProcessError:
            pass
        else:
            raise AssertionError(f"accepted invalid theme edit {slot}={color}")
    assert list(saved_path.parent.glob("*.json")) == [saved_path]
    assert json.loads(saved_path.read_text()) == edited
    prefs = json.loads(preferences.read_text())
    assert before.get("appearance", "auto") == prefs.get("appearance", "auto") == "auto"
    assert prefs[f"{mode}_theme"] == theme_id
    assert prefs.get(f"{other}_theme") == before.get(f"{other}_theme")
    check_inline_theme(perform, advertised, saved_path, preferences)
    check_app_theme(
        perform,
        advertised,
        preferences,
        saved["dark"],
        painted,
        until,
        key,
        titled_window,
        dismiss_window,
        window,
    )
    check_program_background_opacity(perform, rex, session, painted, until, window)


def check_inline_theme(perform, advertised, previous_theme, preferences):
    action = next(a for a in advertised if a["name"] == "client.theme.import")
    example = action["args"]["examples"][0]
    colors = example["colors"]
    assert len(colors["palette"]) >= 16
    previous = previous_theme.read_bytes()
    before = json.loads(preferences.read_text())

    result = json.loads(perform(action["name"], **example))
    path = previous_theme.parent / f"{result['id']}.json"
    saved = json.loads(path.read_text())
    assert path != previous_theme
    assert previous_theme.read_bytes() == previous
    assert saved["name"] == result["name"] == example["name"]
    assert saved["dark"] is result["dark"] is True
    for source, field in (
        ("background", "background"),
        ("foreground", "foreground"),
        ("cursor", "cursor"),
        ("cursor_text", "cursorText"),
        ("selection_background", "selectionBackground"),
        ("selection_foreground", "selectionForeground"),
    ):
        assert saved[field] == "#" + colors[source].lstrip("#").lower()
    palette = saved["palette"].split()
    assert len(palette) == 256
    assert palette[: len(colors["palette"])] == [
        c.lstrip("#").lower() for c in colors["palette"]
    ]
    after = json.loads(preferences.read_text())
    assert after["dark_theme"] == result["id"]
    assert after.get("appearance", "auto") == before.get("appearance", "auto") == "auto"
    assert after.get("light_theme") == before.get("light_theme")
    check_theme_receipt(result, saved, after)
    assert result["previous_theme"]["id"] == (before.get("dark_theme") or "merino-dark")
    assert result["previous_theme"]["name"]
    assert result["active"] is json.loads(previous)["dark"]
    if not result["active"] and saved.get("interface", {}).get("colors"):
        actual_ui = {
            name: color.lower() for name, color in result["interface"]["colors"].items()
        }
        assert actual_ui != saved["interface"]["colors"]

    files = {p: p.read_bytes() for p in path.parent.glob("*.json")}
    for invalid in (
        {"colors": colors | {"palette": ["oops"]}},
        {"interface": {"tint": "yes"}},
        {"interface": {"active_pane_border": "lime"}},
        {"interface": {"window_opacity": 101}},
        {"interface": {"pane_opacity": -1}},
        {"interface": {"style": "unknown"}},
    ):
        try:
            perform(action["name"], **(example | {"name": "Broken"} | invalid))
        except subprocess.CalledProcessError:
            pass
        else:
            raise AssertionError(f"invalid inline theme was accepted: {invalid}")
        assert files == {p: p.read_bytes() for p in path.parent.glob("*.json")}
        assert json.loads(preferences.read_text()) == after

    if not json.loads(previous)["dark"]:
        example = example | {
            "name": "Light replay",
            "colors": colors
            | {
                "background": colors["foreground"],
                "foreground": colors["background"],
            },
        }
        result = json.loads(perform(action["name"], **example))
        path = path.with_name(f"{result['id']}.json")
        saved = json.loads(path.read_text())
    result = json.loads(perform(action["name"], **example))
    edit = json.loads(perform("client.theme.set_color", slot="cursor", color="#123456"))
    assert edit["id"] == result["id"]
    replay = json.loads(perform(action["name"], **example))
    assert replay["id"] != edit["id"]
    assert json.loads(path.read_text()) == saved | {"cursor": "#123456"}
    copy = path.with_name(f"{replay['id']}.json")
    assert json.loads(copy.read_text()) == saved | {"id": replay["id"]}
    repeated = json.loads(perform(action["name"], **example))
    assert repeated["id"] == replay["id"]
    assert repeated["colors"] == replay["colors"]
    check_theme_receipt(
        repeated, json.loads(copy.read_text()), json.loads(preferences.read_text())
    )


def check_theme_receipt(result, saved, preferences):
    assert result["saved"] is True
    assert result["theme_interface"] == saved.get("interface")
    assert result["appearance"] == preferences.get("appearance", "auto")
    for source, field in (
        ("background", "background"),
        ("foreground", "foreground"),
        ("cursor", "cursor"),
        ("cursor_text", "cursorText"),
        ("selection_background", "selectionBackground"),
        ("selection_foreground", "selectionForeground"),
    ):
        assert result["colors"][source].lower() == saved[field]
    assert [c.lstrip("#").lower() for c in result["colors"]["palette"]] == saved[
        "palette"
    ].split()
    options = preferences.get("options", {})
    prefix = "client.setting.interface."
    interface = result["interface"]
    assert interface["tint"] == options.get(prefix + "appearance.tint", True)
    assert interface["style"] == options.get(prefix + "appearance.style", "glass")
    assert interface["blur"] is (
        interface["style"] == "glass"
        and options.get(prefix + "appearance.blur", True)
        and interface["blur_supported"]
    )
    assert interface["blur_requested"] is options.get(prefix + "appearance.blur", True)
    if interface["style"] == "classic":
        assert interface["window_opacity"] == interface["pane_opacity"] == 100
    else:
        assert interface["window_opacity"] == options.get(
            prefix + "appearance.window_opacity", 92
        )
        assert interface["pane_opacity"] == options.get(
            prefix + "appearance.pane_opacity", 100
        )
    border = interface["active_pane_border"]
    assert border["enabled"] == options.get(
        prefix + "active_panes.active_border", False
    )
    assert border["color"] == options.get(
        prefix + "active_panes.active_border_color", "accent"
    )
    if result["active"] and saved.get("interface", {}).get("colors"):
        assert {k: v.lower() for k, v in interface["colors"].items()} == saved[
            "interface"
        ]["colors"]
        if border["color"] == "accent":
            assert (
                border["resolved_color"].lower()
                == saved["interface"]["colors"]["accent"]
            )


def check_app_theme(
    perform,
    advertised,
    preferences,
    dark,
    painted,
    until,
    key,
    titled_window,
    dismiss_window,
    window,
):
    example = next(
        action["args"]["examples"][0]
        for action in advertised
        if action["name"] == "client.theme.import"
    )
    background, foreground = ("#1B0C17", "#FFE6F2") if dark else ("#FFF1F7", "#42152E")
    ui = {
        "background": background,
        "panel": "#3C1831",
        "field": "#4E203F",
        "text": foreground,
        "muted": "#C792AF",
        "line": "#75435E",
        "selected": "#68304F",
        "hover": "#592849",
        "accent": "#E0218A",
    }
    interface = {
        "tint": True,
        "active_pane_border": "accent",
        "style": "glass",
        "blur": False,
        "window_opacity": 100,
        "pane_opacity": 100,
        "colors": ui,
    }
    request = example | {
        "name": "Barbie application theme",
        "colors": example["colors"]
        | {"background": background, "foreground": foreground},
        "interface": interface,
    }
    result = json.loads(perform("client.theme.import", **request))
    path = preferences.parent / "themes" / f"{result['id']}.json"
    saved = json.loads(path.read_text())
    assert saved["interface"] == interface | {
        "colors": {name: color.lower() for name, color in ui.items()}
    }
    check_theme_receipt(result, saved, json.loads(preferences.read_text()))
    assert result["active"] is True
    perform("client.setting.interface.active_panes.active_border_opacity", value=100)
    check_app_theme_paint(
        ui, painted, until, key, titled_window, dismiss_window, window
    )
    check_app_theme_restore(
        perform, request, result["id"], path, preferences, painted, until
    )
    check_theme_opacity(perform, request, preferences, painted, until, window)


def check_app_theme_paint(
    ui, painted, until, key, titled_window, dismiss_window, window
):
    until("workspace uses the app panel color", lambda: painted((60, 24, 49), 0))
    until(
        "terminal foreground follows the app theme",
        lambda: painted(tuple(bytes.fromhex(ui["text"].lstrip("#"))), 0),
    )
    x = display.Display()
    try:
        app_window = x.create_resource_object("window", window.id)
        origin = x.screen().root.translate_coords(app_window, 0, 0)
        size = app_window.get_geometry()
        area = (
            origin.x + size.width - 30,
            origin.y + 65,
            origin.x + size.width,
            origin.y + size.height - 30,
        )

        def pink_ring():
            pixels = ImageGrab.grab(area).convert("RGB")
            return (
                sum(
                    count
                    for count, rgb in pixels.getcolors(pixels.width * pixels.height)
                    if rgb == (224, 33, 138)
                )
                > 200
            )

        until("active-pane focus ring uses the saved pink accent", pink_ring)
        key("Super_L", "comma")
        settings = until(
            "themed Settings window", lambda: titled_window("Rexorz Settings")
        )
        until(
            "Settings uses the shared app field color", lambda: painted((78, 32, 63), 0)
        )
        dismiss_window(settings)
        until(
            "Settings window closed", lambda: titled_window("Rexorz Settings") is None
        )
        app_window.set_input_focus(X.RevertToParent, X.CurrentTime)
        x.sync()
    finally:
        x.close()


def check_app_theme_restore(
    perform, request, theme_id, path, preferences, painted, until
):
    mode = "dark" if json.loads(path.read_text())["dark"] else "light"
    perform("client.theme.change", theme=f"merino-{mode}")
    for name, value in (
        ("appearance.tint", False),
        ("active_panes.active_border_color", "green"),
        ("appearance.window_opacity", 45),
        ("appearance.pane_opacity", 35),
        ("appearance.blur", True),
    ):
        perform("client.setting.interface." + name, value=value)
    perform("client.theme.change", theme=theme_id)

    def restored():
        prefs = json.loads(preferences.read_text())
        options = prefs.get("options", {})
        expected = {
            "appearance.tint": True,
            "active_panes.active_border_color": "accent",
            "appearance.window_opacity": 100,
            "appearance.pane_opacity": 100,
            "appearance.blur": False,
        }
        return all(
            options.get("client.setting.interface." + k) == v
            for k, v in expected.items()
        )

    until("switching back restores the saved theme's interface settings", restored)
    assert json.loads(path.read_text())["interface"]["colors"] == {
        name: color.lower() for name, color in request["interface"]["colors"].items()
    }
    perform("client.theme.change", theme=f"merino-{mode}")
    panel = tuple(bytes.fromhex(request["interface"]["colors"]["panel"].lstrip("#")))
    until("bundled palette drawn", lambda: not painted(panel, 0))
    opacity = "client.setting.interface.appearance.pane_opacity"
    values = {f"client.setting.themes.{mode}.palette": theme_id, opacity: 40}
    assert json.loads(perform("client.settings.set", values=values))["values"] == values
    until("imported palette redrawn", lambda: painted(panel, 0))
    perform("client.setting.interface.active_panes.active_border_opacity", value=100)
    assert json.loads(preferences.read_text())["options"][opacity] == 40
    perform("client.appearance.switch_mode")
    perform("client.setting.interface.appearance.scheme", value="auto")
    until("returning to system appearance restores theme materials", restored)

    other = "light" if mode == "dark" else "dark"
    colors = request["colors"]
    alternate = json.loads(
        perform(
            "client.theme.import",
            name="Alternate opacity",
            colors={
                "background": colors["foreground"],
                "foreground": colors["background"],
            },
            interface={"window_opacity": 55, "pane_opacity": 70},
        )
    )
    values[f"client.setting.themes.{other}.palette"] = alternate["id"]
    scheme = "client.setting.interface.appearance.scheme"
    for active, expected in ((mode, 100), (other, 55)):
        perform(scheme, value=active)
        assert (
            json.loads(perform("client.settings.set", values=values))["values"]
            == values
        )
        options = json.loads(preferences.read_text())["options"]
        assert options["client.setting.interface.appearance.window_opacity"] == expected
        assert options[opacity] == 40
    perform(scheme, value="auto")
    until("system palette restored after setting both palettes", restored)


def check_theme_opacity(perform, request, preferences, painted, until, window):
    x = display.Display()
    try:
        app_window = x.create_resource_object("window", window.id)
        origin = x.screen().root.translate_coords(app_window, 0, 0)
        size = app_window.get_geometry()
        area = (
            origin.x + size.width - 155,
            origin.y + size.height - 80,
            origin.x + size.width - 55,
            origin.y + size.height - 45,
        )
        for opacity in (80, 60):
            changed = request | {
                "name": f"Barbie opacity {opacity}",
                "interface": request["interface"]
                | {"window_opacity": opacity, "pane_opacity": opacity},
            }
            result = json.loads(perform("client.theme.import", **changed))
            path = preferences.parent / "themes" / f"{result['id']}.json"
            check_theme_receipt(
                result,
                json.loads(path.read_text()),
                json.loads(preferences.read_text()),
            )
            if opacity == 80:
                time.sleep(0.1)
                first = ImageGrab.grab(area).convert("RGB")
            else:
                until(
                    "numeric opacity changes the painted terminal background",
                    lambda first=first: ImageChops.difference(
                        first, ImageGrab.grab(area).convert("RGB")
                    ).getbbox(),
                )
        for setting in ("window_opacity", "pane_opacity"):
            perform("client.setting.interface.appearance." + setting, value=40)
        until(
            "manual opacity settings persist",
            lambda: all(
                json.loads(preferences.read_text())["options"].get(
                    "client.setting.interface.appearance." + setting
                )
                == 40
                for setting in ("window_opacity", "pane_opacity")
            ),
        )
        before = json.loads(preferences.read_text())["options"]
        saved = json.loads(path.read_text())
        edit = json.loads(
            perform("client.theme.set_color", slot="foreground", color="#FFDDEE")
        )
        assert edit["id"] == result["id"]
        assert json.loads(preferences.read_text())["options"] == before
        assert json.loads(path.read_text())["interface"] == saved["interface"]
    finally:
        x.close()


def check_program_background_opacity(perform, rex, session, painted, until, window):
    x = display.Display()
    try:
        app_window = x.create_resource_object("window", window.id)
        origin = x.screen().root.translate_coords(app_window, 0, 0)
        size = app_window.get_geometry()
        point = (origin.x + size.width // 2, origin.y + size.height // 2)
        assert size.depth == 32, "transparency test requires a window with alpha"
        byte_order = (
            "little" if x.display.info.image_byte_order == X.LSBFirst else "big"
        )

        def alpha():
            pixel = app_window.get_image(
                size.width // 2, size.height // 2, 1, 1, X.ZPixmap, 0xFFFFFFFF
            )
            return int.from_bytes(pixel.data[:4], byte_order) >> 24

        def background():
            area = (point[0], point[1], point[0] + 1, point[1] + 1)
            return ImageGrab.grab(area).convert("RGB").getpixel((0, 0))

        perform("client.setting.interface.appearance.blur", value=False)
        perform("client.setting.interface.appearance.window_opacity", value=0)
        perform("client.setting.interface.appearance.pane_opacity", value=100)
        rex(
            "send",
            "-s",
            session,
            r"printf '\033[?1049h\033[48;2;40;80;120m\033[2J\033[H"
            r"\033[38;2;240;200;160m████████████████\n'"
            "\n",
        )
        until(
            "program fills the alternate screen with an RGB background",
            lambda: background() == (40, 80, 120),
        )
        assert alpha() == 255
        perform("client.setting.interface.appearance.pane_opacity", value=0)
        until(
            "fully transparent program background exposes the surface behind it",
            lambda: alpha() == 0,
        )
        time.sleep(0.1)
        beneath = background()
        assert painted((240, 200, 160), 0), "pane opacity faded program text"
        half = tuple(
            (front + back) / 2
            for front, back in zip((40, 80, 120), beneath, strict=True)
        )
        for opacity, expected in ((50, half), (0, beneath)):
            perform("client.setting.interface.appearance.pane_opacity", value=opacity)
            expected_alpha = round(opacity * 255 / 100)
            try:
                until(
                    f"program background is painted once at {opacity}% opacity",
                    lambda expected=expected, expected_alpha=expected_alpha: abs(
                        alpha() - expected_alpha
                    )
                    <= 1
                    and all(
                        abs(actual - target) <= 3
                        for actual, target in zip(background(), expected, strict=True)
                    ),
                )
            except AssertionError as error:
                raise AssertionError(
                    f"{error}. Expected {expected}, observed {background()}, alpha {alpha()}"
                ) from error
            assert painted((240, 200, 160), 0), "pane opacity faded program text"
    finally:
        rex("send", "-s", session, r"printf '\033[0m\033[?1049l'" "\n")
        x.close()


def check_appearance_options(
    perform, rex, session, block, painted, until, directory, display
):
    prefix = "client.setting.interface."

    def set_value(option, value):
        perform(prefix + option, value=value)

    target = ("-s", session, "-b", block)

    def dimensions():
        size = json.loads(
            rex(
                "api",
                "call",
                "-s",
                session,
                "com.superlogical.terminal.size",
                json.dumps({"block_id": block, "args": {}}),
            )
        )
        return size["columns"], size["rows"]

    original = dimensions()

    # Hide just the title row, then temporarily reveal it by its documented action.
    def move(x, y):
        xtest.fake_input(display, X.MotionNotify, x=x, y=y)
        display.sync()

    def pane_header_pixels():
        return ImageGrab.grab(
            (330, 49, 452, 77), xdisplay=display.get_display_name()
        ).convert("RGB")

    def header_changed_from(reference):
        current = pane_header_pixels()
        diff = ImageChops.difference(reference, current).convert("L")
        return current if sum(diff.histogram()[16:]) > 30 else None

    docked_header = pane_header_pixels()
    move(650, 22)
    set_value("panes.headers", "never")
    no_header = until(
        "hidden pane header returns terminal rows",
        lambda: size if (size := dimensions())[1] > original[1] else None,
    )
    hidden_header = until(
        "hidden pane header has been painted",
        lambda: header_changed_from(docked_header),
    )

    def header_shown():
        return header_changed_from(hidden_header) is not None

    perform("client.pane_header.reveal")
    until("explicit reveal paints a floating pane header", header_shown)
    assert dimensions() == no_header
    set_value("panes.headers", "onHover")
    until("explicitly revealed pane header times out", lambda: not header_shown())
    move(110, 155)
    until(
        "whole-pane hover reveals a floating header from the terminal body",
        header_shown,
    )
    assert dimensions() == no_header
    move(110, 61)
    assert header_shown() and dimensions() == no_header
    move(650, 22)
    until(
        "floating pane header hides after leaving the pane", lambda: not header_shown()
    )
    assert dimensions() == no_header
    set_value("panes.headers", "onHeaderHover")
    move(110, 155)
    time.sleep(0.2)
    assert not header_shown(), "header-only hover revealed from the terminal body"
    move(410, 76)
    time.sleep(0.2)
    assert (
        not header_shown()
    ), "the bottom of a hidden header should remain terminal space"
    xtest.fake_input(display, X.ButtonPress, 1)
    xtest.fake_input(display, X.ButtonRelease, 1)
    display.sync()
    assert not header_shown()
    move(110, 51)
    until("header-only hover reveals from the top strip", header_shown)
    move(410, 76)
    time.sleep(0.2)
    assert header_shown(), "the visible header should stay open to its bottom edge"
    assert dimensions() == no_header
    move(110, 155)
    until(
        "header-only hover hides on entering terminal body", lambda: not header_shown()
    )
    assert dimensions() == no_header
    set_value("panes.headers", "always")
    until(
        "docked pane header restores the original grid",
        lambda: dimensions() == original,
    )
    set_value("toolbar.auto_hide_toolbar", "never")
    without_toolbar = until(
        "hidden toolbar returns terminal rows",
        lambda: dimensions() if dimensions()[1] > original[1] else None,
    )
    area = (0, 0, 235, 40)

    def toolbar_pixels():
        return ImageGrab.grab(area, xdisplay=display.get_display_name()).convert("RGB")

    hidden = toolbar_pixels()
    perform("client.toolbar.reveal")
    until(
        "explicit reveal paints the toolbar",
        lambda: ImageChops.difference(hidden, toolbar_pixels()).getbbox(),
    )
    assert dimensions() == without_toolbar
    set_value("toolbar.auto_hide_toolbar", "always")
    until("original chrome geometry restored", lambda: dimensions() == original)
    set_value("panes.density", "compact")
    until("compact chrome increases grid", lambda: dimensions() != original)
    set_value("panes.density", "comfortable")
    until("comfortable spacing restored", lambda: dimensions() == original)

    # The earlier palette tests leave an ANSI 18 swatch in this shell. Print a new
    # one so that a short viewport or a recent resize cannot hide the test marker.
    rex("send", *target, "printf '\\033[48;5;18m                    \\033[0m\\n'\n")
    swatches = {"light": (0xBA, 0xBC, 0xFD), "dark": (0x2B, 0x47, 0x6C)}
    initial = until(
        "bundled terminal swatch",
        lambda: next((k for k, rgb in swatches.items() if painted(rgb, 0)), None),
    )
    highlight = {"dark": (0xD2, 0xA8, 0xFF), "light": (0xA4, 0x75, 0xF9)}[initial]
    set_value("active_panes.active_border_color", "brightMagenta")
    set_value("active_panes.active_border_opacity", 100)
    set_value("active_panes.active_border", True)
    until(
        "active border uses the selected terminal palette color",
        lambda: painted(highlight, 0),
    )
    set_value("active_panes.active_border_opacity", 10)
    until(
        "reduced opacity removes solid highlight pixels",
        lambda: not painted(highlight, 0),
    )
    set_value("active_panes.active_border", False)
    set_value("active_panes.active_border_color", "accent")
    set_value("active_panes.active_border_opacity", 100)

    source = Path(directory) / "Imported Paper"
    bg, fg = ("171717", "fafafa") if initial == "dark" else ("fafafa", "171717")
    source.write_text(f"background = #{bg}\nforeground = #{fg}\npalette = 18=#db4a84\n")
    perform("client.theme.import", path=str(source))
    until(
        "import selects the Ghostty theme and recolors existing cells",
        lambda: painted((0xDB, 0x4A, 0x84), 0),
    )
    stored = list((Path(directory) / "rexorz" / "themes").glob("*.json"))
    assert any(
        json.loads(item.read_text())["name"] == "Imported Paper" for item in stored
    )
    shell_colors = [(193, 62, 160), (16, 230, 149), (35, 91, 127)]
    rex(
        "send",
        *target,
        "printf '\\033]4;4;#c13ea0\\007\\033]10;#10e695\\007\\033]11;#235b7f\\007"
        "\\033[48;5;4m                    \\033[0m\\n████████\\n'\n",
    )

    def shell_colors_visible():
        return all(painted(color, 0) for color in shell_colors)

    until("shell-provided OSC colors render", shell_colors_visible)
    padding = ImageGrab.grab(
        (10, 110, 11, 111), xdisplay=display.get_display_name()
    ).convert("RGB")
    assert padding.getpixel((0, 0)) == shell_colors[2]
    perform("client.theme.change", theme=f"merino-{initial}")
    until("original built-in theme reselected", lambda: painted(swatches[initial], 0))
    assert shell_colors_visible()
    rex("send", *target, "printf '\\033]104;4\\007\\033]110\\007\\033]111\\007'\n")
    until(
        "shell color resets restore theme defaults",
        lambda: all(not painted(color, 0) for color in shell_colors),
    )


def check_sidebar_width_and_motion(perform, terminal_size, block, window, until):
    """Use actual outer X11 geometry and the shell PTY size to measure sidebar changes."""
    import time

    def width():
        return window.get_geometry().width

    def columns():
        return terminal_size(block)["columns"]

    def set_value(option, value):
        perform("client.setting.interface." + option, value=value)

    set_value("animation.style", "off")
    set_value("window.window_width", True)
    set_value("window.sidebar_visible", False)
    saved_width, full_columns = width(), columns()
    perform("client.tab_style.toggle")
    rail_columns = until(
        "vertical toolbar consumes pane width",
        lambda: cols if (cols := columns()) < full_columns else 0,
    )
    perform("client.sidebar.toggle")
    narrow = until(
        "open vertical sidebar consumes pane width",
        lambda: cols if (cols := columns()) < rail_columns else 0,
    )
    assert width() == saved_width
    from PIL import ImageChops, ImageGrab
    from Xlib import display
    import os

    x = display.Display()
    try:
        native = x.create_resource_object("window", window.id)
        origin = x.screen().root.translate_coords(native, 0, 0)
        region = (origin.x + 9, origin.y + 45, origin.x + 165, origin.y + 240)

        def sidebar_image():
            return ImageGrab.grab(region, xdisplay=os.environ["DISPLAY"]).convert("RGB")

        set_value("window.sidebar_text_size", "small")
        time.sleep(0.18)
        small = sidebar_image()
        set_value("window.sidebar_text_size", "large")

        def changed_pixels():
            changes = ImageChops.difference(small, sidebar_image())
            return sum(
                count
                for count, color in changes.getcolors(changes.width * changes.height)
                if max(color) > 12
            )

        until(
            "larger sidebar type changes native session and tab labels",
            lambda: changed_pixels() > 80,
        )
        set_value("window.sidebar_text_size", "system")
    finally:
        x.close()
    perform("client.sidebar.toggle")
    until(
        "preserve-width toggle returns sidebar space to panes",
        lambda: columns() == rail_columns,
    )
    assert width() == saved_width

    set_value("window.window_width", False)
    perform("client.sidebar.toggle")
    until(
        "sidebar grows the window in preserve-pane-width mode",
        lambda: width() > saved_width,
    )
    until(
        "growing the window preserves the PTY width", lambda: columns() == rail_columns
    )
    perform("client.sidebar.toggle")
    until("hiding the sidebar restores outer width", lambda: width() == saved_width)
    until("hidden sidebar PTY settles", lambda: columns() == rail_columns)

    set_value("window.window_width", True)
    set_value("animation.style", "natural")
    # Start polling before Rex acknowledges the action: under load the client can
    # render several frames while the CLI is still printing its response.
    from concurrent.futures import ThreadPoolExecutor

    def check_animated_open(wide, compact):
        observed = {columns()}
        with ThreadPoolExecutor(max_workers=1) as thread:
            showing = thread.submit(perform, "client.sidebar.toggle")
            deadline = time.monotonic() + 4
            while time.monotonic() < deadline:
                cols = columns()
                observed.add(cols)
                if showing.done() and compact - 1 <= cols <= compact + 1:
                    break
                time.sleep(0.005)
            showing.result()
        assert any(compact - 1 <= value <= compact + 1 for value in observed), observed
        assert all(
            value == wide or abs(value - compact) <= 1 for value in observed
        ), observed

    check_animated_open(rail_columns, narrow)
    perform("client.sidebar.toggle")
    until("vertical sidebar closed", lambda: columns() == rail_columns)
    perform("client.tab_style.toggle")
    until(
        "horizontal tabs restored original PTY geometry",
        lambda: columns() == full_columns,
    )
    set_value("window.window_width", False)
    check_animated_open(full_columns, full_columns - (rail_columns - narrow))
    assert width() == saved_width
    perform("client.sidebar.toggle")
    until("horizontal sidebar closed", lambda: columns() == full_columns)
    set_value("window.window_width", True)
    set_value("animation.style", "snappy")


def check_toolbar_edges(
    perform,
    view,
    terminal_size,
    block,
    window,
    display,
    key,
    until,
    titled_window,
    dismiss_window,
):
    from harness import settled_grid
    from prior_settings import settings_click, settings_words

    def dimensions():
        mode = terminal_size(block)
        return mode["columns"], mode["rows"]

    def set_toolbar(option, value):
        perform("client.setting.interface.toolbar." + option, value=value)

    def select_layout(layout):
        perform("client.setting.interface.toolbar.layout")
        settings = until(
            "Interface settings open", lambda: titled_window("Rexorz Settings")
        )
        settings.configure(x=0, y=0, width=930, height=720, stack_mode=X.Above)
        display.sync()
        option = {"top": "above", "bottom": "below", "left": "left", "right": "right"}[
            layout
        ]
        point = until(
            f"{option} toolbar layout option",
            lambda: next(
                (
                    (x, y)
                    for word, x, y in settings_words(settings, display)
                    if word == option and x > 245 and 110 < y < 230
                ),
                None,
            ),
        )
        settings_click(display, *point)
        dismiss_window(settings)
        until(
            "Interface settings dismissed", lambda: not titled_window("Rexorz Settings")
        )
        window.set_input_focus(X.RevertToParent, X.CurrentTime)
        display.sync()

    def move(point):
        xtest.fake_input(display, X.MotionNotify, x=point[0], y=point[1])
        display.sync()

    def palette():
        return any(
            word.startswith("commands") and 278 < x < 370 and 52 < y < 85
            for word, x, y in settings_words(window, display)
        )

    def grab(region):
        return ImageGrab.grab(region, xdisplay=display.get_display_name()).convert(
            "RGB"
        )

    def changed(before, region):
        difference = ImageChops.difference(before, grab(region)).convert("L")
        return sum(difference.histogram()[18:]) > 150

    def active():
        return view()["window_id"]

    def hover_button(point, title):
        x, y = point
        move(point)
        until(
            f"{title} tooltip on the toolbar",
            lambda: set(title.lower().split()).issubset(
                word
                for word, label_x, label_y in settings_words(window, display)
                if abs(label_x - x) < 160 and abs(label_y - y) < 60
            ),
        )

    def command_icon_pixels(point):
        x, y = point
        pixels = grab((x - 9, y - 9, x + 9, y + 9)).convert("L").tobytes()
        return {i for i, shade in enumerate(pixels) if abs(shade - pixels[0]) >= 35}

    def check_navigation(layout, first, second):
        back, forward, y = {
            "top": (80, 104, 25),
            "bottom": (17, 41, 22),
            "left": (59, 83, 22),
            "right": (17, 41, 22),
        }[layout]
        history_buttons = "client.setting.interface.window.show_history_buttons"
        perform(history_buttons, value=True)
        for sidebar, action in (
            ("hidden", None),
            ("activity", "client.sidebar.activity.by_priority"),
            ("sessions", "client.sidebar.activity.toggle"),
        ):
            arrangement = f"{layout} toolbar and {sidebar} sidebar"
            if action:
                perform(action)
                until(
                    f"{sidebar} sidebar for {layout} toolbar",
                    lambda sidebar=sidebar: any(
                        word == sidebar and center_y < 90
                        for word, _, center_y in settings_words(window, display)
                    ),
                )
            perform("client.tab.goto", index=1)
            until("first navigation tab", lambda: active() == first)
            perform("client.tab.goto", index=2)
            until("second navigation tab", lambda: active() == second)
            hover_button((back, y), "Navigate Back")
            settings_click(display, back, y)
            until(f"top-bar Back with {arrangement}", lambda: active() == first)
            hover_button((forward, y), "Navigate Forward")
            settings_click(display, forward, y)
            until(
                f"top-bar Forward with {arrangement}",
                lambda: active() == second,
            )
        perform("client.sidebar.toggle")
        perform("client.tab.goto", index=1)
        until("original tab again", lambda: active() == first)
        perform(history_buttons, value=False)

    geometry = window.get_geometry()
    width, height = geometry.width, geometry.height
    center = (width // 2, height // 2)
    initial = settled_grid(window, display, lambda: terminal_size(block), until)
    set_toolbar("auto_hide_toolbar", "never")
    full = until(
        "hidden toolbar leaves the full terminal grid",
        lambda: (size if (size := dimensions())[1] > initial[1] else None),
    )
    for layout, edge, button, region, dimension in [
        ("top", (160, 2), (50, 21), (6, 5, 210, 40), 1),
        (
            "bottom",
            (160, height - 2),
            (50, height - 20),
            (6, height - 40, 210, height - 5),
            1,
        ),
        ("left", (2, 160), (21, 52), (5, 6, 40, 165), 0),
        (
            "right",
            (width - 2, 160),
            (width - 21, 52),
            (width - 40, 6, width - 5, 165),
            0,
        ),
    ]:
        move(center)
        select_layout(layout)
        set_toolbar("auto_hide_toolbar", "never")
        until("full non-docked terminal grid", lambda: dimensions() == full)
        set_toolbar("auto_hide_toolbar", "always")
        until(
            f"docked {layout} toolbar consumes space on its own axis",
            lambda dimension=dimension: dimensions()[dimension] < full[dimension],
        )
        hover_button(button, "Command Palette")
        docked_icon = command_icon_pixels(button)
        assert docked_icon
        settings_click(display, *button)
        until(f"docked {layout} toolbar command button works", palette)
        key("Escape")
        move(center)
        set_toolbar("auto_hide_toolbar", "onHover")
        until(
            "hover mode keeps the non-docked terminal grid",
            lambda: dimensions() == full,
        )
        idle = until(
            f"{layout} toolbar has painted the off-edge state",
            lambda region=region, button=button, docked_icon=docked_icon: (
                grab(region)
                if len(docked_icon & command_icon_pixels(button)) * 2 < len(docked_icon)
                else None
            ),
        )
        move(edge)
        until(
            f"windowed {layout} edge reveals the floating toolbar",
            lambda idle=idle, region=region: changed(idle, region),
        )
        assert dimensions() == full
        settings_click(display, *button)
        until(f"floating {layout} toolbar command button works", palette)
        assert dimensions() == full
        key("Escape")
        move(center)
        until(
            f"floating {layout} toolbar hides off its edge",
            lambda idle=idle, region=region: not changed(idle, region),
        )
        assert dimensions() == full

    first = active()
    perform("client.tab.new")
    second = until(
        "new navigation tab", lambda: (tab if (tab := active()) != first else None)
    )
    for layout in ("top", "bottom", "left", "right"):
        move(center)
        select_layout(layout)
        set_toolbar("auto_hide_toolbar", "always")
        check_navigation(layout, first, second)


def check_border_motion(perform, rex, session, block, window, until):
    """Follow the moving full-opacity edge between split panes on the actual X11 display."""
    import os
    import time
    from PIL import ImageGrab
    from Xlib import display

    prefix = "client.setting.interface."

    def set_value(option, value):
        perform(prefix + option, value=value)

    def tab():
        state = json.loads(rex("api", "call", "-s", session, "session.view"))
        return next(
            t for t in state["windows"] if t["window_id"] == state["active_window_id"]
        )

    ids = [b["block_id"] for layer in tab()["layers"] for b in layer["blocks"]]
    assert len(ids) == 2
    other = next(b for b in ids if b != block)
    rex("focus", "-s", session, block)
    set_value("animation.style", "natural")
    set_value("active_panes.active_border_color", "brightMagenta")
    set_value("active_panes.active_border_opacity", 100)
    set_value("active_panes.active_border_animation", "move")
    set_value("active_panes.active_border", True)
    x = display.Display()
    try:
        app_window = x.create_resource_object("window", window.id)
        origin = x.screen().root.translate_coords(app_window, 0, 0)
        size = app_window.get_geometry()
        y = origin.y + size.height * 2 // 3

        def colors(left, right):
            area = (origin.x + left, y, origin.x + right, y + 3)
            row = ImageGrab.grab(area, xdisplay=os.environ["DISPLAY"]).convert("RGB")
            return {
                rgb
                for count, rgb in row.getcolors(row.width * row.height)
                if count >= 3
            }

        merino_magenta = {(0xD2, 0xA8, 0xFF), (0xA4, 0x75, 0xF9)}
        until(
            "stationary active edge before focus moves",
            lambda: colors(0, 20) & merino_magenta,
        )
        time.sleep(0.26)
        left, right = size.width // 8, size.width * 3 // 8
        assert not colors(left, right) & merino_magenta
        rex("focus", "-s", session, other)
        until(
            "active edge crosses the space between pane boundaries",
            lambda: colors(left, right) & merino_magenta,
        )
        until(
            "focus finishes moving to second pane",
            lambda: tab()["focused_block_id"] == other,
        )
        time.sleep(0.27)
        assert not colors(left, right) & merino_magenta
    finally:
        x.close()
        set_value("active_panes.active_border", False)
        set_value("active_panes.active_border_animation", "fade")
        set_value("active_panes.active_border_color", "accent")
        set_value("animation.style", "snappy")
        rex("focus", "-s", session, block)
