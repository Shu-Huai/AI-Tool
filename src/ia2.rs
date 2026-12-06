use crate::selection::{Outcome, Selection};
use std::ffi::c_void;
use windows::core::{IUnknown, IUnknown_Vtbl, Interface, BSTR, GUID, HRESULT};
use windows::Win32::Foundation::POINT;
use windows::Win32::System::Com::IServiceProvider;
use windows::Win32::System::Variant::{VariantClear, VariantToInt32, VARIANT, VT_I4};
use windows::Win32::UI::Accessibility::{AccessibleObjectFromPoint, IAccessible};
use windows_sys::Win32::UI::WindowsAndMessaging::STATE_SYSTEM_PROTECTED;

#[repr(transparent)]
#[derive(Clone)]
struct AccessibleText(IUnknown);

// Prefix of IAccessibleText, in the order of LinuxA11y's AccessibleText.idl.
#[repr(C)]
struct AccessibleTextVtbl {
    base: IUnknown_Vtbl,
    add_selection: usize,
    attributes: usize,
    caret_offset: usize,
    character_extents: usize,
    selection_count: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT,
    offset_at_point: usize,
    selection: unsafe extern "system" fn(*mut c_void, i32, *mut i32, *mut i32) -> HRESULT,
    text: unsafe extern "system" fn(*mut c_void, i32, i32, *mut BSTR) -> HRESULT,
}

unsafe impl Interface for AccessibleText {
    type Vtable = AccessibleTextVtbl;
    const IID: GUID = GUID::from_u128(0x24fd2ffb_3aad_4a08_8335_a3ad89c0fb4b);
}

#[repr(transparent)]
#[derive(Clone)]
struct Accessible2(IUnknown);

unsafe impl Interface for Accessible2 {
    // Only IUnknown methods and QueryInterface are used on this interface.
    type Vtable = IUnknown_Vtbl;
    const IID: GUID = GUID::from_u128(0xe89f726e_c4f4_4c19_bb19_b647d7fa8478);
}

pub(crate) unsafe fn capture(x: i32, y: i32) -> Option<Outcome> {
    let mut object = None;
    let mut child = VARIANT::default();
    let hit = AccessibleObjectFromPoint(POINT { x, y }, &mut object, &mut child);
    let (object, child_id) = (object, VariantToInt32(&child).ok());
    let _ = VariantClear(&mut child);
    hit.ok()?;
    capture_object(object?, child_id?)
}

pub(crate) unsafe fn capture_object(mut element: IAccessible, child_id: i32) -> Option<Outcome> {
    if is_protected(&element, child_id)? {
        return Some(Outcome::Protected);
    }
    if child_id != 0 {
        if let Ok(child) = element
            .get_accChild(&child_variant(child_id))
            .and_then(|child| child.cast())
        {
            element = child;
        }
    }

    for _ in 0..6 {
        if is_protected(&element, 0)? {
            return Some(Outcome::Protected);
        }
        let text = element.cast::<AccessibleText>().or_else(|_| {
            let provider = element.cast::<IServiceProvider>()?;
            provider
                .QueryService::<AccessibleText>(&IAccessible::IID)
                .or_else(|_| {
                    provider
                        .QueryService::<Accessible2>(&IAccessible::IID)?
                        .cast()
                })
        });
        if let Some(text) = text.ok().and_then(|text| read_ranges(&text)) {
            return Some(Outcome::Found(Selection {
                text,
                anchor: None,
                method: "IA2",
            }));
        }
        let parent: IAccessible = element.accParent().ok()?.cast().ok()?;
        if parent == element {
            return None;
        }
        element = parent;
    }
    None
}

unsafe fn is_protected(element: &IAccessible, child: i32) -> Option<bool> {
    let mut state = element.get_accState(&child_variant(child)).ok()?;
    let bits = VariantToInt32(&state).ok();
    let _ = VariantClear(&mut state);
    bits.map(|bits| (bits as u32) & STATE_SYSTEM_PROTECTED != 0)
}

fn child_variant(id: i32) -> VARIANT {
    let mut variant = VARIANT::default();
    unsafe {
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_I4;
        inner.Anonymous.lVal = id;
    }
    variant
}

unsafe fn read_ranges(text: &AccessibleText) -> Option<String> {
    let methods = text.vtable();
    let source = text.as_raw();
    let mut count = 0;
    (methods.selection_count)(source, &mut count).ok().ok()?;
    let mut ranges = Vec::new();
    for index in 0..count.min(16) {
        let (mut start, mut end) = (0, 0);
        if !(methods.selection)(source, index, &mut start, &mut end).is_ok()
            || start < 0
            || start >= end
        {
            continue;
        }
        let mut value = BSTR::new();
        let limit = end.min(start.saturating_add(16_384));
        if (methods.text)(source, start, limit, &mut value).is_ok() {
            let value = value.to_string();
            if !value.trim().is_empty() {
                ranges.push(value);
            }
        }
    }
    (!ranges.is_empty()).then(|| ranges.join("\n"))
}
