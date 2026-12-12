use windows::Win32::Graphics::Dxgi::{
    Common::{DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020},
    CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput6,
};
use windows::core::Interface;

/// The first display reported by mpv is the one Windows associates with
/// the video HWND. Re-enumerate for each sample so mode changes are visible.
pub fn display(devices: &str) -> Option<String> {
    let device = devices.split(',').next()?;
    // These COM methods return owned interfaces or value types. No pointers
    // outlive the factory or cross the playback worker boundary.
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.ok()?;
    for i in 0.. {
        let adapter = unsafe { factory.EnumAdapters1(i) }.ok()?;
        for j in 0.. {
            let Ok(output) = (unsafe { adapter.EnumOutputs(j) }) else {
                break;
            };
            let Ok(output) = output.cast::<IDXGIOutput6>() else {
                continue;
            };
            let Ok(desc) = (unsafe { output.GetDesc1() }) else {
                continue;
            };
            let end = desc
                .DeviceName
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(desc.DeviceName.len());
            if !desc.AttachedToDesktop.as_bool()
                || !desc.DeviceName[..end]
                    .iter()
                    .copied()
                    .eq(device.encode_utf16())
            {
                continue;
            }
            let mode = match desc.ColorSpace {
                DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 => "PQ / BT.2020",
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709 => "SDR / BT.709",
                _ => "unknown color space",
            };
            return Some(format!(
                "DXGI  {mode}   ·   {} bpc   ·   {:.0} nit peak",
                desc.BitsPerColor, desc.MaxLuminance
            ));
        }
    }
    None
}
