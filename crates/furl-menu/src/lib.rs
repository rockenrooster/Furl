//! Furl in the right-click menu of Windows 11, without "Show more options".
//!
//! That menu takes entries only from libraries that belong to a package (`installer/package`). Explorer has this one run in a process of its own
//! (`dllhost.exe`), so what goes wrong here never is a problem of Explorer. It has no menu of its own to show: it takes everything from what the app
//! has written into the registry for the other menu. So both have the same commands for the same files, and the switches in the settings count
//! for both.
#![allow(non_snake_case)] // names of Windows
mod entries;
#[cfg(not(test))]
mod explorer;
#[path = "../../furl-app/src/base/here.rs"]
mod here;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

use windows::Win32::Foundation::*;
use windows::Win32::System::Com::{IBindCtx, IClassFactory, IClassFactory_Impl};
use windows::Win32::System::Ole::{IObjectWithSite, IObjectWithSite_Impl};
#[cfg(not(test))]
use windows::Win32::System::Registry::{HKEY, HKEY_CLASSES_ROOT};
use windows::Win32::UI::Shell::*;
use windows::core::*;
use windows_core::implement;

use crate::entries::{Command, Entry, entry_for, path_of};
#[cfg(not(test))]
use crate::explorer::{selection, start};
use crate::here::{Here, guarded};
#[cfg(test)]
use crate::tests::{selection, start};

/// Where Explorer looks for entries: those of the PC and of the user together.
#[cfg(not(test))]
fn classes() -> (HKEY, &'static str) {
    (HKEY_CLASSES_ROOT, "")
}
#[cfg(test)]
use tests::classes;

/// Objects that somebody still has. Without any the library can go.
static OBJECTS: AtomicU32 = AtomicU32::new(0);
struct Counted;
impl Counted {
    fn new() -> Self {
        OBJECTS.fetch_add(1, SeqCst);
        Self
    }
}
impl Drop for Counted {
    fn drop(&mut self) {
        OBJECTS.fetch_sub(1, SeqCst);
    }
}

/// When Explorer asks for the state of an entry it names no more files than this, the first ones, however many are selected. All of them only come with the command
/// that somebody presses.
const NAMED: u32 = 16;

/// Whoever shows the menu.
type Site = Here<RefCell<Option<IUnknown>>>;
fn no_site() -> Site {
    Here::new(RefCell::default())
}
macro_rules! knows_who_shows_it {
    ($object:ident) => {
        impl IObjectWithSite_Impl for $object {
            fn SetSite(&self, site: Ref<IUnknown>) -> Result<()> {
                guarded(|| {
                    let former = self.site.replace(site.cloned());
                    drop(former); // it may call back
                    Ok(())
                })
            }
            fn GetSite(&self, id: *const GUID, out: *mut *mut c_void) -> Result<()> {
                guarded(|| unsafe { self.site.borrow().as_ref().ok_or(E_FAIL)?.query(id, out).ok() })
            }
        }
    };
}

/// Whether that is an old menu: the one behind "Show more options", or that of another program, such as a file manager. It names itself, while the new menu names the window.
fn is_old_menu(site: Option<&IUnknown>) -> bool {
    site.is_some_and(|site| site.cast::<IContextMenu>().is_ok())
}

/// Text that Explorer gives back to Windows.
fn given(text: &HSTRING) -> Result<PWSTR> {
    unsafe { SHStrDupW(text) }
}
fn nothing<T>() -> Result<T> {
    Err(E_NOTIMPL.into())
}

/// "Furl", which opens to the commands.
#[implement(IExplorerCommand, IObjectWithSite, Agile = false)]
struct Menu {
    found: Here<RefCell<Option<Entry>>>,
    site: Site,
    _counted: Counted,
}
impl Menu {
    fn text(&self, of: impl Fn(&Entry) -> &HSTRING, items: Option<&IShellItemArray>) -> Result<PWSTR> {
        guarded(|| {
            if self.found.borrow().is_none() {
                *self.found.borrow_mut() = items.and_then(entry_for);
            }
            given(self.found.borrow().as_ref().map(of).ok_or(E_FAIL)?)
        })
    }
}
impl IExplorerCommand_Impl for Menu_Impl {
    fn GetTitle(&self, items: Ref<IShellItemArray>) -> Result<PWSTR> {
        self.text(|entry| &entry.text, items.as_ref())
    }
    fn GetIcon(&self, items: Ref<IShellItemArray>) -> Result<PWSTR> {
        self.text(|entry| &entry.icon, items.as_ref())
    }
    fn GetToolTip(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        nothing()
    }
    fn GetCanonicalName(&self) -> Result<GUID> {
        Ok(GUID::zeroed())
    }
    /// Old menus show what is in packages as well, but they have the entry from the registry already. Explorer asks for its own in the thread of the
    /// window, so nothing `may_take_long` there; the new menu waits for its entries elsewhere. Other programs say nothing about that.
    fn GetState(&self, items: Ref<IShellItemArray>, may_take_long: BOOL) -> Result<u32> {
        guarded(|| {
            let site = self.site.borrow().clone(); // whoever it is may call back meanwhile
            let wanted = may_take_long.as_bool() && !is_old_menu(site.as_ref());
            let found = items.as_ref().filter(|_| wanted).and_then(|items| {
                let all = if unsafe { items.GetCount() }.ok()? < NAMED { None } else { selection(site.as_ref()) };
                entry_for(all.as_ref().unwrap_or(items))
            });
            let state = if found.is_some() { ECS_ENABLED } else { ECS_HIDDEN };
            *self.found.borrow_mut() = found;
            Ok(state.0 as u32)
        })
    }
    fn Invoke(&self, _: Ref<IShellItemArray>, _: Ref<IBindCtx>) -> Result<()> {
        nothing()
    }
    fn GetFlags(&self) -> Result<u32> {
        Ok(ECF_HASSUBCOMMANDS.0 as u32)
    }
    fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
        guarded(|| {
            let commands = self.found.borrow().as_ref().map_or_else(Vec::new, |entry| entry.commands.clone());
            Ok(Below::list(commands.into(), 0))
        })
    }
}

