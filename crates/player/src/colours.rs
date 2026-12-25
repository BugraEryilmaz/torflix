//! The colours libmpv shows with the output options [`crate::play`] gives it,
//! on a real renderer. Its window belongs to one that is never shown.

use std::path::Path;
use std::time::{Duration, Instant};

use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
    WINDOW_EX_STYLE, WS_POPUP,
};
use windows::core::w;

use crate::Source;
use crate::ffi::{Mpv, Update};
use crate::stream::{self, Input, ReadFailure};

/// Whether this runs as a service does, as on the CI runner. Windows gives
/// Direct3D no swapchain there.
fn in_a_service() -> bool {
    let mut session = 1;
    // SAFETY: it writes this process's session.
    unsafe { ProcessIdToSessionId(std::process::id(), &mut session) }.unwrap();
    session == 0
}

/// The 16 patches of a fixture as the window shows them, in SDR whatever the
/// display is.
fn shown(name: &str, hardware_decoding: bool) -> [[u8; 3]; 16] {
    let (width, height) = (960, 540);
    // SAFETY: a plain window of this thread, which outlives the player.
    let host = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            None,
            WS_POPUP,
            0,
            0,
            width,
            height,
            None,
            None,
            None,
            None,
        )
    }
    .unwrap();
    let wid = (host.0 as i64).to_string();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let source = Source::file(&fixtures.join(name)).unwrap();
    // Its window is a child of this thread's, which must see to messages.
    let player = std::thread::spawn(move || {
        let mut settings = vec![
            ("config", "no"),
            ("osc", "no"),
            ("pause", "yes"),
            ("ao", "null"),
            ("input-vo-keyboard", "no"),
            ("input-cursor", "no"),
            ("demuxer-lavf-format", "matroska"),
            ("wid", wid.as_str()),
        ];
        settings.extend(crate::video_output(hardware_decoding));
        if in_a_service() {
            // Vulkan draws there, with the same decoders and renderer. It
            // takes D3D11VA's frames only as copies.
            settings.push(("gpu-context", "winvk"));
            if hardware_decoding {
                settings.push(("hwdec", "d3d11va-copy"));
            }
        }
        let input = Input {
            size: source.size,
            reader: source.reader,
            interrupt: source.interrupt,
            failed: ReadFailure::default(),
        };
        let mpv = Mpv::new(Some(input), &settings).unwrap();
        mpv.command(&["loadfile", stream::URI]).unwrap();
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            match mpv.poll() {
                Update::Restart => break,
                Update::End { error, .. } => panic!("no picture: {error:?}"),
                _ => assert!(Instant::now() < until, "no picture"),
            }
        }
        let picture = mpv.screenshot(c"window").unwrap();
        // What `play` shows until it knows the colours are right.
        crate::cover(&mpv, true).unwrap();
        let covered = mpv.screenshot(c"window").unwrap();
        let black = |p: &[u8; 4]| p[..3].iter().all(|c| *c <= 1);
        assert!(covered.bgra.as_chunks::<4>().0.iter().all(black));
        let drawn = mpv.get("current-gpu-context");
        (picture, mpv.get("hwdec-current"), drawn)
    });
    while !player.is_finished() {
        let mut message = MSG::default();
        // SAFETY: this thread's own messages.
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&message) };
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let (picture, decoder, drawn) = player.join().unwrap();
    // SAFETY: made above.
    unsafe { DestroyWindow(host) }.unwrap();
    println!("{name}: decoded with {decoder}, drawn with {drawn}");
    if in_a_service() && hardware_decoding {
        // libmpv goes on in software when it cannot, and CI hides the line
        // above.
        assert_eq!(decoder, "d3d11va-copy");
    }
    assert_eq!(
        (picture.width, picture.height),
        (width as u32, height as u32)
    );
    std::array::from_fn(|n| {
        let (x, y) = (n % 4 * 240 + 120, n / 4 * 135 + 67);
        let [b, g, r, _] = picture.bgra.as_chunks::<4>().0[y * width as usize + x];
        [r, g, b]
    })
}

/// How far apart two pictures are at worst, of 255.
fn apart(a: [[u8; 3]; 16], b: [[u8; 3]; 16]) -> u8 {
    let (a, b) = (a.as_flattened(), b.as_flattened());
    a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap()
}

/// A file in Dolby Vision only looks as its HDR10 copy does, whichever way
/// it is decoded. Without its metadata it looks like nothing of the kind:
/// that is what `play` must not show.
#[test]
fn dolby_vision_alone_has_the_colours_of_its_hdr10_copy() {
    for hardware_decoding in [true, false] {
        let copy = shown("dolby-vision-hdr10.mkv", hardware_decoding);
        let [red, green, blue] = [copy[0], copy[1], copy[2]];
        assert!(red[0] > 3 * red[1].max(red[2]), "{red:?}");
        assert!(green[1] > 2 * green[0].max(green[2]), "{green:?}");
        assert!(blue[2] > 3 * blue[0].max(blue[1]), "{blue:?}");

        let alone = shown("dolby-vision.mkv", hardware_decoding);
        assert!(apart(alone, copy) <= 5, "{alone:?} for {copy:?}");
        let stripped = shown("dolby-vision-stripped.mkv", hardware_decoding);
        assert!(apart(stripped, copy) > 100, "{stripped:?} for {copy:?}");
    }
}
