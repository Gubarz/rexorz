"""Measure Rex activity sound volume on an isolated PipeWire-Pulse monitor.

Run tests/desktop/workspace.py target/release/rexorz --activity-audio.
The session manager's policy profile omits all hardware discovery.
"""

import array
import base64
import json
import math
import shutil
import statistics
import struct
import subprocess
import sys
import time
import wave


def prepare_audio(directory, env, launch, until):
    programs = (
        "pipewire",
        "wireplumber",
        "pipewire-pulse",
        "pactl",
        "parec",
        "canberra-gtk-play",
    )
    missing = [program for program in programs if shutil.which(program) is None]
    if missing:
        print("SKIP: audio fixture requires " + ", ".join(missing))
        raise SystemExit(77)
    env.update(
        PIPEWIRE_RUNTIME_DIR=str(directory),
        PULSE_SERVER="unix:" + str(directory / "pulse/native"),
        PULSE_SINK="rex-test",
        CANBERRA_DRIVER="pulse",
        XDG_DATA_HOME=str(directory / "data"),
    )
    # Use a steady, known completion sound. Distribution themes can have brief
    # transients or random variants, so their loudest samples need not repeat.
    theme = directory / "data/sounds/rex-audio-test"
    (theme / "stereo").mkdir(parents=True)
    (theme / "index.theme").write_text(
        "[Sound Theme]\nName=Rex audio test\nDirectories=stereo\n\n"
        "[stereo]\nOutputProfile=stereo\n"
    )
    gtk = directory / "gtk-3.0"
    gtk.mkdir(exist_ok=True)
    (gtk / "settings.ini").write_text(
        "[Settings]\ngtk-sound-theme-name=rex-audio-test\n"
    )
    cycle = bytearray()
    for index in range(100):
        amplitude = round(12000 * math.sin(2 * math.pi * index / 100))
        cycle.extend(struct.pack("<hh", amplitude, amplitude))
    with wave.open(str(theme / "stereo/complete.wav"), "wb") as sound:
        sound.setparams((2, 2, 44100, 0, "NONE", "not compressed"))
        sound.writeframes(cycle * 265)
    with (directory / "sound-service.log").open("wb") as log:
        launch(["pipewire"], stdout=log, stderr=log)
        until("private PipeWire socket", (directory / "pipewire-0").is_socket)
        launch(["wireplumber", "-p", "policy"], stdout=log, stderr=log)
        launch(["pipewire-pulse"], stdout=log, stderr=log)
        until("private PulseAudio socket", (directory / "pulse/native").is_socket)
        subprocess.run(
            ["pactl", "load-module", "module-null-sink", "sink_name=rex-test"],
            check=True,
            timeout=5,
            env=env,
            stdout=log,
            stderr=log,
        )


def check_audio(directory, launch, perform, rex, session, block, until):
    def setting(id, value):
        perform("client.setting.notifications.activity." + id, value=value)

    def peak(name, volume):
        setting("sound_volume", volume)
        wav = directory / (name + ".pcm")
        with wav.open("wb") as output:
            reader = launch(
                [
                    "parec",
                    "--raw",
                    "--rate=44100",
                    "--channels=2",
                    "--format=s16le",
                    "--latency-msec=25",
                    "--device=rex-test.monitor",
                ],
                stdout=output,
            )
            try:
                until(
                    "live recording from private virtual sink",
                    lambda: wav.stat().st_size > 8192,
                )
                message = base64.b64encode(name.encode()).decode()
                rex(
                    "send",
                    "-s",
                    session,
                    "-b",
                    block,
                    f"printf '\\033]7501;state=done:msg={message}\\007'\n",
                )

                def acknowledged():
                    records = (
                        json.loads(
                            rex(
                                "api",
                                "call",
                                "-s",
                                session,
                                "com.superlogical.terminal.program_status",
                                json.dumps({"block_id": block, "args": {}}),
                            )
                        )["records"]
                        or []
                    )
                    return any(record.get("msg") == name for record in records)

                until("terminal-reported completion", acknowledged)
                if volume:
                    until("audible activity sound", lambda: any(wav.read_bytes()))

                    def finished():
                        # Audio from the previous notification must not leak into
                        # the next measurement, including for longer sound themes.
                        recent = wav.read_bytes()[-44100:]
                        return len(recent) == 44100 and not any(recent)

                    until("sound ended on private monitor", finished)
                else:
                    time.sleep(0.85)
            finally:
                reader.terminate()
                reader.wait(4)
        samples = array.array("h", wav.read_bytes())
        if sys.byteorder != "little":
            samples.byteswap()
        if volume == 0:
            return max(map(abs, samples))
        # Compare sustained amplitude across 50 ms of stereo PCM at a time.
        # Silence before/after playback and one partial buffer cannot set the result.
        frame = 4410
        peaks = [
            max(map(abs, samples[i : i + frame]))
            for i in range(0, len(samples) - frame + 1, frame)
        ]
        sounding = [value for value in peaks if value > 100]
        assert len(sounding) >= 7, f"completion tone was cut short: {sounding}"
        return statistics.median(sounding)

    setting("sounds", True)
    full = peak("FullVolume", 100)
    half = peak("HalfVolume", 50)
    assert 11400 < full < 12600 and 0.47 < half / full < 0.53, (full, half)
    silent = peak("ZeroVolume", 0)
    assert silent == 0, silent
    print(
        f"Activity completion sample peaks: volume 100 = {full}, 50 = {half}, 0 = {silent}"
    )
