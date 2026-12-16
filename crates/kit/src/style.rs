//! Olo's look: colours from the palette, and the BeOS drawing
//! primitives (lines, frames, bevels, wells, gradients, labels), each on
//! whole device pixels at any scale: a line
//! is one device pixel at 1× and 1.5× and two at 2× (`line_pixels`), and
//! every edge is rounded onto the device grid, so nothing is smeared
//! across two pixels at 1.5×. Painting functions take the [`Painter`] a
//! drawing is handed (`canvas`, a control's paint).

use olo_interface::{Bounds, Font, FontWeight, Hsla, Painter, PathBuilder, Pixels, Point, SharedString, TextRun, fill, linear_color_stop, linear_gradient, point, px, size};
use olo_theme::{Palette, Rgba};

/// Olo's text sizes, in points: plain (labels, controls), small, and the
/// monospaced face's.
pub const PLAIN_SIZE: f32 = 12.0;
pub const SMALL_SIZE: f32 = 10.5;
/// A full-screen view's title (the palm trainer's step) and its lead
/// text under it.
pub const TITLE_SIZE: f32 = 24.0;
pub const LEAD_SIZE: f32 = 15.0;
/// Secondary text a point under the plain size: a row's subtitle and
/// kind, a chip, a caption.
pub const DETAIL_SIZE: f32 = PLAIN_SIZE - 1.0;
pub const MONO_SIZE: f32 = 12.0;

/// Olo's faces.
pub const UI_FONT: &str = "Noto Sans";
pub const MONO_FONT: &str = "Noto Sans Mono";

/// The line height of wrapped text, as a fraction of the font size
/// (Noto Sans's ascent and descent: 1362 of its 1000 units).
pub const LINE_HEIGHT: f32 = 1.362;

/// Cap height as a fraction of the font size (Noto Sans's: 714 of its
/// 1000 units).
pub const CAP_HEIGHT: f32 = 0.714;

/// Noto Sans's ascent as a fraction of the font size (1069 of its 1000
/// units; its descent, 293, makes [`LINE_HEIGHT`]).
pub const ASCENT: f32 = 1.069;

/// How far below a wrapped paragraph's top the capitals of its first
/// line are centred, at `size` points: its baseline is an ascent down
/// (its line height is the font's ascent and descent), the capitals'
/// middle half a cap height above. For setting something level with a
/// title that may wrap (`widgets::Tag::beside_paragraph`).
pub fn paragraph_caps_middle(size: f32) -> f32 {
    size * (ASCENT - CAP_HEIGHT / 2.0)
}

/// The row a line of text `size` points tall sits in: its line height,
/// up to the 2-point grid (`metrics`).
pub fn line_row(size: f32) -> f32 {
    (size * LINE_HEIGHT / 2.0).ceil() * 2.0
}

/// A palette colour.
pub fn c(rgba: Rgba) -> Hsla {
    olo_interface::Rgba { r: f32::from(rgba[0]) / 255.0, g: f32::from(rgba[1]) / 255.0, b: f32::from(rgba[2]) / 255.0, a: f32::from(rgba[3]) / 255.0 }.into()
}

/// `rgba` darkened (tint above 1) or lightened (below) the BeOS way.
pub fn tint(rgba: Rgba, tint: f32) -> Hsla {
    c(olo_theme::tint(rgba, tint))
}

/// `rgba` shaded for the palette's mode (darker in light mode, lighter
/// in dark), as the kit's `shade`.
pub fn shade(palette: &Palette, rgba: Rgba, tint: f32) -> Hsla {
    c(palette.shade(rgba, tint))
}

/// Text that can't be used now.
/// A text selection drawn behind its text (a text field's, a text
/// preview's): the kit's highlight, see-through, fainter where the
/// keyboard isn't.
pub fn selection_behind(p: &Palette, focused: bool) -> Hsla {
    let dark = p.mode == olo_theme::ThemeMode::Dark;
    c(p.control_highlight).opacity(if !focused {
        0.3
    } else if dark {
        0.75
    } else {
        0.55
    })
}

/// A text selection laid over what's already drawn (a PDF page's text
/// is in its picture), not under it: the kit's highlight, lighter than a
/// text field's (which goes behind its text), and fainter in a window
/// that isn't the active one.
pub fn selection_over(p: &Palette, active: bool) -> Hsla {
    c(p.control_highlight).opacity(if active { 0.4 } else { 0.2 })
}

/// Text that can't be used now (a disabled control's label): quieter
/// than [`secondary_text`], as BeOS's was. As far towards the panel as
/// a disabled control is faded (`DISABLED_OPACITY`), so that words
/// drawn in this colour (a slider's label, a field's) and the words of
/// a control that is faded whole (a check box's, a button's) are one
/// grey side by side: they were a shade apart in the light look, and
/// before that twice as far (a reviewer's eye, 2026-11-20). In a dark
/// look a step further, clearly under [`secondary_text`] as it is in a
/// light one ("In dark, move the disabled-text role one more step toward
/// the panel colour so it's clearly below the secondary-text role": Opus
/// 5.5's look at Preferences, 2026-11-28): the controls a dark look dims
/// draw their own dimness in it (a button's label, a check box's), so it
/// is still one grey beside them.
pub fn disabled_text(p: &Palette) -> Hsla {
    let toward = if p.mode == olo_theme::ThemeMode::Dark { DARK_DISABLED } else { 1.0 - olo_interface::DISABLED_OPACITY };
    c(olo_theme::mix(p.panel_text, p.panel_background, toward))
}

/// How far a dark look's disabled words are towards the panel.
const DARK_DISABLED: f32 = 0.6;

/// Secondary text (`StringView::dim`: a note under a setting, a file's
/// size and dates, a status line): quieter than the text, and still
/// read easily, at least 4.5:1 against the panel (WCAG's for body text).
/// It was the disabled colour, about 3:1 in Classic (Astra, 2026-11-15:
/// "the tiny grey metadata and free-space label" the weakest thing).
pub fn secondary_text(p: &Palette) -> Hsla {
    secondary_on(p, p.panel_background)
}

/// A hint in an empty field sits on the paper inside the well.
pub(crate) fn secondary_on(p: &Palette, ground: Rgba) -> Hsla {
    let dark = p.mode == olo_theme::ThemeMode::Dark;
    let quiet = olo_theme::mix(p.panel_text, p.panel_background, if dark { 0.37 } else { 0.42 });
    c(olo_theme::readable(quiet, ground, 4.5))
}

/// The rim of a check box's or radio button's well: the panel a shade
/// darker on a light panel (BeOS's sunken well), and lighter than the
/// panel on a dark one, where a darker rim round a dark well vanished
/// (Astra: "unchecked checkboxes almost disappear").
pub fn well_rim(p: &Palette, darker: f32) -> Hsla {
    c(p.well_rim(darker))
}

/// A key for what a drawing shows (`Element::paint_key`): everything
/// its look depends on, hashed. While that's the same, the drawing is
/// kept when the view that holds it says what it shows again.
pub fn key(look: impl std::hash::Hash) -> u64 {
    use std::hash::Hasher as _;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    look.hash(&mut hasher);
    hasher.finish()
}

/// A colour as something to hash (in a [`key`]).
pub fn ink_key(color: Option<Hsla>) -> Option<[u32; 4]> {
    color.map(|c| [c.h.to_bits(), c.s.to_bits(), c.l.to_bits(), c.a.to_bits()])
}

/// A one-point line's width in device pixels at `scale`.
pub fn line_pixels(scale: f32) -> f32 {
    scale.floor().max(1.0)
}

/// A one-point line's width in points at this window's scale.
pub fn hairline(g: &Painter) -> Pixels {
    let s = g.scale_factor();
    px(line_pixels(s) / s)
}

/// `v` on the device pixel grid.
pub fn snap_coord(g: &Painter, v: Pixels) -> Pixels {
    let s = g.scale_factor();
    px((f32::from(v) * s).round() / s)
}

/// `b`'s edges on the device pixel grid.
pub fn snap(g: &Painter, b: Bounds<Pixels>) -> Bounds<Pixels> {
    let min = point(snap_coord(g, b.origin.x), snap_coord(g, b.origin.y));
    let max = point(snap_coord(g, b.origin.x + b.size.width), snap_coord(g, b.origin.y + b.size.height));
    Bounds::from_corners(min, max)
}

/// A `w` × `h` box centred on `center`, its size and edges on whole
/// device pixels (a swatch, a mark: sharp, and as near the middle as the
/// pixels allow).
pub fn snap_centred(g: &Painter, center: Point<Pixels>, w: f32, h: f32) -> Bounds<Pixels> {
    let s = g.scale_factor();
    let (dw, dh) = ((w * s).round(), (h * s).round());
    let min = point(px(((f32::from(center.x) * s - dw / 2.0).round()) / s), px(((f32::from(center.y) * s - dh / 2.0).round()) / s));
    Bounds { origin: min, size: size(px(dw / s), px(dh / s)) }
}

/// `b` on device pixels, `lines` lines in from each side: where to fill
/// inside a frame or bevel of that many lines, flush against them.
pub fn inset(g: &Painter, b: Bounds<Pixels>, lines: f32) -> Bounds<Pixels> {
    let d = snap(g, b);
    let w = hairline(g) * lines;
    Bounds::from_corners(point(d.origin.x + w, d.origin.y + w), point(d.right() - w, d.bottom() - w))
}

fn rect(g: &mut Painter, min: Point<Pixels>, max: Point<Pixels>, color: Hsla) {
    if max.x > min.x && max.y > min.y {
        let b = Bounds::from_corners(min, max);
        g.paint_quad(fill(b, color));
        if color.a > 0.0 {
            crate::review::fill(g, b);
        }
    }
}

/// Fills `b`, on device pixels.
pub fn fill_rect(g: &mut Painter, b: Bounds<Pixels>, color: Hsla) {
    let d = snap(g, b);
    rect(g, d.origin, d.bottom_right(), color);
}

/// A line's span across from `edge` (snapped), or back from it when the
/// line ends there.
fn line_span(g: &Painter, edge: Pixels, ends_there: bool) -> (Pixels, Pixels) {
    let e = snap_coord(g, edge);
    let w = hairline(g);
    if ends_there { (e - w, e) } else { (e, e + w) }
}

/// One-point horizontal line from x0 to x1 whose top is at y.
pub fn hline(g: &mut Painter, x0: Pixels, x1: Pixels, y: Pixels, color: Hsla) {
    let (t, b) = line_span(g, y, false);
    let (x0, x1) = (snap_coord(g, x0), snap_coord(g, x1));
    rect(g, point(x0, t), point(x1, b), color);
}

/// One-point horizontal line whose bottom is at y.
pub fn hline_above(g: &mut Painter, x0: Pixels, x1: Pixels, y: Pixels, color: Hsla) {
    let (t, b) = line_span(g, y, true);
    let (x0, x1) = (snap_coord(g, x0), snap_coord(g, x1));
    rect(g, point(x0, t), point(x1, b), color);
}

/// One-point vertical line whose left edge is at x.
pub fn vline(g: &mut Painter, x: Pixels, y0: Pixels, y1: Pixels, color: Hsla) {
    let (l, r) = line_span(g, x, false);
    let (y0, y1) = (snap_coord(g, y0), snap_coord(g, y1));
    rect(g, point(l, y0), point(r, y1), color);
}

/// One-point vertical line whose right edge is at x.
pub fn vline_left_of(g: &mut Painter, x: Pixels, y0: Pixels, y1: Pixels, color: Hsla) {
    let (l, r) = line_span(g, x, true);
    let (y0, y1) = (snap_coord(g, y0), snap_coord(g, y1));
    rect(g, point(l, y0), point(r, y1), color);
}

fn frame_on_pixels(g: &mut Painter, d: Bounds<Pixels>, w: Pixels, color: Hsla) {
    let (l, t, r, b) = (d.origin.x, d.origin.y, d.right(), d.bottom());
    rect(g, point(l, t), point(r, t + w), color);
    rect(g, point(l, b - w), point(r, b), color);
    rect(g, point(l, t + w), point(l + w, b - w), color);
    rect(g, point(r - w, t + w), point(r, b - w), color);
}

/// One-point outline just inside `b`.
pub fn frame_rect(g: &mut Painter, b: Bounds<Pixels>, color: Hsla) {
    let d = snap(g, b);
    let w = hairline(g);
    frame_on_pixels(g, d, w, color);
}

fn bevel_on_pixels(g: &mut Painter, d: Bounds<Pixels>, w: Pixels, tl: Hsla, br: Hsla) {
    let (l, t, r, b) = (d.origin.x, d.origin.y, d.right(), d.bottom());
    rect(g, point(l, t), point(r - w, t + w), tl);
    rect(g, point(l, t + w), point(l + w, b - w), tl);
    rect(g, point(l, b - w), point(r, b), br);
    rect(g, point(r - w, t), point(r, b - w), br);
}

/// Two-tone bevel just inside `b`: `tl` on top and left, `br` on bottom
/// and right.
pub fn bevel(g: &mut Painter, b: Bounds<Pixels>, tl: Hsla, br: Hsla) {
    let d = snap(g, b);
    let w = hairline(g);
    bevel_on_pixels(g, d, w, tl, br);
}

/// What fills a bar that says how much or how far and nothing more (a
/// quota's meter, an install's progress): neutral slate, #5E6E84 on
/// light, #8C9DB3 on dark. Never a colour that means something else in
/// the same window: health's green, a warning's amber, a provider's or
/// a series' own.
pub fn neutral_bar(palette: &Palette) -> Hsla {
    c(neutral_bar_rgba(palette))
}

/// [`neutral_bar`]'s colour as its bytes: for what is drawn on it ([`ink_on`]).
pub fn neutral_bar_rgba(palette: &Palette) -> Rgba {
    if palette.mode == olo_theme::ThemeMode::Dark { [0x8c, 0x9d, 0xb3, 0xff] } else { [0x5e, 0x6e, 0x84, 0xff] }
}

/// The BeOS sunken well of text fields, lists and scroll views: a dark
/// and light outer bevel and a darker inner line on top and left (the
/// keyboard's colour all round when focused). In a light look the outer
/// bevel's bottom and right are a step darker than the panel, not white:
/// set on a white field (a level bar in a list, a field on a card) its
/// white lines vanished and it "reads as ruled on top and left … only
/// bolder" ("make the outer bottom/right line one step darker than the
/// ground (#c9d0da) for wells only": Opus 5.5's look at Rex's panels,
/// 2026-11-24).
pub fn sunken(g: &mut Painter, b: Bounds<Pixels>, palette: &Palette, focused: bool) {
    sunken_ringed(g, b, palette, focused.then(|| c(palette.keyboard_navigation)));
}

/// [`sunken`], its inner line `ring` all round where there is one: the
/// keyboard's colour on a field that has it, the error's on one whose
/// words are wrong ([`crate::widgets::TextControl::error`]).
pub fn sunken_ringed(g: &mut Painter, b: Bounds<Pixels>, palette: &Palette, ring: Option<Hsla>) {
    well(g, b, palette.sunken_well(), ring);
}

pub(crate) fn well(g: &mut Painter, b: Bounds<Pixels>, colors: olo_theme::Well, ring: Option<Hsla>) {
    let d = snap(g, b);
    let w = hairline(g);
    bevel_on_pixels(g, d, w, c(colors.outer.0), c(colors.outer.1));
    let inner = Bounds::from_corners(point(d.origin.x + w, d.origin.y + w), point(d.right() - w, d.bottom() - w));
    match ring {
        Some(ring) => frame_on_pixels(g, inner, w, ring),
        None => bevel_on_pixels(g, inner, w, c(colors.inner.0), c(colors.inner.1)),
    }
}

/// A raised panel edge (light top and left, dark bottom and right).
pub fn raised(g: &mut Painter, b: Bounds<Pixels>, palette: &Palette) {
    bevel(g, b, c(palette.shine), tint(palette.panel_background, 1.3));
}

/// A recording going, as a camera's record light: a red dot in a ring;
/// paused, a pause sign in the ring instead (two bars on device pixels,
/// as far apart as they are wide). Deskbar's tray and the recording's
/// controls on the screen.
pub fn recording_light(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, paused: bool) {
    let whole = |g: &Painter, v: f32| (v * g.scale_factor()).round() / g.scale_factor();
    let disc = |g: &mut Painter, at: Point<Pixels>, radius: f32, color: Hsla| g.paint_sector(at, px(0.0), px(radius), 0.0, std::f32::consts::TAU, color);
    let centre = snap_centred(g, r.center(), 2.0, 2.0).center();
    let size = f32::from(r.size.width.min(r.size.height));
    disc(g, centre, size * 0.42, c(p.failure));
    disc(g, centre, size * 0.34, c(p.panel_background));
    if !paused {
        disc(g, centre, size * 0.26, c(p.failure));
        return;
    }
    let bar = whole(g, size * 0.11).max(1.0 / g.scale_factor());
    let sign = snap_centred(g, centre, bar * 3.0, whole(g, size * 0.34));
    for x in [sign.left(), sign.left() + px(bar * 2.0)] {
        fill_rect(g, Bounds { origin: point(x, sign.top()), size: olo_interface::size(px(bar), sign.size.height) }, c(p.failure));
    }
}

