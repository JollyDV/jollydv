//! The display snapshot, apply and restore: the console's display configuration as
//! [`decide`] takes it, and what makes a decision the configuration.
//!
//! [`snapshot`] sizes its arrays with [`GetDisplayConfigBufferSizes`], reads them with [`QueryDisplayConfig`]
//! (`QDC_ALL_PATHS`) and keeps them for the apply and the restore. It reduces them to one [`Target`] per (adapter
//! LUID, target id) whose `targetAvailable` is set. Each target's adapter is classified at that moment:
//! [`DisplayConfigGetDeviceInfo`] names its device interface, [`CM_Get_Device_Interface_PropertyW`] gives that
//! interface's device instance, [`CM_Locate_DevNodeW`] its node, and [`CM_Get_DevNode_PropertyW`] the node's hardware
//! IDs and service, which [`Kind::classify`] judges. An active target's offered modes come from
//! [`EnumDisplaySettingsW`] on its source's GDI device name.
//!
//! Only [`apply`] and [`restore`] change the configuration, each through [`SetDisplayConfig`] with a snapshot's
//! arrays; every other call here reads. [`apply`] refuses what [`Decision::parts`] refuses, validates its arrays
//! before it sets them, and reads the result back: a result that isn't what was decided is put back as it was. A
//! failed restore is `display::restore`, never `SetDisplayConfig`: the display may then be left changed.
//!
//! [`decide`]: crate::display_plan::decide

use std::ptr;

use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Display::*;
use windows::Win32::Devices::Properties::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Registry::REGSTR_VAL_MAX_HCID_LEN;
use windows::core::PCWSTR;

use crate::display_plan::{APPLY, Active, Decision, Key, Kind, Mode, Refusal, Target};
use crate::display_plan::{only_mode, unrestored};
use crate::probe::{Code, Failure};
use crate::text;

type Path = DISPLAYCONFIG_PATH_INFO;
type Entry = DISPLAYCONFIG_MODE_INFO;

/// The display configuration as read.
#[derive(Default)]
pub struct Snapshot {
    /// One entry per distinct available target: what [`decide`](crate::display_plan::decide) takes.
    pub targets: Vec<Target>,
    /// For each of `targets`, its source's GDI device name, e.g. `\\.\DISPLAY2`; `None` when it isn't active.
    pub names: Vec<Option<String>>,
    /// The arrays as `QueryDisplayConfig` gave them, kept for the apply and the restore.
    paths: Vec<Path>,
    modes: Vec<Entry>,
}

/// Whether a path is active.
fn on(path: &Path) -> bool {
    path.flags & DISPLAYCONFIG_PATH_ACTIVE != 0
}

/// The GDI device name of `path`'s source, e.g. `\\.\DISPLAY2`, with a NUL at its end.
fn gdi(path: &Path) -> Result<[u16; 32], Failure> {
    let (source, mut name) = (path.sourceInfo, DISPLAYCONFIG_SOURCE_DEVICE_NAME::default());
    let request = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
    // SAFETY: `name` is the source name request's packet.
    unsafe { info(&mut name, request, source.adapterId, source.id) }?;
    name.viewGdiDeviceName[31] = 0; // whatever the call wrote
    Ok(name.viewGdiDeviceName)
}

/// Reads the display configuration, changing nothing. The calling thread must have access to the console
/// session's input desktop: without it the display calls fail with `ERROR_ACCESS_DENIED`.
pub fn snapshot() -> Result<Snapshot, Failure> {
    let (paths, modes) = query()?;
    let mut all = Snapshot {
        paths,
        modes,
        ..Default::default()
    };
    let available = |path: &&DISPLAYCONFIG_PATH_INFO| path.targetInfo.targetAvailable.as_bool();
    for path in all.paths.iter().filter(available) {
        let key = key(path);
        let index = match all.targets.iter().position(|target| target.key == key) {
            Some(index) => index,
            None => {
                let kind = classify(path.targetInfo.adapterId)?;
                all.targets.push(Target {
                    key,
                    kind,
                    active: None,
                    offered: Vec::new(),
                });
                all.names.push(None);
                all.targets.len() - 1
            }
        };
        if on(path) {
            let name = gdi(path)?;
            // An active path whose index names no source mode isn't a configuration to decide on.
            let invalid = win32("QueryDisplayConfig", ERROR_INVALID_DATA);
            all.targets[index].active = Some(active(path, &all.modes).ok_or(invalid)?);
            all.targets[index].offered = offered(&name);
            all.names[index] = Some(text(&name));
        }
    }
    Ok(all)
}

