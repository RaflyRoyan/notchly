#![windows_subsystem = "windows"]

use notchly::state::Effect;
use notchly::volume::Volume;
use notchly::window::Window;
use notchly::{config, log, media};
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
use windows::core::{Error, HSTRING, w};

fn main() {
    if already_running() {
        return;
    }
    let dir = config::dir();
    log::start(dir.clone());
    let window = match Window::open(config::load(&dir).format_24h) {
        Ok(window) => window,
        Err(error) => return report(error),
    };
    let media = media::start(window.event_sink());
    // Without it, the pill shows the volume as unavailable.
    let mut volume = Volume::new(window.event_sink())
        .map_err(|error| log::failed("Memulai volume", error))
        .ok();
    let result = window.run(move |effect| match (effect, &mut volume) {
        (Effect::Media(command), _) => media.send(command),
        (Effect::RefreshMedia, _) => media.refresh(),
        (Effect::SetVolume(level), Some(volume)) => volume.set_level(level),
        (Effect::SetMute(muted), Some(volume)) => volume.set_mute(muted),
        (Effect::RebindVolume, Some(volume)) => volume.rebind(),
        _ => {}
    });
    if let Err(error) = result {
        log::failed("Menjalankan Notchly", error);
    }
}

/// Whether this user already runs Notchly. If not, this process holds the mutex
/// until it ends.
fn already_running() -> bool {
    // SAFETY: the name is static, and `GetLastError` directly follows the call.
    unsafe {
        match CreateMutexW(None, false, w!(r"Local\Notchly")) {
            Ok(_) => GetLastError() == ERROR_ALREADY_EXISTS,
            // The other one runs as administrator.
            Err(error) => error.code() == ERROR_ACCESS_DENIED.to_hresult(),
        }
    }
}

/// Tells the user why Notchly cannot start.
fn report(error: Error) {
    let text = format!(
        "Notchly tidak bisa dimulai.\n\n{}",
        log::describe(error.clone())
    );
    log::failed("Memulai Notchly", error);
    // SAFETY: the texts outlive the call.
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("Notchly"), MB_ICONERROR) };
}
