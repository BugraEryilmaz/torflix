# Stage 4 languages, subtitles and offline downloads

This is stage 4 of the [roadmap](roadmap.md#4-languages-subtitles-and-offline-downloads). Profiles now list their spoken and subtitle languages in order, a series can keep its own choice, subtitles can come from a file or from OpenSubtitles and SubDL, each subtitle keeps its own delay, and a torrent title can be downloaded for offline viewing. It builds on the [stage 1 desktop](desktop.md), [stage 2 torrent playback](torrent-playback.md) and the [stage 3 catalog](catalog-sources.md).

## Language preferences

Settings › Playback holds, for each profile:

- **Spoken languages**, best first. **Original** stands for the language the catalog says the title was made in. When the title has no catalog match, Original takes the file's default audio. A new profile starts with Original alone. Each entry has ↑ to prefer it earlier and ✕ to remove it, and the languages not in the list can be added below it. At most 16.
- **Prefer audio description**. Without it, audio description tracks lose to main dialogue. Commentary always loses.
- **Languages I understand**, unordered.
- **Subtitles**: Off, Forced only, Auto or Always. Auto shows full subtitles when the audio is in a language the profile does not understand, and otherwise only forced ones.
- **Subtitle languages**, best first, at least one.
- **Prefer subtitles for the deaf and hard of hearing (SDH)**. With it, SDH tracks win over plain ones in the same language, and without it plain ones win.
- **Look online when a title has none**, on by default.

Migration 4 turns the stage 1 single spoken and subtitle language into one-item lists. A spoken language of none becomes Original.

Tracks are read by meaning, not only by their tags. A track tagged `und`, `mul` or not at all takes its language from a language name in its title, so an untagged track titled "English SDH" is English. A tag written as a word, such as `English`, is read too. Forced comes from the flag or a title naming forced, signs or foreign parts, and SDH from the flag or a title naming SDH, CC or hearing impaired.

## While a title plays

When the player first lists the tracks, the profile's lists choose them. Changing the audio in the Audio panel (L) then moves Auto subtitles with it: switching to a language the profile does not understand shows full subtitles, and switching back shows only forced ones. Choosing a subtitle track or **Off** in the Subtitles panel (V) is an explicit choice, and later audio changes leave it alone for the rest of the session.

The Subtitles panel also has:

- **Delay**: Z and X, or the −0.1 s and +0.1 s buttons, move the shown subtitle earlier or later. Reset returns it to zero. The delay is remembered for that subtitle on that file and comes back when the subtitle is shown again, on this or a later play. Another subtitle on the same file keeps its own delay, so changing track does not carry it over. A torrent file and its download share their delays.
- **Load file…** opens a `.srt`, `.ass`, `.ssa` or `.vtt` file of at most 4 MiB, checks that it is a subtitle file, converts it to UTF-8, shows it, and keeps it with the title so it loads again next time and goes with a download. A language code in its name, such as `.fr.srt`, tags it. Otherwise it takes the profile's first subtitle language.
- **Find online** lists matches from OpenSubtitles and SubDL. Clicking one downloads and shows it. The credit "Subtitles provided by OpenSubtitles.com" appears under results that came from it.

**Use for this series** in the Audio or Subtitles panel keeps what plays now for every episode of the series, for this profile: the audio track's language, or the subtitle track's language and kind, or Off. **Forget series choice** removes it. The choice is stored in `track_rules` by catalog title and applies from the next episode played. It appears only for titles matched to a catalog series.

## Online subtitles

When the profile wants full subtitles that the file and its sidecars do not have, and the title is matched to the catalog, Torflix asks both providers once, at the start of playback, by the title's IMDb ID, the episode and the subtitle languages, with the file name to prefer subtitles made for the same release. Nothing is asked when the title plays from a download.

Results from both providers with the same release name, language and forced and SDH flags are merged, so a subtitle listed by both appears once and can be fetched from either. Each result is ranked by language order, the forced flag, the episode, how closely its release or file name matches the file, the SDH preference, downloads and being listed by both, and carries its reasons. A result is strong when it is in a wanted language, has the right forced flag and episode, and either matches the release or is widely used. Only a strong result is fetched without asking. If it fails to download, the next strong one is tried, up to three. Results that are not strong are offered in the Subtitles panel, and the notice says so.

A fetched subtitle is checked (text, size, format), converted to UTF-8 and kept in `subtitle_matches` with the title, so it loads from the database on every later play, without asking a provider again, and goes with a download. Archives from SubDL are opened in memory with limits on their size and entry count.

Quotas: SubDL needs the viewer's own API key. OpenSubtitles searches with Torflix's application key and downloads with the viewer's own login, which allows 20 a day on a free account. An exhausted quota counts as a rate limit, and a provider that fails never blocks playback. The application key is read from `TORFLIX_OPENSUBTITLES_KEY` in the environment or at build time. Without it, only SubDL is searched. Settings › Provider keys takes the SubDL key and the OpenSubtitles user name and password, and keeps them in the system credential store like the TMDB token.

## Downloads

**W** on Home downloads the selected torrent title for offline viewing. The notice gives its size and folder. **G**, or **Downloads** in the header, opens the Downloads page.

**W** on a series' page, or the button beside its seasons, downloads the season shown. An episode's ⋯ menu has the same, and downloads that episode alone.

**W** on a film's page, or **Download** among its buttons, downloads the film. The film's menu (Shift+F10, the Menu key, or a right click on its poster) has it too. Afterwards the button says what became of it: waiting for a source or for its release, queued, downloading or in Downloads. Pressing it then leads to its row there, which can stop it. When its files are gone it says **Download again** and starts over.

- **Which episodes.** Those that aired. When the profile watched some of the season but not all, the button offers the unwatched ones and says how many. Episodes already kept as downloads or as files of the viewer's own are left out. Specials are not searched for, so they are not offered.
- **With a source.** An episode that has a source in the library is queued at once. So is one that a torrent saved for the series holds under a name that passes the checks of [season packs](catalog-sources.md#ranking): it gets its library title from there, without a search.
- **Without one.** The others are written down as wanted, per profile, and the background looks for each: the best confident match that answers is saved as the episode's source and its download is queued. With three or more episodes of a season wanted, a season pack goes before the releases of single episodes, and every wanted episode it holds is queued with it. How fast a source sends is not measured, since a download need not keep up with playback. A search that finds nothing is repeated after 30 minutes, then less often, up to every 6 hours.
- **Films.** A film goes the same way: at once with a source, and otherwise wanted until the background finds one, with the same repeats. Only a confident match is taken, and never a recording made in a cinema, also when only the name of the file in the torrent says that it is one.
- **A film that is not out yet.** It is not searched for before the day it is out at home: the earliest digital, disc or TV date of any country. While only its cinema dates are known, that is 45 days after the first of them, and a film that came to cinemas 180 days ago is searched for whatever home date is still ahead. Until then the catalog is asked for its dates once a day, and the search moves with them. A film with no date at all that is not released waits for one. The page says when the search starts, and a source can be chosen by hand meanwhile.
- **What the page shows.** The Downloads page lists each season and film that waits, with its episodes, how the last search went and when the next one is. **Stop looking** drops them, and **Choose a source yourself** opens the title's page. A source chosen by hand settles it too. Searching needs torrent transfers to be allowed and waits while background work is paused, and the row says so.

What a download does from there is the same for all:

- **Folder.** Downloads go to the folder chosen in Settings › This device › Downloads, by default `Torflix` in the Videos folder. Each download gets its own folder named after the title, with a number added if the name is taken. Changing the folder applies to new downloads.
- **Space.** A download will not start unless its remaining size and 16 MiB of subtitles and details fit on the drive above the free-space floor.
- **One at a time.** Downloads run in the order they were added, one at a time, through their own torrent engine, so they never disturb the title playing. They need torrent transfers to be allowed, like playback. Withdrawing the allowance stops the running download, and the queue waits until it is given again.
- **From the cache.** Pieces of the file already in the media cache, from playing it, are verified and copied first, so they are not fetched again. The cache itself is never changed.
- **Pause and resume.** Pause stops the transfer and keeps what has arrived. Resume continues from there. A download that was running when Torflix quit continues at the next start. The page shows verified bytes, the rate and the peers or web seed, as playback does.
- **Verification.** When the transfer ends, every piece of the file is checked against the torrent's hashes. If any fails, the download fetches the file again once, then fails with the count.
- **Saving.** The file arrives in `.torflix-partial` inside the download folder and moves to its own folder only once verified. Beside it go the subtitles kept for the title, named `name.lang.ext`, and `torflix.json` with the title, the torrent, the IMDb ID, the episode, the original language and the subtitle files.
- **Playing.** A title whose current source has a complete download plays from it, with no engine and no network, and its saved subtitles load with it. Subtitles kept for the title after it was downloaded load too.
- **Missing drives.** At every start, and when the page opens or **Check again** is pressed, Torflix checks that each complete download's video is still there at the right size. If it is not, the download is marked missing and the title streams instead, saying so. When the drive comes back, it is marked complete again. **Locate…** points it at a folder it was moved to: either its own folder or the folder holding it. **Remove** takes it off the profile's list, and off everyone's when no other profile keeps it. Torflix deletes nothing then, so whatever is still in its folder stays there. Downloading the title again starts a missing download over in the folder chosen now, for every profile that kept it, unless its video is back.
- **Usage.** The page shows how much space downloads take, apart from the media cache. Downloads never count toward the cache target and are never trimmed.

## Shared downloads

Downloads belong to the computer, and each profile that downloads a title keeps it. A second profile downloading the same file of the same torrent shares the first download instead of fetching it again. The page lists the downloads this profile keeps and any that no profile keeps any more.

- **Remove for me** lets this profile's copy go. The files stay. If no profile keeps it after that, it stays listed for everyone until its files are deleted or found missing and it is removed.
- **Delete files** appears only when no other profile keeps the download, and deletes the video, the files Torflix saved beside it and any partial data. Other files in the folder stay, and the folder goes only when it is empty.
- **Cancel** on an unfinished download lets it go and deletes its partial data, unless another profile keeps it.
- A torrent that a download still uses stays in the database even when no title uses it.

## Migrations 4 and 10

Migration 4 adds `track_rules`, `subtitle_delays`, `subtitle_matches`, `downloads`, `download_owners` and `download_files`, and turns the single languages into lists as above.

Migration 10 adds `wanted_downloads`, the episodes each profile asked for that have no source yet. A film is kept there as season 0, episode 0, which no wanted episode has, so films needed no migration.

## Evidence and limits

- `crates/core` tests cover the ordered lists, Original, audio description, SDH preference, untagged and wrongly tagged tracks, Auto following the audio and keeping a manual choice, what counts as missing with embedded and sidecar tracks, series rules and the download policies.
- `crates/player/tests/tracks.rs` plays a fixture with English and Japanese audio, full, forced and untagged SDH English subtitles, reads their flags, adds a French subtitle file while playing and moves its delay. It found that sidecar subtitle files given at start never loaded, because libmpv applied the video's forced demuxer to them. They now load after the video opens, with the demuxer cleared for the subtitle.
- `crates/providers` tests cover both providers' responses, deduplication, ranking and its reasons, quotas, archive limits and encodings with sample responses.
- `crates/torrent` tests download a file from a local seeder and a web seed, pause, resume after a restart with a truncated file, cancel while waiting, promote from a playback cache and catch corrupt, short and long files.
- `crates/desktop/src/downloads.rs` has the pass criterion. It seeds the fixture from a local engine, streams it once into the media cache, then downloads it with the seeder gone, from the promoted pieces alone, with a French subtitle kept for the title. It closes the database, deletes the media cache, reopens with torrent transfers not allowed and no peers, and plays the download headless with libmpv. The profile's Japanese audio and the French subtitle file are selected, and no cache folder is created. Other tests cover missing and returning drives, finding a moved download and deleting only Torflix's files.
- `crates/desktop/src/background/tests.rs` asks for a season of four episodes with no window and nothing followed. A local seeder has the first episode alone and a pack of three. One search takes the pack, its three downloads are queued, and the fourth stays wanted with a later search. `crates/desktop/src/seasons.rs` checks that a pack already saved serves the rest of its season without a search.
- The same tests ask for a film that is not out: nothing is searched until the catalog says it is, then two cinema recordings that are listed first are passed over and the film is downloaded from a local seeder.
- `crates/desktop/src/ui/home/tests.rs` checks in the window that switching spoken language updates Auto subtitles and keeps an explicit Off, that delays are kept per subtitle, that a series rule is saved and applied to the next episode, the ordered language lists in Settings, and that a shared download keeps its files until its last profile deletes them.
- Not yet checked: the new pages on a real display and on macOS, the file and folder pickers, live OpenSubtitles and SubDL searches from the running app, a public-swarm download and a removable drive. Posters are not saved with a download, and a torrent's own sidecar files are not downloaded with it. Subtitle provider failures are logged but not yet shown with provider health.
