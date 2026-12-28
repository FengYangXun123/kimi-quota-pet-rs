use std::path::Path as FsPath;
use std::ptr;

use windows::core::{GUID, PCWSTR};
use windows::Win32::System::Com::IStream;
use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::Graphics::Gdi::HDC;
use windows::Win32::Graphics::GdiPlus::*;
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

use crate::util::wide;

pub const PIXEL_FORMAT_ARGB: i32 = 0x26200A;
pub const PIXEL_FORMAT_PARGB: i32 = 0xE200B;
pub const FONT_STYLE_REGULAR: i32 = 0;
pub const FONT_STYLE_BOLD: i32 = 1;

pub fn argb(a: u8, r: u8, g: u8, b: u8) -> u32 {
    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

pub fn alpha_mul(c: u32, k: f32) -> u32 {
    let a = ((c >> 24) & 0xFF) as f32 * k.clamp(0.0, 1.0);
    ((a.round() as u32) << 24) | (c & 0x00FFFFFF)
}

fn blend_premul_channel(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 * (1.0 - t) + b as f32 * t).round() as u8
}

static GP_TOKEN: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

pub fn startup() -> Result<(), String> {
    if GP_TOKEN.get().is_some() {
        return Result::Ok(());
    }
    unsafe {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: windows::core::BOOL(0),
            SuppressExternalCodecs: windows::core::BOOL(0),
        };
        let mut token: usize = 0;
        let st = GdiplusStartup(&mut token, &input, ptr::null_mut());
        if st.0 != 0 {
            return Err(format!("GdiplusStartup failed status={}", st.0));
        }
        let _ = GP_TOKEN.set(token);
    }
    Result::Ok(())
}

pub struct Image {
    pub ptr: *mut GpBitmap,
    _stream: Option<IStream>,
}

