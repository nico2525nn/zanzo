//! 描く道具。Direct2D と DirectWrite で描き、DirectComposition で窓に重ねる。

use crate::player::Player;
use crate::scene::{Align, Color, Item, Measure, Rect, Shape, Style, rect};
use anyhow::{Context, Result};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, HWND, POINT, RECT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGIDevice1, IDXGIDevice3};
use windows::Win32::Media::MediaFoundation::*;
use windows::core::{Interface, PCWSTR, w};
use windows_numerics::{Matrix3x2, Vector2};

/// GPU の装置。再生も、小さな絵も、画面も、同じ1つを使う。1つ作るごとに、数十MB 使うため。
#[derive(Clone)]
pub struct Device {
    pub device: ID3D11Device,
    pub manager: IMFDXGIDeviceManager,
    /// 何番目に作ったものか。使う側はこれを覚えておき、変わっていたら作り直す。
    pub turn: u32,
}
unsafe impl Send for Device {}

static DEVICE: Mutex<Option<Device>> = Mutex::new(None);

/// 装置を使う。まだなければ作る。
pub fn shared() -> Result<Device> {
    let mut slot = DEVICE.lock().unwrap_or_else(|e| e.into_inner());
    // ドライバーの更新などで使えなくなっていたら、作り直す
    if slot.as_ref().is_some_and(|d| unsafe { d.device.GetDeviceRemovedReason() }.is_err()) {
        *slot = None;
    }
    if let Some(d) = &*slot {
        return Ok(d.clone());
    }
    unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
        let mut device = None;
        // ドライバーの内部スレッドは要らない。描く量は少ない
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS;
        let make = |flags, out: &mut _| D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(out), None, None);
        make(flags, &mut device).or_else(|_| make(D3D11_CREATE_DEVICE_BGRA_SUPPORT, &mut device))?;
        let device: ID3D11Device = device.context("no GPU")?;
        // 再生部品や絵を作るスレッドも、同じ装置を使う
        let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        device.cast::<IDXGIDevice1>()?.SetMaximumFrameLatency(1).ok();
        let (mut token, mut manager) = (0, None);
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager = manager.context("no device manager")?;
        manager.ResetDevice(&device, token)?;
        static TURN: AtomicU32 = AtomicU32::new(0);
        Ok(slot.insert(Device { device, manager, turn: TURN.fetch_add(1, Relaxed) }).clone())
    }
}

static TRIED: AtomicBool = AtomicBool::new(false);

/// 装置を、別のスレッドで用意し始める。数百ミリ秒かかる。
pub fn warm() {
    std::thread::spawn(|| {
        shared().ok();
        TRIED.store(true, Relaxed);
        crate::window::wake();
    });
}
/// 用意が終わったか。だめだったときも真。
pub fn is_warm() -> bool {
    TRIED.load(Relaxed)
}

/// `turn` 番目の装置が、今も使えるか。ドライバーの更新などで使えなくなる。
pub fn is_current(turn: u32) -> bool {
    DEVICE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|d| d.turn == turn && unsafe { d.device.GetDeviceRemovedReason() }.is_ok())
}
/// `turn` 番目の装置を、もう使わない。次に要るときに作り直す。
pub fn discard(turn: u32) {
    DEVICE.lock().unwrap_or_else(|e| e.into_inner()).take_if(|d| d.turn == turn);
}

/// 使っていない GPU のメモリを返す。
pub fn trim() {
    if let Some(d) = &*DEVICE.lock().unwrap_or_else(|e| e.into_inner())
        && let Ok(d) = d.device.cast::<IDXGIDevice3>()
    {
        unsafe { d.Trim() };
    }
}

// ───────── 字 ─────────

/// 英数字の書体。環境によらず同じ見た目にするため、使う字だけを入れてある。
const INTER: [&[u8]; 3] = [include_bytes!("../fonts/Inter-Regular.ttf"), include_bytes!("../fonts/Inter-Medium.ttf"), include_bytes!("../fonts/Inter-SemiBold.ttf")];
/// 大文字の高さ。字の大きさに対する割合。
const CAPS: f32 = 0.7275;
/// 日本語の書体。一番そろっているものから。言葉の途中で書体が変わらないよう、かなと漢字で同じにする。
const JAPANESE: [PCWSTR; 4] = [w!("Noto Sans JP"), w!("Noto Sans CJK JP"), w!("Yu Gothic UI"), w!("Meiryo")];

