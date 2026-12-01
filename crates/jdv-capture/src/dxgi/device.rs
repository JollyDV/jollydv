//! The Direct3D device and the duplication.
//!
//! Every COM object is an owned value of the `windows` crate, released when it is dropped, on
//! every path. A failing call's `HRESULT` is returned as it is, with the call, for the recovery table (`recovery::on`).

use windows::Win32::Foundation::{E_POINTER, HMODULE};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_OUTDUPL_DESC, DXGI_OUTPUT_DESC, IDXGIAdapter1, IDXGIFactory1,
    IDXGIOutput, IDXGIOutput1, IDXGIOutputDuplication,
};
use windows::core::{Error, Interface, Result as WinResult};

use super::Failure;
use super::recovery::{Action, Call, NOT_FOUND, on};

/// The primary output and a Direct3D 11 device on the adapter that enumerated it. It holds no
/// duplication: [`Device::duplicate`] takes it by value.
pub struct Device {
    output: IDXGIOutput1,
    pub(super) d3d: ID3D11Device,
}

/// A [`Device`] that holds its one duplication, released before the device is.
/// [`Duplication::release`] gives the device back.
pub struct Duplication {
    pub(super) dupl: IDXGIOutputDuplication,
    /// `IDXGIOutputDuplication::GetDesc`: the mode, the rotation, and whether the image is in
    /// system memory.
    pub desc: DXGI_OUTDUPL_DESC,
    pub(super) device: Device,
}

impl Device {
    /// Walks the adapters and each one's outputs in DXGI's order, takes the first output that
    /// is attached to the desktop and primary, and makes the device on the adapter that
    /// enumerated it: on any other, `DuplicateOutput` is `E_INVALIDARG`. Nothing is
    /// chosen or skipped by a name or an ID. With no such output the failure is the
    /// end of the walks itself, `EnumOutputs`' `NOT_FOUND`: the recovery table's `EndOfOutputs`.
    pub fn for_primary() -> Result<Self, Failure> {
        // SAFETY: the call takes no pointer; the factory it gives is released on return.
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.map_err(any)?;
        // SAFETY: `factory` is live; each adapter is released when its turn of the loop ends.
        for adapter in walk(Call::Any, |i| unsafe { factory.EnumAdapters1(i) }) {
            let adapter = adapter?;
            // SAFETY: `adapter` is live; each output is released when its turn of the loop ends.
            for output in walk(Call::EnumOutputs, |i| unsafe { adapter.EnumOutputs(i) }) {
                let output = output?;
                // SAFETY: `output` is live; the call fills and returns a plain struct.
                let desc = unsafe { output.GetDesc() }.map_err(any)?;
                if primary(&desc) {
                    return Self::on_adapter(&adapter, &output);
                }
            }
        }
        Err((Call::EnumOutputs, NOT_FOUND))
    }

    /// The device for `output` on `adapter`, the one that enumerated it: driver type unknown,
    /// which a given adapter requires, with BGRA support. No other driver type is tried after a
    /// failure: a WARP device's `DuplicateOutput` is `E_INVALIDARG` (PA-08).
    fn on_adapter(adapter: &IDXGIAdapter1, output: &IDXGIOutput) -> Result<Self, Failure> {
        let output: IDXGIOutput1 = output.cast().map_err(any)?;
        let (driver, flags) = (D3D_DRIVER_TYPE_UNKNOWN, D3D11_CREATE_DEVICE_BGRA_SUPPORT);
        let mut d3d = None;
        // SAFETY: `adapter` is live; `d3d` is a live `Option` the call writes; Windows' default
        // feature levels are used, and neither the level nor the context is asked for.
        unsafe {
            D3D11CreateDevice(
                adapter,
                driver,
                HMODULE::default(),
                flags,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                None,
            )
        }
        .map_err(any)?;
        // A success that wrote no device is not documented. It is reported as `E_POINTER`, which
        // the table reads as "any other code".
        let d3d = d3d.ok_or((Call::Any, E_POINTER.0))?;
        Ok(Self { output, d3d })
    }

    /// The output's width and height on the desktop in pixels, from its own description
    /// (`IDXGIOutput::GetDesc`), which needs no duplication: what the agent reports before it
    /// has an image. A rotated output's are its rotated ones.
    pub fn size(&self) -> Result<(i32, i32), Failure> {
        // SAFETY: `output` is live; the call fills and returns a plain struct.
        let at = unsafe { self.output.GetDesc() }
            .map_err(any)?
            .DesktopCoordinates;
        Ok((at.right - at.left, at.bottom - at.top))
    }

    /// `IDXGIOutput1::DuplicateOutput` for this device's output, with the duplication's
    /// description. The device moves into the [`Duplication`], so a second duplication on a
    /// device that holds one does not compile. A failure gives the device back with
    /// `DuplicateOutput` and the code, so that the recovery table's waits try the same device again.
    ///
    /// ```compile_fail,E0382
    /// let device = jdv_capture::dxgi::device::Device::for_primary().unwrap();
    /// let first = device.duplicate();
    /// let second = device.duplicate(); // `device` moved into the first
    /// ```
    pub fn duplicate(self) -> Result<Duplication, (Self, Failure)> {
        // SAFETY: `output` and `d3d` are live; the duplication is released when it is dropped.
        match unsafe { self.output.DuplicateOutput(&self.d3d) } {
            Ok(dupl) => {
                // SAFETY: `dupl` is live; the call fills and returns a plain struct.
                let desc = unsafe { dupl.GetDesc() };
                let device = self;
                Ok(Duplication { dupl, desc, device })
            }
            Err(error) => Err((self, (Call::DuplicateOutput, error.code().0))),
        }
    }
}

