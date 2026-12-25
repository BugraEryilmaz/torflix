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
import contextlib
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

KEYS = {
    "Home": 0x1B, "Discover": 0x44, "Activity": 0x41, "Settings": 0x53, "Downloads": 0x47,
    "Title": 0x54, "Enter": 0x0D, "First": 0x24, "Right": 0x27, "Stop": 0x51,
}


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


class Thread(ctypes.Structure):
    _fields_ = [
        ("size", w.DWORD), ("usage", w.DWORD), ("tid", w.DWORD), ("pid", w.DWORD),
        ("base", ctypes.c_long), ("delta", ctypes.c_long), ("flags", w.DWORD),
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
kernel.OpenThread.restype = w.HANDLE
kernel.CreateToolhelp32Snapshot.restype = w.HANDLE
kernel.GetCurrentThread.restype = w.HANDLE
kernel.QueryThreadCycleTime.argtypes = [w.HANDLE, ctypes.POINTER(ctypes.c_uint64)]
kernel.QueryProcessCycleTime.argtypes = [w.HANDLE, ctypes.POINTER(ctypes.c_uint64)]

DESKTOP = f"torflix-perf-{os.getpid()}"


def private_desktop():
    # Sizes in real pixels, as the app sees them.
    user.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
    desktop = user.CreateDesktopW(DESKTOP, None, None, 0, 0x10000000, None)
    if not desktop:
        sys.exit(f"No desktop of its own: error {ctypes.get_last_error()}")
    return desktop


def spawn(command, printed):
    """Start `command` on the private desktop, printing to a file. Its priority
    is below normal: whoever uses the computer meanwhile goes first."""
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
        0x400 | 0x08000000 | 0x4000, ctypes.create_unicode_buffer(block, len(block)), None,
        ctypes.byref(start), ctypes.byref(info),
    )
    kernel.CloseHandle(w.HANDLE(output))
    if not made:
        raise RuntimeError(f"cannot start: error {ctypes.get_last_error()}")
    in_front(w.HANDLE(info.process))
    return info


def in_front(process):
    """Windows keeps a program that shows nothing on the desktop in use to
    the slow cores of a processor that has two kinds. In use Torflix is in
    front and gets the fast ones, so this one does too."""
    # PROCESS_POWER_THROTTLING_STATE: version 1, execution speed, not limited.
    state = (w.ULONG * 3)(1, 1, 0)
    if not kernel.SetProcessInformation(process, 4, ctypes.byref(state), ctypes.sizeof(state)):
        print(f"    still on the slow cores: error {ctypes.get_last_error()}")


def seconds(times):
    return sum(t.dwHighDateTime << 32 | t.dwLowDateTime for t in times) / 1e7


def cycles_a_second():
    """What the counters below count in a second: they go with the processor's
    time stamp, whichever core a thread is on. The times Windows keeps are
    sampled 64 times a second, which a thread that wakes with every frame of
    the display slips through or is caught by each time."""
    now, most = ctypes.c_uint64(), 0
    for _ in range(40):
        kernel.QueryThreadCycleTime(kernel.GetCurrentThread(), ctypes.byref(now))
        first, began = now.value, time.perf_counter()
        while (took := time.perf_counter() - began) < 0.001:
            pass
        kernel.QueryThreadCycleTime(kernel.GetCurrentThread(), ctypes.byref(now))
        # Less where something else had the core for a part of it.
        most = max(most, (now.value - first) / took)
    return most


def computer():
    """Seconds of processor time all programs took so far, and all there was."""
    idle, kernels, users = w.FILETIME(), w.FILETIME(), w.FILETIME()
    kernel.GetSystemTimes(ctypes.byref(idle), ctypes.byref(kernels), ctypes.byref(users))
    # The kernel's time has the idle time in it.
    whole = seconds([kernels, users])
    return whole - seconds([idle]), whole