/// A vertical gradient filling `b`, `top` to `bottom`.
pub fn vgradient(g: &mut Painter, b: Bounds<Pixels>, top: Hsla, bottom: Hsla) {
    let d = snap(g, b);
    if d.size.width > px(0.0) && d.size.height > px(0.0) {
        g.paint_quad(fill(d, linear_gradient(180.0, linear_color_stop(top, 0.0), linear_color_stop(bottom, 1.0))));
        if top.a >= 1.0 && bottom.a >= 1.0 {
            crate::review::gradient(g, d);
        }
    }
}

/// A horizontal gradient filling `b`, `left` to `right`.
pub fn hgradient(g: &mut Painter, b: Bounds<Pixels>, left: Hsla, right: Hsla) {
    let d = snap(g, b);
    if d.size.width > px(0.0) && d.size.height > px(0.0) {
        g.paint_quad(fill(d, linear_gradient(90.0, linear_color_stop(left, 0.0), linear_color_stop(right, 1.0))));
        if left.a >= 1.0 && right.a >= 1.0 {
            crate::review::gradient(g, d);
        }
    }
}

/// The width of `text` in `font` at `size` points, without a window (to
/// size one before it opens): its characters' advances. A character the
/// font hasn't is drawn from another (Deskbar's "↓12K ↑3K"), so then the
/// line is laid out as it's drawn, fallbacks and all: counting it as
/// nothing put a value over a name beside it.
pub fn text_width_app(text: &str, size: f32, font: &Font) -> f32 {
    let ts = olo_interface::text_system();
    let id = ts.resolve_font(font);
    let mut width = 0.0;
    for ch in text.chars() {
        match ts.advance(id, px(size), ch) {
            Ok(a) => width += f32::from(a.width),
            // (A control character has no glyph and no width.)
            Err(_) if ch.is_control() => {}
            Err(_) => return laid_out_width(text, size, font, id),
        }
    }
    width
}

/// `text_width_app`'s width of a line with a character from another
/// font: laid out once, kept (a widget's value is measured each frame it
/// moves).
fn laid_out_width(text: &str, size: f32, font: &Font, id: olo_interface::FontId) -> f32 {
    type Key = (olo_interface::FontId, u32, String);
    thread_local! {
        static KEPT: std::cell::RefCell<std::collections::HashMap<Key, f32>> = Default::default();
    }
    let key = (id, size.to_bits(), text.to_owned());
    if let Some(w) = KEPT.with(|k| k.borrow().get(&key).copied()) {
        return w;
    }
    let run = TextRun { len: text.len(), font: font.clone(), color: Hsla::default(), background_color: None, underline: None, strikethrough: None, size: None };
    let w = f32::from(olo_interface::text_system().layout_line_now(text, px(size), &[run]).width);
    KEPT.with(|k| {
        let mut k = k.borrow_mut();
        // (Values come and go: a few hundred lines at most.)
        if k.len() >= 512 {
            k.clear();
        }
        k.insert(key, w);
    });
    w
}

/// Which edge of the text `x` is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// A font of Olo's UI face.
pub fn ui_font(weight: FontWeight) -> Font {
    Font { family: UI_FONT.into(), weight, ..olo_interface::font(UI_FONT) }
}

/// A font of Olo's brand face, Sora (`olo_theme::fonts::BRAND`): for
/// Olo's name where it stands as the brand, never for UI text.
pub fn brand_font(weight: FontWeight) -> Font {
    let family = olo_theme::fonts::BRAND;
    Font { family: family.into(), weight, ..olo_interface::font(family) }
}

/// A font of Olo's monospaced face.
pub fn mono_font(weight: FontWeight) -> Font {
    Font { family: MONO_FONT.into(), weight, ..olo_interface::font(MONO_FONT) }
}

/// The width of `text` in `font` at `size` points (shaped as it will be
/// drawn; the looper's text cache keeps it for the drawing).
pub fn text_width(text: impl Into<SharedString>, size: f32, font: Font) -> Pixels {
    let text = text.into();
    let run = TextRun { len: text.len(), font, color: Hsla::default(), background_color: None, underline: None, strikethrough: None, size: None };
    olo_interface::thread_text_system().shape_line(text, px(size), &[run], None).width
}

/// One line of text with its capitals centred on `center_y` and its
/// baseline on a device pixel, `x` its left edge, centre or right edge
/// (`align`). Returns where it was drawn.
#[allow(clippy::too_many_arguments)]
pub fn label(g: &mut Painter, x: Pixels, center_y: Pixels, align: Align, text: impl Into<SharedString>, font_size: f32, font: Font, color: Hsla) -> Bounds<Pixels> {
    let text = text.into();
    let run = TextRun { len: text.len(), font, color, background_color: None, underline: None, strikethrough: None, size: None };
    let line = g.text_system().shape_line(text.clone(), px(font_size), &[run], None);
    paint_label(g, x, center_y, align, text, font_size, line)
}

/// A key that chooses something, drawn as app_server's keyboard hints
/// and Twitcher letter what they offer: a BeOS-yellow key cap (the
/// focused tab's colours, its bevel and frame), `key` on it in bold, 16
/// points tall and as wide as it needs (16 at least), its top left at
/// `at`. Returns where it was drawn.
pub fn key_cap(g: &mut Painter, at: Point<Pixels>, key: &str, palette: &Palette) -> Bounds<Pixels> {
    const HEIGHT: f32 = 16.0;
    const PAD: f32 = 4.0;
    const FONT: f32 = 11.0;
    let font = ui_font(FontWeight::BOLD);
    let width = (f32::from(text_width(key.to_owned(), FONT, font.clone())) + 2.0 * PAD).max(HEIGHT).ceil();
    let b = snap(g, Bounds { origin: at, size: size(px(width), px(HEIGHT)) });
    let w = hairline(g);
    rect(g, b.origin, b.bottom_right(), c(palette.frame_focused[0]));
    let inner = Bounds::from_corners(point(b.origin.x + w, b.origin.y + w), point(b.right() - w, b.bottom() - w));
    rect(g, inner.origin, inner.bottom_right(), c(palette.tab_focused));
    bevel_on_pixels(g, inner, w, c(palette.tab_focused_light), c(palette.tab_focused_shadow));
    label(g, b.center().x, b.center().y, Align::Center, key.to_owned(), FONT, font, c(palette.tab_text_focused));
    b
}

/// [`label`] with `spacing` points more between each character and the
/// next (letter-spacing, for small bold capitals: a tab group's label).
#[allow(clippy::too_many_arguments)]
pub fn label_spaced(g: &mut Painter, x: Pixels, center_y: Pixels, align: Align, text: impl Into<SharedString>, font_size: f32, font: Font, color: Hsla, spacing: f32) -> Bounds<Pixels> {
    let text = text.into();
    let line = spaced(g.text_system(), text.clone(), font_size, font, color, spacing);
    paint_label(g, x, center_y, align, text, font_size, line)
}

/// [`text_width`] of a [`label_spaced`].
pub fn text_width_spaced(text: impl Into<SharedString>, size: f32, font: Font, spacing: f32) -> Pixels {
    let text: SharedString = text.into();
    let run = TextRun { len: text.len(), font, color: Hsla::default(), background_color: None, underline: None, strikethrough: None, size: None };
    olo_interface::thread_text_system().shape_line(text, px(size), &[run], None).tracked(px(spacing)).width
}

/// A line shaped and spaced out, kept (the text system keeps the shaped
/// line; this keeps the spaced one, and with it the glyphs it last
/// painted).
fn spaced(ts: &olo_interface::WindowTextSystem, text: SharedString, font_size: f32, font: Font, color: Hsla, spacing: f32) -> olo_interface::ShapedLine {
    type Key = (SharedString, u32, Font, [u32; 4], u32);
    thread_local! {
        static SPACED: std::cell::RefCell<std::collections::HashMap<Key, olo_interface::ShapedLine>> = Default::default();
    }
    let key: Key = (text.clone(), font_size.to_bits(), font.clone(), [color.h.to_bits(), color.s.to_bits(), color.l.to_bits(), color.a.to_bits()], spacing.to_bits());
    if let Some(line) = SPACED.with_borrow(|m| m.get(&key).cloned()) {
        return line;
    }
    let run = TextRun { len: text.len(), font, color, background_color: None, underline: None, strikethrough: None, size: None };
    let line = ts.shape_line(text, px(font_size), &[run], None).tracked(px(spacing));
    SPACED.with_borrow_mut(|m| {
        if m.len() >= 256 {
            m.clear();
        }
        m.insert(key, line.clone());
    });
    line
}

/// Where a label `width` wide, aligned to `x` so, begins: on a device
/// pixel. Right-aligned, it never runs past `x` (rounded down, not to the
/// nearest: rounded up half a pixel, a slider's "Fast" and its values ran
/// a point past their box at 1.25×).
fn label_left(g: &Painter, x: Pixels, width: Pixels, align: Align) -> Pixels {
    match align {
        Align::Left => snap_coord(g, x),
        Align::Center => snap_coord(g, x - width / 2.0),
        Align::Right => {
            let s = g.scale_factor();
            // (A hair over a whole pixel as it came is that pixel.)
            px(((f32::from(x - width) * s) + 0.01).floor() / s)
        }
    }
}

/// Where text `width` wide begins in a box from `left` to `right`, on a device pixel: the one
/// nearest `left` ([`label`]'s), or, where from there it would run past `right`, the last
/// from which it ends inside it (a right-aligned label's). (A box as wide as its text, rounded
/// up to a whole point, hung off a right edge on the device grid: at 1.25× and 1.5× its left
/// edge was rounded up, and its words ran past its right, under the window's inset: Armada's
/// “· 1 blocked” in a vertical third of a 1920 × 1200 screen at 1.5×, 2026-12-09.)
pub fn left_in(g: &Painter, left: Pixels, right: Pixels, width: Pixels) -> Pixels {
    let nearest = snap_coord(g, left);
    if nearest + width <= right + px(0.001) {
        return nearest;
    }
    label_left(g, right, width, Align::Right)
}

/// A line shaped for [`label`], painted.
#[allow(clippy::too_many_arguments)]
fn paint_label(g: &mut Painter, x: Pixels, center_y: Pixels, align: Align, text: SharedString, font_size: f32, line: olo_interface::ShapedLine) -> Bounds<Pixels> {
    let left = label_left(g, x, line.width, align);
    let baseline = snap_coord(g, center_y + px(font_size * CAP_HEIGHT / 2.0));
    let top = baseline - line.ascent;
    let height = line.ascent + line.descent;
    let _ = line.paint(point(left, top), height, g);
    let at = Bounds { origin: point(left, top), size: size(line.width, height) };
    crate::review::text(g, at, baseline, &text, font_size);
    note_if_clipped(g, text, at);
    at
}

/// `text` cut short with "…" to fit `max_width` (whole as it is when it
/// fits), measured as it's shaped, kerning and all.
pub fn fit(g: &mut Painter, text: SharedString, font_size: f32, font: &Font, max_width: Pixels) -> SharedString {
    fit_with(g.text_system(), text, font_size, font, max_width)
}

/// [`fit`], where there's no painter (a drag's picture, made as a press
/// drags): with the window's text system.
pub fn fit_with(text_system: &olo_interface::WindowTextSystem, text: SharedString, font_size: f32, font: &Font, max_width: Pixels) -> SharedString {
    let shape = |t: SharedString| {
        let run = TextRun { len: t.len(), font: font.clone(), color: Hsla::default(), background_color: None, underline: None, strikethrough: None, size: None };
        text_system.shape_line(t, px(font_size), &[run], None)
    };
    let line = shape(text.clone());
    if line.width <= max_width {
        return text;
    }
    let ellipsis = shape("…".into()).width;
    let mut end = line.index_for_x(max_width - ellipsis).unwrap_or(text.len());
    // Shaped as a whole, a cut can still come out a little wider (a
    // kern, a ligature taken apart): one character back until it fits.
    loop {
        let cut: SharedString = cut_short(&text, end).into();
        if end == 0 || shape(cut.clone()).width <= max_width {
            return cut;
        }
        end = text[..end].char_indices().next_back().map_or(0, |(i, _)| i);
    }
}

/// `text` cut in its middle with "…" to fit `max_width` (whole when it fits),
/// preserving both the start and the distinguishing end (e.g. host suffixes
/// like `-04.internal` or screen suffixes like `Suite v2`), measured as shaped.
pub fn fit_middle(g: &mut Painter, text: SharedString, font_size: f32, font: &Font, max_width: Pixels) -> SharedString {
    fit_middle_with(g.text_system(), text, font_size, font, max_width)
}

/// [`fit_middle`], with the window's text system when no [`Painter`] is in hand.
pub fn fit_middle_with(text_system: &olo_interface::WindowTextSystem, text: SharedString, font_size: f32, font: &Font, max_width: Pixels) -> SharedString {
    let shape = |t: SharedString| {
        let run = TextRun { len: t.len(), font: font.clone(), color: Hsla::default(), background_color: None, underline: None, strikethrough: None, size: None };
        text_system.shape_line(t, px(font_size), &[run], None)
    };
    if shape(text.clone()).width <= max_width {
        return text;
    }
    fit_middle_overflow_chars(&text, |cand| shape(cand.to_owned().into()).width <= max_width).into()
}

/// [`fit_middle_with`] when the caller already verified `text` overflows
/// `max_width`, avoiding a redundant full-text shape.
fn fit_middle_overflow_with(text_system: &olo_interface::WindowTextSystem, text: &str, font_size: f32, font: &Font, max_width: Pixels) -> SharedString {
    let shape = |t: SharedString| {
        let run = TextRun { len: t.len(), font: font.clone(), color: Hsla::default(), background_color: None, underline: None, strikethrough: None, size: None };
        text_system.shape_line(t, px(font_size), &[run], None)
    };
    fit_middle_overflow_chars(text, |cand| shape(cand.to_owned().into()).width <= max_width).into()
}

/// Where a file name's extension begins: its last dot, with a stem before
/// it and a short kind after ("a.tar.gz" is "a.tar" and ".gz"; ".profile"
/// and "v1.2 final draft" have none).
fn name_extension(name: &str) -> Option<usize> {
    let dot = name.rfind('.')?;
    let kind = &name[dot + 1..];
    (dot > 0 && (1..=6).contains(&kind.chars().count()) && kind.chars().all(char::is_alphanumeric)).then_some(dot)
}

/// A file's name, known to overflow, cut in its stem's middle with its
/// extension whole, by any width predicate `fits`. A name with no
/// extension, or one whose extension leaves its stem no room, is cut as
/// [`fit_middle`] cuts.
fn fit_name_overflow_chars(name: &str, fits: impl Fn(&str) -> bool) -> String {
    if let Some(dot) = name_extension(name) {
        let (stem, kind) = name.split_at(dot);
        let cut = fit_middle_overflow_chars(stem, |cand| fits(&format!("{cand}{kind}")));
        if cut != "…" {
            return format!("{cut}{kind}");
        }
    }
    fit_middle_overflow_chars(name, fits)
}

/// Pure character-level middle truncation driven by any width predicate `fits`
/// (shared by [`fit_middle_with`] and unit tests). Performs strictly O(log N)
/// calls to `fits` regardless of interior whitespace runs or variable glyph widths.
#[cfg(test)]
fn fit_middle_chars(text: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(text) {
        return text.to_owned();
    }
    fit_middle_overflow_chars(text, fits)
}

/// Middle truncation for a `text` already known to overflow, counted in
/// grapheme clusters: a cut never parts a letter from its marks (a
/// decomposed "é", as macOS names its files; a Hindi vowel sign or
/// conjunct; an emoji and its modifier), which shown after "…" stand
/// alone on a dotted circle. (Plain ASCII is a character a cluster: cut
/// as ever.) Performs strictly O(log N) calls to `fits` and preserves 1
/// cluster on 2-cluster overflowing strings (e.g. `"開発"` → `"…発"`)
/// whenever it fits.
fn fit_middle_overflow_chars(text: &str, fits: impl Fn(&str) -> bool) -> String {
    use unicode_segmentation::UnicodeSegmentation as _;
    if !fits("…") {
        return "…".to_owned();
    }
    let chars: Vec<&str> = text.graphemes(true).collect();
    let space = |unit: &str| unit.chars().all(char::is_whitespace);
    let n = chars.len();
    if n <= 1 {
        return "…".to_owned();
    }
    let make = |head: usize, tail: usize| -> String {
        let prefix: String = chars[..head].concat();
        let suffix: String = chars[n - tail..].concat();
        let p_clean = prefix.trim_end();
        let s_clean = suffix.trim_start();
        format!("{p_clean}…{s_clean}")
    };
    let split = |k: usize| -> (usize, usize) {
        if k <= 1 {
            return (0, k);
        }
        // Keep ~55% at the front and ~45% at the distinguishing end (at least 1 char each).
        let head = ((k * 11 + 10) / 20).clamp(1, k - 1);
        (head, k - head)
    };

    // 1. Primary binary search over kept char count `k` (O(log N) shapings).
    let (mut lo, mut hi) = (0usize, n - 1);
    let mut best_k = 0usize;
    let mut best = "…".to_owned();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let (h, t) = split(mid);
        let cand = make(h, t);
        if fits(&cand) {
            lo = mid;
            best_k = mid;
            best = cand;
        } else {
            hi = mid - 1;
        }
    }
    let (mut head, mut tail) = split(best_k);
    // Normalize boundary whitespace in O(1) shapings so further expansion never
    // probes duplicate trimmed strings across long interior space runs.
    while head > 0 && space(chars[head - 1]) {
        head -= 1;
    }
    while tail > 0 && space(chars[n - tail]) {
        tail -= 1;
    }

    // 2. Binary-search any extra visible tail chars that still fit (skipping
    //    whitespace-boundary duplicates in O(1) shapings -> O(log N) total).
    let max_tail = (n - 1).saturating_sub(head);
    if tail < max_tail {
        let cand_tails: Vec<usize> = ((tail + 1)..=max_tail).filter(|&t| !space(chars[n - t])).collect();
        if let Some(&first_t) = cand_tails.first() {
            let first_s = make(head, first_t);
            if fits(&first_s) {
                let mut t_lo = 0usize;
                let mut t_hi = cand_tails.len() - 1;
                best = first_s;
                while t_lo < t_hi {
                    let mid = (t_lo + t_hi).div_ceil(2);
                    let cand = make(head, cand_tails[mid]);
                    if fits(&cand) {
                        t_lo = mid;
                        best = cand;
                    } else {
                        t_hi = mid - 1;
                    }
                }
                tail = cand_tails[t_lo];
            }
        }
    }

    // 3. Binary-search any extra visible head chars that still fit (O(log N) total).
    let max_head = (n - 1).saturating_sub(tail);
    if head < max_head {
        let cand_heads: Vec<usize> = ((head + 1)..=max_head).filter(|&h| !space(chars[h - 1])).collect();
        if let Some(&first_h) = cand_heads.first() {
            let first_s = make(first_h, tail);
            if fits(&first_s) {
                let mut h_lo = 0usize;
                let mut h_hi = cand_heads.len() - 1;
                best = first_s;
                while h_lo < h_hi {
                    let mid = (h_lo + h_hi).div_ceil(2);
                    let cand = make(cand_heads[mid], tail);
                    if fits(&cand) {
                        h_lo = mid;
                        best = cand;
                    } else {
                        h_hi = mid - 1;
                    }
                }
            }
        }
    }

    best
}

