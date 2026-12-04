//! UI Automation queries. Must be used from a thread that called
//! `CoInitializeEx(COINIT_MULTITHREADED)`.

use anyhow::{Context, Result};
use instruo_core::{ControlKind, ElementInfo, Point, Rect};
use windows::{
    Win32::{
        Foundation::POINT,
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
        UI::Accessibility::*,
    },
    core::Interface,
};

/// Fields with longer values are treated as documents, not form inputs, and
/// are not tracked for typed text.
const MAX_TRACKED_CHARS: usize = 10_000;

pub struct Uia {
    automation: IUIAutomation,
}

impl Uia {
    pub fn new() -> Result<Self> {
        // SAFETY: COM is initialized on this thread by the caller.
        let automation: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
                .context("creating CUIAutomation")?;
        // A hung target app must not freeze the recorder for long.
        if let Ok(a2) = automation.cast::<IUIAutomation2>() {
            // SAFETY: simple property setters on a valid interface.
            unsafe {
                let _ = a2.SetConnectionTimeout(2000);
                let _ = a2.SetTransactionTimeout(1000);
            }
        }
        Ok(Self { automation })
    }

    pub fn element_at(&self, pt: Point) -> Option<IUIAutomationElement> {
        // SAFETY: valid interface; POINT is passed by value.
        unsafe { self.automation.ElementFromPoint(POINT { x: pt.x, y: pt.y }) }.ok()
    }

    /// Whether two references point at the same UI element.
    pub fn same_element(&self, a: &IUIAutomationElement, b: &IUIAutomationElement) -> bool {
        // SAFETY: valid interface and elements.
        unsafe { self.automation.CompareElements(a, b) }.is_ok_and(|r| r.as_bool())
    }
}

pub fn describe(el: &IUIAutomationElement) -> ElementInfo {
    // SAFETY: property getters on a valid element; failures map to defaults.
    unsafe {
        let name = el.CurrentName().map(bstr).unwrap_or_default();
        let control = el.CurrentControlType().ok().map(|id| {
            control_kind(id).unwrap_or_else(|| {
                ControlKind::Other(
                    el.CurrentLocalizedControlType()
                        .map(bstr)
                        .unwrap_or_default(),
                )
            })
        });
        let automation_id = el.CurrentAutomationId().map(bstr).unwrap_or_default();
        let class_name = el.CurrentClassName().map(bstr).unwrap_or_default();
        let bounds = el
            .CurrentBoundingRectangle()
            .ok()
            .map(|r| Rect {
                left: r.left,
                top: r.top,
                right: r.right,
                bottom: r.bottom,
            })
            .filter(|r| !r.is_empty());
        let is_password = el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false);
        ElementInfo {
            name,
            control,
            automation_id,
            class_name,
            bounds,
            is_password,
            // Read when the user moves on, not now (see `toggle_state`).
            checked: None,
        }
    }
}

/// Whether a checkbox-like element is ticked; `None` when it has no toggle
/// pattern, is in the mixed state, or the read fails.
#[allow(non_upper_case_globals)] // Win32 constant names
pub fn toggle_state(el: &IUIAutomationElement) -> Option<bool> {
    // SAFETY: getters on a valid element / pattern.
    unsafe {
        let pattern: IUIAutomationTogglePattern =
            el.GetCurrentPatternAs(UIA_TogglePatternId).ok()?;
        match pattern.CurrentToggleState().ok()? {
            ToggleState_On => Some(true),
            ToggleState_Off => Some(false),
            _ => None,
        }
    }
}

/// Whether `el` is a document (a whole file, e.g. an editor pane), checked
/// with a single property read.
pub fn is_document(el: &IUIAutomationElement) -> bool {
    // SAFETY: getter on a valid element.
    unsafe { el.CurrentControlType() }.is_ok_and(|id| id == UIA_DocumentControlTypeId)
}

/// Whether `el` is a pane or a document: what an app shows UI Automation in
/// place of its content while its tree is still being built.
pub fn is_container(el: &IUIAutomationElement) -> bool {
    // SAFETY: getter on a valid element.
    unsafe { el.CurrentControlType() }
        .is_ok_and(|id| id == UIA_PaneControlTypeId || id == UIA_DocumentControlTypeId)
}

/// Screen bounds of `el`, if it has any.
pub fn bounds(el: &IUIAutomationElement) -> Option<Rect> {
    // SAFETY: getter on a valid element.
    unsafe { el.CurrentBoundingRectangle() }
        .ok()
        .map(|r| Rect {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        })
        .filter(|r| !r.is_empty())
}

/// Current value of an editable, non-password field; `None` for anything
/// else. Used to infer typed text without a keyboard hook.
pub fn editable_value(el: &IUIAutomationElement) -> Option<String> {
    // SAFETY: getters on a valid element / pattern.
    unsafe {
        if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(true) {
            return None;
        }
        let pattern: IUIAutomationValuePattern = el.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
        if pattern
            .CurrentIsReadOnly()
            .map(|b| b.as_bool())
            .unwrap_or(true)
        {
            return None;
        }
        let v = bstr(pattern.CurrentValue().ok()?);
        // Full value: callers compare it; truncation happens only on storage.
        (v.len() <= MAX_TRACKED_CHARS).then_some(v)
    }
}

fn bstr(b: windows::core::BSTR) -> String {
    String::from_utf16_lossy(&b)
}

#[allow(non_upper_case_globals)] // Win32 constant names
fn control_kind(id: UIA_CONTROLTYPE_ID) -> Option<ControlKind> {
    Some(match id {
        UIA_ButtonControlTypeId => ControlKind::Button,
        UIA_SplitButtonControlTypeId => ControlKind::SplitButton,
        UIA_CheckBoxControlTypeId => ControlKind::CheckBox,
        UIA_RadioButtonControlTypeId => ControlKind::RadioButton,
        UIA_ComboBoxControlTypeId => ControlKind::ComboBox,
        UIA_EditControlTypeId => ControlKind::Edit,
        UIA_DocumentControlTypeId => ControlKind::Document,
        UIA_HyperlinkControlTypeId => ControlKind::Hyperlink,
        UIA_MenuItemControlTypeId => ControlKind::MenuItem,
        UIA_TabItemControlTypeId => ControlKind::TabItem,
        UIA_ListItemControlTypeId => ControlKind::ListItem,
        UIA_TreeItemControlTypeId => ControlKind::TreeItem,
        UIA_DataItemControlTypeId => ControlKind::DataItem,
        _ => return None,
    })
}