/// `QDC_ALL_PATHS`' path and mode arrays, sized by `GetDisplayConfigBufferSizes`. A configuration that grows between
/// the two calls is sized and read again, three times in all.
fn query() -> Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>), Failure> {
    let mut tries = 0;
    loop {
        let (mut np, mut nm) = (0u32, 0u32);
        // SAFETY: both counts, of paths and of modes, are live u32s the call writes.
        let sized = unsafe { GetDisplayConfigBufferSizes(QDC_ALL_PATHS, &mut np, &mut nm) };
        check("GetDisplayConfigBufferSizes", sized)?;
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        let (to_paths, to_modes) = (paths.as_mut_ptr(), modes.as_mut_ptr());
        // SAFETY: each array holds as many elements as its count says; the counts are live u32s the call writes;
        // `QDC_ALL_PATHS` takes no topology id.
        let read = unsafe {
            QueryDisplayConfig(QDC_ALL_PATHS, &mut np, to_paths, &mut nm, to_modes, None)
        };
        tries += 1;
        if read != ERROR_INSUFFICIENT_BUFFER || tries == 3 {
            check("QueryDisplayConfig", read)?;
            // The counts now say how many elements the call filled: no more than each array holds.
            paths.truncate(np as usize);
            modes.truncate(nm as usize);
            return Ok((paths, modes));
        }
    }
}

/// A path's target as a `Key`: its adapter's LUID as one value, and its id.
fn key(path: &DISPLAYCONFIG_PATH_INFO) -> Key {
    let (luid, target) = (path.targetInfo.adapterId, path.targetInfo.id);
    let adapter = (i64::from(luid.HighPart) << 32) | i64::from(luid.LowPart);
    Key { adapter, target }
}

/// Where an active path's source sits on the desktop, and its size: the source mode that the path's index names.
/// `None` when it names no source mode.
fn active(path: &DISPLAYCONFIG_PATH_INFO, modes: &[DISPLAYCONFIG_MODE_INFO]) -> Option<Active> {
    // SAFETY: both of the union's members are one u32; read without `QDC_VIRTUAL_MODE_AWARE`, it is the index.
    let index = unsafe { path.sourceInfo.Anonymous.modeInfoIdx } as usize;
    let entry = modes.get(index)?;
    if entry.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
        return None;
    }
    // SAFETY: the entry's type says that its union holds a source mode.
    let source = unsafe { entry.Anonymous.sourceMode };
    let (width, height) = (source.width, source.height);
    let (x, y, mode) = (source.position.x, source.position.y, Mode { width, height });
    Some(Active { x, y, mode })
}

/// The configuration that an [`apply`] replaced, for [`restore`]: the arrays as its snapshot read them.
pub struct Saved(Vec<Path>, Vec<Entry>);

/// The flags for [`SetDisplayConfig`] with supplied arrays: to test them, and to set them and save them to
/// Windows' database. Never `SDC_VIRTUAL_MODE_AWARE`: the arrays are read without `QDC_VIRTUAL_MODE_AWARE`.
const VALIDATE: u32 = SDC_VALIDATE.0 | SDC_USE_SUPPLIED_DISPLAY_CONFIG.0;
const SET: u32 =
    SDC_APPLY.0 | SDC_USE_SUPPLIED_DISPLAY_CONFIG.0 | SDC_SAVE_TO_DATABASE.0 | SDC_ALLOW_CHANGES.0;

/// Makes `decision`, an `Apply` decided on the snapshot `all`, the display configuration, saved to Windows' database.
/// The arrays are validated before they are set. A new snapshot must then hold what was decided
/// ([`Decision::holds`]); if it doesn't, or a call after the validation fails, the earlier arrays are set and saved
/// again and the failure is returned, or the restore's own if that fails too, as `display::restore`
/// ([`unrestored`]). On success: the earlier configuration.
pub fn apply(all: &Snapshot, decision: &Decision) -> Result<Saved, Failure> {
    apply_shown(all, decision).map(|(saved, _)| saved)
}

