//! 読み上げソフトなどに、画面の中身を伝える（UI Automation）。
//!
//! 聞かれるまでは何もしない。呼び出しは、どれも画面のスレッドに届く。

#![allow(non_upper_case_globals)] // Windows の付けた名前

use crate::scene::{Does, Hit, Rect};
use std::cell::{Cell, RefCell};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::UI::Accessibility::*;
use windows::core::{IUnknown, Interface, Result, implement};

struct Node {
    key: String,
    name: String,
    at: Rect,
    on: Option<bool>,
    press: bool,
}
thread_local! {
    static NODES: RefCell<Vec<Node>> = const { RefCell::new(Vec::new()) };
    static SCALE: Cell<f32> = const { Cell::new(1.0) };
    static ASKED: Cell<bool> = const { Cell::new(false) };
    static FOCUS: RefCell<Option<String>> = const { RefCell::new(None) };
    static NOTE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// 今触れるもの、キーで選んでいるもの、出ている知らせを伝える。
pub fn update(hwnd: HWND, hits: &[Hit], scale: f32, focus: Option<&str>, note: Option<&str>) {
    if ASKED.get() {
        SCALE.set(scale);
        let node = |h: &Hit| Node { key: h.key.clone(), name: h.name.clone(), at: h.at, on: h.on, press: matches!(h.does, Does::Press(_)) };
        NODES.set(hits.iter().filter(|h| !h.name.is_empty() && !h.at.is_empty()).map(node).collect());
        if FOCUS.with_borrow(|f| f.as_deref() != focus) {
            FOCUS.set(focus.map(Into::into));
            if let Some(k) = focus {
                let item: IRawElementProviderSimple = Item(hwnd, k.into()).into();
                unsafe { UiaRaiseAutomationEvent(&item, UIA_AutomationFocusChangedEventId) }.ok();
            }
        }
        if NOTE.with_borrow(|n| n.as_deref() != note) {
            NOTE.set(note.map(Into::into));
            if let Some(words) = note {
                let root: IRawElementProviderSimple = Root(hwnd).into();
                unsafe { UiaRaiseNotificationEvent(&root, NotificationKind_Other, NotificationProcessing_MostRecent, &words.into(), &"note".into()) }.ok();
            }
        }
    }
}

/// `WM_GETOBJECT` への答え。
pub fn answer(hwnd: HWND, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
    if l.0 as i32 != UiaRootObjectId {
        return None;
    }
    if !ASKED.replace(true) {
        crate::window::wake();
    }
    let root: IRawElementProviderSimple = Root(hwnd).into();
    Some(unsafe { UiaReturnRawElementProvider(hwnd, w, l, &root) })
}

fn find<R>(key: &str, f: impl FnOnce(usize, &Node, &[Node]) -> R) -> Result<R> {
    NODES.with_borrow(|v| v.iter().position(|n| n.key == key).map(|i| f(i, &v[i], v))).ok_or_else(|| windows::core::Error::from_hresult(windows::core::HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32)))
}
fn child(hwnd: HWND, n: Option<&Node>) -> Result<IRawElementProviderFragment> {
    n.map(|n| Item(hwnd, n.key.clone()).into()).ok_or_else(windows::core::Error::empty)
}
fn place(hwnd: HWND, r: Rect) -> UiaRect {
    let mut p = POINT::default();
    let _ = unsafe { ClientToScreen(hwnd, &mut p) };
    let k = |v: f32| f64::from(v * SCALE.get());
    UiaRect { left: f64::from(p.x) + k(r.x), top: f64::from(p.y) + k(r.y), width: k(r.w), height: k(r.h) }
}

#[implement(IRawElementProviderSimple, IRawElementProviderFragment, IRawElementProviderFragmentRoot)]
struct Root(HWND);
impl IRawElementProviderSimple_Impl for Root_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }
    fn GetPatternProvider(&self, _: UIA_PATTERN_ID) -> Result<IUnknown> {
        Err(windows::core::Error::empty())
    }
    fn GetPropertyValue(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
        Ok(match id {
            UIA_NamePropertyId => VARIANT::from("Zanzo"),
            UIA_ControlTypePropertyId => VARIANT::from(UIA_PaneControlTypeId.0),
            _ => VARIANT::default(),
        })
    }
    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        unsafe { UiaHostProviderFromHwnd(self.0) }
    }
}
impl IRawElementProviderFragment_Impl for Root_Impl {
    fn Navigate(&self, to: NavigateDirection) -> Result<IRawElementProviderFragment> {
        NODES.with_borrow(|v| match to {
            NavigateDirection_FirstChild => child(self.0, v.first()),
            NavigateDirection_LastChild => child(self.0, v.last()),
            _ => Err(windows::core::Error::empty()),
        })
    }
    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        Err(windows::core::Error::empty())
    }
    fn BoundingRectangle(&self) -> Result<UiaRect> {
        Ok(place(self.0, crate::scene::rect(0.0, 0.0, crate::view::PANEL.0, crate::view::PANEL.1)))
    }
    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Err(windows::core::Error::empty())
    }
    fn SetFocus(&self) -> Result<()> {
        Ok(())
    }
    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(Root(self.0).into())
    }
}
impl IRawElementProviderFragmentRoot_Impl for Root_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        let at = |n: &&Node| {
            let r = place(self.0, n.at);
            (r.left..r.left + r.width).contains(&x) && (r.top..r.top + r.height).contains(&y)
        };
        NODES.with_borrow(|v| child(self.0, v.iter().rev().find(at)))
    }
    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        let key = FOCUS.with_borrow(Clone::clone).ok_or_else(windows::core::Error::empty)?;
        find(&key, |_, n, _| child(self.0, Some(n)))?
    }
}

