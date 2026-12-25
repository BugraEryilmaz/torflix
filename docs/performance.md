# Performance

What Torflix is held to, how it is measured, and what keeps it there. The numbers are from one Windows desktop with a 120 Hz display; only a comparison of two builds on the same computer, taken in turns, says anything.

## Measure it again

**In a test, on Windows and macOS.** It fills a database with 2,000 films and 300 series of 60 episodes, a third of them followed, and times what is read and drawn. Nothing opens.

```powershell
cargo test --release --locked -p torflix-desktop perf:: -- --ignored --nocapture --test-threads 1
```

"Read" lines are one transaction each, as the store runs them. "Frame" lines are the interface's part of a frame: building, layout and paint commands, without the graphics card. A frame at 120 Hz has 8.3 ms for all of it. `full_pages` draws the pages at their fullest: 300 downloads, 200 notifications, 400 results, a season of 1,000 episodes, 200 sources. `more_series_than_are_kept` reads Home with 500, 1,500, 2,500 and 3,500 series begun; the store keeps 657 of them in memory, and between the others it says what each further one costs, by the quickest reading of each.

**In the app, on Windows.** `tools/perf/perf.py` runs the program on a Windows desktop of its own: nothing shows, takes the focus or reaches the desktop in use. It works on a copy of the library and a dead proxy keeps it off the network. Windows keeps programs that show nothing on the desktop in use to the slow cores of a processor that has two kinds, which doubles most times; Torflix in use is in front, so the tool asks for the fast ones, as the test does. The programs run at a priority below normal, so that whoever uses the computer goes first. First keep the library of that test, its posters and a video that is first in Continue Watching:

```powershell
ffmpeg -f lavfi -i testsrc2=s=1920x1080:r=24 -f lavfi -i sine=440 -t 120 -c:v libx264 -g 48 -pix_fmt yuv420p -c:a aac C:/perf/film.mkv
$env:TORFLIX_PERF_DATA = "C:/perf"; $env:TORFLIX_PERF_VIDEO = "C:/perf/film.mkv"    # or several, with ; between them
cargo test --release --locked -p torflix-desktop perf::a_large_library -- --ignored --nocapture
```

Then, with `MPV_DIR` set to the folder of `libmpv-2.dll`:

```powershell
python tools/perf/perf.py launch --data C:/perf --runs 10 old.exe new.exe
python tools/perf/perf.py play --data C:/perf new.exe            # --cold: as after an install
python tools/perf/perf.py mpv --video C:/perf/film.mkv
python tools/perf/perf.py scroll --data C:/perf --runs 3 new.exe
python tools/perf/perf.py idle --data C:/perf --runs 3 new.exe
python tools/perf/perf.py empty --data C:/perf --runs 3 target/release/examples/empty_window.exe
python tools/perf/perf.py redraws --data C:/perf --runs 1 new.exe
python tools/perf/perf.py session --data C:/perf --runs 1 --minutes 30 --films 3 new.exe
python tools/perf/perf.py drops --data C:/perf --runs 1 --video C:/perf/uhd-hdr.mkv new.exe
```

`empty` runs the example `empty_window` (`cargo build --release --locked -p torflix-desktop --example empty_window`): what is left of `idle` beyond it is Torflix's. Build the program by itself: made together with an example it takes in what tests need of GPUI. `session` plays the first `--films` cards of Continue Watching in turn, and `play --films 3` the third of them; with `--seed` and `--video` as for `quit` below, one of them comes from a seeder. A session plays each film for five seconds every one and a half minutes or so and goes on where it was, so each has to last a few minutes.

`launch` with `recommender.safetensors` and `catalog` copied into the folder measures a start with the recommendation model. The first of each program makes the day's suggestions and reads it; the others do not.

Quitting while something is fetched needs a seeder on this computer. `torflix-seed` writes `<video>.torrent` beside a video as it starts, and the fixture takes that as the next episode of a followed series:

```powershell
cargo build --release --locked -p torflix-torrent --bin torflix-seed
./target/release/torflix-seed.exe C:/perf/Arriving.S01E02.1080p.WEB.mkv    # stop it once it says Seeding
$env:TORFLIX_PERF_TORRENT = "C:/perf/Arriving.S01E02.1080p.WEB.mkv.torrent"
cargo test --release --locked -p torflix-desktop perf::a_large_library -- --ignored    # into an empty folder
python tools/perf/perf.py quit --data C:/perf --seed target/release/torflix-seed.exe --video C:/perf/Arriving.S01E02.1080p.WEB.mkv new.exe
```