def driver():
    """How long the graphics driver takes to make a device, in ms. Programs that
    start and end beside this one can hold it for seconds, and with it
    everything that draws."""
    device, context, began = ctypes.c_void_p(), ctypes.c_void_p(), time.perf_counter()
    made = ctypes.WinDLL("d3d11").D3D11CreateDevice(
        None, 1, None, 0x20, None, 0, 7, ctypes.byref(device), None, ctypes.byref(context)
    )
    for thing in (context, device) if made == 0 else ():
        table = ctypes.cast(thing, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p)))[0]
        ctypes.WINFUNCTYPE(ctypes.c_ulong, ctypes.c_void_p)(table[2])(thing)
    return round((time.perf_counter() - began) * 1000)


RATE = cycles_a_second()


class App:
    """One run of the program."""

    def __init__(self, desktop, exe, root, *args, front=True, peer="127.0.0.1:9", media="media"):
        self.desktop, self.root = desktop, Path(root)
        # A peer given by hand keeps torrents off the DHT and trackers.
        command = [str(exe), "--data-dir", str(root), "--cache", str(self.root / media)]
        command += ["--no-tray", "--peer", peer, "--profile", "Ada", *args]
        command += [] if front else ["--background"]
        self.printed = self.root / "stdout.txt"
        self.logged = len(self.log())
        self.started, self.wall = time.perf_counter(), time.time()
        self.info = spawn(command, self.printed)
        self.process, self.hwnd = w.HANDLE(self.info.process), None

    def __enter__(self):
        return self

    def __exit__(self, *_):
        if not self.ended(0):
            self.kill()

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

    def said(self, pattern, limit=20, nth=0):
        """Wait for the nth line like that in this run's log: what it says,
        and when, in ms after the process was started."""
        until = time.perf_counter() + limit
        while time.perf_counter() < until:
            lines = self.log()[self.logged :].splitlines()
            for line in [line for line in lines if re.search(pattern, line)][nth:]:
                if found := re.search(pattern, line):
                    at = datetime.fromisoformat(line.split(" ")[0].replace("Z", "+00:00"))
                    return int(found[1]), round((at.timestamp() - self.wall) * 1000)
            time.sleep(0.02)
        raise RuntimeError(f"the log never said {pattern!r}")

    def cpu(self):
        """Seconds of processor time so far."""
        cycles = ctypes.c_uint64()
        kernel.QueryProcessCycleTime(self.process, ctypes.byref(cycles))
        return cycles.value / RATE

    def threads(self):
        """The processor time of each thread so far, with its name."""
        snapshot = w.HANDLE(kernel.CreateToolhelp32Snapshot(4, 0))
        entry, found = Thread(size=ctypes.sizeof(Thread)), {}
        more = kernel.Thread32First(snapshot, ctypes.byref(entry))
        while more:
            if entry.pid == self.info.pid:
                thread = w.HANDLE(kernel.OpenThread(0x0840, False, entry.tid))
                cycles, name = ctypes.c_uint64(), ctypes.c_wchar_p()
                kernel.QueryThreadCycleTime(thread, ctypes.byref(cycles))
                kernel.GetThreadDescription(thread, ctypes.byref(name))
                window = entry.tid == user.GetWindowThreadProcessId(w.HWND(self.hwnd), None)
                found[entry.tid] = ("window" if window else name.value or "unnamed", cycles.value / RATE)
                kernel.CloseHandle(thread)
            more = kernel.Thread32Next(snapshot, ctypes.byref(entry))
        kernel.CloseHandle(snapshot)
        return found

    def load(self, what, length):
        """Percent of one core over the next seconds, and which threads took it."""
        before, cpu, at = self.threads(), self.cpu(), time.perf_counter()
        time.sleep(length)
        took, whole = time.perf_counter() - at, self.cpu() - cpu
        by, ended = {}, whole
        for tid, (name, now) in self.threads().items():
            spent = now - before.get(tid, ("", 0))[1]
            by[name] = by.get(name, 0) + spent
            ended -= spent
        by["ended since"] = ended
        most = sorted(((100 * spent / took, name) for name, spent in by.items()), reverse=True)
        said = ", ".join(f"{name} {percent:.2f}" for percent, name in most[:6] if percent >= 0.05)
        return {f"{what} (% of a core)": round(100 * whole / took, 2), f"{what}, by thread": said}

    def memory(self):
        """Private MB now, and the most the process ever had committed."""
        memory = Memory(size=ctypes.sizeof(Memory))
        psapi.GetProcessMemoryInfo(self.process, ctypes.byref(memory), memory.size)
        return round(memory.private / 1e6), round(memory.peak_pagefile / 1e6)

    def key(self, name):
        code = KEYS.get(name) or ord(name)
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

    def left(self, seconds):
        """Wait until the program has ended itself. Windows may take seconds
        more to clear the process away, in which nothing of it runs."""
        until, code = time.perf_counter() + seconds, w.DWORD(259)
        while time.perf_counter() < until:
            kernel.GetExitCodeProcess(self.process, ctypes.byref(code))
            if code.value != 259:  # STILL_ACTIVE
                return True
            time.sleep(0.002)
        return False

    def close(self, limit=60):
        """Close the window as its button does: ms until it is out of sight,
        until the program has ended, and until Windows has cleared it away."""
        from_ = time.perf_counter()
        took = lambda: round((time.perf_counter() - from_) * 1000)
        if self.hwnd:
            user.PostMessageW(self.hwnd, 0x10, 0, 0)
            while user.IsWindowVisible(w.HWND(self.hwnd)) and took() < limit * 1000:
                time.sleep(0.002)
        out = took()
        if self.hwnd is None or not self.left(limit):
            self.kill()
            raise RuntimeError(f"it did not quit within {limit} s and was ended")
        quit = took()
        self.ended(limit)
        return {"window gone (ms)": out, "quit (ms)": quit, "cleared away by Windows (ms)": took()}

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