impl Image {
    pub fn from_png_bytes(bytes: &[u8]) -> Result<Image, String> {
        unsafe {
            let hglobal: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)).map_err(|e| e.message().to_string())?;
            let dst = GlobalLock(hglobal);
            if dst.is_null() {
                return Err("GlobalLock failed".into());
            }
            ptr::copy_nonoverlapping(bytes.as_ptr(), dst as *mut u8, bytes.len());
            let _ = GlobalUnlock(hglobal);
            let stream: IStream = CreateStreamOnHGlobal(hglobal, true).map_err(|e| e.message().to_string())?;
            let mut bmp: *mut GpBitmap = ptr::null_mut();
            let st = GdipCreateBitmapFromStream(&stream, &mut bmp);
            if st.0 != 0 || bmp.is_null() {
                return Err(format!("GdipCreateBitmapFromStream status={}", st.0));
            }
            Result::Ok(Image { ptr: bmp, _stream: Some(stream) })
        }
    }

    pub fn load_or_embedded(ext: &FsPath, embedded: &[u8]) -> Image {
        if let Result::Ok(b) = std::fs::read(ext) {
            if let Result::Ok(img) = Self::from_png_bytes(&b) {
                return img;
            }
        }
        Self::from_png_bytes(embedded).expect("embedded png must decode")
    }

    pub fn new_canvas(w: i32, h: i32) -> Result<Image, String> {
        unsafe {
            let mut bmp: *mut GpBitmap = ptr::null_mut();
            let st = GdipCreateBitmapFromScan0(w.max(1), h.max(1), w.max(1) * 4, PIXEL_FORMAT_PARGB, None, &mut bmp);
            if st.0 != 0 || bmp.is_null() {
                return Err(format!("GdipCreateBitmapFromScan0 status={}", st.0));
            }
            Result::Ok(Image { ptr: bmp, _stream: None })
        }
    }

    pub fn width(&self) -> i32 {
        unsafe {
            let mut w = 0u32;
            let _ = GdipGetImageWidth(self.ptr as *mut GpImage, &mut w);
            w as i32
        }
    }

    pub fn height(&self) -> i32 {
        unsafe {
            let mut h = 0u32;
            let _ = GdipGetImageHeight(self.ptr as *mut GpImage, &mut h);
            h as i32
        }
    }

    pub fn scaled(&self, w: i32, h: i32) -> Result<Image, String> {
        let dst = Image::new_canvas(w, h)?;
        {
            let g = Graphics::from_image(&dst)?;
            g.set_quality();
            g.draw_image_rect(self, 0.0, 0.0, w as f32, h as f32);
            g.flush();
        }
        Result::Ok(dst)
    }

    pub fn blend_premultiplied(&self, other: &Image, t: f32) -> Result<Image, String> {
        let w = self.width();
        let h = self.height();
        if w != other.width() || h != other.height() {
            return Err("blend image size mismatch".into());
        }
        let t = t.clamp(0.0, 1.0);
        let dst = Image::new_canvas(w, h)?;
        unsafe {
            let rect = windows::Win32::Graphics::GdiPlus::Rect {
                X: 0,
                Y: 0,
                Width: w,
                Height: h,
            };
            let mut adata = BitmapData::default();
            let mut bdata = BitmapData::default();
            let mut ddata = BitmapData::default();
            let sa = GdipBitmapLockBits(self.ptr, &rect, 1, PIXEL_FORMAT_PARGB, &mut adata);
            if sa.0 != 0 {
                return Err(format!("LockBits read A failed status={}", sa.0));
            }
            let sb = GdipBitmapLockBits(other.ptr, &rect, 1, PIXEL_FORMAT_PARGB, &mut bdata);
            if sb.0 != 0 {
                let _ = GdipBitmapUnlockBits(self.ptr, &mut adata);
                return Err(format!("LockBits read B failed status={}", sb.0));
            }
            let sd = GdipBitmapLockBits(dst.ptr, &rect, 2, PIXEL_FORMAT_PARGB, &mut ddata);
            if sd.0 != 0 {
                let _ = GdipBitmapUnlockBits(other.ptr, &mut bdata);
                let _ = GdipBitmapUnlockBits(self.ptr, &mut adata);
                return Err(format!("LockBits write failed status={}", sd.0));
            }
            let ap = adata.Scan0 as *const u8;
            let bp = bdata.Scan0 as *const u8;
            let dp = ddata.Scan0 as *mut u8;
            let astride = adata.Stride as isize;
            let bstride = bdata.Stride as isize;
            let dstride = ddata.Stride as isize;
            for y in 0..h as usize {
                let ar = ap.offset(astride * y as isize);
                let br = bp.offset(bstride * y as isize);
                let dr = dp.offset(dstride * y as isize);
                for x in 0..(w as usize * 4) {
                    *dr.add(x) = blend_premul_channel(*ar.add(x), *br.add(x), t);
                }
            }
            let ud = GdipBitmapUnlockBits(dst.ptr, &mut ddata);
            let ub = GdipBitmapUnlockBits(other.ptr, &mut bdata);
            let ua = GdipBitmapUnlockBits(self.ptr, &mut adata);
            if ud.0 != 0 || ub.0 != 0 || ua.0 != 0 {
                return Err(format!("UnlockBits failed: dst={}, B={}, A={}", ud.0, ub.0, ua.0));
            }
        }
        Result::Ok(dst)
    }

    pub fn red_layer_and_alpha(&self) -> Result<(Image, Vec<u8>), String> {
        unsafe {
            let w = self.width();
            let h = self.height();
            let rect = windows::Win32::Graphics::GdiPlus::Rect {
                X: 0,
                Y: 0,
                Width: w,
                Height: h,
            };
            let mut sdata = BitmapData::default();
            let st = GdipBitmapLockBits(self.ptr, &rect, 1, PIXEL_FORMAT_ARGB, &mut sdata);
            if st.0 != 0 {
                return Err("LockBits read failed".into());
            }
            let mut red = vec![0u8; (w * h * 4) as usize];
            let mut alpha = vec![0u8; (w * h) as usize];
            let sstride = sdata.Stride.unsigned_abs() as usize;
            let sb = sdata.Scan0 as *const u8;
            for y in 0..h as usize {
                let srow = sb.add(y * sstride);
                for x in 0..w as usize {
                    let a = ptr::read(srow.add(x * 4 + 3));
                    let ri = (y * w as usize + x) * 4;
                    red[ri] = 34;
                    red[ri + 1] = 48;
                    red[ri + 2] = 255;
                    red[ri + 3] = a;
                    alpha[y * w as usize + x] = a;
                }
            }
            let _ = GdipBitmapUnlockBits(self.ptr, &mut sdata);

            let dst = Image::new_canvas(w, h)?;
            let mut ddata = BitmapData::default();
            let st2 = GdipBitmapLockBits(dst.ptr, &rect, 2, PIXEL_FORMAT_ARGB, &mut ddata);
            if st2.0 != 0 {
                return Err("LockBits write failed".into());
            }
            let dstride = ddata.Stride.unsigned_abs() as usize;
            let db = ddata.Scan0 as *mut u8;
            for y in 0..h as usize {
                ptr::copy_nonoverlapping(red.as_ptr().add(y * (w as usize) * 4), db.add(y * dstride), (w as usize) * 4);
            }
            let _ = GdipBitmapUnlockBits(dst.ptr, &mut ddata);
            Result::Ok((dst, alpha))
        }
    }

    pub fn save_png(&self, path: &FsPath) -> Result<(), String> {
        unsafe {
            let clsid = GUID::from_u128(0x557cf406_1a04_11d3_9a73_0000f81ef32e);
            let w = wide(&path.to_string_lossy());
            let st = GdipSaveImageToFile(self.ptr as *mut GpImage, PCWSTR(w.as_ptr()), &clsid, ptr::null());
            if st.0 != 0 {
                return Err(format!("GdipSaveImageToFile status={}", st.0));
            }
            Result::Ok(())
        }
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        unsafe {
            if !self.ptr.is_null() {
                let _ = GdipDisposeImage(self.ptr as *mut GpImage);
            }
        }
    }
}

