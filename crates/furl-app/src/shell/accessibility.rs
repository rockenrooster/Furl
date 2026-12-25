//! UI Automation: tells screen readers and test tools what is on screen, and lets them press it.
use std::cell::Cell;
use std::rc::{Rc, Weak};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayDestroy, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARENUM, VARIANT, VT_I4, VT_UNKNOWN};
use windows::Win32::UI::Accessibility::*;
use windows::core::*;
use windows_core::implement;

use crate::base::geom::*;
use crate::base::here::{Here, guarded};
use crate::ui::controls::Slider;
use crate::ui::ui::Ui;
use crate::ui::widget::{Item, Role, Widget, WidgetExt, next_id};

/// One element: a widget (0 is the window itself), or one of its items: a row, a menu entry, a choice.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Key {
    pub widget: u32,
    pub item: Option<usize>,
}
impl Key {
    fn whole(widget: u32) -> Self {
        Self { widget, item: None }
    }
}

fn control_type(role: Role) -> UIA_CONTROLTYPE_ID {
    match role {
        Role::Button | Role::Toggle => UIA_ButtonControlTypeId,
        Role::MenuButton => UIA_SplitButtonControlTypeId,
        Role::Checkbox => UIA_CheckBoxControlTypeId,
        Role::Radio => UIA_RadioButtonControlTypeId,
        Role::Edit => UIA_EditControlTypeId,
        Role::Slider => UIA_SliderControlTypeId,
        Role::List => UIA_ListControlTypeId,
        Role::ListItem => UIA_ListItemControlTypeId,
        Role::Menu => UIA_MenuControlTypeId,
        Role::MenuItem => UIA_MenuItemControlTypeId,
        Role::Dialog => UIA_WindowControlTypeId,
        Role::Progress => UIA_ProgressBarControlTypeId,
        Role::Image => UIA_ImageControlTypeId,
        Role::Text => UIA_TextControlTypeId,
        Role::TitleBar => UIA_TitleBarControlTypeId,
        Role::None | Role::Group => UIA_GroupControlTypeId,
    }
}
/// Widgets without a role are only containers; what is in them moves up.
fn flatten(w: &Rc<dyn Widget>, out: &mut Vec<Key>) {
    if w.visible() {
        match w.role() {
            Role::None => w.children().iter().for_each(|child| flatten(child, out)),
            _ => out.push(Key::whole(w.id())),
        }
    }
}
fn focus_key(ui: &Ui) -> Key {
    let Some(w) = ui.focused().or_else(|| ui.top().map(|o| o as Rc<dyn Widget>)) else { return Key::default() };
    let items = w.items();
    Key { widget: w.id(), item: w.focused_item().filter(|i| items.contains(i)) }
}

fn failure<T>(code: u32) -> Result<T> {
    Err(Error::from_hresult(HRESULT(code as i32)))
}
fn gone() -> Error {
    Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32))
}
/// "Fine, but there is none."
fn nothing<T>() -> Result<T> {
    Err(Error::empty())
}
fn array(kind: VARENUM, items: &[*const std::ffi::c_void]) -> Result<*mut SAFEARRAY> {
    unsafe {
        let all = SafeArrayCreateVector(kind, 0, items.len() as u32);
        if all.is_null() {
            return Err(Error::from_hresult(windows::Win32::Foundation::E_OUTOFMEMORY));
        }
        for (i, &item) in (0..).zip(items) {
            if let Err(e) = SafeArrayPutElement(all, &i, item) {
                _ = SafeArrayDestroy(all);
                return Err(e);
            }
        }
        Ok(all)
    }
}

/// For the window, made when somebody asks for it the first time.
pub struct Accessibility {
    me: Weak<Accessibility>,
    window: Cell<HWND>,
    ui: Weak<Ui>,
    later: u32,
}
impl Accessibility {
    pub fn new(window: HWND, ui: &Rc<Ui>) -> Rc<Self> {
        Rc::new_cyclic(|me| Self { me: me.clone(), window: Cell::new(window), ui: Rc::downgrade(ui), later: next_id() })
    }
    /// The window is going away.
    pub fn disconnect(&self) {
        let window = self.window.take();
        if !window.is_invalid() {
            // drops what clients still hold
            unsafe { UiaReturnRawElementProvider(window, WPARAM(0), LPARAM(0), None) };
        }
    }
    /// The answer to WM_GETOBJECT.
    pub fn root(&self, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe { UiaReturnRawElementProvider(self.window.get(), w, l, &self.simple(Key::default())) }
    }

    // ---- the tree