/// [`fit`] for a sentence (a reason, a status: prose, not a name or a
/// path): cut where a word ends, never inside one, and before a
/// bracket it would leave open ("…your SSH agent offered…", not
/// "…offered (ed25519 SHA256:d…", which read as broken, not shortened,
/// in the one line meant to be read first: Opus's look at Rex's Hosts
/// and Ports, 2026-11-23). A name is cut where it stops fitting, as
/// ever: every letter of it that shows tells it apart.
pub fn fit_words(g: &mut Painter, text: SharedString, font_size: f32, font: &Font, max_width: Pixels) -> SharedString {
    let cut = fit(g, text.clone(), font_size, font, max_width);
    if cut == text {
        return text;
    }
    // (What `fit` kept is the text's beginning, less a separator it
    // came to and the "…" it put.)
    let kept = cut.strip_suffix('…').unwrap_or(&cut).len().min(text.len());
    cut_short(&text, end_at_a_word(&text, kept)).into()
}

/// Where a sentence cut at byte `end` is cut instead: at the end of
/// the last whole word before it, and before a bracket opened and not
/// closed by then. `end` itself where that would leave nothing (one
/// long word).
fn end_at_a_word(text: &str, end: usize) -> usize {
    let mut at = end;
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    // (Inside a word: what follows the cut is more of it.)
    let inside = text[at..].chars().next().is_some_and(|c| !c.is_whitespace()) && text[..at].chars().next_back().is_some_and(|c| !c.is_whitespace());
    if inside {
        match text[..at].rfind(char::is_whitespace) {
            Some(space) => at = space,
            None => return end,
        }
    }
    for (open, close) in [('(', ')'), ('[', ']'), ('“', '”')] {
        if let Some(opened) = text[..at].rfind(open)
            && !text[opened..at].contains(close)
        {
            at = opened;
        }
    }
    if text[..at].trim().is_empty() { end } else { at }
}

/// `text` cut at byte `end` with "…": without the space, or the dash or
/// stop it came to, before it ("Token Pool…", not "Token Pool —…": a
/// separator with nothing after it looks unfinished; Codex's look at
/// Notifications' waiting rows, 2026-11-19).
fn cut_short(text: &str, end: usize) -> String {
    let kept = text[..end].trim_end();
    // (Nor after an ellipsis of the text's own: "Downloading……" was two.)
    let bare = kept.trim_end_matches(['—', '–', '-', ':', ';', ',', '·', '/', '|', '…']).trim_end();
    format!("{}…", if bare.is_empty() { kept } else { bare })
}

/// Keys as menus and the shortcuts sheet write them ("⇧⌘P", "Ctrl+Q"),
/// in the plain size, `right_center` their right edge and middle: each
/// symbol laid out on its own, all on one baseline on a device pixel, the
/// modifiers, the arrows and the minus key drawn by the kit at the
/// letters' weight ([`KeySymbol`]) with room between them. Returns where
/// they were drawn.
pub fn key_combo(g: &mut Painter, right_center: Point<Pixels>, keys: &str, color: Hsla) -> Bounds<Pixels> {
    let font = ui_font(FontWeight::NORMAL);
    let parts = combo_parts(keys);
    let baseline = baseline_at(g, right_center.y, PLAIN_SIZE);
    let mut x = right_center.x;
    for (i, part) in parts.iter().enumerate().rev() {
        x = key_part(g, x, right_center.y, baseline, part, &font, color);
        if i > 0 {
            x -= px(part_gap(&parts[i - 1], part));
        }
    }
    Bounds::from_corners(point(x, right_center.y - px(PLAIN_SIZE / 2.0)), point(right_center.x, right_center.y + px(PLAIN_SIZE / 2.0)))
}

/// One part of a combination drawn with its right edge at `right`: a
/// symbol the kit draws, else in the face, on `baseline` (a symbol from
/// a fallback face lifted onto the capitals' line: [`symbol_lift`]).
/// Returns its left edge.
fn key_part(g: &mut Painter, right: Pixels, middle: Pixels, baseline: Pixels, part: &str, font: &Font, color: Hsla) -> Pixels {
    if let Some(symbol) = KeySymbol::of(part) {
        return symbol.paint(g, right, baseline, color);
    }
    let lift = snap_coord(g, px(symbol_lift(g, part, font)));
    label(g, right, middle + lift, Align::Right, part.to_owned(), PLAIN_SIZE, font.clone(), color).left()
}

/// The width of keys as [`key_combo`] draws them.
pub fn key_combo_width(keys: &str) -> f32 {
    let font = ui_font(FontWeight::NORMAL);
    let parts = combo_parts(keys);
    let gaps: f32 = parts.windows(2).map(|w| part_gap(&w[0], &w[1])).sum();
    parts.iter().map(|t| part_width(t, &font)).sum::<f32>() + gaps
}

/// A part's width: a drawn symbol's own, else as the face sets it.
fn part_width(part: &str, font: &Font) -> f32 {
    match KeySymbol::of(part) {
        Some(symbol) => symbol.width(),
        None => f32::from(text_width(part.to_owned(), PLAIN_SIZE, font.clone())),
    }
}

/// The room between two parts of a combination side by side: between two
/// drawn symbols two points (they have no side bearings), beside
/// letters a point (theirs give the rest), and none within a run of
/// letters ("Ctrl+" and "Q", "Z  " and "V": set as they are). Where they
/// were set a point closer than their advance, Noto's ⇧ and ⌘ touched at
/// 1× (Gemini 4 Neon's looks at the menus, 2026-11-26 and 27: "⇧, ⌘, and
/// / sit jammed together with almost no spacing").
fn part_gap(before: &str, after: &str) -> f32 {
    match (KeySymbol::of(before).is_some(), KeySymbol::of(after).is_some()) {
        // (Two points between drawn symbols: at a point and a half, ⌥⌘
        // stood a pixel apart at 1× and ⇧⌘ two, by where each fell:
        // Neon's look, 2026-11-28.)
        (true, true) => 2.0,
        (true, false) | (false, true) => 1.0,
        (false, false) => {
            let ascii = |s: &str, last: bool| if last { s.chars().next_back() } else { s.chars().next() }.is_some_and(|c| c.is_ascii());
            if ascii(before, true) && ascii(after, false) { 0.0 } else { 1.0 }
        }
    }
}

/// Keys where they're listed one under another (a menu's items, the
/// shortcuts lists): as [`key_combo`], but the last key is set at the
/// left of a cell as wide as a capital W, the keys before it against
/// the cell, so they stand in a straight column whatever the last
/// key's own width ("⌃⌥I" under "⌃⌥U" under "⌃⌥←": right-aligned as one
/// string each, the modifiers moved sideways by up to five points from
/// row to row; both reviewers of the menus, 2026-11-20). A key wider
/// than the cell (F12, Space) takes what it needs. Returns where they
/// were drawn.
pub fn key_combo_column(g: &mut Painter, right_center: Point<Pixels>, keys: &str, color: Hsla) -> Bounds<Pixels> {
    let font = ui_font(FontWeight::NORMAL);
    let (before, key) = combo_split(keys);
    let baseline = baseline_at(g, right_center.y, PLAIN_SIZE);
    let parts = combo_parts(before);
    let last = parts.last().map(|l| l.as_str());
    let left = right_center.x - px(key_cell(last, key, &font));
    // (The key at the cell's left, after its bearing: drawn from its
    // right edge there.)
    key_part(g, left + px(key_bearing(last, key) + part_width(key, &font)), right_center.y, baseline, key, &font, color);
    // The keys before it against the cell, a gap as from a letter
    // whatever the key: so they stand in one column, a drawn key's room
    // its bearing in the cell. (From the key itself, ⌘ before − and ↑
    // stood a point left of ⌘ before = and 0: Neon's look, 2026-11-29.)
    let mut x = left;
    if let Some(last) = last {
        x -= px(part_gap(last, "W"));
    }
    for (i, part) in parts.iter().enumerate().rev() {
        x = key_part(g, x, right_center.y, baseline, part, &font, color);
        if i > 0 {
            x -= px(part_gap(&parts[i - 1], part));
        }
    }
    Bounds::from_corners(point(x, right_center.y - px(PLAIN_SIZE / 2.0)), point(right_center.x, right_center.y + px(PLAIN_SIZE / 2.0)))
}

/// The width of keys as [`key_combo_column`] draws them.
pub fn key_combo_column_width(keys: &str) -> f32 {
    let font = ui_font(FontWeight::NORMAL);
    let (before, key) = combo_split(keys);
    let parts = combo_parts(before);
    let last = parts.last().map(|l| l.as_str());
    let before_w = match last {
        Some(last) => key_combo_width(before) + part_gap(last, "W"),
        None => 0.0,
    };
    before_w + key_cell(last, key, &font)
}

/// How far into its cell a combination's last key is set: the room a
/// drawn key wants after a drawn symbol beyond what a letter gets (the
/// keys before it stand against the cell as before a letter).
fn key_bearing(last: Option<&str>, key: &str) -> f32 {
    last.map_or(0.0, |last| part_gap(last, key) - part_gap(last, "W")).max(0.0)
}

/// The cell a combination's last key is set in ([`key_combo_column`]):
/// a capital W's width, or the key's own (and its bearing) if that's
/// more, in whole points.
fn key_cell(last: Option<&str>, key: &str, font: &Font) -> f32 {
    let w = |t: &str| part_width(t, font);
    (w(key) + key_bearing(last, key)).max(w("W")).ceil()
}

/// Keys split where their last key begins: what's before it, and the
/// key ("⌃⌥⌘Z  " and "V"; "⌘" and "M"; "⌃⌥" and "←"; "Ctrl+" and "Q";
/// "⌃⌥⌘ " and "Space"; a "+" is itself the key of "Ctrl++").
fn combo_split(keys: &str) -> (&str, &str) {
    let Some((last_at, last)) = keys.char_indices().next_back() else { return ("", "") };
    if !last.is_ascii() {
        return keys.split_at(last_at);
    }
    let body = &keys[..last_at];
    let start = body.char_indices().rev().find(|(_, ch)| !ch.is_ascii() || *ch == ' ' || *ch == '+').map_or(0, |(i, ch)| i + ch.len_utf8());
    keys.split_at(start)
}

/// A key's symbol the kit draws itself, at the weight of the plain size's
/// letters and as tall as its capitals, rather than taking it from a
/// face: Noto's ⇧ is a thin outline, fainter and a pixel lower than its
/// ⌘ beside it, its ⌃ an ASCII caret, its arrows lighter than the
/// letters and its minus key a hair-thin hyphen ("one face at one
/// weight, or drawn as the kit draws its check marks": the reviews of
/// the menus and the shortcuts panel, 2026-11-20; "⇧ has a noticeably
/// thinner stroke weight than ⌘", Gemini 4 Neon, 2026-11-26). Every
/// straight line on whole device pixels, each symbol's box too; the
/// slants and ⌘'s loops antialiased.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySymbol {
    Command,
    Shift,
    Option,
    Control,
    Left,
    Right,
    Up,
    Down,
    Minus,
}

/// A drawn key symbol's strokes, in points at the plain size: Noto Sans
/// Regular's stem there.
const KEY_STEM: f32 = 1.05;

/// The four modifiers' advance, in capitals' heights ([`KeySymbol::width`]).
const MODIFIER_ADVANCE: f32 = 1.05;

/// ⌘'s square and its loops' radius, in device pixels, for a box `n`
/// across and strokes `t` at the scale `s`: the radius `(n - t) / 6` on
/// half pixels (quarters at a scale between whole ones, where the
/// strokes are between pixels too), at least what leaves a loop's hole
/// two pixels across; the square at least what leaves the room inside
/// it two pixels too.
fn command_box(n: f32, t: f32, s: f32) -> (f32, f32) {
    let step = if (s - s.round()).abs() < 1e-3 { 2.0 } else { 4.0 };
    let r = (((n - t) / 3.0).round() / 2.0).max(((2.0 + t) / 2.0 * step).ceil() / step);
    let loop_across = 2.0 * r + t;
    (n.max((2.0 * loop_across + 2.0).ceil()), r)
}

/// A slanting stroke's width for a straight one `t` wide at the scale
/// `s`: a quarter heavier under 1.5× (spread over two pixels, a slant of
/// a stem's width reads lighter than the stem), as it is above.
fn slant_stroke(t: f32, s: f32) -> f32 {
    if s < 1.5 { t * 1.25 } else { t }
}

/// The spans of whole device pixels from `a` to `z` (device pixels) and
/// how much of each they cover: (from, to, coverage), the first and last
/// partly, those between whole.
fn covered_spans(a: f32, z: f32) -> Vec<(f32, f32, f32)> {
    let (a0, z1) = (a.floor(), z.ceil());
    if z1 - a0 <= 1.0 {
        return vec![(a0, z1, z - a)];
    }
    let (a1, z0) = (a.ceil(), z.floor());
    let mut out = Vec::with_capacity(3);
    if a1 > a {
        out.push((a0, a1, a1 - a));
    }
    if z0 > a1 {
        out.push((a1, z0, 1.0));
    }
    if z > z0 {
        out.push((z0, z1, z - z0));
    }
    out
}

/// A rectangle from `l`, `t` to `r`, `b` (device pixels, `s` to a point)
/// in `color` on whole device pixels: the pixels it covers whole in
/// `color`, a row or column of pixels an edge covers only partly in as
/// much of it as it covers. A drawn key symbol's stroke the width of the
/// letters' stems between whole pixels so has its far edge antialiased
/// as theirs is, and no fill with an edge between device pixels (which
/// the layout review's `off-pixel` holds against it: the live lint,
/// 2026-11-29).
fn covered_rect(g: &mut Painter, s: f32, l: f32, t: f32, r: f32, b: f32, color: Hsla) {
    if r <= l || b <= t {
        return;
    }
    for (x0, x1, across) in covered_spans(l, r) {
        for (y0, y1, down) in covered_spans(t, b) {
            let k = across * down;
            if k > 0.004 {
                rect(g, point(px(x0 / s), px(y0 / s)), point(px(x1 / s), px(y1 / s)), if k >= 0.999 { color } else { color.opacity(k) });
            }
        }
    }
}

/// A drawn key symbol's strokes at the scale `s`, in device pixels: whole
/// pixels at a whole scale (as the letters' stems are drawn there), the
/// stem's own width between.
fn key_stroke(s: f32) -> f32 {
    if (s - s.round()).abs() < 1e-3 { (KEY_STEM * s).round().max(1.0) } else { (KEY_STEM * s).max(1.0) }
}

impl KeySymbol {
    /// The symbol `part` of a combination is, if the kit draws it.
    pub fn of(part: &str) -> Option<KeySymbol> {
        Some(match part {
            "⌘" => KeySymbol::Command,
            "⇧" => KeySymbol::Shift,
            "⌥" => KeySymbol::Option,
            "⌃" => KeySymbol::Control,
            "←" => KeySymbol::Left,
            "→" => KeySymbol::Right,
            "↑" => KeySymbol::Up,
            "↓" => KeySymbol::Down,
            "-" | "−" => KeySymbol::Minus,
            _ => return None,
        })
    }

    /// Its width, in points (it's as tall as the capitals).
    pub fn width(self) -> f32 {
        PLAIN_SIZE
            * CAP_HEIGHT
            * match self {
                // (The four modifiers one advance, so ⌃⌥⇧⌘ reads as one
                // even run: ⌃ and ⇧ narrower than ⌘ and ⌥ wider, the
                // caret read as the odd one out: Opus's look, 2026-11-29.
                // The arrows a little narrower than they were, so ← in a
                // menu's column runs on no more than a point past an S:
                // Opus's and Neon's looks, 2026-11-28.)
                KeySymbol::Command | KeySymbol::Shift | KeySymbol::Option | KeySymbol::Control => MODIFIER_ADVANCE,
                KeySymbol::Left | KeySymbol::Right => 0.9,
                KeySymbol::Up | KeySymbol::Down => 0.8,
                KeySymbol::Minus => 0.62,
            }
    }

