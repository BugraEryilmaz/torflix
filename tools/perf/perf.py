"""Measure Torflix as it is used: launch, idle, scrolling, playback and a long
session, on Windows. See docs/performance.md.

The app runs on a Windows desktop of its own, so nothing shows, nothing takes
the focus and no input reaches the desktop in use. It works on a copy of the
library in a scratch folder, and a dead proxy keeps it off the network. Needs
only Python; screenshots need Pillow.

    python tools/perf/perf.py launch --data DIR --runs 10 old.exe new.exe

With several programs they take turns, so that whatever else the computer does
falls on each alike. Every run is a line of JSON in the scratch folder, those
that failed too.
"""

import argparse
import ctypes
import ctypes.wintypes as w
import json
import os
import re
import shutil
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from datetime import datetime
from pathlib import Path

user = ctypes.WinDLL("user32", use_last_error=True)
kernel = ctypes.WinDLL("kernel32", use_last_error=True)
psapi = ctypes.WinDLL("psapi")
gdi = ctypes.WinDLL("gdi32")

KEYS = {"Home": 0x1B, "Discover": 0x44, "Activity": 0x41, "Settings": 0x53, "Enter": 0x0D}


class StartupInfo(ctypes.Structure):
    _fields_ = (
        [("size", w.DWORD), ("a", w.LPWSTR), ("desktop", w.LPWSTR), ("title", w.LPWSTR)]
        + [(f"n{i}", w.DWORD) for i in range(7)]
        + [("flags", w.DWORD), ("show", w.WORD), ("n", w.WORD), ("b", ctypes.c_void_p)]
        + [("stdin", w.HANDLE), ("stdout", w.HANDLE), ("stderr", w.HANDLE)]
    )


class ProcessInfo(ctypes.Structure):
    _fields_ = [("process", w.HANDLE), ("thread", w.HANDLE), ("pid", w.DWORD), ("tid", w.DWORD)]


class Security(ctypes.Structure):
    _fields_ = [("size", w.DWORD), ("descriptor", ctypes.c_void_p), ("inherit", w.BOOL)]


class Memory(ctypes.Structure):
    _fields_ = [("size", w.DWORD), ("faults", w.DWORD)] + [
        (name, ctypes.c_size_t)
        for name in ["peak_ws", "ws", "a", "b", "c", "d", "pagefile", "peak_pagefile", "private"]
    ]


class Point(ctypes.Structure):
    _fields_ = [("x", ctypes.c_long), ("y", ctypes.c_long)]


EachWindow = ctypes.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
user.CreateDesktopW.restype = w.HANDLE
user.CreateDesktopW.argtypes = [w.LPCWSTR, w.LPCWSTR, ctypes.c_void_p, w.DWORD, w.DWORD, ctypes.c_void_p]
user.EnumDesktopWindows.argtypes = [w.HANDLE, EachWindow, w.LPARAM]
user.PostMessageW.argtypes = [w.HWND, w.UINT, w.WPARAM, w.LPARAM]
user.ShowWindowAsync.argtypes = [w.HWND, ctypes.c_int]
user.GetDC.argtypes, user.GetDC.restype = [w.HWND], w.HDC
gdi.CreateCompatibleDC.restype = w.HDC
gdi.CreateCompatibleBitmap.restype = w.HBITMAP
kernel.CreateFileW.restype = w.HANDLE
kernel.OpenProcess.restype = w.HANDLE

DESKTOP = f"torflix-perf-{os.getpid()}"


def private_desktop():
    # Sizes in real pixels, as the app sees them.
    user.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
    desktop = user.CreateDesktopW(DESKTOP, None, None, 0, 0x10000000, None)
    if not desktop:
        sys.exit(f"No desktop of its own: error {ctypes.get_last_error()}")
    return desktop


def spawn(command, printed):
    """Start `command` on the private desktop, printing to a file."""
    environment = dict(os.environ)
    for name in ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"]:
        environment[name] = "http://127.0.0.1:9"
    environment["NO_PROXY"] = ""
    block = "".join(f"{k}={v}\0" for k, v in environment.items() if k) + "\0"
    inherit = Security(ctypes.sizeof(Security), None, True)
    output = kernel.CreateFileW(str(printed), 0x40000000, 3, ctypes.byref(inherit), 2, 0, None)
    start = StartupInfo(size=ctypes.sizeof(StartupInfo), desktop=f"WinSta0\\{DESKTOP}")
    start.flags, start.stdout, start.stderr = 0x100, output, output
    info = ProcessInfo()
    made = kernel.CreateProcessW(
        None, ctypes.create_unicode_buffer(subprocess.list2cmdline(command)), None, None, True,
        0x400 | 0x08000000, ctypes.create_unicode_buffer(block, len(block)), None,
        ctypes.byref(start), ctypes.byref(info),
    )
    kernel.CloseHandle(w.HANDLE(output))
    if not made:
        raise RuntimeError(f"cannot start: error {ctypes.get_last_error()}")
    return info


