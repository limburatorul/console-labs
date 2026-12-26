//! Drawing: letters made by DirectWrite and kept, put together in a bitmap in memory and copied to the window with its
//! transparency, so the window's own blur shows behind the text. No Direct2D or Direct3D: what they load takes more
//! memory than the whole program.

use std::collections::HashMap;
use std::mem::ManuallyDrop;

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::Point;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{RenderableContent, Term, point_to_viewport};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Gdi::*;
use windows::core::{BOOL, Error, HSTRING, Result};

use crate::cmd;
use crate::config::Theme;
use crate::layout::Rect;

/// Title bar height and the width of one caption button, at 100% scale.
pub const BAR: f32 = 36.0;
pub const BUTTON: f32 = 46.0;
/// The width of the update button, which is there only when there is an update.
const UPDATE: f32 = 80.0;
const PAD: f32 = 8.0;
/// The height of the update's bar along the bottom, and the widths of its two buttons.
pub const STRIP: f32 = 44.0;
const INSTALL: f32 = 150.0;
const LATER: f32 = 70.0;

/// Where to look for a character the theme's font does not have, before asking every font on the PC.
// ponytail: one order for everyone, so Chinese shapes win for shared Han characters; follow the Windows language if a Japanese user minds
const FALLBACK: [&str; 8] = [
    "Segoe UI Emoji", "Segoe UI Symbol", "Cascadia Mono", "Microsoft YaHei", "Yu Gothic", "Malgun Gothic", "Segoe UI", "Nirmala UI",
];

/// What the title bar shows.
pub struct Bar<'a> {
    pub tabs: &'a [&'a str],
    pub active: usize,
    pub focused: bool,
    pub maximized: bool,
    /// What is under the mouse.
    pub hot: Option<Zone>,
    /// What the update button says, when there is one.
    pub update: Option<&'a str>,
    /// The bar along the bottom: what it says, what is new (or why not), and what its first button says.
    pub strip: Option<(&'a str, &'a str, &'a str)>,
}

/// A part of the title bar that does something. The tabs' numbers are their places in the row.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Zone {
    Tab(usize),
    Close(usize),
    New,
    Update,
    /// "Later", in the bar along the bottom.
    Later,
    /// 0 minimize, 1 maximize, 2 close.
    Button(usize),
}

/// How wide each tab is and how wide the squares with × and + are: tabs share the room there is, and leave some to
/// move the window by.
fn tab_sizes(width: i32, tabs: usize, update: bool, scale: f32) -> (i32, i32) {
    let px = |v: f32| (v * scale).round() as i32;
    let room = width - 3 * px(BUTTON) - px(BAR) - px(48.0) - if update { px(UPDATE) } else { 0 };
    ((room / tabs.max(1) as i32).clamp(1, px(200.0)), px(BAR))
}

/// The part of the title bar at a point; none for the empty rest, and below the bar.
pub fn zone((x, y): (i32, i32), width: i32, tabs: usize, update: bool, scale: f32) -> Option<Zone> {
    let px = |v: f32| (v * scale).round() as i32;
    if x < 0 || x >= width || y < 0 || y >= px(BAR) { return None }
    let from_right = (width - 1 - x) / px(BUTTON);
    if from_right < 3 { return Some(Zone::Button(2 - from_right as usize)) }
    if update && x >= width - 3 * px(BUTTON) - px(UPDATE) { return Some(Zone::Update) }
    let (tab, square) = tab_sizes(width, tabs, update, scale);
    let place = (x / tab) as usize;
    if place >= tabs { return (x < tab * tabs as i32 + square).then_some(Zone::New) }
    // a tab too narrow for its name has no ×: it would be hit by mistake
    Some(if tab >= 2 * square && x % tab >= tab - square { Zone::Close(place) } else { Zone::Tab(place) })
}

/// Where the two buttons of the bar along the bottom are: install, later.
fn strip_buttons((width, height): (i32, i32), scale: f32) -> [Rect; 2] {
    let px = |v: f32| (v * scale).round() as i32;
    let (top, bottom) = (height - px(STRIP) + px(7.0), height - px(7.0));
    let later = width - px(PAD);
    let install = later - px(LATER) - px(6.0);
    [(install - px(INSTALL), top, install, bottom), (later - px(LATER), top, later, bottom)]
}

/// The button of the bar along the bottom under a point.
pub fn strip_zone((x, y): (i32, i32), size: (i32, i32), scale: f32) -> Option<Zone> {
    let at = strip_buttons(size, scale).iter().position(|r| x >= r.0 && x < r.2 && y >= r.1 && y < r.3)?;
    Some([Zone::Update, Zone::Later][at])
}

