//! Direct2D drawing on a transparent DirectComposition surface. All coordinates are in DIPs.
use crate::media::COVER;
use std::{cell::Cell, collections::HashMap};
use windows::Foundation::Numerics::{Matrix3x2, Vector2, Vector4};
use windows::{
    Win32::{
        Foundation::{HMODULE, HWND},
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::*,
            DirectComposition::*,
            DirectWrite::*,
            Dxgi::{Common::*, *},
        },
    },
    core::{Interface, Result, w},
};

pub type Rgb = [f32; 3];
pub const WHITE: Rgb = [1.0; 3];

#[derive(Clone, Copy)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn contains(self, (x, y): (f32, f32)) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    fn d2d(self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
}

/// Order matches the table in `Renderer::new`.
#[derive(Clone, Copy)]
pub enum Font {
    Tiny,
    Small,
    Time,
    Title,
    Body,
    Big,
    Icon,
}

#[derive(Clone, Copy)]
pub enum Align {
    Left,
    Center,
    Right,
}

pub struct Renderer {
    dc: ID2D1DeviceContext,
    factory: ID2D1Factory1,
    swap: IDXGISwapChain1,
    brush: ID2D1SolidColorBrush,
    fonts: Vec<IDWriteTextFormat>,
    /// Wraps and starts at the top, unlike the others.
    long: IDWriteTextFormat,
    write: IDWriteFactory,
    cover: Option<ID2D1BitmapBrush1>,
    images: HashMap<String, ID2D1Bitmap1>,
    target: ID2D1Bitmap1,
    shadow: ID2D1Effect,
    /// Round line ends.
    caps: ID2D1StrokeStyle1,
    /// Seconds since the page appeared, and its top edge: lower things rise into place later.
    pub enter: Cell<Option<(f32, f32)>>,
    comp: Option<(IDCompositionDevice, IDCompositionTarget, IDCompositionVisual)>,
}

