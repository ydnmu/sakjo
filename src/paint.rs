use super::*;
const fn rgb(h: u32) -> u32 {
    (h & 255) << 16 | (h & 0xff00) | (h >> 16)
}
pub const WHITE: u32 = rgb(0xf5f5f5);
pub const PILL: u32 = rgb(0x1b1b1d);
const BG: u32 = rgb(0x121212);
const SIDE: u32 = BG;
const LINE: u32 = rgb(0x242426);
const MUTED: u32 = rgb(0xa2a2a8);
const DIM: u32 = rgb(0xc5c5ca);
const SEL: u32 = rgb(0x242528);

pub unsafe fn font(px: i32, weight: i32, symbol: bool) -> HFONT {
    CreateFontW(
        -px,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        1,
        0,
        0,
        4,
        0,
        wide(if symbol {
            "Segoe MDL2 Assets"
        } else {
            "Segoe UI Variable Text"
        })
        .as_ptr(),
    )
}
pub struct Surface {
    width: i32,
    height: i32,
    bitmap: HBITMAP,
    fonts: HashMap<(i32, i32), HFONT>,
    bits: *mut std::ffi::c_void,

    dpi: i32,
}
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            for f in self.fonts.values() {
                DeleteObject(*f);
            }
            DeleteObject(self.bitmap);
        }
    }
}
struct Canvas {
    dc: HDC,
    d: i32,
    fonts: HashMap<(i32, i32), HFONT>,
    hits: Vec<(RECT, Action)>,
    hover: Option<Action>,
}
impl Canvas {
    fn k(&self, n: i32) -> i32 {
        (n * self.d + 48) / 96
    }
    fn rect(&self, x: i32, y: i32, w: i32, h: i32) -> RECT {
        RECT {
            left: self.k(x),
            top: self.k(y),
            right: self.k(x + w),
            bottom: self.k(y + h),
        }
    }
    fn fill(&self, x: i32, y: i32, w: i32, h: i32, c: u32) {
        unsafe {
            let b = CreateSolidBrush(c);
            FillRect(self.dc, &self.rect(x, y, w, h), b);
            DeleteObject(b);
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, x: i32, y: i32, w: i32, h: i32, t: &str, sz: i32, weight: i32, c: u32) {
        self.label(x, y, w, h, t, sz, weight, c, 0)
    }
    #[allow(clippy::too_many_arguments)]
    fn label(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        t: &str,
        sz: i32,
        weight: i32,
        c: u32,
        align: u32,
    ) {
        if w < 2 {
            return;
        }
        unsafe {
            let px = self.k(sz);
            let f = *self
                .fonts
                .entry((px, weight))
                .or_insert_with(|| font(px, weight.max(400), weight == 0));
            let old = SelectObject(self.dc, f);
            SetTextColor(self.dc, c);
            DrawTextW(
                self.dc,
                wide(t).as_ptr(),
                -1,
                &mut self.rect(x, y, w, h),
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX | align,
            );
            SelectObject(self.dc, old);
        }
    }
    fn hit(&mut self, x: i32, y: i32, w: i32, h: i32, a: Action) {
        self.hits.push((
            RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            },
            a,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn round(&self, x: i32, y: i32, w: i32, h: i32, r: i32, bg: u32, border: u32, line: i32) {
        unsafe {
            use windows_sys::Win32::Graphics::GdiPlus::*;
            static TOKEN: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
            let token = TOKEN.get_or_init(|| {
                let mut t = 0;
                let cfg = GdiplusStartupInput {
                    GdiplusVersion: 1,
                    ..Default::default()
                };
                GdiplusStartup(&mut t, &cfg, null_mut());
                t
            });
            let (mut g, mut path, mut brush, mut pen) =
                (null_mut(), null_mut(), null_mut(), null_mut());
            if *token != 0 && GdipCreateFromHDC(self.dc, &mut g) == 0 {
                let weight = self.k(line).max(1) as f32;
                let left = self.k(x) as f32 + weight / 2.;
                let top = self.k(y) as f32 + weight / 2.;
                let d = self.k(r * 2) as f32 - weight;
                let right = self.k(x + w) as f32 - weight / 2. - d;
                let bottom = self.k(y + h) as f32 - weight / 2. - d;
                let mut done = false;
                if GdipCreatePath(FillModeWinding, &mut path) == 0
                    && GdipCreateSolidFill(rgb(bg) | 0xff000000, &mut brush) == 0
                    && GdipCreatePen1(rgb(border) | 0xff000000, weight, UnitPixel, &mut pen) == 0
                {
                    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
                    for (px, py, start) in [
                        (left, top, 180.),
                        (right, top, 270.),
                        (right, bottom, 0.),
                        (left, bottom, 90.),
                    ] {
                        GdipAddPathArc(path, px, py, d, d, start, 90.);
                    }
                    GdipClosePathFigure(path);
                    done =
                        GdipFillPath(g, brush.cast(), path) == 0 && GdipDrawPath(g, pen, path) == 0;
                }
                if !path.is_null() {
                    GdipDeletePath(path);
                }
                if !brush.is_null() {
                    GdipDeleteBrush(brush.cast());
                }
                if !pen.is_null() {
                    GdipDeletePen(pen);
                }
                GdipDeleteGraphics(g);
                if done {
                    return;
                }
            }
            let pen = CreatePen(PS_SOLID, self.k(line).max(1), border);
            let brush = CreateSolidBrush(bg);
            let op = SelectObject(self.dc, pen);
            let ob = SelectObject(self.dc, brush);
            RoundRect(
                self.dc,
                self.k(x),
                self.k(y),
                self.k(x + w),
                self.k(y + h),
                self.k(r * 2),
                self.k(r * 2),
            );
            SelectObject(self.dc, op);
            SelectObject(self.dc, ob);
            DeleteObject(pen);
            DeleteObject(brush);
        }
    }
    // Original outline icons share a 20-unit grid and round stroke terminals.
    fn menu_icon(&self, x: i32, y: i32, a: Action, color: u32) {
        use windows_sys::Win32::Graphics::GdiPlus::*;
        let strokes: &[&[u8]] = match a {
            Action::Page(0) => &[
                &[3, 3, 8, 3, 8, 8, 3, 8, 3, 3],
                &[12, 3, 17, 3, 17, 8, 12, 8, 12, 3],
                &[3, 12, 8, 12, 8, 17, 3, 17, 3, 12],
                &[12, 12, 17, 12, 17, 17, 12, 17, 12, 12],
            ],
            Action::Uninstall | Action::Leftover | Action::Page(1) => &[
                &[2, 5, 18, 5],
                &[7, 5, 7, 2, 13, 2, 13, 5],
                &[4, 5, 5, 17, 15, 17, 16, 5],
                &[8, 8, 8, 14],
                &[12, 8, 12, 14],
            ],
            Action::Force => &[&[4, 4, 16, 16], &[4, 16, 16, 4]],
            Action::Choose(_) => &[&[3, 10, 8, 15, 17, 5]],
            Action::Cache => &[
                &[2, 12, 12, 2, 18, 8, 8, 18, 2, 12],
                &[6, 8, 12, 14],
                &[8, 18, 18, 18],
            ],
            Action::Details => &[&[9, 9, 10, 9, 10, 14], &[10, 5, 10, 6]],
            Action::Open => &[&[2, 5, 2, 16, 18, 16, 18, 6, 10, 6, 8, 4, 2, 4, 2, 5]],
            Action::Measure | Action::Page(2) => &[
                &[2, 11, 5, 4, 15, 4, 18, 11, 18, 16, 2, 16, 2, 11, 18, 11],
                &[5, 13, 5, 14],
                &[8, 13, 8, 14],
            ],
            Action::Page(3) => &[&[2, 11, 6, 11, 9, 3, 12, 17, 15, 10, 18, 10]],
            Action::Page(4) => &[&[2, 3, 2, 8, 7, 8], &[10, 6, 10, 10, 13, 12]],
            Action::Page(5) => &[
                &[2, 6, 5, 6],
                &[9, 6, 18, 6],
                &[2, 14, 11, 14],
                &[15, 14, 18, 14],
            ],
            Action::Export => &[
                &[3, 12, 3, 17, 17, 17, 17, 12],
                &[10, 2, 10, 12],
                &[6, 6, 10, 2, 14, 6],
            ],
            _ => return,
        };
        // The menu background initializes GDI+ before its icons are drawn.
        unsafe {
            let (mut g, mut pen) = (null_mut(), null_mut());
            if GdipCreateFromHDC(self.dc, &mut g) != 0 {
                return;
            }
            let scale = self.d as f32 / 120.;
            if GdipCreatePen1(0xff000000 | rgb(color), 1.65 * scale, UnitPixel, &mut pen) == 0 {
                GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
                GdipSetPenLineCap197819(pen, LineCapRound, LineCapRound, DashCapRound);
                GdipSetPenLineJoin(pen, LineJoinRound);
                let px = |v: u8| self.k(x) as f32 + v as f32 * scale;
                let py = |v: u8| self.k(y) as f32 + v as f32 * scale;
                for path in strokes {
                    for pair in path.windows(4).step_by(2) {
                        GdipDrawLine(g, pen, px(pair[0]), py(pair[1]), px(pair[2]), py(pair[3]));
                    }
                }
                match a {
                    Action::Details => {
                        GdipDrawEllipse(g, pen, px(2), py(2), 16. * scale, 16. * scale);
                    }
                    Action::Page(4) => {
                        GdipDrawArc(g, pen, px(2), py(2), 16. * scale, 16. * scale, 198., 305.);
                    }
                    Action::Page(5) => {
                        for (i, j) in [(5, 4), (11, 12)] {
                            GdipDrawEllipse(g, pen, px(i), py(j), 4. * scale, 4. * scale);
                        }
                    }
                    _ => {}
                }
                GdipDeletePen(pen);
            }
            GdipDeleteGraphics(g);
        }
    }
    fn button(&mut self, x: i32, y: i32, w: i32, t: &str, a: Action) {
        let hover = self.hover == Some(a);
        self.round(
            x,
            y,
            w,
            30,
            8,
            if a == Action::Accept {
                if hover { DIM } else { WHITE }
            } else if hover {
                SEL
            } else {
                PILL
            },
            if a == Action::Accept {
                WHITE
            } else if hover {
                MUTED
            } else {
                rgb(0x404043)
            },
            1,
        );
        // Short labels are centred. Rows of the history read from the left.
        let align = if w < 200 { DT_CENTER } else { 0 };
        self.label(
            x + 11,
            y,
            w - 22,
            30,
            t,
            13,
            500,
            if a == Action::Accept { BG } else { WHITE },
            align,
        );
        self.hit(x, y, w, 30, a)
    }
}
pub fn hidden(a: &App) -> bool {
    (a.protected
        && !matches!(
            a.kind.as_str(),
            "Epic" | "Steam library" | "Scoop" | "Portable" | "WinGet"
        ))
        || removal::blocked(a) && !a.protected
        || a.kind == "MSIX"
            && (a.dir.to_lowercase().contains(r"\windows\")
                || a.name.starts_with("MicrosoftWindows.")
                || a.name.starts_with("Microsoft.UI.")
                || a.name.starts_with("Microsoft.VCLibs")
                || a.name.starts_with("Microsoft.NET.")
                || a.name
                    .split('_')
                    .next()
                    .is_some_and(|s| s.len() == 36 && s.matches('-').count() == 4))
}
pub unsafe fn material(h: HWND, enable: bool) -> bool {
    use windows_sys::Win32::UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        Controls::MARGINS,
    };
    let mut high = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    let mut enabled = 0;
    let allowed = enable
        && SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            high.cbSize,
            (&mut high as *mut HIGHCONTRASTW).cast(),
            0,
        ) != 0
        && high.dwFlags & HCF_HIGHCONTRASTON == 0
        && DwmIsCompositionEnabled(&mut enabled) >= 0
        && enabled != 0
        && winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
            .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
            .and_then(|k| k.get_value::<u32, _>("EnableTransparency"))
            .unwrap_or(1)
            != 0;
    let attr =
        |index: u32, v: i32| DwmSetWindowAttribute(h, index, (&v as *const i32).cast(), 4) >= 0;
    attr(DWMWA_USE_IMMERSIVE_DARK_MODE as u32, 1);
    attr(
        DWMWA_CAPTION_COLOR as u32,
        if allowed {
            rgb(0x252526) as i32
        } else {
            BG as i32
        },
    );
    attr(DWMWA_TEXT_COLOR as u32, rgb(0xe5e5e5) as i32);
    attr(DWMWA_WINDOW_CORNER_PREFERENCE as u32, DWMWCP_ROUND);
    attr(DWMWA_BORDER_COLOR as u32, rgb(0x383838) as i32);
    let ok = allowed
        && attr(DWMWA_SYSTEMBACKDROP_TYPE as u32, DWMSBT_TRANSIENTWINDOW)
        && DwmExtendFrameIntoClientArea(
            h,
            &MARGINS {
                cxLeftWidth: -1,
                cxRightWidth: -1,
                cyTopHeight: -1,
                cyBottomHeight: -1,
            },
        ) >= 0;
    if !ok {
        attr(35, rgb(0x121212) as i32);
        attr(DWMWA_SYSTEMBACKDROP_TYPE as u32, DWMSBT_NONE);
        DwmExtendFrameIntoClientArea(h, &MARGINS::default());
    }
    ok
}
const PAGES: [&str; 6] = [
    "Applications",
    "Leftovers",
    "Storage",
    "Installation tracker",
    "History",
    "Settings",
];
/// Menu label, command and availability.
pub type Entry = (std::borrow::Cow<'static, str>, Action, bool);
/// Distance of every edge, and where the first row starts.
const EDGE: i32 = 24;
pub const SEARCH_LEFT: i32 = EDGE + 38;
pub const SEARCH_RIGHT: i32 = EDGE + 202 + 34;
pub const SEARCH_HINT: &str = "Search applications";
const FIELD_EDGE: u32 = rgb(0x38383b);
const FIELD_HOVER: u32 = rgb(0x555559);
pub const ROWS: i32 = 92;
pub const PITCH: i32 = 42;
/// Highest transparency that keeps text readable, and one step of the slider.
pub const CLEAR: u8 = 80;
const STEP: u8 = 5;
/// Alpha and the share of the background to subtract, by brightness. The backdrop shows through
/// the background only. Brighter pixels, such as text, stay solid. Output is premultiplied.
fn veil(clear: u8) -> [(u32, u32); 256] {
    let a = 1. - f32::from(clear.min(CLEAR)) / 100.;
    std::array::from_fn(|m| {
        let f = ((m as f32 - 18.) / 136.).clamp(0., 1.).sqrt();
        (
            ((a + (1. - a) * f) * 255.).round() as u32,
            (18. * (1. - f) * (1. - a)).round() as u32,
        )
    })
}
fn blend(p: u32, table: &[(u32, u32); 256]) -> u32 {
    let c = [p >> 16 & 255, p >> 8 & 255, p & 255];
    let (alpha, less) = table[c[0].max(c[1]).max(c[2]) as usize];
    let [r, g, b] = c.map(|v| v.saturating_sub(less).min(alpha));
    alpha << 24 | r << 16 | g << 8 | b
}
#[test]
fn transparency() {
    let solid = veil(0);
    for p in [0x121212, 0x242528, 0xf5f5f5, 0x4090e0] {
        assert_eq!(blend(p, &solid), 0xff000000 | p);
    }
    for clear in (0..=CLEAR).step_by(STEP.into()) {
        let t = veil(clear);
        assert!(
            t.windows(2).all(|w| w[0].0 <= w[1].0),
            "brighter is never clearer"
        );
        let back = f32::from(100 - clear) * 2.55;
        assert!((t[0x12].0 as f32 - back).abs() <= 1.);
        assert!(t[0xf5].0 == 255, "text stays solid");
        for p in [0x121212, 0x202020, 0x808080, 0xff0000, 0x0000ff] {
            let v = blend(p, &t);
            assert!(
                [v >> 16 & 255, v >> 8 & 255, v & 255]
                    .iter()
                    .all(|c| *c <= v >> 24)
            );
        }
    }
}
impl Ui {
    pub fn entries(&self, kind: u8) -> Vec<Entry> {
        let page = |n: usize| (PAGES[n].into(), Action::Page(n), true);
        match kind {
            0 => {
                let mut v = vec![
                    page(0),
                    page(1),
                    page(2),
                    page(3),
                    page(4),
                    page(5),
                    ("Export inventory".into(), Action::Export, true),
                ];
                v.retain(|e| e.1 != Action::Page(self.page));
                v
            }
            1 => FILTERS
                .iter()
                .enumerate()
                .map(|(i, &t)| (t.into(), Action::Choose(i), true))
                .collect(),
            _ => {
                let Some(a) = self.current() else {
                    return vec![];
                };
                let (native, force, cache, open) =
                    self.options.get(&a.id).copied().unwrap_or_default();
                let idle = self.ready && !self.busy;
                let open = ("Open location".into(), Action::Open, open);
                let info = ("Properties".into(), Action::Details, idle);
                let size = ("Measure storage".into(), Action::Measure, idle);
                if self.page == 1 {
                    let ok = idle && a.kind == "Verified remnants";
                    let clean = ("Clean leftovers".into(), Action::Leftover, ok);
                    return vec![clean, open, info];
                }
                if self.selected.len() > 1 {
                    let t = format!("Uninstall {} applications", self.selected.len());
                    return vec![(t.into(), Action::Uninstall, idle), size];
                }
                // Positions never change, so nothing moves under the pointer while the
                // available actions are still being determined.
                vec![
                    ("Uninstall".into(), Action::Uninstall, idle && native),
                    ("Force uninstall".into(), Action::Force, idle && force),
                    ("Clean cache".into(), Action::Cache, idle && cache),
                    open,
                    info,
                    size,
                ]
            }
        }
    }
    fn icon_button(&self, c: &mut Canvas, x: i32, symbol: &str, a: Action, color: u32) {
        let over =
            self.hover == Some(a) || (a == Action::Menu && matches!(self.popup, Some((_, _, 0))));
        if over {
            c.round(x, 15, 34, 34, 8, PILL, FIELD_EDGE, 0)
        }
        c.label(
            x,
            14,
            34,
            36,
            symbol,
            15,
            0,
            if over { WHITE } else { color },
            DT_CENTER,
        );
        c.hit(x, 14, 34, 36, a);
    }
    unsafe fn header(&self, c: &mut Canvas, w: i32) {
        // One toolbar on every page. Text fields end where the buttons of the page begin.
        let working = self.busy && self.ready;
        self.icon_button(c, w - EDGE - 34, "\u{e712}", Action::Menu, DIM);
        if self.page < 3 {
            let color = if self.ready { DIM } else { rgb(0x5c5c5c) };
            self.icon_button(c, w - EDGE - 72, "\u{e72c}", Action::Refresh, color);
            self.filter_button(c, w - EDGE - 194);
        }
        if self.page == 0 {
            let width = w - 2 * EDGE - 202;
            let focus = GetFocus() == self.edit;
            let edge = if focus {
                rgb(0xa3a3a8)
            } else if matches!(self.hover, Some(Action::Search | Action::Clear)) {
                FIELD_HOVER
            } else {
                FIELD_EDGE
            };
            // A zero logical stroke maps to one physical pixel at every DPI.
            c.round(EDGE, 14, width, 36, 8, PILL, edge, 0);
            c.label(
                EDGE + 4,
                14,
                32,
                36,
                "\u{e721}",
                14,
                0,
                if focus { WHITE } else { DIM },
                DT_CENTER,
            );
            c.hit(EDGE, 14, width, 36, Action::Search);
            if self.query.is_empty() && IsWindowVisible(self.edit) == 0 {
                let t = if working { &self.status } else { SEARCH_HINT };
                c.text(SEARCH_LEFT, 14, width - 104, 36, t, 14, 400, MUTED);
                if !working {
                    let x = EDGE + width - 58;
                    c.round(x, 22, 48, 20, 5, PILL, FIELD_EDGE, 0);
                    c.label(x, 22, 48, 20, "Ctrl F", 11, 500, MUTED, DT_CENTER);
                }
            }
            if !self.query.is_empty() {
                let x = EDGE + width - 34;
                let over = self.hover == Some(Action::Clear);
                if over {
                    c.round(x + 4, 20, 24, 24, 6, FIELD_EDGE, FIELD_EDGE, 0);
                }
                c.label(
                    x,
                    14,
                    32,
                    36,
                    "\u{e711}",
                    10,
                    0,
                    if over { WHITE } else { DIM },
                    DT_CENTER,
                );
                c.hit(x, 14, 34, 36, Action::Clear)
            }
            return;
        }
        self.icon_button(c, EDGE, "\u{e72b}", Action::Page(0), WHITE);
        c.text(EDGE + 48, 14, 190, 36, PAGES[self.page], 18, 500, WHITE);
        let x = EDGE + 146;
        if working {
            c.text(x, 14, w - x - EDGE - 202, 36, &self.status, 13, 400, MUTED);
            return;
        }
        match self.page {
            1 => c.button(x, 17, 110, "Scan folders", Action::Scan),
            2 => {
                c.button(x, 17, 104, "Measure all", Action::Scan);
                if self.active {
                    c.button(x + 112, 17, 136, "Measure selected", Action::Measure)
                }
            }
            3 => c.button(EDGE + 234, 17, 118, "Save baseline", Action::Track),
            _ => (),
        }
    }
    fn filter_button(&self, c: &mut Canvas, x: i32) {
        let open = matches!(self.popup, Some((_, _, 1)));
        let over = self.hover == Some(Action::Filter) || open;
        c.round(
            x,
            14,
            114,
            36,
            8,
            if over { SEL } else { PILL },
            if over || self.filter != 0 {
                FIELD_HOVER
            } else {
                FIELD_EDGE
            },
            0,
        );
        c.text(x + 13, 14, 72, 36, FILTERS[self.filter], 14, 400, WHITE);
        c.label(
            x + 82,
            14,
            24,
            36,
            if open { "\u{e70e}" } else { "\u{e70d}" },
            10,
            0,
            DIM,
            DT_CENTER,
        );
        c.hit(x, 14, 114, 36, Action::Filter);
    }
    unsafe fn list(&mut self, c: &mut Canvas, w: i32, h: i32) {
        let bar = 52;
        let cols = [
            (0, 72, "Name"),
            (2, w * 49 / 100, "Version"),
            (3, w * 68 / 100, "On disk"),
            (4, w * 84 / 100, "Installed"),
        ];
        for (j, &(id, x, label)) in cols.iter().enumerate() {
            let end = cols.get(j + 1).map_or(w - EDGE, |v| v.1);
            c.text(x, bar, end - x, 39, label, 13, 500, MUTED);
            if self.sort == id {
                c.text(
                    x + if id == 0 { 40 } else { 55 },
                    bar,
                    18,
                    39,
                    if self.rev { "\u{e70d}" } else { "\u{e70e}" },
                    10,
                    0,
                    DIM,
                )
            }
            c.hit(x, bar, end - x, 39, Action::Sort(id))
        }
        let mut y = ROWS;
        c.fill(EDGE, y - 3, w - 2 * EDGE, 1, LINE);
        self.visible = ((h - y - 6) / PITCH).max(1) as usize;
        self.clamp();
        if self.rows.is_empty() {
            c.text(
                EDGE,
                y,
                w - 2 * EDGE,
                45,
                if !self.ready {
                    "Reading applications…"
                } else {
                    "No matches"
                },
                14,
                400,
                MUTED,
            )
        }
        let clip = SaveDC(c.dc);
        IntersectClipRect(c.dc, 0, c.k(ROWS), c.k(w), c.k(h));
        y -= self.motion.offset.round() as i32;
        for (j, &i) in self.rows.iter().skip(self.top).enumerate() {
            if y >= h {
                break;
            }
            let a = &self.apps[i];
            let act = Action::Row(j + self.top);
            let sel = self.active && self.selected.contains(&a.id);
            let over = self.hover == Some(act);
            let (bg, edge) = if sel {
                (SEL, rgb(0x424449 + u32::from(self.fade.min(5)) * 0x070707))
            } else if over {
                (
                    rgb(0x161616 + u32::from(self.hover_step) * 0x020202),
                    rgb(0x242426 + u32::from(self.hover_step) * 0x030303),
                )
            } else {
                (SIDE, LINE)
            };
            if sel || over {
                c.round(EDGE, y, w - 2 * EDGE, 40, 9, bg, edge, 1);
            } else {
                let next = self.rows.get(self.top + j + 1);
                if !self.active || !next.is_some_and(|&n| self.selected.contains(&self.apps[n].id))
                {
                    c.fill(72, y + 40, w - EDGE - 80, 1, LINE)
                }
            }
            if y + 40 > ROWS {
                c.hit(EDGE, y.max(ROWS), w - 2 * EDGE, y + 40 - y.max(ROWS), act);
            }
            if !self.icons.contains_key(&a.id) {
                self.icons.insert(a.id.clone(), 0);
                let _ = self.icons_tx.send(a.clone());
            }
            let icon = self.icons[&a.id];
            if icon != 0 {
                DrawIconEx(
                    c.dc,
                    c.k(37),
                    c.k(y + 9),
                    icon as HICON,
                    c.k(22),
                    c.k(22),
                    0,
                    null_mut(),
                    DI_NORMAL,
                );
            } else {
                c.text(
                    38,
                    y,
                    25,
                    40,
                    if a.kind == "MSIX" {
                        "\u{e7b8}"
                    } else {
                        "\u{e71d}"
                    },
                    18,
                    0,
                    DIM,
                )
            }
            if self.ready
                && (!a.dir.is_empty() || !a.icon.is_empty())
                && self.measured.insert(a.id.clone())
            {
                let _ = self.auto.send((self.generation, a.clone()));
            }
            let usage = match self.sizes.get(&a.id) {
                Some(Ok(u)) => format!(
                    "{}{}",
                    if u.skipped > 0 { "≥ " } else { "" },
                    size(u.allocated)
                ),
                _ => "—".into(),
            };
            let label = metadata::label(a);
            for (j, &(id, x, _)) in cols.iter().enumerate() {
                let end = cols.get(j + 1).map_or(w - EDGE, |v| v.1);
                let t = match id {
                    0 => label.as_ref(),
                    2 => &a.version,
                    3 => &usage,
                    _ => &a.date,
                };
                c.text(
                    x,
                    y,
                    end - x - 13,
                    40,
                    if t.is_empty() { "—" } else { t },
                    14,
                    if j == 0 { 500 } else { 400 },
                    if j == 0 { WHITE } else { DIM },
                )
            }
            if sel && self.focus == a.id && self.ready && self.asked.insert(a.id.clone()) {
                let _ = self
                    .probe
                    .send((self.generation, a.clone(), self.snapshot.clone()));
            }
            y += PITCH;
        }
        RestoreDC(c.dc, clip);
        if self.rows.len() > self.visible {
            let area = (h - ROWS - 8).max(28);
            let n = (area * self.visible as i32 / self.rows.len() as i32).max(28);
            let progress = (self.top as f64 + self.motion.offset / PITCH as f64)
                / (self.rows.len() - self.visible) as f64;
            let tint = if self.motion.idle() {
                rgb(0x505054)
            } else {
                rgb(0x838389)
            };
            c.round(
                w - 11,
                ROWS + ((area - n) as f64 * progress).round() as i32,
                4,
                n,
                2,
                tint,
                tint,
                1,
            );
        }
    }
    fn secondary(&mut self, c: &mut Canvas, w: i32, h: i32) {
        if self.page == 5 {
            let row = |c: &mut Canvas, i: i32, title: &str| {
                c.text(EDGE, 70 + i * PITCH, 270, 40, title, 14, 400, WHITE);
                c.fill(EDGE, 110 + i * PITCH, w - 2 * EDGE, 1, LINE);
                70 + i * PITCH
            };
            let x = 300;
            let top = row(c, 0, "Theme");
            for (on, left, width, label) in
                [(false, x, 76, "Dark"), (true, x + 82, 116, "Liquid Glass")]
            {
                let action = Action::Theme(on);
                if on == (self.clear > 0) {
                    c.round(left, top + 5, width, 30, 8, WHITE, WHITE, 1);
                    c.label(left, top + 5, width, 30, label, 13, 500, BG, DT_CENTER);
                } else {
                    c.button(left, top + 5, width, label, action);
                }
            }
            let y = row(c, 1, "Backdrop transparency");
            if self.clear == 0 {
                c.text(x, y, w - x - EDGE, 40, "Off", 13, 400, MUTED);
            } else {
                let cells = i32::from(CLEAR / STEP);
                let at = i32::from(self.clear / STEP) * 10;
                c.fill(x + 5, y + 19, cells * 10, 2, rgb(0x454545));
                c.fill(x + 5, y + 19, at, 2, DIM);
                c.round(x - 2 + at, y + 13, 14, 14, 7, WHITE, WHITE, 1);
                for i in 0..=cells {
                    c.hit(x + i * 10, y, 10, 40, Action::Level(i as u8 * STEP))
                }
                let note = if !self.glass {
                    "Unavailable in Windows".into()
                } else {
                    format!("{}%", self.clear)
                };
                c.text(x + 192, y, w - x - 192 - EDGE, 40, &note, 13, 400, DIM);
            }
            for (i, title, on, a) in [
                (2, "Show system components", self.protected, Action::Toggle),
                (3, "Quiet uninstall", self.quiet, Action::Quiet),
            ] {
                let y = row(c, i, title);
                let edge = if self.hover == Some(a) { WHITE } else { MUTED };
                c.round(x, y + 11, 34, 18, 9, if on { WHITE } else { BG }, edge, 1);
                let dot = if on { BG } else { MUTED };
                c.round(x + if on { 19 } else { 4 }, y + 15, 10, 10, 5, dot, dot, 1);
                c.hit(EDGE, y, x + 40 - EDGE, 40, a);
            }
            let y = row(c, 4, "Data folder");
            c.button(x, y + 5, 60, "Open", Action::Open);
            return;
        }
        self.visible = ((h - 76) / 40).max(1) as usize;
        self.clamp();
        let mid = self.split();
        // The first line of each section only marks where it starts.
        let items = if self.page == 3 {
            self.records.get(1..mid)
        } else {
            self.records.get(mid + 1..)
        }
        .unwrap_or_default();
        let offset = if self.page == 4 { self.held.len() } else { 0 };
        let clip = unsafe {
            let saved = SaveDC(c.dc);
            IntersectClipRect(c.dc, 0, c.k(70), c.k(w), c.k(h));
            saved
        };
        for (j, i) in (self.top..items.len() + offset)
            .take(self.visible + 2)
            .enumerate()
        {
            let y = 70 + 40 * j as i32 - self.motion.offset.round() as i32;
            if i < offset {
                c.button(
                    EDGE,
                    y + 4,
                    w - 2 * EDGE,
                    &match &self.held[i] {
                        Held::Group(_, s) | Held::Purge(_, s) => s.clone(),
                        Held::File(x) => format!("Restore    {}", x.path.display()),
                    },
                    Action::Undo(i),
                )
            } else {
                let t = &items[i - offset];
                c.text(EDGE, y, w - 2 * EDGE, 38, t, 14, 400, DIM);
                c.fill(EDGE, y + 39, w - 2 * EDGE, 1, LINE)
            }
        }
        unsafe {
            RestoreDC(c.dc, clip);
        }
        for (r, a) in &mut c.hits {
            if matches!(a, Action::Undo(_)) {
                r.top = r.top.max(70);
            }
        }
    }
    fn menu(&self, c: &mut Canvas, w: i32, h: i32) {
        let Some((mx, my, kind)) = self.popup.or(self.motion.closing) else {
            return;
        };
        let entries = self.entries(kind);
        if entries.is_empty() {
            return;
        }
        let width = match kind {
            1 => 114,
            2 if self.selected.len() > 1 => 214,
            2 => 171,
            _ => 184,
        };
        let split = match kind {
            0 => entries.len() - 1,
            2 if entries.len() == 6 => 3,
            _ => usize::MAX,
        };
        let height = entries.len() as i32 * 28 + 10 + if split < entries.len() { 7 } else { 0 };
        let x = match kind {
            0 => w - EDGE - width,
            1 => w - EDGE - 194,
            _ => mx.clamp(6, (w - width - 6).max(6)),
        };
        let alpha = self.motion.opacity;
        let y = my.min(h - height - 6).max(6) - ((1. - alpha) * 5.).round() as i32;
        let live = self.popup.is_some();
        if live {
            c.hit(0, 0, w, h, Action::Dismiss);
            c.hit(x, y, width, height, Action::Inert);
        }
        // Save just the popup footprint during transitions. The native backdrop
        // stays live and the application window itself remains fully opaque.
        let area = c.rect(x - 1, y - 1, width + 2, height + 2);
        let surface = self.surface.as_ref().unwrap();
        let stride = surface.width as usize;
        let start = area.left.max(0) as usize;
        let end = (area.right as usize).min(stride);
        let lines = area.top.max(0) as usize..(area.bottom as usize).min(surface.height as usize);
        let mut before = Vec::new();
        if alpha < 1. && start < end {
            before.reserve_exact((end - start) * lines.len());
            unsafe {
                GdiFlush();
                for row in lines.clone() {
                    before.extend_from_slice(std::slice::from_raw_parts(
                        surface.bits.cast::<u32>().add(row * stride + start),
                        end - start,
                    ));
                }
            }
        }
        c.round(x, y, width, height, 11, rgb(0x202022), rgb(0x49494c), 1);
        let mut yy = y + 5;
        for (j, (title, a, on)) in entries.into_iter().enumerate() {
            if j == split {
                c.fill(x + 11, yy + 3, width - 22, 1, rgb(0x38383b));
                yy += 7;
            }
            if live && on && self.hover == Some(a) {
                c.round(
                    x + 5,
                    yy,
                    width - 10,
                    28,
                    7,
                    rgb(0x363639),
                    rgb(0x363639),
                    1,
                );
            }
            let color = if on { WHITE } else { rgb(0x8a8a90) };
            if !matches!(a, Action::Choose(i) if i!=self.filter) {
                c.menu_icon(x + 11, yy + 6, a, if on { DIM } else { color });
            }
            c.text(x + 35, yy, width - 43, 28, &title, 13, 400, color);
            if live && on {
                c.hit(x + 5, yy, width - 10, 28, a);
            }
            yy += 28;
        }
        if !before.is_empty() {
            let mix = (alpha * 256.) as u32;
            let mut original = before.into_iter();
            unsafe {
                GdiFlush();
                for row in lines {
                    let pixels = std::slice::from_raw_parts_mut(
                        surface.bits.cast::<u32>().add(row * stride + start),
                        end - start,
                    );
                    for p in pixels {
                        let back = original.next().unwrap();
                        let channel = |mask: u32| {
                            (((*p & mask) * mix + (back & mask) * (256 - mix)) >> 8) & mask
                        };
                        *p = channel(0xff00ff) | channel(0xff00);
                    }
                }
            }
        }
    }
    pub unsafe fn paint(&mut self) {
        let mut ps = PAINTSTRUCT::default();
        let target = BeginPaint(self.h, &mut ps);
        let mut rc = RECT::default();
        GetClientRect(self.h, &mut rc);
        let (pw, ph) = (rc.right, rc.bottom);
        if pw <= 0 || ph <= 0 {
            EndPaint(self.h, &ps);
            return;
        }
        let dc = CreateCompatibleDC(target);
        if self
            .surface
            .as_ref()
            .is_none_or(|s| s.width != pw || s.height != ph || s.dpi != self.dpi)
        {
            let mut bits = null_mut();
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: pw,
                    biHeight: -ph,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            let bm = CreateDIBSection(target, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bm.is_null() {
                DeleteDC(dc);
                EndPaint(self.h, &ps);
                return;
            }
            self.surface = Some(Surface {
                width: pw,
                height: ph,
                bitmap: bm,
                fonts: HashMap::new(),
                dpi: self.dpi,
                bits,
            });
        }
        let surface = self.surface.as_mut().unwrap();
        let bits = surface.bits;
        let old = SelectObject(dc, surface.bitmap);
        SetBkMode(dc, TRANSPARENT as i32);
        let mut c = Canvas {
            dc,
            d: self.dpi,
            fonts: std::mem::take(&mut surface.fonts),
            hits: vec![],
            hover: self.hover,
        };
        let (w, h) = ((pw * 96 / self.dpi).max(1), (ph * 96 / self.dpi).max(1));
        c.fill(0, 0, w + 2, h + 2, BG);
        self.header(&mut c, w);
        if self.page < 3 {
            self.list(&mut c, w, h)
        } else {
            self.secondary(&mut c, w, h)
        }
        self.menu(&mut c, w, h);
        self.overlay(&mut c, w, h);
        GdiFlush();
        let pixels = std::slice::from_raw_parts_mut(bits.cast::<u32>(), pw as usize * ph as usize);
        if self.glass {
            let table = veil(self.clear);
            let base = blend(BG, &table);
            // Keep the toolbar controls and the native EDIT on the same
            // surface color even over a bright desktop.
            let toolbar = (c.k(51).min(ph) as usize) * pw as usize;
            let (head, body) = pixels.split_at_mut(toolbar);
            for p in head {
                *p = if *p & 0xffffff == rgb(PILL) {
                    0xff000000 | rgb(PILL)
                } else {
                    blend(*p, &table)
                };
            }
            for p in body {
                *p = if *p & 0xffffff == BG {
                    base
                } else {
                    blend(*p, &table)
                }
            }
        }
        BitBlt(target, 0, 0, pw, ph, dc, 0, 0, SRCCOPY);
        SelectObject(dc, old);

        DeleteDC(dc);
        EndPaint(self.h, &ps);
        self.hit = c.hits;
        self.surface.as_mut().unwrap().fonts = c.fonts;
        if self.first || (!self.listed && !self.apps.is_empty()) {
            let phase = if self.first && !self.apps.is_empty() {
                self.listed = true;
                "first paint with cached list"
            } else if self.first {
                "first paint"
            } else {
                self.listed = true;
                "first list"
            };
            self.first = false;
            if std::env::args().nth(1).as_deref() == Some("--profile") {
                let elapsed = self.start.elapsed();
                let glass = self.glass;
                thread::spawn(move || {
                    use std::io::Write;
                    if let Ok(mut f) = fs::OpenOptions::new()
                        .append(true)
                        .create(true)
                        .open("first-paint.txt")
                    {
                        let _ = writeln!(f, "glass={glass} {phase} {elapsed:?}");
                    }
                });
            }
        }
    }
}

impl Ui {
    fn overlay(&mut self, c: &mut Canvas, w: i32, h: i32) {
        let Some(r) = &mut self.review else { return };
        let width = 652.min(w - 42);
        let x = (w - width) / 2;
        let mut lines: Vec<(String, Option<usize>)> =
            r.body.iter().cloned().map(|s| (s, None)).collect();
        let mut enabled = r.work.is_some();
        if let Some(Work::Move(p)) = &r.work {
            enabled = !r.selected.is_empty() && (p.cache || r.selected.len() == p.files.len());
            if p.files.len() > 1 {
                lines.push((
                    if r.selected.len() == p.files.len() {
                        "☑  Clear selection"
                    } else {
                        "☐  Select all files"
                    }
                    .into(),
                    Some(usize::MAX),
                ))
            }
            let allocation = p
                .files
                .iter()
                .enumerate()
                .filter(|(i, _)| r.selected.contains(i))
                .map(|(_, item)| item.allocation)
                .sum();
            lines.push((
                format!(
                    "Selected   {}    ·    {} allocated    ·    0 B freed",
                    r.selected.len(),
                    size(allocation)
                ),
                None,
            ));
            for (i, file) in p.files.iter().enumerate() {
                let s = file.path.display().to_string();
                for (j, part) in s.chars().collect::<Vec<_>>().chunks(53).enumerate() {
                    let mark = if j > 0 {
                        "     "
                    } else if r.selected.contains(&i) {
                        "☑  "
                    } else {
                        "☐  "
                    };
                    lines.push((
                        format!("{mark}{}", part.iter().collect::<String>()),
                        Some(i),
                    ));
                }
            }
        }
        if let Some(Work::Clean(p, _)) = &r.work {
            enabled = !r.selected.is_empty();
            lines.extend(review::plan_lines(p, &r.selected))
        }
        let visible = ((h - 160) / 23).max(2) as usize;
        r.limit = lines.len().saturating_sub(visible);
        r.scroll = r.scroll.min(r.limit);
        let height = lines.len().min(visible) as i32 * 23 + 116;
        let y = (h - height) / 2;
        c.hit(0, 0, w, h, Action::Dismiss);
        c.round(
            x - 3,
            y - 2,
            width + 6,
            height + 7,
            16,
            rgb(0x131313),
            SIDE,
            1,
        );
        c.round(x, y, width, height, 13, rgb(0x1e1e20), rgb(0x49494c), 1);
        c.text(x + 23, y + 8, width - 40, 36, &r.title, 17, 600, WHITE);
        let top = y + 48;
        let end = top + 23 * visible as i32;
        let clip = unsafe {
            let saved = SaveDC(c.dc);
            IntersectClipRect(c.dc, c.k(x), c.k(top), c.k(x + width), c.k(end));
            saved
        };
        for (j, (s, check)) in lines.iter().skip(r.scroll).take(visible + 1).enumerate() {
            let yy = top + j as i32 * 23 - self.motion.review_offset.round() as i32;
            if yy >= end || yy + 23 <= top {
                continue;
            }
            if let Some(i) = check {
                let a = Action::Check(*i);
                c.hit(
                    x + 16,
                    yy.max(top),
                    width - 35,
                    (yy + 23).min(end) - yy.max(top),
                    a,
                );
                if c.hover == Some(a) {
                    c.fill(x + 16, yy, width - 35, 23, SEL)
                }
            }
            c.text(
                x + 23,
                yy,
                width - 48,
                23,
                s,
                13,
                400,
                if check.is_some() { WHITE } else { DIM },
            )
        }
        unsafe {
            RestoreDC(c.dc, clip);
        }
        if r.limit > 0 {
            let track = height - 115;
            let thumb = (track * visible as i32 / lines.len() as i32).max(10);
            c.fill(
                x + width - 10,
                top + ((track - thumb) as f64 * (r.scroll as f64 + self.motion.review_offset / 23.)
                    / r.limit as f64)
                    .round() as i32,
                3,
                thumb,
                MUTED,
            )
        }
        if enabled {
            let action = match &r.work {
                Some(Work::Native(_) | Work::Batch(_)) => "Uninstall",
                Some(Work::Move(_)) => "Quarantine",
                Some(Work::Clean(..)) => "Remove",
                Some(Work::Restore(_) | Work::Undo(_)) => "Restore",
                Some(Work::Purge(_)) => "Free space",
                _ => "Save",
            };
            c.button(
                x + width - 130,
                y + height - 48,
                110,
                action,
                Action::Accept,
            )
        }
        c.button(
            x + width - if enabled { 228 } else { 109 },
            y + height - 48,
            89,
            if r.work.is_some() { "Cancel" } else { "Close" },
            Action::Cancel,
        );
    }
}