# What can be measured. Each takes a way to start a program, and returns
# numbers by name.


def launch(start, options):
    with start() as app:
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


def idle(start, options):
    """Each page left alone, and the window hidden."""
    found = {}
    with start() as app:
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
            found |= app.load(page, 30)
        app.key("Home")
        app.hide()
        time.sleep(1)
        found |= app.load("hidden", 30)
        found["private (MB)"], found["most (MB)"] = app.memory()
        return found | app.close()


def own(start, of, seconds, limit):
    """Let the app measure itself, and take what it prints."""
    with start("--bench-scroll", str(seconds), "--bench-of", of) as app:
        if not app.left(limit):
            raise RuntimeError(f"the measurement of {of} did not end")
        lines = app.printed.read_text(errors="replace").splitlines()
    # A desktop of its own has no pointer, and the log says so.
    lines = [line for line in lines if not re.match(r"\d{4}-", line)]
    print("   ", "\n    ".join(lines))
    return lines


def scroll(start, _):
    """A shelf sideways, Home and Activity up and down, and one page after
    the other: how evenly frames come."""
    found = {}
    names = {
        "First frame of a page": "page asked for to its first frame",
        "A page with what was read for it": "page asked for to it being read",
    }
    for of in ["shelf", "home", "activity", "activity-tab", "pages"]:
        for line in own(start, of, 8, 40):
            if timed := re.match(rf"(Frame interval|{'|'.join(names)}): (.*)", line):
                name = names.get(timed[1], f"{of}, frame")
                for quantile, ms in re.findall(r"(p50|p95|p99|max) ([\d.]+) ms", timed[2]):
                    found[f"{name} {quantile} (ms)"] = float(ms)
    return found


def redraws(start, _):
    """How often each page is drawn while nothing happens."""
    lines = own(start, "idle", 15, 150)
    return {f"{m[1]} drawn in 15 s": int(m[2]) for line in lines if (m := re.match(r"(\w+): drawn (\d+)", line))}