pub struct Gfx {
    hwnd: HWND,
    canvas: Canvas,
    text: Text,
    pub scale: f32,
    /// The bar along the bottom is there: the panes end above it.
    pub strip: bool,
}

/// The bitmap a frame is drawn into: 32 bits a pixel, colours already multiplied by their alpha.
struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u32,
    w: i32,
    h: i32,
    /// Nothing is drawn outside: a pane too small for its text does not write over the next one.
    clip: Rect,
}

/// One colour of one letter: how much of each pixel it covers, placed from the pen on the baseline.
struct Layer {
    x: i32,
    y: i32,
    w: i32,
    mask: Box<[u8]>,
    /// Colour and opacity of its own, for emoji; the text's colour otherwise.
    color: Option<(Rgb, f32)>,
}

/// Everything that depends on the font.
struct Text {
    dw: IDWriteFactory2,
    fonts: IDWriteFontCollection,
    faces: [IDWriteFontFace; 4],
    title: IDWriteFontFace,
    icons: IDWriteFontFace,
    /// Letters already made, by face, cells taken and character.
    cells: HashMap<(usize, i32, char), Vec<Layer>>,
    /// The same for the title bar, with how far each moves the pen.
    bar: HashMap<char, (Vec<Layer>, f32)>,
    em: f32,
    ascent: i32,
    cell: (i32, i32),
}

impl Canvas {
    fn new(size: (u32, u32)) -> Result<Canvas> {
        let (w, h) = (size.0.max(1) as i32, size.1.max(1) as i32);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top row first
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) => {
                    SelectObject(dc, bitmap.into());
                    Ok(Canvas { dc, bitmap, bits: bits as *mut u32, w, h, clip: (0, 0, w, h) })
                }
                Err(e) => {
                    let _ = DeleteDC(dc);
                    Err(e)
                }
            }
        }
    }

    fn pixels(&mut self) -> &mut [u32] {
        // the bitmap is w x h pixels and lives as long as the canvas
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize) }
    }

    fn fill(&mut self, r: Rect, c: Rgb, alpha: f32) {
        let clip = self.clip;
        let (left, right) = (r.0.clamp(clip.0, clip.2), r.2.clamp(clip.0, clip.2));
        let (top, bottom) = (r.1.clamp(clip.1, clip.3), r.3.clamp(clip.1, clip.3));
        if left >= right { return }
        let (w, a) = (self.w, (alpha * 255.0).round() as u32);
        for y in top..bottom {
            let row = &mut self.pixels()[(y * w + left) as usize..(y * w + right) as usize];
            if a == 255 { row.fill(premultiply(c, 255)) } else { row.iter_mut().for_each(|p| *p = over(*p, c, a)) }
        }
    }

    /// Draws a letter with the pen at a place on the baseline.
    fn letter(&mut self, layers: &[Layer], x: i32, y: i32, color: Rgb, alpha: f32) {
        let (w, clip) = (self.w, self.clip);
        for layer in layers {
            let (c, a) = layer.color.map_or((color, alpha), |(c, own)| (c, own * alpha));
            let a = (a * 256.0) as u32;
            let left = x + layer.x;
            for (i, row) in layer.mask.chunks_exact(layer.w as usize).enumerate() {
                let y = y + layer.y + i as i32;
                if y < clip.1 || y >= clip.3 { continue }
                for (j, cover) in row.iter().enumerate() {
                    let x = left + j as i32;
                    if *cover == 0 || x < clip.0 || x >= clip.2 { continue }
                    let p = &mut self.pixels()[(y * w + x) as usize];
                    *p = over(*p, c, (*cover as u32 * a) >> 8);
                }
            }
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bitmap.into());
        }
    }
}

fn premultiply(c: Rgb, a: u32) -> u32 {
    let f = |v: u8| (v as u32 * a + 127) / 255;
    a << 24 | f(c.r) << 16 | f(c.g) << 8 | f(c.b)
}

/// A colour laid over a pixel, `a` of 255 opaque.
fn over(under: u32, c: Rgb, a: u32) -> u32 {
    let keep = 255 - a;
    let f = |shift: u32| ((((under >> shift) & 255) * keep + 127) / 255) << shift;
    premultiply(c, a) + (f(24) | f(16) | f(8) | f(0))
}

impl Gfx {
    pub fn new(hwnd: HWND, size: (u32, u32), scale: f32, theme: &Theme) -> Result<Gfx> {
        Ok(Gfx { hwnd, canvas: Canvas::new(size)?, text: Text::new(theme, scale)?, scale, strip: false })
    }

    pub fn resize(&mut self, size: (u32, u32)) -> Result<()> {
        self.canvas = Canvas::new(size)?;
        Ok(())
    }

