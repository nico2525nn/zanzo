//! 窓と、マウスとキーの受け取り。
//!
//! 窓の手続きは、起きたことを列に並べるだけ。状態を変えるのも描くのも、[`run`] の1か所で行う。

use crate::gpu::{self, Brush, Fonts, Stage};
use crate::keys::{Key, Press};
use crate::scene::{Cursor, Does, Drag, Hit, Item, Motion, Phase, Rect, Ui, Wheel};
use crate::state::{Page, State};
use crate::{access, view, work};
use anyhow::Result;
use std::cell::{Cell, RefCell};
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};
use std::time::Instant;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAK, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmFlush, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{EM_SETSEL, WM_MOUSELEAVE};
use windows::Win32::UI::Input::Ime::ImmAssociateContext;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

/// 別のスレッドからの頼みごと。
pub enum Command {
    /// この場所（ピクセル）に開く。
    Open(RECT),
    Hide,
    Quit,
}
static COMMANDS: Mutex<Vec<Command>> = Mutex::new(Vec::new());
static WINDOW: AtomicIsize = AtomicIsize::new(0);

pub fn handle() -> HWND {
    HWND(WINDOW.load(Relaxed) as _)
}
pub fn command(c: Command) {
    COMMANDS.lock().unwrap_or_else(|e| e.into_inner()).push(c);
    wake();
}
/// 画面のスレッドを起こす。どこから呼んでもよい。
pub fn wake() {
    let h = handle();
    if !h.is_invalid() {
        unsafe { PostMessageW(Some(h), WM_APP, WPARAM(0), LPARAM(0)) }.ok();
    }
}

enum Happened {
    Moved(f32, f32),
    Left,
    /// 右ボタンなら真。
    Down(f32, f32, bool),
    Up(f32, f32, bool),
    /// 押している途中で、他の窓に移った。
    Dropped,
    /// 位置と、横・縦に回した量。
    Turned(f32, f32, f32, f32),
    Pressed(Press),
    /// 名前の入力を終えた。
    Named,
    Unnamed,
    /// 読み上げソフトなどから押された。
    Invoked(String),
    Close,
}

thread_local! {
    static HAPPENED: RefCell<Vec<Happened>> = const { RefCell::new(Vec::new()) };
    static CURSOR: Cell<Cursor> = const { Cell::new(Cursor::Arrow) };
    static FIELD_BACK: Cell<HBRUSH> = const { Cell::new(HBRUSH(std::ptr::null_mut())) };
}
fn tell(h: Happened) {
    HAPPENED.with_borrow_mut(|v| v.push(h));
}

/// `key` のものを押したことにする。画面のスレッドから呼ぶ。
pub fn invoke(key: String) {
    tell(Happened::Invoked(key));
    wake();
}

fn spot(l: LPARAM) -> (f32, f32) {
    (f32::from(l.0 as u16 as i16), f32::from((l.0 >> 16) as u16 as i16))
}

fn held(k: VIRTUAL_KEY) -> bool {
    // 検査では、その間にゲームなどで押しているキーを拾わない
    !crate::pc::TRIAL && unsafe { GetKeyState(i32::from(k.0)) < 0 }
}

fn pressed(w: WPARAM, l: LPARAM) -> Option<Press> {
    let code = w.0 as u16;
    let key = match VIRTUAL_KEY(code) {
        VK_ESCAPE => Key::Escape,
        VK_RETURN => Key::Enter,
        VK_TAB => Key::Tab,
        VK_BACK | VK_DELETE => Key::Backspace,
        VK_LEFT => Key::Left,
        VK_RIGHT => Key::Right,
        VK_UP => Key::Up,
        VK_DOWN => Key::Down,
        VK_HOME => Key::Home,
        VK_END => Key::End,
        VK_PRIOR => Key::PageUp,
        VK_NEXT => Key::PageDown,
        VIRTUAL_KEY(n @ 0x70..=0x87) => Key::Function(u32::from(n) - 0x6f),
        _ => {
            // 上の桁は、アクセント記号などの印
            let c = unsafe { MapVirtualKeyW(u32::from(code), MAPVK_VK_TO_CHAR) } & 0xffff;
            Key::Char(char::from_u32(c).filter(|c| *c >= ' ')?.to_ascii_lowercase())
        }
    };
    Some(Press { key, ctrl: held(VK_CONTROL), alt: held(VK_MENU), shift: held(VK_SHIFT), win: held(VK_LWIN) || held(VK_RWIN), again: l.0 & (1 << 30) != 0 })
}