def empty(start, _):
    """What a window costs with nothing in it: give this the example
    `empty_window` instead of Torflix."""
    with start() as app:
        app.window()
        time.sleep(5)
        found = app.load("empty", 30)
        app.hide()
        time.sleep(1)
        found |= app.load("empty and hidden", 30)
        found["private (MB)"], found["most (MB)"] = app.memory()
        return found | app.close()


def play(start, options):
    """Enter on the first card of Home, or with --films on the last of so many,
    which goes on with the video, with background work, sync and updates as in
    ordinary use. With --seed that can be one that comes from a seeder."""
    if options.cold:
        for folder in options.out.glob("library-*/cache/shaders"):
            shutil.rmtree(folder)
    address = f"127.0.0.1:{options.port}"
    with seeding(options, address), start(peer=address) as app:
        app.window()
        app.said(r"First frame after (\d+) ms")
        time.sleep(3)
        app.key("First")
        for _ in range(options.films - 1):
            app.key("Right")
        app.key("Enter")
        picture, _ = app.said(r"First picture (\d+) ms after Play")
        uncovered, _ = app.said(r"Picture uncovered (\d+) ms after Play")
        # What the background looks up after a start is over by then.
        time.sleep(12)
        return {
            "first picture (ms)": picture,
            "uncovered (ms)": uncovered,
            **app.load("playing", 10),
            "private (MB)": app.memory()[0],
            **app.close(),
        }


def drops(start, options):
    """Frames of --video that were not shown in time, over 20 s."""
    with start("--play", str(options.video.resolve())) as app:
        app.window()
        app.said(r"First picture (\d+) ms after Play")
        time.sleep(2)
        load = app.load("playing", 20)
        # The probe prints what libmpv counts twice a second.
        counts = re.findall(r"Drops (\d+) VO\s+·\s+(\d+) decoder", app.printed.read_text("utf-8", "replace"))
        if not counts:
            raise RuntimeError("libmpv counted nothing")
        return {
            "not shown in time": int(counts[-1][0]),
            "left out by the decoder": int(counts[-1][1]),
            **load,
            **app.close(),
        }


def quitting(start, options):
    """Quit while an episode is being fetched from a seeder on this computer,
    and start again at once."""
    # Nothing of an earlier run is there to be found again.
    media = f"media-{time.time_ns()}"
    address = f"127.0.0.1:{options.port}"
    with seeding(options, address):
        with start(peer=address, media=media) as app:
            app.window()
            app.said(r"Preparing (\d+) MB", 60)
            before = 0
            while (now := folder_size(app.root / media)) < 20e6 or now == before:
                before = now
                time.sleep(0.5)
                if time.perf_counter() - app.started > 90:
                    raise RuntimeError("nothing arrives")
            user.PostMessageW(app.hwnd, 0x10, 0, 0)
            from_ = time.perf_counter()
            with start(peer=address, media=media) as again:
                if not app.left(60):
                    raise RuntimeError("it did not quit within 60 s")
                gone = round((time.perf_counter() - from_) * 1000)
                again.window(60)
                _, shown = again.said(r"First frame after (\d+) ms", 60)
                again.close()
    shutil.rmtree(options.out / "library-0" / media, ignore_errors=True)
    return {"quit with a transfer running (ms)": gone, "started again meanwhile, first frame (ms)": shown}


@contextlib.contextmanager
def seeding(options, address):
    """A seeder of --video at `address`, if --seed names the program."""
    if not options.seed:
        yield
        return
    seeder = subprocess.Popen(
        [options.seed.resolve(), options.video.resolve(), "--listen", address, "--rate", "200"],
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, creationflags=0x08000000 | 0x4000, text=True,
    )
    try:
        # It checks the file first.
        if "Seeding" not in (said := seeder.stdout.readline()):
            raise RuntimeError(f"the seeder says {said!r}")
        yield
    finally:
        seeder.kill()


def folder_size(folder):
    total = 0
    for file in folder.rglob("*") if folder.is_dir() else []:
        try:
            total += allocated(file)
        except OSError:
            pass
    return total


