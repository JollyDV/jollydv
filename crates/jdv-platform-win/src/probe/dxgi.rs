//! The probe's DXGI enumeration and Desktop Duplication.
//!
//! Every COM object is created and released within the call that needs it. A failure keeps the call's `HRESULT` as
//! it is, so `E_ACCESSDENIED` is shown by that name, not as the Win32 error it wraps.

use std::time::Instant;

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_DESC, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Error, Interface, Result as WinResult};

use super::{Adapter, Code, Device, Duplication, Failure, Frame, Image, Output};
use crate::text;

/// `AcquireNextFrame`'s timeout.
pub(super) const TIMEOUT_MS: u32 = 100;

/// Every adapter in `EnumAdapters1`'s order, each with its outputs and their modes.
pub(super) fn adapters() -> Result<Vec<Adapter>, Failure> {
    // SAFETY: the call takes no pointer; the factory it gives is released on return.
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(hr("CreateDXGIFactory1"))?;
    // SAFETY: `factory` is live; each adapter it gives is released on return.
    let all = each("EnumAdapters1", |i| unsafe { factory.EnumAdapters1(i) })?;
    all.iter().map(adapter).collect()
}

fn adapter(adapter: &IDXGIAdapter1) -> Result<Adapter, Failure> {
    // SAFETY: `adapter` is live; the call fills and returns a plain struct.
    let desc = unsafe { adapter.GetDesc1() }.map_err(hr("GetDesc1"))?;
    // SAFETY: as above; each output it gives is released on return.
    let outputs = each("EnumOutputs", |i| unsafe { adapter.EnumOutputs(i) });
    Ok(Adapter {
        description: text(&desc.Description),
        vendor: desc.VendorId,
        device: desc.DeviceId,
        software: desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0.cast_unsigned() != 0,
        outputs: outputs.and_then(|all| all.iter().map(output).collect()),
    })
}

fn output(output: &IDXGIOutput) -> Result<Output, Failure> {
    // SAFETY: `output` is live; the call fills and returns a plain struct.
    let desc = unsafe { output.GetDesc() }.map_err(hr("GetDesc"))?;
    let r = desc.DesktopCoordinates;
    let side = |from: i32, to: i32| u32::try_from(to.saturating_sub(from)).unwrap_or(0);
    Ok(Output {
        name: text(&desc.DeviceName),
        attached: desc.AttachedToDesktop.as_bool(),
        current: (side(r.left, r.right), side(r.top, r.bottom)),
        modes: modes(output)?,
    })
}

/// The width and height of each mode for `DXGI_FORMAT_B8G8R8A8_UNORM`: the count, then the list.
fn modes(output: &IDXGIOutput) -> Result<Vec<(u32, u32)>, Failure> {
    const CALL: &str = "GetDisplayModeList";
    let (format, flags, mut count) = (DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ENUM_MODES::default(), 0);
    // SAFETY: a count query, with no list; `count` is a live u32 the call writes.
    unsafe { output.GetDisplayModeList(format, flags, &mut count, None) }.map_err(hr(CALL))?;
    let mut list = vec![DXGI_MODE_DESC::default(); count as usize];
    // SAFETY: `list` holds `count` writable modes, and the call writes at most `count` of them and `count` itself.
    unsafe { output.GetDisplayModeList(format, flags, &mut count, Some(list.as_mut_ptr())) }
        .map_err(hr(CALL))?;
    list.truncate(count as usize);
    Ok(list.iter().map(|mode| (mode.Width, mode.Height)).collect())
}

/// Output `output` of adapter `adapter`, indices in [`adapters`]' order, with that adapter.
pub(super) fn find(
    adapter: usize,
    output: usize,
) -> Result<(IDXGIAdapter1, IDXGIOutput1), Failure> {
    // An index past u32 is past the end too, which the call reports.
    let index = |i: usize| u32::try_from(i).unwrap_or(u32::MAX);
    // SAFETY: as in `adapters`; every object below is released when its caller is done with it.
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(hr("CreateDXGIFactory1"))?;
    // SAFETY: `factory` is live.
    let adapter = unsafe { factory.EnumAdapters1(index(adapter)) }.map_err(hr("EnumAdapters1"))?;
    // SAFETY: `adapter` is live.
    let output = unsafe { adapter.EnumOutputs(index(output)) }.map_err(hr("EnumOutputs"))?;
    Ok((adapter, output.cast().map_err(hr("QueryInterface"))?))
}

