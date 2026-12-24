# Performance

What Torflix is held to, how it is measured, and what keeps it there. The numbers are from one Windows desktop with a 120 Hz display; only a comparison of two builds on the same computer, taken in turns, says anything.

## Measure it again

**In a test, on Windows and macOS.** It fills a database with 2,000 films and 300 series of 60 episodes, a third of them followed, and times what is read and drawn. Nothing opens.

```powershell
cargo test --release --locked -p torflix-desktop perf:: -- --ignored --nocapture --test-threads 1
```

"Read" lines are one transaction each, as the store runs them. "Frame" lines are the interface's part of a frame: building, layout and paint commands, without the graphics card. A frame at 120 Hz has 8.3 ms for all of it. `more_series_than_are_kept` reads Home with 500 and with 1,500 series begun, on either side of what the store keeps in memory.

**In the app, on Windows.** `tools/perf/perf.py` runs the program on a Windows desktop of its own: nothing shows, takes the focus or reaches the desktop in use. It works on a copy of the library and a dead proxy keeps it off the network. First keep the library of that test, its posters and a video that is first in Continue Watching:

```powershell
ffmpeg -f lavfi -i testsrc2=s=1920x1080:r=24 -f lavfi -i sine=440 -t 120 -c:v libx264 -g 48 -pix_fmt yuv420p -c:a aac C:/perf/film.mkv
$env:TORFLIX_PERF_DATA = "C:/perf"; $env:TORFLIX_PERF_VIDEO = "C:/perf/film.mkv"
cargo test --release --locked -p torflix-desktop perf::a_large_library -- --ignored --nocapture
```

Then, with `MPV_DIR` set to the folder of `libmpv-2.dll`:

```powershell
python tools/perf/perf.py launch --data C:/perf --runs 10 old.exe new.exe
python tools/perf/perf.py play --data C:/perf new.exe
python tools/perf/perf.py mpv --video C:/perf/film.mkv
python tools/perf/perf.py scroll --data C:/perf --runs 3 new.exe
python tools/perf/perf.py idle --data C:/perf --runs 1 new.exe
python tools/perf/perf.py session --data C:/perf --runs 1 new.exe
```

Several programs take turns, so that whatever else the computer does falls on each alike. The first launch of each fills the file cache and does not count. Every run is a line of JSON in `%TEMP%\torflix-perf\runs.jsonl`, those that failed too; a program that has to be ended counts as failed.

**On macOS** the log has the same lines, and Instruments or `ps -o %cpu,rss` the rest.

What the numbers mean:

| Number | From | To |
| --- | --- | --- |
| First frame, from the process | the process is created | the frame after the first one begins, so at most one frame after the first was presented |
| First frame, from main | `main` begins; the log's `First frame after` | the same |
| First picture | Play or Enter; the log's `First picture` | the interface hears from libmpv that the picture is out |
| Uncovered | the same; the log's `Picture uncovered` | the frame after the first one without the opening card |
| libmpv alone | a libmpv handle is made | its first picture, with the settings Torflix gives it, in a process that has drawn nothing yet. What is left between it and `play` is Torflix's own; `play` can come out ahead, since the app's graphics driver is loaded by then |
| % of a core | processor time of the whole process | over the time that passed; 100 is one core |
| Private, most | memory only the process has | the most it ever had committed |
| Window gone, quit | the window is closed as its button does | it is out of sight; the process is gone |

A quit now and then takes several seconds although the log says `Closed cleanly` within ten milliseconds. The process has left Torflix's code by then and Windows is ending it; it came in clusters, to every build alike. The window is gone and the data folder unlocked meanwhile, so Torflix can be started again.

## What keeps it there

**Launch.** Home is read on the database's thread while the graphics start. What runs in the background, sync and updates begin with the window. Suggestions are not made again: `pick_rounds` holds what the shelves were last made from, and a start with nothing new leaves the recommendation model and the catalog of series, which are 260 MB, on the disk. Once a day, and after anything they are made from changed, they are read, each table straight to where it stays.

**Reading.** The store keeps every statement it prepared, the titles it read (up to 50,000 rows, some 12 MB; what does not fit is read each time), and the last history until something is written. A query about one series must not go through the whole history: `EXPLAIN QUERY PLAN` is checked by a test for those where SQLite once chose to.

**Reacting.** News from the background is shown at once, and what follows within 400 ms together. One reading of Home, and one of Activity, runs at a time, with one more after it if it was asked for meanwhile. Home is laid out again only if its digest changed. The cache folder is measured at most every five seconds, and only for Activity.

**Drawing.** Cards of shelves, and rows of Activity, more than half a view away are not made: their place is kept, and rows keep their name for screen readers. Nothing is read from the database, the disk or the credential store while drawing. At most 160 decoded posters stay in memory.

**Playing.** A file on the disk does not wait for a transfer to stop. libmpv compiles its shaders for each film unless it has a folder to keep them in: `shaders` in the cache folder is that, and Torflix keeps it under 48 MiB. The player looks every 20 ms for the picture until it is out, and twice a second from then on.

**At rest** Torflix does nothing on any page. What a visible window still costs is GPUI's loop, which looks at each window once a frame of the display.

## Release settings

The release profile is Cargo's own. Thin link-time optimization was measured against it on a 24-thread computer:

| | Cargo's default | `lto = "thin"` |
| --- | --- | --- |
| First frame, from the process (median of 8) | 202 ms | 207 ms |
| Processor time 2.5 s later | 672 ms | 711 ms |
| Read: Home, after a change | 24.7 ms | 24.5 ms |
| Frame: Home | 0.80 ms | 0.79 ms |
| Program | 45.9 MB | 46.5 MB |
| Build of everything / of the app's crate | 229 s / 46 s | 241 s / 108 s |

It buys nothing that can be told from chance, for a build that takes longer. With `codegen-units = 1` as well, rustc 1.100.1 crashed (0xc0000409) on the app's own crate, so that was not measured.
