//! Direct2D drawing into a composition swap chain.

use std::sync::Arc;

use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_BRUSH_PROPERTIES1,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1BitmapBrush1, ID2D1DeviceContext,
    ID2D1Factory1, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory,
    IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_PRESENT, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
};
use windows::core::{BOOL, Interface, Result, w};

use crate::state::{Cover, Scene};
use crate::ui::{self, Rect, to_px};

const fn rgb(hex: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: (hex >> 16 & 0xFF) as f32 / 255.0,
        g: (hex >> 8 & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a: 1.0,
    }
}

const BLACK: D2D1_COLOR_F = rgb(0x000000);
const WHITE: D2D1_COLOR_F = rgb(0xFFFFFF);
const MUTED: D2D1_COLOR_F = rgb(0xA6A6A6);
/// Slider track and cover placeholder.
const SURFACE: D2D1_COLOR_F = rgb(0x333333);
const ACCENT: D2D1_COLOR_F = rgb(0xFFB454);
const DISABLED: f32 = 0.35;

const COVER_RADIUS: f32 = 8.0;
const SLIDER_KNOB: f32 = 5.0;

const LEADING: DWRITE_TEXT_ALIGNMENT = DWRITE_TEXT_ALIGNMENT_LEADING;
const CENTER: DWRITE_TEXT_ALIGNMENT = DWRITE_TEXT_ALIGNMENT_CENTER;
const TRAILING: DWRITE_TEXT_ALIGNMENT = DWRITE_TEXT_ALIGNMENT_TRAILING;

const PIXEL_FORMAT: D2D1_PIXEL_FORMAT = D2D1_PIXEL_FORMAT {
    format: DXGI_FORMAT_B8G8R8A8_UNORM,
    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
};

/// Glyphs of Segoe MDL2 Assets.
mod icon {
    pub const PLAY: &str = "\u{E768}";
    pub const PAUSE: &str = "\u{E769}";
    pub const PREV: &str = "\u{E892}";
    pub const NEXT: &str = "\u{E893}";
    pub const VOLUME: &str = "\u{E767}";
    pub const MUTE: &str = "\u{E74F}";
    pub const MIC: &str = "\u{E720}";
    pub const MIC_OFF: &str = "\u{EC54}";
    pub const MUSIC: &str = "\u{E8D6}";
    pub const RESET: &str = "\u{E72C}";
}

struct Fonts {
    title: IDWriteTextFormat,
    body: IDWriteTextFormat,
    icon: IDWriteTextFormat,
    large_icon: IDWriteTextFormat,
}

impl Fonts {
    fn new() -> Result<Fonts> {
        // SAFETY: plain COM calls; the pointers refer to locals that outlive them.
        unsafe {
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut installed = None;
            dwrite.GetSystemFontCollection(&mut installed, false)?;
            let (mut index, mut exists) = (0, BOOL::default());
            if let Some(fonts) = installed {
                fonts.FindFamilyName(w!("Segoe UI Variable Text"), &mut index, &mut exists)?;
            }
            // Windows 10 only has the older family.
            let family = if exists.as_bool() {
                w!("Segoe UI Variable Text")
            } else {
                w!("Segoe UI")
            };
            let format = |family, weight, size| -> Result<IDWriteTextFormat> {
                let format = dwrite.CreateTextFormat(
                    family,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("id-ID"),
                )?;
                format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                };
                format.SetTrimming(&trimming, &dwrite.CreateEllipsisTrimmingSign(&format)?)?;
                Ok(format)
            };
            let icons = w!("Segoe MDL2 Assets");
            Ok(Fonts {
                title: format(family, DWRITE_FONT_WEIGHT_SEMI_BOLD, 14.0)?,
                body: format(family, DWRITE_FONT_WEIGHT_NORMAL, 13.0)?,
                icon: format(icons, DWRITE_FONT_WEIGHT_NORMAL, 14.0)?,
                large_icon: format(icons, DWRITE_FONT_WEIGHT_NORMAL, 24.0)?,
            })
        }
    }
}

/// How to paint one element.
#[derive(Clone, Copy)]
struct Paint {
    color: D2D1_COLOR_F,
    opacity: f32,
}

pub struct Renderer {
    context: ID2D1DeviceContext,
    swap_chain: IDXGISwapChain1,
    brush: ID2D1SolidColorBrush,
    fonts: Fonts,
    /// The current album art, without a brush if it is unusable. Holding the `Arc`
    /// keeps its address unique.
    cover: Option<(Arc<Cover>, Option<ID2D1BitmapBrush1>)>,
    dpi: u32,
    composition: IDCompositionDevice,
    visual: IDCompositionVisual,
    /// Window width that `visual` is positioned for, in DIP.
    window_width: f32,
    // Released, it would detach the swap chain from the window.
    _target: IDCompositionTarget,
}