/// PA-08's three devices for output `output` of adapter `adapter`, in [`Device::variant`]'s order, each created with
/// Windows' default feature levels listed explicitly, and the output duplicated on each, the duplication released at
/// once. Runs after the duplication check on the output, never during it.
pub(super) fn devices(adapter: usize, output: usize) -> Result<Vec<Device>, Failure> {
    let (adapter, output) = find(adapter, output)?;
    let variants: [(&'static str, Option<&IDXGIAdapter>, D3D_DRIVER_TYPE); 3] = [
        ("unknown", Some(&adapter), D3D_DRIVER_TYPE_UNKNOWN),
        ("hardware", None, D3D_DRIVER_TYPE_HARDWARE),
        ("warp", None, D3D_DRIVER_TYPE_WARP),
    ];
    let device = |(variant, adapter, driver)| {
        let created = create(adapter, driver);
        let level = created.as_ref().map(|&(_, level)| level).map_err(|&f| f);
        let duplicated = created.and_then(|(device, _)| {
            // SAFETY: `output` and `device` are live; the duplication is released when it is dropped here.
            unsafe { output.DuplicateOutput(&device) }
                .map(drop)
                .map_err(hr("DuplicateOutput"))
        });
        Device {
            variant,
            level,
            duplicated,
        }
    };
    Ok(variants.into_iter().map(device).collect())
}

/// A device with BGRA support on `adapter`, or the default adapter, of type `driver`, at the first of Windows' default
/// feature levels (`D3D11CreateDevice` with none listed) it supports, and that level.
pub(super) fn create(
    adapter: Option<&IDXGIAdapter>,
    driver: D3D_DRIVER_TYPE,
) -> Result<(ID3D11Device, u32), Failure> {
    const LEVELS: [D3D_FEATURE_LEVEL; 6] = [
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
        D3D_FEATURE_LEVEL_9_3,
        D3D_FEATURE_LEVEL_9_2,
        D3D_FEATURE_LEVEL_9_1,
    ];
    let (mut device, mut level) = (None, D3D_FEATURE_LEVEL::default());
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
    // SAFETY: `adapter`, if any, is live; `LEVELS` outlives the call; `device` and `level` are live values it writes.
    unsafe {
        D3D11CreateDevice(
            adapter,
            driver,
            HMODULE::default(),
            flags,
            Some(&LEVELS),
            D3D11_SDK_VERSION,
            Some(&mut device),
            Some(&mut level),
            None,
        )
    }
    .map_err(hr("D3D11CreateDevice"))?;
    let unset = Failure {
        call: "D3D11CreateDevice",
        code: Code::Unsupported,
    };
    Ok((device.ok_or(unset)?, level.0.cast_unsigned()))
}

/// Duplicates output `output` of adapter `adapter`, indices in [`adapters`]' order, for `frames` calls.
pub(super) fn duplicate(
    adapter: usize,
    output: usize,
    frames: u32,
) -> Result<Duplication, Failure> {
    // Every object below is released on return.
    let (adapter, output) = find(adapter, output)?;
    let (device, context) = device(&adapter)?;
    // SAFETY: `output` and `device` are live.
    let mut dupl = unsafe { output.DuplicateOutput(&device) }.map_err(hr("DuplicateOutput"))?;
    // SAFETY: `dupl` is live; the call returns a plain struct.
    let desc = unsafe { dupl.GetDesc() };
    let mut run = Duplication {
        acquired: 0,
        updates: 0,
        timeouts: 0,
        lost: 0,
        sysmem: desc.DesktopImageInSystemMemory.as_bool(),
        frames: Vec::new(),
        copied: None,
        ms: Vec::with_capacity(frames as usize),
    };
    for _ in 0..frames {
        let (mut info, mut resource) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
        let start = Instant::now();
        // SAFETY: `dupl` is live; `info` and `resource` are live values the call writes.
        let acquired = unsafe { dupl.AcquireNextFrame(TIMEOUT_MS, &mut info, &mut resource) };
        run.ms
            .push(u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX));
        let (call, error) = match acquired {
            Ok(()) => {
                let (accumulated, present) = (info.AccumulatedFrames, info.LastPresentTime);
                // The first frame with an update is copied, not the first acquired.
                let copying = run.on_frame(Frame {
                    accumulated,
                    present,
                });
                if let Some(resource) = resource.filter(|_| copying) {
                    run.copied = Some((run.acquired, copy(&device, &context, &resource)?));
                }
                // SAFETY: `dupl` is live and holds the frame acquired above, whose resource is released already.
                match unsafe { dupl.ReleaseFrame() } {
                    Ok(()) => continue,
                    Err(error) => ("ReleaseFrame", error),
                }
            }
            Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                run.timeouts += 1;
                continue;
            }
            Err(error) => ("AcquireNextFrame", error),
        };
        // The first ACCESS_LOST re-creates the duplication; a second, or any other error, ends the call.
        run.lost += u32::from(error.code() == DXGI_ERROR_ACCESS_LOST);
        if error.code() != DXGI_ERROR_ACCESS_LOST || run.lost > 1 {
            return Err(hr(call)(error));
        }
        drop(dupl);
        // SAFETY: as for the first `DuplicateOutput`.
        dupl = unsafe { output.DuplicateOutput(&device) }.map_err(hr("DuplicateOutput"))?;
    }
    Ok(run)
}