/// [`apply`], and the snapshot that held with it: what the probe shows, with no read of its own to fail (#1774).
pub fn apply_shown(all: &Snapshot, decision: &Decision) -> Result<(Saved, Snapshot), Failure> {
    apply_with(all, decision, set, snapshot)
}

/// [`apply_shown`] with its calls as parameters, which the tests script: `set` is [`set`] and `read` is [`snapshot`].
fn apply_with(
    all: &Snapshot,
    decision: &Decision,
    mut set: impl FnMut(&[Path], &[Entry], u32) -> Result<(), Failure>,
    read: impl FnOnce() -> Result<Snapshot, Failure>,
) -> Result<(Saved, Snapshot), Failure> {
    let (paths, modes) = supplied(all, decision)?;
    set(&paths, &modes, VALIDATE)?;
    let saved = Saved(all.paths.clone(), all.modes.clone());
    let failure = match set(&paths, &modes, SET).and_then(|()| read()) {
        Ok(now) if decision.holds(&all.targets, &now.targets) => return Ok((saved, now)),
        Ok(_) => refused(ERROR_BAD_CONFIGURATION),
        Err(failure) => failure,
    };
    let restored = set(&saved.0, &saved.1, SET).map_err(unrestored);
    restored.and(Err(failure))
}

/// Sets and saves again the configuration that an [`apply`] replaced. A failure is `display::restore` with
/// the call's code ([`unrestored`]).
pub fn restore(saved: &Saved) -> Result<(), Failure> {
    set(&saved.0, &saved.1, SET).map_err(unrestored)
}

/// [`SetDisplayConfig`] with the supplied arrays and `flags`.
fn set(paths: &[Path], modes: &[Entry], flags: u32) -> Result<(), Failure> {
    let flags = SET_DISPLAY_CONFIG_FLAGS(flags);
    // SAFETY: the call reads the two slices, each with its length, and keeps neither.
    let status = unsafe { SetDisplayConfig(Some(paths), Some(modes), flags) };
    check("SetDisplayConfig", WIN32_ERROR(status.cast_unsigned()))
}

/// A refusal or a finding of [`apply`]'s own, with no call to name: `display::apply`, and the code that says why.
fn refused(code: WIN32_ERROR) -> Failure {
    win32(APPLY, code)
}

// Each refusal's code is the `windows` crate's constant of the error it stands for.
const _: () = assert!(
    Refusal::Mismatch.code() == ERROR_INVALID_PARAMETER.0
        && Refusal::OtherAtOrigin.code() == ERROR_NOT_SUPPORTED.0
        && Refusal::BasicModes.code() == ERROR_INVALID_DATA.0
);

/// The arrays that `decision` asks for, made from the snapshot's with no call that changes anything: the
/// virtual target's path active with its source at (0, 0) in the chosen mode; the active flag cleared on the paths to
/// the `Basic` targets to deactivate (`Only`); the `Basic` target's path active with its source at the virtual one's
/// right, (W, 0) (`Beside`). Every other path, an `Other` target's among them, is as read.
fn supplied(all: &Snapshot, decision: &Decision) -> Result<(Vec<Path>, Vec<Entry>), Failure> {
    let (invalid, refusal) = (refused(ERROR_INVALID_PARAMETER), Refusal::failure);
    let (target, mode, deactivate, beside) = decision.parts(&all.targets).map_err(refusal)?;
    let (mut paths, mut modes) = (all.paths.clone(), all.modes.clone());
    let right = i32::try_from(mode.width).map_err(|_| invalid)?;
    let index = route(&all.paths, target).ok_or(invalid)?;
    place(&mut paths[index], &mut modes, 0, Some(mode)).ok_or(invalid)?;
    let off = |path: &&mut Path| deactivate.contains(&key(path));
    for path in paths.iter_mut().filter(off) {
        path.flags &= !DISPLAYCONFIG_PATH_ACTIVE;
    }
    if let Some(basic) = beside {
        let index = route(&all.paths, basic).ok_or(invalid)?;
        // An inactive target has no current mode (#1706): the one mode that its source offers, or a refusal.
        let size = match on(&paths[index]) {
            true => None,
            false => Some(only_mode(&offered(&gdi(&paths[index])?)).map_err(refusal)?),
        };
        place(&mut paths[index], &mut modes, right, size).ok_or(invalid)?;
    }
    Ok((paths, modes))
}