impl Renderer {
    pub fn new(hwnd: HWND, width: u32, height: u32, scale: f32) -> Result<Self> {
        unsafe {
            let mut d3d: Option<ID3D11Device> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                None,
            )?;
            let dxgi: IDXGIDevice1 = d3d.unwrap().cast()?;
            dxgi.SetMaximumFrameLatency(1)?;
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dc = factory.CreateDevice(&dxgi)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let swap = dxgi.GetAdapter()?.GetParent::<IDXGIFactory2>()?.CreateSwapChainForComposition(
                &dxgi,
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: width,
                    Height: height,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 2,
                    Scaling: DXGI_SCALING_STRETCH,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                    AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                    ..Default::default()
                },
                None,
            )?;
            let target = dc.CreateBitmapFromDxgiSurface(
                &swap.GetBuffer::<IDXGISurface>(0)?,
                Some(&D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: PIXEL,
                    dpiX: 96. * scale,
                    dpiY: 96. * scale,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                    ..Default::default()
                }),
            )?;
            dc.SetTarget(&target);
            dc.SetDpi(96. * scale, 96. * scale);
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

            let comp: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let comp_target = comp.CreateTargetForHwnd(hwnd, true)?;
            let visual = comp.CreateVisual()?;
            visual.SetContent(&swap)?;
            comp_target.SetRoot(&visual)?;
            comp.Commit()?;

            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let (text, icons) = (w!("Segoe UI"), w!("Segoe MDL2 Assets"));
            let mut fonts = vec![];
            for (family, weight, size) in [
                (text, 600, 10.),
                (text, 400, 11.5),
                (text, 600, 13.),
                (text, 600, 15.),
                (text, 400, 13.),
                (text, 600, 32.),
                (icons, 400, 15.),
            ] {
                let f = dw.CreateTextFormat(
                    family,
                    None,
                    DWRITE_FONT_WEIGHT(weight),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!(""),
                )?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                let dots = dw.CreateEllipsisTrimmingSign(&f)?;
                let trim = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                };
                f.SetTrimming(&trim, &dots)?;
                fonts.push(f);
            }
            let normal = (DWRITE_FONT_WEIGHT(400), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL);
            let long = dw.CreateTextFormat(text, None, normal.0, normal.1, normal.2, 13., w!(""))?;
            let brush = dc.CreateSolidColorBrush(&color(WHITE, 1.), None)?;
            let shadow = dc.CreateEffect(&CLSID_D2D1Shadow)?;
            let comp = Some((comp, comp_target, visual));
            let round = D2D1_CAP_STYLE_ROUND;
            let caps = factory.CreateStrokeStyle(&D2D1_STROKE_STYLE_PROPERTIES1 { startCap: round, endCap: round, lineJoin: D2D1_LINE_JOIN_ROUND, miterLimit: 10., ..Default::default() }, None)?;
            Ok(Self { dc, factory, swap, brush, fonts, long, write: dw, cover: None, images: HashMap::new(), target, shadow, caps, enter: Cell::new(None), comp })
        }
    }

    /// Lets go of the window. Windows allows one renderer per window, so this comes before making the next.
    pub fn release(&mut self) {
        self.comp = None;
    }

    pub fn set_cover(&mut self, pixels: Option<&[u8]>) -> Result<()> {
        self.cover = None;
        let Some(p) = pixels else { return Ok(()) };
        unsafe {
            let bmp = self.dc.CreateBitmap(
                D2D_SIZE_U { width: COVER, height: COVER },
                Some(p.as_ptr().cast()),
                COVER * 4,
                &D2D1_BITMAP_PROPERTIES1 { pixelFormat: PIXEL, dpiX: 96., dpiY: 96., ..Default::default() },
            )?;
            let props = D2D1_BITMAP_BRUSH_PROPERTIES1 {
                extendModeX: D2D1_EXTEND_MODE_CLAMP,
                extendModeY: D2D1_EXTEND_MODE_CLAMP,
                interpolationMode: D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
            };
            self.cover = Some(self.dc.CreateBitmapBrush(&bmp, Some(&props), None)?);
        }
        Ok(())
    }

    /// Keeps a square picture, `side` pixels wide, to draw by name.
    pub fn add_image(&mut self, name: &str, pixels: &[u8], side: u32) {
        self.add_picture(name, pixels, (side, side));
    }
    /// The same for one that isn't square.
    pub fn add_picture(&mut self, name: &str, pixels: &[u8], (wide, high): (u32, u32)) {
        if pixels.len() < (wide * high * 4) as usize {
            return;
        }
        let props = D2D1_BITMAP_PROPERTIES1 { pixelFormat: PIXEL, dpiX: 96., dpiY: 96., ..Default::default() };
        let size = D2D_SIZE_U { width: wide, height: high };
        if let Ok(b) = unsafe { self.dc.CreateBitmap(size, Some(pixels.as_ptr().cast()), wide * 4, &props) } {
            self.images.insert(name.into(), b);
        }
    }
    pub fn remove_image(&mut self, name: &str) {
        self.images.remove(name);
    }
    /// False when there is no picture of that name.
    pub fn image(&self, name: &str, r: Rect, a: f32) -> bool {
        let Some(b) = self.images.get(name) else { return false };
        let (dy, k) = self.coming(r.y);
        let (r, a) = (Rect { y: r.y + dy, ..r }, a * k);
        let mode = D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC;
        unsafe { self.dc.DrawBitmap(b, Some(&r.d2d()), a.clamp(0., 1.), mode, None, None) }
        true
    }

    /// Fills a box with round corners with a picture of the same shape.
    pub fn picture(&self, name: &str, r: Rect, radius: f32, a: f32) {
        let Some(b) = self.images.get(name) else { return };
        let props = D2D1_BITMAP_BRUSH_PROPERTIES1 { extendModeX: D2D1_EXTEND_MODE_CLAMP, extendModeY: D2D1_EXTEND_MODE_CLAMP, interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR };
        let shape = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe {
            let size = b.GetSize();
            if let Ok(brush) = self.dc.CreateBitmapBrush(b, Some(&props), None) {
                brush.SetTransform(&Matrix3x2 { m11: r.w / size.width, m12: 0., m21: 0., m22: r.h / size.height, m31: r.x, m32: r.y });
                brush.SetOpacity(a.clamp(0., 1.));
                self.dc.FillRoundedRectangle(&shape, &brush);
            }
        }
    }

    /// Soft shadows of rounded boxes, slightly below them.
    pub fn shadows(&self, all: &[Rect], radius: f32, softness: f32, a: f32) -> Result<()> {
        unsafe {
            let shape = self.dc.CreateCommandList()?;
            self.dc.SetTarget(&shape);
            for r in all {
                self.round(Rect { y: r.y + 3., ..*r }, radius, [0.; 3], 1.);
            }
            self.dc.SetTarget(&self.target);
            shape.Close()?;
            self.shadow.SetInput(0, &shape, true);
        }
        self.blur(softness, [0.; 3], a)
    }

    pub fn begin(&self) {
        unsafe {
            self.dc.BeginDraw();
            self.dc.Clear(None);
        }
    }
    pub fn end(&self) -> Result<()> {
        unsafe {
            self.dc.EndDraw(None, None)?;
            self.swap.Present(1, DXGI_PRESENT(0)).ok()
        }
    }

    /// Ends the drawing without showing it; returns it as BGRA rows.
    #[cfg(test)]
    pub fn pixels(&self, width: u32, height: u32) -> Result<Vec<u8>> {
        unsafe {
            self.dc.EndDraw(None, None)?;
            let copy = self.dc.CreateBitmap(
                D2D_SIZE_U { width, height },
                None,
                0,
                &D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: PIXEL,
                    dpiX: 96.,
                    dpiY: 96.,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                    ..Default::default()
                },
            )?;
            copy.CopyFromBitmap(None, &self.target, None)?;
            let m = copy.Map(D2D1_MAP_OPTIONS_READ)?;
            let rows = (0..height as usize).flat_map(|y| {
                std::slice::from_raw_parts(m.bits.add(y * m.pitch as usize), width as usize * 4).to_vec()
            });
            let all = rows.collect();
            copy.Unmap()?;
            Ok(all)
        }
    }

    fn paint(&self, c: Rgb, a: f32) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&color(c, a.clamp(0., 1.))) }
        &self.brush
    }

    /// How far below its place something at height `y` still is, and how visible.
    fn coming(&self, y: f32) -> (f32, f32) {
        let Some((t, top)) = self.enter.get() else { return (0., 1.) };
        let p = crate::motion::out((t - (y - top).max(0.) / 1100.) / 0.36);
        ((1. - p) * 16., p)
    }

    /// Draws what follows larger or smaller around the middle of `r`, until `unsquish`.
    pub fn squish(&self, r: Rect, k: f32) {
        let (x, y) = (r.x + r.w / 2., r.y + r.h / 2.);
        unsafe { self.dc.SetTransform(&Matrix3x2 { m11: k, m12: 0., m21: 0., m22: k, m31: x - x * k, m32: y - y * k }) }
    }
    /// Squashes or stretches something that stands on its lower edge.
    pub fn stretch(&self, r: Rect, kx: f32, ky: f32) {
        let (x, y) = (r.x + r.w / 2., r.y + r.h);
        unsafe { self.dc.SetTransform(&Matrix3x2 { m11: kx, m12: 0., m21: 0., m22: ky, m31: x - x * kx, m32: y - y * ky }) }
    }
    /// Draws what follows around (0, 0) as if that were `at`: sized, mirrored and turned.
    pub fn pose(&self, at: (f32, f32), (kx, ky): (f32, f32), angle: f32) {
        let (s, c) = angle.sin_cos();
        unsafe { self.dc.SetTransform(&Matrix3x2 { m11: c * kx, m12: s * kx, m21: -s * ky, m22: c * ky, m31: at.0, m32: at.1 }) }
    }
    /// A line from the first point to the last, bent towards the one between them.
    pub fn curve(&self, [from, by, to]: [(f32, f32); 3], width: f32, c: Rgb, a: f32) {
        if a <= 0.01 {
            return;
        }
        let v = |p: (f32, f32)| Vector2 { x: p.0, y: p.1 };
        let make = || -> Result<ID2D1PathGeometry1> {
            unsafe {
                let g = self.factory.CreatePathGeometry()?;
                let s = g.Open()?;
                s.BeginFigure(v(from), D2D1_FIGURE_BEGIN_HOLLOW);
                s.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: v(by), point2: v(to) });
                s.EndFigure(D2D1_FIGURE_END_OPEN);
                s.Close()?;
                Ok(g)
            }
        };
        if let Ok(g) = make() {
            unsafe { self.dc.DrawGeometry(&g, self.paint(c, a), width, &self.caps) };
        }
    }
    /// A filled shape through these points, its corners rounded by `soft`.
    pub fn shape(&self, points: &[(f32, f32)], soft: f32, c: Rgb, a: f32) {
        if a <= 0.01 {
            return;
        }
        let v = |p: &(f32, f32)| Vector2 { x: p.0, y: p.1 };
        let make = || -> Result<ID2D1PathGeometry1> {
            unsafe {
                let g = self.factory.CreatePathGeometry()?;
                let s = g.Open()?;
                s.BeginFigure(v(&points[0]), D2D1_FIGURE_BEGIN_FILLED);
                points[1..].iter().for_each(|p| s.AddLine(v(p)));
                s.EndFigure(D2D1_FIGURE_END_CLOSED);
                s.Close()?;
                Ok(g)
            }
        };
        if let Ok(g) = make() {
            unsafe {
                self.dc.FillGeometry(&g, self.paint(c, a), None);
                self.dc.DrawGeometry(&g, self.paint(c, a), soft, &self.caps);
            }
        }
    }
    /// For something that places itself: how far below its place it still is, and how visible,
    /// while a page comes in. What it draws then stays together.
    pub fn whole(&self, y: f32, draw: impl FnOnce(f32, f32)) {
        let (dy, k) = self.coming(y);
        let enter = self.enter.take();
        draw(y + dy, k);
        self.enter.set(enter);
    }
    /// A round light around a point that stays inside the shape.
    pub fn glow(&self, r: Rect, radius: f32, (x, y): (f32, f32), size: f32, c: Rgb, a: f32) -> Result<()> {
        if a <= 0.01 || size < 1. {
            return Ok(());
        }
        let stop = |position, a| D2D1_GRADIENT_STOP { position, color: D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a } };
        let place = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES { center: Vector2 { x, y }, gradientOriginOffset: Vector2::default(), radiusX: size, radiusY: size };
        unsafe {
            let dc: &ID2D1RenderTarget = &self.dc;
            let stops = dc.CreateGradientStopCollection(&[stop(0., a), stop(0.6, a * 0.75), stop(1., 0.)], D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
            let brush = dc.CreateRadialGradientBrush(&place, None, &stops)?;
            self.dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius }, &brush);
        }
        Ok(())
    }
    pub fn unsquish(&self) {
        unsafe { self.dc.SetTransform(&Matrix3x2 { m11: 1., m12: 0., m21: 0., m22: 1., m31: 0., m32: 0. }) }
    }

    pub fn outline(&self, r: Rect, radius: f32, c: Rgb, a: f32, width: f32) {
        let (dy, k) = self.coming(r.y);
        if a * k <= 0.01 {
            return;
        }
        let shape = D2D1_ROUNDED_RECT { rect: Rect { y: r.y + dy, ..r }.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.dc.DrawRoundedRectangle(&shape, self.paint(c, a * k), width, None) }
    }

    /// Width of a line of text.
    pub fn width(&self, s: &str, font: Font) -> f32 {
        let u: Vec<u16> = s.encode_utf16().collect();
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe {
            if let Ok(l) = self.write.CreateTextLayout(&u, &self.fonts[font as usize], 1000., 40.) {
                let _ = l.GetMetrics(&mut m);
            }
        }
        m.width
    }

    /// Colour falling from the top edge, with a brighter spot around `x` that can wander.
    fn light(&self, g: &ID2D1PathGeometry1, r: Rect, c: Rgb, a: f32, x: f32) -> Result<()> {
        unsafe {
            let stops = |all: &[(f32, f32)]| {
                let s: Vec<_> = all.iter().map(|(p, k)| D2D1_GRADIENT_STOP { position: *p, color: color(c, a * k) }).collect();
                let space = D2D1_COLOR_SPACE_SRGB;
                self.dc.CreateGradientStopCollection(&s, space, space, D2D1_BUFFER_PRECISION_8BPC_UNORM, D2D1_EXTEND_MODE_CLAMP, D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED)
            };
            let down = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: Vector2 { x: r.x, y: 0. }, endPoint: Vector2 { x: r.x, y: r.h.min(400.) } };
            let b = self.dc.CreateLinearGradientBrush(&down, None, &stops(&[(0., 0.34), (0.45, 0.13), (1., 0.)])?)?;
            self.dc.FillGeometry(g, &b, None);
            let spot = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES { center: Vector2 { x, y: 20. }, gradientOriginOffset: Vector2 { x: 0., y: 0. }, radiusX: 230., radiusY: 170. };
            let b = self.dc.CreateRadialGradientBrush(&spot, None, &stops(&[(0., 0.42), (0.5, 0.14), (1., 0.)])?)?;
            self.dc.FillGeometry(g, &b, None);
        }
        Ok(())
    }

    /// The notch: flush with the top edge, flared top corners, round bottom corners, with a soft dark
    /// shadow, a fainter `tint` hugging the edge, and coloured `light` inside: colour, strength, position.
    pub fn notch(&self, r: Rect, radius: f32, shadow: f32, tint: Rgb, tint_alpha: f32, light: (Rgb, f32, f32)) -> Result<()> {
        let ear = 7f32.min(r.h * 0.4);
        let (left, top, right, bottom) = (r.x, r.y - 1., r.x + r.w, r.y + r.h);
        let rad = radius.min(r.h / 2.).min(r.w / 2.).max(1.);
        unsafe {
            let g = self.factory.CreatePathGeometry()?;
            let s = g.Open()?;
            let line = |x, y| s.AddLine(Vector2 { x: x, y: y });
            let arc = |x, y, r: f32, dir| {
                s.AddArc(&D2D1_ARC_SEGMENT {
                    point: Vector2 { x: x, y: y },
                    size: D2D_SIZE_F { width: r, height: r },
                    rotationAngle: 0.,
                    sweepDirection: dir,
                    arcSize: D2D1_ARC_SIZE_SMALL,
                })
            };
            let (cw, ccw) = (D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE);
            s.BeginFigure(Vector2 { x: left - ear, y: top }, D2D1_FIGURE_BEGIN_FILLED);
            line(right + ear, top);
            arc(right, top + ear, ear, ccw);
            line(right, bottom - rad);
            arc(right - rad, bottom, rad, cw);
            line(left + rad, bottom);
            arc(left, bottom - rad, rad, cw);
            line(left, top + ear);
            arc(left - ear, top, ear, ccw);
            s.EndFigure(D2D1_FIGURE_END_CLOSED);
            s.Close()?;
            if shadow > 0.01 {
                let shape = self.dc.CreateCommandList()?;
                self.dc.SetTarget(&shape);
                self.dc.FillGeometry(&g, self.paint([0.; 3], 1.), None);
                self.dc.SetTarget(&self.target);
                shape.Close()?;
                self.shadow.SetInput(0, &shape, true);
                self.blur(12., [0.; 3], shadow)?;
                self.blur(7., tint, tint_alpha)?;
            }
            self.dc.FillGeometry(&g, self.paint([0.; 3], 1.), None);
            if light.1 > 0.01 {
                self.light(&g, r, light.0, light.1, light.2)?;
            }
        }
        Ok(())
    }

    fn blur(&self, softness: f32, c: Rgb, a: f32) -> Result<()> {
        if a <= 0.01 {
            return Ok(());
        }
        // The effect expects colour already multiplied by alpha.
        let rgba = Vector4 { x: c[0] * a, y: c[1] * a, z: c[2] * a, w: a };
        let rgba: [u8; 16] = unsafe { std::mem::transmute(rgba) };
        let (dev, col) = (D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION, D2D1_SHADOW_PROP_COLOR);
        unsafe {
            self.shadow.SetValue(dev.0 as u32, D2D1_PROPERTY_TYPE_FLOAT, &softness.to_ne_bytes())?;
            self.shadow.SetValue(col.0 as u32, D2D1_PROPERTY_TYPE_VECTOR4, &rgba)?;
            let mode = D2D1_INTERPOLATION_MODE_LINEAR;
            self.dc.DrawImage(&self.shadow.GetOutput()?, None, None, mode, D2D1_COMPOSITE_MODE_SOURCE_OVER);
        }
        Ok(())
    }

    pub fn clip(&self, r: Rect) {
        unsafe { self.dc.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) }
    }
    pub fn unclip(&self) {
        unsafe { self.dc.PopAxisAlignedClip() }
    }

    pub fn text(&self, s: &str, font: Font, align: Align, r: Rect, c: Rgb, a: f32) {
        let (dy, k) = self.coming(r.y);
        let (r, a) = (Rect { y: r.y + dy, ..r }, a * k);
        if a <= 0.01 || r.w <= 0. {
            return;
        }
        let f = &self.fonts[font as usize];
        let u: Vec<u16> = s.encode_utf16().collect();
        let align = match align {
            Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
            Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
        };
        unsafe {
            let _ = f.SetTextAlignment(align);
            self.dc.DrawText(
                &u,
                f,
                &r.d2d(),
                self.paint(c, a),
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    /// How tall `paragraph` needs it to be.
    pub fn tall(&self, s: &str, width: f32) -> f32 {
        let u: Vec<u16> = s.encode_utf16().collect();
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe {
            if let Ok(l) = self.write.CreateTextLayout(&u, &self.long, width, 4000.) {
                let _ = l.GetMetrics(&mut m);
            }
        }
        m.height
    }
    /// Wrapped text from the top of `r`; with `end`, what doesn't fit is cut at the start instead.
    pub fn paragraph(&self, s: &str, r: Rect, c: Rgb, a: f32, end: bool) {
        let (dy, k) = self.coming(r.y);
        let (r, a) = (Rect { y: r.y + dy, ..r }, a * k);
        if a <= 0.01 {
            return;
        }
        let u: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let Ok(l) = self.write.CreateTextLayout(&u, &self.long, r.w, r.h) else { return };
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = l.GetMetrics(&mut m);
            let up = if end { (m.height - r.h).max(0.) } else { 0. };
            self.clip(r);
            self.dc.DrawTextLayout(Vector2 { x: r.x, y: r.y - up }, &l, self.paint(c, a), D2D1_DRAW_TEXT_OPTIONS_NONE);
            self.unclip();
        }
    }

    /// A ring filled clockwise from the top; `part` is 0 to 1.
    pub fn ring(&self, x: f32, y: f32, radius: f32, width: f32, part: f32, c: Rgb, a: f32) {
        let (dy, k) = self.coming(y - radius);
        let (y, a) = (y + dy, a * k);
        if a <= 0.01 {
            return;
        }
        let whole = D2D1_ELLIPSE { point: Vector2 { x, y }, radiusX: radius, radiusY: radius };
        unsafe {
            self.dc.DrawEllipse(&whole, self.paint(WHITE, a * 0.15), width, None);
            if part >= 0.999 {
                return self.dc.DrawEllipse(&whole, self.paint(c, a), width, None);
            }
            if part <= 0.001 {
                return;
            }
            let (sin, cos) = (part * std::f32::consts::TAU).sin_cos();
            let arc = || -> Result<ID2D1PathGeometry1> {
                let g = self.factory.CreatePathGeometry()?;
                let s = g.Open()?;
                s.BeginFigure(Vector2 { x, y: y - radius }, D2D1_FIGURE_BEGIN_HOLLOW);
                s.AddArc(&D2D1_ARC_SEGMENT {
                    point: Vector2 { x: x + radius * sin, y: y - radius * cos },
                    size: D2D_SIZE_F { width: radius, height: radius },
                    rotationAngle: 0.,
                    sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: if part > 0.5 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
                });
                s.EndFigure(D2D1_FIGURE_END_OPEN);
                s.Close()?;
                Ok(g)
            };
            if let Ok(g) = arc() {
                self.dc.DrawGeometry(&g, self.paint(c, a), width, &self.caps);
            }
        }
    }

    pub fn round(&self, r: Rect, radius: f32, c: Rgb, a: f32) {
        let (dy, k) = self.coming(r.y);
        let (r, a) = (Rect { y: r.y + dy, ..r }, a * k);
        if a <= 0.01 || r.w <= 0. {
            return;
        }
        let shape = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.dc.FillRoundedRectangle(&shape, self.paint(c, a)) }
    }

    pub fn cover(&self, r: Rect, radius: f32, a: f32) {
        if a <= 0.01 {
            return;
        }
        let Some(b) = &self.cover else {
            self.round(r, radius, [0.2, 0.2, 0.22], a);
            return self.text("\u{E8D6}", Font::Icon, Align::Center, r, WHITE, a * 0.7);
        };
        let k = r.w / COVER as f32;
        let shape = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe {
            b.SetTransform(&Matrix3x2 { m11: k, m12: 0., m21: 0., m22: k, m31: r.x, m32: r.y });
            b.SetOpacity(a.min(1.));
            self.dc.FillRoundedRectangle(&shape, b);
        }
    }

    /// Triangle pointing right (`dir` 1) or left (-1), centred on (x, y).
    pub fn triangle(&self, x: f32, y: f32, half: f32, dir: f32, a: f32) -> Result<()> {
        if a <= 0.01 {
            return Ok(());
        }
        let w = half * 0.88 * dir;
        unsafe {
            let g = self.factory.CreatePathGeometry()?;
            let s = g.Open()?;
            s.BeginFigure(Vector2 { x: x - w, y: y - half }, D2D1_FIGURE_BEGIN_FILLED);
            s.AddLine(Vector2 { x: x + w, y: y });
            s.AddLine(Vector2 { x: x - w, y: y + half });
            s.EndFigure(D2D1_FIGURE_END_CLOSED);
            s.Close()?;
            self.dc.FillGeometry(&g, self.paint(WHITE, a), None);
        }
        Ok(())
    }
}

const PIXEL: D2D1_PIXEL_FORMAT =
    D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED };

fn color(c: Rgb, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a }
}