    /// Draws it in `color`, its right edge at `right` and its foot on
    /// `baseline` (a text's, on a device pixel). Returns its left edge.
    pub fn paint(self, g: &mut Painter, right: Pixels, baseline: Pixels, color: Hsla) -> Pixels {
        let s = g.scale_factor();
        // Its box in whole device pixels; its strokes as heavy as the
        // letters' stems beside it: whole pixels at a whole scale, where
        // the letters' are, else the stem's own width, each stroke's edge
        // that lines up with the box on a pixel and its other edge
        // antialiased. (Rounded to whole pixels, they were a third
        // heavier than the letters at 1.5×, a fifth lighter at 1.25×:
        // Opus's look, 2026-11-28.)
        let w = (self.width() * s).round().max(3.0);
        let h = (PLAIN_SIZE * CAP_HEIGHT * s).round().max(3.0);
        let t = key_stroke(s);
        let x1 = (f32::from(right) * s + 0.01).floor();
        let (x0, y1) = (x1 - w, (f32::from(baseline) * s).round());
        let y0 = y1 - h;
        let at = |x: f32, y: f32| point(px(x / s), px(y / s));
        // (Its edges where it's given them: the box's and whole pixels,
        // or a stroke's width from one, drawn on whole pixels all the
        // same: `covered_rect`.)
        let bar = |g: &mut Painter, l: f32, t0: f32, r: f32, b: f32| covered_rect(g, s, l, t0, r, b, color);
        let shape = |g: &mut Painter, contours: &[Vec<(f32, f32)>]| {
            let mut path = PathBuilder::fill();
            for c in contours {
                path.add_polygon(&c.iter().map(|&(x, y)| at(x, y)).collect::<Vec<_>>(), true);
            }
            if let Ok(path) = path.build() {
                g.paint_path(path, color);
            }
        };
        match self {
            KeySymbol::Command => {
                // A square whose sides run on into a loop at each corner,
                // three quarters of a ring: the lines on whole pixels, the
                // loops' radius a half pixel so (two of them and the
                // square between, as wide as a loop) they meet the lines.
                // (Where that leaves a loop's hole or the square under two
                // device pixels, a little larger, over its foot's room to
                // its left and above the capitals as a round letter is:
                // at 1× and 1.25× its loops all but closed, the whole
                // denser than the symbols beside it: Neon's look,
                // 2026-11-29.)
                let (n, r) = command_box(w.min(h), t, s);
                let (l, tp) = if n > w.min(h) { (x1 - n, y1 - n) } else { (x0 + ((w - n) / 2.0).floor(), y0 + ((h - n) / 2.0).floor()) };
                let (cl, cr) = (l + t / 2.0 + r, l + n - t / 2.0 - r);
                let (ct, cb) = (tp + t / 2.0 + r, tp + n - t / 2.0 - r);
                // (The sides, a pixel on into each loop's end so no seam
                // opens where they meet.)
                bar(g, cl.floor(), tp + 2.0 * r, cr.ceil(), tp + 2.0 * r + t);
                bar(g, cl.floor(), tp + n - 2.0 * r - t, cr.ceil(), tp + n - 2.0 * r);
                bar(g, l + 2.0 * r, ct.floor(), l + 2.0 * r + t, cb.ceil());
                bar(g, l + n - 2.0 * r - t, ct.floor(), l + n - 2.0 * r, cb.ceil());
                let quarter = std::f32::consts::FRAC_PI_2;
                // (Each loop open towards the square: from 12 o'clock,
                // clockwise, where the ring starts and goes three
                // quarters round.)
                for (cx, cy, start) in [(cl, ct, 2.0), (cr, ct, 3.0), (cr, cb, 0.0), (cl, cb, 1.0)] {
                    g.paint_sector(at(cx, cy), px((r - t / 2.0) / s), px((r + t / 2.0) / s), start * quarter, 3.0 * quarter, color);
                }
            }
            KeySymbol::Shift => {
                // An arrow up drawn as its outline: its head across the
                // box, its stem half as wide, the line `t` all round.
                let (stem, shoulder) = ((w * 0.27).round(), (h * 0.52).round());
                let outer = vec![(x0 + w / 2.0, y0), (x0 + w, y0 + shoulder), (x0 + w - stem, y0 + shoulder), (x0 + w - stem, y1), (x0 + stem, y1), (x0 + stem, y0 + shoulder), (x0, y0 + shoulder)];
                let mut inner = inset_polygon(&outer, t);
                inner.reverse();
                shape(g, &[outer, inner]);
            }
            KeySymbol::Option => {
                // A line along the top's left, slanting down to run along
                // the foot to the right; a line apart along the top's right.
                let (a, b, c) = ((x0 + w * 0.36).round(), (x0 + w * 0.64).round(), (x0 + w * 0.6).round());
                let slant = t * ((b - a).powi(2) + h * h).sqrt() / h;
                bar(g, x0, y0, a, y0 + t);
                bar(g, b, y1 - t, x1, y1);
                bar(g, c.max((a + slant + t).round()), y0, x1, y0 + t);
                shape(g, &[vec![(a - slant, y0), (a, y0), (b + slant, y1), (b, y1)]]);
            }
            KeySymbol::Control => {
                // A caret across the box, as tall as three fifths of the
                // capitals and in the middle of them, its strokes as heavy
                // to the eye as the straight ones beside it: a slanting
                // line of a stem's width is spread over two pixels at 1×,
                // greyer (a small thin caret high over the line, the odd
                // one out of ⌃⌥⇧⌘: Opus's look, 2026-11-29).
                let t = slant_stroke(t, s);
                let half = w / 2.0;
                let tall = (h * 0.6).round();
                // (A little over the capitals' middle, as macOS sets it:
                // in their middle, it read as sitting low beside ⌥, ⇧, ⌘
                // and the arrows, its weight in its arms: Neon's look,
                // 2026-11-29.)
                let top = y0 + ((h - tall) * 0.25).round();
                let tip = top + (t / 2.0) * (half * half + tall * tall).sqrt() / half;
                shape(g, &[stroked(&[(x0 + t / 2.0, top + tall), (x0 + half, tip), (x1 - t / 2.0, top + tall)], t)]);
            }
            KeySymbol::Left | KeySymbol::Right => {
                // A shaft across the middle, on whole pixels, and a head
                // of two strokes at right angles to each other.
                let mid = ((y0 + y1) / 2.0 - t / 2.0).round();
                let head = (h * 0.42).round();
                let reach = t * std::f32::consts::FRAC_1_SQRT_2;
                let (tip, back) = if self == KeySymbol::Left { (x0 + reach, 1.0) } else { (x1 - reach, -1.0) };
                // (The shaft from the head's point to the box's far side.)
                let (l, r) = if self == KeySymbol::Left { (x0 + t, x1) } else { (x0, x1 - t) };
                bar(g, l, mid, r, mid + t);
                let c = mid + t / 2.0;
                shape(g, &[stroked(&[(tip + back * head, c - head), (tip, c), (tip + back * head, c + head)], t)]);
            }
            KeySymbol::Up | KeySymbol::Down => {
                let mid = ((x0 + x1) / 2.0 - t / 2.0).round();
                let head = (w * 0.5 - t / 2.0).round().max(2.0);
                let reach = t * std::f32::consts::FRAC_1_SQRT_2;
                let (tip, back) = if self == KeySymbol::Up { (y0 + reach, 1.0) } else { (y1 - reach, -1.0) };
                let (top, foot) = if self == KeySymbol::Up { (y0 + t, y1) } else { (y0, y1 - t) };
                bar(g, mid, top, mid + t, foot);
                let c = mid + t / 2.0;
                shape(g, &[stroked(&[(c - head, tip + back * head), (c, tip), (c + head, tip + back * head)], t)]);
            }
            KeySymbol::Minus => {
                // At the height of a plus's bar, as wide as the box.
                let y = (y1 - h * 0.47 - t / 2.0).round();
                bar(g, x0, y, x1, y + t);
            }
        }
        px(x0 / s)
    }
}

/// The point where the line through `a` going `da` meets the one through
/// `b` going `db` (None: they're parallel).
fn meet(a: (f32, f32), da: (f32, f32), b: (f32, f32), db: (f32, f32)) -> Option<(f32, f32)> {
    let cross = da.0 * db.1 - da.1 * db.0;
    if cross.abs() < 1e-6 {
        return None;
    }
    let k = ((b.0 - a.0) * db.1 - (b.1 - a.1) * db.0) / cross;
    Some((a.0 + k * da.0, a.1 + k * da.1))
}

/// The direction from `a` to `b`, a unit long.
fn heading(a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l = (dx * dx + dy * dy).sqrt().max(1e-6);
    (dx / l, dy / l)
}

/// The polygon `points` (closed) with each side moved `by` inwards, the
/// corners where the moved sides meet: its outline's inner edge.
fn inset_polygon(points: &[(f32, f32)], by: f32) -> Vec<(f32, f32)> {
    let n = points.len();
    // (Which way is in: by the polygon's winding on the screen.)
    let area: f32 = (0..n).map(|i| points[i].0 * points[(i + 1) % n].1 - points[(i + 1) % n].0 * points[i].1).sum();
    let k = by * area.signum();
    let side = |i: usize| heading(points[i], points[(i + 1) % n]);
    (0..n)
        .map(|i| {
            let (d0, d1) = (side((i + n - 1) % n), side(i));
            let a = (points[i].0 - d0.1 * k, points[i].1 + d0.0 * k);
            let b = (points[i].0 - d1.1 * k, points[i].1 + d1.0 * k);
            meet(a, d0, b, d1).unwrap_or(a)
        })
        .collect()
}

/// The outline of the open line through `points` drawn `width` wide:
/// square ends, mitred corners.
fn stroked(points: &[(f32, f32)], width: f32) -> Vec<(f32, f32)> {
    let n = points.len();
    let half = width / 2.0;
    let side = |sign: f32| -> Vec<(f32, f32)> {
        (0..n)
            .map(|i| {
                let off = |d: (f32, f32)| (points[i].0 - d.1 * half * sign, points[i].1 + d.0 * half * sign);
                if i == 0 {
                    off(heading(points[0], points[1]))
                } else if i == n - 1 {
                    off(heading(points[n - 2], points[n - 1]))
                } else {
                    let (d0, d1) = (heading(points[i - 1], points[i]), heading(points[i], points[i + 1]));
                    meet(off(d0), d0, off(d1), d1).unwrap_or_else(|| off(d0))
                }
            })
            .collect()
    };
    let mut outline = side(1.0);
    outline.extend(side(-1.0).into_iter().rev());
    outline
}

thread_local! {
    static LIFTS: std::cell::RefCell<std::collections::HashMap<char, f32>> = Default::default();
}

/// How far down (in points) to set a key symbol about as tall as the
/// capitals (⇧ ⌘ ↵ ⌫ ⏏) so it stands on their line, by its outline: its
/// face may set it a pixel off (Noto's ⇧ is one low). Smaller ones
/// (← ⌥ ⌃ ⇥) and letters sit as their face has them. Kept per symbol.
fn symbol_lift(g: &Painter, part: &str, font: &Font) -> f32 {
    let mut chars = part.chars();
    let (Some(ch), None) = (chars.next(), chars.next()) else { return 0.0 };
    if ch.is_ascii() {
        return 0.0;
    }
    if let Some(lift) = LIFTS.with(|l| l.borrow().get(&ch).copied()) {
        return lift;
    }
    let ts = g.text_system().clone();
    let size = px(PLAIN_SIZE);
    let run = TextRun { len: part.len(), font: font.clone(), color: Hsla::default(), background_color: None, underline: None, strikethrough: None, size: None };
    // The face it comes from (a fallback, often).
    let line = ts.shape_line(SharedString::from(part.to_owned()), size, &[run], None);
    let lift = match (line.runs.first().map(|r| ts.typographic_bounds(r.font_id, size, ch)), ts.typographic_bounds(ts.resolve_font(font), size, 'H')) {
        // (Bounds rise from the baseline: their origin is the foot.)
        (Some(Ok(g)), Ok(h)) if (g.size.height - h.size.height).abs() <= px(2.0) => f32::from(g.origin.y - h.origin.y),
        _ => 0.0,
    };
    LIFTS.with(|l| l.borrow_mut().insert(ch, lift));
    lift
}

/// The keys split so each symbol (⌘ ⇧ ↑ ⌫ …) is laid out on its own.
fn combo_parts(label: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut run = String::new();
    for ch in label.chars() {
        if ch.is_ascii() {
            run.push(ch);
        } else {
            if !run.is_empty() {
                parts.push(std::mem::take(&mut run));
            }
            parts.push(ch.to_string());
        }
    }
    if !run.is_empty() {
        // (A key named after the run's last `+` or space is its own part,
        // as `combo_split` makes it for a menu's column: "Ctrl+-" draws
        // its minus as `KeySymbol::Minus` there and here alike, not the
        // face's hair-thin hyphen: Neon's review, 2026-11-28.)
        let (mods, key) = combo_split(&run);
        if !mods.is_empty() && KeySymbol::of(key).is_some() {
            parts.push(mods.to_owned());
            parts.push(key.to_owned());
        } else {
            parts.push(run);
        }
    }
    parts
}

/// A soft shadow under a panel floating over everything (the command
/// palette, the shortcuts sheet): rings of the look's drop shadow, each
/// a point wider and fainter, a little lower.
pub fn soft_shadow(g: &mut Painter, r: Bounds<Pixels>, palette: &Palette) {
    let [red, green, blue, alpha] = palette.drop_shadow;
    for i in 1..=6u32 {
        let a = (alpha as u32 * (26 - i * 4) / 40) as u8;
        let grow = px(i as f32);
        let ring = snap(g, Bounds::from_corners(point(r.left() - grow, r.top() - grow + grow * 0.5), point(r.right() + grow, r.bottom() + grow + grow * 0.5)));
        g.paint_quad(olo_interface::fill(ring, c([red, green, blue, a])).corner_radii(px(4.0 + i as f32)));
    }
}

/// The height of a list row of two lines: a name, and a smaller line
/// under it (an IMAP account over its server, a screen over whose it is).
pub const TWO_LINE_ROW: f32 = 2.0 * crate::metrics::LIST_ROW - 4.0;

/// How far each line of a [`TWO_LINE_ROW`] cell is drawn toward the
/// other from the middle of its half, so the two read as one item.
const TWO_LINE_PULL: f32 = 2.0;

/// The vertical centres of the two lines of a [`TWO_LINE_ROW`] cell, for
/// [`label_fit`]: the first line, then the second.
pub fn two_line_centres(cell: Bounds<Pixels>) -> (Pixels, Pixels) {
    let half = cell.size.height / 2.0;
    (cell.top() + half / 2.0 + px(TWO_LINE_PULL), cell.top() + half * 1.5 - px(TWO_LINE_PULL))
}

/// [`label`] cut short with "…" to fit `max_width` ([`fit`]).
#[allow(clippy::too_many_arguments)]
pub fn label_fit(g: &mut Painter, x: Pixels, center_y: Pixels, align: Align, text: impl Into<SharedString>, font_size: f32, font: Font, color: Hsla, max_width: Pixels) -> Bounds<Pixels> {
    let text = text.into();
    // (Shaped once when it fits, as nearly everything does: a table's
    // screen of cells is 1,500 of them.)
    let run = TextRun { len: text.len(), font: font.clone(), color, background_color: None, underline: None, strikethrough: None, size: None };
    let line = g.text_system().shape_line(text.clone(), px(font_size), &[run], None);
    if line.width <= max_width.max(px(0.0)) {
        return paint_label(g, x, center_y, align, text, font_size, line);
    }
    let shown = fit(g, text.clone(), font_size, &font, max_width.max(px(0.0)));
    let at = label(g, x, center_y, align, shown, font_size, font, color);
    // Its whole, in a tip for the pointer resting on it.
    g.note_cut(text, at);
    at
}

/// [`label`] cut in its middle with "…" to fit `max_width` ([`fit_middle`]),
/// preserving both the start and end of host/screen names and recording the
/// full text for hover tooltips.
#[allow(clippy::too_many_arguments)]
pub fn label_fit_middle(g: &mut Painter, x: Pixels, center_y: Pixels, align: Align, text: impl Into<SharedString>, font_size: f32, font: Font, color: Hsla, max_width: Pixels) -> Bounds<Pixels> {
    let text = text.into();
    let max_w = max_width.max(px(0.0));
    let run = TextRun { len: text.len(), font: font.clone(), color, background_color: None, underline: None, strikethrough: None, size: None };
    let line = g.text_system().shape_line(text.clone(), px(font_size), &[run], None);
    if line.width <= max_w {
        return paint_label(g, x, center_y, align, text, font_size, line);
    }
    let shown = fit_middle_overflow_with(g.text_system(), &text, font_size, &font, max_w);
    let at = label(g, x, center_y, align, shown, font_size, font, color);
    g.note_cut(text, at);
    at
}