impl Renderer {
    /// Builds the device stack for `hwnd`. `warp` selects the software rasteriser.
    pub fn new(hwnd: HWND, dpi: u32, warp: bool) -> Result<Renderer> {
        let driver = if warp {
            D3D_DRIVER_TYPE_WARP
        } else {
            D3D_DRIVER_TYPE_HARDWARE
        };

        // SAFETY: COM calls on the thread that owns `hwnd`; every pointer passed
        // refers to a local that outlives the call.
        unsafe {
            let mut d3d = None;
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                None,
            )?;
            let dxgi: IDXGIDevice = d3d.expect("device set on success").cast()?;

            let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: to_px(ui::EXPANDED.0, dpi) as u32,
                Height: to_px(ui::EXPANDED.1, dpi) as u32,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let swap_chain = factory.CreateSwapChainForComposition(&dxgi, &desc, None)?;

            let d2d: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let context = d2d
                .CreateDevice(&dxgi)?
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let surface: IDXGISurface = swap_chain.GetBuffer(0)?;
            let properties = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: PIXEL_FORMAT,
                dpiX: dpi as f32,
                dpiY: dpi as f32,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let target = context.CreateBitmapFromDxgiSurface(&surface, Some(&properties))?;
            context.SetTarget(&target);
            context.SetDpi(dpi as f32, dpi as f32);
            // ClearType needs an opaque background.
            context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

            let brush = context.CreateSolidColorBrush(&WHITE, None)?;

            let composition: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let composition_target = composition.CreateTargetForHwnd(hwnd, true)?;
            let visual = composition.CreateVisual()?;
            visual.SetContent(&swap_chain)?;
            composition_target.SetRoot(&visual)?;
            composition.Commit()?;

            Ok(Renderer {
                context,
                swap_chain,
                brush,
                fonts: Fonts::new()?,
                cover: None,
                dpi,
                composition,
                visual,
                window_width: ui::EXPANDED.0,
                _target: composition_target,
            })
        }
    }

    /// Draws and presents one frame, with the pill centred in the window. `progress`
    /// runs from 0 (closed) to 1 (open); `window_width` is in DIP.
    ///
    /// The pill is always centred in the buffer. A narrower window shifts the whole
    /// buffer, because that takes effect along with the window's own move, while a
    /// presented frame arrives later and would make the pill jump.
    pub fn draw(&mut self, scene: &Scene, progress: f32, window_width: f32) -> Result<()> {
        self.update_cover(scene.cover.as_ref());
        let closed_size = ui::closed_size(scene.stats.is_some());
        let (width, height) = ui::pill_size(closed_size, progress);
        let margin = |width: f32| to_px((ui::EXPANDED.0 - width) / 2.0, self.dpi) as f32;
        // On whole pixels, for sharp edges.
        let snap = |dip: f32| to_px(dip, self.dpi) as f32 * 96.0 / self.dpi as f32;
        let left = margin(width) * 96.0 / self.dpi as f32;
        let pill = D2D_RECT_F {
            left,
            top: 0.0,
            right: left + snap(width),
            bottom: snap(height),
        };

        // SAFETY: COM calls on the thread that created the objects; every pointer
        // passed refers to a local that outlives the call.
        unsafe {
            if self.window_width != window_width {
                self.visual.SetOffsetX2(-margin(window_width))?;
                self.composition.Commit()?;
                self.window_width = window_width;
            }
            self.context.BeginDraw();
            self.context.Clear(None);
            // The rectangle starts above the buffer so only the bottom corners show.
            let radius = ui::corner_radius(progress);
            let body = D2D_RECT_F {
                top: -radius,
                ..pill
            };
            let black = Paint {
                color: BLACK,
                opacity: 1.0,
            };
            self.fill(&body, radius, black);

            // The closed content is gone before the open content starts to appear.
            let closed = 1.0 - progress / 0.4;
            if closed > 0.0 {
                self.draw_closed(scene, &pill, closed);
            }
            let open = (progress - 0.4) / 0.6;
            if open > 0.0 {
                // The content stays in place while the pill grows around it. Its
                // last row ends above the corners, so nothing shows outside them.
                let clip = D2D_RECT_F {
                    bottom: pill.bottom - radius,
                    ..pill
                };
                self.context
                    .PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                self.draw_open(scene, open);
                self.context.PopAxisAlignedClip();
            }
            self.context.EndDraw(None, None)?;
            self.swap_chain.Present(1, DXGI_PRESENT(0)).ok()
        }
    }

    /// Clock on the left; CPU and memory use in the middle; time left or a music icon on the right.
    fn draw_closed(&self, scene: &Scene, pill: &D2D_RECT_F, opacity: f32) {
        let area = D2D_RECT_F {
            left: pill.left + 14.0,
            right: pill.right - 14.0,
            bottom: ui::COLLAPSED.1,
            ..*pill
        };
        let paint = |color| Paint { color, opacity };
        let title = &self.fonts.title;
        self.text(&scene.clock, title, LEADING, &area, paint(WHITE));
        if let Some(stats) = &scene.stats {
            self.text(stats, &self.fonts.body, CENTER, &area, paint(MUTED));
        }
        // Left of what is at the right end.
        if scene.mic_muted == Some(true) {
            let taken = match (scene.timer_active, scene.playing) {
                (true, _) => 52.0,
                (_, true) => 20.0,
                _ => 0.0,
            };
            let area = D2D_RECT_F {
                right: area.right - taken,
                ..area
            };
            self.text(
                icon::MIC_OFF,
                &self.fonts.icon,
                TRAILING,
                &area,
                paint(ACCENT),
            );
        }
        if scene.timer_active {
            let left = scene.timer_label.rsplit(' ').next().unwrap_or_default();
            let color = if scene.timer_running { ACCENT } else { MUTED };
            self.text(left, title, TRAILING, &area, paint(color));
        } else if scene.playing {
            let icon = &self.fonts.icon;
            self.text(icon::MUSIC, icon, TRAILING, &area, paint(ACCENT));
        }
    }

    /// The controls, at their `ui` positions.
    fn draw_open(&self, scene: &Scene, opacity: f32) {
        let at = |r: Rect| D2D_RECT_F {
            left: r.x,
            top: r.y,
            right: r.x + r.w,
            bottom: r.y + r.h,
        };
        let paint = |color| Paint { color, opacity };
        let enabled = |on: bool| Paint {
            color: WHITE,
            opacity: if on { opacity } else { opacity * DISABLED },
        };
        let fonts = &self.fonts;
        let button = |glyph, rect, on| {
            self.text(glyph, &fonts.icon, CENTER, &at(rect), enabled(on));
        };
        let play_or_pause = |running| if running { icon::PAUSE } else { icon::PLAY };

        match &self.cover {
            Some((_, Some(brush))) => self.fill_cover(brush, &at(ui::COVER), opacity),
            _ => {
                self.fill(&at(ui::COVER), COVER_RADIUS, paint(SURFACE));
                let area = at(ui::COVER);
                self.text(icon::MUSIC, &fonts.large_icon, CENTER, &area, paint(MUTED));
            }
        }
        self.text(
            &scene.title,
            &fonts.title,
            LEADING,
            &at(ui::TITLE),
            paint(WHITE),
        );
        self.text(
            &scene.artist,
            &fonts.body,
            LEADING,
            &at(ui::ARTIST),
            paint(MUTED),
        );
        self.text(
            &scene.clock,
            &fonts.title,
            TRAILING,
            &at(ui::CLOCK),
            paint(WHITE),
        );
        let color = if scene.prayer_due { ACCENT } else { MUTED };
        let area = at(ui::PRAYER);
        self.text(&scene.prayer, &fonts.body, TRAILING, &area, paint(color));
        let area = at(ui::HIJRI);
        self.text(&scene.hijri, &fonts.body, TRAILING, &area, paint(MUTED));
        button(icon::PREV, ui::PREV, scene.can_prev);
        button(play_or_pause(scene.playing), ui::PLAY, scene.can_toggle);
        button(icon::NEXT, ui::NEXT, scene.can_next);

        let bar = at(ui::SONG_BAR);
        let middle = (bar.top + bar.bottom) / 2.0;
        let track = D2D_RECT_F {
            left: bar.left + ui::SLIDER_INSET,
            top: middle - 1.5,
            right: bar.right - ui::SLIDER_INSET,
            bottom: middle + 1.5,
        };
        self.fill(&track, 1.5, paint(SURFACE));
        if let Some(song) = &scene.song {
            let played = D2D_RECT_F {
                right: track.left + (track.right - track.left) * song.played,
                ..track
            };
            self.fill(&played, 1.5, paint(WHITE));
            let (time, length) = (at(ui::SONG_TIME), at(ui::SONG_LENGTH));
            self.text(&song.time, &fonts.body, LEADING, &time, paint(MUTED));
            self.text(&song.length, &fonts.body, TRAILING, &length, paint(MUTED));
        }

        match scene.mic_muted {
            Some(true) => {
                let area = at(ui::MIC);
                self.text(icon::MIC_OFF, &fonts.icon, CENTER, &area, paint(ACCENT));
            }
            state => button(icon::MIC, ui::MIC, state.is_some()),
        }

        let volume = scene.volume.as_ref();
        let silent = volume.is_some_and(|v| v.muted);
        let glyph = if silent { icon::MUTE } else { icon::VOLUME };
        button(glyph, ui::MUTE, volume.is_some());
        let slider = at(ui::SLIDER);
        let middle = (slider.top + slider.bottom) / 2.0;
        let track = D2D_RECT_F {
            left: slider.left + ui::SLIDER_INSET,
            top: middle - 2.0,
            right: slider.right - ui::SLIDER_INSET,
            bottom: middle + 2.0,
        };
        self.fill(&track, 2.0, paint(SURFACE));
        if let Some(volume) = volume {
            let knob = track.left + (track.right - track.left) * volume.level.clamp(0.0, 1.0);
            let level = D2D_RECT_F {
                right: knob,
                ..track
            };
            let color = if silent { MUTED } else { ACCENT };
            self.fill(&level, 2.0, paint(color));
            let knob = D2D_RECT_F {
                left: knob - SLIDER_KNOB,
                top: middle - SLIDER_KNOB,
                right: knob + SLIDER_KNOB,
                bottom: middle + SLIDER_KNOB,
            };
            self.fill(
                &knob,
                SLIDER_KNOB,
                paint(if silent { MUTED } else { WHITE }),
            );
        }

        let label = at(ui::TIMER_LABEL);
        self.text(
            &scene.timer_label,
            &fonts.body,
            TRAILING,
            &label,
            paint(WHITE),
        );
        button(play_or_pause(scene.timer_running), ui::TIMER_TOGGLE, true);
        button(icon::RESET, ui::TIMER_RESET, scene.can_reset);
    }

    fn fill(&self, rect: &D2D_RECT_F, radius: f32, paint: Paint) {
        let shape = D2D1_ROUNDED_RECT {
            rect: *rect,
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: see `draw`.
        unsafe {
            self.brush.SetColor(&paint.color);
            self.brush.SetOpacity(paint.opacity);
            self.context.FillRoundedRectangle(&shape, &self.brush);
        }
    }

    /// One line of text, cut off with an ellipsis if it does not fit.
    fn text(
        &self,
        text: &str,
        font: &IDWriteTextFormat,
        align: DWRITE_TEXT_ALIGNMENT,
        area: &D2D_RECT_F,
        paint: Paint,
    ) {
        let text: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: see `draw`.
        unsafe {
            // Only fails for an invalid alignment value.
            let _ = font.SetTextAlignment(align);
            self.brush.SetColor(&paint.color);
            self.brush.SetOpacity(paint.opacity);
            self.context.DrawText(
                &text,
                font,
                area,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    /// Fills `area` with the middle of the cover, keeping its aspect ratio.
    fn fill_cover(&self, brush: &ID2D1BitmapBrush1, area: &D2D_RECT_F, opacity: f32) {
        let shape = D2D1_ROUNDED_RECT {
            rect: *area,
            radiusX: COVER_RADIUS,
            radiusY: COVER_RADIUS,
        };
        // SAFETY: see `draw`.
        unsafe {
            let Ok(bitmap) = brush.GetBitmap() else {
                return;
            };
            let size = bitmap.GetSize();
            let (width, height) = (area.right - area.left, area.bottom - area.top);
            let scale = (width / size.width).max(height / size.height);
            // The context has the identity transform.
            let mut place = Default::default();
            self.context.GetTransform(&mut place);
            place.m11 = scale;
            place.m22 = scale;
            place.m31 = area.left + (width - size.width * scale) / 2.0;
            place.m32 = area.top + (height - size.height * scale) / 2.0;
            brush.SetTransform(&place);
            brush.SetOpacity(opacity);
            self.context.FillRoundedRectangle(&shape, brush);
        }
    }

    /// Uploads a new cover. At most one is kept.
    fn update_cover(&mut self, cover: Option<&Arc<Cover>>) {
        let same = match (&self.cover, cover) {
            (Some((old, _)), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.cover = None;
            self.cover = cover.map(|cover| (cover.clone(), self.cover_brush(cover)));
        }
    }

    /// `None` for damaged covers. A lost device is reported by `draw` instead.
    fn cover_brush(&self, cover: &Cover) -> Option<ID2D1BitmapBrush1> {
        let bytes = u64::from(cover.width) * u64::from(cover.height) * 4;
        if bytes == 0 || cover.bgra.len() as u64 != bytes {
            return None;
        }
        let size = D2D_SIZE_U {
            width: cover.width,
            height: cover.height,
        };
        let bitmap = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: PIXEL_FORMAT,
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let brush = D2D1_BITMAP_BRUSH_PROPERTIES1 {
            interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
            ..Default::default()
        };
        let pixels = Some(cover.bgra.as_ptr().cast());
        // SAFETY: the pixel data was checked to cover the whole bitmap.
        unsafe {
            let bitmap = self
                .context
                .CreateBitmap(size, pixels, cover.width * 4, &bitmap)
                .ok()?;
            self.context
                .CreateBitmapBrush(&bitmap, Some(&brush), None)
                .ok()
        }
    }
}
