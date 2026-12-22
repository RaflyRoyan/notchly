#![windows_subsystem = "windows"]

use notchly::window::Window;

fn main() -> windows::core::Result<()> {
    Window::open()?.run()
}
