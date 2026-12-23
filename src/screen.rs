//! The monitors of the PC.

use windows::Win32::Foundation::{LPARAM, POINT, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTOPRIMARY, MONITORINFOEXW,
    MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::core::{BOOL, Result};

/// The monitor that the pill is on.
pub struct Screen {
    pub monitor: HMONITOR,
    pub area: RECT,
    pub dpi: u32,
}

impl Screen {
    /// The monitor with this name, or else the primary one.
    pub fn find(name: Option<&str>) -> Result<Screen> {
        let chosen = name.and_then(|name| {
            let mut monitors = handles().into_iter();
            monitors.find(|monitor| info(*monitor).is_ok_and(|info| device_name(&info) == name))
        });
        // SAFETY: every pointer passed refers to a local that outlives the call.
        unsafe {
            let monitor = chosen
                .unwrap_or_else(|| MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY));
            let (mut dpi, mut dpi_y) = (96, 96);
            GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y)?;
            Ok(Screen {
                monitor,
                area: info(monitor)?.monitorInfo.rcMonitor,
                dpi,
            })
        }
    }
}

/// A monitor to choose from.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// Such as `\\.\DISPLAY1`.
    pub name: String,
    /// In pixels.
    pub width: i32,
    pub height: i32,
}

impl Choice {
    /// What the menu shows.
    pub fn label(&self) -> String {
        let number = self.name.trim_start_matches(|c: char| !c.is_ascii_digit());
        format!("Monitor {number} ({} x {})", self.width, self.height)
    }
}

/// The connected monitors, sorted by name.
pub fn choices() -> Vec<Choice> {
    let mut choices: Vec<_> = handles()
        .into_iter()
        .filter_map(|monitor| info(monitor).ok())
        .map(|info| {
            let area = info.monitorInfo.rcMonitor;
            Choice {
                name: device_name(&info),
                width: area.right - area.left,
                height: area.bottom - area.top,
            }
        })
        .collect();
    choices.sort_by(|a, b| a.name.cmp(&b.name));
    choices
}

fn handles() -> Vec<HMONITOR> {
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        list: LPARAM,
    ) -> BOOL {
        // SAFETY: `list` is the vector below, which nothing else uses meanwhile.
        unsafe { (*(list.0 as *mut Vec<HMONITOR>)).push(monitor) };
        TRUE
    }
    let mut monitors = vec![];
    // SAFETY: `collect` only runs during the call, and `monitors` outlives it.
    let _ = unsafe {
        let list = LPARAM(&raw mut monitors as isize);
        EnumDisplayMonitors(None, None, Some(collect), list)
    };
    monitors
}

fn info(monitor: HMONITOR) -> Result<MONITORINFOEXW> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `info` states its size, so the call may fill all of it.
    unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast()) }.ok()?;
    Ok(info)
}

fn device_name(info: &MONITORINFOEXW) -> String {
    let name = info.szDevice.split(|c| *c == 0).next().unwrap_or_default();
    String::from_utf16_lossy(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_each_monitor_and_falls_back_to_the_primary_one() {
        let primary = Screen::find(None).unwrap();
        assert_eq!((primary.area.left, primary.area.top), (0, 0));
        assert_eq!(Screen::find(Some("hilang")).unwrap().area, primary.area);
        let choices = choices();
        assert!(!choices.is_empty());
        for choice in choices {
            let area = Screen::find(Some(&choice.name)).unwrap().area;
            let size = (area.right - area.left, area.bottom - area.top);
            assert_eq!(size, (choice.width, choice.height));
        }
    }

    #[test]
    fn label_has_the_number_and_size() {
        let choice = Choice {
            name: r"\\.\DISPLAY12".into(),
            width: 1920,
            height: 1080,
        };
        assert_eq!(choice.label(), "Monitor 12 (1920 x 1080)");
    }
}