    fn node(&self, key: Key) -> Here<Node> {
        Here::new(Node { owner: self.me.clone(), key })
    }
    pub fn simple(&self, key: Key) -> IRawElementProviderSimple {
        if key.widget == 0 { Root(self.node(key)).into() } else { Element(self.node(key)).into() }
    }
    pub fn fragment(&self, key: Key) -> IRawElementProviderFragment {
        if key.widget == 0 { Root(self.node(key)).into() } else { Element(self.node(key)).into() }
    }
    fn children(&self, ui: &Ui, parent: Key) -> Vec<Key> {
        let mut out = Vec::new();
        ui.layout_now();
        if parent.widget == 0 {
            let main = ui.top().map(|o| o as Rc<dyn Widget>).or_else(|| ui.view());
            main.iter().for_each(|w| flatten(w, &mut out));
            ui.frame().into_iter().for_each(|frame| flatten(&(frame as Rc<dyn Widget>), &mut out));
        } else if let Some(w) = ui.by_id(parent.widget).filter(|_| parent.item.is_none()) {
            w.children().iter().for_each(|child| flatten(child, &mut out));
            let items = w.items().filter(|&i| w.item(i).role != Role::None);
            out.extend(items.map(|i| Key { widget: parent.widget, item: Some(i) }));
        }
        out
    }
    fn parent(ui: &Ui, child: Key) -> Key {
        if child.item.is_some() {
            return Key::whole(child.widget);
        }
        let mut next = ui.by_id(child.widget).and_then(|w| w.parent());
        while let Some(w) = next {
            if w.role() != Role::None {
                return Key::whole(w.id());
            }
            next = w.parent();
        }
        Key::default()
    }
    fn screen_rect(&self, ui: &Ui, key: Key) -> UiaRect {
        let r = match (ui.by_id(key.widget), key.item) {
            _ if key.widget == 0 => rect(0.0, 0.0, ui.size().w, ui.size().h),
            (Some(w), None) => w.rect(),
            (Some(w), Some(i)) => w.item(i).rect,
            (None, _) => return UiaRect::default(),
        };
        let mut origin = POINT::default();
        _ = unsafe { ClientToScreen(self.window.get(), &mut origin) };
        let pixels = |v: f32| f64::from(v * ui.scale());
        UiaRect {
            left: f64::from(origin.x) + pixels(r.x),
            top: f64::from(origin.y) + pixels(r.y),
            width: pixels(r.w),
            height: pixels(r.h),
        }
    }

    // ---- events

    fn listening(&self) -> Option<Rc<Ui>> {
        let anybody = !self.window.get().is_invalid() && unsafe { UiaClientsAreListening() }.as_bool();
        self.ui.upgrade().filter(|_| anybody)
    }
    /// The focus is somewhere else now.
    pub fn focus_moved(&self) {
        let key = self.listening().map(|ui| focus_key(&ui)).unwrap_or_default();
        if key.widget != 0 {
            _ = unsafe { UiaRaiseAutomationEvent(&self.simple(key), UIA_AutomationFocusChangedEventId) };
        }
    }
    pub fn view_changed(&self) {
        if self.listening().is_some() {
            let (root, kind) = (self.simple(Key::default()), StructureChangeType_ChildrenInvalidated);
            _ = unsafe { UiaRaiseStructureChangedEvent(&root, kind, std::ptr::null_mut(), 0) };
        }
    }
    /// Something is finished, a message has appeared.
    pub fn announce(&self, text: &str) {
        if self.listening().is_some() {
            let (root, words, activity) = (self.simple(Key::default()), BSTR::from(text), BSTR::from("Furl"));
            let how = NotificationProcessing_MostRecent;
            _ = unsafe { UiaRaiseNotificationEvent(&root, NotificationKind_ActionCompleted, how, &words, &activity) };
        }
    }
}