/// [`label`] of a file's name, cut to fit `max_width` in its stem's middle
/// with its extension whole ("scre…471.png": the end of its stem and its
/// kind are what tell one file from the next, and a cut at the end, or in
/// the middle of the whole, loses the one or the other), its whole in a
/// tip for the pointer resting on it.
#[allow(clippy::too_many_arguments)]
pub fn label_fit_name(g: &mut Painter, x: Pixels, center_y: Pixels, align: Align, text: impl Into<SharedString>, font_size: f32, font: Font, color: Hsla, max_width: Pixels) -> Bounds<Pixels> {
    label_distinct_name(g, x, center_y, align, text.into(), font_size, font, color, max_width, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn label_distinct_name(
    g: &mut Painter,
    x: Pixels,
    center_y: Pixels,
    align: Align,
    text: SharedString,
    font_size: f32,
    font: Font,
    color: Hsla,
    max_width: Pixels,
    difference: Option<&olo_kit_base::names::Difference>,
) -> Bounds<Pixels> {
    let max_w = max_width.max(px(0.0));
    let run = |len| TextRun { len, font: font.clone(), color, background_color: None, underline: None, strikethrough: None, size: None };
    let line = g.text_system().shape_line(text.clone(), px(font_size), &[run(text.len())], None);
    if line.width <= max_w {
        return paint_label(g, x, center_y, align, text, font_size, line);
    }
    let shown: SharedString = {
        let system = g.text_system();
        let fits = |cand: &str| system.shape_line(cand.to_owned().into(), px(font_size), &[run(cand.len())], None).width <= max_w;
        match difference {
            Some(hint) => hint.shorten(&text, None, fits),
            None => fit_name_overflow_chars(&text, fits),
        }
        .into()
    };
    let at = label(g, x, center_y, align, shown, font_size, font.clone(), color);
    g.note_cut(text, at);
    at
}

/// A file's name as [`label_fit_name`] draws it in `max_width` (whole where it fits), and
/// how wide that is: for a box as wide as what is drawn in it, where what follows the name
/// sits right after it (Olo Agent Armada's attached files: a name, then its size). A box as
/// wide as the room left a cut name short of its end, the size floating off it.
pub fn fit_name_width(text: &str, font_size: f32, font: Font, max_width: f32) -> (SharedString, f32) {
    let width = |t: &str| f32::from(text_width(t.to_owned(), font_size, font.clone()));
    let whole = width(text);
    if whole <= max_width {
        return (text.to_owned().into(), whole.ceil());
    }
    let shown = fit_name_overflow_chars(text, |cand| width(cand) <= max_width);
    let shown_w = width(&shown).ceil();
    (shown.into(), shown_w)
}

/// [`label_fit`] for a sentence: cut where a word ends ([`fit_words`]).
#[allow(clippy::too_many_arguments)]
pub fn label_fit_words(g: &mut Painter, x: Pixels, center_y: Pixels, align: Align, text: impl Into<SharedString>, font_size: f32, font: Font, color: Hsla, max_width: Pixels) -> Bounds<Pixels> {
    let text = text.into();
    let shown = fit_words(g, text.clone(), font_size, &font, max_width.max(px(0.0)));
    let cut = shown != text;
    let at = label(g, x, center_y, align, shown, font_size, font, color);
    if cut {
        // Its whole, in a tip for the pointer resting on it.
        g.note_cut(text, at);
    }
    at
}

/// [`label`] in runs (colours, what a search found marked behind): one
/// line, the capitals centred on `center_y`, the baseline on a pixel.
pub fn label_runs(g: &mut Painter, x: Pixels, center_y: Pixels, align: Align, text: SharedString, font_size: f32, runs: &[TextRun]) -> Bounds<Pixels> {
    let line = g.text_system().shape_line(text.clone(), px(font_size), runs, None);
    let left = label_left(g, x, line.width, align);
    let baseline = snap_coord(g, center_y + px(font_size * CAP_HEIGHT / 2.0));
    let top = baseline - line.ascent;
    let height = line.ascent + line.descent;
    let _ = line.paint_background(point(left, top), height, g);
    let _ = line.paint(point(left, top), height, g);
    let at = Bounds { origin: point(left, top), size: size(line.width, height) };
    crate::review::text(g, at, baseline, &text, font_size);
    note_if_clipped(g, text, at);
    at
}

/// [`label_runs`] cut short with "…" (in the last run's look) to fit
/// `max_width`.
pub fn label_runs_fit(g: &mut Painter, x: Pixels, center_y: Pixels, align: Align, text: SharedString, font_size: f32, runs: &[TextRun], max_width: Pixels) -> Bounds<Pixels> {
    let max_width = max_width.max(px(0.0));
    let line = g.text_system().shape_line(text.clone(), px(font_size), runs, None);
    if line.width <= max_width || runs.is_empty() {
        return label_runs(g, x, center_y, align, text, font_size, runs);
    }
    let ellipsis_run = |r: &TextRun| TextRun { len: "…".len(), background_color: None, ..r.clone() };
    let ellipsis = g.text_system().shape_line("…".into(), px(font_size), &[ellipsis_run(&runs[0])], None).width;
    let mut end = line.index_for_x(max_width - ellipsis).unwrap_or(text.len());
    loop {
        let cut = text[..end].trim_end();
        // The runs as far as the cut, then the ellipsis.
        let mut cut_runs: Vec<TextRun> = Vec::new();
        let mut at = 0;
        for r in runs {
            if at >= cut.len() {
                break;
            }
            let len = r.len.min(cut.len() - at);
            cut_runs.push(TextRun { len, ..r.clone() });
            at += r.len;
        }
        let last = cut_runs.last().cloned().unwrap_or_else(|| runs[0].clone());
        cut_runs.push(ellipsis_run(&last));
        let shown: SharedString = format!("{cut}…").into();
        let width = g.text_system().shape_line(shown.clone(), px(font_size), &cut_runs, None).width;
        if end == 0 || width <= max_width {
            let at = label_runs(g, x, center_y, align, shown, font_size, &cut_runs);
            g.note_cut(text, at);
            return at;
        }
        end = text[..end].char_indices().next_back().map_or(0, |(i, _)| i);
    }
}

/// A list's selection over `ground` (its rows' ground): the selection's
/// colour where the list has the keyboard; where it hasn't (its window
/// not in front, or the keyboard in a field or a pane beside it), in a
/// light look as light but with half its colour, as a list out of focus
/// greys, and in a dark look halfway back to the ground. So the one place
/// typing goes is the one in full colour, and the other still stands out.
/// (A third of the way back in both was a step of a few levels on a light
/// panel, where the light look's selection, made for white lists, is
/// already pale, and as strong as a focused one on a dark panel: Opus's
/// look at Rex's sidebar, whose keyboard is never its own.) Its rows keep
/// their own words' colours on it: [`selection_text`].
pub fn selection_ground(palette: &Palette, ground: olo_theme::Rgba, focused: bool) -> olo_theme::Rgba {
    let sel = palette.list_selected_background;
    if focused {
        sel
    } else if palette.mode == olo_theme::ThemeMode::Dark {
        olo_theme::mix(sel, ground, 0.5)
    } else {
        // (From the ground towards the look's highlight until it is
        // `UNFOCUSED_STEP` lightness units under it: the light selection,
        // made for white lists, is a step of two or three on a panel. On
        // a white list it stays paler than the focused selection.)
        let lightness = |c: olo_theme::Rgba| {
            let y = olo_theme::luminance(c);
            116.0 * if y > 0.008856 { y.cbrt() } else { 7.787 * y + 16.0 / 116.0 } - 16.0
        };
        let (target, toward) = (lightness(ground) - UNFOCUSED_STEP, palette.menu_selected_background);
        let (mut near, mut far) = (0.0f32, 1.0f32);
        for _ in 0..12 {
            let t = (near + far) / 2.0;
            if lightness(olo_theme::mix(ground, toward, t)) > target { near = t } else { far = t }
        }
        olo_theme::mix(ground, toward, far)
    }
}

/// How far under its ground a light look's selection without the keyboard
/// is, in CIE lightness: about what Opus's look measured a selection needs
/// on a panel to be seen at 1× (`selection_ground`).
const UNFOCUSED_STEP: f32 = 6.0;

/// The words on a selected row ([`selection_ground`]): the selection's
/// own colour where the list has the keyboard, the row's own (`own`)
/// where it hasn't, so a state's colour on it (Rex's orange "Waiting")
/// isn't lost on the row the person is looking at.
pub fn selection_text(palette: &Palette, own: olo_theme::Rgba, focused: bool) -> olo_theme::Rgba {
    if focused { palette.list_selected_item_text } else { own }
}

/// Selection over `r`, for a thing selected in place with nothing round
/// it (a part of a bar, a cell flush with its neighbours): the list's
/// selection colour, see-through, and its edge hairline just inside.
/// Paint it after the thing's ground and before its text.
pub fn selection_wash(g: &mut Painter, r: Bounds<Pixels>, palette: &Palette) {
    fill_rect(g, r, c(palette.list_selected_background).opacity(0.7));
    frame_rect(g, r, c(palette.selection_edge()));
}

/// The plate a selected picture, swatch or preview sits on: a rounded
/// ground in the selection's colours, `metrics::SELECTION_PAD` beyond `r`
/// all round. Paint it before the thing, as Tracker
/// sets a selected icon on its highlight.
pub fn selection_plate(g: &mut Painter, r: Bounds<Pixels>, palette: &Palette) {
    let r = snap(g, r.dilate(px(olo_kit_base::metrics::SELECTION_PAD)));
    g.paint_quad(olo_interface::fill(r, c(palette.list_selected_background)).corner_radii(px(olo_kit_base::metrics::CARD_RADIUS)).border_widths(hairline(g)).border_color(c(palette.selection_edge())));
}

/// The ground of a group that is current as a whole (Deskbar's workspace
/// showing): a BListView selection as big as the group, its heading and
/// rows together. It is `under`, the ground it sits on, taken most of the
/// way to the selection's, so the rows in it still mark their own focus,
/// hover and separators (shading this ground as they would `under`); a
/// row chosen inside it takes the menu's selection, which stands out on
/// it where the list's would not. Edge it with [`lit_edges`].
pub fn lit_ground(palette: &Palette, under: olo_theme::Rgba) -> olo_theme::Rgba {
    olo_theme::mix(under, palette.list_selected_background, 0.7)
}

/// A lit group's edges (see [`lit_ground`]): a hairline in the
/// selection's edge colour across the top and bottom of `r`, its sides
/// running off the panel's. Paint them after its rows, whose fills and
/// separators would cover the bottom one.
pub fn lit_edges(g: &mut Painter, r: Bounds<Pixels>, palette: &Palette) {
    let edge = c(palette.selection_edge());
    hline(g, r.left(), r.right(), r.top(), edge);
    hline_above(g, r.left(), r.right(), r.bottom(), edge);
}

/// Where the line of `font_size` text whose capitals are centred on
/// `center_y` has its baseline, on a device pixel: for setting other
/// things (a count, a smaller time) on that line.
pub fn baseline_at(g: &Painter, center_y: Pixels, font_size: f32) -> Pixels {
    snap_coord(g, center_y + px(font_size * CAP_HEIGHT / 2.0))
}

/// The baseline of a paragraph's line `line_height` tall whose top is
/// `top`, in `font` at `font_size`: where the text system sets the line's
/// words (its ascent and descent in the middle of the line, the glyphs on
/// the device pixel at or above, `Painter::paint_glyph`). A label drawn
/// on it ([`label_on_baseline`]) stands on the same line as text set as a
/// paragraph beside it, at every scale: centred as labels are, a link
/// among an event's facts was a pixel off them at 1.75× (Calendar's
/// preview, `LinkButton::line`).
pub fn paragraph_baseline(g: &Painter, top: Pixels, line_height: f32, font_size: f32, font: Font) -> Pixels {
    paragraph_baseline_with(g.text_system(), g.scale_factor(), top, line_height, font_size, font)
}

/// [`paragraph_baseline`], where there's no painter: with the window's
/// text system and scale (what a row's words are dropped by to their
/// buttons' labels, `Button::words_drop`, as it is laid out; a test that
/// reads a paragraph's line from where the layout put it).
pub fn paragraph_baseline_with(text_system: &olo_interface::WindowTextSystem, scale: f32, top: Pixels, line_height: f32, font_size: f32, font: Font) -> Pixels {
    let run = TextRun { len: 1, font, color: Hsla::default(), background_color: None, underline: None, strikethrough: None, size: None };
    let line = text_system.shape_line(SharedString::from("H"), px(font_size), &[run], None);
    let at = f32::from(top + (px(line_height) + line.ascent - line.descent) / 2.0);
    px(((at * scale * 64.0).round() / 64.0).floor() / scale)
}

/// One line of text on `baseline` (beside a label of another size, on
/// the baseline it was drawn on), `x` its left, centre or right.
#[allow(clippy::too_many_arguments)]
pub fn label_on_baseline(g: &mut Painter, x: Pixels, baseline: Pixels, align: Align, text: impl Into<SharedString>, font_size: f32, font: Font, color: Hsla) -> Bounds<Pixels> {
    label(g, x, baseline - px(font_size * CAP_HEIGHT / 2.0), align, text, font_size, font, color)
}

/// [`label_on_baseline`] cut short with "…" to fit `max_width` ([`label_fit`]:
/// its whole in a tip for the pointer resting on it).
#[allow(clippy::too_many_arguments)]
pub fn label_on_baseline_fit(g: &mut Painter, x: Pixels, baseline: Pixels, align: Align, text: impl Into<SharedString>, font_size: f32, font: Font, color: Hsla, max_width: Pixels) -> Bounds<Pixels> {
    label_fit(g, x, baseline - px(font_size * CAP_HEIGHT / 2.0), align, text, font_size, font, color, max_width)
}

/// How tall a [`pill`] of `font_size` text is.
pub fn pill_height(font_size: f32) -> f32 {
    (font_size + 5.0).round()
}

/// How wide a [`pill`] saying `text` is.
pub fn pill_width(text: &str, font_size: f32, font: &Font) -> f32 {
    let h = pill_height(font_size);
    (f32::from(text_width(text.to_owned(), font_size, font.clone())) + h * 0.9).max(h).round()
}

/// A conversation's day heading's pill ("Today", "Yesterday"), Phone's
/// and Telegram's: its ground and its words. White on a grey dark enough
/// to read, 4.9 : 1 in the light look (a lighter grey was 2.1 : 1, found
/// by a second look, 2026-11-19); light grey on a darker one in the dark.
pub fn day_pill(p: &Palette) -> (Hsla, Hsla) {
    if p.mode == olo_theme::ThemeMode::Dark {
        (c(olo_theme::mix(p.document_text, p.document_background, 0.75)).opacity(0.85), c([235, 235, 235, 255]))
    } else {
        (c(olo_theme::mix(p.document_text, p.document_background, 0.28)).opacity(0.85), c([255, 255, 255, 255]))
    }
}

/// A short tag in a pill (a badge, a count), its left edge at `x` and
/// centred on `cy`, on device pixels. Returns where it is.
#[allow(clippy::too_many_arguments)]
pub fn pill(g: &mut Painter, x: Pixels, cy: Pixels, text: &str, font_size: f32, font: Font, fill: Hsla, ink: Hsla) -> Bounds<Pixels> {
    let (w, h) = (pill_width(text, font_size, &font), pill_height(font_size));
    let r = snap(g, Bounds { origin: point(x, cy - px(h / 2.0)), size: size(px(w), px(h)) });
    g.paint_quad(olo_interface::fill(r, fill).corner_radii(r.size.height / 2.0));
    label(g, r.center().x, r.center().y, Align::Center, text.to_owned(), font_size, font, ink);
    r
}

/// The room either side of a [`tag`]'s word.
fn tag_pad(font_size: f32) -> f32 {
    (pill_height(font_size) * 0.45).round()
}

/// How wide a [`tag`] saying `text` is.
pub fn tag_width(text: &str, font_size: f32, font: &Font) -> f32 {
    (f32::from(text_width(text.to_owned(), font_size, font.clone())) + 2.0 * tag_pad(font_size)).ceil()
}

/// A word in a pill (`widgets::Tag`), its left edge at `x` and centred
/// on `cy`: as a [`pill`], but the word a fixed room in from the left,
/// not centred, so tags set one above another line their words up at
/// every scale. Returns where it is.
#[allow(clippy::too_many_arguments)]
pub fn tag(g: &mut Painter, x: Pixels, cy: Pixels, text: &str, font_size: f32, font: Font, fill: Hsla, ink: Hsla) -> Bounds<Pixels> {
    let (w, h) = (tag_width(text, font_size, &font), pill_height(font_size));
    let r = snap(g, Bounds { origin: point(x, cy - px(h / 2.0)), size: size(px(w), px(h)) });
    g.paint_quad(olo_interface::fill(r, fill).corner_radii(r.size.height / 2.0));
    label(g, r.left() + px(tag_pad(font_size)), r.center().y, Align::Left, text.to_owned(), font_size, font, ink);
    r
}

/// A [`pill`] whose text sits on `baseline` (a count beside a label of
/// another size: centring each on one middle leaves them a pixel apart
/// at some scales).
#[allow(clippy::too_many_arguments)]
pub fn pill_on_baseline(g: &mut Painter, x: Pixels, baseline: Pixels, text: &str, font_size: f32, font: Font, fill: Hsla, ink: Hsla) -> Bounds<Pixels> {
    let (w, h) = (pill_width(text, font_size, &font), pill_height(font_size));
    let cy = baseline - px(font_size * CAP_HEIGHT / 2.0);
    let r = snap(g, Bounds { origin: point(x, cy - px(h / 2.0)), size: size(px(w), px(h)) });
    g.paint_quad(olo_interface::fill(r, fill).corner_radii(r.size.height / 2.0));
    label_on_baseline(g, r.center().x, baseline, Align::Center, text.to_owned(), font_size, font, ink);
    r
}

/// How wide a count's disc `height` tall is for `figures` in bold
/// `font_size` (a tab's count, a segment's): round for one figure, longer
/// by each figure more, so the room at its ends is a lone figure's.
pub fn count_width(figures: &str, height: f32, font_size: f32) -> f32 {
    let bold = ui_font(FontWeight::BOLD);
    let wide = |t: &str| f32::from(text_width(t.to_owned(), font_size, bold.clone()));
    (height + wide(figures) - wide("0")).max(height).ceil()
}

/// A count beside a name (a tab's, a segment's): `figures` in bold
/// `font_size`, in a disc `height` tall and [`count_width`] wide, its left
/// edge at `x` and its middle on `caps_middle` (the middle of the name's
/// capitals), on device pixels; the figures in the disc's middle by their
/// own height, as [`label`] centres capitals (figures have no descender).
/// `line` is the top and foot of the row it is in: the disc is a box of
/// its own that tall to the layout review, which would else hold the
/// smaller figures to the name's baseline, where they sit low in the disc
/// (Agent Armada's tabs had a point more of the disc over a figure than
/// under it, Ben, 2026-12-10). Returns where the disc is.
#[allow(clippy::too_many_arguments)]
pub fn count(g: &mut Painter, x: Pixels, caps_middle: Pixels, figures: &str, height: f32, font_size: f32, fill: Hsla, ink: Hsla, line: (Pixels, Pixels)) -> Bounds<Pixels> {
    let w = count_width(figures, height, font_size);
    let disc = snap_centred(g, point(x + px(w / 2.0), caps_middle), w, height);
    g.paint_quad(olo_interface::fill(disc, fill).corner_radii(disc.size.height / 2.0));
    crate::review::fill(g, disc);
    crate::review::container(g, Bounds::from_corners(point(disc.left(), line.0), point(disc.right(), line.1)));
    label(g, disc.center().x, disc.center().y, Align::Center, figures.to_owned(), font_size, ui_font(FontWeight::BOLD), ink);
    disc
}

/// A card's colours: the gutter it sits
/// in, the card, its edge, a well in it, the card under the pointer, and
/// text on it (the document's, and quieter).
#[derive(Clone, Copy, Debug)]
pub struct CardInk {
    pub gutter: Hsla,
    pub card: Hsla,
    pub edge: Hsla,
    pub well: Hsla,
    pub hover: Hsla,
    pub text: Hsla,
    pub dim: Hsla,
}

/// The gutter and card colours: in light mode a card is the paper on a
/// slightly darker gutter, in dark mode a little lighter than its paper.
pub fn card_paper(palette: &Palette) -> (Rgba, Rgba) {
    let paper = palette.document_background;
    let ink = palette.document_text;
    if palette.mode == olo_theme::ThemeMode::Dark { (paper, olo_theme::mix(paper, ink, 0.055)) } else { (olo_theme::mix(paper, ink, 0.045), paper) }
}

pub fn card_ink(palette: &Palette) -> CardInk {
    let (gutter, card) = card_paper(palette);
    let ink = palette.document_text;
    let dark = palette.mode == olo_theme::ThemeMode::Dark;
    let see = |a: f32| c([ink[0], ink[1], ink[2], (a * 255.0).round() as u8]);
    CardInk {
        gutter: c(gutter),
        card: c(card),
        edge: c(olo_theme::mix(card, ink, if dark { 0.09 } else { 0.13 })),
        well: see(if dark { 0.06 } else { 0.05 }),
        hover: c(olo_theme::mix(card, ink, 0.025)),
        text: c(ink),
        dim: see(0.52),
    }
}

/// A card's paper over its shadow (a dashboard's card, a note in
/// Notifications' history): lifted a
/// little more under the pointer (`hover`), in the selection's colours
/// and lifted more when `selected`.
pub fn card(g: &mut Painter, r: Bounds<Pixels>, palette: &Palette, hover: bool, selected: bool) {
    let ink = card_ink(palette);
    let r = snap(g, r);
    let radius = px(olo_kit_base::metrics::CARD_RADIUS);
    let dark = palette.mode == olo_theme::ThemeMode::Dark;
    let (y, blur, a) = if selected { (2.0, 10.0, if dark { 110 } else { 40 }) } else { (1.0, 4.0, if dark { 70 } else { 22 }) };
    let shadow = olo_interface::BoxShadow { color: c([0, 0, 0, a]), offset: point(px(0.0), px(y)), blur_radius: px(blur / 2.0), spread_radius: px(0.0) };
    g.paint_shadows(r, olo_interface::Corners::all(radius), &[shadow]);
    let (fill, edge) = if selected { (c(palette.list_selected_background), c(palette.selection_edge())) } else { (if hover { ink.hover } else { ink.card }, ink.edge) };
    g.paint_quad(olo_interface::fill(r, fill).corner_radii(radius).border_widths(hairline(g)).border_color(edge));
}

/// `n` with commas between its thousands ("12,345").
pub fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// A reading rounded to one decimal place in the current language.
pub fn decimal(v: f64) -> String {
    let value = format!("{v:.1}");
    match crate::words::current().code {
        "de" | "es" | "fr" | "it" | "nl" | "pt-BR" | "ru" => value.replace('.', ","),
        _ => value,
    }
}

/// A rubber-band selection rectangle (Tracker, desktop, any list): a
/// one-pixel navigation-blue frame over a faint tint of the same colour.
pub fn selection_band(g: &mut Painter, r: Bounds<Pixels>, palette: &Palette) {
    let r = snap(g, r);
    let [red, green, blue, _] = palette.keyboard_navigation;
    fill_rect(g, r, c([red, green, blue, 40]));
    frame_rect(g, r, c(palette.keyboard_navigation));
}

/// Where something that goes round once every `period` seconds is, in
/// what `g` draws: how far round, from 0 up to 1, at the moment its
/// window's clock last ticked (`Painter::moment`), so whatever turns in
/// a window turns together, and is the same picture drawn again between
/// ticks. (Taken in `f64` and modulo a turn before it's cast: in `f32`
/// the seconds had no fraction left after about 117 days, and a ring
/// stood still while it asked to be drawn again.)
pub fn turned(g: &Painter, period: f64) -> f32 {
    (g.moment().as_secs_f64() / period).fract() as f32
}

/// The side of the box a small [`spinner`] turns in, beside a line of
/// text (a dialog's "Signing in…"): its radius is half of it.
pub const SPINNER_SIZE: f32 = 16.0;

/// A busy spinner round `center`,
/// `radius` points: an arc three points wide that turns and breathes.
/// It moves: drawn at the window's clock's moment ([`turned`]), it asks
/// to be drawn again a sixtieth of a second on itself, which the window
/// does only while it can be seen (`Painter::paint_again_within`), so no
/// caller can leave it standing. (Preview's rich view drew one while its
/// page was laid out and never asked: it turned only as the layout drew
/// it again, by the time now; by the clock's moment, it stood still.)
pub fn spinner(g: &mut Painter, center: Point<Pixels>, radius: f32, color: Hsla) {
    let t = g.moment().as_secs_f64();
    let r = radius - 2.0;
    // (A turn a second, and a breath every 2π seconds: each taken
    // modulo its own period in `f64` before it's cast, for the reason
    // [`turned`] gives.)
    let (mut start, mut sweep) = ((t.fract() * std::f64::consts::TAU) as f32, 240f32.to_radians() * (t % std::f64::consts::TAU).sin() as f32);
    if sweep < 0.0 {
        start += sweep;
        sweep = -sweep;
    }
    g.paint_sector(center, px(r - 1.5), px(r + 1.5), start, sweep.max(0.05), color);
    g.paint_again_within(1.0 / 60.0);
}

/// Black or white, whichever reads on `fill`.
pub fn ink_on(fill: Rgba) -> Hsla {
    let l = 0.2126 * fill[0] as f32 + 0.7152 * fill[1] as f32 + 0.0722 * fill[2] as f32;
    if l > 150.0 { c([20, 20, 20, 255]) } else { c([255, 255, 255, 255]) }
}

/// A rounded tile in `fill` with `letter` on it, filling `r`: the icon
/// of something that has a colour but no icon of its own (a website, a
/// contact). Lit along its top, edged a
/// shade darker.
pub fn monogram(g: &mut Painter, r: Bounds<Pixels>, letter: &str, fill: Rgba) {
    // The letter centred where `r` is (as a label beside it is), not on
    // the tile snapped to the grid, half a pixel away; it's the tile's,
    // as an icon's picture is (not set on the baseline of text beside it,
    // in another size).
    let middle = r.center();
    let r = snap(g, r);
    crate::review::own_grid(g, r);
    let radius = (f32::from(r.size.height) * 0.22).round();
    g.paint_quad(olo_interface::fill(r, c(fill)).corner_radii(px(radius)).border_widths(hairline(g)).border_color(tint(fill, 1.25)));
    hline(g, r.left() + px(radius), r.right() - px(radius), r.top() + px(1.0), tint(fill, 0.7));
    let size = (f32::from(r.size.height) * 0.62).round();
    label(g, middle.x, middle.y, Align::Center, letter.to_owned(), size, ui_font(FontWeight::BOLD), ink_on(fill));
}

/// A stop sign filling `r` (square, on the device grid): what failed,
/// as a BAlert's stop icon, small (a notification's title, a row).
pub fn stop_mark(g: &mut Painter, r: Bounds<Pixels>, palette: &Palette) {
    let side = f32::from(r.size.width.min(r.size.height));
    let r = snap_centred(g, r.center(), side, side);
    let (m, h) = (r.center(), side / 2.0 - 0.5);
    let corner = h / (std::f32::consts::PI / 8.0).cos();
    let corners: Vec<Point<Pixels>> = (0..8)
        .map(|k| {
            let a = std::f32::consts::PI / 8.0 + k as f32 * std::f32::consts::PI / 4.0;
            point(m.x + px(corner * a.cos()), m.y + px(corner * a.sin()))
        })
        .collect();
    let outline = |mut path: olo_interface::PathBuilder| {
        path.move_to(corners[0]);
        for p in &corners[1..] {
            path.line_to(*p);
        }
        path.close();
        path.build().ok()
    };
    if let Some(path) = outline(olo_interface::PathBuilder::fill()) {
        g.paint_path(path, c(palette.failure));
    }
    if let Some(path) = outline(olo_interface::PathBuilder::stroke(px(1.0))) {
        g.paint_path(path, tint(palette.failure, 1.3));
    }
    let ink = ink_on(palette.failure);
    let w = (side * 0.15).max(1.5);
    let bar = Bounds::from_corners(point(m.x - px(w / 2.0), m.y - px(h * 0.6)), point(m.x + px(w / 2.0), m.y + px(h * 0.12)));
    g.paint_quad(olo_interface::fill(bar, ink).corner_radii(px(w / 2.0)));
    g.paint_sector(point(m.x, m.y + px(h * 0.45)), px(0.0), px(w * 0.6), 0.0, std::f32::consts::TAU, ink);
}

/// BOutlineListView's latch: a small solid triangle centred in `r`,
/// pointing right while its group is folded and down while open.
pub fn latch(g: &mut Painter, r: Bounds<Pixels>, open: bool, color: Hsla) {
    let m = snap_centred(g, r.center(), 8.0, 8.0).center();
    // (Its flat side on a device pixel's edge, its point 4.5 from it: 2
    // points from the middle fell between pixels at 1.25× and 1.75×, a
    // pale fringe along it.)
    let pts = if open {
        let top = snap_coord(g, m.y - px(2.0));
        [point(m.x - px(4.0), top), point(m.x + px(4.0), top), point(m.x, top + px(4.5))]
    } else {
        let left = snap_coord(g, m.x - px(2.0));
        [point(left, m.y - px(4.0)), point(left + px(4.5), m.y), point(left, m.y + px(4.0))]
    };
    let mut path = olo_interface::PathBuilder::fill();
    path.move_to(pts[0]);
    path.line_to(pts[1]);
    path.line_to(pts[2]);
    path.close();
    if let Ok(path) = path.build() {
        g.paint_path(path, color);
    }
}

/// A small solid triangle centred in `r`, pointing left (back) or right
/// (on): what steps through months, pages, weeks.
pub fn arrow(g: &mut Painter, r: Bounds<Pixels>, left: bool, color: Hsla) {
    let m = snap_centred(g, r.center(), 8.0, 8.0).center();
    let at = |x: f32, y: f32| point(m.x + px(if left { -x } else { x }), m.y + px(y));
    let mut path = olo_interface::PathBuilder::fill();
    path.move_to(at(-2.0, -4.0));
    path.line_to(at(2.5, 0.0));
    path.line_to(at(-2.0, 4.0));
    path.close();
    if let Ok(path) = path.build() {
        g.paint_path(path, color);
    }
}

/// How [`rule`] draws its line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// A device pixel thick.
    Hairline,
    /// A dark line over a light one, cut into the ground (BeOS's
    /// separators): `color` over the palette's shine.
    Etched,
    /// Two points thick.
    Bold,
    /// A device pixel in three.
    Dotted,
    /// Round dots two points across, six apart.
    Dots,
}

/// A rule from `x0` to `x1` with its middle at `y`, in `color` (a
/// divider among widgets, a heading's line), every part on whole device
/// pixels at any scale.
pub fn rule(g: &mut Painter, x0: Pixels, x1: Pixels, y: Pixels, how: Rule, color: Hsla, palette: &Palette) {
    let scale = g.scale_factor();
    let one = hairline(g);
    let snap = |v: Pixels| px((f32::from(v) * scale).round() / scale);
    let (x0, x1, y) = (snap(x0), snap(x1), snap(y));
    if x1 <= x0 {
        return;
    }
    match how {
        Rule::Hairline => hline(g, x0, x1, y, color),
        Rule::Etched => {
            hline(g, x0, x1, y - one, color);
            hline(g, x0, x1, y, c(palette.shine));
        }
        Rule::Bold => fill_rect(g, Bounds::from_corners(point(x0, y - px(1.0)), point(x1, y + px(1.0))), color),
        Rule::Dotted => {
            let step = one * 3.0;
            let mut x = x0;
            while x < x1 {
                fill_rect(g, Bounds::new(point(x, y), size(one, one)), color);
                x += step;
            }
        }
        Rule::Dots => {
            let (r, gap) = (1.25, 6.0);
            let n = ((f32::from(x1 - x0) + gap - 2.0 * r) / gap).floor().max(1.0) as usize;
            // (Centred in the reach, so both ends are alike.)
            let start = f32::from(x0) + (f32::from(x1 - x0) - (n - 1) as f32 * gap) / 2.0;
            for i in 0..n {
                let centre = snap_centred(g, point(px(start + i as f32 * gap), y), 2.0 * r, 2.0 * r).center();
                g.paint_sector(centre, px(0.0), px(r), 0.0, std::f32::consts::TAU, color);
            }
        }
    }
}

/// A dot of something that goes with time (an unread notification
/// fading away: Deskbar's dot beside an app, the dot on a card of
/// Notifications' widget): `left` of it filled from its left (1: whole;
/// never under `DOT_FLOOR`, so it still reads as a dot), the rest a faint
/// well of its colour. The edge on a whole device pixel.
pub fn draining_dot(g: &mut Painter, centre: Point<Pixels>, radius: f32, left: f32, color: Hsla) {
    const DOT_FLOOR: f32 = 0.3;
    const DOT_WELL: f32 = 0.28;
    let tau = std::f32::consts::TAU;
    let scale = g.scale_factor();
    let fill = DOT_FLOOR + (1.0 - DOT_FLOOR) * left.clamp(0.0, 1.0);
    let cx = f32::from(centre.x);
    let edge = ((cx - radius + fill * 2.0 * radius) * scale).round() / scale;
    if edge >= cx + radius - 0.5 / scale {
        g.paint_sector(centre, px(0.0), px(radius), 0.0, tau, color);
    } else {
        g.paint_sector(centre, px(0.0), px(radius), 0.0, tau, color.opacity(DOT_WELL));
        let part = Bounds::from_corners(point(px(cx - radius - 1.0), centre.y - px(radius + 1.0)), point(px(edge), centre.y + px(radius + 1.0)));
        g.with_content_mask(Some(olo_interface::ContentMask { bounds: part }), |g| g.paint_sector(centre, px(0.0), px(radius), 0.0, tau, color));
    }
}

/// A small × filling `r` (a close box on a card or a row).
pub fn close_box(g: &mut Painter, r: Bounds<Pixels>, color: Hsla) {
    let k = Bounds::from_corners(r.origin + point(px(3.0), px(3.0)), r.bottom_right() - point(px(3.0), px(3.0)));
    g.paint_segment(k.origin, k.bottom_right(), px(1.2), true, color);
    g.paint_segment(point(k.right(), k.top()), point(k.left(), k.bottom()), px(1.2), true, color);
}

/// What [`pull_request_mark`] shows: GitHub's four marks for a pull
/// request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullRequestShape {
    /// A branch coming back into another, an arrow at its head.
    Open,
    /// The same, the coming branch dotted.
    Draft,
    /// Joined: the branch curving into the other.
    Merged,
    /// The coming branch ends in a cross.
    Closed,
}

