use crate::selection::{Outcome, Selection};
use std::ffi::c_void;
use std::time::{Duration, Instant};
use windows::core::{IUnknown, IUnknown_Vtbl, Interface, BSTR, GUID, HRESULT};
use windows::Win32::Foundation::POINT;
use windows::Win32::System::Com::IServiceProvider;
use windows::Win32::System::Variant::{VariantClear, VariantToInt32, VARIANT, VT_I4};
use windows::Win32::UI::Accessibility::{
    AccessibleObjectFromPoint, IAccessible, ROLE_SYSTEM_DOCUMENT, ROLE_SYSTEM_GROUPING,
    ROLE_SYSTEM_LISTITEM, ROLE_SYSTEM_ROW, ROLE_SYSTEM_TABLE, ROLE_SYSTEM_TEXT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{STATE_SYSTEM_PROTECTED, STATE_SYSTEM_READONLY};

#[repr(transparent)]
#[derive(Clone)]
struct AccessibleText(IUnknown);

// In vtable order as defined in LinuxA11y's AccessibleText.idl.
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
    text_before_offset: usize,
    text_after_offset: usize,
    text_at_offset: usize,
    remove_selection: usize,
    set_caret_offset: usize,
    set_selection: usize,
    character_count: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT,
    scroll_substring_to: usize,
    scroll_substring_to_point: usize,
    new_text: usize,
    old_text: usize,
}

unsafe impl Interface for AccessibleText {
    type Vtable = AccessibleTextVtbl;
    const IID: GUID = GUID::from_u128(0x24fd2ffb_3aad_4a08_8335_a3ad89c0fb4b);
}

#[repr(transparent)]
#[derive(Clone)]
struct AccessibleHypertext(IUnknown);

#[repr(C)]
struct AccessibleHypertextVtbl {
    base: AccessibleTextVtbl,
    hyperlink_count: usize,
    hyperlink: unsafe extern "system" fn(*mut c_void, i32, *mut Option<IUnknown>) -> HRESULT,
    hyperlink_index: unsafe extern "system" fn(*mut c_void, i32, *mut i32) -> HRESULT,
}

unsafe impl Interface for AccessibleHypertext {
    type Vtable = AccessibleHypertextVtbl;
    const IID: GUID = GUID::from_u128(0x6b4f8bbf_f1f2_418a_b35e_a195bc4103b9);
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
    crate::selection::trace(&format!(
        "IA2 取对象 | 结果={:?} 有对象={} 子={child_id:?}",
        hit,
        object.is_some()
    ));
    hit.ok()?;
    capture_object(object?, child_id?)
}