pub struct Fonts {
    factory: IDWriteFactory5,
    collection: IDWriteFontCollection,
    fallback: IDWriteFontFallback,
    formats: RefCell<HashMap<(u32, u32), (IDWriteTextFormat, IDWriteInlineObject)>>,
    layouts: RefCell<HashMap<LayoutKey, IDWriteTextLayout>>,
    // 書体の中身を読む係。先に手放すと、字が出なくなる
    _loader: IDWriteInMemoryFontFileLoader,
}
#[derive(PartialEq, Eq, Hash)]
struct LayoutKey {
    words: String,
    size: u32,
    weight: u32,
    digits: bool,
    align: u8,
    lines: u32,
    width: u32,
}

impl Fonts {
    pub fn new() -> Result<Self> {
        unsafe {
            let factory: IDWriteFactory5 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let loader = factory.CreateInMemoryFontFileLoader()?;
            factory.RegisterFontFileLoader(&loader)?;
            let set = factory.CreateFontSetBuilder()?;
            for data in INTER {
                let f = loader.CreateInMemoryFontFileReference(&factory, data.as_ptr().cast(), data.len() as u32, None)?;
                set.AddFontFile(&f)?;
            }
            let collection = factory.CreateFontCollectionFromFontSet(&set.CreateFontSet()?)?;
            let b = factory.CreateFontFallbackBuilder()?;
            // 漢字は中国語の書体と同じ番号を使う。日本語の書体を先に当てる
            let range = |a, b| DWRITE_UNICODE_RANGE { first: a, last: b };
            let japanese = [range(0x3000, 0x30ff), range(0x31f0, 0x31ff), range(0x3400, 0x9fff), range(0xf900, 0xfaff), range(0xff00, 0xffef)];
            b.AddMapping(&japanese, &JAPANESE.map(|f| f.0), None, None, None, 1.0)?;
            // 失敗しても、日本語と英数字は出る
            b.AddMappings(&factory.GetSystemFontFallback()?).ok();
            Ok(Self { fallback: b.CreateFontFallback()?, collection: collection.cast()?, factory, formats: RefCell::default(), layouts: RefCell::default(), _loader: loader })
        }
    }

    /// `size` はピクセル。
    fn format(&self, size: f32, weight: u32) -> Result<(IDWriteTextFormat, IDWriteInlineObject)> {
        let key = (size.to_bits(), weight);
        if let Some(f) = self.formats.borrow().get(&key) {
            return Ok(f.clone());
        }
        unsafe {
            let f = self.factory.CreateTextFormat(w!("Inter"), &self.collection, DWRITE_FONT_WEIGHT(weight as i32), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("ja"))?;
            f.cast::<IDWriteTextFormat1>()?.SetFontFallback(&self.fallback)?;
            let sign = self.factory.CreateEllipsisTrimmingSign(&f)?;
            self.formats.borrow_mut().insert(key, (f.clone(), sign.clone()));
            Ok((f, sign))
        }
    }

    /// 1行の高さと、その中の字の土台の位置。どの書体が混ざっても、行がずれない。
    fn line(style: Style, scale: f32) -> (f32, f32) {
        let line = style.line() * scale;
        (line, (line + style.size * scale * CAPS) / 2.0)
    }

    fn layout(&self, words: &str, style: Style, align: Align, lines: u32, width: f32, scale: f32) -> Result<IDWriteTextLayout> {
        let size = style.size * scale;
        let key = LayoutKey { words: words.into(), size: size.to_bits(), weight: style.weight, digits: style.digits, align: align as u8, lines, width: width.to_bits() };
        if let Some(l) = self.layouts.borrow().get(&key) {
            return Ok(l.clone());
        }
        unsafe {
            let (format, sign) = self.format(size, style.weight)?;
            let text: Vec<u16> = words.encode_utf16().collect();
            let (line, base) = Self::line(style, scale);
            let l = self.factory.CreateTextLayout(&text, &format, width.max(0.0), line * lines as f32 + 0.5)?;
            l.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, line, base)?;
            l.SetWordWrapping(if lines == 1 { DWRITE_WORD_WRAPPING_NO_WRAP } else { DWRITE_WORD_WRAPPING_WRAP })?;
            l.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &sign)?;
            l.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            })?;
            if style.digits {
                let t = self.factory.CreateTypography()?;
                t.AddFontFeature(DWRITE_FONT_FEATURE { nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, parameter: 1 })?;
                l.SetTypography(&t, DWRITE_TEXT_RANGE { startPosition: 0, length: text.len() as u32 })?;
            }
            let mut all = self.layouts.borrow_mut();
            if all.len() > 400 {
                all.clear();
            }
            all.insert(key, l.clone());
            Ok(l)
        }
    }
    fn metrics(&self, words: &str, style: Style, lines: u32, width: f32) -> DWRITE_TEXT_METRICS {
        let mut m = DWRITE_TEXT_METRICS::default();
        if let Ok(l) = self.layout(words, style, Align::Left, lines, width, 1.0) {
            unsafe { l.GetMetrics(&mut m) }.ok();
        }
        m
    }
}