/// The path that is to drive `target`: its active path if it has one, else the first listed path to it
/// whose source no other active path uses.
fn route(paths: &[Path], target: Key) -> Option<usize> {
    let source = |path: &Path| (path.sourceInfo.adapterId, path.sourceInfo.id);
    let free = |path: &Path| !paths.iter().any(|o| on(o) && source(o) == source(path));
    let to = |path: &Path| key(path) == target;
    let active = paths.iter().position(|path| to(path) && on(path));
    active.or_else(|| paths.iter().position(|path| to(path) && free(path)))
}

/// Makes `path` active with its source at (`x`, 0), in the mode `size` when one is given. An active path's source
/// mode, the entry that its index names, is changed where it is; an inactive path gets a new 32-bit source mode at
/// the end of `modes`, which needs a `size`. A path whose size changes loses its target mode's index, so that
/// Windows finds the target mode that fits the source. `None` when an active path names no source mode, or an
/// inactive one has no `size`.
fn place(path: &mut Path, modes: &mut Vec<Entry>, x: i32, size: Option<Mode>) -> Option<()> {
    let (source, was) = (path.sourceInfo, on(path));
    if !was {
        path.sourceInfo.Anonymous.modeInfoIdx = u32::try_from(modes.len()).ok()?;
        let mut entry = Entry {
            infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
            id: source.id,
            adapterId: source.adapterId,
            ..Default::default()
        };
        entry.Anonymous.sourceMode.pixelFormat = DISPLAYCONFIG_PIXELFORMAT_32BPP;
        modes.push(entry);
    }
    // SAFETY: both of the union's members are one u32; read without `QDC_VIRTUAL_MODE_AWARE`, it is the index.
    let index = unsafe { path.sourceInfo.Anonymous.modeInfoIdx } as usize;
    let is_source = |entry: &&mut Entry| entry.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
    let entry = modes.get_mut(index).filter(is_source)?;
    // SAFETY: the entry's type says that its union holds a source mode.
    let mut mode = unsafe { entry.Anonymous.sourceMode };
    let old = (mode.width, mode.height);
    let wanted = size.map(|size| (size.width, size.height));
    let new = wanted.or(was.then_some(old))?;
    ((mode.width, mode.height), mode.position) = (new, POINTL { x, y: 0 });
    entry.Anonymous.sourceMode = mode;
    path.flags |= DISPLAYCONFIG_PATH_ACTIVE;
    if new != old {
        path.targetInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
    }
    Some(())
}

/// A [`DisplayConfigGetDeviceInfo`] request's type.
type Request = DISPLAYCONFIG_DEVICE_INFO_TYPE;

/// Fills `packet` with the answer to `request` for `adapter` and, where the request takes one, the source's `id`.
///
/// # Safety
/// `T` is that request's packet: a plain structure that starts with its `DISPLAYCONFIG_DEVICE_INFO_HEADER`.
unsafe fn info<T>(packet: &mut T, request: Request, adapter: LUID, id: u32) -> Result<(), Failure> {
    let header = ptr::from_mut(packet).cast::<DISPLAYCONFIG_DEVICE_INFO_HEADER>();
    // SAFETY: `packet` is live and starts with its header, by this function's contract, and the call writes within
    // the packet's size, which the header names.
    let status = unsafe {
        (*header).r#type = request;
        (*header).size = size_of::<T>() as u32;
        (*header).adapterId = adapter;
        (*header).id = id;
        DisplayConfigGetDeviceInfo(header)
    };
    let status = WIN32_ERROR(status.cast_unsigned());
    check("DisplayConfigGetDeviceInfo", status)
}