Several programs take turns, so that whatever else the computer does falls on each alike. The first launch and the first film of each fill the file cache; they do not count and are printed beside the others as "first of all". Every run is a line of JSON in `%TEMP%\torflix-perf\runs.jsonl`, those that failed too; a program that has to be ended counts as failed. Each line says what the run ran beside: how much of the computer all programs took, and how long the graphics driver takes to make a device, before and after. One that is far from the others of its kind is pointed out with that. Processor time is counted in cycles and comes by thread. The clock Windows keeps for it is sampled 64 times a second, and threads that wake with the display's frames are caught by it each time or never: by it the same film took anything from 1 to 24 % of a core, and by cycles 5.7 in every five seconds.

**On macOS** the log has the same lines, and Instruments or `ps -o %cpu,rss` the rest. There a window that is hidden, covered or on a dark display draws no frames, and the lines come once it does.

What the numbers mean:

| Number | From | To |
| --- | --- | --- |
| First frame, from the process | the process is created | the frame after the first one begins, so at most one frame after the first was presented |
| First frame, from main | `main` begins; the log's `First frame after` | the same |
| First picture | Play or Enter; the log's `First picture` | the interface hears from libmpv that the picture is out |
| Uncovered | the same; the log's `Picture uncovered` | the frame after the first one without the opening card |
| libmpv, first picture | a libmpv handle is made with the settings Torflix gives it | its first picture: in a process that has drawn nothing yet, and once more in the same one. The second is what to hold `play` against, since the app has drawn long before |
| Frame, sideways or up and down | a frame begins | the next one does, while `--bench-of` moves something in each |
| Page asked for to its first frame | the page is asked for, before anything of it is made | the frame after its first one begins |
| Page asked for to it being read | the same | the first frame built with nothing left to read for it |
| Drawn in 15 s | nothing happens | times Torflix built its window |
| Quit with a transfer | the window is closed while an episode arrives | the process is gone |
| Started again meanwhile | the second process is created | its first frame, for which it waits until the first has quit |
| % of a core | processor time of the whole process | over the time that passed; 100 is one core |
| Private, most | memory only the process has | the most it ever had committed |
| Window gone, quit | the window is closed as its button does | it is out of sight; the program has ended and its exit code is set |
| Cleared away | the same | Windows has taken the process down |

Windows now and then takes seconds, once a minute, to clear a process away that has ended. It came in clusters, to every build alike: nothing of Torflix runs in it, one thread is left and uses no processor time. The window is gone and the data folder unlocked by then, so Torflix can be started again.

Other programs that start or end can also hold the graphics driver, and with it every program that draws: once, while a browser was started over and over beside it, a bare Direct3D device took 5 s to make with no Torflix running, and a launch 50 s. A frame of 100 ms or more beside an ordinary "Element build", or a first picture of seconds, is that until it comes back without them. Run it again.

## Where it stands

On 25 December 2026, below normal priority and in turns with 0.7.1 on the same computer. The library is the large one above; with 40 films and 12 series the first frame takes 209 ms, and took 220.

| | 0.7.1 | Now |
| --- | --- | --- |
| First frame, from the process | 285 ms | 218 ms |
| Processor time 2.5 s later | 1,223 ms | 726 ms |
| The same 8 s later, with the recommendation model | 2,910 ms | 936 ms |
| Most memory at that launch | 616 MB | 234 MB, and 515 MB for the first one of a day |
| First picture of a file | 899 ms | 156 ms, and 288 ms for the first film after an install |
| First picture of a torrent, from a seeder beside it | not measured | 196 ms in one series of runs, 443 ms in another |
| Window gone after closing it, and quit | 72 ms | 3 ms, and 10 ms |
| Window gone while a file plays, and quit | 169 ms | 2 ms, and 82 ms |
| Quit while an episode arrives, and while a torrent plays | not measured | 404 ms, and 275 ms |

Frames came every 8.3 ms, 99 of 100 within 9.1, with shelves, Home and Activity scrolled and pages changed. The first frame of a page was over 16 ms after it was asked for, two frames of the display, and what was read for it was there within 25. The interface's own part of a frame is 0.9 ms for Home, 0.4 for 300 downloads or 200 notifications, 0.8 for 400 results, and 1.1 for a season of 1,000 episodes. Each series past the store's cache costs 52 µs, at 2,000 as at 3,000 of them.

With nothing happening a window in view takes 1.0 to 1.4 % of a core and a hidden one 0.5 %, where an empty GPUI window takes 1.1 % and 0.4 %. No page is drawn more than once in 15 s.

