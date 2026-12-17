//! Drag-out of files into Explorer and DCCs (Windows OLE drag and drop).
//!
//! The shell builds the data object (`SHCreateDataObject` with absolute
//! PIDLs, which carries `CF_HDROP` and the shell ID list) and runs the modal
//! drag loop with its default drop source (`SHDoDragDrop`). Call it on the UI
//! thread while the left mouse button is held, outside any UI state borrow:
//! the loop pumps the thread's window messages until the button is released.

use std::path::PathBuf;

/// What the drop target did with the files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragOutcome {
    Copied,
    Moved,
    Linked,
    /// Dropped nowhere, or cancelled with Escape.
    Cancelled,
}

/// Keeps the paths that exist; the drag source refuses missing files.
pub fn existing_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for p in paths {
        if p.exists() && !out.contains(p) {
            out.push(p.clone());
        }
    }
    out
}

/// The deepest folder that contains every path (None for no paths or
/// paths on different drives).
pub fn common_parent(paths: &[PathBuf]) -> Option<PathBuf> {
    let mut parent = paths.first()?.parent()?.to_path_buf();
    for p in &paths[1..] {
        while !p.starts_with(&parent) {
            parent = parent.parent()?.to_path_buf();
        }
    }
    Some(parent)
}

/// An RGBA8 picture shown under the cursor during the drag (the card's
/// thumbnail, as the original snapshots the card with `grabToImage`).
#[derive(Debug, Clone)]
pub struct DragImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl DragImage {
    /// Premultiplied BGRA rows, top-down, as a 32-bit DIB section wants them.
    pub fn to_premultiplied_bgra(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.rgba.len());
        for px in self.rgba.chunks_exact(4) {
            let a = px[3] as u32;
            let m = |c: u8| ((c as u32 * a + 127) / 255) as u8;
            out.extend_from_slice(&[m(px[2]), m(px[1]), m(px[0]), px[3]]);
        }
        out
    }
}

#[cfg(windows)]
pub fn drag_files(paths: &[PathBuf]) -> crate::Result<DragOutcome> {
    drag_files_with_image(paths, None)
}