knows_who_shows_it!(Menu_Impl);

/// One of the commands.
#[implement(IExplorerCommand, IObjectWithSite, Agile = false)]
struct Item {
    command: Command,
    site: Site,
    _counted: Counted,
}
impl IExplorerCommand_Impl for Item_Impl {
    fn GetTitle(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        given(&self.command.text)
    }
    fn GetIcon(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        given(&self.command.icon)
    }
    fn GetToolTip(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        nothing()
    }
    fn GetCanonicalName(&self) -> Result<GUID> {
        Ok(GUID::zeroed())
    }
    fn GetState(&self, _: Ref<IShellItemArray>, _: BOOL) -> Result<u32> {
        Ok(ECS_ENABLED.0 as u32)
    }
    fn Invoke(&self, items: Ref<IShellItemArray>, _: Ref<IBindCtx>) -> Result<()> {
        guarded(|| {
            let items = items.ok()?;
            if !entry_for(items).is_some_and(|entry| entry.has(&self.command)) {
                return Err(E_FAIL.into()); // it does not go for all of them, and nobody could say so before
            }
            let all = (0..unsafe { items.GetCount() }?).map(|i| path_of(&unsafe { items.GetItemAt(i) }?));
            let paths = all.collect::<Result<Vec<HSTRING>>>()?;
            let first = paths.first().map(|path| path.to_string_lossy()).unwrap_or_default();
            let folder = first.rsplit_once('\\').map_or("", |(folder, _)| folder);
            let site = self.site.borrow().clone();
            start(site.as_ref(), &self.command.program, &self.command.lines(&paths), &folder.into())
        })
    }
    fn GetFlags(&self) -> Result<u32> {
        Ok(ECF_DEFAULT.0 as u32)
    }
    fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
        nothing()
    }
}
knows_who_shows_it!(Item_Impl);

#[implement(IEnumExplorerCommand, Agile = false)]
struct Below {
    commands: Here<Rc<[Command]>>,
    next: Here<Cell<usize>>,
    _counted: Counted,
}
impl Below {
    fn list(commands: Rc<[Command]>, next: usize) -> IEnumExplorerCommand {
        Self { commands: Here::new(commands), next: Here::new(Cell::new(next)), _counted: Counted::new() }.into()
    }
}
impl IEnumExplorerCommand_Impl for Below_Impl {
    fn Next(&self, wanted: u32, out: *mut Option<IExplorerCommand>, got: *mut u32) -> HRESULT {
        let done = guarded(|| {
            let left = self.commands.get(self.next.get()..).unwrap_or_default();
            let count = left.len().min(wanted as usize);
            for (i, command) in left[..count].iter().enumerate() {
                let item = Item { command: command.clone(), site: no_site(), _counted: Counted::new() };
                unsafe { out.add(i).write(Some(item.into())) };
            }
            self.next.set(self.next.get() + count);
            if !got.is_null() {
                unsafe { got.write(count as u32) };
            }
            Ok(if count as u32 == wanted { S_OK } else { S_FALSE })
        });
        done.unwrap_or_else(|e| e.code())
    }
    fn Skip(&self, count: u32) -> Result<()> {
        guarded(|| {
            self.next.set(self.next.get().saturating_add(count as usize));
            Ok(())
        })
    }
    fn Reset(&self) -> Result<()> {
        guarded(|| {
            self.next.set(0);
            Ok(())
        })
    }
    fn Clone(&self) -> Result<IEnumExplorerCommand> {
        guarded(|| Ok(Below::list((*self.commands).clone(), self.next.get())))
    }
}

#[implement(IClassFactory, Agile = false)]
struct Factory(Counted);
impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, id: *const GUID, out: *mut *mut c_void) -> Result<()> {
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        guarded(|| {
            let menu = Menu { found: Here::new(RefCell::default()), site: no_site(), _counted: Counted::new() };
            unsafe { IExplorerCommand::from(menu).query(id, out).ok() }
        })
    }
    fn LockServer(&self, lock: BOOL) -> Result<()> {
        if lock.as_bool() {
            OBJECTS.fetch_add(1, SeqCst)
        } else {
            OBJECTS.fetch_sub(1, SeqCst)
        };
        Ok(())
    }
}

/// There is only one class in here. What it is called is up to the package.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(_: *const GUID, id: *const GUID, out: *mut *mut c_void) -> HRESULT {
    IClassFactory::from(Factory(Counted::new())).query(id, out)
}
#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    if OBJECTS.load(SeqCst) == 0 { S_OK } else { S_FALSE }
}
