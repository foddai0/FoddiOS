//! DWMAPI.dll and UxTheme.dll: what programs ask of the desktop window
//! manager and of visual styles. FoddiOS's display server composes every
//! window, so composition is on; there are no visual style themes, so
//! theme handles are never given and programs draw the classic way,
//! which is what they do when themes are off.
#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use crate::user;

type HRESULT = u32;
type BOOL = i32;
const S_OK: HRESULT = 0;
const E_INVALIDARG: HRESULT = 0x8007_0057;
const E_NOTIMPL: HRESULT = 0x8000_4001;

fn wr32(p: u64, off: u64, v: u32) {
    // SAFETY: a structure of the program, large enough for the field.
    unsafe { ((p + off) as *mut u32).write_unaligned(v) }
}

pub mod dwmapi {
    use super::*;
    exports! {
        DwmDefWindowProc, DwmEnableBlurBehindWindow, DwmEnableComposition,
        DwmExtendFrameIntoClientArea, DwmFlush, DwmGetColorizationColor, DwmGetWindowAttribute,
        DwmInvalidateIconicBitmaps, DwmIsCompositionEnabled, DwmSetWindowAttribute,
    }

    extern "win64" fn DwmIsCompositionEnabled(out: u64) -> HRESULT {
        if out == 0 {
            return E_INVALIDARG;
        }
        wr32(out, 0, 1);
        S_OK
    }

    extern "win64" fn DwmEnableComposition(_on: u32) -> HRESULT {
        S_OK
    }

    extern "win64" fn DwmFlush() -> HRESULT {
        user::flush();
        S_OK
    }

    extern "win64" fn DwmExtendFrameIntoClientArea(h: u64, _margins: u64) -> HRESULT {
        if user::is_window(h) { S_OK } else { E_INVALIDARG }
    }

    extern "win64" fn DwmEnableBlurBehindWindow(h: u64, _bb: u64) -> HRESULT {
        if user::is_window(h) { S_OK } else { E_INVALIDARG }
    }

    extern "win64" fn DwmInvalidateIconicBitmaps(_h: u64) -> HRESULT {
        S_OK
    }

    extern "win64" fn DwmDefWindowProc(_h: u64, _msg: u32, _w: u64, _l: u64, result: u64) -> BOOL {
        if result != 0 {
            // SAFETY: the program passes an LRESULT to fill.
            unsafe { (result as *mut i64).write_unaligned(0) };
        }
        0
    }

    /// The accent colour, as the display server's maestrale blue
    /// (0xAARRGGBB), opaque.
    extern "win64" fn DwmGetColorizationColor(colour: u64, opaque: u64) -> HRESULT {
        if colour == 0 || opaque == 0 {
            return E_INVALIDARG;
        }
        wr32(colour, 0, 0xff00_78d7);
        wr32(opaque, 0, 1);
        S_OK
    }

    const DWMWA_NCRENDERING_ENABLED: u32 = 1;
    const DWMWA_CAPTION_BUTTON_BOUNDS: u32 = 5;
    const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
    const DWMWA_CLOAKED: u32 = 14;

    extern "win64" fn DwmGetWindowAttribute(h: u64, attr: u32, out: u64, size: u32) -> HRESULT {
        let Some(w) = user::window(h) else { return E_INVALIDARG };
        if out == 0 {
            return E_INVALIDARG;
        }
        match attr {
            DWMWA_NCRENDERING_ENABLED | DWMWA_CLOAKED if size >= 4 => {
                wr32(out, 0, (attr == DWMWA_NCRENDERING_ENABLED) as u32);
                S_OK
            }
            DWMWA_EXTENDED_FRAME_BOUNDS if size >= 16 => {
                // The frame the display draws is the window rectangle.
                let r = w.rect;
                wr32(out, 0, r.x as u32);
                wr32(out, 4, r.y as u32);
                wr32(out, 8, r.right() as u32);
                wr32(out, 12, r.bottom() as u32);
                S_OK
            }
            DWMWA_CAPTION_BUTTON_BOUNDS if size >= 16 => {
                // Three caption buttons at the right end of the title bar.
                let t = libfoddi::display::TITLE_HEIGHT;
                let wd = w.rect.w;
                wr32(out, 0, (wd - 3 * t) as u32);
                wr32(out, 4, 0);
                wr32(out, 8, wd as u32);
                wr32(out, 12, t as u32);
                S_OK
            }
            _ => E_INVALIDARG,
        }
    }

    /// Attributes are accepted (dark title bars, corner preferences,
    /// colours): the display draws its own frames in the user's theme.
    extern "win64" fn DwmSetWindowAttribute(h: u64, _attr: u32, value: u64, _size: u32) -> HRESULT {
        if !user::is_window(h) || value == 0 {
            return E_INVALIDARG;
        }
        S_OK
    }
}