pub struct Graphics {
    pub g: *mut GpGraphics,
}

impl Graphics {
    pub fn from_image(img: &Image) -> Result<Graphics, String> {
        unsafe {
            let mut g: *mut GpGraphics = ptr::null_mut();
            let st = GdipGetImageGraphicsContext(img.ptr as *mut GpImage, &mut g);
            if st.0 != 0 || g.is_null() {
                return Err("GdipGetImageGraphicsContext failed".into());
            }
            Result::Ok(Graphics { g })
        }
    }

    pub fn from_hdc(hdc: HDC) -> Result<Graphics, String> {
        unsafe {
            let mut g: *mut GpGraphics = ptr::null_mut();
            let st = GdipCreateFromHDC(hdc, &mut g);
            if st.0 != 0 || g.is_null() {
                return Err("GdipCreateFromHDC failed".into());
            }
            Result::Ok(Graphics { g })
        }
    }

    pub fn flush(&self) {
        unsafe {
            let _ = GdipFlush(self.g, FlushIntentionFlush);
        }
    }

    pub fn clear(&self, c: u32) {
        unsafe {
            let _ = GdipGraphicsClear(self.g, c);
        }
    }

    pub fn set_quality(&self) {
        unsafe {
            let _ = GdipSetSmoothingMode(self.g, SmoothingModeAntiAlias);
            let _ = GdipSetInterpolationMode(self.g, InterpolationModeHighQualityBicubic);
            let _ = GdipSetPixelOffsetMode(self.g, PixelOffsetModeHighQuality);
            let _ = GdipSetTextRenderingHint(self.g, TextRenderingHintAntiAlias);
            let _ = GdipSetCompositingMode(self.g, CompositingModeSourceOver);
        }
    }

    pub fn reset_transform(&self) {
        unsafe {
            let _ = GdipResetWorldTransform(self.g);
        }
    }

    pub fn draw_image_rect(&self, img: &Image, x: f32, y: f32, w: f32, h: f32) {
        unsafe {
            let _ = GdipDrawImageRectI(self.g, img.ptr as *mut GpImage, x as i32, y as i32, w as i32, h as i32);
        }
    }

