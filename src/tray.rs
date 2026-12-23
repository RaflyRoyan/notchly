//! Tray icon with its menu, and autostart.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, GetLastError, HWND, LPARAM, POINT, SetLastError, WPARAM,
};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DestroyIcon,
    DestroyMenu, DestroyWindow, GetCursorPos, HICON, HMENU, LR_DEFAULTCOLOR, MENU_ITEM_FLAGS,
    MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, PostMessageW, RegisterWindowMessageW,
    SM_CXSMICON, SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenuEx, WM_APP, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{Error, HSTRING, PCWSTR, Result, w};

use crate::backoff::Backoff;
use crate::config::{self, Config};
use crate::log;
use crate::prayer::{CITIES, City};
use crate::state::Event;
use crate::window::EventSink;

/// Posted to the window when its message loop should call `Tray::open_menu`.
pub const WM_MENU: u32 = WM_APP + 2;
/// Sent by the icon.
const WM_ICON: u32 = WM_APP + 3;
const ICON_ID: u32 = 1;
/// How often to try to add the icon: over a little more than two minutes.
const ATTEMPTS: u32 = 6;
const ICON: &[u8] = include_bytes!("../assets/notchly.ico");

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
/// Where Windows notes which entries of `RUN_KEY` the user disabled, for example in
/// Task Manager. The values have the same names.
const APPROVED_KEY: PCWSTR =
    w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");
const RUN_VALUE: PCWSTR = w!("Notchly");

/// What the menu shows.
#[derive(Clone, Copy)]
pub struct MenuState {
    /// The user hid the pill.
    pub hidden: bool,
    pub autostart: bool,
    pub format_24h: bool,
    pub city: Option<&'static City>,
}

#[derive(Debug, PartialEq)]
pub enum MenuAction {
    ToggleHidden,
    SetAutostart(bool),
    SetFormat24h(bool),
    SetCity(Option<&'static City>),
    Quit,
}

const TOGGLE_HIDDEN: i32 = 1;
const AUTOSTART: i32 = 2;
const FORMAT_24H: i32 = 3;
const QUIT: i32 = 4;
const NO_CITY: i32 = 5;
/// The first of `CITIES`; the others follow.
const FIRST_CITY: i32 = 100;

/// What choosing the item `id` means. `None` if the menu was closed (0).
fn action(id: i32, state: MenuState) -> Option<MenuAction> {
    match id {
        TOGGLE_HIDDEN => Some(MenuAction::ToggleHidden),
        AUTOSTART => Some(MenuAction::SetAutostart(!state.autostart)),
        FORMAT_24H => Some(MenuAction::SetFormat24h(!state.format_24h)),
        QUIT => Some(MenuAction::Quit),
        NO_CITY => Some(MenuAction::SetCity(None)),
        _ => {
            let city = CITIES.get(usize::try_from(id - FIRST_CITY).ok()?)?;
            Some(MenuAction::SetCity(Some(city)))
        }
    }
}

/// The tray icon of a window.
pub struct Tray {
    hwnd: HWND,
    /// The message that Explorer sends when it has a new, empty taskbar.
    taskbar_created: u32,
    adding: Arc<Adding>,
}

/// Shared with the threads that add the icon.
#[derive(Default)]
struct Adding {
    /// The latest thread; older ones stop. `Tray::remove` stops all.
    latest: AtomicU32,
    /// Held during a call to Explorer, so that no thread adds a removed icon.
    calling: Mutex<()>,
}

impl Tray {
    /// Does not show the icon yet: `on_message` must work before `add`.
    pub fn new(hwnd: HWND) -> Result<Tray> {
        // SAFETY: the name is static.
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        if taskbar_created == 0 {
            return Err(Error::from_thread());
        }
        Ok(Tray {
            hwnd,
            taskbar_created,
            adding: Arc::default(),
        })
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

    /// Shows the icon, or updates it: `TaskbarCreated` also comes when the taskbar
    /// changes its scale. Explorer can take seconds to answer, for example at
    /// login, so a thread of its own waits for it and tries again if necessary.
    pub fn add(&self) {
        let hwnd = self.hwnd.0 as isize;
        let adding = self.adding.clone();
        let this = adding.latest.fetch_add(1, Ordering::SeqCst) + 1;
        let attempt = move || {
            let _calling = adding
                .calling
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            adding.latest.load(Ordering::SeqCst) != this
                || log::checked("Memasang ikon tray", put_icon(HWND(hwnd as _))).is_some()
        };
        let thread =
            std::thread::Builder::new().spawn(move || keep_trying(attempt, std::thread::sleep));
        if let Err(error) = thread {
            log::failed("Memulai ikon tray", error);
        }
    }

    /// Removes the icon. The window must still exist.
    pub fn remove(&self) {
        self.adding.latest.fetch_add(1, Ordering::SeqCst);
        let _calling = self
            .adding
            .calling
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // SAFETY: the data outlives the call. It fails if there is no icon.
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &icon_data(self.hwnd)) };
    }

