//! Muting of the microphone.
//!
//! Windows has two default microphones, one of them for calls. They are often the
//! same. Both are muted together, and only count as muted if both are.

use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    AUDIO_VOLUME_NOTIFICATION_DATA, EDataFlow, ERole, IMMDevice, eCapture, eCommunications,
    eConsole,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree,
};
use windows::core::{GUID, Result, implement};

use crate::log;
use crate::state::Event;
use crate::volume::{Devices, Retry};
use crate::window::EventSink;

/// Follows and mutes the default microphones. Belongs to the thread that created it.
pub struct Mic {
    sink: EventSink,
    /// Empty while Windows refuses to report devices.
    devices: Option<Devices>,
    inputs: Vec<Input>,
    retry: Retry,
}

impl Mic {
    /// Fails only if this thread cannot use COM; after other errors it tries again
    /// later.
    pub fn new(sink: EventSink) -> Result<Mic> {
        // SAFETY: no pointers. The thread keeps COM until it ends.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
        let mut mic = Mic {
            sink,
            devices: None,
            inputs: vec![],
            retry: Retry::default(),
        };
        mic.rebind();
        Ok(mic)
    }

    /// Switches to the current default microphones and sends their state.
    pub fn rebind(&mut self) {
        self.inputs.clear();
        match self.open_defaults() {
            Ok(inputs) => {
                self.inputs = inputs;
                self.retry.reset();
                log::solved("Membuka mikrofon");
                self.refresh();
            }
            // Windows reports when there is one again.
            Err(error)
                if self.devices.is_some() && error.code() == ERROR_NOT_FOUND.to_hresult() =>
            {
                self.retry.reset();
                self.sink.send(Event::Mic(None));
            }
            Err(error) => self.fail(error),
        }
    }

    /// Reads the state again and sends it.
    pub fn refresh(&mut self) {
        if self.inputs.is_empty() {
            return;
        }
        // SAFETY: plain calls.
        let muted = |input: &Input| unsafe { input.volume.GetMute() }.map(|on| on.as_bool());
        match self.inputs.iter().map(muted).collect::<Result<Vec<_>>>() {
            Ok(muted) => self.sink.send(Event::Mic(Some(all_muted(&muted)))),
            Err(error) => {
                self.inputs.clear();
                self.fail(error);
            }
        }
    }

    pub fn set_mute(&self, muted: bool) {
        for input in &self.inputs {
            // SAFETY: the context is only read during the call.
            match unsafe { input.volume.SetMute(muted, &GUID::zeroed()) } {
                Ok(()) => log::solved("Mengubah mikrofon"),
                Err(error) => {
                    log::failed("Mengubah mikrofon", error);
                    // `App` shows a state that the device did not take.
                    self.sink.send(Event::MicChanged);
                }
            }
        }
    }

    fn fail(&mut self, error: windows::core::Error) {
        log::failed("Membuka mikrofon", error);
        self.sink.send(Event::Mic(None));
        self.retry.later(&self.sink, Event::MicDeviceChanged);
    }

    fn open_defaults(&mut self) -> Result<Vec<Input>> {
        let devices = match self.devices.take() {
            Some(devices) => devices,
            None => Devices::open(&self.sink, device_event)?,
        };
        let devices = self.devices.insert(devices);
        let mut ids = vec![];
        let mut inputs = vec![];
        for role in [eConsole, eCommunications] {
            let device = devices.default(eCapture, role)?;
            let id = device_id(&device)?;
            if !ids.contains(&id) {
                ids.push(id);
                inputs.push(Input::open(&device, &self.sink)?);
            }
        }
        Ok(inputs)
    }
}

/// One microphone that is not muted can still be heard.
fn all_muted(muted: &[bool]) -> bool {
    muted.iter().all(|on| *on)
}

fn device_event(flow: EDataFlow, _: ERole) -> Option<Event> {
    (flow == eCapture).then_some(Event::MicDeviceChanged)
}

fn device_id(device: &IMMDevice) -> Result<Vec<u16>> {
    // SAFETY: the caller owns the returned string and frees it.
    unsafe {
        let id = device.GetId()?;
        let copy = id.as_wide().to_vec();
        CoTaskMemFree(Some(id.as_ptr().cast()));
        Ok(copy)
    }
}

/// A microphone whose changes are reported until this is dropped.
struct Input {
    volume: IAudioEndpointVolume,
    callback: IAudioEndpointVolumeCallback,
}

impl Input {
    fn open(device: &IMMDevice, sink: &EventSink) -> Result<Input> {
        // SAFETY: `drop` unregisters the callback.
        unsafe {
            let volume: IAudioEndpointVolume = device.Activate(CLSCTX_INPROC_SERVER, None)?;
            let callback = MicCallback { sink: sink.clone() }.into();
            volume.RegisterControlChangeNotify(&callback)?;
            Ok(Input { volume, callback })
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        // SAFETY: `open` registered the callback.
        let _ = unsafe { self.volume.UnregisterControlChangeNotify(&self.callback) };
    }
}

/// Runs on a thread of Windows. The UI thread reads the state afterwards, so a late
/// report does no harm.
#[implement(IAudioEndpointVolumeCallback)]
struct MicCallback {
    sink: EventSink,
}

impl IAudioEndpointVolumeCallback_Impl for MicCallback_Impl {
    fn OnNotify(&self, _: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        self.sink.send(Event::MicChanged);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Media::Audio::eRender;

    use super::*;

    #[test]
    fn muted_only_if_nothing_can_be_heard() {
        assert!(all_muted(&[true]) && all_muted(&[true, true]));
        assert!(!all_muted(&[true, false]) && !all_muted(&[false]));
    }

    #[test]
    fn follows_both_default_microphones() {
        for role in [eConsole, eCommunications] {
            assert_eq!(device_event(eCapture, role), Some(Event::MicDeviceChanged));
            assert_eq!(device_event(eRender, role), None);
        }
    }
}