unsafe extern "system" fn procedure(hwnd: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_ERASEBKGND if hwnd == handle() => return LRESULT(1),
            WM_PAINT if hwnd == handle() => {
                let _ = ValidateRect(Some(hwnd), None);
            }
            WM_MOUSEMOVE => {
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                TrackMouseEvent(&mut t).ok();
                let (x, y) = spot(l);
                tell(Happened::Moved(x, y));
            }
            WM_MOUSELEAVE => tell(Happened::Left),
            // 素早く2回押したときも、2回目を普通に受け取る（この窓は、2回押しを別扱いにしていない）
            WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                SetCapture(hwnd);
                let (x, y) = spot(l);
                tell(Happened::Down(x, y, m == WM_RBUTTONDOWN));
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                let (x, y) = spot(l);
                tell(Happened::Up(x, y, m == WM_RBUTTONUP));
                // もう片方のボタンを押している間は、つかんだまま
                if w.0 & 3 == 0 {
                    ReleaseCapture().ok();
                }
            }
            WM_CAPTURECHANGED => tell(Happened::Dropped),
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let mut p = POINT { x: i32::from(l.0 as u16 as i16), y: i32::from((l.0 >> 16) as u16 as i16) };
                let _ = ScreenToClient(hwnd, &mut p);
                let by = f32::from((w.0 >> 16) as u16 as i16) / 120.0 * 40.0;
                let (dx, dy) = if m == WM_MOUSEHWHEEL { (-by, 0.0) } else if w.0 & 4 != 0 { (by, 0.0) } else { (0.0, by) };
                tell(Happened::Turned(p.x as f32, p.y as f32, dx, dy));
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if w.0 == usize::from(VK_F4.0) && held(VK_MENU) {
                    tell(Happened::Close);
                } else if let Some(p) = pressed(w, l) {
                    tell(Happened::Pressed(p));
                }
            }
            // Alt を押しただけで、メニューの操作に入らない
            WM_SYSCOMMAND if w.0 & 0xfff0 == SC_KEYMENU as usize => {}
            WM_SYSCHAR | WM_CHAR => {}
            WM_SETCURSOR if hwnd == handle() && l.0 as u16 == HTCLIENT as u16 => {
                let c = match CURSOR.get() {
                    Cursor::Arrow => IDC_ARROW,
                    Cursor::Hand => IDC_HAND,
                    Cursor::Sides => IDC_SIZEWE,
                };
                SetCursor(LoadCursorW(None, c).ok());
                return LRESULT(1);
            }
            WM_CTLCOLOREDIT => {
                let dc = HDC(w.0 as _);
                SetTextColor(dc, COLORREF(0xffffff));
                SetBkColor(dc, bgr(view::FIELD));
                return LRESULT(FIELD_BACK.get().0 as isize);
            }
            // 入力欄の外を押したら、そこまでの名前にする
            WM_COMMAND if (w.0 >> 16) as u32 == EN_KILLFOCUS => tell(Happened::Named),
            WM_CLOSE => tell(Happened::Close),
            WM_GETOBJECT if hwnd == handle() => {
                if let Some(r) = access::answer(hwnd, w, l) {
                    return r;
                }
                return DefWindowProcW(hwnd, m, w, l);
            }
            _ => return DefWindowProcW(hwnd, m, w, l),
        }
    }
    LRESULT(0)
}

fn bgr(rgb: u32) -> COLORREF {
    COLORREF((rgb & 0xff) << 16 | rgb & 0xff00 | rgb >> 16)
}

