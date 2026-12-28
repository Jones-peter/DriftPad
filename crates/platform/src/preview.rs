//! Opt-in screen/wallpaper preview thumbnails for connected-system
//! device cards. Capture is blocking OS work (file decode, GDI/X11
//! screen grab) and must run on a dedicated thread at a low rate —
//! never on an input path. Nothing here runs until the user turns
//! preview sharing on in Settings; the session layer owns that
//! consent check and the send cadence.

use std::io::Cursor;
use std::path::PathBuf;

/// Maximum preview thumbnail width in pixels.
pub const PREVIEW_MAX_WIDTH: u32 = 320;
/// Maximum preview thumbnail height in pixels.
pub const PREVIEW_MAX_HEIGHT: u32 = 180;
/// Hard cap on one encoded thumbnail; receivers reject larger.
pub const PREVIEW_MAX_JPEG_BYTES: usize = 128 * 1024;
const PREVIEW_JPEG_QUALITY: u8 = 70;

/// What a preview thumbnail shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewSource {
    /// Desktop wallpaper only (default; identifies the system
    /// without exposing open windows).
    Wallpaper,
    /// Live screen content (more sensitive; explicit opt-in).
    Screen,
}

impl PreviewSource {
    /// Parses the settings value; unknown values mean wallpaper.
    #[must_use]
    pub fn from_config_str(value: &str) -> Self {
        if value == "screen" {
            Self::Screen
        } else {
            Self::Wallpaper
        }
    }

    /// Wire/settings identifier (`"wallpaper"` / `"screen"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wallpaper => "wallpaper",
            Self::Screen => "screen",
        }
    }
}

/// One encoded preview thumbnail (JPEG, at most
/// [`PREVIEW_MAX_WIDTH`]x[`PREVIEW_MAX_HEIGHT`]).
#[derive(Clone, PartialEq, Eq)]
pub struct PreviewThumbnail {
    /// What the thumbnail shows.
    pub source: PreviewSource,
    /// Thumbnail width in pixels.
    pub width: u32,
    /// Thumbnail height in pixels.
    pub height: u32,
    /// JPEG bytes (never logged; `Debug` shows only the length).
    pub jpeg: Vec<u8>,
}

impl core::fmt::Debug for PreviewThumbnail {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PreviewThumbnail")
            .field("source", &self.source)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("jpeg_len", &self.jpeg.len())
            .finish()
    }
}

fn encode_jpeg(rgb: &image::RgbImage, source: PreviewSource) -> Option<PreviewThumbnail> {
    let (width, height) = rgb.dimensions();
    let mut jpeg = Vec::new();
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
        Cursor::new(&mut jpeg),
        PREVIEW_JPEG_QUALITY,
    );
    rgb.write_with_encoder(encoder).ok()?;
    if jpeg.is_empty() || jpeg.len() > PREVIEW_MAX_JPEG_BYTES {
        return None;
    }
    Some(PreviewThumbnail {
        source,
        width,
        height,
        jpeg,
    })
}

fn thumbnail_from_image(
    img: image::DynamicImage,
    source: PreviewSource,
) -> Option<PreviewThumbnail> {
    let thumb = img.thumbnail(PREVIEW_MAX_WIDTH, PREVIEW_MAX_HEIGHT);
    encode_jpeg(&thumb.to_rgb8(), source)
}

/// Captures one preview thumbnail. Blocking; call from a dedicated
/// thread. Returns `None` when the source is unavailable on this
/// platform/session (e.g. Wayland screen capture, no wallpaper
/// file) — callers simply skip that tick.
#[must_use]
pub fn capture_preview_thumbnail(source: PreviewSource) -> Option<PreviewThumbnail> {
    match source {
        PreviewSource::Wallpaper => {
            let path = wallpaper_path()?;
            // Bound decode work: a hostile/huge wallpaper file must
            // not allocate unbounded memory on the preview thread.
            let mut reader = image::ImageReader::open(&path).ok()?;
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(16_384);
            limits.max_image_height = Some(16_384);
            limits.max_alloc = Some(256 * 1024 * 1024);
            reader.limits(limits);
            let img = reader.with_guessed_format().ok()?.decode().ok()?;
            thumbnail_from_image(img, source)
        }
        PreviewSource::Screen => capture_screen_thumbnail(),
    }
}