impl Duplication {
    /// Releases the duplication and gives the device back: the recovery table's `Recreate`, and a pause
    /// (no duplication while no client is attached).
    pub fn release(self) -> Device {
        let Self { dupl, device, .. } = self;
        drop(dupl);
        device
    }
}

/// Whether the output is attached to the desktop and primary: the primary monitor is the one
/// that holds the virtual screen's origin (Microsoft, "The Virtual Screen").
fn primary(desc: &DXGI_OUTPUT_DESC) -> bool {
    let at = desc.DesktopCoordinates;
    desc.AttachedToDesktop.as_bool() && (at.left, at.top) == (0, 0)
}

/// `next(0)`, `next(1)`, and so on, until the recovery table's `EndOfOutputs`: `EnumAdapters1` ends its list
/// with the code `EnumOutputs` does. Any other failure is `call`'s.
fn walk<T>(
    call: Call,
    mut next: impl FnMut(u32) -> WinResult<T>,
) -> impl Iterator<Item = Result<T, Failure>> {
    (0..).map_while(move |i| match next(i) {
        Ok(item) => Some(Ok(item)),
        Err(error) if on(Call::EnumOutputs, error.code().0) == Action::EndOfOutputs => None,
        Err(error) => Some(Err((call, error.code().0))),
    })
}

/// A failure of a call the table has no row of its own for.
fn any(error: Error) -> Failure {
    (Call::Any, error.code().0)
}

/// One duplication per output per process: every test that duplicates, here and in the
/// modules that build on this one, holds this while it does.
#[cfg(test)]
pub(super) static DUPLICATING: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dxgi::recovery::{E_INVALIDARG, NOT_CURRENTLY_AVAILABLE, Why};
    use windows::core::HRESULT;

    /// The primary output's device; `None`, with the reason printed, when the runner has none.
    fn device() -> Option<Device> {
        let no_output =
            |(call, hr): &Failure| eprintln!("skipped: no output ({call:?} {hr:#010x})");
        Device::for_primary().inspect_err(no_output).ok()
    }

    #[test]
    fn a_walk_ends_at_not_found_and_keeps_any_other_code() {
        let two_then = |end: i32| {
            move |i: u32| match i {
                0 | 1 => Ok(i),
                _ => Err(Error::from_hresult(HRESULT(end))),
            }
        };
        let all: Vec<_> = walk(Call::EnumOutputs, two_then(NOT_FOUND)).collect();
        assert_eq!(all, [Ok(0), Ok(1)]);
        // Session 0's code is not an end: it is returned unchanged, under the call's name.
        let third = walk(Call::EnumOutputs, two_then(NOT_CURRENTLY_AVAILABLE)).nth(2);
        assert_eq!(
            third,
            Some(Err((Call::EnumOutputs, NOT_CURRENTLY_AVAILABLE)))
        );
        assert_eq!(
            on(Call::EnumOutputs, NOT_CURRENTLY_AVAILABLE),
            Action::Fatal(Why::WrongSession)
        );
    }

    #[test]
    fn an_output_is_found_or_the_error_names_the_call() {
        match Device::for_primary() {
            Ok(device) => {
                // SAFETY: `output` is live; the call fills and returns a plain struct.
                let desc = unsafe { device.output.GetDesc() }.expect("GetDesc");
                assert!(primary(&desc), "{:?}", desc.DesktopCoordinates);
                assert!(device.size().is_ok_and(|(w, h)| w > 0 && h > 0));
            }
            // No output on the runner: the walks' own end, or session 0's code, each `EnumOutputs`'.
            Err((call, hr)) => {
                assert_eq!(call, Call::EnumOutputs, "{hr:#010x}");
                let action = on(call, hr);
                assert!(
                    matches!(
                        action,
                        Action::EndOfOutputs | Action::Fatal(Why::WrongSession)
                    ),
                    "{hr:#010x}"
                );
                eprintln!("skipped: no output ({call:?} {hr:#010x})");
            }
        }
    }

    #[test]
    fn a_second_device_does_not_share_the_duplication() {
        let _turn = DUPLICATING
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (Some(first), Some(second)) = (device(), device()) else {
            return;
        };
        let held = match first.duplicate() {
            Ok(held) => held,
            // A wait of the contract is the runner's state; any other code is this code's failure.
            Err((_, (call, hr))) => {
                assert!(
                    matches!(on(call, hr), Action::Wait(_)),
                    "{call:?} {hr:#010x}"
                );
                eprintln!("skipped: the output cannot be duplicated now ({hr:#010x})");
                return;
            }
        };
        assert_ne!(
            (held.desc.ModeDesc.Width, held.desc.ModeDesc.Height),
            (0, 0)
        );
        // While the first's is held, the second device gets its own or is refused as "already
        // duplicating" (`E_INVALIDARG`): never the first's.
        let second = match second.duplicate() {
            Ok(own) => {
                assert_ne!(own.dupl, held.dupl);
                own.release()
            }
            Err((second, failure)) => {
                assert_eq!(failure, (Call::DuplicateOutput, E_INVALIDARG));
                second
            }
        };
        // The first's release frees the output: the second device then holds its own.
        drop(held.release());
        assert_eq!(second.duplicate().err().map(|(_, failure)| failure), None);
    }
}
