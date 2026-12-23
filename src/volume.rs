//! Volume of the default output device.
//!
//! Windows calls the callbacks on threads of its own. They only send events; all
//! calls to the device come from the UI thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use windows::Win32::Foundation::{ERROR_NOT_FOUND, PROPERTYKEY};
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE, EDataFlow, ERole, IMMDevice, IMMDeviceEnumerator,
    IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator, eMultimedia, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::{GUID, PCWSTR, Result, implement};

use crate::backoff::Backoff;
use crate::log;
use crate::state::{Event, VolumeInfo};
use crate::window::EventSink;

/// Marks the changes made by Notchly in the notifications from Windows.
const NOTCHLY_CONTEXT: GUID = GUID::from_u128(0x632c7b0c_28d2_46e9_a188_24d48e1ea67d);

/// What a volume notification means for the UI. `App` already shows the changes
/// that Notchly made itself, and an echo would move the slider back during a drag.
pub fn from_notification(context: GUID, level: f32, muted: bool) -> Option<VolumeInfo> {
    (context != NOTCHLY_CONTEXT).then_some(VolumeInfo { level, muted })
}

/// The event for a change of default device, if it concerns the device that Notchly
/// controls.
fn device_event(flow: EDataFlow, role: ERole) -> Option<Event> {
    (flow == eRender && role == eMultimedia).then_some(Event::DefaultDeviceChanged)
}

/// Follows and sets the volume of the default output device. Belongs to the
/// thread that created it.
pub struct Volume {
    sink: EventSink,
    /// Empty while Windows refuses to report devices.
    devices: Option<Devices>,
    /// Empty without a working device.
    endpoint: Option<Endpoint>,
    retry: Retry,
}

impl Volume {
    /// Starts following the default device and sends its volume. Fails only if this
    /// thread cannot use COM; after other errors it tries again later.
    pub fn new(sink: EventSink) -> Result<Volume> {
        // SAFETY: no pointers. The thread keeps COM until it ends. It owns a
        // window, so it gets an apartment of its own.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
        let mut volume = Volume {
            sink,
            devices: None,
            endpoint: None,
            retry: Retry::default(),
        };
        volume.rebind();
        Ok(volume)
    }

    /// Switches to the current default device and sends its volume, or `None` if
    /// there is no working device.
    pub fn rebind(&mut self) {
        // The old device must not send anything after this.
        self.endpoint = None;
        match self.open_default() {
            Ok(endpoint) => {
                self.endpoint = Some(endpoint);
                self.retry.reset();
                log::solved("Membuka perangkat audio");
            }
            Err(error) => {
                log::failed("Membuka perangkat audio", error.clone());
                self.sink.send(Event::Volume(None));
                // Windows reports when there is a device again, but not when a
                // failing one recovers. Without `devices` it reports nothing.
                if self.devices.is_some() && error.code() == ERROR_NOT_FOUND.to_hresult() {
                    self.retry.reset();
                } else {
                    self.retry.later(&self.sink, Event::DefaultDeviceChanged);
                }
            }
        }
    }

    fn open_default(&mut self) -> Result<Endpoint> {
        let devices = match self.devices.take() {
            Some(devices) => devices,
            None => Devices::open(&self.sink, device_event)?,
        };
        let devices = self.devices.insert(devices);
        Endpoint::open(&devices.default(eRender, eMultimedia)?, &self.sink)
    }

    /// Sets the level from 0 to 1. Muting stays as it is, and so does the balance
    /// between channels, except that Windows forgets it at 0.
    pub fn set_level(&self, level: f32) {
        self.change(|volume| {
            // SAFETY: the context is a constant.
            unsafe { volume.SetMasterVolumeLevelScalar(level, &NOTCHLY_CONTEXT) }
        });
    }

    pub fn set_mute(&self, muted: bool) {
        // SAFETY: the context is a constant.
        self.change(|volume| unsafe { volume.SetMute(muted, &NOTCHLY_CONTEXT) });
    }