pub mod uxtheme {
    use super::*;
    exports! {
        BeginBufferedPaint, BufferedPaintClear, BufferedPaintInit, BufferedPaintSetAlpha,
        BufferedPaintUnInit, CloseThemeData, DrawThemeBackground, DrawThemeParentBackground,
        DrawThemeText, EnableThemeDialogTexture, EndBufferedPaint, GetBufferedPaintBits,
        GetCurrentThemeName, GetThemeAppProperties, GetThemeColor, GetThemePartSize,
        GetWindowTheme, IsAppThemed, IsCompositionActive, IsThemeActive,
        IsThemeBackgroundPartiallyTransparent, OpenThemeData, OpenThemeDataEx,
        SetThemeAppProperties, SetWindowTheme, SetWindowThemeAttribute,
    }

    extern "win64" fn IsThemeActive() -> BOOL {
        0
    }

    extern "win64" fn IsAppThemed() -> BOOL {
        0
    }

    extern "win64" fn IsCompositionActive() -> BOOL {
        1
    }

    /// No theme data: programs fall back to classic drawing.
    extern "win64" fn OpenThemeData(_h: u64, _classes: u64) -> u64 {
        0
    }

    extern "win64" fn OpenThemeDataEx(_h: u64, _classes: u64, _flags: u32) -> u64 {
        0
    }

    extern "win64" fn GetWindowTheme(_h: u64) -> u64 {
        0
    }

    extern "win64" fn CloseThemeData(_theme: u64) -> HRESULT {
        S_OK
    }

    extern "win64" fn SetWindowTheme(_h: u64, _app: u64, _list: u64) -> HRESULT {
        S_OK
    }

    extern "win64" fn SetWindowThemeAttribute(
        _h: u64,
        _kind: u32,
        _attr: u64,
        _size: u32,
    ) -> HRESULT {
        S_OK
    }

    extern "win64" fn EnableThemeDialogTexture(_h: u64, _flags: u32) -> HRESULT {
        S_OK
    }

    static PROPERTIES: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

    extern "win64" fn GetThemeAppProperties() -> u32 {
        PROPERTIES.load(core::sync::atomic::Ordering::Relaxed)
    }

    extern "win64" fn SetThemeAppProperties(flags: u32) {
        PROPERTIES.store(flags, core::sync::atomic::Ordering::Relaxed);
    }

    extern "win64" fn GetCurrentThemeName(
        name: u64,
        chars: i32,
        _c: u64,
        _cc: i32,
        _s: u64,
        _sc: i32,
    ) -> HRESULT {
        if name != 0 && chars > 0 {
            user::write_text("", name, chars as usize, true);
        }
        E_NOTIMPL
    }

    extern "win64" fn DrawThemeBackground(
        _t: u64,
        _dc: u64,
        _p: i32,
        _s: i32,
        _r: u64,
        _c: u64,
    ) -> HRESULT {
        E_INVALIDARG
    }

    extern "win64" fn DrawThemeParentBackground(_h: u64, _dc: u64, _r: u64) -> HRESULT {
        S_OK
    }

    #[allow(clippy::too_many_arguments)]
    extern "win64" fn DrawThemeText(
        _t: u64,
        _dc: u64,
        _p: i32,
        _s: i32,
        _text: u64,
        _n: i32,
        _f: u32,
        _f2: u32,
        _r: u64,
    ) -> HRESULT {
        E_INVALIDARG
    }

    extern "win64" fn GetThemeColor(_t: u64, _p: i32, _s: i32, _prop: i32, _out: u64) -> HRESULT {
        E_INVALIDARG
    }

    extern "win64" fn GetThemePartSize(
        _t: u64,
        _dc: u64,
        _p: i32,
        _s: i32,
        _r: u64,
        _k: u32,
        _out: u64,
    ) -> HRESULT {
        E_INVALIDARG
    }

    extern "win64" fn IsThemeBackgroundPartiallyTransparent(_t: u64, _p: i32, _s: i32) -> BOOL {
        0
    }

    // Buffered painting: the program paints straight into the target DC,
    // which the display server already double-buffers.

    extern "win64" fn BufferedPaintInit() -> HRESULT {
        S_OK
    }

    extern "win64" fn BufferedPaintUnInit() -> HRESULT {
        S_OK
    }

    /// Returns a "paint buffer" handle and gives the target DC itself as
    /// the DC to paint in.
    extern "win64" fn BeginBufferedPaint(
        target: u64,
        _r: u64,
        _format: u32,
        _params: u64,
        out_dc: u64,
    ) -> u64 {
        if target == 0 || out_dc == 0 {
            return 0;
        }
        // SAFETY: the program passes an HDC to fill.
        unsafe { (out_dc as *mut u64).write_unaligned(target) };
        target ^ 0x4250_0000_0000
    }

    extern "win64" fn EndBufferedPaint(_buffer: u64, _update: BOOL) -> HRESULT {
        S_OK
    }

    extern "win64" fn BufferedPaintClear(_buffer: u64, _r: u64) -> HRESULT {
        S_OK
    }

    extern "win64" fn BufferedPaintSetAlpha(_buffer: u64, _r: u64, _alpha: u8) -> HRESULT {
        S_OK
    }

    extern "win64" fn GetBufferedPaintBits(_buffer: u64, _bits: u64, _row: u64) -> HRESULT {
        E_NOTIMPL
    }
}