    pub fn set_font(&mut self, theme: &Theme, scale: f32) -> Result<()> {
        self.text = Text::new(theme, scale)?;
        self.scale = scale;
        Ok(())
    }

    pub fn cell(&self) -> (i32, i32) {
        self.text.cell
    }

    pub fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    /// What a window this big has for its panes, under the title bar.
    pub fn area(&self, size: (u32, u32)) -> Rect {
        let bar = self.px(BAR);
        let under = if self.strip { self.px(STRIP) } else { 0 };
        (0, bar, size.0 as i32, (size.1 as i32 - under).max(bar))
    }

    /// Where the text of a pane starts: a pane under another keeps a little away from the line between them.
    fn origin(&self, pane: Rect) -> (i32, i32) {
        (pane.0 + self.px(PAD), pane.1 + if pane.1 > self.px(BAR) { self.px(PAD / 2.0) } else { 0 })
    }

    /// Columns and lines that fit in a pane.
    pub fn grid(&self, pane: Rect) -> (usize, usize) {
        let (x, y) = self.origin(pane);
        let (w, h) = (pane.2 - x - self.px(PAD), pane.3 - y - self.px(PAD));
        ((w / self.text.cell.0).clamp(2, 1000) as usize, (h / self.text.cell.1).clamp(1, 1000) as usize)
    }

    /// The cell under a pixel, and whether the pixel is in the cell's right half; outside is the nearest cell.
    pub fn cell_at(&self, pane: Rect, (x, y): (i32, i32), (cols, lines): (usize, usize)) -> (usize, usize, bool) {
        let (left, top) = self.origin(pane);
        let (x, y) = ((x - left).max(0), (y - top).max(0));
        let (col, row) = ((x / self.text.cell.0) as usize, (y / self.text.cell.1) as usize);
        let right = x % self.text.cell.0 * 2 >= self.text.cell.0 || col >= cols;
        (col.min(cols - 1), row.min(lines - 1), right)
    }

    /// Starts a frame in memory with the title bar; the panes and lines go on it, and `present` puts it in the window.
    pub fn frame(&mut self, theme: &Theme, bar: &Bar) {
        self.canvas.pixels().fill(premultiply(theme.background, (theme.opacity * 255.0).round() as u32));
        self.bar(theme, bar);
        if let Some(said) = bar.strip { self.strip(theme, said, bar.hot) }
    }

    fn strip(&mut self, theme: &Theme, (heading, notes, install): (&str, &str, &str), hot: Option<Zone>) {
        let (width, height) = (self.canvas.w, self.canvas.h);
        let top = height - self.px(STRIP);
        self.canvas.fill((0, top, width, height), theme.cursor, 0.14);
        let buttons = strip_buttons((width, height), self.scale);
        let (mid, end, left) = (top + self.px(STRIP) / 2, buttons[0].0 - self.px(12.0), self.px(12.0));
        self.label(heading, left, end, mid, theme, 1.0);
        let after = left + heading.chars().map(|c| self.text.bar_letter(c, self.scale).1).sum::<f32>() as i32 + self.px(14.0);
        if end - after > self.px(60.0) { self.label(notes, after, end, mid, theme, 0.65) }
        for (i, (rect, text)) in buttons.into_iter().zip([install, "Later"]).enumerate() {
            let lit = hot == Some([Zone::Update, Zone::Later][i]);
            self.canvas.fill(rect, theme.cursor, [0.4, 0.16][i] + if lit { 0.15 } else { 0.0 });
            let wide: f32 = text.chars().map(|c| self.text.bar_letter(c, self.scale).1).sum();
            self.label(text, (rect.0 + rect.2 - wide.ceil() as i32) / 2 - 1, rect.2, mid, theme, 1.0);
        }
    }

    /// A pane's text. `marked` puts a border around the one that gets the keys, when there are others.
    pub fn pane<T: EventListener>(&mut self, term: &Term<T>, pane: Rect, theme: &Theme, focused: bool, marked: bool) {
        let whole = self.canvas.clip;
        // a window can be smaller than its title bar
        let (right, bottom) = (pane.2.min(whole.2), pane.3.min(whole.3));
        self.canvas.clip = (pane.0.min(right), pane.1.min(bottom), right, bottom);
        self.cells(term, pane, theme, focused);
        if marked { self.border(pane, theme.cursor, if focused { 0.8 } else { 0.4 }) }
        self.canvas.clip = whole;
    }

    pub fn line(&mut self, line: Rect, theme: &Theme) {
        self.canvas.fill(line, theme.foreground, 0.2);
    }