    pub fn draw_image_rect_f(&self, img: &Image, x: f32, y: f32, w: f32, h: f32) {
        unsafe {
            let _ = GdipDrawImageRectRectI(
                self.g,
                img.ptr as *mut GpImage,
                x.round() as i32,
                y.round() as i32,
                w.round() as i32,
                h.round() as i32,
                0,
                0,
                img.width(),
                img.height(),
                UnitPixel,
                ptr::null(),
                0,
                ptr::null_mut(),
            );
        }
    }

    pub fn draw_image_alpha(&self, img: &Image, x: f32, y: f32, w: f32, h: f32, alpha: f32) {
        unsafe {
            if alpha <= 0.0 {
                return;
            }
            let mut ia: *mut GpImageAttributes = ptr::null_mut();
            if GdipCreateImageAttributes(&mut ia).0 != 0 || ia.is_null() {
                return;
            }
            let mut cm = ColorMatrix { m: [0.0; 25] };
            cm.m[0] = 1.0;
            cm.m[6] = 1.0;
            cm.m[12] = 1.0;
            cm.m[18] = alpha.clamp(0.0, 1.0);
            cm.m[24] = 1.0;
            let _ = GdipSetImageAttributesColorMatrix(ia, ColorAdjustTypeDefault, true, &cm, ptr::null(), ColorMatrixFlagsDefault);
            let _ = GdipDrawImageRectRectI(
                self.g,
                img.ptr as *mut GpImage,
                x.round() as i32,
                y.round() as i32,
                w.round() as i32,
                h.round() as i32,
                0,
                0,
                img.width(),
                img.height(),
                UnitPixel,
                ia,
                0,
                ptr::null_mut(),
            );
            let _ = GdipDisposeImageAttributes(ia);
        }
    }

    pub fn draw_image_points(&self, img: &Image, pts: [PointF; 3]) {
        self.draw_image_points_alpha(img, pts, 1.0);
    }

    pub fn draw_image_points_alpha(&self, img: &Image, pts: [PointF; 3], alpha: f32) {
        unsafe {
            if alpha <= 0.0 {
                return;
            }
            if alpha >= 0.999 {
                let _ = GdipDrawImagePointsRect(
                    self.g,
                    img.ptr as *mut GpImage,
                    pts.as_ptr(),
                    3,
                    0.0,
                    0.0,
                    img.width() as f32,
                    img.height() as f32,
                    UnitPixel,
                    ptr::null(),
                    0,
                    ptr::null_mut(),
                );
                return;
            }
            let mut ia: *mut GpImageAttributes = ptr::null_mut();
            if GdipCreateImageAttributes(&mut ia).0 != 0 || ia.is_null() {
                return;
            }
            let mut cm = ColorMatrix { m: [0.0; 25] };
            cm.m[0] = 1.0;
            cm.m[6] = 1.0;
            cm.m[12] = 1.0;
            cm.m[18] = alpha.clamp(0.0, 1.0);
            cm.m[24] = 1.0;
            let _ = GdipSetImageAttributesColorMatrix(ia, ColorAdjustTypeDefault, true, &cm, ptr::null(), ColorMatrixFlagsDefault);
            let _ = GdipDrawImagePointsRect(
                self.g,
                img.ptr as *mut GpImage,
                pts.as_ptr(),
                3,
                0.0,
                0.0,
                img.width() as f32,
                img.height() as f32,
                UnitPixel,
                ia,
                0,
                ptr::null_mut(),
            );
            let _ = GdipDisposeImageAttributes(ia);
        }
    }

    pub fn fill_ellipse(&self, color: u32, x: f32, y: f32, w: f32, h: f32) {
        let b = Brush::new(color);
        unsafe {
            let _ = GdipFillEllipse(self.g, b.ptr, x, y, w, h);
        }
    }

    pub fn draw_ellipse(&self, color: u32, width: f32, x: f32, y: f32, w: f32, h: f32) {
        let p = Pen::new(color, width);
        unsafe {
            let _ = GdipDrawEllipse(self.g, p.ptr, x, y, w, h);
        }
    }