/// The duplication's device on `adapter` (`D3D_DRIVER_TYPE_UNKNOWN`, BGRA support) and its immediate context.
pub(super) fn device(
    adapter: &IDXGIAdapter1,
) -> Result<(ID3D11Device, ID3D11DeviceContext), Failure> {
    let (mut device, mut context) = (None, None);
    let (driver, flags) = (D3D_DRIVER_TYPE_UNKNOWN, D3D11_CREATE_DEVICE_BGRA_SUPPORT);
    // SAFETY: `adapter` is live; `device` and `context` are live `Option`s the call writes.
    unsafe {
        D3D11CreateDevice(
            adapter,
            driver,
            HMODULE::default(),
            flags,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .map_err(hr("D3D11CreateDevice"))?;
    let unset = Failure {
        call: "D3D11CreateDevice",
        code: Code::Unsupported,
    };
    device.zip(context).ok_or(unset)
}

/// The acquired frame, copied to a CPU-readable texture and read row by row into an [`Image`].
pub(super) fn copy(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    frame: &IDXGIResource,
) -> Result<Image, Failure> {
    let texture: ID3D11Texture2D = frame.cast().map_err(hr("QueryInterface"))?;
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: `texture` is live; `desc` is a live struct the call writes.
    unsafe { texture.GetDesc(&mut desc) };
    // DuplicateOutput's frames are always this format: 4 bytes a pixel, which the rows below rely on.
    if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
        return Err(Failure {
            call: "GetDesc",
            code: Code::Unsupported,
        });
    }
    let staging = D3D11_TEXTURE2D_DESC {
        MipLevels: 1,
        ArraySize: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0.cast_unsigned(),
        MiscFlags: 0,
        ..desc
    };
    let mut copied = None;
    // SAFETY: `device` is live; `staging` is a valid description and `copied` a live `Option` the call writes.
    unsafe { device.CreateTexture2D(&staging, None, Some(&mut copied)) }
        .map_err(hr("CreateTexture2D"))?;
    let copied = copied.ok_or(Failure {
        call: "CreateTexture2D",
        code: Code::Unsupported,
    })?;
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: both textures are live, of one size and format, on `context`'s device; `mapped` is a live struct
    // `Map` writes.
    unsafe {
        context.CopyResource(&copied, &texture);
        context.Map(&copied, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
    }
    .map_err(hr("Map"))?;
    let (row, pitch) = (desc.Width as usize * 4, mapped.RowPitch as usize);
    let mut bytes = Vec::with_capacity(row * desc.Height as usize);
    for y in 0..desc.Height as usize {
        // SAFETY: the map succeeded, so `pData` holds `Height` rows `RowPitch` bytes apart, each at least `Width`
        // pixels of 4 bytes, readable until `Unmap` below.
        bytes.extend_from_slice(unsafe {
            std::slice::from_raw_parts(mapped.pData.cast::<u8>().add(y * pitch), row)
        });
    }
    // SAFETY: `copied` was mapped above, and nothing reads `mapped` after this.
    unsafe { context.Unmap(&copied, 0) };
    Ok(Image {
        width: desc.Width,
        height: desc.Height,
        stride: row,
        bytes,
    })
}

/// Calls `next` with 0, 1, 2… until it fails with `DXGI_ERROR_NOT_FOUND`; any other failure is `call`'s.
fn each<T>(
    call: &'static str,
    mut next: impl FnMut(u32) -> WinResult<T>,
) -> Result<Vec<T>, Failure> {
    let mut all = Vec::new();
    for i in 0.. {
        match next(i) {
            Ok(item) => all.push(item),
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(error) => return Err(hr(call)(error)),
        }
    }
    Ok(all)
}

/// A COM call's failure, its `HRESULT` kept as it is.
pub(super) fn hr(call: &'static str) -> impl FnOnce(Error) -> Failure {
    move |error| Failure {
        call,
        code: Code::Hresult(error.code().0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On Windows only: enumeration ends, and an adapter past the end fails by name before any device is made.
    #[test]
    fn adapters_end_and_an_index_past_them_is_not_found() {
        let count = adapters().map(|all| all.len()).unwrap();
        let not_found = Code::Hresult(DXGI_ERROR_NOT_FOUND.0);
        let past = duplicate(count, 0, 1).unwrap_err();
        assert_eq!(
            past,
            Failure {
                call: "EnumAdapters1",
                code: not_found
            }
        );
    }
}