    /// Just inside a rectangle.
    fn border(&mut self, r: Rect, color: Rgb, alpha: f32) {
        let line = self.px(1.0).max(1);
        self.canvas.fill((r.0, r.1, r.2, r.1 + line), color, alpha);
        self.canvas.fill((r.0, r.3 - line, r.2, r.3), color, alpha);
        self.canvas.fill((r.0, r.1 + line, r.0 + line, r.3 - line), color, alpha);
        self.canvas.fill((r.2 - line, r.1 + line, r.2, r.3 - line), color, alpha);
    }

    pub fn present(&self) -> Result<()> {
        unsafe {
            let window = GetDC(Some(self.hwnd));
            let done = BitBlt(window, 0, 0, self.canvas.w, self.canvas.h, Some(self.canvas.dc), 0, 0, SRCCOPY);
            ReleaseDC(Some(self.hwnd), window);
            let _ = GdiFlush(); // the copy is over before the next frame writes to the bitmap
            done
        }
    }

    fn bar(&mut self, theme: &Theme, bar: &Bar) {
        let (width, height, button) = (self.canvas.w, self.px(BAR), self.px(BUTTON));
        let alpha = if bar.focused { 1.0 } else { 0.6 };
        let (tab, square) = tab_sizes(width, bar.tabs.len(), bar.update.is_some(), self.scale);
        for (i, title) in bar.tabs.iter().enumerate() {
            let left = i as i32 * tab;
            let (active, hot) = (i == bar.active, matches!(bar.hot, Some(Zone::Tab(n) | Zone::Close(n)) if n == i));
            if active || hot { self.canvas.fill((left, 0, left + tab, height), theme.foreground, if active { 0.12 } else { 0.06 }) }
            if active { self.canvas.fill((left, 0, left + tab, self.px(2.0)), theme.cursor, alpha) }
            let closes = tab >= 2 * square;
            let end = left + tab - if closes { square } else { self.px(4.0) };
            self.label(title, left + self.px(if closes { 12.0 } else { 6.0 }), end, height / 2, theme, if active { alpha } else { alpha * 0.7 });
            if closes && (active || hot) {
                if bar.hot == Some(Zone::Close(i)) {
                    let gap = square / 5;
                    self.canvas.fill((left + tab - square + gap, gap, left + tab - gap, height - gap), theme.foreground, 0.15);
                }
                self.icon('\u{E8BB}', left + tab - square / 2, height / 2, theme.foreground, alpha);
            }
        }
        let plus = tab * bar.tabs.len() as i32;
        if bar.hot == Some(Zone::New) { self.canvas.fill((plus, 0, plus + square, height), theme.foreground, 0.12) }
        self.icon('\u{E710}', plus + square / 2, height / 2, theme.foreground, alpha);

        if let Some(text) = bar.update {
            let (left, right, gap) = (width - 3 * button - self.px(UPDATE), width - 3 * button, self.px(6.0));
            self.canvas.fill((left, gap, right - gap, height - gap), theme.cursor, if bar.hot == Some(Zone::Update) { 0.5 } else { 0.3 });
            self.label(text, left + self.px(10.0), right - gap, height / 2, theme, alpha);
        }

        let icons = ['\u{E921}', if bar.maximized { '\u{E923}' } else { '\u{E922}' }, '\u{E8BB}'];
        for (i, icon) in icons.into_iter().enumerate() {
            let left = width - (3 - i as i32) * button;
            let mut color = theme.foreground;
            if bar.hot == Some(Zone::Button(i)) {
                let r = (left, 0, left + button, height);
                if i == 2 {
                    self.canvas.fill(r, Rgb { r: 0xc4, g: 0x2b, b: 0x1c }, 1.0);
                    color = Rgb { r: 255, g: 255, b: 255 };
                } else {
                    self.canvas.fill(r, theme.foreground, 0.12);
                }
            }
            self.icon(icon, left + button / 2, height / 2, color, alpha);
        }
    }

    /// An icon centred on a point.
    fn icon(&mut self, icon: char, x: i32, y: i32, color: Rgb, alpha: f32) {
        let (layers, advance) = self.text.bar_letter(icon, self.scale);
        let half = (*advance / 2.0).round() as i32; // icons are as tall as they are wide
        self.canvas.letter(layers, x - half, y + half, color, alpha);
    }

    /// A tab's name, cut with "…" where it does not fit.
    fn label(&mut self, name: &str, left: i32, end: i32, mid: i32, theme: &Theme, alpha: f32) {
        let name: Vec<char> = name.chars().filter(|c| !c.is_control()).collect();
        let mut width = |c: &char| self.text.bar_letter(*c, self.scale).1;
        let (room, dots) = ((end - left) as f32, width(&'…'));
        let (mut used, mut fits, mut whole) = (0.0, 0, true);
        for (i, c) in name.iter().enumerate() {
            used += width(c);
            if used + dots <= room { fits = i + 1 }
            if used > room { whole = false; break }
        }
        let shown = if whole { &name[..] } else { &name[..fits] };
        let mut pen = left as f32;
        for c in shown.iter().chain((!whole).then_some(&'…')) {
            let (layers, advance) = self.text.bar_letter(*c, self.scale);
            self.canvas.letter(layers, pen.round() as i32, mid + (4.5 * self.scale) as i32, theme.foreground, alpha);
            pen += *advance;
        }
    }