/// One element, as UI Automation sees it. It holds a key, not a widget: the widget may be gone by the next call.
struct Node {
    owner: Weak<Accessibility>,
    key: Key,
}
impl Node {
    fn parts(&self) -> Result<(Rc<Accessibility>, Rc<Ui>)> {
        let owner = self.owner.upgrade().filter(|o| !o.window.get().is_invalid()).ok_or_else(gone)?;
        let ui = owner.ui.upgrade().ok_or_else(gone)?;
        Ok((owner, ui))
    }
    fn widget(&self) -> Result<Rc<dyn Widget>> {
        self.parts()?.1.by_id(self.key.widget).ok_or_else(gone)
    }
    /// If it is still there.
    fn alive(&self) -> Result<(Rc<Accessibility>, Rc<Ui>)> {
        let parts = self.parts()?;
        if self.key.widget != 0 {
            let items = self.widget()?.items();
            if self.key.item.is_some_and(|i| !items.contains(&i)) {
                return Err(gone());
            }
        }
        Ok(parts)
    }
    /// The widget and, if it is one, the item; what it is, and whether it can be used.
    fn facts(&self) -> Result<(Rc<dyn Widget>, Option<Item>, Role, bool)> {
        self.alive()?;
        let w = self.widget()?;
        let item = self.key.item.map(|i| w.item(i));
        let role = item.as_ref().map_or_else(|| w.role(), |i| i.role);
        let enabled = w.enabled() && item.as_ref().is_none_or(|i| i.enabled);
        Ok((w, item, role, enabled))
    }
    fn supports(&self, pattern: UIA_PATTERN_ID) -> Result<bool> {
        let (_, item, role, _) = self.facts()?;
        let whole = item.is_none();
        #[allow(non_upper_case_globals)]
        Ok(match pattern {
            UIA_InvokePatternId => {
                matches!(role, Role::Button | Role::MenuButton | Role::ListItem | Role::MenuItem)
            }
            UIA_TogglePatternId => matches!(role, Role::Toggle | Role::Checkbox),
            UIA_ValuePatternId => matches!(role, Role::Edit | Role::Progress) || (role == Role::Radio && whole),
            UIA_RangeValuePatternId => role == Role::Slider,
            UIA_SelectionPatternId => whole && matches!(role, Role::List | Role::Radio),
            UIA_SelectionItemPatternId => !whole && matches!(role, Role::ListItem | Role::Radio),
            _ => false,
        })
    }
    fn property(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let (_, ui) = self.alive()?;
        let text = |s: String| if s.is_empty() { VARIANT::default() } else { VARIANT::from(s.as_str()) };
        #[allow(non_upper_case_globals)]
        if self.key.widget == 0 {
            return Ok(match property {
                UIA_ControlTypePropertyId => VARIANT::from(UIA_WindowControlTypeId.0),
                UIA_AutomationIdPropertyId => VARIANT::from("Furl"),
                _ => VARIANT::default(),
            });
        }
        let (w, item, role, enabled) = self.facts()?;
        #[allow(non_upper_case_globals)]
        Ok(match property {
            // A group of choices is a list of radio buttons.
            UIA_ControlTypePropertyId if role == Role::Radio && item.is_none() => {
                VARIANT::from(UIA_ListControlTypeId.0)
            }
            UIA_ControlTypePropertyId => VARIANT::from(control_type(role).0),
            UIA_NamePropertyId => text(item.map_or_else(|| w.label(), |i| i.name)),
            UIA_AutomationIdPropertyId => text(self.key.item.map_or_else(|| w.tag().to_string(), |i| i.to_string())),
            UIA_FrameworkIdPropertyId => VARIANT::from("Furl"),
            UIA_HelpTextPropertyId => text(item.map_or_else(|| w.tooltip(), |i| i.help)),
            UIA_FullDescriptionPropertyId if matches!(role, Role::Group | Role::Dialog) => text(w.value()),
            UIA_IsEnabledPropertyId => VARIANT::from(enabled),
            UIA_IsKeyboardFocusablePropertyId => VARIANT::from(w.focusable() && w.enabled()),
            UIA_HasKeyboardFocusPropertyId => VARIANT::from(focus_key(&ui) == self.key),
            UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => VARIANT::from(true),
            UIA_IsPasswordPropertyId if role == Role::Edit => VARIANT::from(matches!(w.tag(), "password" | "repeat")),
            UIA_IsDialogPropertyId if role == Role::Dialog => VARIANT::from(true),
            UIA_IsOffscreenPropertyId => VARIANT::from(item.as_ref().map_or_else(|| w.rect(), |i| i.rect).is_empty()),
            UIA_PositionInSetPropertyId => {
                item.filter(|i| i.count != 0).map_or_else(VARIANT::default, |i| VARIANT::from(i.position as i32))
            }
            UIA_SizeOfSetPropertyId => {
                item.filter(|i| i.count != 0).map_or_else(VARIANT::default, |i| VARIANT::from(i.count as i32))
            }
            _ => VARIANT::default(),
        })
    }
    fn navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let (owner, ui) = self.alive()?;
        let at = |key: Option<Key>| key.map(|key| owner.fragment(key)).ok_or_else(Error::empty);
        #[allow(non_upper_case_globals)]
        match direction {
            NavigateDirection_FirstChild => at(owner.children(&ui, self.key).first().copied()),
            NavigateDirection_LastChild => at(owner.children(&ui, self.key).last().copied()),
            _ if self.key.widget == 0 => nothing(),
            _ => {
                let parent = Accessibility::parent(&ui, self.key);
                if direction == NavigateDirection_Parent {
                    return at(Some(parent));
                }
                let all = owner.children(&ui, parent);
                let Some(i) = all.iter().position(|&key| key == self.key) else { return nothing() };
                let next = if direction == NavigateDirection_NextSibling { Some(i + 1) } else { i.checked_sub(1) };
                at(next.and_then(|i| all.get(i).copied()))
            }
        }
    }
    fn focus(&self) -> Result<()> {
        let w = self.widget()?;
        if w.focusable() {
            w.ui().focus(Some(&w), true);
        }
        Ok(())
    }
    /// Answers first and acts after that: what happens may take a while, or open a dialog.
    fn invoke(&self) -> Result<()> {
        if !self.facts()?.3 {
            return failure(UIA_E_ELEMENTNOTENABLED);
        }
        let ((owner, ui), key) = (self.parts()?, self.key);
        let from = Rc::downgrade(&ui);
        ui.after(0.0, owner.later, move || {
            if let Some(w) = from.upgrade().and_then(|ui| ui.by_id(key.widget))
                && w.enabled()
            {
                match key.item {
                    Some(i) if w.item(i).enabled => w.invoke_item(i),
                    Some(_) => {}
                    None => w.invoke(),
                }
            }
        });
        Ok(())
    }
    fn slider(&self, read: impl Fn(&Slider) -> i32) -> Result<f64> {
        let w = self.widget()?;
        w.as_a::<Slider>().map(|s| f64::from(read(s))).map_or_else(|| failure(UIA_E_INVALIDOPERATION), Ok)
    }
}

