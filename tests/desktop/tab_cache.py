"""Warm tab navigation releases hidden size claims and shares one terminal scheduler."""

from pathlib import Path


def check_tab_cache(process, perform, view, size, key, paint, painted, until):
    def workers():
        result = set()
        for thread in Path(f"/proc/{process.pid}/task").iterdir():
            try:
                if (thread / "comm").read_text().strip() == "rexorz-terminal":
                    result.add(thread.name)
            except FileNotFoundError:
                pass  # The terminal closed while enumerating threads.
        return result

    a = view()
    first = a["focused_block_id"]
    until("first pane owns its terminal size", lambda: size(first).get("owner"))
    first_workers = workers()
    assert len(first_workers) == 1
    perform("client.tab.new")
    b = until(
        "second tab",
        lambda: (w if (w := view())["window_id"] != a["window_id"] else None),
    )
    second = b["focused_block_id"]
    until("second pane owns its terminal size", lambda: size(second).get("owner"))
    until("hidden size claim released", lambda: size(first).get("owner") is None)
    warm = workers()
    assert warm == first_workers

    color = (138, 72, 114)
    paint(first, color)
    key("Super_L", "1")
    until("hidden output visible after switching back", lambda: painted(color, 0))
    until("returning pane reclaimed size", lambda: size(first).get("owner"))
    until("previous pane released size", lambda: size(second).get("owner") is None)
    # Queue several changes without waiting for the server to acknowledge focus.
    for index in ("2", "1", "2", "1"):
        key("Super_L", index)
    until("final focus reached server", lambda: view()["window_id"] == a["window_id"])
    until("final focus claimed correct pane", lambda: size(first).get("owner"))
    assert workers() == warm

    # More visited terminals than the hidden-pane budget must evict old replicas.
    current = a
    for _ in range(14):
        previous = current["window_id"]
        perform("client.tab.new")
        current = until(
            "next tab",
            lambda previous=previous: (
                w if (w := view())["window_id"] != previous else None
            ),
        )
        until(
            "next terminal ready",
            lambda current=current: size(current["focused_block_id"]).get("owner"),
        )
    assert workers() == warm
    key("Super_L", "1")
    until("evicted pane restores its authoritative screen", lambda: painted(color, 0))
    until("evicted pane reclaimed size", lambda: size(first).get("owner"))