    fn cells<T: EventListener>(&mut self, term: &Term<T>, pane: Rect, theme: &Theme, focused: bool) {
        let RenderableContent { display_iter, selection, cursor, display_offset, colors, .. } = term.renderable_content();
        let block = focused && cursor.shape == CursorShape::Block;
        let line = self.px(1.0).max(1);
        let typed = cmd::colors(term);
        let ((cw, ch), ascent) = (self.text.cell, self.text.ascent);
        let (left, top) = self.origin(pane);
        let rect = |col: usize, row: usize, width: i32| {
            let (x, y) = (left + col as i32 * cw, top + row as i32 * ch);
            (x, y, x + width * cw, y + ch)
        };
        for item in display_iter {
            let (cell, flags) = (item.cell, item.cell.flags);
            if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) { continue }
            let Some(Point { line: row, column }) = point_to_viewport(display_offset, item.point) else { continue };
            let width = if flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };

            let mut fg = typed.get(&item.point).map_or_else(|| resolve(cell.fg, flags, theme, colors), |i| indexed(*i, theme, colors));
            let mut bg = (cell.bg != Color::Named(NamedColor::Background)).then(|| resolve(cell.bg, Flags::empty(), theme, colors));
            if flags.contains(Flags::INVERSE) {
                (fg, bg) = (bg.unwrap_or(theme.background), Some(fg));
            }
            if selection.is_some_and(|s| s.contains(item.point)) { bg = Some(theme.selection) }
            if block && item.point == cursor.point { (fg, bg) = (theme.background, Some(theme.cursor)) }

            let r = rect(column.0, row, width);
            if let Some(bg) = bg { self.canvas.fill(r, bg, 1.0) }
            if flags.contains(Flags::HIDDEN) { continue }
            if flags.intersects(Flags::ALL_UNDERLINES) { self.canvas.fill((r.0, r.1 + ascent + line, r.2, r.1 + ascent + 2 * line), fg, 1.0) }
            if flags.contains(Flags::STRIKEOUT) {
                let y = r.1 + ascent * 2 / 3;
                self.canvas.fill((r.0, y, r.2, y + line), fg, 1.0);
            }
            if cell.c == ' ' || cell.c == '\t' { continue }
            let face = flags.contains(Flags::BOLD) as usize + 2 * flags.contains(Flags::ITALIC) as usize;
            // accents come after their letter, and go on top of it
            // ponytail: no shaping, so emoji joined from several (families) show only their parts; DirectWrite's text analyzer does it
            for c in std::iter::once(&cell.c).chain(cell.zerowidth().into_iter().flatten()) {
                let layers = self.text.cell_letter(face, width, *c);
                self.canvas.letter(layers, r.0, r.1 + ascent, fg, 1.0);
            }
        }

        let Some(at) = point_to_viewport(display_offset, cursor.point).filter(|p| p.line < term.screen_lines()) else { return };
        let r = rect(at.column.0, at.line, 1);
        let mut bar = |r| self.canvas.fill(r, theme.cursor, 1.0);
        match cursor.shape {
            CursorShape::Hidden => {}
            CursorShape::Block if focused => {}
            CursorShape::Beam if focused => bar((r.0, r.1, r.0 + 2 * line, r.3)),
            CursorShape::Underline if focused => bar((r.0, r.3 - 2 * line, r.2, r.3)),
            _ => self.border(r, theme.cursor, 1.0),
        }
    }
}