/// 名前を書く欄。日本語入力や文字の選択を、Windows の標準の部品に任せる。
struct Field {
    popup: HWND,
    edit: HWND,
    font: HFONT,
}

impl Field {
    fn open(owner: HWND, scale: f32, name: &str) -> Result<Self> {
        unsafe {
            let mut at = POINT::default();
            let _ = ClientToScreen(owner, &mut at);
            let px = |v: f32| (v * scale).round() as i32;
            let r = view::NAME.inset(10.0, 0.0);
            let tall = px(view::BODY.line());
            let y = at.y + px(r.y + r.h / 2.0) - tall / 2;
            let instance = GetModuleHandleW(None)?.into();
            let popup = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, CLASS, None, WS_POPUP, at.x + px(r.x), y, px(r.w), tall, Some(owner), None, Some(instance), None)?;
            hide_from_capture(popup);
            let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE((ES_CENTER | ES_AUTOHSCROLL) as u32);
            let edit = CreateWindowExW(WINDOW_EX_STYLE(0), w!("EDIT"), &HSTRING::from(name), style, 0, 0, px(r.w), tall, Some(popup), None, Some(instance), None)?;
            let face = if name.is_ascii() && !zanzo_core::lang::japanese() { w!("Segoe UI") } else { w!("Yu Gothic UI") };
            let font = CreateFontW(-px(view::BODY.size), 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, face);
            SendMessageW(edit, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            let _ = ShowWindow(popup, SW_SHOW);
            SetFocus(Some(edit)).ok();
            SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            Ok(Self { popup, edit, font })
        }
    }
    fn words(&self) -> String {
        let mut b = vec![0; unsafe { GetWindowTextLengthW(self.edit) } as usize + 1];
        let n = unsafe { GetWindowTextW(self.edit, &mut b) };
        String::from_utf16_lossy(&b[..n.max(0) as usize])
    }
}
impl Drop for Field {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.popup).ok();
            let _ = DeleteObject(self.font.into());
            if GetForegroundWindow() == handle() {
                SetFocus(Some(handle())).ok();
            }
        }
    }
}

fn hide_from_capture(h: HWND) {
    if std::env::var_os("ZANZO_SHOW_IN_CAPTURE").is_none() {
        unsafe { SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE) }.ok();
    }
}

const CLASS: PCWSTR = w!("ZanzoScreen");

/// 見えない窓を作る。
pub fn create() -> Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None)?;
        FIELD_BACK.set(CreateSolidBrush(bgr(view::FIELD)));
        let class = WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: instance.into(), lpszClassName: CLASS, hbrBackground: FIELD_BACK.get(), ..Default::default() };
        RegisterClassW(&class);
        let how = WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
        let h = CreateWindowExW(how, CLASS, w!("Zanzo"), WS_POPUP, 0, 0, 100, 100, None, None, Some(instance.into()), None)?;
        // 角を、Windows 11 の他の窓と同じ丸みにする。古い Windows では何も起きない
        let round = DWMWCP_ROUND;
        DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const round).cast(), size_of_val(&round) as u32).ok();
        hide_from_capture(h);
        // 文字のキーを、日本語入力に取られないようにする
        ImmAssociateContext(h, Default::default());
        WINDOW.store(h.0 as isize, Relaxed);
        Ok(h)
    }
}

/// 押している途中のもの。
struct Held {
    hit: Hit,
    right: bool,
    /// まだ同じものの上にいる。
    over: bool,
}

/// 説明を出すまでの秒数。
const PATIENCE: f64 = 0.5;

struct Screen {
    hwnd: HWND,
    fonts: Fonts,
    stage: Option<Stage>,
    /// 窓の大きさ（ピクセル）。閉じている間は 0。
    size: (i32, i32),
    motion: Motion,
    hits: Vec<Hit>,
    /// マウスの位置。
    mouse: Option<(f32, f32)>,
    hover: Option<String>,
    /// 今のものに乗った時刻。押したら、離れるまで説明を出さない。
    hovered: f64,
    held: Option<Held>,
    focus: Option<String>,
    field: Option<Field>,
    /// 最後に押した時刻・場所・もの。
    clicked: Option<(f64, f32, f32, String)>,
    began: Instant,
    /// GPU の用意に失敗したら、この時刻まで待ってからやり直す。
    retry: f64,
    /// GPU を使えない間に、CPU で描いたもの。
    painted: Vec<Item>,
}