/// Current desktop wallpaper file path, where discoverable.
fn wallpaper_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        windows_wallpaper_path()
    }
    #[cfg(target_os = "macos")]
    {
        macos_wallpaper_path()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        linux_wallpaper_path()
    }
}

#[cfg(target_os = "windows")]
fn windows_wallpaper_path() -> Option<PathBuf> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETDESKWALLPAPER, SystemParametersInfoW,
    };

    let mut buf = vec![0u16; 1024];
    #[allow(unsafe_code)]
    // SAFETY: `buf` is a valid writable UTF-16 buffer of the length
    // passed in `uiParam`; SPI_GETDESKWALLPAPER writes a
    // null-terminated path into it and reads no other pointers.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            buf.as_mut_ptr().cast(),
            0,
        )
    };
    if ok == 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    if len == 0 {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
}

#[cfg(target_os = "macos")]
fn macos_wallpaper_path() -> Option<PathBuf> {
    let output = std::process::Command::new("osascript")
        .args([
            "-e",
            "tell application \"Finder\" to get POSIX path of (get desktop picture as alias)",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn linux_wallpaper_path() -> Option<PathBuf> {
    // GNOME (and derivatives): gsettings picture-uri.
    if let Ok(output) = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.background", "picture-uri"])
        .output()
        && output.status.success()
    {
        let raw = String::from_utf8_lossy(&output.stdout);
        let uri = raw.trim().trim_matches('\'');
        if let Some(path) = uri.strip_prefix("file://") {
            let decoded = percent_decode(path);
            if !decoded.is_empty() {
                return Some(PathBuf::from(decoded));
            }
        }
    }
    // KDE Plasma: appletsrc Image= entries.
    if let Some(config) = dirs::config_dir() {
        let applets = config.join("plasma-org.kde.plasma.desktop-appletsrc");
        if let Ok(raw) = std::fs::read_to_string(&applets) {
            for line in raw.lines() {
                if let Some(value) = line.trim().strip_prefix("Image=") {
                    let value = value.trim();
                    let path = value.strip_prefix("file://").unwrap_or(value);
                    if !path.is_empty() {
                        return Some(PathBuf::from(percent_decode(path)));
                    }
                }
            }
        }
    }
    None
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = u8::from_str_radix(&input[i + 1..i + 3], 16)
        {
            out.push(hex);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn capture_screen_thumbnail() -> Option<PreviewThumbnail> {
    #[cfg(target_os = "windows")]
    {
        windows_screen_thumbnail()
    }
    #[cfg(target_os = "linux")]
    {
        linux_x11_screen_thumbnail()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        // macOS screen capture needs Screen Recording permission and
        // CoreGraphics plumbing; wallpaper previews work there.
        None
    }
}

/// Windows: StretchBlt the whole virtual desktop into a thumbnail
/// DIB, then JPEG-encode. GDI does the downscale.
#[cfg(target_os = "windows")]
fn windows_screen_thumbnail() -> Option<PreviewThumbnail> {
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
        DeleteDC, DeleteObject, GetDC, HALFTONE, ReleaseDC, SRCCOPY, SelectObject,
        SetStretchBltMode, StretchBlt,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };

    #[allow(unsafe_code)]
    // SAFETY: plain metric reads, no pointers.
    let (vx, vy, vw, vh) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    if vw <= 0 || vh <= 0 {
        return None;
    }
    let scale = f64::min(
        f64::from(PREVIEW_MAX_WIDTH) / f64::from(vw),
        f64::from(PREVIEW_MAX_HEIGHT) / f64::from(vh),
    )
    .min(1.0);
    let tw = ((f64::from(vw) * scale) as i32).max(1);
    let th = ((f64::from(vh) * scale) as i32).max(1);

    #[allow(unsafe_code)]
    // SAFETY: GDI handle dance with every handle checked and
    // released on all paths below; the DIB section is 32bpp
    // top-down (negative height) sized exactly tw*th, and the pixel
    // pointer is only read while the bitmap is selected/alive.
    unsafe {
        let screen_dc = GetDC(std::ptr::null_mut());
        if screen_dc.is_null() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_null() {
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: tw,
                biHeight: -th,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [std::mem::zeroed()],
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(
            mem_dc,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if bitmap.is_null() || bits.is_null() {
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
            DeleteDC(mem_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            return None;
        }
        let old = SelectObject(mem_dc, bitmap);
        SetStretchBltMode(mem_dc, HALFTONE);
        let blit_ok = StretchBlt(mem_dc, 0, 0, tw, th, screen_dc, vx, vy, vw, vh, SRCCOPY);
        let mut rgb = image::RgbImage::new(tw as u32, th as u32);
        if blit_ok != 0 {
            let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), (tw * th * 4) as usize);
            for (i, px) in rgb.pixels_mut().enumerate() {
                let base = i * 4;
                // DIB 32bpp is BGRA.
                *px = image::Rgb([pixels[base + 2], pixels[base + 1], pixels[base]]);
            }
        }
        SelectObject(mem_dc, old);
        DeleteObject(bitmap);
        DeleteDC(mem_dc);
        ReleaseDC(std::ptr::null_mut(), screen_dc);
        if blit_ok == 0 {
            return None;
        }
        encode_jpeg(&rgb, PreviewSource::Screen)
    }
}

/// Linux X11: GetImage the root window and box-downscale. Wayland
/// has no equivalent without a portal, so this returns `None`
/// there (wallpaper previews still work).
#[cfg(target_os = "linux")]
fn linux_x11_screen_thumbnail() -> Option<PreviewThumbnail> {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};

    let (conn, screen_num) = x11rb::connect(None).ok()?;
    let screen = conn.setup().roots.get(screen_num)?;
    let (w, h) = (
        u32::from(screen.width_in_pixels),
        u32::from(screen.height_in_pixels),
    );
    if w == 0 || h == 0 {
        return None;
    }
    let reply = conn
        .get_image(
            ImageFormat::Z_PIXMAP,
            screen.root,
            0,
            0,
            screen.width_in_pixels,
            screen.height_in_pixels,
            !0,
        )
        .ok()?
        .reply()
        .ok()?;
    if reply.depth < 24 {
        return None;
    }
    let data = &reply.data;
    let bytes_per_pixel = 4usize;
    if data.len() < (w * h) as usize * bytes_per_pixel {
        return None;
    }
    let scale = f64::min(
        f64::from(PREVIEW_MAX_WIDTH) / f64::from(w),
        f64::from(PREVIEW_MAX_HEIGHT) / f64::from(h),
    )
    .min(1.0);
    let tw = ((f64::from(w) * scale) as u32).max(1);
    let th = ((f64::from(h) * scale) as u32).max(1);
    let mut rgb = image::RgbImage::new(tw, th);
    for y in 0..th {
        let sy = (y * h / th).min(h - 1);
        for x in 0..tw {
            let sx = (x * w / tw).min(w - 1);
            let base = ((sy * w + sx) as usize) * bytes_per_pixel;
            // X11 ZPixmap depth 24/32 is BGRX on little-endian.
            rgb.put_pixel(
                x,
                y,
                image::Rgb([data[base + 2], data[base + 1], data[base]]),
            );
        }
    }
    encode_jpeg(&rgb, PreviewSource::Screen)
}

#[cfg(test)]
mod tests {
    use super::{PreviewSource, encode_jpeg, thumbnail_from_image};

    #[test]
    fn preview_source_parsing_defaults_to_wallpaper() {
        assert_eq!(
            PreviewSource::from_config_str("screen"),
            PreviewSource::Screen
        );
        assert_eq!(
            PreviewSource::from_config_str("wallpaper"),
            PreviewSource::Wallpaper
        );
        assert_eq!(
            PreviewSource::from_config_str("anything-else"),
            PreviewSource::Wallpaper
        );
    }

    #[test]
    fn thumbnail_is_bounded_jpeg() {
        let img = image::DynamicImage::new_rgb8(1920, 1080);
        let thumb = thumbnail_from_image(img, PreviewSource::Wallpaper).expect("thumbnail");
        assert!(thumb.width <= 320 && thumb.height <= 180);
        assert_eq!(&thumb.jpeg[..2], &[0xFF, 0xD8], "JPEG magic");
        let small = image::RgbImage::new(64, 36);
        let encoded = encode_jpeg(&small, PreviewSource::Screen).expect("encode");
        assert_eq!((encoded.width, encoded.height), (64, 36));
    }
}
