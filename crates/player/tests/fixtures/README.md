# Player test fixtures

Generated test patterns for the quality-switch tests in `../switch.rs`. They contain only FFmpeg's `testsrc2` picture and a 440 Hz sine tone, so they carry no third-party content. `pattern-a.mkv` and `pattern-b.mkv` are two encodes of the same 30-second pattern at different sizes and bitrates. `pattern-short.mkv` is a 24-second encode, a different cut.

Regenerate them with:

```sh
ffmpeg -y -f lavfi -i "testsrc2=size=320x180:rate=24:duration=30" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=30" -c:v libx264 -preset veryfast -b:v 50k -maxrate 60k -bufsize 120k -g 24 -pix_fmt yuv420p -c:a aac -b:a 24k -ac 1 -metadata:s:a:0 language=eng pattern-a.mkv
ffmpeg -y -f lavfi -i "testsrc2=size=640x360:rate=24:duration=30" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=30" -c:v libx264 -preset veryfast -b:v 70k -maxrate 80k -bufsize 160k -g 24 -pix_fmt yuv420p -c:a aac -b:a 24k -ac 1 -metadata:s:a:0 language=eng pattern-b.mkv
ffmpeg -y -f lavfi -i "testsrc2=size=320x180:rate=24:duration=24" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=24" -c:v libx264 -preset veryfast -b:v 50k -maxrate 60k -bufsize 120k -g 24 -pix_fmt yuv420p -c:a aac -b:a 24k -ac 1 -metadata:s:a:0 language=eng pattern-short.mkv
```