#[implement(IRawElementProviderSimple, IRawElementProviderFragment, IRawElementProviderFragmentRoot, Agile = false)]
struct Root(Here<Node>);
#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IInvokeProvider,
    IToggleProvider,
    IValueProvider,
    IRangeValueProvider,
    ISelectionProvider,
    ISelectionItemProvider,
    Agile = false
)]
struct Element(Here<Node>);

macro_rules! both {
    ($($object:ident)*) => {$(
        impl IRawElementProviderSimple_Impl for $object {
            fn ProviderOptions(&self) -> Result<ProviderOptions> {
                // Calls arrive on the thread that made this object: the UI thread.
                Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
            }
            fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> { guarded(|| {
                let (owner, _) = self.0.alive()?;
                if self.0.key.widget != 0 && self.0.supports(pattern)? {
                    return owner.simple(self.0.key).cast();
                }
                nothing()
            }) }
            fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> { guarded(|| {
                self.0.property(property)
            }) }
            fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> { guarded(|| {
                let (owner, _) = self.0.alive()?;
                if self.0.key.widget != 0 {
                    return nothing();
                }
                unsafe { UiaHostProviderFromHwnd(owner.window.get()) }
            }) }
        }
        impl IRawElementProviderFragment_Impl for $object {
            fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> { guarded(|| {
                self.0.navigate(direction)
            }) }
            fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> { guarded(|| {
                let Key { widget, item } = self.0.key;
                if widget == 0 {
                    return nothing(); // the window supplies its own
                }
                let id = [UiaAppendRuntimeId as i32, widget as i32, item.map_or(i32::MAX, |i| i as i32)];
                array(VT_I4, &id.each_ref().map(|part| (part as *const i32).cast()))
            }) }
            fn BoundingRectangle(&self) -> Result<UiaRect> { guarded(|| {
                let (owner, ui) = self.0.alive()?;
                Ok(owner.screen_rect(&ui, self.0.key))
            }) }
            fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
                nothing()
            }
            fn SetFocus(&self) -> Result<()> { guarded(|| {
                self.0.focus()
            }) }
            fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> { guarded(|| {
                Ok(Root(self.0.alive()?.0.node(Key::default())).into())
            }) }
        }
    )*};
}
both!(Root_Impl Element_Impl);

impl IRawElementProviderFragmentRoot_Impl for Root_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        guarded(|| {
            let (owner, ui) = self.0.alive()?;
            let mut at = Key::default();
            loop {
                let inside = |&key: &Key| {
                    let r = owner.screen_rect(&ui, key);
                    x >= r.left && y >= r.top && x < r.left + r.width && y < r.top + r.height
                };
                match owner.children(&ui, at).into_iter().find(inside) {
                    Some(deeper) => at = deeper,
                    None => return Ok(owner.fragment(at)),
                }
            }
        })
    }
    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        guarded(|| {
            let (owner, ui) = self.0.alive()?;
            let key = focus_key(&ui);
            if key.widget == 0 { nothing() } else { Ok(owner.fragment(key)) }
        })
    }
}

