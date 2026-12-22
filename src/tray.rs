//! Tray icon with its menu, and autostart.

use std::os::windows::ffi::OsStrExt;

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DestroyIcon,
    DestroyMenu, DestroyWindow, GetCursorPos, HICON, LR_DEFAULTCOLOR, MF_CHECKED, MF_SEPARATOR,
    MF_STRING, PostMessageW, RegisterWindowMessageW, SM_CXSMICON, SetForegroundWindow,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_APP, WM_LBUTTONUP, WM_NULL,
    WM_RBUTTONUP, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{Error, PCWSTR, Result, w};

use crate::config::{self, Config};
use crate::log;
use crate::state::Event;
use crate::window::EventSink;

/// Posted to the window when its message loop should call `Tray::open_menu`.
pub const WM_MENU: u32 = WM_APP + 2;
/// Sent by the icon.
const WM_ICON: u32 = WM_APP + 3;
const ICON_ID: u32 = 1;
const ICON: &[u8] = include_bytes!("../assets/notchly.ico");

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_VALUE: PCWSTR = w!("Notchly");

/// What the menu shows.
#[derive(Clone, Copy)]
pub struct MenuState {
    /// The user hid the pill.
    pub hidden: bool,
    pub autostart: bool,
    pub format_24h: bool,
}

#[derive(Debug, PartialEq)]
pub enum MenuAction {
    ToggleHidden,
    SetAutostart(bool),
    SetFormat24h(bool),
    Quit,
}

const TOGGLE_HIDDEN: i32 = 1;
const AUTOSTART: i32 = 2;
const FORMAT_24H: i32 = 3;
const QUIT: i32 = 4;

/// What choosing the item `id` means. `None` if the menu was closed (0).
fn action(id: i32, state: MenuState) -> Option<MenuAction> {
    match id {
        TOGGLE_HIDDEN => Some(MenuAction::ToggleHidden),
        AUTOSTART => Some(MenuAction::SetAutostart(!state.autostart)),
        FORMAT_24H => Some(MenuAction::SetFormat24h(!state.format_24h)),
        QUIT => Some(MenuAction::Quit),
        _ => None,
    }
}

/// The tray icon of a window.
pub struct Tray {
    hwnd: HWND,
    /// The message that Explorer sends when it has a new, empty taskbar.
    taskbar_created: u32,
}

impl Tray {
    /// Shows the icon. If the taskbar does not exist yet, the icon follows when
    /// `on_message` hears of it.
    pub fn new(hwnd: HWND) -> Result<Tray> {
        // SAFETY: the name is static.
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        if taskbar_created == 0 {
            return Err(Error::from_thread());
        }
        let tray = Tray {
            hwnd,
            taskbar_created,
        };
        tray.add();
        Ok(tray)
    }

    /// Handles a message to the window. `false` if it does not concern the tray.
    pub fn on_message(&self, msg: u32, lparam: LPARAM) -> bool {
        if msg == self.taskbar_created {
            self.add();
        } else if msg == WM_ICON {
            if matches!(lparam.0 as u32, WM_LBUTTONUP | WM_RBUTTONUP) {
                // SAFETY: no pointers.
                let _ = unsafe { PostMessageW(Some(self.hwnd), WM_MENU, WPARAM(0), LPARAM(0)) };
            }
        } else {
            return false;
        }
        true
    }

    /// Adds the icon, or replaces it: this message also comes when the taskbar
    /// changes its scale.
    fn add(&self) {
        self.remove();
        match self.try_add() {
            Ok(()) => log::solved("Memasang ikon tray"),
            Err(error) => log::failed("Memasang ikon tray", error),
        }
    }