class App:
    """One run of the program."""

    def __init__(self, desktop, exe, root, *args, front=True):
        self.desktop, self.root = desktop, Path(root)
        # A peer given by hand keeps torrents off the DHT and trackers.
        command = [str(exe), "--data-dir", str(root), "--cache", str(self.root / "media")]
        command += ["--no-tray", "--peer", "127.0.0.1:9", "--profile", "Ada", *args]
        command += [] if front else ["--background"]
        self.printed = self.root / "stdout.txt"
        self.logged = len(self.log())
        self.started, self.wall = time.perf_counter(), time.time()
        self.info = spawn(command, self.printed)
        self.process, self.hwnd = w.HANDLE(self.info.process), None

    def window(self, limit=20):
        """Wait for the window."""
        def look(hwnd, _):
            pid, name = w.DWORD(), ctypes.create_unicode_buffer(64)
            user.GetWindowThreadProcessId(w.HWND(hwnd), ctypes.byref(pid))
            user.GetWindowTextW(w.HWND(hwnd), name, 64)
            if pid.value == self.info.pid and name.value == "Torflix":
                self.hwnd = hwnd
            return True

        while not self.hwnd:
            user.EnumDesktopWindows(self.desktop, EachWindow(look), 0)
            if time.perf_counter() - self.started > limit:
                raise RuntimeError("no window")
            time.sleep(0.002)

    def log(self):
        return "".join(p.read_text(errors="replace") for p in self.root.rglob("torflix.log"))

    def said(self, pattern, limit=20):
        """Wait for a line in this run's log: what it says, and when, in ms
        after the process was started."""
        until = time.perf_counter() + limit
        while time.perf_counter() < until:
            for line in self.log()[self.logged :].splitlines():
                if found := re.search(pattern, line):
                    at = datetime.fromisoformat(line.split(" ")[0].replace("Z", "+00:00"))
                    return int(found[1]), round((at.timestamp() - self.wall) * 1000)
            time.sleep(0.02)
        raise RuntimeError(f"the log never said {pattern!r}")

    def cpu(self):
        """Seconds of processor time so far."""
        times = [w.FILETIME() for _ in range(4)]
        kernel.GetProcessTimes(self.process, *map(ctypes.byref, times))
        return sum(t.dwHighDateTime << 32 | t.dwLowDateTime for t in times[2:]) / 1e7

    def load(self, seconds):
        """Percent of one core over the next seconds."""
        cpu, at = self.cpu(), time.perf_counter()
        time.sleep(seconds)
        return round(100 * (self.cpu() - cpu) / (time.perf_counter() - at), 2)

    def memory(self):
        """Private MB now, and the most the process ever had committed."""
        memory = Memory(size=ctypes.sizeof(Memory))
        psapi.GetProcessMemoryInfo(self.process, ctypes.byref(memory), memory.size)
        return round(memory.private / 1e6), round(memory.peak_pagefile / 1e6)

    def key(self, name):
        code = KEYS[name]
        scan = user.MapVirtualKeyW(code, 0)
        user.PostMessageW(self.hwnd, 0x100, code, 1 | scan << 16)
        user.PostMessageW(self.hwnd, 0x101, code, 1 | scan << 16 | 3 << 30)

    def wheel(self, down, x=600, y=600):
        at = Point(x, y)
        user.ClientToScreen(w.HWND(self.hwnd), ctypes.byref(at))
        turn = (-120 if down else 120) & 0xFFFF
        user.PostMessageW(self.hwnd, 0x20A, turn << 16, (at.y & 0xFFFF) << 16 | at.x & 0xFFFF)

    def hide(self):
        """As closing to the tray does."""
        user.ShowWindowAsync(self.hwnd, 0)

    def shot(self, path):
        from PIL import Image

        size, hwnd = w.RECT(), w.HWND(self.hwnd)
        user.GetClientRect(hwnd, ctypes.byref(size))
        wide, high = size.right, size.bottom
        screen = user.GetDC(hwnd)
        memory = gdi.CreateCompatibleDC(w.HDC(screen))
        bitmap = gdi.CreateCompatibleBitmap(w.HDC(screen), wide, high)
        gdi.SelectObject(w.HDC(memory), w.HBITMAP(bitmap))
        user.PrintWindow(hwnd, w.HDC(memory), 3)
        head = (ctypes.c_ulong * 10)(40, wide, (-high) & 0xFFFFFFFF, 1 | 32 << 16)
        pixels = ctypes.create_string_buffer(wide * high * 4)
        gdi.GetDIBits(w.HDC(memory), w.HBITMAP(bitmap), 0, high, pixels, head, 0)
        Image.frombuffer("RGB", (wide, high), pixels, "raw", "BGRX", 0, 1).save(path)
        gdi.DeleteObject(w.HBITMAP(bitmap))
        gdi.DeleteDC(w.HDC(memory))
        user.ReleaseDC(hwnd, w.HDC(screen))

    def ended(self, seconds):
        return kernel.WaitForSingleObject(self.process, int(seconds * 1000)) == 0

    def close(self, limit=15):
        """Close the window as its button does: ms until it is out of sight,
        and until the process is gone."""
        from_ = time.perf_counter()
        if self.hwnd:
            user.PostMessageW(self.hwnd, 0x10, 0, 0)
            while user.IsWindowVisible(w.HWND(self.hwnd)) and time.perf_counter() - from_ < limit:
                time.sleep(0.002)
        out = round((time.perf_counter() - from_) * 1000)
        if self.hwnd is None or not self.ended(limit):
            self.kill()
            raise RuntimeError(f"it did not quit within {limit} s and was ended")
        gone = round((time.perf_counter() - from_) * 1000)
        return {"window gone (ms)": out, "quit (ms)": gone}

    def kill(self):
        kernel.TerminateProcess(self.process, 9)
        self.ended(5)