    /// Shows the menu and does what the user chooses. Dispatches messages until
    /// the menu closes.
    pub fn open_menu(&self, state: MenuState, sink: &EventSink) {
        match self.show_menu(state) {
            Some(MenuAction::ToggleHidden) => sink.send(Event::ToggleHidden),
            Some(MenuAction::SetAutostart(on)) => match set_autostart(on) {
                Ok(()) => log::solved("Mengatur autostart"),
                Err(error) => log::failed("Mengatur autostart", error),
            },
            Some(MenuAction::SetFormat24h(format_24h)) => {
                sink.send(Event::SetFormat24h(format_24h));
                save(format_24h, state.city);
            }
            Some(MenuAction::SetCity(city)) => {
                sink.send(Event::SetCity(city));
                save(state.format_24h, city);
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
        let id = log::checked("Membuka menu", self.try_show_menu(state))?;
        action(id, state)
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

fn save(format_24h: bool, city: Option<&City>) {
    let city = city.map(|city| city.name.to_owned());
    match config::save(&config::dir(), &Config { format_24h, city }) {
        Ok(()) => log::solved("Menyimpan pengaturan"),
        Err(error) => log::failed("Menyimpan pengaturan", error),
    }
}

/// Runs `attempt` until it returns `true`, but only `ATTEMPTS` times.
fn keep_trying(mut attempt: impl FnMut() -> bool, mut sleep: impl FnMut(Duration)) {
    let mut backoff = Backoff::default();
    for left in (0..ATTEMPTS).rev() {
        if attempt() {
            return;
        }
        if left > 0 {
            sleep(backoff.pause());
        }
    }
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ICON_ID,
        ..Default::default()
    }
}

/// Makes Explorer show the icon of `hwnd`.
fn put_icon(hwnd: HWND) -> Result<()> {
    let mut data = icon_data(hwnd);
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    data.uCallbackMessage = WM_ICON;
    for (to, from) in data.szTip.iter_mut().zip("Notchly".encode_utf16()) {
        *to = from;
    }
    // SAFETY: `data` outlives the calls, and the taskbar copies the icon.
    unsafe {
        let size = GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForWindow(hwnd));
        data.hIcon = load_icon(size)?;
        // Adding an icon that exists fails, and it can exist although Explorer
        // answered too late. So the change comes first.
        let shown = Shell_NotifyIconW(NIM_MODIFY, &data)
            .ok()
            .or_else(|_| Shell_NotifyIconW(NIM_ADD, &data).ok());
        let _ = DestroyIcon(data.hIcon);
        shown
    }
}

fn checked(on: bool) -> MENU_ITEM_FLAGS {
    if on { MF_CHECKED } else { MF_STRING }
}

/// Appends the submenu with the cities to `menu`.
unsafe fn add_cities(menu: HMENU, chosen: Option<&City>) -> Result<()> {
    // SAFETY: the texts outlive the calls. `menu` owns the submenu once it is in it.
    unsafe {
        let cities = CreatePopupMenu()?;
        let filled = AppendMenuW(
            cities,
            checked(chosen.is_none()),
            NO_CITY as usize,
            w!("Mati"),
        )
        .and_then(|()| AppendMenuW(cities, MF_SEPARATOR, 0, None))
        .and_then(|()| {
            CITIES
                .iter()
                .zip(FIRST_CITY as usize..)
                .try_for_each(|(city, id)| {
                    let flags = checked(chosen == Some(city));
                    AppendMenuW(cities, flags, id, &HSTRING::from(city.name))
                })
        })
        .and_then(|()| AppendMenuW(menu, MF_POPUP, cities.0 as usize, w!("Jadwal shalat")));
        if filled.is_err() {
            let _ = DestroyMenu(cities);
        }
        filled
    }
}

unsafe fn track_menu(owner: HWND, at: POINT, state: MenuState) -> Result<i32> {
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
            .and_then(|()| add_cities(menu, state.city))
            .and_then(|()| add(MF_SEPARATOR, 0, PCWSTR::null()))
            .and_then(|()| add(MF_STRING, QUIT, w!("Keluar")))
            .and_then(|()| {
                let focused = SetForegroundWindow(owner).as_bool();
                let focused = focused
                    .then_some(())
                    .ok_or_else(|| io::Error::other("ditolak Windows"));
                log::checked("Memberi fokus ke menu", focused);
                let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
                // 0 means closed without a choice, or an error.
                SetLastError(ERROR_SUCCESS);
                let id = TrackPopupMenuEx(menu, flags.0, at.x, at.y, owner, None).0;
                if id == 0 {
                    GetLastError().ok()?;
                }
                Ok(id)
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
fn run_command() -> io::Result<Vec<u16>> {
    let exe = std::env::current_exe()?;
    let quote = u16::from(b'"');
    let path = exe.as_os_str().encode_wide();
    Ok([quote].into_iter().chain(path).chain([quote, 0]).collect())
}

/// Whether Windows starts this `.exe` at login.
pub fn autostart() -> bool {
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
    read.is_ok() && value == command && is_approved(read_approved().as_deref())
}

/// Whether Windows may start an entry with this `StartupApproved` value: the first
/// byte is odd if the user disabled it. Without a value it is enabled.
fn is_approved(value: Option<&[u8]>) -> bool {
    value
        .and_then(|bytes| bytes.first())
        .is_none_or(|first| first % 2 == 0)
}

/// The `StartupApproved` value of Notchly.
fn read_approved() -> Option<Vec<u8>> {
    // Windows writes 12 bytes.
    let mut value = vec![0; 64];
    let mut size = value.len() as u32;
    // SAFETY: `size` is the size of `value`. A longer value fails.
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            APPROVED_KEY,
            RUN_VALUE,
            RRF_RT_REG_BINARY,
            None,
            Some(value.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    value.truncate(size as usize);
    read.is_ok().then_some(value)
}

/// Either way, nothing remains of a choice made in Task Manager.
fn set_autostart(on: bool) -> io::Result<()> {
    if on {
        let command = run_command()?;
        // SAFETY: the pointer and the size describe `command`, which outlives the call.
        let result = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                RUN_VALUE,
                REG_SZ.0,
                Some(command.as_ptr().cast()),
                size_of_val(&command[..]) as u32,
            )
        };
        result.ok()?;
    } else {
        delete_value(RUN_KEY)?;
    }
    delete_value(APPROVED_KEY)
}

/// Deletes the value of Notchly in `key`, if there is one.
fn delete_value(key: PCWSTR) -> io::Result<()> {
    // SAFETY: the names are static.
    let result = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, RUN_VALUE) };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    Ok(result.ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_is_tried_a_few_times() {
        let run = |works_at| {
            let (mut attempts, mut pauses) = (0, vec![]);
            keep_trying(
                || {
                    attempts += 1;
                    attempts == works_at
                },
                |pause| pauses.push(pause.as_secs()),
            );
            (attempts, pauses)
        };
        assert_eq!(run(1), (1, vec![]));
        assert_eq!(run(3), (3, vec![5, 10]));
        assert_eq!(run(99), (6, vec![5, 10, 20, 40, 60]));
    }

    #[test]
    fn menu_switches_to_the_opposite() {
        for on in [false, true] {
            let state = MenuState {
                hidden: on,
                autostart: on,
                format_24h: on,
                city: None,
            };
            let act = |id| action(id, state);
            assert_eq!(act(TOGGLE_HIDDEN), Some(MenuAction::ToggleHidden));
            assert_eq!(act(AUTOSTART), Some(MenuAction::SetAutostart(!on)));
            assert_eq!(act(FORMAT_24H), Some(MenuAction::SetFormat24h(!on)));
            assert_eq!(act(QUIT), Some(MenuAction::Quit));
            assert_eq!(act(NO_CITY), Some(MenuAction::SetCity(None)));
            let last = FIRST_CITY + CITIES.len() as i32 - 1;
            assert_eq!(act(last), Some(MenuAction::SetCity(CITIES.last())));
            assert_eq!(act(last + 1), None);
            assert_eq!(act(0), None);
        }
    }

    #[test]
    fn cities_are_in_the_menu() {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetMenuItemCount, GetMenuState, GetSubMenu, MF_BYCOMMAND,
        };
        let id = |name| {
            let at = CITIES.iter().position(|city| city.name == name);
            FIRST_CITY + at.unwrap() as i32
        };
        // SAFETY: the menu is created, queried and destroyed here.
        unsafe {
            let menu = CreatePopupMenu().unwrap();
            add_cities(menu, crate::prayer::find_city("Medan")).unwrap();
            let cities = GetSubMenu(menu, 0);
            assert_eq!(GetMenuItemCount(Some(cities)), CITIES.len() as i32 + 2);
            let is_checked =
                |id: i32| GetMenuState(cities, id as u32, MF_BYCOMMAND) & MF_CHECKED.0 != 0;
            assert!(is_checked(id("Medan")));
            assert!(!is_checked(id("Ambon")) && !is_checked(NO_CITY));
            DestroyMenu(menu).unwrap();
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
    fn startup_approval_is_in_the_first_byte() {
        assert!(is_approved(None));
        assert!(is_approved(Some(&[])));
        for (first, approved) in [(2, true), (6, true), (0, true), (3, false), (7, false)] {
            let mut value = [0; 12];
            value[0] = first;
            assert_eq!(is_approved(Some(&value)), approved, "{first}");
        }
        // The rest is the time when it was disabled.
        assert!(is_approved(Some(&[2, 0, 0, 0, 1, 3, 5])));
    }

    #[test]
    fn autostart_command_is_the_quoted_exe() {
        let command = String::from_utf16(&run_command().unwrap()).unwrap();
        let exe = std::env::current_exe().unwrap();
        assert_eq!(command, format!("\"{}\"\0", exe.display()));
    }
}