    fn change(&self, set: impl FnOnce(&IAudioEndpointVolume) -> Result<()>) {
        let Some(endpoint) = &self.endpoint else {
            return;
        };
        match set(&endpoint.volume) {
            Ok(()) => log::solved("Mengubah volume"),
            Err(error) => {
                log::failed("Mengubah volume", error);
                // `App` shows a value that the device did not take, so start over.
                self.sink.send(Event::DefaultDeviceChanged);
            }
        }
    }
}

/// Sends an event later, to try something again.
#[derive(Default)]
pub(crate) struct Retry {
    backoff: Backoff,
    /// Whether a thread is waiting to send it.
    waiting: Arc<AtomicBool>,
}

impl Retry {
    pub fn reset(&mut self) {
        self.backoff.reset();
    }

    /// Sends `event` after a pause, unless that is already planned.
    pub fn later(&mut self, sink: &EventSink, event: Event) {
        if self.waiting.swap(true, Ordering::Relaxed) {
            return;
        }
        let pause = self.backoff.pause();
        let (sink, waiting) = (sink.clone(), self.waiting.clone());
        let thread = std::thread::Builder::new().spawn(move || {
            std::thread::sleep(pause);
            waiting.store(false, Ordering::Relaxed);
            sink.send(event);
        });
        if let Err(error) = thread {
            log::failed("Mencoba lagi perangkat audio", error);
            self.waiting.store(false, Ordering::Relaxed);
        }
    }
}

/// Finds devices, and reports changes of the default device until this is dropped.
pub(crate) struct Devices {
    enumerator: IMMDeviceEnumerator,
    client: IMMNotificationClient,
}

impl Devices {
    /// `event` tells what to send when the default device of a kind changes.
    pub fn open(sink: &EventSink, event: fn(EDataFlow, ERole) -> Option<Event>) -> Result<Devices> {
        // SAFETY: COM is initialized. `drop` unregisters the client.
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
            let client = DeviceClient {
                sink: sink.clone(),
                event,
            }
            .into();
            enumerator.RegisterEndpointNotificationCallback(&client)?;
            Ok(Devices { enumerator, client })
        }
    }

    pub fn default(&self, flow: EDataFlow, role: ERole) -> Result<IMMDevice> {
        // SAFETY: plain call.
        unsafe { self.enumerator.GetDefaultAudioEndpoint(flow, role) }
    }
}

impl Drop for Devices {
    fn drop(&mut self) {
        // SAFETY: `open` registered the client.
        let _ = unsafe {
            self.enumerator
                .UnregisterEndpointNotificationCallback(&self.client)
        };
    }
}

/// A device whose volume changes are sent to the UI thread until this is dropped.
struct Endpoint {
    volume: IAudioEndpointVolume,
    callback: IAudioEndpointVolumeCallback,
    gate: Arc<Gate>,
}

impl Endpoint {
    /// Sends the current volume of `device` and follows its changes.
    fn open(device: &IMMDevice, sink: &EventSink) -> Result<Endpoint> {
        let gate = Arc::new(Gate::default());
        let callback = VolumeCallback {
            sink: sink.clone(),
            gate: gate.clone(),
        };
        // SAFETY: `drop` unregisters the callback.
        let endpoint = unsafe {
            let volume: IAudioEndpointVolume = device.Activate(CLSCTX_INPROC_SERVER, None)?;
            let callback = callback.into();
            volume.RegisterControlChangeNotify(&callback)?;
            Endpoint {
                volume,
                callback,
                gate,
            }
        };
        // Read after registering, to not miss a change.
        // SAFETY: plain calls.
        let (level, muted) = unsafe {
            (
                endpoint.volume.GetMasterVolumeLevelScalar()?,
                endpoint.volume.GetMute()?.as_bool(),
            )
        };
        endpoint
            .gate
            .reading(|| sink.send(Event::Volume(Some(VolumeInfo { level, muted }))));
        Ok(endpoint)
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        // A callback can still be running. It sends its event before this returns,
        // or not at all.
        self.gate.close();
        // SAFETY: `open` registered the callback.
        let _ = unsafe { self.volume.UnregisterControlChangeNotify(&self.callback) };
    }
}

