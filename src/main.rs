#![windows_subsystem = "windows"]

use notchly::media;
use notchly::state::Effect;
use notchly::volume::Volume;
use notchly::window::Window;

fn main() -> windows::core::Result<()> {
    let window = Window::open()?;
    let media = media::start(window.event_sink());
    // Without it, the pill shows the volume as unavailable.
    let mut volume = Volume::new(window.event_sink()).ok();
    window.run(move |effect| match (effect, &mut volume) {
        (Effect::Media(command), _) => media.send(command),
        (Effect::SetVolume(level), Some(volume)) => volume.set_level(level),
        (Effect::SetMute(muted), Some(volume)) => volume.set_mute(muted),
        (Effect::RebindVolume, Some(volume)) => volume.rebind(),
        _ => {}
    })
}