impl Measure for Fonts {
    fn width(&self, words: &str, style: Style) -> f32 {
        self.metrics(words, style, 1, 10_000.0).widthIncludingTrailingWhitespace
    }
    fn lines(&self, words: &str, style: Style, width: f32) -> u32 {
        self.metrics(words, style, 99, width).lineCount.max(1)
    }
}

// ───────── 描く ─────────

/// 描く先。
pub struct Canvas {
    pub context: ID2D1DeviceContext,
    /// 描き直す範囲（ピクセル）。
    pub part: RECT,
    /// 描く先での、左上のずれ。
    pub offset: (f32, f32),
    /// 先に塗る色。
    pub clear: Option<D2D1_COLOR_F>,
}

/// 一覧を描くもの。
pub struct Brush {
    factory: ID2D1Factory1,
    pictures: RefCell<HashMap<usize, ID2D1Bitmap>>,
    corners: RefCell<HashMap<[u32; 6], ID2D1PathGeometry>>,
    round: ID2D1StrokeStyle,
}

impl Brush {
    pub fn new() -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)?;
            let how = D2D1_STROKE_STYLE_PROPERTIES { startCap: D2D1_CAP_STYLE_ROUND, endCap: D2D1_CAP_STYLE_ROUND, dashCap: D2D1_CAP_STYLE_ROUND, lineJoin: D2D1_LINE_JOIN_ROUND, miterLimit: 10.0, ..Default::default() };
            let round = ID2D1Factory::CreateStrokeStyle(&factory, &how, None)?;
            Ok(Self { factory, pictures: RefCell::default(), corners: RefCell::default(), round })
        }
    }

    pub fn on(&self, gpu: &Device) -> Result<ID2D1Device> {
        Ok(unsafe { self.factory.CreateDevice(&gpu.device.cast::<IDXGIDevice>()?)? })
    }

    /// GPU の用意を待たずに、CPU で窓へ直接描く。最初の1枚に使う。
    pub fn paint(&self, fonts: &Fonts, items: &[Item], scale: f32, hwnd: HWND, (w, h): (i32, i32)) -> Result<()> {
        unsafe {
            let how = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let target = self.factory.CreateDCRenderTarget(&how)?;
            let part = RECT { left: 0, top: 0, right: w, bottom: h };
            let dc = GetDC(Some(hwnd));
            let r = (|| {
                target.BindDC(dc, &part)?;
                let to = Canvas { context: target.cast()?, part, offset: (0.0, 0.0), clear: None };
                target.BeginDraw();
                let r = self.draw(fonts, items, scale, &to);
                target.EndDraw(None, None)?;
                r
            })();
            ReleaseDC(Some(hwnd), dc);
            r
        }
    }

    /// 使わなくなった絵を手放す。
    pub fn keep(&self, items: &[Item]) {
        let used: Vec<usize> = items.iter().filter_map(|i| if let Shape::Picture { picture, .. } = &i.shape { Some(picture.id()) } else { None }).collect();
        self.pictures.borrow_mut().retain(|id, _| used.contains(id));
    }

    /// `items` のうち、`to` の範囲にかかるものを描く。
    pub fn draw(&self, fonts: &Fonts, items: &[Item], scale: f32, to: &Canvas) -> Result<()> {
        let Canvas { context: c, part, offset, clear } = to;
        unsafe {
            c.SetTransform(&Matrix3x2::translation(offset.0, offset.1));
            c.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let whole = D2D_RECT_F { left: part.left as f32, top: part.top as f32, right: part.right as f32, bottom: part.bottom as f32 };
            c.PushAxisAlignedClip(&whole, D2D1_ANTIALIAS_MODE_ALIASED);
            if let Some(k) = clear {
                c.Clear(Some(k));
            }
            let seen = rect(whole.left / scale, whole.top / scale, (whole.right - whole.left) / scale, (whole.bottom - whole.top) / scale);
            let ink = c.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
            let mut r = Ok(());
            for i in items.iter().filter(|i| !i.reach().cross(&seen).is_empty()) {
                if let Some(k) = &i.clip {
                    c.PushAxisAlignedClip(&snap(k, scale), D2D1_ANTIALIAS_MODE_ALIASED);
                }
                ink.SetColor(&color(i.ink));
                r = self.item(c, fonts, i, scale, &ink);
                if i.clip.is_some() {
                    c.PopAxisAlignedClip();
                }
                if r.is_err() {
                    break;
                }
            }
            c.PopAxisAlignedClip();
            r
        }
    }

    unsafe fn item(&self, c: &ID2D1DeviceContext, fonts: &Fonts, i: &Item, scale: f32, ink: &ID2D1SolidColorBrush) -> Result<()> {
        unsafe {
            match &i.shape {
                Shape::Box { corners, smooth } => {
                    let even = corners[0] > 0.0 && i.at.w == i.at.h;
                    let r = if even { snap_size(&i.at, scale) } else { snap(&i.at, scale) };
                    if r.right <= r.left || r.bottom <= r.top {
                        return Ok(());
                    }
                    if *corners == [0.0; 4] {
                        c.FillRectangle(&r, ink);
                    } else if *smooth {
                        let at = c_transform(c, r.left, r.top);
                        c.FillGeometry(&self.smooth(r.right - r.left, r.bottom - r.top, corners.map(|x| x * scale))?, ink, None);
                        c.SetTransform(&at);
                    } else {
                        c.FillRoundedRectangle(&rounded(r, corners[0] * scale), ink);
                    }
                }
                Shape::Line { points, width, round } => {
                    let style = round.then_some(&self.round);
                    // つなぎ目が濃くならないよう、1本の線として描く
                    let g = self.path(points, scale, false)?;
                    c.DrawGeometry(&g, ink, width * scale, style);
                }
                Shape::Fill { points } => c.FillGeometry(&self.path(points, scale, true)?, ink, None),
                Shape::Text { words, style, align, lines } => {
                    let r = &i.at;
                    let l = fonts.layout(words, *style, *align, *lines, r.w * scale, scale)?;
                    let mut n = 1;
                    if *lines > 1 {
                        let mut m = DWRITE_TEXT_METRICS::default();
                        l.GetMetrics(&mut m)?;
                        n = m.lineCount.clamp(1, *lines);
                    }
                    let (line, base) = Fonts::line(*style, scale);
                    let top = (r.y + r.h / 2.0) * scale - line * n as f32 / 2.0;
                    // 字の土台をピクセルに合わせる。にじまない
                    let top = (top + base).round() - base;
                    c.DrawTextLayout(Vector2 { X: r.x * scale, Y: top }, &l, ink, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT);
                }
                Shape::Picture { picture, radius } => {
                    let mut all = self.pictures.borrow_mut();
                    let b = match all.get(&picture.id()) {
                        Some(b) => b.clone(),
                        None => {
                            let how = D2D1_BITMAP_PROPERTIES { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE }, dpiX: 96.0, dpiY: 96.0 };
                            let b = ID2D1RenderTarget::CreateBitmap(c, D2D_SIZE_U { width: picture.w, height: picture.h }, Some(picture.data.as_ptr().cast()), picture.w * 4, &how)?;
                            all.insert(picture.id(), b.clone());
                            b
                        }
                    };
                    let r = snap(&i.at, scale);
                    let (w, h) = (r.right - r.left, r.bottom - r.top);
                    // GPU で縮めた絵は、端の1列に黒が混ざる。その分だけ大きく描いて、外へ出す
                    let k = (w / (picture.w - 2).max(1) as f32).max(h / (picture.h - 2).max(1) as f32);
                    let brush = c.CreateBitmapBrush(&b, None, None)?;
                    brush.SetInterpolationMode(D2D1_BITMAP_INTERPOLATION_MODE_LINEAR);
                    let mut m = Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: 0.0, M32: 0.0 };
                    m.M31 = r.left + (w - picture.w as f32 * k) / 2.0;
                    m.M32 = r.top + (h - picture.h as f32 * k) / 2.0;
                    brush.SetTransform(&m);
                    if *radius > 0.0 { c.FillRoundedRectangle(&rounded(r, radius * scale), &brush) } else { c.FillRectangle(&r, &brush) }
                }
                Shape::Shadow { radius, blur } => {
                    // 薄いものを何枚も重ねて、ぼかしに見せる
                    const MANY: i32 = 12;
                    ink.SetOpacity(1.0 / MANY as f32);
                    for n in 0..MANY {
                        let by = blur * (1.0 - 2.0 * n as f32 / MANY as f32);
                        let r = i.at.inset(-by, -by);
                        c.FillRoundedRectangle(&rounded(snap(&r, scale), (radius + by).max(1.0) * scale), ink);
                    }
                    ink.SetOpacity(1.0);
                }
            }
            Ok(())
        }
    }

    fn path(&self, points: &[[f32; 2]], scale: f32, closed: bool) -> Result<ID2D1PathGeometry> {
        unsafe {
            let g: ID2D1PathGeometry = ID2D1Factory::CreatePathGeometry(&self.factory)?;
            let s = g.Open()?;
            let at = |p: &[f32; 2]| Vector2 { X: p[0] * scale, Y: p[1] * scale };
            let Some((first, rest)) = points.split_first() else { return Ok(g) };
            s.BeginFigure(at(first), if closed { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW });
            rest.iter().for_each(|p| s.AddLine(at(p)));
            s.EndFigure(if closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
            s.Close()?;
            Ok(g)
        }
    }

    /// iOS の角。円よりゆっくり曲がり始める。係数は、よく知られた iOS の形の近似。
    fn smooth(&self, w: f32, h: f32, corners: [f32; 4]) -> Result<ID2D1PathGeometry> {
        let key = [w, h, corners[0], corners[1], corners[2], corners[3]].map(f32::to_bits);
        if let Some(g) = self.corners.borrow().get(&key) {
            return Ok(g.clone());
        }
        unsafe {
            let g: ID2D1PathGeometry = ID2D1Factory::CreatePathGeometry(&self.factory)?;
            let s = g.Open()?;
            // 角ごとに、角の点・入る向き・出る向き
            let turns = [([0.0, 0.0], [0.0, 1.0], [1.0, 0.0]), ([w, 0.0], [-1.0, 0.0], [0.0, 1.0]), ([w, h], [0.0, -1.0], [-1.0, 0.0]), ([0.0, h], [1.0, 0.0], [0.0, -1.0])];
            for (n, ((p, a, b), r)) in turns.into_iter().zip(corners).enumerate() {
                // 辺の半分より大きくは曲がれない
                let r = r.min(w.min(h) / 2.0 / 1.528_665);
                let at = |x: f32, y: f32| Vector2 { X: p[0] + (a[0] * x + b[0] * y) * r, Y: p[1] + (a[1] * x + b[1] * y) * r };
                if n == 0 { s.BeginFigure(at(1.528_665, 0.0), D2D1_FIGURE_BEGIN_FILLED) } else { s.AddLine(at(1.528_665, 0.0)) }
                if r <= 0.0 {
                    continue;
                }
                let curve = |a, b, c| s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: a, point2: b, point3: c });
                curve(at(1.088_493, 0.0), at(0.868_407, 0.0), at(0.631_494, 0.074_911));
                curve(at(0.372_824, 0.169_06), at(0.169_06, 0.372_824), at(0.074_911, 0.631_494));
                curve(at(0.0, 0.868_407), at(0.0, 1.088_493), at(0.0, 1.528_665));
            }
            s.EndFigure(D2D1_FIGURE_END_CLOSED);
            s.Close()?;
            let mut all = self.corners.borrow_mut();
            // 動いている間は、大きさの違うものが次々にできる
            if all.len() > 100 {
                all.clear();
            }
            all.insert(key, g.clone());
            Ok(g)
        }
    }
}

