//! Glyphs from Segoe Fluent Icons. All of these also exist in Segoe MDL2 Assets, the Windows 10 fallback, but for two in that of the first versions (`stand_in`).
use crate::base::kinds::Kind;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Icon(pub u16);

#[allow(non_upper_case_globals, dead_code)]
impl Icon {
    pub const None: Icon = Icon(0);
    pub const Back: Icon = Icon(0xE72B);
    pub const Up: Icon = Icon(0xE74A);
    pub const Settings: Icon = Icon(0xE713);
    pub const Language: Icon = Icon(0xE774);
    pub const Minimize: Icon = Icon(0xE921);
    pub const Maximize: Icon = Icon(0xE922);
    pub const Restore: Icon = Icon(0xE923);
    pub const Close: Icon = Icon(0xE8BB);
    /// A thin cross.
    pub const Remove: Icon = Icon(0xE711);
    pub const Add: Icon = Icon(0xE710);
    pub const Folder: Icon = Icon(0xE8B7);
    pub const FolderFill: Icon = Icon(0xE8D5);
    pub const FolderOpen: Icon = Icon(0xE838);
    pub const FolderAdd: Icon = Icon(0xE8F4);
    pub const Page: Icon = Icon(0xE7C3);
    pub const Document: Icon = Icon(0xE8A5);
    pub const Code: Icon = Icon(0xE943);
    pub const Program: Icon = Icon(0xE756);
    pub const Picture: Icon = Icon(0xE91B);
    pub const Media: Icon = Icon(0xE8D6);
    pub const Video: Icon = Icon(0xE714);
    pub const Archive: Icon = Icon(0xF012);
    pub const Delete: Icon = Icon(0xE74D);
    /// A pencil.
    pub const Edit: Icon = Icon(0xE70F);
    /// An arrow to the right.
    pub const Forward: Icon = Icon(0xE72A);
    /// A check mark.
    pub const Test: Icon = Icon(0xE73E);
    pub const Info: Icon = Icon(0xE946);
    /// An arrow down to a line.
    pub const Extract: Icon = Icon(0xE896);
    pub const OpenFile: Icon = Icon(0xE8E5);
    pub const Search: Icon = Icon(0xE721);
    pub const Clear: Icon = Icon(0xE894);
    pub const ChevronDown: Icon = Icon(0xE70D);
    pub const ChevronUp: Icon = Icon(0xE70E);
    pub const ChevronRight: Icon = Icon(0xE76C);
    pub const SortUp: Icon = Icon(0xE70E);
    pub const SortDown: Icon = Icon(0xE70D);
    pub const Check: Icon = Icon(0xE73E);
    pub const Eye: Icon = Icon(0xE7B3);
    pub const EyeOff: Icon = Icon(0xED1A);
    pub const Lock: Icon = Icon(0xE72E);
    pub const Warning: Icon = Icon(0xE7BA);
    pub const Error: Icon = Icon(0xEA39);
    pub const Success: Icon = Icon(0xE930);
    pub const Refresh: Icon = Icon(0xE72C);
    pub const Copy: Icon = Icon(0xE8C8);
    pub const Cut: Icon = Icon(0xE8C6);
    pub const Paste: Icon = Icon(0xE77F);
    pub const Undo: Icon = Icon(0xE7A7);
    pub const More: Icon = Icon(0xE712);
    pub const Speed: Icon = Icon(0xEC4A);
    pub const History: Icon = Icon(0xE81C);
    pub const Link: Icon = Icon(0xE71B);
    pub const Pc: Icon = Icon(0xE977);
    pub const Drive: Icon = Icon(0xEDA2);
    pub const Usb: Icon = Icon(0xE88E);
    pub const NetworkDrive: Icon = Icon(0xE8CE);
    pub const Server: Icon = Icon(0xE839);
    pub const Pause: Icon = Icon(0xE769);
    pub const Shield: Icon = Icon(0xEA18);
    pub const Play: Icon = Icon(0xE768);

    pub fn of(kind: Kind) -> Icon {
        match kind {
            Kind::Text => Icon::Document,
            Kind::Code => Icon::Code,
            Kind::Program => Icon::Program,
            Kind::Picture => Icon::Picture,
            Kind::Media => Icon::Media,
            Kind::Other => Icon::Page,
        }
    }
    pub fn is_some(self) -> bool {
        self != Icon::None
    }
    /// What to show if the font does not have it: that of Windows 10 1809 lacks these two.
    pub fn stand_in(self) -> Option<Icon> {
        match self {
            Icon::Archive => Some(Icon(0xE7B8)), // a parcel
            Icon::EyeOff => Some(Icon::Eye),
            _ => None,
        }
    }
}