pub fn scene(s: &mut State, ui: &mut Ui, tip: bool) {
    view::view(s, ui);
    let on = ui.hits.iter().rev().find(|h| tip && Some(&*h.key) == ui.hover);
    if let Some((at, words)) = on.and_then(|h| Some((h.at, h.help.clone()?))) {
        view::tip(ui, at, &words);
    }
}

impl Screen {
    fn clock(&self) -> f64 {
        self.began.elapsed().as_secs_f64()
    }
    /// 描く用意をする。使えなくなったものは作り直し、だめなら少し待ってからまた試す。
    fn prepare(&mut self, s: &mut State) {
        let clock = self.clock();
        if clock < self.retry || !gpu::is_warm() {
            return;
        }
        let mut failed = Ok(());
        if let Some(r) = s.reel.as_mut().filter(|r| !r.player.is_current()) {
            zanzo_pc::log("ui", "the GPU was reset; starting the player again");
            failed = r.restart(r.voice);
            // すぐまただめになっても、続けて作り直さない
            self.retry = clock + 1.0;
        }
        if self.stage.as_ref().is_none_or(|x| !x.is_current()) {
            self.stage = None;
            match Stage::new(self.hwnd, self.size) {
                Ok(x) => (self.stage, self.painted) = (Some(x), Vec::new()),
                Err(e) => failed = Err(e),
            }
        }
        if let Err(e) = failed {
            zanzo_pc::log("ui", &format!("GPU: {e:#}"));
            self.retry = clock + 1.0;
        }
    }
    fn scale(&self) -> f32 {
        self.size.0.max(1) as f32 / view::PANEL.0
    }
    fn hit(&self, x: f32, y: f32) -> Option<&Hit> {
        self.hits.iter().rev().find(|h| h.at.has(x, y))
    }

    /// マウスの下のものを見直す。変わったら真。
    fn aim(&mut self) -> bool {
        let found = if self.held.is_some() { return false } else { self.mouse.and_then(|(x, y)| self.hit(x, y)) };
        let cursor = found.map_or(Cursor::Arrow, |h| h.cursor);
        let key = found.map(|h| h.key.clone());
        if CURSOR.replace(cursor) != cursor {
            // 動かさなくても、形を変える
            unsafe { PostMessageW(Some(self.hwnd), WM_SETCURSOR, WPARAM(self.hwnd.0 as usize), LPARAM(HTCLIENT as isize)) }.ok();
        }
        if key == self.hover {
            return false;
        }
        (self.hover, self.hovered) = (key, self.clock());
        true
    }

    fn drag(s: &mut State, h: &Held, phase: Phase, x: f32, y: f32) {
        let f = match &h.hit.does {
            _ if h.right => h.hit.right.as_ref(),
            Does::Drag(f) => Some(f),
            _ => None,
        };
        if let Some(f) = f {
            f(s, Drag { phase, x: x - h.hit.at.x, y: y - h.hit.at.y });
        }
    }