/// 左上を動かし、前の位置を返す。
unsafe fn c_transform(c: &ID2D1DeviceContext, x: f32, y: f32) -> Matrix3x2 {
    unsafe {
        let mut m = Matrix3x2::default();
        c.GetTransform(&mut m);
        c.SetTransform(&Matrix3x2 { M31: m.M31 + x, M32: m.M32 + y, ..m });
        m
    }
}
fn rounded(rect: D2D_RECT_F, r: f32) -> D2D1_ROUNDED_RECT {
    let r = r.min((rect.right - rect.left) / 2.0).min((rect.bottom - rect.top) / 2.0);
    D2D1_ROUNDED_RECT { rect, radiusX: r, radiusY: r }
}
/// 丸いもの用。どこに置いても、同じ大きさになる。
fn snap_size(r: &Rect, scale: f32) -> D2D_RECT_F {
    let (left, top) = ((r.x * scale).round(), (r.y * scale).round());
    let size = |v: f32| (v * scale).round().max(1.0);
    D2D_RECT_F { left, top, right: left + size(r.w), bottom: top + size(r.h) }
}
/// ピクセルの境目に合わせる。縁がにじまず、隣と隙間もできない。
fn snap(r: &Rect, scale: f32) -> D2D_RECT_F {
    let at = |v: f32| (v * scale).round();
    let (left, top) = (at(r.x), at(r.y));
    // 細い線は、消えず、どこでも同じ太さになるようにする
    let far = |a: f32, b: f32, size: f32| if size > 0.0 && size < 5.0 { a + (size * scale).round().max(1.0) } else { b };
    D2D_RECT_F { left, top, right: far(left, at(r.right()), r.w), bottom: far(top, at(r.bottom()), r.h) }
}
fn color(Color(rgb, a): Color) -> D2D1_COLOR_F {
    let part = |n: u32| ((rgb >> n) & 0xff) as f32 / 255.0;
    D2D1_COLOR_F { r: part(16), g: part(8), b: part(0), a }
}

