use crate::{
    gui::view,
    jobs::{Snapshot, Status},
};
use std::{
    ffi::c_void,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, RPC_E_CHANGED_MODE},
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        UI::Shell::{
            TBPF_ERROR, TBPF_INDETERMINATE, TBPF_NOPROGRESS, TBPF_NORMAL, TBPF_PAUSED, TBPFLAG,
            TaskbarList,
        },
    },
    core::{GUID, HRESULT, IUnknown_Vtbl},
};

const IID_TASKBAR_LIST3: GUID = GUID::from_u128(0xea1afb91_9e28_4b86_90e9_9e9f8a5eefaf);
type Ptr = *mut c_void;

#[repr(C)]
struct Table {
    unknown: IUnknown_Vtbl,
    init: unsafe extern "system" fn(Ptr) -> HRESULT,
    tabs: [Ptr; 4],
    fullscreen: Ptr,
    value: unsafe extern "system" fn(Ptr, HWND, u64, u64) -> HRESULT,
    state: unsafe extern "system" fn(Ptr, HWND, TBPFLAG) -> HRESULT,
}

struct List {
    ptr: Ptr,
    uninitialize: bool,
}

impl List {
    fn create() -> Option<Self> {
        unsafe {
            let hr = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
            if hr < 0 && hr != RPC_E_CHANGED_MODE {
                return None;
            }
            let mut list = Self {
                ptr: null_mut(),
                uninitialize: hr >= 0,
            };
            if CoCreateInstance(
                &TaskbarList,
                null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_TASKBAR_LIST3,
                &mut list.ptr,
            ) < 0
                || list.ptr.is_null()
                || (list.table().init)(list.ptr) < 0
            {
                return None;
            }
            Some(list)
        }
    }

    fn table(&self) -> &Table {
        unsafe { &**self.ptr.cast::<*const Table>() }
    }
}

impl Drop for List {
    fn drop(&mut self) {
        unsafe {
            if !self.ptr.is_null() {
                (self.table().unknown.Release)(self.ptr);
            }
            if self.uninitialize {
                CoUninitialize();
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Taskbar {
    list: Option<List>,
    last: Option<(HWND, TBPFLAG, Option<u32>)>,
}

impl Taskbar {
    pub(super) fn recreated(&mut self) {
        *self = Self::default();
    }

    pub(super) fn update(&mut self, hwnd: HWND, snapshot: Option<&Snapshot>) {
        let next = snapshot.and_then(|s| {
            let state = match s.status {
                Status::Completed | Status::Cancelled => return None,
                Status::Failed => TBPF_ERROR,
                Status::Paused | Status::Waiting => TBPF_PAUSED,
                _ if s.conflict.is_some() => TBPF_PAUSED,
                _ if !s.totals_known => TBPF_INDETERMINATE,
                _ => TBPF_NORMAL,
            };
            Some((hwnd, state, s.totals_known.then(|| view::position(s))))
        });
        if self.last == next {
            return;
        }
        let previous = std::mem::replace(&mut self.last, next);
        if previous.is_none() {
            self.list = List::create();
        }
        let Some(list) = &self.list else { return };
        let table = list.table();
        unsafe {
            if let Some((old, ..)) = previous
                && (old != hwnd || next.is_none())
            {
                (table.state)(list.ptr, old, TBPF_NOPROGRESS);
            }
            let Some((_, state, value)) = next else {
                self.list = None;
                return;
            };
            let previous = previous.filter(|old| old.0 == hwnd);
            if let Some(n) = value
                && previous.and_then(|old| old.2) != value
            {
                (table.value)(list.ptr, hwnd, u64::from(n), 1000);
            }
            if previous.map(|old| old.1) != Some(state) {
                (table.state)(list.ptr, hwnd, state);
            }
        }
    }
}
