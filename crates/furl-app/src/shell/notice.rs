//! A message at the edge of the screen that stays in the notification centre until somebody has seen it. Windows takes those of a sign beside the clock away as soon as the program ends.
//!
//! Windows wants to know whose message it is. For a program that is no package that stands in the registry, for each user.
use std::path::Path;

use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::core::{HSTRING, Result};

/// The message as Windows wants it.
fn message(title: &str, text: &str) -> Result<XmlDocument> {
    let all = XmlDocument::new()?;
    all.LoadXml(&HSTRING::from(
        "<toast><visual><binding template=\"ToastGeneric\"><text/><text/></binding></visual></toast>",
    ))?;
    // it puts in whatever there is, so nothing in a name can be taken for something else
    let places = all.GetElementsByTagName(&HSTRING::from("text"))?;
    for (i, words) in [title, text].into_iter().enumerate() {
        places.Item(i as u32)?.SetInnerText(&HSTRING::from(words))?;
    }
    Ok(all)
}
/// `id`: of the program, such as "Furl.Backup". `name`: what people call it. `icon`: a file with its sign, if there is one.
pub fn show(id: &str, name: &str, icon: Option<&Path>, title: &str, text: &str) -> Result<()> {
    let key = HSTRING::from(format!("Software\\Classes\\AppUserModelId\\{id}"));
    let set = |what: &str, to: &str| {
        let to: Vec<u16> = to.encode_utf16().chain([0]).collect();
        let (what, size) = (HSTRING::from(what), 2 * to.len() as u32);
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key, &what, REG_SZ.0, Some(to.as_ptr().cast()), size).ok() }
    };
    set("DisplayName", name)?;
    if let Some(icon) = icon.filter(|x| x.exists()) {
        set("IconUri", &icon.to_string_lossy())?;
    }
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }?;
    let message = ToastNotification::CreateToastNotification(&message(title, text)?)?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(id))?.Show(&message)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Names come from other PCs as well.
    #[test]
    fn any_words() {
        for text in ["", "The backup \"A & B\" has failed.", "</text><action/>&#1;", "\u{6e2f}\u{1f600}\n"] {
            let all = message("Furl Backup", text).unwrap();
            let places = all.GetElementsByTagName(&HSTRING::from("text")).unwrap();
            assert_eq!(places.Length().unwrap(), 2);
            assert_eq!(places.Item(1).unwrap().InnerText().unwrap().to_string_lossy(), text);
            assert!(all.SelectSingleNode(&HSTRING::from("//action")).is_err());
        }
    }
}