    pub fn draw_arc(&self, color: u32, width: f32, x: f32, y: f32, w: f32, h: f32, start: f32, sweep: f32) {
        let p = Pen::new(color, width);
        unsafe {
            let _ = GdipSetPenStartCap(p.ptr, LineCapFlat);
            let _ = GdipSetPenEndCap(p.ptr, LineCapFlat);
            let _ = GdipDrawArcI(self.g, p.ptr, x as i32, y as i32, w as i32, h as i32, start, sweep);
        }
    }

    pub fn draw_line(&self, color: u32, width: f32, x0: f32, y0: f32, x1: f32, y1: f32) {
        unsafe {
            let mut p: *mut GpPen = ptr::null_mut();
            if GdipCreatePen1(color, width, UnitPixel, &mut p).0 != 0 {
                return;
            }
            let _ = GdipDrawLineI(self.g, p, x0 as i32, y0 as i32, x1 as i32, y1 as i32);
            let _ = GdipDeletePen(p);
        }
    }

    pub fn fill_rect(&self, color: u32, x: f32, y: f32, w: f32, h: f32) {
        let b = Brush::new(color);
        unsafe {
            let _ = GdipFillRectangle(self.g, b.ptr, x, y, w, h);
        }
    }

    pub fn fill_path(&self, color: u32, path: &Path) {
        let b = Brush::new(color);
        unsafe {
            let _ = GdipFillPath(self.g, b.ptr, path.ptr);
        }
    }

    pub fn draw_path(&self, color: u32, width: f32, join_round: bool, path: &Path) {
        let p = Pen::new(color, width);
        unsafe {
            if join_round {
                let _ = GdipSetPenLineJoin(p.ptr, LineJoinRound);
            }
            let _ = GdipDrawPath(self.g, p.ptr, path.ptr);
        }
    }
}

impl Drop for Graphics {
    fn drop(&mut self) {
        unsafe {
            if !self.g.is_null() {
                let _ = GdipDeleteGraphics(self.g);
            }
        }
    }
}

pub struct Pen {
    pub ptr: *mut GpPen,
}

impl Pen {
    pub fn new(color: u32, width: f32) -> Pen {
        unsafe {
            let mut p: *mut GpPen = ptr::null_mut();
            GdipCreatePen1(color, width, UnitPixel, &mut p);
            Pen { ptr: p }
        }
    }
}

impl Drop for Pen {
    fn drop(&mut self) {
        unsafe {
            if !self.ptr.is_null() {
                let _ = GdipDeletePen(self.ptr);
            }
        }
    }
}

pub struct Brush {
    pub ptr: *mut GpBrush,
}

impl Brush {
    pub fn new(color: u32) -> Brush {
        unsafe {
            let mut b: *mut GpSolidFill = ptr::null_mut();
            GdipCreateSolidFill(color, &mut b);
            Brush { ptr: b as *mut GpBrush }
        }
    }
}

impl Drop for Brush {
    fn drop(&mut self) {
        unsafe {
            if !self.ptr.is_null() {
                let _ = GdipDeleteBrush(self.ptr);
            }
        }
    }
}

pub struct FontFamily {
    pub ptr: *mut GpFontFamily,
}

impl FontFamily {
    pub fn new(name: &str) -> FontFamily {
        unsafe {
            let w = wide(name);
            let mut f: *mut GpFontFamily = ptr::null_mut();
            GdipCreateFontFamilyFromName(PCWSTR(w.as_ptr()), ptr::null_mut(), &mut f);
            FontFamily { ptr: f }
        }
    }
}

impl Drop for FontFamily {
    fn drop(&mut self) {
        unsafe {
            if !self.ptr.is_null() {
                let _ = GdipDeleteFontFamily(self.ptr);
            }
        }
    }
}

pub struct Font {
    pub ptr: *mut GpFont,
    pub size: f32,
}

impl Font {
    pub fn new(family: &FontFamily, size: f32, bold: bool) -> Font {
        unsafe {
            let mut f: *mut GpFont = ptr::null_mut();
            let style: i32 = if bold { FONT_STYLE_BOLD } else { FONT_STYLE_REGULAR };
            GdipCreateFont(family.ptr, size.max(1.0), style, UnitPixel, &mut f);
            Font { ptr: f, size: size.max(1.0) }
        }
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        unsafe {
            if !self.ptr.is_null() {
                let _ = GdipDeleteFont(self.ptr);
            }
        }
    }
}

