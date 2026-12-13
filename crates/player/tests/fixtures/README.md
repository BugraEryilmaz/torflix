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