    fn handle(&mut self, s: &mut State, h: Happened) {
        let k = self.scale();
        match h {
            Happened::Moved(x, y) => {
                let (x, y) = (x / k, y / k);
                self.mouse = Some((x, y));
                if let Some(h) = &mut self.held {
                    h.over = h.hit.at.has(x, y);
                    Self::drag(s, h, Phase::Move, x, y);
                }
            }
            Happened::Left => self.mouse = None,
            Happened::Down(x, y, right) => {
                // 片方を押している間は、もう片方を受け取らない
                if self.held.is_some() {
                    return;
                }
                let (x, y) = (x / k, y / k);
                (self.mouse, self.focus) = (Some((x, y)), None);
                self.hovered = f64::INFINITY;
                let Some(hit) = self.hit(x, y).filter(|h| if right { h.right.is_some() } else { !matches!(h.does, Does::Nothing) }).cloned() else { return };
                if !right && self.is_accident(&hit, x, y) {
                    return;
                }
                self.clicked = Some((self.clock(), x, y, hit.key.clone()));
                self.held = Some(Held { hit, right, over: true });
                if let Some(h) = &self.held {
                    Self::drag(s, h, Phase::Down, x, y);
                }
            }
            Happened::Up(x, y, right) => {
                let Some(h) = self.held.take_if(|h| h.right == right) else { return };
                let (x, y) = (x / k, y / k);
                match &h.hit.does {
                    Does::Press(f) if !h.right && h.hit.at.has(x, y) => f(s),
                    _ => Self::drag(s, &h, Phase::Up, x, y),
                }
            }
            Happened::Dropped => {
                // つかんだままにしない。ボタンは、押さなかったことにする
                if let (Some(h), Some((x, y))) = (self.held.take(), self.mouse) {
                    Self::drag(s, &h, Phase::Up, x, y);
                }
            }
            Happened::Turned(x, y, dx, dy) => {
                let (x, y) = (x / k, y / k);
                // 帯をつかんでいる間は、外に出ていても帯を回す
                let pulling = s.reel.as_ref().is_some_and(|r| r.pull.is_some());
                let found = self.hits.iter().rev().find(|h| h.wheel.is_some() && if pulling { h.key == "strip" } else { h.at.has(x, y) });
                if let Some((f, at)) = found.and_then(|h| Some((h.wheel.clone()?, h.at))) {
                    f(s, Wheel { x: x - at.x, dx, dy });
                }
            }
            Happened::Pressed(p) => self.press(s, p),
            Happened::Named => {
                if let Some(f) = self.field.take() {
                    work::rename(s, f.words());
                }
            }
            Happened::Unnamed => s.naming = None,
            Happened::Invoked(key) => {
                let does = self.hits.iter().find(|h| h.key == key).map(|h| h.does.clone());
                if let Some(Does::Press(f)) = does {
                    f(s);
                }
            }
            Happened::Close => crate::pc::close(),
        }
    }

    fn press(&mut self, s: &mut State, p: Press) {
        if s.capturing.is_some() {
            if !p.again {
                work::capture(s, &p);
            }
            return;
        }
        if p.key == Key::Tab && !p.ctrl && !p.alt {
            return self.walk(s, p.shift);
        }
        let chosen = self.focus.as_ref().and_then(|k| self.hits.iter().find(|h| h.key == *k)).map(|h| h.does.clone());
        if let (Some(does), Key::Enter | Key::Char(' '), false) = (&chosen, p.key, p.again)
            && let Does::Press(f) = does
        {
            return f(s);
        }
        if p.key == Key::Escape && self.focus.take().is_some() {
            return;
        }
        crate::on_key(s, &p);
    }

    /// 素早く2回押した間に、同じ場所のボタンが別のものに変わっていたら、2回目は押したことにしない。
    /// 「消す」の確認や、詰まった一覧の次の行を、うっかり押さないように。
    fn is_accident(&self, hit: &Hit, x: f32, y: f32) -> bool {
        let Some((at, cx, cy, key)) = &self.clicked else { return false };
        let soon = self.clock() - at < f64::from(unsafe { GetDoubleClickTime() }) / 1000.0;
        soon && matches!(hit.does, Does::Press(_)) && *key != hit.key && (x - cx).abs() < 8.0 && (y - cy).abs() < 8.0
    }