def library(data, root, art=True):
    """A copy of the library of `data`, for one program to work on."""
    if art:
        shutil.rmtree(root, ignore_errors=True)
    root.mkdir(parents=True, exist_ok=True)
    for old in root.glob("torflix.db*"):
        old.unlink()
    source = sqlite3.connect(f"file:{Path(data, 'perf.db').as_posix()}?mode=ro", uri=True)
    copy = sqlite3.connect(root / "torflix.db")
    source.backup(copy)
    source.close()
    copy.close()
    if art and Path(data, "artwork").is_dir():
        shutil.copytree(Path(data, "artwork"), root / "cache" / "artwork")
    # A recommendation model and a catalog of series, if there are any.
    if art and Path(data, "recommender.safetensors").is_file():
        shutil.copy2(Path(data, "recommender.safetensors"), root)
    if art and Path(data, "catalog").is_dir():
        shutil.copytree(Path(data, "catalog"), root / "catalog")


# What can be measured. Each takes a program and its folder, and returns
# numbers by name.


def launch(start, options):
    app = start()
    try:
        app.window()
        own, first = app.said(r"First frame after (\d+) ms")
        time.sleep(options.settle)
        cpu, (private, peak) = app.cpu(), app.memory()
        return {
            "first frame, from main (ms)": own,
            "first frame, from the process (ms)": first,
            f"processor time {options.settle:g} s later (ms)": round(cpu * 1000),
            "private (MB)": private,
            "most (MB)": peak,
            **app.close(),
        }
    except RuntimeError:
        app.kill()
        raise


def idle(start, options):
    app, found = start(), {}
    try:
        app.window()
        # What follows a launch is over.
        time.sleep(8)
        for page in ["Home", "Discover", "Activity", "Settings"]:
            app.key("Home")
            time.sleep(0.5)
            if page != "Home":
                app.key(page)
            time.sleep(2)
            if options.shots:
                app.shot(options.out / f"{page.lower()}.png")
            found[f"{page} (% of a core)"] = app.load(5)
        app.key("Home")
        app.hide()
        time.sleep(1)
        found["hidden (% of a core)"] = app.load(8)
        found["private (MB)"], found["most (MB)"] = app.memory()
        return found | app.close()
    except RuntimeError:
        app.kill()
        raise