#[implement(IRawElementProviderSimple, IRawElementProviderFragment, IInvokeProvider, IToggleProvider)]
struct Item(HWND, String);
impl IRawElementProviderSimple_Impl for Item_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }
    fn GetPatternProvider(&self, id: UIA_PATTERN_ID) -> Result<IUnknown> {
        let (press, on) = find(&self.1, |_, n, _| (n.press, n.on.is_some()))?;
        let me: IUnknown = Item(self.0, self.1.clone()).into();
        match id {
            UIA_InvokePatternId if press && !on => me.cast::<IInvokeProvider>()?.cast(),
            UIA_TogglePatternId if on => me.cast::<IToggleProvider>()?.cast(),
            _ => Err(windows::core::Error::empty()),
        }
    }
    fn GetPropertyValue(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
        find(&self.1, |_, n, _| match id {
            UIA_NamePropertyId => VARIANT::from(&*n.name),
            UIA_AutomationIdPropertyId => VARIANT::from(&*n.key),
            UIA_ControlTypePropertyId => VARIANT::from(match (n.press, n.on) {
                (true, Some(_)) => UIA_CheckBoxControlTypeId.0,
                (true, None) => UIA_ButtonControlTypeId.0,
                _ => UIA_TextControlTypeId.0,
            }),
            UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId | UIA_IsEnabledPropertyId => VARIANT::from(true),
            UIA_IsKeyboardFocusablePropertyId => VARIANT::from(n.press),
            UIA_HasKeyboardFocusPropertyId => VARIANT::from(FOCUS.with_borrow(|f| f.as_deref() == Some(&*n.key))),
            _ => VARIANT::default(),
        })
    }
    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        Err(windows::core::Error::empty())
    }
}
impl IRawElementProviderFragment_Impl for Item_Impl {
    fn Navigate(&self, to: NavigateDirection) -> Result<IRawElementProviderFragment> {
        if to == NavigateDirection_Parent {
            return Ok(Root(self.0).into());
        }
        find(&self.1, |i, _, all| match to {
            NavigateDirection_NextSibling => child(self.0, all.get(i + 1)),
            NavigateDirection_PreviousSibling => child(self.0, i.checked_sub(1).and_then(|i| all.get(i))),
            _ => Err(windows::core::Error::empty()),
        })?
    }
    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        // 並び順が変わっても同じものを指すよう、名札から番号を作る
        let id = self.1.bytes().fold(5381i32, |h, b| h.wrapping_mul(33) ^ i32::from(b));
        unsafe {
            let a = SafeArrayCreateVector(VT_I4, 0, 2);
            for (i, v) in [UiaAppendRuntimeId as i32, id].iter().enumerate() {
                SafeArrayPutElement(a, &(i as i32), std::ptr::from_ref(v).cast())?;
            }
            Ok(a)
        }
    }
    fn BoundingRectangle(&self) -> Result<UiaRect> {
        find(&self.1, |_, n, _| place(self.0, n.at))
    }
    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Err(windows::core::Error::empty())
    }
    fn SetFocus(&self) -> Result<()> {
        Ok(())
    }
    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(Root(self.0).into())
    }
}
impl IInvokeProvider_Impl for Item_Impl {
    fn Invoke(&self) -> Result<()> {
        crate::window::invoke(self.1.clone());
        Ok(())
    }
}
impl IToggleProvider_Impl for Item_Impl {
    fn Toggle(&self) -> Result<()> {
        crate::window::invoke(self.1.clone());
        Ok(())
    }
    fn ToggleState(&self) -> Result<ToggleState> {
        find(&self.1, |_, n, _| if n.on == Some(true) { ToggleState_On } else { ToggleState_Off })
    }
}