A 1080p film takes 5.7 % of a core, as it did. A 4K HDR one of 30 Mbit/s takes 16 %, as it did; five of six runs of 20 s dropped no frame, and one dropped six, against four of six before. A session of half an hour, with 63 plays and pages scrolled in between, came to 256 to 274 MB within three minutes and stayed there.

## What keeps it there

**Launch.** Of the 0.6 to 0.7 s of processor time a start with the large library takes, some 0.25 s go to the graphics and the first frame, 0.25 s to the 40 posters in and near the view, on other threads, and 0.1 s to the database. Next to nothing follows the first frame. Home is read on the database's thread while the graphics start, and the credential store is reached on another: its first answer takes some 10 ms, the next ones less than a tenth of one. What runs in the background, sync and updates begin with the window. Suggestions are not made again: `pick_rounds` holds what the shelves were last made from, and a start with nothing new leaves the recommendation model and the catalog of series, which are 260 MB, on the disk. Once a day, and after anything they are made from changed, they are read, each table straight to where it stays.

**Reading.** The store keeps every statement it prepared, the titles it read (up to 50,000 rows, some 12 MB; what does not fit is read each time, until one of the kept was not asked for in 20,000 askings and makes room), and the last history until something is written. A query about one series must not go through the whole history: `EXPLAIN QUERY PLAN` is checked by a test for those where SQLite once chose to.

**Reacting.** News from the background is shown at once, and what follows within 400 ms together. One reading of Home, one of Activity and one of Downloads runs at a time, with one more after it if it was asked for meanwhile. What waits is kept through a change of page or profile. Activity and Downloads are drawn again only if what was read is another, and Home is laid out again only if its digest changed, or if a film that plays wrote its progress on a card since. The cache folder is measured at most every five seconds, and only for Activity.

**Drawing.** Cards of shelves and of Discover's results, and rows of Activity, Downloads and a season, are not made while they are more than half a view away: their place is kept, by [`hold.rs`](../crates/desktop/src/ui/hold.rs) where rows differ in height. Of a list that was never laid out the first 60 rows are made, and the others count as a usual one until they come near. When something that only keeps its place comes into view as the page is laid out, the page is drawn again at once. With a screen reader, or once Tab went into Activity or Downloads, all of them are made. Nothing is read from the database, the disk or the credential store while drawing. Files the viewer adds, moves or loads as subtitles are looked at on a thread of their own: their drive may sleep. At most 160 decoded posters stay in memory.

**Playing.** A file on the disk does not wait for a transfer to stop. libmpv compiles its shaders for each film unless it has a folder to keep them in: `shaders` in the cache folder is that, and Torflix keeps it under 48 MiB. A switch to a torrent waits, as a torrent does from the start: two engines never write one cache entry. The player looks every 20 ms for the picture until it is out, and twice a second from then on.

**Quitting.** The window goes first, also while a film plays. The film and a transfer are told to stop at the same time, and what a transfer's engine leaves behind ends on a thread of its own. Quitting waits at most ten seconds for both. Then it goes on without them: how far the film came is saved, and what the transfer had written is checked again when it is used next, as after a crash. Should even the window's own thread be held, by a graphics driver or a drive that does not answer, the program ends itself after thirty seconds. Torflix started again meanwhile waits for the lock on the data folder.

**At rest** Torflix does nothing on any page. What a window still costs is GPUI's loop, which looks at each window once a frame of the display, on the window's thread and one called `VSyncProvider`: an empty GPUI window costs the same.

**Memory.** Any launch with the large library takes some 230 MB at most, of which an empty GPUI window has 80. The first of a day has the index of series beside that, about 100 MB of names and dates made of a file of 54, the model, 190 to 200 for a file of 204, and some 20 for the scores. The two are needed together, to choose among films and series at once, and both are gone seconds later.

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

It buys nothing that can be told from chance, for a build that takes longer. Neither do other settings of the app's own crate:

| | Cargo's default | the app as one unit | the app at `opt-level = "s"` |
| --- | --- | --- | --- |
| First frame, from the process (median of 6) | 235 ms | 242 ms | 239 ms |
| Processor time 2.5 s later | 844 ms | 836 ms | 1,016 ms |
| Program | 46.7 MB | 46.0 MB | 42.6 MB |
| Build of the app's crate | 89 to 105 s | 140 s | 38 s |

`panic = "abort"` is out for what it does, not for what it saves: a panic on a thread of its own, such as one that reads a subtitle or asks a provider, ends that work and nothing else, and would end Torflix.