/// Attaches `image` to the data object through the shell's
/// `IDragSourceHelper`. Failures are ignored: the drag then shows the
/// shell's default image.
#[cfg(windows)]
unsafe fn attach_drag_image(obj: *mut core::ffi::c_void, image: &DragImage) {
    use windows_sys::Win32::Foundation::{POINT, SIZE};
    use windows_sys::Win32::Graphics::Gdi::{BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, DeleteObject};
    use windows_sys::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows_sys::Win32::UI::Shell::SHDRAGIMAGE;
    use windows_sys::core::GUID;
    const CLSID_DRAGDROPHELPER: GUID = GUID::from_u128(0x4657278a_411b_11d2_839a_00c04fd918d0);
    const IID_IDRAGSOURCEHELPER: GUID = GUID::from_u128(0xde5bf786_477a_11d2_839d_00c04fd918d0);
    if image.width == 0 || image.height == 0 || image.rgba.len() != (image.width * image.height * 4) as usize {
        return;
    }
    // SAFETY: standard COM/GDI calls; the bitmap is owned by the helper after
    // a successful InitializeFromBitmap and deleted by us otherwise.
    unsafe {
        let mut helper: *mut core::ffi::c_void = std::ptr::null_mut();
        if CoCreateInstance(&CLSID_DRAGDROPHELPER, std::ptr::null_mut(), CLSCTX_INPROC_SERVER, &IID_IDRAGSOURCEHELPER, &mut helper) < 0
            || helper.is_null()
        {
            return;
        }
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: image.width as i32,
            biHeight: -(image.height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let hbmp = CreateDIBSection(std::ptr::null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if !hbmp.is_null() && !bits.is_null() {
            let data = image.to_premultiplied_bgra();
            std::ptr::copy_nonoverlapping(data.as_ptr(), bits as *mut u8, data.len());
            let shdi = SHDRAGIMAGE {
                sizeDragImage: SIZE { cx: image.width as i32, cy: image.height as i32 },
                ptOffset: POINT { x: image.width as i32 / 2, y: image.height as i32 / 2 },
                hbmpDragImage: hbmp,
                crColorKey: 0xffff_ffff,
            };
            type InitFn = unsafe extern "system" fn(*mut core::ffi::c_void, *const SHDRAGIMAGE, *mut core::ffi::c_void) -> i32;
            let vtbl = *(helper as *const *const usize);
            let init: InitFn = std::mem::transmute(*vtbl.add(3));
            if init(helper, &shdi, obj) < 0 {
                DeleteObject(hbmp);
            }
        }
        release(helper);
    }
}

/// Like [`drag_files`], with an optional drag image.
#[cfg(windows)]
pub fn drag_files_with_image(paths: &[PathBuf], image: Option<&DragImage>) -> crate::Result<DragOutcome> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, OleInitialize, OleUninitialize};
    use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows_sys::Win32::UI::Shell::{ILCreateFromPathW, ILFindChild, ILFree, SHCreateDataObject, SHDoDragDrop};
    use windows_sys::core::GUID;

    const IID_IDATAOBJECT: GUID = GUID::from_u128(0x0000010e_0000_0000_c000_000000000046);
    const DRAGDROP_S_DROP: i32 = 0x0004_0100;

    let paths = existing_paths(paths);
    if paths.is_empty() {
        return Err(crate::FileOpError::NotFound(PathBuf::new()));
    }
    let err = |what: &str, hr: i32| crate::FileOpError::Io(std::io::Error::other(format!("{what} failed: HRESULT 0x{hr:08x}")));

    // SAFETY: every pointer passed below is either null, a NUL-terminated
    // wide string that outlives the call, or a value returned by the shell
    // that is freed exactly once at the end.
    unsafe {
        let ole = OleInitialize(std::ptr::null());
        let mut pidls: Vec<*mut ITEMIDLIST> = Vec::with_capacity(paths.len());
        for p in &paths {
            let wide: Vec<u16> = dunce::simplified(p).as_os_str().encode_wide().chain(Some(0)).collect();
            let pidl = ILCreateFromPathW(wide.as_ptr());
            if !pidl.is_null() {
                pidls.push(pidl);
            }
        }
        // The shell data object wants the items relative to their common
        // parent folder (as IShellFolder::GetUIObjectOf would build it);
        // Explorer refuses a drop of desktop-relative absolute PIDLs.
        let parent_pidl = common_parent(&paths)
            .map(|d| {
                let wide: Vec<u16> = dunce::simplified(&d).as_os_str().encode_wide().chain(Some(0)).collect();
                ILCreateFromPathW(wide.as_ptr())
            })
            .unwrap_or(std::ptr::null_mut());
        let children: Vec<*const ITEMIDLIST> = if parent_pidl.is_null() {
            pidls.iter().map(|p| *p as *const ITEMIDLIST).collect()
        } else {
            pidls.iter().map(|p| ILFindChild(parent_pidl, *p) as *const ITEMIDLIST).collect()
        };
        let result = if pidls.is_empty() {
            Err(crate::FileOpError::NotFound(paths[0].clone()))
        } else if children.iter().any(|c| c.is_null()) {
            Err(err("ILFindChild", -1))
        } else {
            let mut obj: *mut core::ffi::c_void = std::ptr::null_mut();
            let hr = SHCreateDataObject(
                parent_pidl,
                children.len() as u32,
                children.as_ptr(),
                std::ptr::null_mut(),
                &IID_IDATAOBJECT,
                &mut obj,
            );
            if hr < 0 || obj.is_null() {
                Err(err("SHCreateDataObject", hr))
            } else {
                if let Some(image) = image {
                    attach_drag_image(obj, image);
                }
                let mut effect: DROPEFFECT = 0;
                let hr = SHDoDragDrop(
                    std::ptr::null_mut(),
                    obj,
                    std::ptr::null_mut(),
                    DROPEFFECT_COPY | DROPEFFECT_LINK,
                    &mut effect,
                );
                release(obj);
                if hr < 0 {
                    Err(err("SHDoDragDrop", hr))
                } else if hr != DRAGDROP_S_DROP || effect == 0 {
                    Ok(DragOutcome::Cancelled)
                } else if effect & DROPEFFECT_MOVE != 0 {
                    Ok(DragOutcome::Moved)
                } else if effect & DROPEFFECT_COPY != 0 {
                    Ok(DragOutcome::Copied)
                } else {
                    Ok(DragOutcome::Linked)
                }
            }
        };
        for pidl in pidls {
            ILFree(pidl);
        }
        if !parent_pidl.is_null() {
            ILFree(parent_pidl);
        }
        if ole >= 0 {
            OleUninitialize();
        }
        result
    }
}

/// `IUnknown::Release` through the COM vtable (slot 2).
#[cfg(windows)]
unsafe fn release(obj: *mut core::ffi::c_void) {
    type ReleaseFn = unsafe extern "system" fn(*mut core::ffi::c_void) -> u32;
    // SAFETY: `obj` is a live COM interface pointer; its first word is the vtable.
    unsafe {
        let vtbl = *(obj as *const *const usize);
        let f: ReleaseFn = std::mem::transmute(*vtbl.add(2));
        f(obj);
    }
}

/// Drag-out is only implemented with Windows OLE.
#[cfg(not(windows))]
pub fn drag_files(_paths: &[PathBuf]) -> crate::Result<DragOutcome> {
    Err(crate::FileOpError::Io(std::io::Error::other("drag-out is only supported on Windows")))
}

#[cfg(not(windows))]
pub fn drag_files_with_image(paths: &[PathBuf], _image: Option<&DragImage>) -> crate::Result<DragOutcome> {
    drag_files(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_paths_drops_missing_and_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.fbx");
        std::fs::write(&a, "x").unwrap();
        let got = existing_paths(&[a.clone(), dir.path().join("gone.fbx"), a.clone()]);
        assert_eq!(got, vec![a]);
    }

    #[test]
    fn drag_image_is_premultiplied_bgra() {
        let img = DragImage { width: 1, height: 2, rgba: vec![255, 0, 0, 255, 200, 100, 50, 0] };
        assert_eq!(img.to_premultiplied_bgra(), vec![0, 0, 255, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn common_parent_of_asset_files() {
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(common_parent(&[p(r"C:\lib\a\x.jpg"), p(r"C:\lib\a\y.jpg")]), Some(p(r"C:\lib\a")));
        assert_eq!(common_parent(&[p(r"C:\lib\a\x.fbx"), p(r"C:\lib\a\tex\y.jpg")]), Some(p(r"C:\lib\a")));
        assert_eq!(common_parent(&[]), None);
    }

    #[test]
    fn drag_without_files_is_an_error() {
        assert!(drag_files(&[]).is_err());
    }
}