/// The `Kind` of `adapter`, read now from its device: the interface that the display configuration names, that
/// interface's device instance, and the instance's hardware IDs and service.
fn classify(adapter: LUID) -> Result<Kind, Failure> {
    let mut name = DISPLAYCONFIG_ADAPTER_NAME::default();
    let request = DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME;
    // SAFETY: `name` is the adapter name request's packet; the request takes no id.
    unsafe { info(&mut name, request, adapter, 0) }?;
    name.adapterDevicePath[127] = 0; // whatever the call wrote
    let interface = PCWSTR(name.adapterDevicePath.as_ptr());
    // An instance ID is shorter than MAX_DEVICE_ID_LEN characters, so it fits with its NUL in that many, and the
    // element after them stays a NUL whatever the property holds.
    let mut id = [0u16; MAX_DEVICE_ID_LEN as usize + 1];
    let (mut kind, mut bytes) = (DEVPROPTYPE::default(), 2 * MAX_DEVICE_ID_LEN);
    let (key, to) = (&DEVPKEY_Device_InstanceId, Some(id.as_mut_ptr().cast()));
    // SAFETY: `interface` ends in a NUL; `to` points to more than `bytes` writable bytes; the key is a constant, and
    // the call writes `kind` and `bytes`, both live.
    let status =
        unsafe { CM_Get_Device_Interface_PropertyW(interface, key, &mut kind, to, &mut bytes, 0) };
    let read = "CM_Get_Device_Interface_PropertyW";
    config(read, status)?;
    typed(read, kind, DEVPROP_TYPE_STRING)?;
    let mut node = 0u32;
    // SAFETY: `id` ends in a NUL; `node` is a live u32 the call writes.
    let status =
        unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) };
    config("CM_Locate_DevNodeW", status)?;
    let (list, string) = (DEVPROP_TYPE_STRING_LIST, DEVPROP_TYPE_STRING);
    let ids = property(node, &DEVPKEY_Device_HardwareIds, list)?;
    let ids = ids.split(|&unit| unit == 0).filter(|id| !id.is_empty());
    let ids: Vec<String> = ids.map(String::from_utf16_lossy).collect();
    let service = text(&property(node, &DEVPKEY_Device_Service, string)?);
    Ok(Kind::classify(&ids, &service))
}

/// The device node's property `key`, of the type `expected`, as UTF-16 text that ends in a NUL: a string, or a
/// list's strings with a NUL after each. Empty when the node has no such property. The buffer holds the longest list
/// of hardware IDs that there can be, REGSTR_VAL_MAX_HCID_LEN characters, which is longer than a service's name.
fn property(node: u32, key: &DEVPROPKEY, expected: DEVPROPTYPE) -> Result<Vec<u16>, Failure> {
    let mut text = vec![0u16; REGSTR_VAL_MAX_HCID_LEN as usize + 1];
    let (mut kind, mut bytes) = (DEVPROPTYPE::default(), 2 * REGSTR_VAL_MAX_HCID_LEN);
    let to = Some(text.as_mut_ptr().cast());
    // SAFETY: `to` points to more than `bytes` writable bytes; `key` is live, and the call writes `kind` and `bytes`.
    let status = unsafe { CM_Get_DevNode_PropertyW(node, key, &mut kind, to, &mut bytes, 0) };
    match status {
        CR_NO_SUCH_VALUE => Ok(text),
        _ => {
            config("CM_Get_DevNode_PropertyW", status)?;
            typed("CM_Get_DevNode_PropertyW", kind, expected).map(|()| text)
        }
    }
}

/// `Ok` when the property that `call` read is of the type `expected`, else `call`'s failure with
/// `ERROR_INVALID_DATA`: data of another type is never read as an ID or a service's name.
fn typed(call: &'static str, kind: DEVPROPTYPE, expected: DEVPROPTYPE) -> Result<(), Failure> {
    let (same, wrong) = (kind == expected, win32(call, ERROR_INVALID_DATA));
    same.then_some(()).ok_or(wrong)
}

/// More modes than a device offers: where [`offered`] stops asking a device that never ends its list.
const MAX_MODES: u32 = 4096;