// ───────── 窓に重ねる ─────────

/// 1枚の面。前に描いたものを覚えておき、違う所だけを描き直す。
struct Layer {
    visual: IDCompositionVisual2,
    surface: IDCompositionSurface,
    size: (i32, i32),
    drawn: Vec<Item>,
    fresh: bool,
    clear: Option<D2D1_COLOR_F>,
}

impl Layer {
    fn new(d: &IDCompositionDesktopDevice, (w, h): (i32, i32), solid: bool) -> Result<Self> {
        unsafe {
            let alpha = if solid { DXGI_ALPHA_MODE_IGNORE } else { DXGI_ALPHA_MODE_PREMULTIPLIED };
            let surface = d.CreateSurface(w as u32, h as u32, DXGI_FORMAT_B8G8R8A8_UNORM, alpha)?;
            let visual = d.CreateVisual()?;
            visual.SetContent(&surface)?;
            Ok(Self { visual, surface, size: (w, h), drawn: Vec::new(), fresh: true, clear: Some(D2D1_COLOR_F { a: f32::from(u8::from(solid)), ..Default::default() }) })
        }
    }
    /// 描いたら真。
    fn show(&mut self, brush: &Brush, fonts: &Fonts, items: Vec<Item>, scale: f32) -> Result<bool> {
        let r = crate::scene::damage(&self.drawn, &items);
        let mut part = RECT { left: (r.x * scale).floor() as i32, top: (r.y * scale).floor() as i32, right: (r.right() * scale).ceil() as i32, bottom: (r.bottom() * scale).ceil() as i32 };
        if self.fresh {
            part = RECT { left: 0, top: 0, right: self.size.0, bottom: self.size.1 };
        }
        part = RECT { left: part.left.max(0), top: part.top.max(0), right: part.right.min(self.size.0), bottom: part.bottom.min(self.size.1) };
        if part.right <= part.left || part.bottom <= part.top {
            self.drawn = items;
            return Ok(false);
        }
        unsafe {
            let mut at = POINT::default();
            let c: ID2D1DeviceContext = self.surface.BeginDraw(Some(&part), &mut at)?;
            c.SetDpi(96.0, 96.0);
            let to = Canvas { context: c, part, offset: ((at.x - part.left) as f32, (at.y - part.top) as f32), clear: self.clear };
            let r = brush.draw(fonts, &items, scale, &to);
            self.surface.EndDraw()?;
            r?;
        }
        (self.drawn, self.fresh) = (items, false);
        Ok(true)
    }
}