/// GitHub's pull request mark, as big as `r` is high (drawn on a grid of
/// 16), its lines in `color` and whole device pixels at every scale: the
/// commits rings, the head one filled with `node` if given (its checks'
/// colour).
pub fn pull_request_mark(g: &mut Painter, r: Bounds<Pixels>, shape: PullRequestShape, color: Hsla, node: Option<Hsla>) {
    let s = g.scale_factor();
    let side = f32::from(r.size.height.min(r.size.width));
    let size_of = |w: f32, h: f32| size(px(w), px(h));
    let k = side / 16.0;
    let dev = (1.5 * k * s).round().max(1.0);
    let w = dev / s;
    // A line's middle where its edges fall on device pixels.
    let at = |v: f32| ((v * s - dev / 2.0).round() + dev / 2.0) / s;
    let o = snap(g, Bounds { origin: r.origin, size: size_of(side, side) }).origin;
    let (ox, oy) = (f32::from(o.x), f32::from(o.y));
    let x = |v: f32| at(ox + v * k);
    let y = |v: f32| at(oy + v * k);
    let p = |x: f32, y: f32| point(px(x), px(y));
    // A commit: a ring this wide (to its line's middle), a hole of a
    // pixel at least; at 1× a whole pixel's, so the one-pixel ring is on
    // pixels.
    let cr = if s < 1.25 { (4.0 * k).round().max(2.0) / 2.0 } else { (1.75 * k).max(w / 2.0 + 1.0 / s) };
    let ring = |g: &mut Painter, cx: f32, cy: f32| {
        let b = Bounds { origin: p(cx - cr - w / 2.0, cy - cr - w / 2.0), size: size_of(2.0 * cr + w, 2.0 * cr + w) };
        g.paint_quad(olo_interface::quad(b, px(cr + w / 2.0), olo_interface::transparent_black(), px(w), color, olo_interface::BorderStyle::Solid));
    };
    let disc = |g: &mut Painter, cx: f32, cy: f32, radius: f32, fill: Hsla| {
        let b = Bounds { origin: p(cx - radius, cy - radius), size: size_of(2.0 * radius, 2.0 * radius) };
        g.paint_quad(olo_interface::fill(b, fill).corner_radii(px(radius)));
    };
    let commit = |g: &mut Painter, cx: f32, cy: f32| match node {
        Some(fill) => disc(g, cx, cy, cr + w / 2.0, fill),
        None => ring(g, cx, cy),
    };
    let line = |g: &mut Painter, pts: &[(f32, f32)]| {
        let mut b = PathBuilder::stroke(px(w));
        for (i, &(x, y)) in pts.iter().enumerate() {
            if i == 0 {
                b.move_to(p(x, y));
            } else {
                b.line_to(p(x, y));
            }
        }
        if let Ok(path) = b.build() {
            g.paint_path(path, color);
        }
    };
    let (lx, rx) = (x(3.5), x(12.5));
    let (top, bottom) = (y(3.5), y(12.5));
    ring(g, lx, top);
    ring(g, lx, bottom);
    g.paint_segment(p(lx, top + cr), p(lx, bottom - cr), px(w), false, color);
    match shape {
        PullRequestShape::Merged => {
            // From under the top commit, round into the one on the right.
            let mid = y(8.5);
            let curve: Vec<(f32, f32)> = (0..=10)
                .map(|i| {
                    let t = i as f32 / 10.0;
                    let (a, c, b) = ((lx, top + cr), (lx, mid), (rx - cr, mid));
                    let u = 1.0 - t;
                    (u * u * a.0 + 2.0 * u * t * c.0 + t * t * b.0, u * u * a.1 + 2.0 * u * t * c.1 + t * t * b.1)
                })
                .collect();
            line(g, &curve);
            commit(g, rx, mid);
        }
        _ => {
            match shape {
                PullRequestShape::Open => {
                    // Up from its commit, round to the left, to an arrow
                    // pointing at the base branch.
                    let (bend, turn) = (2.5 * k, top + 2.5 * k);
                    let mut pts = vec![(rx, bottom - cr), (rx, turn)];
                    pts.extend((1..=6).map(|i| {
                        let a = i as f32 / 6.0 * std::f32::consts::FRAC_PI_2;
                        (rx - bend + bend * a.cos(), turn - bend * a.sin())
                    }));
                    let base = ox + 10.0 * k;
                    pts.push((base, top));
                    line(g, &pts);
                    let (tip, half) = (ox + 7.75 * k, 2.0 * k);
                    let mut b = PathBuilder::fill();
                    b.move_to(p(tip, top));
                    b.line_to(p(base, top - half));
                    b.line_to(p(base, top + half));
                    b.close();
                    if let Ok(path) = b.build() {
                        g.paint_path(path, color);
                    }
                }
                PullRequestShape::Draft => {
                    for v in [8.0, 4.5] {
                        disc(g, rx, y(v), w * 0.75 + 0.25 * k, color);
                    }
                }
                _ => {
                    g.paint_segment(p(rx, bottom - cr), p(rx, y(7.5)), px(w), false, color);
                    let d = 1.75 * k;
                    g.paint_segment(p(rx - d, top - d), p(rx + d, top + d), px(w), false, color);
                    g.paint_segment(p(rx - d, top + d), p(rx + d, top - d), px(w), false, color);
                }
            }
            // Over the line coming out of it.
            commit(g, rx, bottom);
        }
    }
}