/// The distinct sizes among the modes that the source with the GDI device name `name` offers, in Windows' order, up
/// to its first [`MAX_MODES`] modes; empty when none could be read.
fn offered(name: &[u16; 32]) -> Vec<Mode> {
    let (name, mut sizes) = (PCWSTR(name.as_ptr()), Vec::new());
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // The call fails past the device's last mode, which ends the list.
    for index in (0..MAX_MODES).map(ENUM_DISPLAY_SETTINGS_MODE) {
        mode.dmDriverExtra = 0; // whatever the last call wrote: the structure has no room for driver data
        // SAFETY: `name` ends in a NUL; `mode` is a live DEVMODEW whose `dmSize` is its size, with no driver data.
        if !unsafe { EnumDisplaySettingsW(name, index, &mut mode) }.as_bool() {
            break;
        }
        let (width, height) = (mode.dmPelsWidth, mode.dmPelsHeight);
        if !sizes.contains(&Mode { width, height }) {
            sizes.push(Mode { width, height });
        }
    }
    sizes
}

/// `call`'s failure with the Win32 error code `status`.
fn win32(call: &'static str, status: WIN32_ERROR) -> Failure {
    let code = Code::Win32(status.0);
    Failure { call, code }
}

/// `Ok` for `ERROR_SUCCESS`, else `call`'s failure with the code it returned.
fn check(call: &'static str, status: WIN32_ERROR) -> Result<(), Failure> {
    let failed = status != ERROR_SUCCESS;
    failed.then(|| win32(call, status)).map_or(Ok(()), Err)
}

