"""Check native window surface alpha without screen capture or a compositor."""

import json

from Xlib import X, Xatom


def prepare_client_decorations(display, cleanup):
    root = display.screen().root
    owner = root.create_window(
        0, 0, 1, 1, 0, X.CopyFromParent, X.InputOnly, X.CopyFromParent
    )
    cleanup.callback(owner.destroy)
    # Vendored GPUI probes the root XID here instead of the screen number.
    for selection in {"_NET_WM_CM_S0", f"_NET_WM_CM_S{root.id}"}:
        atom = display.intern_atom(selection)
        owner.set_selection_owner(atom, X.CurrentTime)
    root.change_property(
        display.intern_atom("_NET_SUPPORTED"),
        Xatom.ATOM,
        32,
        [display.intern_atom("_GTK_FRAME_EXTENTS")],
    )
    display.sync()


def surface_alpha(window, display, edge=None):
    geometry = window.get_geometry()
    assert geometry.depth == 32, "Window surface needs a 32-bit alpha channel"
    width, height = geometry.width, geometry.height
    byte_order = (
        "little" if display.display.info.image_byte_order == X.LSBFirst else "big"
    )
    points = {
        "top_left": (0, 0),
        "top_right": (width - 1, 0),
        "bottom_left": (0, height - 1),
        "bottom_right": (width - 1, height - 1),
        "center": (width // 2, height // 2),
        "navigation": (40, height // 2),
        "content": (width - 24, height // 2),
    }
    if edge is not None:
        points["toolbar"] = {
            "top": (width // 2, 4),
            "bottom": (width // 2, height - 5),
            "left": (4, height // 2),
            "right": (width - 5, height // 2),
        }[edge]
    if edge == "top":
        # Sample each pane below the border and above the header text.
        points["left_header"] = (width // 4, 51)
        points["right_header"] = (3 * width // 4, 51)
    return {
        name: int.from_bytes(
            window.get_image(x, y, 1, 1, X.ZPixmap, 0xFFFFFFFF).data[:4], byte_order
        )
        >> 24
        for name, (x, y) in points.items()
    }


def expect_surface(window, display, until, expected, description, edge=None):
    observed = {}

    def painted():
        observed.update(surface_alpha(window, display, edge))
        return all(observed[name] == value for name, value in expected.items())

    try:
        until(description, painted)
    except AssertionError as error:
        raise AssertionError(
            f"{description}: expected {expected}, observed {observed}"
        ) from error


def check_window_surfaces(perform, window, display, titled_window, dismiss, until):
    corners = {
        name: 0 for name in ("top_left", "top_right", "bottom_left", "bottom_right")
    }
    common = {
        "client.setting.interface.appearance.style": "glass",
        "client.setting.interface.appearance.blur": False,
        "client.setting.interface.window.sidebar_visible": False,
        "client.setting.interface.animation.style": "off",
    }
    for opacity, pane_opacity in ((40, 100), (100, 100), (100, 40)):
        for layout in ("top", "bottom", "left", "right"):
            values = {
                **common,
                "client.setting.interface.appearance.window_opacity": opacity,
                "client.setting.interface.appearance.pane_opacity": pane_opacity,
                "client.setting.interface.toolbar.layout": layout,
            }
            saved = json.loads(perform("client.settings.set", values=values))["values"]
            assert saved == values
            expect_surface(
                window,
                display,
                until,
                {
                    **corners,
                    "center": round(pane_opacity * 255 / 100),
                    "toolbar": round(opacity * 255 / 100),
                },
                f"{layout} toolbar retains rounded corners at window {opacity}% / pane {pane_opacity}%",
                layout,
            )
    perform("client.setting.interface.appearance.window_opacity", value=40)
    perform("client.settings")
    settings = until(
        "Settings window for surface alpha", lambda: titled_window("Rexorz Settings")
    )
    settings.configure(x=0, y=0, width=930, height=610, stack_mode=X.Above)
    display.sync()
    expect_surface(
        settings,
        display,
        until,
        {**corners, "navigation": 255, "content": 255, "center": 255},
        "Settings keeps opaque navigation and content inside transparent rounded corners",
    )
    dismiss(settings)
    until("Settings surface closed", lambda: not titled_window("Rexorz Settings"))

    def check_panel(action, title):
        perform("client.setting.interface.appearance.scheme", value="dark")
        perform(action)
        panel = until(f"{title} opened", lambda: titled_window(title))
        expect_surface(
            panel,
            display,
            until,
            {**corners, "center": 255},
            f"{title} has transparent corners and an opaque body",
        )

        def titlebar():
            return panel.get_image(7, 18, 1, 1, X.ZPixmap, 0xFFFFFFFF).data[:3]

        dark = titlebar()
        perform("client.setting.interface.appearance.scheme", value="light")
        until(f"{title} follows theme changes", lambda: titlebar() != dark)
        expect_surface(panel, display, until, corners, f"{title} keeps rounded corners")
        dismiss(panel)
        until(f"{title} closed", lambda: not titled_window(title))

    for action, title in (
        ("client.quick_look", "Quick Look"),
        ("client.composer.open", "Compose Input"),
        ("client.permissions", "Rexorz System Permissions"),
        ("client.diagnostics", "Rexorz Diagnostics"),
        ("client.pair_device", "Pair Device"),
    ):
        check_panel(action, title)

    perform(
        "client.settings.set",
        values={
            "client.setting.interface.toolbar.layout": "top",
            "client.setting.interface.appearance.window_opacity": 100,
            "client.setting.interface.appearance.pane_opacity": 40,
            "client.setting.interface.active_panes.fade": "both",
        },
    )
    perform("pane.split.right")
    # The opaque divider at the center confirms that the split has painted.
    for glass, alpha in ((False, 255), (True, 102)):
        perform("client.setting.interface.appearance.glass", value=glass)
        expect_surface(
            window,
            display,
            until,
            {"center": 255, "left_header": alpha, "right_header": alpha},
            f"active and inactive headers retain their opacity with glass={glass}",
            "top",
        )
    print(
        "PASS: rounded workspace, Settings and auxiliary windows with live theme changes",
        flush=True,
    )