def scroll(start, _):
    """The app's own measurement moves the shelves and times each frame."""
    app = start("--bench-scroll", "8")
    if not app.ended(40):
        app.kill()
        raise RuntimeError("the measurement did not end")
    printed = app.printed.read_text(errors="replace")
    for line in printed.splitlines():
        # A desktop of its own has no pointer, and the log says so.
        if not re.match(r"\d{4}-", line):
            print("   ", line)
    names = ["p50", "p95", "p99", "max"]
    return {f"frame {n} (ms)": float(m[1]) for n in names if (m := re.search(rf"{n}\D*([\d.]+)", printed))}


def play(start, _):
    """Enter on the first card of Home, which goes on with the video, with
    background work, sync and updates as in ordinary use."""
    app = start()
    try:
        app.window()
        app.said(r"First frame after (\d+) ms")
        time.sleep(3)
        app.key("Enter")
        picture, _ = app.said(r"First picture (\d+) ms after Play")
        uncovered, _ = app.said(r"Picture uncovered (\d+) ms after Play")
        time.sleep(3)
        return {
            "first picture (ms)": picture,
            "uncovered (ms)": uncovered,
            "playing (% of a core)": app.load(6),
            "private (MB)": app.memory()[0],
            **app.close(),
        }
    except RuntimeError:
        app.kill()
        raise