/// 窓の中身。下から、画面・映像・手前に出すもの。
pub struct Stage {
    turn: u32,
    device: IDCompositionDesktopDevice,
    _target: IDCompositionTarget,
    root: IDCompositionVisual2,
    brush: Brush,
    base: Layer,
    above: Option<Layer>,
    /// 映像の面と、それを出している再生の番号。
    video: Option<(IDCompositionVisual2, u32)>,
    placed: (i32, i32),
}

impl Stage {
    pub fn new(hwnd: HWND, size: (i32, i32)) -> Result<Self> {
        unsafe {
            let gpu = shared()?;
            let brush = Brush::new()?;
            let device: IDCompositionDesktopDevice = DCompositionCreateDevice2(&brush.on(&gpu)?)?;
            let target = device.CreateTargetForHwnd(hwnd, true)?;
            let root = device.CreateVisual()?;
            target.SetRoot(&root)?;
            let base = Layer::new(&device, size, true)?;
            root.AddVisual(&base.visual, true, None)?;
            Ok(Self { turn: gpu.turn, device, _target: target, root, brush, base, above: None, video: None, placed: (0, 0) })
        }
    }
    pub fn is_current(&self) -> bool {
        is_current(self.turn)
    }

    /// 映像を出す。変わったものがあれば真。
    fn put_video(&mut self, player: Option<(&Player, Rect)>, scale: f32) -> Result<bool> {
        unsafe {
            let mut changed = false;
            // 次の映像の用意ができるまでは、前のものを出しておく
            if let Some((v, _)) = self.video.take_if(|(_, n)| player.is_none_or(|(p, _)| p.id != *n && p.is_ready())) {
                self.root.RemoveVisual(&v)?;
                changed = true;
            }
            let Some((p, at)) = player.filter(|(p, _)| p.is_ready()) else { return Ok(changed) };
            let r = snap(&at, scale);
            // 大きさは、面をもらう前に伝えておく。後からだと、1コマだけ別の大きさで出る
            let resized = |p: &Player| p.resize((r.right - r.left) as i32, (r.bottom - r.top) as i32);
            if self.video.is_none() {
                let Some(h) = p.surface() else { return Ok(changed) };
                resized(p);
                let made = self.put_surface(h);
                CloseHandle(h).ok();
                self.video = Some((made?, p.id));
                (self.placed, changed) = ((0, 0), true);
            }
            resized(p);
            let to = (r.left as i32, r.top as i32);
            if self.placed != to
                && let Some((v, _)) = &self.video
            {
                v.SetOffsetX2(r.left)?;
                v.SetOffsetY2(r.top)?;
                (self.placed, changed) = (to, true);
            }
            Ok(changed)
        }
    }
    unsafe fn put_surface(&self, h: HANDLE) -> Result<IDCompositionVisual2> {
        unsafe {
            let v = self.device.CreateVisual()?;
            v.SetContent(&self.device.CreateSurfaceFromHandle(h)?)?;
            self.root.AddVisual(&v, true, &self.base.visual)?;
            Ok(v)
        }
    }

    pub fn show(&mut self, fonts: &Fonts, items: Vec<Item>, above: Vec<Item>, video: Option<(&Player, Rect)>, scale: f32) -> Result<()> {
        let mut changed = self.put_video(video, scale)?;
        changed |= self.base.show(&self.brush, fonts, items, scale)?;
        // 手前の1枚があると、映像を専用の面へ直接出せない。要るときだけ作る
        if above.is_empty() {
            if let Some(a) = self.above.take() {
                unsafe { self.root.RemoveVisual(&a.visual)? };
                changed = true;
            }
        } else {
            if self.above.is_none() {
                let a = Layer::new(&self.device, self.base.size, false)?;
                // 相手を書かないと、一番奥に入る
                let below = self.video.as_ref().map_or(&self.base.visual, |v| &v.0);
                unsafe { self.root.AddVisual(&a.visual, true, below)? };
                self.above = Some(a);
            }
            if let Some(a) = &mut self.above {
                changed |= a.show(&self.brush, fonts, above, scale)?;
            }
        }
        self.brush.keep(&self.base.drawn);
        if changed {
            unsafe { self.device.Commit()? };
        }
        Ok(())
    }
}
