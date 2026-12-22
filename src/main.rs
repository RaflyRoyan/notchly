#![windows_subsystem = "windows"]

use notchly::media;
use notchly::state::Effect;
use notchly::window::Window;

fn main() -> windows::core::Result<()> {
    let window = Window::open()?;
    let media = media::start(window.event_sink());
    window.run(move |effect| {
        if let Effect::Media(command) = effect {
            media.send(command);
        }
    })
}