/// A label `text` painted at `bounds`: noted (its whole shown in a tip,
/// and read by agents) if what it's painted in cuts it at a side (a row
/// scrolled half out of view, top or bottom, isn't): now, or as what
/// holds it is laid out later.
/// (The text as the label has it: shared, not copied for the note. Every
/// label drawn is noted: a copy a label was two allocations each, a
/// table's screen of them a step.)
pub(crate) fn note_if_clipped(g: &mut Painter, text: SharedString, bounds: Bounds<Pixels>) {
    g.note_if_cut(text, bounds);
}

/// BeOS's check mark: a stroke down and up, 1.6 points wide.
pub fn check_mark(g: &mut Painter, r: Bounds<Pixels>, color: Hsla) {
    let mut path = PathBuilder::stroke(px(1.6));
    path.move_to(point(r.left(), r.top() + r.size.height * 0.5));
    path.line_to(point(r.left() + r.size.width * 0.38, r.bottom()));
    path.line_to(point(r.right(), r.top()));
    if let Ok(path) = path.build() {
        g.paint_path(path, color);
    }
}

/// A cross to go with [`check_mark`] (no, where that's yes): two strokes
/// corner to corner of `r`, as wide as the check's.
pub fn cross_mark(g: &mut Painter, r: Bounds<Pixels>, color: Hsla) {
    for (from, to) in [(r.origin, r.bottom_right()), (point(r.right(), r.top()), point(r.left(), r.bottom()))] {
        let mut path = PathBuilder::stroke(px(1.6));
        path.move_to(from);
        path.line_to(to);
        if let Ok(path) = path.build() {
            g.paint_path(path, color);
        }
    }
}

/// A round dot `across` points across centred on `center`, its box on
/// whole device pixels (a status light, a mark on an icon's corner):
/// round and sharp at any scale, where a path through sixteen points
/// was neither.
pub fn dot(g: &mut Painter, center: Point<Pixels>, across: f32, color: Hsla) {
    let r = snap_centred(g, center, across, across);
    g.paint_quad(olo_interface::fill(r, color).corner_radii(r.size.width / 2.0));
}

/// A ring as large as [`dot`]'s dot, centred on `center`: a point and a
/// half of line in whole device pixels (a thing being done, where a
/// light would be: `widgets::ring_of`, and a list's cell).
pub fn ring(g: &mut Painter, center: Point<Pixels>, across: f32, color: Hsla) {
    ring_of_width(g, center, across, 1.5, color);
}

/// [`ring`] with a line `width` points wide (whole device pixels): the
/// waiting light's, two points, hollow in the middle (`widgets::Light`).
pub fn ring_of_width(g: &mut Painter, center: Point<Pixels>, across: f32, width: f32, color: Hsla) {
    let s = g.scale_factor();
    let r = snap_centred(g, center, across, across);
    let line = (width * s).round().max(1.0) / s;
    g.paint_quad(olo_interface::quad(r, r.size.width / 2.0, olo_interface::transparent_black(), px(line), color, olo_interface::BorderStyle::Solid));
}

/// A plus `across` points across centred on `center`, its arms `thick`
/// points thick in whole device pixels and as long either side of the
/// other at any scale: a tab strip's + (ten across, a point and a half
/// thick), a glyph button's.
pub fn plus_mark(g: &mut Painter, center: Point<Pixels>, across: f32, thick: f32, color: Hsla) {
    let s = g.scale_factor();
    let thick = (thick * s).round().max(1.0);
    let len = (across * s).round();
    let len = len + (len - thick).rem_euclid(2.0);
    let k = snap_centred(g, center, len / s, len / s);
    let arm = px((len - thick) / 2.0 / s);
    fill_rect(g, Bounds::from_corners(point(k.left(), k.top() + arm), point(k.right(), k.bottom() - arm)), color);
    fill_rect(g, Bounds::from_corners(point(k.left() + arm, k.top()), point(k.right() - arm, k.bottom())), color);
}

/// A minimize mark: one line along the foot of the square `across`
/// points across centred on `center` (where what is put out of the way
/// goes: down), as thick as a split mark's lines and on whole device
/// pixels. Beside a close ×, a point more across than the ×: its
/// strokes end round, half a stroke past their square, and the two
/// then stand on one line and are as wide.
pub fn minimize_mark(g: &mut Painter, center: Point<Pixels>, across: f32, color: Hsla) {
    let s = g.scale_factor();
    let line = px(line_pixels(s.round()) / s);
    let k = snap_centred(g, center, across, across);
    fill_rect(g, Bounds::from_corners(point(k.left(), k.bottom() - line), k.bottom_right()), color);
}

/// A close ×, `across` points across centred on `center`, its strokes
/// as thick as a tab's close × has them (one look for × in Olo: a
/// tab's, a glyph button's).
///
/// At a whole-number scale it is drawn on whole pixels, as the marks beside
/// it are (a tab strip's +, a split mark): each diagonal a run of pixels a
/// row, one pixel wide at 1×, three at 2×, so it is as crisp as they are
/// (antialiased, at 1× it "reads softer than the crisp marks beside it …
/// at whole-number scales, draw the cross on whole pixels": Opus 5.5's
/// look at Rex's floating pane, 2026-11-27). Between them, antialiased.
pub fn close_mark(g: &mut Painter, center: Point<Pixels>, across: f32, color: Hsla) {
    let s = g.scale_factor();
    if (s - s.round()).abs() < 1e-3 && s >= 1.0 {
        let n = (across * s).round().max(3.0) as i32;
        let k = snap_centred(g, center, n as f32 / s, n as f32 / s);
        for (y, from, to) in cross_runs(n, s.round() as i32 - 1) {
            let at = |x: i32| px(f32::from(k.left()) + x as f32 / s);
            let top = px(f32::from(k.top()) + y as f32 / s);
            rect(g, point(at(from), top), point(at(to), top + px(1.0 / s)), color);
        }
        return;
    }
    let k = snap_centred(g, center, across, across);
    let w = px((1.3 * s).max(1.2) / s);
    g.paint_segment(k.origin, k.bottom_right(), w, true, color);
    g.paint_segment(point(k.right(), k.top()), point(k.left(), k.bottom()), w, true, color);
}

/// The pixels of an × `n` pixels square, as runs along each row: (row,
/// first pixel, the one after the last), each diagonal's pixels those
/// within `band` of it across, the two runs of a row made one where they
/// meet (a see-through colour would show the crossing darker drawn
/// twice).
fn cross_runs(n: i32, band: i32) -> Vec<(i32, i32, i32)> {
    let mut runs = Vec::with_capacity(2 * n as usize);
    for y in 0..n {
        let a = ((y - band).max(0), (y + band + 1).min(n));
        let b = ((n - 1 - y - band).max(0), (n - y + band).min(n));
        let (first, second) = if a.0 <= b.0 { (a, b) } else { (b, a) };
        if second.0 <= first.1 {
            runs.push((y, first.0, first.1.max(second.1)));
        } else {
            runs.push((y, first.0, first.1));
            runs.push((y, second.0, second.1));
        }
    }
    runs
}

/// A pane and the line a split would draw across it, centred on
/// `center`: a frame eleven points by nine, one device line thick, with
/// a line down its middle (`down`: across it), every edge on a whole
/// device pixel and the two halves equal at any scale.
pub fn split_mark(g: &mut Painter, center: Point<Pixels>, down: bool, color: Hsla) {
    let s = g.scale_factor();
    let line = s.round().max(1.0);
    // (The side the line divides has an odd number of lines' worth left
    // over either side of it: equal halves.)
    let even = |v: f32| v + (v - line).rem_euclid(2.0);
    let (w, h) = ((11.0 * s).round(), (9.0 * s).round());
    let (w, h) = if down { (w, even(h)) } else { (even(w), h) };
    let b = snap_centred(g, center, w / s, h / s);
    // Every edge from whole device pixels, counted from the box's
    // corner (worked out in points, an edge could land a hair short of
    // its pixel and draw fainter than the one opposite: Astra's look at
    // 1.5×), and no part drawn twice (a see-through colour would show
    // its corners darker).
    let (x0, y0) = ((f32::from(b.left()) * s).round(), (f32::from(b.top()) * s).round());
    let mut bar = |x: f32, y: f32, across: f32, down: f32| fill_rect(g, Bounds { origin: point(px((x0 + x) / s), px((y0 + y) / s)), size: size(px(across / s), px(down / s)) }, color);
    bar(0.0, 0.0, w, line);
    bar(0.0, h - line, w, line);
    bar(0.0, line, line, h - 2.0 * line);
    bar(w - line, line, line, h - 2.0 * line);
    if down {
        bar(line, (h - line) / 2.0, w - 2.0 * line, line);
    } else {
        bar((w - line) / 2.0, line, line, h - 2.0 * line);
    }
}

/// `color` in a sunken well filling `b`: a colour well's look, and a
/// colour's in a menu (`Menu::swatch`) or a tool bar's colour picker.
pub fn paint_swatch(g: &mut Painter, b: Bounds<Pixels>, color: Hsla, p: &Palette) {
    fill_rect(g, inset(g, b, 2.0), color);
    sunken(g, b, p, false);
}

#[cfg(test)]
mod tests {
    #[test]
    fn decimals_follow_the_language_of_the_window() {
        crate::test_language::in_language("de", || {
            assert_eq!(decimal(2.0), "2,0");
            assert_eq!(decimal(11.48), "11,5");
            crate::words::set("ja");
            assert_eq!(decimal(2.0), "2.0");
            assert_eq!(decimal(11.48), "11.5");
        });
    }

    /// Keys down a menu's column stand in one column whatever the key:
    /// the modifiers' right edge as far from the column's right before a
    /// drawn key as before a letter (Neon's look, 2026-11-29: ⌘ before −
    /// and ↑ a point left of ⌘ before = and 0).
    #[test]
    fn modifiers_stand_in_one_column() {
        let font = ui_font(FontWeight::NORMAL);
        let from_right = |keys: &str| {
            let (before, key) = combo_split(keys);
            let parts = combo_parts(before);
            let last = parts.last().map(|l| l.as_str());
            key_cell(last, key, &font) + last.map_or(0.0, |l| part_gap(l, "W"))
        };
        let ruled = from_right("⌘=");
        for keys in ["⌘−", "⌘0", "⌥⌘S", "⇧⌘↑", "⇧⌘↓", "⌃⌥⇧⌘F", "⌘,", "⇧⌘/", "⌘W"] {
            assert_eq!(from_right(keys), ruled, "{keys}");
        }
        // (A drawn key keeps its two points after a drawn symbol: its
        // bearing in the cell.)
        assert_eq!(key_bearing(Some("⌥"), "←"), 1.0);
        assert_eq!(key_bearing(Some("⌘"), "S"), 0.0);
        assert_eq!(key_bearing(None, "←"), 0.0);
    }