    /// Tab で、次の（前の）押せるものへ移る。
    fn walk(&mut self, s: &mut State, back: bool) {
        let all: Vec<&Hit> = self.hits.iter().filter(|h| matches!(h.does, Does::Press(_))).collect();
        if all.is_empty() {
            return;
        }
        let now = self.focus.as_ref().and_then(|k| all.iter().position(|h| h.key == *k));
        let next = match now {
            Some(i) if back => (i + all.len() - 1) % all.len(),
            Some(i) => (i + 1) % all.len(),
            None => 0,
        };
        let h = all[next];
        let list = self.hits.iter().find(|h| h.key == "list").map(|h| h.at);
        // 上の行にあるものは、送っても動かない
        if let Some(l) = list.filter(|l| h.whole.bottom() > l.y) {
            let r: Rect = h.whole;
            let by = (r.bottom() + 24.0 - l.bottom()).max(0.0) + (r.y - 24.0 - l.y).min(0.0);
            if s.page == Page::Settings { s.settings.by(by) } else { s.library.by(by) }
        }
        self.focus = Some(h.key.clone());
    }

    /// 中身を描いてから、窓を見せる。
    fn reveal(&mut self, s: &mut State) {
        let hwnd = self.hwnd;
        let cloak = |on: bool| {
            let on = windows::core::BOOL::from(on);
            unsafe { DwmSetWindowAttribute(hwnd, DWMWA_CLOAK, (&raw const on).cast(), size_of_val(&on) as u32) }.ok();
        };
        // 見えていない窓には描いておけない。出してから、描き終わるまで隠しておく
        cloak(true);
        if !crate::pc::TRIAL {
            let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
        }
        self.prepare(s);
        self.draw(s);
        cloak(false);
    }

    /// 組み立てて、変わった所を描く。
    fn draw(&mut self, s: &mut State) {
        let clock = self.clock();
        let mut built = self.build(s, clock);
        // 中身が動いて、マウスの下のものが変わったかもしれない
        if self.aim() {
            built = self.build(s, clock);
        }
        let (items, above, video) = built;
        let scale = self.scale();
        let r = match &mut self.stage {
            Some(stage) => {
                let video = s.reel.as_ref().and_then(|r| Some((&r.player, video?)));
                stage.show(&self.fonts, items, above, video, scale)
            }
            // 最初の1枚は、GPU の用意を待たない。GPU が使えなくても、映像以外は動く
            None => {
                let items = [items, above].concat();
                if items == self.painted {
                    return;
                }
                let r = Brush::new().and_then(|b| b.paint(&self.fonts, &items, scale, self.hwnd, self.size));
                self.painted = items;
                r
            }
        };
        if let Err(e) = r {
            zanzo_pc::log("ui", &format!("drawing: {e:#}"));
            (self.stage, self.retry) = (None, clock + 0.3);
        }
    }
    fn build(&mut self, s: &mut State, clock: f64) -> (Vec<Item>, Vec<Item>, Option<Rect>) {
        let scale = self.scale();
        let mut ui = Ui::new(&self.fonts, &mut self.motion, clock);
        ui.hover = self.hover.as_deref();
        ui.focus = self.focus.as_deref();
        ui.pressed = self.held.as_ref().filter(|h| !h.right && (h.over || matches!(h.hit.does, Does::Drag(_)))).map(|h| &*h.hit.key);
        let tip = self.held.is_none() && clock - self.hovered >= PATIENCE;
        scene(s, &mut ui, tip);
        self.hits = ui.hits;
        access::update(self.hwnd, &self.hits, scale, self.focus.as_deref(), s.note.as_ref().map(|n| &*n.text));
        (ui.items, ui.above, ui.video)
    }

    /// 名前の入力欄を、状態に合わせて出し入れする。
    fn sync_field(&mut self, s: &mut State) {
        match (&s.naming, &self.field) {
            (Some(c), None) => match Field::open(self.hwnd, self.scale(), &c.info.name) {
                Ok(f) => self.field = Some(f),
                Err(e) => {
                    zanzo_pc::log("ui", &format!("name field: {e:#}"));
                    s.naming = None;
                }
            },
            (None, Some(_)) => self.field = None,
            _ => {}
        }
    }