def session(start, options):
    """Pages opened and shelves scrolled over and over, as an evening of
    browsing would: what memory does from the first rounds to the last."""
    app, held = start(), []
    try:
        app.window()
        time.sleep(4)
        for turn in range(options.turns):
            app.key("Home")
            for i in range(24):
                app.wheel(down=(turn + i // 12) % 2 == 0)
                time.sleep(0.03)
            for page in ["Discover", "Activity", "Settings"]:
                app.key(page)
                time.sleep(0.25)
            held.append(app.memory()[0])
        print("    private MB by turn:", held)
        third = max(len(held) // 3, 1)
        app.key("Home")
        time.sleep(5)
        return {
            "private, second third (MB)": round(statistics.median(held[third : 2 * third])),
            "private, last third (MB)": round(statistics.median(held[-third:])),
            "private at rest (MB)": app.memory()[0],
            "at rest (% of a core)": app.load(5),
            **app.close(),
        }
    except RuntimeError:
        app.kill()
        raise


def mpv_alone(options):
    """The time libmpv itself takes to show a file, with the settings Torflix
    gives it and nothing around it: what `play` cannot go below. It runs in a
    process on the private desktop, where its threads can draw."""
    printed = options.out / "mpv.txt"
    command = [sys.executable, __file__, "mpv-here", "--video", str(options.video.resolve())]
    command += ["--libmpv", options.libmpv, "--out", str(options.out)]
    process = w.HANDLE(spawn(command, printed).process)
    if kernel.WaitForSingleObject(process, 30_000):
        kernel.TerminateProcess(process, 9)
        raise RuntimeError("libmpv did not end")
    said = printed.read_text(errors="replace").strip()
    if not said.isdigit():
        raise RuntimeError(f"libmpv showed nothing: {said}")
    return {"libmpv alone, first picture (ms)": int(said)}


def mpv_here(options):
    from ctypes import byref, c_char_p, c_double, c_int, c_void_p

    os.add_dll_directory(options.libmpv)
    mpv = ctypes.CDLL(str(Path(options.libmpv, "libmpv-2.dll")))
    mpv.mpv_create.restype = c_void_p
    mpv.mpv_get_property_string.restype = c_char_p
    mpv.mpv_wait_event.restype = ctypes.POINTER(c_int)
    mpv.mpv_wait_event.argtypes = [c_void_p, c_double]
    user.CreateWindowExW.restype = w.HWND
    # A plain visible window of the app's size, for libmpv to draw into.
    host = user.CreateWindowExW(0, "STATIC", "mpv", 0x90000000, 0, 0, 1280, 860, None, None, None, None)
    began = time.perf_counter()
    handle = c_void_p(mpv.mpv_create())
    settings = {
        "wid": str(host), "config": "no", "load-scripts": "no", "osc": "no", "vo": "gpu-next",
        "gpu-context": "d3d11", "hwdec": "d3d11va", "target-colorspace-hint": "auto", "idle": "yes",
        "volume": "0", "hr-seek": "yes", "start": "1", "sub-auto": "no", "audio-file-auto": "no",
        "input-default-bindings": "no", "gpu-shader-cache-dir": str(options.out / "shaders"),
    }
    for name, value in settings.items():
        if mpv.mpv_set_option_string(handle, name.encode(), value.encode()) < 0:
            sys.exit(f"libmpv refuses {name}={value}")
    mpv.mpv_initialize(handle)
    mpv.mpv_command(handle, (c_char_p * 3)(b"loadfile", str(options.video).encode(), None))
    message, took = w.MSG(), None
    while took is None and time.perf_counter() - began < 20:
        while user.PeekMessageW(byref(message), None, 0, 0, 1):
            user.DispatchMessageW(byref(message))
        # MPV_EVENT_PLAYBACK_RESTART: the first frame is out, if there is
        # something to show it on.
        if mpv.mpv_wait_event(handle, 0.002)[0] == 21:
            took = round((time.perf_counter() - began) * 1000)
    drawn = mpv.mpv_get_property_string(handle, b"vo-configured") == b"yes"
    # Its window belongs to ours, whose messages it waits for as it goes.
    ending = threading.Thread(target=mpv.mpv_terminate_destroy, args=[handle])
    ending.start()
    while ending.is_alive():
        while user.PeekMessageW(byref(message), None, 0, 0, 1):
            user.DispatchMessageW(byref(message))
        time.sleep(0.002)
    print(took if drawn else "no video output")


WHAT = {"launch": launch, "idle": idle, "scroll": scroll, "play": play, "session": session}


def main():
    options = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    options.add_argument("what", choices=[*WHAT, "mpv", "mpv-here"])
    options.add_argument("programs", nargs="*", type=Path, help="torflix-desktop.exe, one or more to compare")
    options.add_argument("--data", type=Path, help="the folder the fixture was written to")
    options.add_argument("--runs", type=int, default=5, help="runs of each program that count")
    options.add_argument("--settle", type=float, default=2.5, help="seconds a launch is watched for")
    options.add_argument("--turns", type=int, default=24, help="rounds of a session")
    options.add_argument("--video", type=Path, help="the file `mpv` shows")
    options.add_argument("--libmpv", default=os.environ.get("MPV_DIR", ""), help="the folder of libmpv-2.dll")
    options.add_argument("--out", type=Path, default=Path(tempfile.gettempdir(), "torflix-perf"))
    options.add_argument("--shots", action="store_true", help="save a picture of each page (idle)")
    options = options.parse_args()
    options.out.mkdir(parents=True, exist_ok=True)
    if options.libmpv:
        os.environ["PATH"] = options.libmpv + os.pathsep + os.environ["PATH"]
    if options.what == "mpv-here":
        user.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
        return mpv_here(options)
    desktop = private_desktop()
    runs = {}
    raw = (options.out / "runs.jsonl").open("a", encoding="utf-8")

    def take(program, measure, counts=True):
        try:
            found = measure()
        except RuntimeError as error:
            found = {"failed": str(error)}
        line = {"at": datetime.now().isoformat("T", "seconds"), "what": options.what, "program": str(program)}
        raw.write(json.dumps({**line, "counts": counts, **found}) + "\n")
        raw.flush()
        if counts:
            runs.setdefault(str(program), []).append(found)

    if options.what == "mpv":
        for i in range(options.runs + 1):
            take("libmpv", lambda: mpv_alone(options), counts=i > 0)
    else:
        if not options.programs or not options.data:
            sys.exit("Give --data and at least one program.")
        measure = WHAT[options.what]
        folders = [options.out / f"library-{i}" for i in range(len(options.programs))]
        for folder in folders:
            library(options.data, folder)
        # The first of each fills the file cache and does not count.
        warm = 1 if options.what in ("launch", "play") else 0
        for turn in range(options.runs + warm):
            for program, folder in zip(options.programs, folders):
                if options.what == "play" and turn:
                    # From the same place each time, not where the last ended.
                    library(options.data, folder, art=False)
                start = lambda *args: App(desktop, program.resolve(), folder, *args)
                take(program, lambda: measure(start, options), counts=turn >= warm)
    raw.close()

    for program, found in runs.items():
        good = [f for f in found if "failed" not in f]
        print(f"\n{program}: {len(good)} of {len(found)} runs")
        for failure in (f["failed"] for f in found if "failed" in f):
            print(f"    FAILED: {failure}")
        for name in good[0] if good else []:
            values = [f[name] for f in good if name in f]
            print(f"    {name:<38} median {statistics.median(values):>8g}   best {min(values):>8g}   worst {max(values):>8g}")
    print(f"\nEvery run: {raw.name}")


if __name__ == "__main__":
    main()