def allocated(file):
    """Bytes on the disk: the files of a torrent are as long as they will be
    from the start, and empty."""
    high = w.DWORD()
    kernel.GetCompressedFileSizeW.restype = w.DWORD
    low = kernel.GetCompressedFileSizeW(str(file), ctypes.byref(high))
    return high.value << 32 | low


def session(start, options):
    """An evening of use, over and over for --minutes: Home scrolled, pages
    and title pages opened, titles searched for, and the first --films cards
    of Continue Watching played in turn. With --seed, one of them can come
    from a seeder on this computer as it plays."""
    held, films = [], 0
    address = f"127.0.0.1:{options.port}"
    with seeding(options, address), start(peer=address) as app:
        app.window()
        time.sleep(4)
        until = time.perf_counter() + options.minutes * 60
        while time.perf_counter() < until:
            turn = len(held)
            app.key("Home")
            for i in range(24):
                app.wheel(down=(turn + i // 12) % 2 == 0)
                time.sleep(0.03)
            for page in ["Activity", "Settings", "Downloads"]:
                app.key(page)
                time.sleep(0.25)
                app.key("Home")
            # Along a shelf, to the page of a title on it.
            for _ in range(1 + turn % 9):
                app.key("Right")
            app.key("Title")
            time.sleep(0.6)
            app.key("Home")
            app.key("Discover")
            for letter in ("ABCDEFGHIJKL"[turn % 12], "O", "N"):
                app.key(letter)
            time.sleep(0.6)
            app.key("Home")
            if turn % 8 == 0:
                time.sleep(0.3)
                app.key("First")
                # The one played last is first: the last of them is the one
                # not played for longest.
                for _ in range(options.films - 1):
                    app.key("Right")
                app.key("Enter")
                app.said(r"First picture (\d+) ms after Play", nth=films)
                films += 1
                time.sleep(5)
                app.key("Stop")
                time.sleep(1.5)
            held.append(app.memory()[0])
        step = max(len(held) // 30, 1)
        print(f"    {len(held)} turns, {films} plays; private MB, every {step}:", held[::step])
        third = max(len(held) // 3, 1)
        app.key("Home")
        time.sleep(5)
        return {
            "turns": len(held),
            "plays": films,
            "private, second third (MB)": round(statistics.median(held[third : 2 * third])),
            "private, last third (MB)": round(statistics.median(held[-third:])),
            "private at rest (MB)": app.memory()[0],
            **app.load("at rest", 15),
            **app.close(),
        }


def mpv_alone(options):
    """The time libmpv itself takes to show a file, with the settings Torflix
    gives it and nothing around it. It runs in a process on the private
    desktop, where its threads can draw."""
    printed = options.out / "mpv.txt"
    if options.cold:
        shutil.rmtree(options.out / "shaders", ignore_errors=True)
    command = [sys.executable, __file__, "mpv-here", "--video", str(options.video.resolve())]
    command += ["--libmpv", options.libmpv, "--out", str(options.out)]
    process = w.HANDLE(spawn(command, printed).process)
    if kernel.WaitForSingleObject(process, 60_000):
        kernel.TerminateProcess(process, 9)
        raise RuntimeError("libmpv did not end")
    said = printed.read_text(errors="replace").split()
    if len(said) != 2 or not all(ms.isdigit() for ms in said):
        raise RuntimeError(f"libmpv showed nothing: {' '.join(said)}")
    return {
        "libmpv in a new process, first picture (ms)": int(said[0]),
        "libmpv once more in it, first picture (ms)": int(said[1]),
    }


def mpv_here(options):
    from ctypes import c_char_p, c_double, c_int, c_void_p

    os.add_dll_directory(options.libmpv)
    mpv = ctypes.CDLL(str(Path(options.libmpv, "libmpv-2.dll")))
    mpv.mpv_create.restype = c_void_p
    mpv.mpv_get_property_string.restype = c_char_p
    mpv.mpv_wait_event.restype = ctypes.POINTER(c_int)
    mpv.mpv_wait_event.argtypes = [c_void_p, c_double]
    user.CreateWindowExW.restype = w.HWND
    # The app's process has drawn long before anything plays, so the second
    # is what to hold it against.
    for _ in range(2):
        print(mpv_shows(mpv, options), flush=True)


def mpv_shows(mpv, options):
    from ctypes import byref, c_char_p, c_void_p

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
    user.DestroyWindow(w.HWND(host))
    return took if drawn else "no video output"


WHAT = {
    "launch": launch, "idle": idle, "empty": empty, "redraws": redraws, "scroll": scroll, "play": play,
    "drops": drops, "quit": quitting, "session": session,
}


def main():
    options = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    options.add_argument("what", choices=[*WHAT, "mpv", "mpv-here"])
    options.add_argument("programs", nargs="*", type=Path, help="torflix-desktop.exe, one or more to compare")
    options.add_argument("--data", type=Path, help="the folder the fixture was written to")
    options.add_argument("--runs", type=int, default=5, help="runs of each program that count")
    options.add_argument("--settle", type=float, default=2.5, help="seconds a launch is watched for")
    options.add_argument("--minutes", type=float, default=2, help="how long a session goes on")
    options.add_argument("--films", type=int, default=1, help="how many cards a session plays in turn, or which one `play` does")
    options.add_argument("--cold", action="store_true", help="play as after an install: no shaders kept")
    options.add_argument("--video", type=Path, help="the file `mpv` and `drops` show, and a seeder has")
    options.add_argument("--seed", type=Path, help="torflix-seed.exe, for `quit`, `play` and `session`")
    options.add_argument("--port", type=int, default=6991, help="where it listens")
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
    runs, warmed = {}, {}
    raw = (options.out / "runs.jsonl").open("a", encoding="utf-8")

    def take(program, measure, counts=True):
        answered, (busy, whole) = driver(), computer()
        try:
            found = measure()
        except RuntimeError as error:
            found = {"failed": str(error)}
        line = {"at": datetime.now().isoformat("T", "seconds"), "what": options.what, "program": str(program)}
        # What it ran beside, which a long time may be due to.
        busy, whole = (now - then for now, then in zip(computer(), (busy, whole)))
        found["beside"] = (
            f"all programs took {100 * busy / whole:.0f} % of the computer, and the graphics driver "
            f"answered in {answered} ms before and {driver()} ms after"
        )
        raw.write(json.dumps({**line, "counts": counts, **found}) + "\n")
        raw.flush()
        (runs if counts else warmed).setdefault(str(program), []).append(found)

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
                if options.what in ("play", "drops", "quit") and turn:
                    # From the same place each time, not where the last ended.
                    library(options.data, folder, art=False)
                start = lambda *args, **more: App(desktop, program.resolve(), folder, *args, **more)
                take(program, lambda: measure(start, options), counts=turn >= warm)
    raw.close()

    for program, found in runs.items():
        good = [f for f in found if "failed" not in f]
        print(f"\n{program}: {len(good)} of {len(found)} runs")
        for failure in (f["failed"] for f in found if "failed" in f):
            print(f"    FAILED: {failure}")
        for name in good[0] if good else []:
            if name == "beside" or name.endswith("by thread"):
                continue
            values = [f[name] for f in good if name in f]
            first = [f[name] for f in warmed.get(program, []) if name in f]
            before = f"   first of all {first[0]:>8g}" if first else ""
            middle = statistics.median(values)
            print(f"    {name:<38} median {middle:>8g}   best {min(values):>8g}   worst {max(values):>8g}{before}")
            # One that is far from the others is said to be, with what may
            # explain it.
            least = 5 if "%" in name else 100
            for f in good:
                if f.get(name, middle) > max(3 * middle, middle + least):
                    where = f.get(name.replace(" (% of a core)", ", by thread"), "") if "%" in name else ""
                    print(f"        {f[name]:g} is far from the rest: {f['beside']}{'; ' + where if where else ''}")
    print(f"\nEvery run: {raw.name}")


if __name__ == "__main__":
    main()
