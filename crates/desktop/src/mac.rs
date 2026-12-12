use objc2::MainThreadMarker;
use objc2_app_kit::NSApplication;
use objc2_core_graphics::CGColorSpace;
use objc2_quartz_core::CAMetalLayer;
use torflix_player::VIDEO_TITLE;

/// Inspect the native video window, never GPUI's own SDR Metal layer.
/// Both the screen and its current headroom can change while playing.
pub fn display() -> Option<String> {
    let app = NSApplication::sharedApplication(MainThreadMarker::new()?);
    let window = app
        .windows()
        .to_vec()
        .into_iter()
        .find(|w| w.title().to_string() == VIDEO_TITLE)?;
    let screen = window.screen()?;
    let current = screen.maximumExtendedDynamicRangeColorComponentValue();
    let potential = screen.maximumPotentialExtendedDynamicRangeColorComponentValue();
    // mpv 0.41's macvk adds the video view to NSWindow.contentView.
    let layer = window
        .contentView()?
        .subviews()
        .to_vec()
        .into_iter()
        .find_map(|view| view.layer()?.downcast::<CAMetalLayer>().ok())?;
    let space = CGColorSpace::name(layer.colorspace().as_deref())?.to_string();
    let space = space.strip_prefix("kCGColorSpace").unwrap_or(&space);
    let edr = if !layer.wantsExtendedDynamicRangeContent() {
        "off"
    } else if current <= 1.0 {
        "on, no headroom"
    } else {
        "on"
    };
    let metadata = if layer.EDRMetadata().is_some() {
        "present"
    } else {
        "absent"
    };
    // Metal pixel format identifiers are stable across SDK versions.
    let format = match layer.pixelFormat().0 {
        80 | 81 => "BGRA8",
        90 => "RGB10A2",
        94 => "BGR10A2",
        115 => "RGBA16F",
        _ => "unknown format",
    };
    Some(format!(
        "Metal {space}  ·  {format}  ·  EDR {edr}\nHeadroom {current:.2}× of {potential:.2}×  ·  Metadata {metadata}"
    ))
}