pub(crate) unsafe fn capture_object(mut element: IAccessible, child_id: i32) -> Option<Outcome> {
    let tracing = std::env::var_os("AI_TOOL_SELECTION_TRACE").is_some();
    if state(&element, child_id)? & STATE_SYSTEM_PROTECTED != 0 {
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

    let mut selected = None;
    let mut budget = 64;
    let deadline = Instant::now() + Duration::from_millis(100);
    for depth in 0..16 {
        if depth != 0 && Instant::now() >= deadline {
            break;
        }
        let Some(state) = state(&element, 0) else {
            break;
        };
        if state & STATE_SYSTEM_PROTECTED != 0 {
            return Some(Outcome::Protected);
        }
        let role = element
            .get_accRole(&child_variant(0))
            .ok()
            .and_then(variant_int);
        let text = accessible_text(&element);
        if tracing {
            crate::selection::trace(&format!(
                "IA2 层级={depth} 角色={role:?} 名称={:?} 文本接口={} 类名={:?}",
                element
                    .get_accName(&child_variant(0))
                    .map(|name| name.to_string())
                    .unwrap_or_default(),
                text.is_some(),
                element
                    .get_accValue(&child_variant(0))
                    .map(|value| value.to_string())
                    .unwrap_or_default(),
            ));
        }
        if let Some(candidate) = text.and_then(|text| read_ranges(&text, &mut budget, deadline)) {
            if extends_selection(selected.as_ref(), &candidate) {
                let reaches_boundary = candidate.reaches_boundary;
                selected = Some(candidate);
                if !reaches_boundary
                    || (role == Some(ROLE_SYSTEM_TEXT) && state & STATE_SYSTEM_READONLY == 0)
                {
                    break;
                }
            }
        }
        if role == Some(ROLE_SYSTEM_DOCUMENT) {
            break;
        }
        let Some(parent) = element
            .accParent()
            .ok()
            .and_then(|parent| parent.cast::<IAccessible>().ok())
        else {
            break;
        };
        if parent == element {
            break;
        }
        element = parent;
    }
    selected.map(|selected| Outcome::Found(Selection {
        text: selected.text,
        anchor: None,
        method: "IA2",
    }))
}

unsafe fn accessible_text(element: &IAccessible) -> Option<AccessibleText> {
    element.cast::<AccessibleText>().or_else(|_| {
        let provider = element.cast::<IServiceProvider>()?;
        provider.QueryService::<AccessibleText>(&IAccessible::IID).or_else(|_| {
            provider.QueryService::<Accessible2>(&IAccessible::IID)?.cast()
        })
    }).ok()
}

unsafe fn state(element: &IAccessible, child: i32) -> Option<u32> {
    element.get_accState(&child_variant(child)).ok().and_then(variant_int)
}

fn variant_int(mut value: VARIANT) -> Option<u32> {
    unsafe {
        let bits = VariantToInt32(&value).ok();
        let _ = VariantClear(&mut value);
        bits.map(|bits| bits as u32)
    }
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

struct SelectedText {
    text: String,
    reaches_boundary: bool,
}

fn extends_selection(previous: Option<&SelectedText>, candidate: &SelectedText) -> bool {
    previous.is_none_or(|previous| candidate.text.contains(previous.text.trim()))
}

unsafe fn read_ranges(
    text: &AccessibleText,
    budget: &mut usize,
    deadline: Instant,
) -> Option<SelectedText> {
    let methods = text.vtable();
    let source = text.as_raw();
    let mut count = 0;
    (methods.selection_count)(source, &mut count).ok().ok()?;
    if count <= 0 {
        return None;
    }
    let mut length = 0;
    let length_known = (methods.character_count)(source, &mut length).is_ok();
    let mut ranges = Vec::new();
    let mut reaches_boundary = false;
    for index in 0..count.min(16) {
        let (mut start, mut end) = (0, 0);
        if !(methods.selection)(source, index, &mut start, &mut end).is_ok()
            || start < 0
            || start >= end
        {
            continue;
        }
        let mut value = BSTR::new();
        if (methods.text)(source, start, end, &mut value).is_ok() {
            reaches_boundary |= start == 0 || !length_known || end == length;
            let value = if value.contains(&0xfffc) {
                let hypertext = text.cast::<AccessibleHypertext>().ok();
                let expanded = expand_embedded_text(&value, start, |offset| {
                    let hypertext = hypertext.as_ref()?;
                    if *budget == 0 || Instant::now() >= deadline {
                        return None;
                    }
                    *budget -= 1;
                    let child = embedded_child(hypertext, offset)?;
                    if state(&child, 0)? & STATE_SYSTEM_PROTECTED != 0 {
                        return None;
                    }
                    let child_text = read_ranges(&accessible_text(&child)?, budget, deadline)?.text;
                    let role = child
                        .get_accRole(&child_variant(0))
                        .ok()
                        .and_then(variant_int);
                    let block = matches!(
                        role,
                        Some(ROLE_SYSTEM_DOCUMENT | ROLE_SYSTEM_GROUPING | ROLE_SYSTEM_LISTITEM
                            | ROLE_SYSTEM_ROW | ROLE_SYSTEM_TABLE)
                    );
                    Some((child_text, block))
                });
                if hypertext.is_some() && (*budget == 0 || Instant::now() >= deadline) {
                    return None;
                }
                expanded
            } else {
                value.to_string()
            };
            if !value.trim().is_empty() {
                ranges.push(value);
            }
        }
    }
    (!ranges.is_empty()).then(|| SelectedText { text: ranges.join("\n"), reaches_boundary })
}

unsafe fn embedded_child(hypertext: &AccessibleHypertext, offset: i32) -> Option<IAccessible> {
    let methods = hypertext.vtable();
    let mut index = -1;
    (methods.hyperlink_index)(hypertext.as_raw(), offset, &mut index).ok().ok()?;
    if index < 0 {
        return None;
    }
    let mut child = None;
    (methods.hyperlink)(hypertext.as_raw(), index, &mut child).ok().ok()?;
    child?.cast().ok()
}

fn expand_embedded_text(
    units: &[u16],
    start: i32,
    mut child_text: impl FnMut(i32) -> Option<(String, bool)>,
) -> String {
    let mut result = String::new();
    let mut segment_start = 0;
    let mut previous_block = false;
    for (index, &unit) in units.iter().enumerate() {
        if unit != 0xfffc {
            continue;
        }
        if segment_start != index {
            append_segment(&mut result, &String::from_utf16_lossy(&units[segment_start..index]), previous_block);
            previous_block = false;
        }
        if let Some((text, block)) = child_text(start.saturating_add(index as i32)) {
            append_segment(&mut result, &text, previous_block || block);
            previous_block = block;
        }
        segment_start = index + 1;
    }
    append_segment(&mut result, &String::from_utf16_lossy(&units[segment_start..]), previous_block);
    result
}

fn append_segment(result: &mut String, text: &str, separate: bool) {
    if separate && !result.is_empty() && !text.is_empty()
        && !result.ends_with(['\r', '\n']) && !text.starts_with(['\r', '\n'])
    {
        result.push('\n');
    }
    result.push_str(text);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_embedded_children_are_expanded_in_utf16_order() {
        let units: Vec<_> = "😀\u{fffc}和\u{fffc}\n签名".encode_utf16().collect();
        let mut offsets = Vec::new();
        let actual = expand_embedded_text(&units, 10, |offset| {
            offsets.push(offset);
            match offset {
                12 => Some(("链接".into(), false)),
                14 => Some(("第二段".into(), true)),
                _ => None,
            }
        });
        assert_eq!(offsets, [12, 14]);
        assert_eq!(actual, "😀链接和\n第二段\n签名");
    }

    #[test]
    fn ancestor_selection_replaces_a_fragment_only_if_it_contains_that_fragment() {
        let selection = |text: &str| SelectedText { text: text.into(), reaches_boundary: true };
        let signature = selection("签名");
        assert!(extends_selection(Some(&signature), &selection("正文\n签名")));
        assert!(!extends_selection(Some(&signature), &selection("另一段选区")));
    }
}