    /// ⌘'s loops and the square between them keep two device pixels of
    /// room at every scale, a pixel larger at most than its box; the four
    /// modifiers share one advance (Neon's and Opus's looks, 2026-11-29).
    #[test]
    fn command_keeps_its_loops_open() {
        for s in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
            let w = (KeySymbol::Command.width() * s).round();
            let h = (PLAIN_SIZE * CAP_HEIGHT * s).round();
            let t = key_stroke(s);
            let (n, r) = command_box(w.min(h), t, s);
            let hole = 2.0 * r - t;
            let inside = n - 2.0 * (2.0 * r + t);
            assert!(hole >= 2.0 - 1e-3, "{s}×: a loop's hole {hole}");
            assert!(inside >= 2.0 - 1e-3, "{s}×: inside the square {inside}");
            assert!(n - w.min(h) <= 1.0, "{s}×: {n} for a box of {}", w.min(h));
        }
        let advance = KeySymbol::Command.width();
        for k in [KeySymbol::Shift, KeySymbol::Option, KeySymbol::Control] {
            assert_eq!(k.width(), advance, "{k:?}");
        }
    }

    use super::*;

    /// A selection without the keyboard: in a light look six lightness units
    /// under its ground (a panel, a white list) and paler than the focused
    /// selection on a white list; in a dark look halfway back to its ground.
    #[test]
    fn a_selection_without_the_keyboard_stands_out_less_but_is_seen() {
        let lightness = |c: olo_theme::Rgba| {
            let y = olo_theme::luminance(c);
            116.0 * if y > 0.008856 { y.cbrt() } else { 7.787 * y + 16.0 / 116.0 } - 16.0
        };
        for theme in ["classic", "platinum", "beos", "aqua"] {
            let light = olo_theme::looks::palette(theme, olo_theme::ThemeMode::Light);
            for ground in [light.panel_background, light.list_background] {
                let step = lightness(ground) - lightness(selection_ground(&light, ground, false));
                assert!((step - UNFOCUSED_STEP).abs() < 0.5, "{theme}: {step}");
            }
            let on_white = selection_ground(&light, light.list_background, false);
            assert!(lightness(on_white) > lightness(light.list_selected_background), "{theme}: paler than the focused one");
            let dark = olo_theme::looks::palette(theme, olo_theme::ThemeMode::Dark);
            assert_eq!(selection_ground(&dark, dark.panel_background, false), olo_theme::mix(dark.list_selected_background, dark.panel_background, 0.5));
            assert_eq!(selection_ground(&dark, dark.panel_background, true), dark.list_selected_background);
        }
    }

    /// What it costs a selected row's drawing: `cargo test --release -p
    /// olo-kit selection_ground_cost -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn selection_ground_cost() {
        let light = olo_theme::looks::palette("classic", olo_theme::ThemeMode::Light);
        let n = 100_000;
        let t = std::time::Instant::now();
        for _ in 0..n {
            std::hint::black_box(selection_ground(std::hint::black_box(&light), std::hint::black_box(light.panel_background), false));
        }
        println!("selection_ground, light, without the keyboard: {:?} a row", t.elapsed() / n);
    }

    #[test]
    fn keys_split_at_their_last_key() {
        assert_eq!(combo_split("⌘M"), ("⌘", "M"));
        assert_eq!(combo_split("⌃⌥←"), ("⌃⌥", "←"));
        assert_eq!(combo_split("⌃⌥⌘Z  V"), ("⌃⌥⌘Z  ", "V"));
        assert_eq!(combo_split("⌃⌥⌘ Space"), ("⌃⌥⌘ ", "Space"));
        assert_eq!(combo_split("Win+Ctrl+Alt+Z  V"), ("Win+Ctrl+Alt+Z  ", "V"));
        assert_eq!(combo_split("Ctrl+Q"), ("Ctrl+", "Q"));
        assert_eq!(combo_split("Ctrl++"), ("Ctrl+", "+"));
        assert_eq!(combo_split("F3"), ("", "F3"));
        assert_eq!(combo_split("⌃⌥↵,   ⌃⌥⌘Z  Z"), ("⌃⌥↵,   ⌃⌥⌘Z  ", "Z"));
        assert_eq!(combo_split(""), ("", ""));
        // A combination's parts, as `key_combo` draws them, the key a
        // symbol of its own as in a menu's column: "Ctrl+-"'s minus.
        assert_eq!(combo_parts("Ctrl+-"), ["Ctrl+", "-"]);
        assert_eq!(combo_parts("Alt+-"), ["Alt+", "-"]);
        assert_eq!(combo_parts("⌘-"), ["⌘", "-"]);
        assert_eq!(combo_parts("Ctrl+Q"), ["Ctrl+Q"]);
        assert_eq!(combo_parts("⌥⌘S"), ["⌥", "⌘", "S"]);
        // Room between two drawn symbols, less beside letters, none within
        // a run of letters.
        assert_eq!(part_gap("⇧", "⌘"), 2.0);
        assert_eq!((part_gap("⌘", "M"), part_gap("⌃", "↵")), (1.0, 1.0));
        assert_eq!((part_gap("Z  ", "V"), part_gap("Ctrl+", "Q")), (0.0, 0.0));
    }

    /// A drawn key symbol's strokes are as heavy as a letter's stem at
    /// every scale, within a twentieth of a point: whole pixels at whole
    /// scales, the stem's own width between (rounded to whole pixels
    /// they were 1.33 points at 1.5× and 0.8 at 1.25×: Opus's look,
    /// 2026-11-28).
    #[test]
    fn key_symbols_are_as_heavy_as_the_letters_at_every_scale() {
        for s in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
            let points = key_stroke(s) / s;
            assert!((points - KEY_STEM).abs() <= 0.051, "{points} points at {s}×");
        }
        assert_eq!([key_stroke(1.0), key_stroke(2.0)], [1.0, 2.0], "whole pixels at whole scales");
    }

    /// A stroke between whole pixels is drawn on them: the pixels it covers
    /// whole, and the one its far edge crosses as much as it covers.
    #[test]
    fn a_stroke_between_pixels_is_drawn_on_whole_ones() {
        let stem = covered_spans(10.0, 11.575);
        assert_eq!((stem.len(), stem[0], (stem[1].0, stem[1].1)), (2, (10.0, 11.0, 1.0), (11.0, 12.0)));
        assert!((stem[1].2 - 0.575).abs() < 1e-4, "{stem:?}");
        assert_eq!(covered_spans(10.0, 12.0), vec![(10.0, 12.0, 1.0)]);
        assert_eq!(covered_spans(9.5, 10.25), vec![(9.0, 10.0, 0.5), (10.0, 11.0, 0.25)]);
        assert_eq!(covered_spans(3.25, 3.75), vec![(3.0, 4.0, 0.5)]);
        // (Every span on whole pixels.)
        for (a, z) in [(0.3f32, 7.9f32), (2.0, 3.6), (5.5, 5.75)] {
            assert!(covered_spans(a, z).iter().all(|&(f, t, k)| f.fract() == 0.0 && t.fract() == 0.0 && k > 0.0 && k <= 1.0));
        }
    }

    /// A pixel ×: each row's pixels on its two diagonals, the middle row's
    /// one run, mirrored top to bottom and side to side, each pixel once.
    #[test]
    fn a_cross_on_whole_pixels() {
        let runs = cross_runs(7, 0);
        assert_eq!(runs.iter().filter(|r| r.0 == 0).copied().collect::<Vec<_>>(), [(0, 0, 1), (0, 6, 7)]);
        assert_eq!(runs.iter().filter(|r| r.0 == 3).copied().collect::<Vec<_>>(), [(3, 3, 4)]);
        assert_eq!(runs.iter().map(|r| r.2 - r.1).sum::<i32>(), 13);
        // (At 2×: three pixels a row across each diagonal, fourteen
        // square, the same either way up and either way round.)
        let runs = cross_runs(14, 1);
        let pixels: std::collections::HashSet<(i32, i32)> = runs.iter().flat_map(|&(y, a, b)| (a..b).map(move |x| (x, y))).collect();
        assert_eq!(pixels.len(), runs.iter().map(|r| (r.2 - r.1) as usize).sum::<usize>(), "no pixel twice");
        for &(x, y) in &pixels {
            assert!(pixels.contains(&(13 - x, y)) && pixels.contains(&(x, 13 - y)), "({x}, {y}) mirrored");
        }
        assert!(runs.iter().filter(|r| r.0 == 0).all(|r| r.2 - r.1 == 2), "{runs:?}");
    }

    /// The symbols the kit draws itself, and those it takes from the face.
    #[test]
    fn the_key_symbols_drawn() {
        for (part, symbol) in
            [("⌘", KeySymbol::Command), ("⇧", KeySymbol::Shift), ("⌥", KeySymbol::Option), ("⌃", KeySymbol::Control), ("←", KeySymbol::Left), ("↓", KeySymbol::Down), ("-", KeySymbol::Minus)]
        {
            assert_eq!(KeySymbol::of(part), Some(symbol), "{part}");
        }
        for part in ["⌫", "↵", "M", "F3", "Ctrl+"] {
            assert_eq!(KeySymbol::of(part), None, "{part}");
        }
    }

    /// An outline's inner edge: each side moved in, its corners where
    /// they meet (a square either way round); a line drawn wide: its two
    /// sides, square ends, a mitre at its corner.
    #[test]
    fn outlines_moved_in_and_lines_drawn_wide() {
        let square = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        let close = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 1e-4 && (a.1 - b.1).abs() < 1e-4;
        let inner = inset_polygon(&square, 1.0);
        assert!(inner.iter().zip([(1.0, 1.0), (9.0, 1.0), (9.0, 9.0), (1.0, 9.0)]).all(|(a, b)| close(*a, b)), "{inner:?}");
        let mut backwards = square;
        backwards.reverse();
        assert!(inset_polygon(&backwards, 1.0).iter().all(|p| p.0 > 0.5 && p.0 < 9.5 && p.1 > 0.5 && p.1 < 9.5));
        let corner = stroked(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)], 2.0);
        assert_eq!(corner.len(), 6);
        assert!(close(corner[0], (0.0, 1.0)) && close(corner[1], (9.0, 1.0)) && close(corner[4], (11.0, -1.0)) && close(corner[5], (0.0, -1.0)), "{corner:?}");
    }

    /// Cut short, a text ends at a word, never at the space, dash or stop
    /// before what was cut off.
    #[test]
    fn a_sentence_is_cut_where_a_word_ends_and_before_a_bracket_left_open() {
        let t = "Permission denied: the host rejected all the keys your SSH agent offered (ed25519 SHA256:demo, rsa SHA256:demo), and it takes no passwords.";
        let cut = |upto: &str| cut_short(t, end_at_a_word(t, upto.len()));
        // (Inside the fingerprint: back past the bracket it is in.)
        assert_eq!(cut("Permission denied: the host rejected all the keys your SSH agent offered (ed25519 SHA256:d"), "Permission denied: the host rejected all the keys your SSH agent offered…");
        // (Inside a word: back to the word before it.)
        assert_eq!(cut("Permission denied: the host rej"), "Permission denied: the host…");
        // (At a word's end already: kept; a separator it came to goes, as ever.)
        assert_eq!(cut("Permission denied: the host"), "Permission denied: the host…");
        assert_eq!(cut("Permission denied: "), "Permission denied…");
        // (Past the bracket's close: the bracket is whole.)
        assert_eq!(
            cut("Permission denied: the host rejected all the keys your SSH agent offered (ed25519 SHA256:demo, rsa SHA256:demo), and it ta"),
            "Permission denied: the host rejected all the keys your SSH agent offered (ed25519 SHA256:demo, rsa SHA256:demo), and it…"
        );
        // (One long word, or nothing before the bracket: cut where it stops fitting.)
        assert_eq!(end_at_a_word("/a/very/long/path/of/one/word", 10), 10);
        assert_eq!(end_at_a_word("(all of it in brackets", 12), 12);
        assert_eq!(end_at_a_word("née Zoë", "née Zo".len() + 1), "née".len());
    }

    /// Two screenshots taken one after the other read as two on a card
    /// too narrow for their names (Deskbar's Inbox, beside the picture):
    /// each keeps the number its stem ends with and its kind. (Cut in the
    /// middle of the whole, "screenshot1.png" came to "screens….png" at
    /// 1.5×, its number gone.) A name with no extension, and one whose
    /// extension leaves no room, are cut as any name is.
    #[test]
    fn a_files_name_keeps_the_end_of_its_stem_and_its_kind() {
        let twelve = |s: &str| s.chars().count() <= 12;
        assert_eq!(fit_name_overflow_chars("screenshot470.png", twelve), "scre…470.png");
        assert_eq!(fit_name_overflow_chars("screenshot471.png", twelve), "scre…471.png");
        assert_eq!(fit_name_overflow_chars("a long name without a kind", twelve), fit_middle_overflow_chars("a long name without a kind", twelve));
        let four = |s: &str| s.chars().count() <= 4;
        assert_eq!(fit_name_overflow_chars("screenshot471.png", four), fit_middle_overflow_chars("screenshot471.png", four));
    }

    /// A name cut at any width keeps each letter with its marks: what
    /// shows before "…" and after it are whole clusters of the name (a
    /// decomposed "é", as macOS names its files; Hindi's vowel signs and
    /// conjuncts; an emoji and its skin tone), never a mark alone on a
    /// dotted circle after the ellipsis.
    #[test]
    fn a_names_cut_never_parts_a_letter_from_its_marks() {
        use unicode_segmentation::UnicodeSegmentation as _;
        for name in ["Re\u{301}sume\u{301} de\u{301}finitif du projet.pdf", "परियोजना की अंतिम रिपोर्ट.pdf", "\u{1F44D}\u{1F3FD}\u{1F44D}\u{1F3FD}\u{1F44D}\u{1F3FD} notes.txt"]
        {
            let bounds: Vec<usize> = name.grapheme_indices(true).map(|(at, _)| at).chain([name.len()]).collect();
            for most in 2..name.chars().count() {
                let cut = fit_name_overflow_chars(name, |s| s.chars().count() <= most);
                let Some((head, tail)) = cut.split_once('…') else { panic!("{name} in {most}: {cut}") };
                assert!(name.starts_with(head) && name.ends_with(tail), "{name} in {most}: {cut}");
                assert!(bounds.contains(&head.len()) && bounds.contains(&(name.len() - tail.len())), "{name} in {most}: {cut} parts a letter from its marks");
            }
        }
    }

    #[test]
    fn fit_middle_preserves_distinguishing_suffixes() {
        let fits = |max_chars: usize| move |s: &str| s.chars().count() <= max_chars;
        assert_eq!(fit_middle_chars("dev-box", fits(12)), "dev-box");
        let host = fit_middle_chars("prod-eu-west-runner-04.internal", fits(20));
        assert!(host.starts_with("prod-eu-") && host.ends_with(".internal") && host.contains('…'), "{host}");
        assert!(host.chars().count() <= 20, "{host}");
        let screen = fit_middle_chars("Checkout Payment Regression Suite v2", fits(20));
        assert!(screen.starts_with("Checkout") && screen.ends_with("Suite v2") && screen.contains('…'), "{screen}");
        assert!(screen.chars().count() <= 20, "{screen}");
        assert_eq!(fit_middle_chars("abcdef", fits(1)), "…");
    }

    #[test]
    fn fit_middle_bounded_shapings_on_space_heavy_4k_title() {
        use std::cell::Cell;
        // 4 KiB title with a huge interior run of spaces before the distinguishing suffix
        // (previously triggered >4,000 greedy trim/shape calls).
        let title = format!("prod-eu-west-{}runner-04.internal", " ".repeat(4096));
        let calls = Cell::new(0usize);
        let out = fit_middle_chars(&title, |s| {
            calls.set(calls.get() + 1);
            s.chars().count() <= 24
        });
        assert!(out.chars().count() <= 24, "must fit: {out:?}");
        assert!(out.starts_with("prod-") && out.ends_with(".internal") && out.contains('…'), "got: {out:?}");
        assert!(calls.get() <= 32, "expected O(log N) <= 32 shapings on 4 KiB space-heavy title, got {}", calls.get());

        // Also check 4 KiB dense variable-width text remains strictly O(log N).
        let dense = format!("{}{}", "i".repeat(2048), "W".repeat(2048));
        let dense_calls = Cell::new(0usize);
        let out_dense = fit_middle_chars(&dense, |s| {
            dense_calls.set(dense_calls.get() + 1);
            let width: usize = s.chars().map(|c| if c == 'W' { 3 } else { 1 }).sum();
            width <= 40
        });
        assert!(out_dense.contains('…'));
        assert!(dense_calls.get() <= 48, "expected O(log N) <= 48 shapings on 4 KiB dense text, got {}", dense_calls.get());
    }

    #[test]
    fn fit_middle_keeps_one_char_on_two_char_overflow_and_skips_redundant_full_shape() {
        use std::cell::Cell;
        // 2-char wide CJK string: each CJK char is width 2, "…" is width 1; max width 3
        // cannot fit "開発" (4) but comfortably fits "…発" (3).
        let wide_fits = |max: usize| {
            move |s: &str| {
                let w: usize = s.chars().map(|c| if c == '…' || c.is_ascii() { 1 } else { 2 }).sum();
                w <= max
            }
        };
        assert_eq!(fit_middle_chars("開発", wide_fits(3)), "…発");
        assert_eq!(fit_middle_chars("開発", wide_fits(2)), "…");
        // Width-4 string with trailing ideographic space overflows max=3 and keeps the visible head char.
        assert_eq!(fit_middle_chars("開\u{3000}", wide_fits(3)), "開…");
        assert_eq!(fit_middle_chars("開 ", wide_fits(3)), "開 ");

        // `fit_middle_overflow_chars` must never re-measure the full overflowing input string.
        let full = "prod-eu-west-runner-04.internal";
        let saw_full = Cell::new(false);
        let out = fit_middle_overflow_chars(full, |cand| {
            if cand == full {
                saw_full.set(true);
            }
            cand.chars().count() <= 16
        });
        assert!(!saw_full.get(), "overflow path must not re-shape full input");
        assert!(out.contains('…') && out.chars().count() <= 16, "got: {out:?}");
    }

    #[test]
    fn cut_short_at_a_word() {
        let t = "Token Pool — capture clients";
        assert_eq!(cut_short(t, "Token Pool —".len()), "Token Pool…");
        assert_eq!(cut_short(t, "Token Pool — ".len()), "Token Pool…");
        assert_eq!(cut_short(t, "Token Po".len()), "Token Po…");
        assert_eq!(cut_short("a, b", 2), "a…");
        assert_eq!(cut_short("Downloading… 62%", "Downloading… ".len()), "Downloading…");
        assert_eq!(cut_short("— x", "—".len()), "—…");
    }
}
