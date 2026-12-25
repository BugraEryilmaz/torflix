# Player test fixtures

Generated test patterns for the quality-switch tests in `../switch.rs` and the track tests in `../tracks.rs`. They contain only FFmpeg's `testsrc2` picture and a 440 Hz sine tone, so they carry no third-party content. `pattern-a.mkv` and `pattern-b.mkv` are two encodes of the same 30-second pattern at different sizes and bitrates. `pattern-short.mkv` is a 24-second encode, a different cut.

Regenerate them with:

```sh
ffmpeg -y -f lavfi -i "testsrc2=size=320x180:rate=24:duration=30" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=30" -c:v libx264 -preset veryfast -b:v 50k -maxrate 60k -bufsize 120k -g 24 -pix_fmt yuv420p -c:a aac -b:a 24k -ac 1 -metadata:s:a:0 language=eng pattern-a.mkv
ffmpeg -y -f lavfi -i "testsrc2=size=640x360:rate=24:duration=30" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=30" -c:v libx264 -preset veryfast -b:v 70k -maxrate 80k -bufsize 160k -g 24 -pix_fmt yuv420p -c:a aac -b:a 24k -ac 1 -metadata:s:a:0 language=eng pattern-b.mkv
ffmpeg -y -f lavfi -i "testsrc2=size=320x180:rate=24:duration=24" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=24" -c:v libx264 -preset veryfast -b:v 50k -maxrate 60k -bufsize 120k -g 24 -pix_fmt yuv420p -c:a aac -b:a 24k -ac 1 -metadata:s:a:0 language=eng pattern-short.mkv
```

`languages.mkv` is an 8-second pattern with English (default) and Japanese tones and three subtitle tracks: full English, forced English titled "Signs", and an untagged track titled "English SDH" flagged for the hearing impaired. Regenerate it from three one-cue SRT files (`full.srt`, `forced.srt`, `sdh.srt`) with:

```sh
ffmpeg -y -f lavfi -i "testsrc2=size=160x90:rate=24:duration=8" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=8" -f lavfi -i "sine=frequency=660:sample_rate=48000:duration=8" -i full.srt -i forced.srt -i sdh.srt -map 0 -map 1 -map 2 -map 3 -map 4 -map 5 -c:v libx264 -preset veryfast -b:v 30k -g 24 -pix_fmt yuv420p -c:a aac -b:a 16k -ac 1 -c:s srt -metadata:s:a:0 language=eng -metadata:s:a:1 language=jpn -metadata:s:s:0 language=eng -metadata:s:s:1 language=eng -metadata:s:s:1 title=Signs -disposition:s:1 forced -metadata:s:s:2 language=und -metadata:s:s:2 "title=English SDH" -disposition:s:2 hearing_impaired -disposition:a:0 default -disposition:a:1 0 -disposition:s:0 0 languages.mkv
```

The `bars-*.mkv` clips are for `../bars.rs`: a minute of `testsrc2` at one picture a second in a 320 × 180 frame, with black bars above and below (`bars-top`, and `bars-hdr` in HEVC with PQ and BT.2020), at the sides, on all four edges, and with none. Each opens on six seconds of black and has a night scene from 30 to 44 seconds that is lit in one corner only. `bars-changing` has bars of 22 lines, and of 4 lines from 30 to 37 seconds. Regenerate them in Bash with:

```sh
# clip NAME WxH-of-picture FRAME-FILTER ENCODER...
clip() { name=$1 size=$2 filter=$3; shift 3
  ffmpeg -v error -y -f lavfi -i "testsrc2=size=$size:rate=1:duration=60" -vf "$filter" -g 1 "$@" "$name.mkv"; }
x264="-c:v libx264 -preset veryslow -crf 30 -pix_fmt yuv420p"
night="drawbox=color=black:t=fill:enable='lt(t,6)',drawbox=w=iw/2:h=ih/2:color=black:t=fill:enable='between(t,30,44)',drawbox=y=ih/3:color=black:t=fill:enable='between(t,30,44)'"
clip bars-top 320x136 "$night,pad=320:180:0:22" $x264
clip bars-sides 240x180 "$night,pad=320:180:40:0" $x264
clip bars-both 240x136 "$night,pad=320:180:40:22" $x264
clip bars-none 320x180 "$night" $x264
clip bars-changing 320x180 "drawbox=h=22:color=black:t=fill:enable='not(between(t,30,37))',drawbox=y=158:h=22:color=black:t=fill:enable='not(between(t,30,37))',drawbox=h=4:color=black:t=fill,drawbox=y=176:h=4:color=black:t=fill" $x264
clip bars-hdr 320x136 "$night,pad=320:180:0:22,format=yuv420p10le" -c:v libx265 -preset veryslow -crf 30 -color_primaries bt2020 -color_trc smpte2084 -colorspace bt2020nc -x265-params "log-level=error:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:range=limited"
```

`dolby-vision*.mkv` and `bars-dolby-vision.mkv` are for `../dolby_vision.rs` and `../../src/colours.rs`: flat patches of known colour, made by `tools/dolby_vision.py`, with no third-party content. `dolby-vision.mkv` is Dolby Vision profile 5, two seconds long. `dolby-vision-hdr10.mkv` has the same patches as HDR10, `dolby-vision-stripped.mkv` says it is profile 5 and has no metadata, and that of `dolby-vision-damaged.mkv` cannot be read from its second second on. `bars-dolby-vision.mkv` is a minute of patches with bars of 22 lines above and below. Regenerate them with NumPy and FFmpeg from the repository root:

```sh
python tools/dolby_vision.py crates/player/tests/fixtures
```

`web-video` and `web-audio` (`.m3u8`, and `.ts` for their pieces) are for `../web.rs`: HLS playlists of twelve seconds of `testsrc2` without sound and of a 330 Hz tone. Regenerate them with:

```sh
hls="-hls_time 6 -hls_playlist_type vod -map_metadata -1 -fflags +bitexact"
ffmpeg -y -f lavfi -i "testsrc2=s=160x90:r=24:d=12" -c:v libx264 -profile:v main -pix_fmt yuv420p -g 24 -crf 34 $hls -hls_segment_filename web-video%d.ts web-video.m3u8
ffmpeg -y -f lavfi -i "sine=f=330:d=12:r=44100" -c:a aac -b:a 24k $hls -hls_segment_filename web-audio%d.ts web-audio.m3u8
```