    fn try_add(&self) -> Result<()> {
        let mut data = self.data();
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = WM_ICON;
        for (to, from) in data.szTip.iter_mut().zip("Notchly".encode_utf16()) {
            *to = from;
        }
        // SAFETY: `data` outlives the call, and the taskbar copies the icon.
        unsafe {
            let size = GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForWindow(self.hwnd));
            data.hIcon = load_icon(size)?;
            let added = Shell_NotifyIconW(NIM_ADD, &data).ok();
            let _ = DestroyIcon(data.hIcon);
            added
        }
    }

    /// Removes the icon. The window must still exist.
    pub fn remove(&self) {
        // SAFETY: the data outlives the call. It fails if there is no icon.
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &self.data()) };
    }

    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: ICON_ID,
            ..Default::default()
        }
    }

    /// Shows the menu and does what the user chooses. Dispatches messages until
    /// the menu closes.
    pub fn open_menu(&self, hidden: bool, format_24h: bool, sink: &EventSink) {
        let state = MenuState {
            hidden,
            autostart: autostart(),
            format_24h,
        };
        match self.show_menu(state) {
            Some(MenuAction::ToggleHidden) => sink.send(Event::ToggleHidden),
            Some(MenuAction::SetAutostart(on)) => match set_autostart(on) {
                Ok(()) => log::solved("Mengatur autostart"),
                Err(error) => log::failed("Mengatur autostart", error),
            },
            Some(MenuAction::SetFormat24h(format_24h)) => {
                sink.send(Event::SetFormat24h(format_24h));
                match config::save(&config::dir(), &Config { format_24h }) {
                    Ok(()) => log::solved("Menyimpan pengaturan"),
                    Err(error) => log::failed("Menyimpan pengaturan", error),
                }
            }
            Some(MenuAction::Quit) => {
                // SAFETY: the window belongs to this thread.
                let _ = unsafe { DestroyWindow(self.hwnd) };
            }
            None => {}
        }
    }

    /// Shows the menu at the mouse pointer and waits until it closes. Dispatches
    /// messages meanwhile.
    pub fn show_menu(&self, state: MenuState) -> Option<MenuAction> {
        match self.try_show_menu(state) {
            Ok(id) => action(id, state),
            Err(error) => {
                log::failed("Membuka menu", error);
                None
            }
        }
    }

    /// The id of the chosen item, or 0.
    fn try_show_menu(&self, state: MenuState) -> Result<i32> {
        // SAFETY: plain calls; the menu and `owner` are destroyed at the end.
        unsafe {
            let mut at = POINT::default();
            GetCursorPos(&mut at)?;
            // The menu only closes on a click elsewhere if its owner is the
            // foreground window. The pill never is, so an invisible window does it.
            let owner = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                None,
                WS_POPUP,
                at.x,
                at.y,
                0,
                0,
                None,
                None,
                None,
                None,
            )?;
            let id = track_menu(owner, at, state);
            let _ = DestroyWindow(owner);
            // Makes the switch to the next window complete, so that the menu can
            // open again right away.
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            id
        }
    }
}

unsafe fn track_menu(owner: HWND, at: POINT, state: MenuState) -> Result<i32> {
    let checked = |on| if on { MF_CHECKED } else { MF_STRING };
    let toggle = if state.hidden {
        w!("Tampilkan")
    } else {
        w!("Sembunyikan")
    };
    // SAFETY: the texts are static, and the menu is destroyed at the end.
    unsafe {
        let menu = CreatePopupMenu()?;
        let add = |flags, id: i32, text| AppendMenuW(menu, flags, id as usize, text);
        let chosen = add(MF_STRING, TOGGLE_HIDDEN, toggle)
            .and_then(|()| {
                let text = w!("Jalankan saat Windows menyala");
                add(checked(state.autostart), AUTOSTART, text)
            })
            .and_then(|()| add(checked(state.format_24h), FORMAT_24H, w!("Format 24 jam")))
            .and_then(|()| add(MF_SEPARATOR, 0, PCWSTR::null()))
            .and_then(|()| add(MF_STRING, QUIT, w!("Keluar")))
            .map(|()| {
                let _ = SetForegroundWindow(owner);
                let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
                TrackPopupMenuEx(menu, flags.0, at.x, at.y, owner, None).0
            });
        let _ = DestroyMenu(menu);
        chosen
    }
}

