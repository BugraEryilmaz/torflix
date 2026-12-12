"""Generate original local framing and cadence fixtures with FFmpeg and libx265."""
from pathlib import Path
from subprocess import run
from tempfile import TemporaryDirectory


def encode(folder, hdr):
    height = 402 if hdr else 540
    # Limited range 10-bit luma. PQ patches include black, near black,
    # 100, 203, 400 and 1000 cd/m². Chroma is neutral.
    levels = [64, 80, 128, 256, 509, 573, 636, 723] if hdr else range(64, 941, 125)
    patches = str(levels[-1])
    for i in reversed(range(1, len(levels))):
        patches = f"if(lt(X,{120*i}),{levels[i-1]},{patches})"
    # A moving line traverses the frame once per second with a tick at the left edge.
    graph = (f"nullsrc=size=960x{height}:rate=24:duration=4,format=yuv420p10le,"
             f"geq=lum='if(lt(abs(X-mod(N,24)*40),4),{levels[-1]},{patches})':cb=512:cr=512,"
             "scale=3840:-1:flags=neighbor:in_range=tv:out_range=tv,pad=3840:2160:0:(oh-ih)/2")
    x265 = "log-level=error:pools=4:keyint=24:scenecut=0:repeat-headers=1"
    if hdr:
        x265 += (":hdr10=1:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc"
                 ":master-display=G(8500,39850)B(6550,2300)R(35400,14600)WP(15635,16450)"
                 "L(10000000,1):max-cll=1000,400")
    else:
        x265 += ":colorprim=bt709:transfer=bt709:colormatrix=bt709"
    clip = folder / "clip.mkv"
    captions = folder / "pattern.srt"
    captions.write_text("1\n00:00:00,000 --> 00:00:03,900\nTorflix   /   Subtitle position\n")
    ffmpeg = ["ffmpeg", "-nostdin", "-loglevel", "error", "-y"]
    run([*ffmpeg, "-f", "lavfi", "-i", graph, "-f", "lavfi", "-i",
         "aevalsrc='0.025*sin(2*PI*440*t)*lt(mod(t,1),0.04)':s=48000:d=4",
         "-i", captions, "-c:v", "libx265", "-preset", "ultrafast", "-crf", "10",
         "-x265-params", x265, "-c:a", "pcm_s16le", "-ac", "2", "-c:s", "srt",
         "-disposition:s:0", "default", clip], check=True)
    name = "hdr-bars" if hdr else "sdr-full"
    run([*ffmpeg, "-stream_loop", "149", "-i", clip, "-map", "0", "-c", "copy",
         f"target/{name}.mkv"], check=True)


if __name__ == "__main__":
    Path("target").mkdir(exist_ok=True)
    with TemporaryDirectory() as tmp:
        for is_hdr in (True, False):
            encode(Path(tmp), is_hdr)