/// `Ok` for `CR_SUCCESS`, else `call`'s failure with the Win32 error code that CfgMgr32 maps its code to, or
/// `ERROR_INVALID_DATA` for a code it maps to none.
fn config(call: &'static str, status: CONFIGRET) -> Result<(), Failure> {
    // SAFETY: the call takes two values and no pointer.
    let code = WIN32_ERROR(unsafe { CM_MapCrToWin32Err(status, ERROR_INVALID_DATA.0) });
    let failed = status != CR_SUCCESS;
    failed.then(|| win32(call, code)).map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A path from `adapter`'s `source` to its `target`: available, inactive and with no mode.
    fn path(adapter: u32, source: u32, target: u32) -> Path {
        let mut path = Path::default();
        (path.sourceInfo.adapterId.LowPart, path.sourceInfo.id) = (adapter, source);
        (path.targetInfo.adapterId.LowPart, path.targetInfo.id) = (adapter, target);
        path.sourceInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
        path.targetInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
        path.targetInfo.targetAvailable = true.into();
        path
    }

    /// An adapter's number and kind and, when its one path is active, its source's x and mode.
    type Adapter = (u32, Kind, Option<(i32, &'static str)>);
    const BASIC: Adapter = (1, Kind::Basic, Some((0, "800x600")));
    const VIRTUAL: Adapter = (2, Kind::Virtual, Some((800, "800x600")));
    const OFF: Adapter = (1, Kind::Basic, None);
    const PRIMARY: Adapter = (2, Kind::Virtual, Some((0, "1920x1080")));

    /// A snapshot that no call read: per entry one path, from the adapter's source 0 to its target 0. An active
    /// path's target mode index is its adapter's number.
    fn snapshot_of(entries: &[Adapter]) -> Snapshot {
        let mut all = Snapshot::default();
        for &(adapter, kind, placed) in entries {
            let mut path = path(adapter, 0, 0);
            if let Some((x, mode)) = placed {
                place(&mut path, &mut all.modes, x, Mode::parse(mode)).unwrap();
                path.targetInfo.Anonymous.modeInfoIdx = adapter;
            }
            all.targets.push(Target {
                key: key(&path),
                kind,
                active: active(&path, &all.modes),
                offered: Vec::new(),
            });
            all.names.push(None);
            all.paths.push(path);
        }
        all
    }

    /// `Apply` at 1920x1080 with adapter 2's target as the virtual one, and these adapters' targets.
    fn decision(deactivate: &[u32], beside: Option<u32>) -> Decision {
        let key = |adapter: u32| key(&path(adapter, 0, 0));
        Decision::Apply {
            target: key(2),
            mode: Mode::parse("1920x1080").unwrap(),
            deactivate: deactivate.iter().copied().map(key).collect(),
            beside: beside.map(key),
            kept: 0,
        }
    }

    /// Each path as the arrays have it: `off` or its source's place and mode, then its target mode's index, -1 for
    /// none.
    fn views((paths, modes): &(Vec<Path>, Vec<Entry>)) -> Vec<String> {
        let view = |path: &Path| {
            // SAFETY: both of the union's members are one u32.
            let target = unsafe { path.targetInfo.Anonymous.modeInfoIdx }.cast_signed();
            let placed = active(path, modes).filter(|_| on(path));
            let shown = placed.map(|a| format!("{},{} {} {target}", a.x, a.y, a.mode));
            shown.unwrap_or(format!("off {target}"))
        };
        paths.iter().map(view).collect()
    }

    /// Changing nothing, on snapshots that no call read: `apply` refuses, before any `SetDisplayConfig` call (one
    /// would panic here), a decision that names a target the snapshot doesn't hold, one that would deactivate a target
    /// that isn't `Basic`, one that isn't an `Apply`, and any while an active `Other` target is at the origin (#1706).
    #[test]
    fn apply_refuses_before_any_call() {
        let no_call = |_: &[Path], _: &[Entry], _| panic!("a SetDisplayConfig call");
        let with = |all: Snapshot, decision| apply_with(&all, &decision, no_call, snapshot);
        let refusal = |entries: &[Adapter], decision| with(snapshot_of(entries), decision).err();
        let invalid = Some(refused(ERROR_INVALID_PARAMETER));
        assert_eq!(refusal(&[BASIC], decision(&[1], None)), invalid);
        assert_eq!(refusal(&[BASIC, VIRTUAL], decision(&[3], None)), invalid);
        assert_eq!(refusal(&[BASIC, VIRTUAL], decision(&[2], None)), invalid);
        assert_eq!(refusal(&[BASIC, VIRTUAL], Decision::Nothing), invalid);
        let gpu = (3, Kind::Other, Some((0, "1920x1080")));
        let unsupported = Some(refused(ERROR_NOT_SUPPORTED));
        assert_eq!(refusal(&[VIRTUAL, gpu], decision(&[], None)), unsupported);
    }

    /// No call: the virtual path becomes the primary one in the chosen mode, its target mode left to Windows. Only
    /// the `Basic` path is switched off (`Only`) or moved to its right in its own mode (`Beside`), and the `Other`
    /// path stays as read.
    #[test]
    fn the_supplied_arrays_change_only_the_virtual_and_the_basic_paths() {
        let all = snapshot_of(&[BASIC, VIRTUAL, (3, Kind::Other, Some((-1920, "1920x1080")))]);
        let (virt, gpu) = ("0,0 1920x1080 -1", "-1920,0 1920x1080 3");
        let only = supplied(&all, &decision(&[1], None)).unwrap();
        assert_eq!(views(&only), ["off 1", virt, gpu]);
        let beside = supplied(&all, &decision(&[], Some(1))).unwrap();
        assert_eq!(views(&beside), ["1920,0 800x600 1", virt, gpu]);
        assert_eq!((only.1.len(), beside.1.len()), (3, 3));
    }

    /// No call: an inactive target gets the first listed path to it whose source no active path uses, and a new
    /// 32-bit source mode at the end of the mode array; an active path to it is taken before any other.
    #[test]
    fn an_inactive_target_gets_a_free_source_and_a_new_source_mode() {
        let mut all = snapshot_of(&[BASIC, (2, Kind::Virtual, None)]);
        // Adapter 2's source 0 drives its target 7, so the path from it to target 0 isn't free; source 1's is.
        let mut busy = path(2, 0, 7);
        busy.flags = DISPLAYCONFIG_PATH_ACTIVE;
        all.paths.splice(1.., [busy, path(2, 0, 0), path(2, 1, 0)]);
        let arrays = supplied(&all, &decision(&[1], None)).unwrap();
        assert_eq!(views(&arrays)[2..], ["off -1", "0,0 1920x1080 -1"]);
        let entry = arrays.1[1];
        // SAFETY: `place` made the entry a source mode.
        let format = unsafe { entry.Anonymous.sourceMode }.pixelFormat;
        let made = (arrays.1.len(), entry.id, entry.adapterId.LowPart, format);
        assert_eq!(made, (2, 1, 2, DISPLAYCONFIG_PIXELFORMAT_32BPP));
        all.paths[2].flags = DISPLAYCONFIG_PATH_ACTIVE;
        assert_eq!(route(&all.paths, key(&path(2, 0, 0))), Some(2));
        assert_eq!(route(&all.paths, key(&path(2, 0, 9))), None);
    }

    /// No call, with `SetDisplayConfig`'s results and the read-back scripted: the arrays are validated (0x60) before
    /// they are set and saved (0x6A0, never `SDC_VIRTUAL_MODE_AWARE`), with the `Basic` path off. A failed validation
    /// sets nothing. A failed set, or a read-back that isn't what was decided, sets the earlier arrays again, with
    /// the `Basic` path on, and a restore that fails too returns its own failure, as `display::restore` (#1706).
    #[test]
    fn apply_validates_first_and_puts_back_what_fails_or_isnt_what_was_decided() {
        let (all, only) = (snapshot_of(&[BASIC, VIRTUAL]), decision(&[1], None));
        let expect = |results: &[WIN32_ERROR], now: &[Adapter], failure, sets: &[(u32, bool)]| {
            let (mut calls, mut results) = (Vec::new(), results.iter().copied());
            let set = |paths: &[Path], _: &[Entry], flags| {
                calls.push((flags, on(&paths[0])));
                check("SetDisplayConfig", results.next().unwrap_or(ERROR_SUCCESS))
            };
            let applied = apply_with(&all, &only, set, || Ok(snapshot_of(now)));
            assert_eq!((applied.err(), &calls[..]), (failure, sets));
        };
        let (ok, invalid, general) = (ERROR_SUCCESS, ERROR_INVALID_PARAMETER, ERROR_GEN_FAILURE);
        let denied = ERROR_ACCESS_DENIED;
        let set = |code| Some(win32("SetDisplayConfig", code));
        let back = [(0x60, false), (0x6A0, false), (0x6A0, true)];
        expect(&[], &[OFF, PRIMARY], None, &back[..2]);
        expect(&[invalid], &[OFF, PRIMARY], set(invalid), &back[..1]);
        expect(&[ok, general], &[OFF, PRIMARY], set(general), &back);
        let other = Some(refused(ERROR_BAD_CONFIGURATION));
        expect(&[], &[BASIC, VIRTUAL], other, &back);
        let restore = Some(win32("display::restore", denied));
        expect(&[ok, ok, denied], &[BASIC, VIRTUAL], restore, &back);
        expect(&[ok, general, denied], &[OFF, PRIMARY], restore, &back);
    }

    /// No call: a scripted apply that holds returns the snapshot that its read gave, with the earlier arrays (#1774).
    #[test]
    fn an_apply_returns_the_snapshot_that_held() {
        let (all, only) = (snapshot_of(&[BASIC, VIRTUAL]), decision(&[1], None));
        let read = || Ok(snapshot_of(&[OFF, PRIMARY]));
        let (saved, shown) = apply_with(&all, &only, |_, _, _| Ok(()), read).unwrap();
        let active = |all: &Snapshot| {
            all.targets
                .iter()
                .map(|t| t.active.is_some())
                .collect::<Vec<_>>()
        };
        assert_eq!(active(&shown), [false, true]);
        assert_eq!(saved.0.len(), all.paths.len());
    }

    /// On Windows only, on a desktop, and reading only, so nothing on the machine changes: no two targets share a
    /// key, and exactly the active ones name their source.
    #[test]
    fn snapshot_lists_each_available_target_once() {
        let all = super::snapshot().unwrap();
        let keys: Vec<_> = all.targets.iter().map(|target| target.key).collect();
        let twice = (1..keys.len()).any(|index| keys[..index].contains(&keys[index]));
        assert!(!twice, "a target is listed twice: {keys:?}");
        let active = all.targets.iter().map(|target| target.active.is_some());
        assert!(active.eq(all.names.iter().map(Option::is_some)));
    }
}