pub struct StringFormat {
    pub ptr: *mut GpStringFormat,
}

impl StringFormat {
    pub fn typographic_center() -> StringFormat {
        unsafe {
            let mut f: *mut GpStringFormat = ptr::null_mut();
            GdipStringFormatGetGenericTypographic(&mut f);
            let _ = GdipSetStringFormatFlags(f, StringFormatFlagsNoWrap.0 | StringFormatFlagsNoClip.0);
            let _ = GdipSetStringFormatAlign(f, StringAlignmentCenter);
            let _ = GdipSetStringFormatLineAlign(f, StringAlignmentCenter);
            StringFormat { ptr: f }
        }
    }

    pub fn typographic_left() -> StringFormat {
        unsafe {
            let mut f: *mut GpStringFormat = ptr::null_mut();
            GdipStringFormatGetGenericTypographic(&mut f);
            let _ = GdipSetStringFormatFlags(f, StringFormatFlagsNoWrap.0 | StringFormatFlagsNoClip.0);
            StringFormat { ptr: f }
        }
    }
}

impl Drop for StringFormat {
    fn drop(&mut self) {
        unsafe {
            if !self.ptr.is_null() {
                let _ = GdipDeleteStringFormat(self.ptr);
            }
        }
    }
}

pub struct Path {
    pub ptr: *mut GpPath,
}

impl Path {
    pub fn new() -> Path {
        unsafe {
            let mut p: *mut GpPath = ptr::null_mut();
            GdipCreatePath(FillModeWinding, &mut p);
            Path { ptr: p }
        }
    }

    pub fn pill(x: f32, y: f32, w: f32, h: f32) -> Path {
        let p = Path::new();
        let w = w.max(h);
        unsafe {
            let _ = GdipAddPathArc(p.ptr, x, y, h, h, 90.0, 180.0);
            let _ = GdipAddPathArc(p.ptr, x + w - h, y, h, h, 270.0, 180.0);
            let _ = GdipClosePathFigure(p.ptr);
        }
        p
    }

    pub fn add_string(&self, text: &str, family: &FontFamily, em: f32, rect: RectF) {
        let fmt = StringFormat::typographic_left();
        unsafe {
            let w = wide(text);
            let _ = GdipAddPathString(self.ptr, PCWSTR(w.as_ptr()), -1, family.ptr, FONT_STYLE_BOLD, em, &rect, fmt.ptr);
        }
    }
}

impl Drop for Path {
    fn drop(&mut self) {
        unsafe {
            if !self.ptr.is_null() {
                let _ = GdipDeletePath(self.ptr);
            }
        }
    }
}

pub fn draw_text_in_rect(g: &Graphics, text: &str, font: &Font, color: u32, rect: RectF, fmt: &StringFormat) {
    unsafe {
        let w = wide(text);
        let b = Brush::new(color);
        let _ = GdipDrawString(g.g, PCWSTR(w.as_ptr()), -1, font.ptr, &rect, fmt.ptr, b.ptr);
    }
}

pub fn measure_text(g: &Graphics, text: &str, font: &Font, fmt: &StringFormat) -> (f32, f32) {
    unsafe {
        let w = wide(text);
        let mut bb = RectF { X: 0.0, Y: 0.0, Width: 0.0, Height: 0.0 };
        let layout = RectF { X: 0.0, Y: 0.0, Width: 10000.0, Height: 10000.0 };
        let _ = GdipMeasureString(g.g, PCWSTR(w.as_ptr()), -1, font.ptr, &layout, fmt.ptr, &mut bb, ptr::null_mut(), ptr::null_mut());
        (bb.Width, bb.Height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiplied_blend_keeps_opaque_alpha() {
        assert_eq!(blend_premul_channel(255, 255, 0.5), 255);
        assert_eq!(blend_premul_channel(32, 224, 0.5), 128);
        assert_eq!(blend_premul_channel(0, 0, 0.5), 0);
    }
}