impl IInvokeProvider_Impl for Element_Impl {
    fn Invoke(&self) -> Result<()> {
        guarded(|| self.0.invoke())
    }
}
impl IToggleProvider_Impl for Element_Impl {
    fn Toggle(&self) -> Result<()> {
        guarded(|| self.0.invoke())
    }
    fn ToggleState(&self) -> Result<ToggleState> {
        guarded(|| Ok(if self.0.widget()?.checked() == Some(true) { ToggleState_On } else { ToggleState_Off }))
    }
}
impl IValueProvider_Impl for Element_Impl {
    fn SetValue(&self, value: &PCWSTR) -> Result<()> {
        guarded(|| {
            let (w, _, _, enabled) = self.0.facts()?;
            if !enabled {
                return failure(UIA_E_ELEMENTNOTENABLED);
            }
            if w.role() != Role::Edit {
                return failure(UIA_E_INVALIDOPERATION);
            }
            let text =
                if value.is_null() { String::new() } else { String::from_utf16_lossy(unsafe { value.as_wide() }) };
            w.set_value(&text);
            Ok(())
        })
    }
    fn Value(&self) -> Result<BSTR> {
        guarded(|| Ok(BSTR::from(self.0.widget()?.value())))
    }
    fn IsReadOnly(&self) -> Result<BOOL> {
        guarded(|| Ok((self.0.widget()?.role() != Role::Edit).into()))
    }
}
impl IRangeValueProvider_Impl for Element_Impl {
    fn SetValue(&self, value: f64) -> Result<()> {
        guarded(|| {
            let (w, _, _, enabled) = self.0.facts()?;
            if !enabled {
                return failure(UIA_E_ELEMENTNOTENABLED);
            }
            let Some(slider) = w.as_a::<Slider>() else { return failure(UIA_E_INVALIDOPERATION) };
            slider.change(value.round() as i32);
            Ok(())
        })
    }
    fn Value(&self) -> Result<f64> {
        guarded(|| self.0.slider(|s| s.get()))
    }
    fn IsReadOnly(&self) -> Result<BOOL> {
        Ok(false.into())
    }
    fn Maximum(&self) -> Result<f64> {
        guarded(|| self.0.slider(|s| s.range().1))
    }
    fn Minimum(&self) -> Result<f64> {
        guarded(|| self.0.slider(|s| s.range().0))
    }
    fn LargeChange(&self) -> Result<f64> {
        guarded(|| self.0.slider(|_| 4))
    }
    fn SmallChange(&self) -> Result<f64> {
        guarded(|| self.0.slider(|_| 1))
    }
}
impl ISelectionProvider_Impl for Element_Impl {
    fn GetSelection(&self) -> Result<*mut SAFEARRAY> {
        guarded(|| {
            let ((owner, _), w) = (self.0.alive()?, self.0.widget()?);
            let chosen = w.items().filter(|&i| w.item(i).selected);
            let all = chosen.map(|i| owner.simple(Key { widget: self.0.key.widget, item: Some(i) }));
            let all: Vec<IRawElementProviderSimple> = all.collect();
            array(VT_UNKNOWN, &all.iter().map(|e| e.as_raw().cast_const()).collect::<Vec<_>>())
        })
    }
    fn CanSelectMultiple(&self) -> Result<BOOL> {
        Ok(false.into())
    }
    fn IsSelectionRequired(&self) -> Result<BOOL> {
        Ok(false.into())
    }
}
impl ISelectionItemProvider_Impl for Element_Impl {
    fn Select(&self) -> Result<()> {
        guarded(|| {
            let (w, _, _, enabled) = self.0.facts()?;
            if !enabled {
                return failure(UIA_E_ELEMENTNOTENABLED);
            }
            if let Some(i) = self.0.key.item {
                w.select_item(i);
            }
            Ok(())
        })
    }
    fn AddToSelection(&self) -> Result<()> {
        guarded(|| self.Select())
    }
    fn RemoveFromSelection(&self) -> Result<()> {
        failure(UIA_E_INVALIDOPERATION)
    }
    fn IsSelected(&self) -> Result<BOOL> {
        guarded(|| Ok(self.0.facts()?.1.is_some_and(|i| i.selected).into()))
    }
    fn SelectionContainer(&self) -> Result<IRawElementProviderSimple> {
        guarded(|| Ok(self.0.alive()?.0.simple(Key::whole(self.0.key.widget))))
    }
}
