import subprocess
import time


def until(description, check, *, seconds=8, interval=0.05, error=AssertionError):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if result := check():
            return result
        time.sleep(interval)
    raise error(f"timed out waiting for {description}")


def stop(process, *, seconds=3):
    if process.poll() is not None:
        return
    process.terminate()
    try:
        process.wait(seconds)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()


def settled_grid(window, display, terminal_size, wait):
    geometry = window.get_geometry()
    probe_width, probe_height = geometry.width - 150, geometry.height - 150
    window.configure(width=probe_width, height=probe_height)
    display.sync()

    def measured_probe():
        size = terminal_size()
        if (
            size["owner"]
            and size["columns"] * size["cell_width_px"] <= probe_width
            and size["rows"] * size["cell_height_px"] <= probe_height
        ):
            return size["columns"], size["rows"]

    smaller = wait("terminal measured after test resize", measured_probe)
    window.configure(width=geometry.width, height=geometry.height)
    display.sync()

    def restored():
        size = terminal_size()
        cols, rows = size["columns"], size["rows"]
        return (cols, rows) if cols > smaller[0] and rows > smaller[1] else None

    return wait("terminal measured after restoring the test window", restored)
