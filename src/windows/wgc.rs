//! Windows.Graphics.Capture (WGC) single-frame background window capture backend.
//!
//! Captures a window's DWM-composited surface directly even when occluded or rendering
//! via DirectComposition / UWP / DXGI / Chromium GPU where GDI `PrintWindow` returns black.

use std::ffi::c_void;
use std::thread;
use std::time::{Duration, Instant};

use image::RgbaImage;
use windows::core::Interface;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::IsIconic;

/// Capture a non-minimized window via Windows.Graphics.Capture (Win10 1903+).
/// Tries hardware D3D11 first and falls back to software WARP automatically.
pub fn capture_window_wgc(window_id: u64) -> Result<RgbaImage, String> {
    if window_id == 0 {
        return Err("Invalid window_id 0 for WGC capture".into());
    }
    let hwnd = HWND(window_id as usize as *mut c_void);
    unsafe {
        if IsIconic(hwnd).as_bool() {
            return Err(
                "Window is minimized and has no composited WGC frame; use desktop_inspect_ui to inspect its UIA tree or restore the window."
                    .into(),
            );
        }
        wgc_capture_with_driver(hwnd, D3D_DRIVER_TYPE_HARDWARE)
            .or_else(|_| wgc_capture_with_driver(hwnd, D3D_DRIVER_TYPE_WARP))
    }
}

unsafe fn wgc_capture_with_driver(
    hwnd: HWND,
    driver_type: D3D_DRIVER_TYPE,
) -> Result<RgbaImage, String> {
    let mut d3d_device: Option<ID3D11Device> = None;
    let mut d3d_context: Option<ID3D11DeviceContext> = None;
    D3D11CreateDevice(
        None,
        driver_type,
        HMODULE(std::ptr::null_mut()),
        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        Some(&[D3D_FEATURE_LEVEL_11_0]),
        D3D11_SDK_VERSION,
        Some(&mut d3d_device),
        None,
        Some(&mut d3d_context),
    )
    .map_err(|e| format!("D3D11CreateDevice({driver_type:?}) failed: {e}"))?;

    let d3d_device = d3d_device.ok_or("D3D11CreateDevice returned null device")?;
    let d3d_context = d3d_context.ok_or("D3D11CreateDevice returned null context")?;

    let dxgi_device: IDXGIDevice = d3d_device
        .cast()
        .map_err(|e| format!("ID3D11Device -> IDXGIDevice cast failed: {e}"))?;
    let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device)
        .map_err(|e| format!("CreateDirect3D11DeviceFromDXGIDevice failed: {e}"))?;
    let direct3d_device: IDirect3DDevice = inspectable
        .cast()
        .map_err(|e| format!("IInspectable -> IDirect3DDevice cast failed: {e}"))?;

    let interop: IGraphicsCaptureItemInterop =
        windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| format!("IGraphicsCaptureItemInterop factory failed: {e}"))?;
    let item: GraphicsCaptureItem = interop
        .CreateForWindow(hwnd)
        .map_err(|e| format!("CreateForWindow failed (requires Win10 1903+): {e}"))?;
    let item_size = item
        .Size()
        .map_err(|e| format!("GraphicsCaptureItem::Size failed: {e}"))?;
    if item_size.Width <= 0 || item_size.Height <= 0 {
        return Err(format!(
            "WGC capture item size is {}x{} (window may be hidden/cloaked)",
            item_size.Width, item_size.Height
        ));
    }

    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &direct3d_device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        2,
        item_size,
    )
    .map_err(|e| format!("Direct3D11CaptureFramePool::CreateFreeThreaded failed: {e}"))?;
    let session = pool
        .CreateCaptureSession(&item)
        .map_err(|e| format!("CreateCaptureSession failed: {e}"))?;

    // Best-effort hide capture border (Win11+) & cursor.
    let _ = session.SetIsBorderRequired(false);
    let _ = session.SetIsCursorCaptureEnabled(false);

    session
        .StartCapture()
        .map_err(|e| format!("StartCapture failed: {e}"))?;

    let deadline = Instant::now() + Duration::from_millis(900);
    let mut frame_opt = None;
    while Instant::now() < deadline {
        if let Ok(f) = pool.TryGetNextFrame() {
            frame_opt = Some(f);
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }

    let Some(frame) = frame_opt else {
        let _ = session.Close();
        let _ = pool.Close();
        return Err("WGC TryGetNextFrame timed out after 900ms".into());
    };

    let result = (|| -> Result<RgbaImage, String> {
        let surface = frame
            .Surface()
            .map_err(|e| format!("frame.Surface failed: {e}"))?;
        let access: IDirect3DDxgiInterfaceAccess = surface
            .cast()
            .map_err(|e| format!("IDirect3DSurface -> IDirect3DDxgiInterfaceAccess failed: {e}"))?;
        let frame_tex: ID3D11Texture2D = access
            .GetInterface()
            .map_err(|e| format!("GetInterface(ID3D11Texture2D) failed: {e}"))?;

        let mut desc = D3D11_TEXTURE2D_DESC::default();
        frame_tex.GetDesc(&mut desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;

        let mut staging: Option<ID3D11Texture2D> = None;
        d3d_device
            .CreateTexture2D(&desc, None, Some(&mut staging))
            .map_err(|e| format!("CreateTexture2D(staging) failed: {e}"))?;
        let staging = staging.ok_or("CreateTexture2D returned null staging texture")?;
        d3d_context.CopyResource(&staging, &frame_tex);

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        d3d_context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|e| format!("D3D11 Map(staging) failed: {e}"))?;

        let width = desc.Width as usize;
        let height = desc.Height as usize;
        let row_pitch = mapped.RowPitch as usize;
        let mut rgba = vec![0u8; width * height * 4];
        let src_base = mapped.pData as *const u8;

        for y in 0..height {
            let src_row = std::slice::from_raw_parts(src_base.add(y * row_pitch), width * 4);
            let dst_row = &mut rgba[y * width * 4..(y + 1) * width * 4];
            for x in 0..width {
                let i = x * 4;
                dst_row[i] = src_row[i + 2]; // R
                dst_row[i + 1] = src_row[i + 1]; // G
                dst_row[i + 2] = src_row[i]; // B
                dst_row[i + 3] = 255; // A
            }
        }
        d3d_context.Unmap(&staging, 0);

        RgbaImage::from_raw(desc.Width, desc.Height, rgba)
            .ok_or_else(|| "Failed to build RgbaImage from WGC buffer".to_string())
    })();

    let _ = frame.Close();
    let _ = session.Close();
    let _ = pool.Close();
    result
}
