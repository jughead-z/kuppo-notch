//! Screen capture delivers the mouse pointer separately; this draws it back onto each frame.
use windows::{
    Win32::Graphics::{
        Direct2D::{Common::*, *},
        Direct3D11::{ID3D11Device, ID3D11Texture2D},
        Dxgi::{Common::*, *},
    },
    core::{Interface, Result},
};

const PIXEL: D2D1_PIXEL_FORMAT =
    D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED };

pub struct Cursor {
    dc: ID2D1DeviceContext,
    image: Option<(ID2D1Bitmap1, f32, f32)>,
    at: (f32, f32),
    visible: bool,
}

impl Cursor {
    pub fn new(dev: &ID3D11Device, frame: &ID3D11Texture2D) -> Result<Self> {
        unsafe {
            let f: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)?;
            let dc = f.CreateDevice(&dev.cast::<IDXGIDevice>()?)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let target = dc.CreateBitmapFromDxgiSurface(
                &frame.cast::<IDXGISurface>()?,
                Some(&D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT { alphaMode: D2D1_ALPHA_MODE_IGNORE, ..PIXEL },
                    dpiX: 96.,
                    dpiY: 96.,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                    ..Default::default()
                }),
            )?;
            dc.SetTarget(&target);
            Ok(Self { dc, image: None, at: (0., 0.), visible: false })
        }
    }

    /// Reads pointer changes for the current frame; true if anything moved or changed.
    pub fn update(&mut self, dup: &IDXGIOutputDuplication, info: &DXGI_OUTDUPL_FRAME_INFO) -> Result<bool> {
        if info.LastMouseUpdateTime == 0 {
            return Ok(false);
        }
        let p = info.PointerPosition;
        self.visible = p.Visible.as_bool();
        self.at = (p.Position.x as f32, p.Position.y as f32);
        if info.PointerShapeBufferSize > 0 {
            let mut raw = vec![0u8; info.PointerShapeBufferSize as usize];
            let (mut used, mut shape) = (0, DXGI_OUTDUPL_POINTER_SHAPE_INFO::default());
            unsafe {
                dup.GetFramePointerShape(raw.len() as u32, raw.as_mut_ptr().cast(), &mut used, &mut shape)?;
            }
            let (w, h, pixels) = decode(&raw, &shape);
            let props = D2D1_BITMAP_PROPERTIES1 { pixelFormat: PIXEL, dpiX: 96., dpiY: 96., ..Default::default() };
            let size = D2D_SIZE_U { width: w, height: h };
            let bmp = unsafe { self.dc.CreateBitmap(size, Some(pixels.as_ptr().cast()), w * 4, &props)? };
            self.image = Some((bmp, w as f32, h as f32));
        }
        Ok(true)
    }

    pub fn draw(&self) -> Result<()> {
        let Some((bmp, w, h)) = self.image.as_ref().filter(|_| self.visible) else { return Ok(()) };
        let (x, y) = self.at;
        let to = D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h };
        unsafe {
            self.dc.BeginDraw();
            self.dc.DrawBitmap(bmp, Some(&to), 1., D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None, None);
            self.dc.EndDraw(None, None)
        }
    }
}

/// Pointer image as premultiplied BGRA. Pixels that would invert the screen become mid grey.
fn decode(raw: &[u8], s: &DXGI_OUTDUPL_POINTER_SHAPE_INFO) -> (u32, u32, Vec<u8>) {
    let (w, pitch) = (s.Width as usize, s.Pitch as usize);
    let mono = s.Type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 as u32;
    let masked = s.Type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR.0 as u32;
    let h = s.Height as usize / if mono { 2 } else { 1 };
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let px: [u8; 4] = if mono {
                let bit = |row: usize| raw[row * pitch + x / 8] >> (7 - x % 8) & 1;
                match (bit(y), bit(y + h)) {
                    (0, 0) => [0, 0, 0, 255],
                    (0, _) => [255; 4],
                    (_, 0) => [0; 4],
                    _ => [128, 128, 128, 255],
                }
            } else {
                let i = y * pitch + x * 4;
                let [b, g, r, a] = [raw[i], raw[i + 1], raw[i + 2], raw[i + 3]];
                match (masked, a) {
                    (true, 0) => [b, g, r, 255],
                    (true, _) if (b, g, r) == (0, 0, 0) => [0; 4],
                    (true, _) => [128, 128, 128, 255],
                    _ => {
                        let m = |c: u8| (c as u16 * a as u16 / 255) as u8;
                        [m(b), m(g), m(r), a]
                    }
                }
            };
            out.extend_from_slice(&px);
        }
    }
    (w as u32, h as u32, out)
}