impl Text {
    fn new(theme: &Theme, scale: f32) -> Result<Text> {
        unsafe {
            let dw: IDWriteFactory2 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut fonts = None;
            dw.GetSystemFontCollection(&mut fonts, false)?;
            let fonts = fonts.ok_or_else(Error::empty)?;
            // Consolas ships with every Windows, for a theme that names a font this PC does not have
            let family = family(&fonts, &theme.font).or_else(|| family(&fonts, "Consolas")).ok_or_else(Error::empty)?;
            let face = |bold: bool, italic: bool| -> Result<IDWriteFontFace> {
                let weight = if bold { DWRITE_FONT_WEIGHT_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
                let style = if italic { DWRITE_FONT_STYLE_ITALIC } else { DWRITE_FONT_STYLE_NORMAL };
                family.GetFirstMatchingFont(weight, DWRITE_FONT_STRETCH_NORMAL, style)?.CreateFontFace()
            };
            let faces = [face(false, false)?, face(true, false)?, face(false, true)?, face(true, true)?];
            let named = |name: &str| -> Option<IDWriteFontFace> {
                let normal = (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL);
                self::family(&fonts, name)?.GetFirstMatchingFont(normal.0, normal.1, normal.2).ok()?.CreateFontFace().ok()
            };
            let title = named("Segoe UI").unwrap_or_else(|| faces[0].clone());
            let icons = named("Segoe Fluent Icons").or_else(|| named("Segoe MDL2 Assets")).unwrap_or_else(|| faces[0].clone());

            let em = theme.font_size * 96.0 / 72.0 * scale;
            let mut m = DWRITE_FONT_METRICS::default();
            faces[0].GetMetrics(&mut m);
            let unit = em / m.designUnitsPerEm.max(1) as f32;
            let ascent = (m.ascent as f32 * unit).round();
            // whole pixels, so neighbouring cells meet with no seam
            let cell = (
                (advance(&faces[0], glyph_id(&faces[0], '0'), em).round() as i32).max(1),
                ((ascent + (m.descent as f32 + m.lineGap.max(0) as f32) * unit).ceil() as i32).max(1),
            );
            Ok(Text { dw, fonts, faces, title, icons, cells: HashMap::new(), bar: HashMap::new(), em, ascent: ascent as i32, cell })
        }
    }

    fn cell_letter(&mut self, face: usize, width: i32, c: char) -> &[Layer] {
        if !self.cells.contains_key(&(face, width, c)) {
            let own = &self.faces[face];
            let layers = match (glyph_id(own, c), self.other_font(c)) {
                (0, Some(font)) => {
                    // made smaller where it would not fit its cells, and centred in them
                    let (id, room) = (glyph_id(&font, c), (width * self.cell.0) as f32);
                    let natural = advance(&font, id, self.em);
                    let em = if natural > room { self.em * room / natural } else { self.em };
                    let mut layers = rasterize(&self.dw, &font, id, em);
                    let shift = ((room - natural.min(room)) / 2.0) as i32;
                    layers.iter_mut().for_each(|l| l.x += shift);
                    layers
                }
                (id, _) => rasterize(&self.dw, own, id, self.em),
            };
            self.cells.insert((face, width, c), layers);
        }
        &self.cells[&(face, width, c)]
    }

    fn bar_letter(&mut self, c: char, scale: f32) -> &(Vec<Layer>, f32) {
        if !self.bar.contains_key(&c) {
            let icon = ('\u{E000}'..'\u{F900}').contains(&c);
            let (font, em) = if icon { (self.icons.clone(), 10.0 * scale) } else { (self.title.clone(), 12.0 * scale) };
            let font = if glyph_id(&font, c) == 0 { self.other_font(c).unwrap_or(font) } else { font };
            let id = glyph_id(&font, c);
            self.bar.insert(c, (rasterize(&self.dw, &font, id, em), advance(&font, id, em)));
        }
        &self.bar[&c]
    }

    /// A font on this PC that has the character, when the theme's own does not.
    fn other_font(&self, c: char) -> Option<IDWriteFontFace> {
        if glyph_id(&self.faces[0], c) != 0 { return None }
        let has = |family: IDWriteFontFamily| unsafe {
            let font = family.GetFirstMatchingFont(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL).ok()?;
            if font.HasCharacter(c as u32).ok()?.as_bool() { font.CreateFontFace().ok() } else { None }
        };
        let known = FALLBACK.iter().filter_map(|name| family(&self.fonts, name));
        let all = (0..unsafe { self.fonts.GetFontFamilyCount() }).filter_map(|i| unsafe { self.fonts.GetFontFamily(i) }.ok());
        known.chain(all).find_map(has)
    }
}

fn family(fonts: &IDWriteFontCollection, name: &str) -> Option<IDWriteFontFamily> {
    let (mut index, mut exists) = (0, BOOL(0));
    unsafe {
        fonts.FindFamilyName(&HSTRING::from(name), &mut index, &mut exists).ok()?;
        if exists.as_bool() { fonts.GetFontFamily(index).ok() } else { None }
    }
}

/// The font's glyph for a character, 0 when it has none.
fn glyph_id(face: &IDWriteFontFace, c: char) -> u16 {
    let mut id = 0;
    unsafe { face.GetGlyphIndices(&(c as u32), 1, &mut id) }.map_or(0, |_| id)
}

fn advance(face: &IDWriteFontFace, id: u16, em: f32) -> f32 {
    let (mut m, mut g) = (DWRITE_FONT_METRICS::default(), DWRITE_GLYPH_METRICS::default());
    unsafe {
        face.GetMetrics(&mut m);
        if face.GetDesignGlyphMetrics(&id, 1, &mut g, false).is_err() { return 0.0 }
    }
    g.advanceWidth as f32 * em / m.designUnitsPerEm.max(1) as f32
}

/// The pixels of a letter: one layer, or one for each colour of an emoji. Nothing for a glyph that cannot be drawn.
fn rasterize(dw: &IDWriteFactory2, face: &IDWriteFontFace, id: u16, em: f32) -> Vec<Layer> {
    let no_advance = 0.0;
    let mut run = DWRITE_GLYPH_RUN {
        fontFace: ManuallyDrop::new(Some(face.clone())),
        fontEmSize: em,
        glyphCount: 1,
        glyphIndices: &id,
        glyphAdvances: &no_advance,
        ..Default::default()
    };
    let mut layers = Vec::new();
    unsafe {
        match dw.TranslateColorGlyphRun(0.0, 0.0, &run, None, DWRITE_MEASURING_MODE_NATURAL, None, 0) {
            Ok(colors) => while colors.MoveNext().is_ok_and(|more| more.as_bool()) {
                let Ok(part) = colors.GetCurrentRun() else { break };
                let (part, byte) = (&*part, |v: f32| (v * 255.0).round() as u8);
                let c = part.runColor;
                let color = (part.paletteIndex != 0xffff).then(|| (Rgb { r: byte(c.r), g: byte(c.g), b: byte(c.b) }, c.a));
                layers.extend(coverage(dw, &part.glyphRun, color));
            },
            // most fonts have no colours
            Err(_) => layers.extend(coverage(dw, &run, None)),
        }
        ManuallyDrop::drop(&mut run.fontFace);
    }
    layers
}

fn coverage(dw: &IDWriteFactory2, run: &DWRITE_GLYPH_RUN, color: Option<(Rgb, f32)>) -> Option<Layer> {
    unsafe {
        let analysis = dw.CreateGlyphRunAnalysis(
            run, None, DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, DWRITE_MEASURING_MODE_NATURAL,
            DWRITE_GRID_FIT_MODE_DEFAULT, DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE, 0.0, 0.0,
        ).ok()?;
        let r = analysis.GetAlphaTextureBounds(DWRITE_TEXTURE_ALIASED_1x1).ok()?;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w <= 0 || h <= 0 { return None }
        let mut mask = vec![0u8; (w * h) as usize];
        analysis.CreateAlphaTexture(DWRITE_TEXTURE_ALIASED_1x1, &r, &mut mask).ok()?;
        Some(Layer { x: r.left, y: r.top, w, mask: mask.into(), color })
    }
}

fn resolve(color: Color, flags: Flags, theme: &Theme, set: &Colors) -> Rgb {
    let rgb = match color {
        Color::Spec(rgb) => rgb,
        Color::Indexed(i) => indexed(i as usize, theme, set),
        // bold text in one of the eight colours is drawn in the bright one, as consoles always did
        Color::Named(n) if (n as usize) < 8 && flags.contains(Flags::BOLD) => indexed(n as usize + 8, theme, set),
        Color::Named(n) => indexed(n as usize, theme, set),
    };
    if flags.contains(Flags::DIM) { dim(rgb) } else { rgb }
}

fn dim(c: Rgb) -> Rgb {
    let f = |v: u8| (v as u16 * 2 / 3) as u8;
    Rgb { r: f(c.r), g: f(c.g), b: f(c.b) }
}

/// A colour by its number: 0-15 the theme's, 16-231 the colour cube, 232-255 greys, then the engine's named ones.
/// A program can set any of them.
pub fn indexed(i: usize, theme: &Theme, set: &Colors) -> Rgb {
    if let Some(rgb) = set[i] { return rgb }
    match i {
        0..=15 => theme.ansi[i],
        16..=231 => {
            let level = |n: usize| if n == 0 { 0 } else { (55 + n * 40) as u8 };
            let n = i - 16;
            Rgb { r: level(n / 36), g: level(n / 6 % 6), b: level(n % 6) }
        }
        232..=255 => { let v = (8 + (i - 232) * 10) as u8; Rgb { r: v, g: v, b: v } }
        _ if i == NamedColor::Background as usize => theme.background,
        _ if i == NamedColor::Cursor as usize => theme.cursor,
        _ if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) => dim(theme.ansi[i - NamedColor::DimBlack as usize]),
        _ if i == NamedColor::DimForeground as usize => dim(theme.foreground),
        _ => theme.foreground,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zones() {
        let at = |x, tabs| zone((x, 10), 1000, tabs, false, 1.0);
        assert_eq!([at(954, 2), at(953, 2), at(907, 2)], [2, 1, 0].map(|i| Some(Zone::Button(i))));
        assert_eq!([at(0, 2), at(163, 2), at(164, 2), at(199, 2), at(200, 2)], [Zone::Tab(0), Zone::Tab(0), Zone::Close(0), Zone::Close(0), Zone::Tab(1)].map(Some));
        assert_eq!([at(400, 2), at(435, 2), at(436, 2)], [Some(Zone::New), Some(Zone::New), None]);
        assert_eq!([zone((5, 36), 1000, 2, false, 1.0), zone((-1, 5), 1000, 2, false, 1.0)], [None, None]);
        // crowded: no × to hit by mistake, + still there, and a place left to move the window by
        for tabs in 1..60 {
            let all: Vec<_> = (0..1000).map(|x| at(x, tabs)).collect();
            assert!(all.contains(&Some(Zone::New)) && all.contains(&Some(Zone::Tab(tabs - 1))) && all.contains(&None), "{tabs}");
        }
        assert!(!(0..1000).any(|x| matches!(at(x, 20), Some(Zone::Close(_)))));
        // the update button is between the room to move the window by and the caption buttons
        let with = |x| zone((x, 10), 1000, 9, true, 1.0);
        assert_eq!([with(861), with(782), with(862)], [Some(Zone::Update), Some(Zone::Update), Some(Zone::Button(0))]);
        assert!(with(781).is_none() && (0..1000).any(|x| with(x) == Some(Zone::New)));
        zone((5, 5), 1, 3, true, 1.0); // a window with no room at all
    }

    #[test]
    fn the_bar_at_the_bottom_has_two_buttons() {
        let at = |x, y| strip_zone((x, y), (1000, 600), 1.0);
        assert_eq!([at(800, 578), at(950, 578)], [Some(Zone::Update), Some(Zone::Later)]);
        assert_eq!([at(100, 578), at(800, 540), at(999, 578)], [None, None, None]);
    }

    /// `CONSOLELABS_SHOTS=<folder> cargo test shots -- --ignored`: the window with its bar, drawn to files; nothing
    /// is shown.
    #[test]
    #[ignore = "for pictures"]
    fn shots_of_the_bar() {
        use windows::Win32::UI::WindowsAndMessaging::*;
        use windows::core::w;
        let folder = std::path::PathBuf::from(std::env::var("CONSOLELABS_SHOTS").unwrap());
        for (name, theme) in [("dark", Theme::parse("opacity = 100")), ("light", Theme::parse("opacity = 100\nbackground = #ffffff\nforeground = #1f2328\ncursor = #0969da"))] {
            let hwnd = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), w!("Static"), None, WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None) }.unwrap();
            let (width, height) = (1280, 420);
            let mut gfx = Gfx::new(hwnd, (width, height), 1.5, &theme).unwrap();
            gfx.strip = true;
            for (what, strip, update) in [
                ("bar", Some(("Version 1.0.4 is ready", "Links open with Ctrl and a click.", "Install and restart")), None),
                ("bar-not-installed", Some(("Update not installed", "The installer stopped (code 2).", "Install and restart")), None),
                ("bar-later", None, Some("Update")),
            ] {
                gfx.frame(&theme, &Bar { tabs: &["PowerShell"], active: 0, focused: true, maximized: false, hot: None, update, strip });
                let pixels = gfx.canvas.pixels();
                let mut file = b"BM".to_vec();
                file.extend((54 + pixels.len() as u32 * 4).to_le_bytes());
                for part in [0, 54, 40, width, (-(height as i32)) as u32, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] { file.extend(part.to_le_bytes()) }
                file.extend(pixels.iter().flat_map(|p| p.to_le_bytes()));
                std::fs::write(folder.join(format!("{what}-{name}.bmp")), file).unwrap();
            }
            let _ = unsafe { DestroyWindow(hwnd) };
        }
    }

    #[test]
    fn blending() {
        let (white, red) = (Rgb { r: 255, g: 255, b: 255 }, Rgb { r: 255, g: 0, b: 0 });
        assert_eq!(over(0x99080a0e, white, 255), 0xffffffff);
        assert_eq!(over(0x99080a0e, white, 0), 0x99080a0e);
        assert_eq!(over(0, red, 128), 0x80800000);
        // no channel may pass its alpha, or carry into the next one
        for a in 0..=255 {
            for under in [0u32, 0xffffffff, 0x99999999, 0x01010101] {
                let p = over(under, white, a);
                assert!((p & 255) <= p >> 24 && (p >> 16 & 255) <= p >> 24, "{under:x} {a}: {p:x}");
            }
        }
    }
}
