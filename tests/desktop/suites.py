"""Native workspace fixture names shared by the single-suite and audit runners."""

import os


PRIOR_SECTIONS = (
    "layout",
    "navigation",
    "ui",
    "fullscreen",
    "settings",
    "terminal",
    "terminal-options",
    "lua-prompts",
    "server-actions",
)

WORKSPACE_MODES = (
    "reopen",
    "files",
    "rex-open",
    "settings-navigation",
    "server-settings",
    "pairing",
    "program-resume",
    "accessibility",
    "milestone-settings",
    "custom-actions",
    "layout-animation",
    "block-renderers",
    "project-switcher",
    "clipboard",
    "ssh-clipboard",
    "ssh-file-clipboard",
    "ssh-opencode-image",
    "ssh-forward",
    "listening-ports",
    "multi-host",
    "https-host",
    "inline-images",
    "ssh-drop",
    "local-link",
    "focus-click",
    "terminal-pointer",
    "pane-drag",
    "sidebar-resize",
    "sidebar-layout",
    "context-menus",
    "toolbar-layout",
    "scratchpads",
    "bash-resize",
    "tab-controls",
    "tab-cache",
    "cold-tabs",
    "responsiveness",
    "activity",
    "activity-audio",
    "render-options",
    "terminal-progress",
    *("prior-" + section for section in PRIOR_SECTIONS),
    "settings-effects",
)


def trace_actions(rex):
    """Log only catalog-style action IDs after the real fixture CLI call returns."""
    if os.environ.get("REX_AUDIT_ACTIONS") != "1":
        return rex

    def observed(*args):
        result = rex(*args)
        command = args[2:] if args[:1] == ("-C",) else args
        if command[:1] == ("do",):
            rest = iter(command[1:])
            for arg in rest:
                if arg in ("-s", "-b"):
                    next(rest, None)
                elif arg != "--json":
                    if isinstance(arg, str) and arg.startswith(
                        ("client.", "pane.", "session.")
                    ):
                        print("AUDIT dispatch " + arg, flush=True)
                    break
        return result

    return observed