#[derive(Default, PartialEq)]
enum Stage {
    /// The volume at the start is not known yet.
    #[default]
    Opening,
    Following,
    Closed,
}

/// Keeps the events of one device in order. Held only to send an event, which
/// does not wait, and never during a call to the device.
#[derive(Default)]
struct Gate(Mutex<Stage>);

impl Gate {
    /// Sends a change, unless the device was released.
    fn change(&self, send: impl FnOnce()) {
        let mut stage = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if *stage != Stage::Closed {
            *stage = Stage::Following;
            send();
        }
    }

    /// Sends the volume read at the start, unless a newer change came first.
    fn reading(&self, send: impl FnOnce()) {
        let mut stage = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if *stage == Stage::Opening {
            *stage = Stage::Following;
            send();
        }
    }

    fn close(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Stage::Closed;
    }
}

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeCallback {
    sink: EventSink,
    gate: Arc<Gate>,
}

impl IAudioEndpointVolumeCallback_Impl for VolumeCallback_Impl {
    fn OnNotify(&self, data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        // SAFETY: Windows passes data that is valid during the call.
        if let Some(data) = unsafe { data.as_ref() }
            && let Some(volume) = from_notification(
                data.guidEventContext,
                data.fMasterVolume,
                data.bMuted.as_bool(),
            )
        {
            self.gate
                .change(|| self.sink.send(Event::Volume(Some(volume))));
        }
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct DeviceClient {
    sink: EventSink,
    event: fn(EDataFlow, ERole) -> Option<Event>,
}

impl IMMNotificationClient_Impl for DeviceClient_Impl {
    /// `device` is null when the last device went away.
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _device: &PCWSTR) -> Result<()> {
        if let Some(event) = (self.event)(flow, role) {
            self.sink.send(event);
        }
        Ok(())
    }

    fn OnDeviceStateChanged(&self, _device: &PCWSTR, _state: DEVICE_STATE) -> Result<()> {
        Ok(())
    }

    fn OnDeviceAdded(&self, _device: &PCWSTR) -> Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, _device: &PCWSTR) -> Result<()> {
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _device: &PCWSTR, _key: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Media::Audio::{eCapture, eCommunications, eConsole};

    use super::*;

    #[test]
    fn ignores_own_changes() {
        assert_eq!(from_notification(NOTCHLY_CONTEXT, 0.5, false), None);
        assert_eq!(
            from_notification(GUID::zeroed(), 0.5, false),
            Some(VolumeInfo {
                level: 0.5,
                muted: false
            })
        );
    }

    #[test]
    fn follows_only_the_default_multimedia_output() {
        let changed = Some(Event::DefaultDeviceChanged);
        assert_eq!(device_event(eRender, eMultimedia), changed);
        assert_eq!(device_event(eRender, eConsole), None);
        assert_eq!(device_event(eRender, eCommunications), None);
        assert_eq!(device_event(eCapture, eMultimedia), None);
    }

    #[test]
    fn released_device_sends_nothing() {
        let gate = Gate::default();
        gate.close();
        gate.change(|| panic!("sent a change"));
        gate.reading(|| panic!("sent a reading"));
    }

    #[test]
    fn a_change_replaces_an_older_reading() {
        let gate = Gate::default();
        let mut sent = vec![];
        gate.change(|| sent.push("change"));
        gate.reading(|| sent.push("reading"));
        gate.change(|| sent.push("change"));
        assert_eq!(sent, ["change", "change"]);

        let gate = Gate::default();
        let mut sent = vec![];
        gate.reading(|| sent.push("reading"));
        gate.change(|| sent.push("change"));
        assert_eq!(sent, ["reading", "change"]);
    }
}