    /// 届いた知らせを、全部受け取る。
    fn pump(&self) {
        let mut m = MSG::default();
        while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
            // 入力欄で決定・取り消しを押した。変換中の Enter は、別のキーとして届くので混ざらない
            if let (Some(f), WM_KEYDOWN) = (&self.field, m.message)
                && m.hwnd == f.edit
                && let Some(h) = match VIRTUAL_KEY(m.wParam.0 as u16) {
                    VK_RETURN | VK_TAB => Some(Happened::Named),
                    VK_ESCAPE => Some(Happened::Unnamed),
                    _ => None,
                }
            {
                tell(h);
                continue;
            }
            unsafe {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }

    fn open(&mut self, s: &mut State, r: RECT) {
        self.size = (r.right - r.left, r.bottom - r.top);
        unsafe { SetWindowPos(self.hwnd, Some(HWND_TOPMOST), r.left, r.top, self.size.0, self.size.1, SWP_NOACTIVATE) }.ok();
        (self.mouse, self.hover, self.held, self.focus, self.clicked) = (None, None, None, None, None);
        (self.stage, self.painted, self.retry) = (None, Vec::new(), 0.0);
        self.motion.forget();
        self.reveal(s);
    }

    fn hide(&mut self, s: &mut State) {
        s.naming = None;
        self.field = None;
        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        // 閉じている間は、GPU のメモリを使わない
        (self.stage, self.size) = (None, (0, 0));
        gpu::trim();
    }

    /// 1回分を進めて描き、次に動くまでの秒数を返す。0 なら、次の画面の更新まで。
    fn step(&mut self, s: &mut State) -> f64 {
        let clock = self.clock();
        let mut wait = crate::poll(s, clock);
        if self.size.0 == 0 {
            return wait;
        }
        self.prepare(s);
        self.sync_field(s);
        let moving = s.library.step(clock) | s.settings.step(clock);
        self.draw(s);
        // 描いて初めて、どの絵が見えているかが分かる
        work::covers(s);
        if moving || self.motion.moving {
            return 0.0;
        }
        let mut until = |at: f64| {
            if at > clock {
                wait = wait.min(at - clock);
            }
        };
        if self.stage.is_none() || s.reel.as_ref().is_some_and(|r| !r.player.is_current()) {
            until(self.retry);
        }
        if self.hover.is_some() {
            until(self.hovered + PATIENCE);
        }
        // 送る棒を消す
        if s.page != Page::Edit {
            until(s.library.moved.max(s.settings.moved) + 0.95);
        }
        wait
    }
}

/// 終わるように言われるまで動かす。
pub fn run(hwnd: HWND, mut s: State) -> Result<()> {
    let mut screen = Screen {
        hwnd,
        fonts: Fonts::new()?,
        stage: None,
        size: (0, 0),
        motion: Motion::default(),
        hits: Vec::new(),
        mouse: None,
        hover: None,
        hovered: 0.0,
        held: None,
        focus: None,
        field: None,
        clicked: None,
        began: Instant::now(),
        retry: 0.0,
        painted: Vec::new(),
    };
    loop {
        screen.pump();
        for h in HAPPENED.take() {
            // 閉じる前に行う。後にすると、打ちかけの名前などが消える
            if screen.size.0 > 0 {
                screen.handle(&mut s, h);
            }
        }
        work::collect(&mut s);
        for c in std::mem::take(&mut *COMMANDS.lock().unwrap_or_else(|e| e.into_inner())) {
            match c {
                Command::Open(r) => screen.open(&mut s, r),
                Command::Hide => screen.hide(&mut s),
                Command::Quit => return Ok(()),
            }
        }
        let wait = screen.step(&mut s);
        if HAPPENED.with_borrow(Vec::is_empty) {
            rest(wait);
        }
    }
}

/// 何か届くまで、長くても `wait` 秒待つ。
fn rest(wait: f64) {
    if wait <= 0.0 {
        let at = Instant::now();
        unsafe { DwmFlush() }.ok();
        // 待たずに返ってくる環境で、回り続けない
        if at.elapsed().as_millis() < 2 {
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
        return;
    }
    let ms = if wait.is_finite() { (wait * 1000.0).ceil() as u32 } else { u32::MAX };
    unsafe { MsgWaitForMultipleObjectsEx(None, ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
}