/// The image in `ICON` for `size` pixels: the smallest that is large enough, or
/// the largest.
fn icon_image(size: i32) -> &'static [u8] {
    let number = |at: usize, len: usize| {
        let bytes = ICON[at..at + len].iter().rev();
        bytes.fold(0, |n, &byte| n << 8 | usize::from(byte))
    };
    // The file starts with the number of images, then 16 bytes about each, sorted
    // by size: the width, and at the end the length and the place of the image.
    let mut entries = (0..number(4, 2)).map(|i| 6 + 16 * i);
    let large_enough = |&entry: &usize| number(entry, 1) as i32 >= size;
    let entry = entries.clone().find(large_enough).or(entries.next_back());
    let entry = entry.expect("the icon has images");
    let (len, at) = (number(entry + 8, 4), number(entry + 12, 4));
    &ICON[at..at + len]
}

fn load_icon(size: i32) -> Result<HICON> {
    const VERSION: u32 = 0x0003_0000;
    // SAFETY: the image is static; the caller owns the icon.
    unsafe {
        CreateIconFromResourceEx(icon_image(size), true, VERSION, size, size, LR_DEFAULTCOLOR)
    }
}

/// The registry value that starts this `.exe`: its path in quotes.
fn run_command() -> std::io::Result<Vec<u16>> {
    let exe = std::env::current_exe()?;
    let quote = u16::from(b'"');
    let path = exe.as_os_str().encode_wide();
    Ok([quote].into_iter().chain(path).chain([quote, 0]).collect())
}

/// Whether Windows starts this `.exe` at login.
fn autostart() -> bool {
    let Ok(command) = run_command() else {
        return false;
    };
    let mut value = vec![0_u16; command.len()];
    let mut size = size_of_val(&value[..]) as u32;
    // SAFETY: `size` is the size of `value`. A longer value fails.
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            RUN_VALUE,
            RRF_RT_REG_SZ,
            None,
            Some(value.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    read.is_ok() && value == command
}

fn set_autostart(on: bool) -> std::io::Result<()> {
    // SAFETY: the pointer and the size describe `command`, which outlives the call.
    let result = unsafe {
        if on {
            let command = run_command()?;
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                RUN_VALUE,
                REG_SZ.0,
                Some(command.as_ptr().cast()),
                size_of_val(&command[..]) as u32,
            )
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE)
        }
    };
    if !on && result == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    Ok(result.ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_switches_to_the_opposite() {
        for on in [false, true] {
            let state = MenuState {
                hidden: on,
                autostart: on,
                format_24h: on,
            };
            let act = |id| action(id, state);
            assert_eq!(act(TOGGLE_HIDDEN), Some(MenuAction::ToggleHidden));
            assert_eq!(act(AUTOSTART), Some(MenuAction::SetAutostart(!on)));
            assert_eq!(act(FORMAT_24H), Some(MenuAction::SetFormat24h(!on)));
            assert_eq!(act(QUIT), Some(MenuAction::Quit));
            assert_eq!(act(0), None);
        }
    }

    #[test]
    fn icon_fits_the_scale() {
        // The second number of an image is its width.
        let width = |size| icon_image(size)[4];
        let sizes = [15, 16, 17, 20, 24, 28, 32, 40, 48, 64];
        assert_eq!(sizes.map(width), [16, 16, 20, 20, 24, 32, 32, 48, 48, 48]);
        for size in sizes {
            let icon = load_icon(size).unwrap();
            // SAFETY: the icon was just created.
            unsafe { DestroyIcon(icon) }.unwrap();
        }
    }

    #[test]
    fn autostart_command_is_the_quoted_exe() {
        let command = String::from_utf16(&run_command().unwrap()).unwrap();
        let exe = std::env::current_exe().unwrap();
        assert_eq!(command, format!("\"{}\"\0", exe.display()));
    }
}
