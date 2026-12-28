//! The files of a drag as other programs ask for them.

use std::{mem::ManuallyDrop, os::windows::ffi::OsStrExt as _, path::PathBuf};

use windows::{
    Win32::{
        Foundation::{
            DV_E_FORMATETC, E_NOTIMPL, E_OUTOFMEMORY, GlobalFree, HGLOBAL,
            OLE_E_ADVISENOTSUPPORTED, S_OK,
        },
        System::{
            Com::{
                DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject,
                IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0,
                TYMED_HGLOBAL,
            },
            DataExchange::RegisterClipboardFormatW,
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            Ole::{CF_HDROP, DROPEFFECT_COPY},
        },
        UI::Shell::{CFSTR_PREFERREDDROPEFFECT, DROPFILES, SHCreateStdEnumFmtEtc},
    },
    core::{BOOL, HRESULT, PCWSTR, Ref, Result, implement, w},
};

/// By this the window knows a drag of its own and takes no part in it. The
/// drop target in `crates/gpui-windows` asks for the same name.
const OURS: PCWSTR = w!("GPUI Drag From This App");

/// Everything is ready from the start, as a target may ask at any time, and
/// often.
#[implement(IDataObject)]
pub struct Files {
    formats: Vec<(u16, Vec<u8>)>,
}

impl Files {
    pub fn new(files: &[PathBuf]) -> Self {
        // SAFETY: plain calls with names that live as long as the program.
        let (preferred, ours) = unsafe {
            (
                RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT),
                RegisterClipboardFormatW(OURS),
            )
        };
        let copy = DROPEFFECT_COPY.0.to_le_bytes().to_vec();
        Self {
            formats: vec![
                (CF_HDROP.0, file_list(files)),
                (preferred as u16, copy),
                (ours as u16, vec![1]),
            ],
        }
    }

    fn find(&self, wanted: *const FORMATETC) -> Option<&[u8]> {
        // SAFETY: the caller gives a whole struct or nothing.
        let wanted = unsafe { wanted.as_ref() }?;
        let fits =
            wanted.dwAspect == DVASPECT_CONTENT.0 && wanted.tymed & TYMED_HGLOBAL.0 as u32 != 0;
        let (_, bytes) = self
            .formats
            .iter()
            .find(|(format, _)| fits && *format == wanted.cfFormat)?;
        Some(bytes)
    }
}

/// What `CF_HDROP` holds: a header, each path with a zero, and one more zero.
fn file_list(files: &[PathBuf]) -> Vec<u8> {
    let head = size_of::<DROPFILES>();
    let mut bytes = vec![0; head];
    bytes[..4].copy_from_slice(&(head as u32).to_le_bytes());
    // The last field says that the letters are wide.
    bytes[head - 4..].copy_from_slice(&1u32.to_le_bytes());
    for file in files {
        let letters = file.as_os_str().encode_wide().chain([0]);
        bytes.extend(letters.flat_map(u16::to_le_bytes));
    }
    bytes.extend([0; 2]);
    bytes
}

/// Memory for the one who asks, who also frees it.
fn give(bytes: &[u8]) -> Result<HGLOBAL> {
    // SAFETY: as many bytes are written as were asked for, while it is locked.
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
        let at = GlobalLock(memory).cast::<u8>();
        if at.is_null() {
            let _ = GlobalFree(Some(memory));
            return Err(E_OUTOFMEMORY.into());
        }
        at.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
        // It gives an error also when all is well.
        let _ = GlobalUnlock(memory);
        Ok(memory)
    }
}

#[allow(non_snake_case)]
impl IDataObject_Impl for Files_Impl {
    fn GetData(&self, wanted: *const FORMATETC) -> Result<STGMEDIUM> {
        let bytes = self.find(wanted).ok_or(DV_E_FORMATETC)?;
        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 {
                hGlobal: give(bytes)?,
            },
            pUnkForRelease: ManuallyDrop::new(None),
        })
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, wanted: *const FORMATETC) -> HRESULT {
        match self.find(wanted) {
            Some(_) => S_OK,
            None => DV_E_FORMATETC,
        }
    }

    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, _: *mut FORMATETC) -> HRESULT {
        E_NOTIMPL
    }

    fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, direction: u32) -> Result<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        let formats = self.formats.iter().map(|(format, _)| FORMATETC {
            cfFormat: *format,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        });
        // SAFETY: Windows copies the list.
        unsafe { SHCreateStdEnumFmtEtc(&formats.collect::<Vec<_>>()) }
    }

    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<IAdviseSink>) -> Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _: u32) -> Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::{
        System::Ole::ReleaseStgMedium,
        UI::Shell::{DragQueryFileW, HDROP},
    };

    use super::*;
    use crate::platform::drag_out::ALLOWED;

    fn wanted(format: u16) -> FORMATETC {
        FORMATETC {
            cfFormat: format,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        }
    }

    /// Read as a target does it: through COM and by the functions of Windows.
    #[test]
    fn a_target_gets_the_paths_and_may_only_copy() {
        let files = [
            PathBuf::from(r"C:\Videos\Big Buck Bunny.mp4"),
            PathBuf::from(r"D:\Видео\Müller – 東京 🎬.mov"),
        ];
        let data: IDataObject = Files::new(&files).into();
        // SAFETY: each medium is read as what it was asked for, and freed once.
        unsafe {
            assert_eq!(data.QueryGetData(&wanted(CF_HDROP.0)), S_OK);
            let mut list = data.GetData(&wanted(CF_HDROP.0)).unwrap();
            let drop = HDROP(list.u.hGlobal.0);
            let count = DragQueryFileW(drop, u32::MAX, None);
            let read = (0..count).map(|ix| {
                let mut text = [0; 260];
                let length = DragQueryFileW(drop, ix, Some(&mut text)) as usize;
                PathBuf::from(String::from_utf16(&text[..length]).unwrap())
            });
            assert_eq!(read.collect::<Vec<_>>(), files);
            ReleaseStgMedium(&mut list);

            let preferred = RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT) as u16;
            let mut effect = data.GetData(&wanted(preferred)).unwrap();
            let at = GlobalLock(effect.u.hGlobal).cast::<u32>();
            assert_eq!(*at, DROPEFFECT_COPY.0);
            let _ = GlobalUnlock(effect.u.hGlobal);
            ReleaseStgMedium(&mut effect);
        }
        assert_eq!(ALLOWED, DROPEFFECT_COPY);
    }
}
