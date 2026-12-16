use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Color32F, ExportMem, ImportAll, ImportMem, Offscreen, Renderer, TextureMapping,
            damage::{Error as OutputDamageTrackerError, OutputDamageTracker, RenderOutputResult},
            element::{
                AsRenderElements, Element, Id, Kind, RenderElement, UnderlyingStorage, Wrap,
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
                utils::{CropRenderElement, Relocate, RelocateRenderElement, RescaleRenderElement},
            },
            utils::{CommitCounter, DamageSet, OpaqueRegions},
        },
    },
    desktop::{
        LayerSurface, layer_map_for_output,
        space::{Space, SpaceElement, SpaceRenderElements},
    },
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform, user_data::UserDataMap},
    wayland::shell::wlr_layer::Layer,
};

#[cfg(feature = "debug")]
use crate::drawing::FpsElement;
use crate::{
    drawing::{CLEAR_COLOR_FULLSCREEN, PointerRenderElement},
    shell::{WindowElement, WindowRenderElement},
};

smithay::backend::renderer::element::render_elements! {
    pub CustomRenderElements<R> where
        R: ImportAll + ImportMem;
    Pointer=PointerRenderElement<R>,
    Surface=WaylandSurfaceRenderElement<R>,
    Overlay=Exact<MemoryRenderBufferRenderElement<R>>,
    /// A solid colour: the pixel that keeps the GPU's memory warm, the
    /// ring round a window being shared (`private.rs`), and the colour of
    /// a workspace sliding in (`swipe.rs`).
    Warm=smithay::backend::renderer::element::solid::SolidColorRenderElement,
    #[cfg(feature = "debug")]
    // Note: We would like to borrow this element instead, but that would introduce
    // a feature-dependent lifetime, which introduces a lot more feature bounds
    // as the whole type changes and we can't have an unused lifetime (for when "debug" is disabled)
    // in the declaration.
    Fps=FpsElement<R::TextureId>,
}

impl<R: Renderer> std::fmt::Debug for CustomRenderElements<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pointer(arg0) => f.debug_tuple("Pointer").field(arg0).finish(),
            Self::Surface(arg0) => f.debug_tuple("Surface").field(arg0).finish(),
            Self::Overlay(arg0) => f.debug_tuple("Overlay").field(arg0).finish(),
            Self::Warm(arg0) => f.debug_tuple("Warm").field(arg0).finish(),
            #[cfg(feature = "debug")]
            Self::Fps(arg0) => f.debug_tuple("Fps").field(arg0).finish(),
            Self::_GenericCatcher(arg0) => f.debug_tuple("_GenericCatcher").field(arg0).finish(),
        }
    }
}

smithay::backend::renderer::element::render_elements! {
    pub OutputRenderElements<R, E> where R: ImportAll + ImportMem;
    Space=SpaceRenderElements<R, E>,
    Window=Wrap<E>,
    Custom=CustomRenderElements<R>,
    Preview=CropRenderElement<RelocateRenderElement<RescaleRenderElement<WindowRenderElement<R>>>>,
}

impl<R: Renderer + ImportAll + ImportMem, E: RenderElement<R> + std::fmt::Debug> std::fmt::Debug for OutputRenderElements<R, E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Space(arg0) => f.debug_tuple("Space").field(arg0).finish(),
            Self::Window(arg0) => f.debug_tuple("Window").field(arg0).finish(),
            Self::Custom(arg0) => f.debug_tuple("Custom").field(arg0).finish(),
            Self::Preview(arg0) => f.debug_tuple("Preview").field(arg0).finish(),
            Self::_GenericCatcher(arg0) => f.debug_tuple("_GenericCatcher").field(arg0).finish(),
        }
    }
}

// ---- pixel for pixel --------------------------------------------------------

/// A picture drawn pixel for pixel: exactly `rect`, in device pixels.
/// smithay sizes a memory element in whole logical points, so at a
/// fractional scale a picture drawn at its device size `w` comes out at
/// `round(round(w / scale) × scale)`, often a pixel off, and is resampled
/// (soft); this keeps the rectangle it was drawn for.
#[derive(Debug)]
pub struct Exact<E> {
    inner: E,
    rect: Rectangle<i32, Physical>,
    /// What its texture holds, if not sRGB (`with_color`).
    color: Option<smithay::backend::renderer::ColorSource>,
}

impl<E> Exact<E> {
    /// Its texture holds `color` (an HDR wallpaper's linear light, above
    /// SDR's white): drawn converted into the frame's colours, never put
    /// on a plane as it is.
    pub fn with_color(mut self, color: smithay::backend::renderer::ColorSource) -> Self {
        self.color = Some(color);
        self
    }
}

impl<E: Element> Element for Exact<E> {
    fn id(&self) -> &Id {
        self.inner.id()
    }
    fn current_commit(&self) -> CommitCounter {
        self.inner.current_commit()
    }
    fn location(&self, _scale: Scale<f64>) -> Point<i32, Physical> {
        self.rect.loc
    }
    fn src(&self) -> Rectangle<f64, Buffer> {
        self.inner.src()
    }
    fn transform(&self) -> Transform {
        self.inner.transform()
    }
    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.rect
    }
    // The inner element is built a point per device pixel (`exact`), so
    // at scale 1 its damage and opaque regions are in device pixels.
    fn damage_since(&self, _scale: Scale<f64>, commit: Option<CommitCounter>) -> DamageSet<i32, Physical> {
        self.inner.damage_since(Scale::from(1.0), commit)
    }
    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        self.inner.opaque_regions(Scale::from(1.0))
    }
    fn alpha(&self) -> f32 {
        self.inner.alpha()
    }
    fn kind(&self) -> Kind {
        self.inner.kind()
    }
}

impl<R: Renderer, E: RenderElement<R>> RenderElement<R> for Exact<E> {
    fn draw(
        &self,
        frame: &mut R::Frame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), R::Error> {
        let Some(color) = self.color else {
            return self.inner.draw(frame, src, dst, damage, opaque_regions, cache);
        };
        smithay::backend::renderer::Frame::set_texture_color(frame, Some(color));
        let drawn = self.inner.draw(frame, src, dst, damage, opaque_regions, cache);
        smithay::backend::renderer::Frame::set_texture_color(frame, None);
        drawn
    }
    fn underlying_storage(&self, renderer: &mut R) -> Option<UnderlyingStorage<'_>> {
        if self.color.is_some() {
            return None;
        }
        self.inner.underlying_storage(renderer)
    }
}

/// `buffer` (buffer scale 1) drawn into `rect` (device pixels): its
/// `src` pixels, all of it for a picture drawn at that size, or one
/// pixel stretched for a line.
pub fn exact<R>(renderer: &mut R, rect: Rectangle<i32, Physical>, buffer: &MemoryRenderBuffer, src: (i32, i32), alpha: Option<f32>, kind: Kind) -> Option<Exact<MemoryRenderBufferRenderElement<R>>>
where
    R: Renderer + ImportMem,
    R::TextureId: Send + Clone + 'static,
{
    let from = Rectangle::from_size((src.0 as f64, src.1 as f64).into());
    let size: Size<i32, Logical> = (rect.size.w, rect.size.h).into();
    let inner = MemoryRenderBufferRenderElement::from_buffer(renderer, rect.loc.to_f64(), buffer, alpha, Some(from), Some(size), kind).ok()?;
    Some(Exact { inner, rect, color: None })
}

/// [`exact`] for a picture drawn at its own size, `size` device pixels,
/// its top left at `at` (to the nearest device pixel).
pub fn picture<R>(renderer: &mut R, at: Point<f64, Physical>, buffer: &MemoryRenderBuffer, size: (i32, i32), alpha: Option<f32>, kind: Kind) -> Option<Exact<MemoryRenderBufferRenderElement<R>>>
where
    R: Renderer + ImportMem,
    R::TextureId: Send + Clone + 'static,
{
    exact(renderer, Rectangle::new(at.to_i32_round(), size.into()), buffer, size, alpha, kind)
}

// ---- mirroring ------------------------------------------------------------

/// What a mirrored screen shows (kept in its user data). A mirror is not
/// in the Space: it draws its source's frame, scaled to fit and centred.
#[derive(Default)]
struct MirrorOf(olo_sync::Mutex<Option<Output>>);

pub fn mirror_source(output: &Output) -> Option<Output> {
    output.user_data().get::<MirrorOf>()?.0.lock().unwrap().clone()
}

pub fn set_mirror_source(output: &Output, source: Option<Output>) {
    output.user_data().insert_if_missing_threadsafe(MirrorOf::default);
    *output.user_data().get::<MirrorOf>().unwrap().0.lock().unwrap() = source;
}

/// How a mirror shows its source: scaled by `factor`, then moved by
/// `offset` (device pixels).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fit {
    pub factor: f64,
    pub offset: Point<i32, Physical>,
}

/// Fit a `source` picture (device pixels) into a `mirror`'s, keeping its
/// shape.
pub fn fit(source: Size<i32, Physical>, mirror: Size<i32, Physical>) -> Fit {
    let (sw, sh) = (source.w.max(1) as f64, source.h.max(1) as f64);
    let (mw, mh) = (mirror.w as f64, mirror.h as f64);
    let factor = (mw / sw).min(mh / sh);
    let offset = (((mw - sw * factor) / 2.0).round() as i32, ((mh - sh * factor) / 2.0).round() as i32);
    Fit { factor, offset: offset.into() }
}

/// [`fit`] for a mirror output and its source.
pub fn fit_outputs(mirror: &Output, source: &Output, space: &Space<WindowElement>) -> Fit {
    let size = |o: &Output| o.current_mode().map(|m| o.current_transform().transform_size(m.size)).unwrap_or_default();
    let from = space.output_geometry(source).map(|g| g.size.to_f64().to_physical(source.current_scale().fractional_scale()).to_i32_round()).unwrap_or_else(|| size(source));
    fit(from, size(mirror))
}

smithay::backend::renderer::element::render_elements! {
    /// A frame: a screen's own elements, or its source's when it mirrors.
    pub FrameElements<R, E> where R: ImportAll + ImportMem;
    Normal=OutputRenderElements<R, E>,
    Mirror=RelocateRenderElement<RescaleRenderElement<OutputRenderElements<R, E>>>,
}

impl<R: Renderer + ImportAll + ImportMem, E: RenderElement<R> + std::fmt::Debug> std::fmt::Debug for FrameElements<R, E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Normal(e) => f.debug_tuple("Normal").field(e).finish(),
            Self::Mirror(e) => f.debug_tuple("Mirror").field(e).finish(),
            Self::_GenericCatcher(e) => f.debug_tuple("_GenericCatcher").field(e).finish(),
        }
    }
}

/// A screen's elements as a frame, fitted when it mirrors another.
pub fn frame<R, E>(elements: Vec<OutputRenderElements<R, E>>, fit: Option<Fit>) -> Vec<FrameElements<R, E>>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: 'static,
    E: RenderElement<R>,
{
    match fit {
        None => elements.into_iter().map(FrameElements::Normal).collect(),
        Some(fit) => elements
            .into_iter()
            .map(|e| {
                let scaled = RescaleRenderElement::from_element(e, (0, 0).into(), fit.factor);
                FrameElements::Mirror(RelocateRenderElement::from_element(scaled, fit.offset, Relocate::Relative))
            })
            .collect(),
    }
}

#[profiling::function]
/// Put the level indicator just under the pointer, which comes first.
fn add_indicator<R, E>(elements: &mut Vec<OutputRenderElements<R, E>>, indicator: Option<OutputRenderElements<R, E>>)
where
    R: Renderer + ImportAll + ImportMem,
    E: RenderElement<R>,
{
    if let Some(i) = indicator {
        let at = elements.iter().position(|e| !matches!(e, OutputRenderElements::Custom(CustomRenderElements::Pointer(_)))).unwrap_or(elements.len());
        elements.insert(at, i);
    }
}

/// The layer surfaces and windows, front first, as smithay's
/// `space_render_elements` draws them but for the layer surfaces' menus
/// (`shell::layer_menus`): over the windows and the whole Top layer
/// rather than with their surface (the desktop's under the windows,
/// Deskbar's under a notification banner). With the overview out on
/// `output`, it stands in for the windows.
fn space_elements<R>(renderer: &mut R, space: &Space<WindowElement>, output: &Output, overview: Option<&crate::overview::Overview>) -> Vec<OutputRenderElements<R, WindowRenderElement<R>>>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Clone + Send + 'static,
{
    let scale = output.current_scale().fractional_scale();
    let capturing = CAPTURING.with(std::cell::Cell::get);
    let layers: Vec<(LayerSurface, Point<f64, Logical>)> = {
        let map = layer_map_for_output(output);
        // (In Rescue, only Rescue's own. In a recording or a share, never a
        // recording's controls nor a saved picture's card: on the screen,
        // not in what's recorded; in a screenshot, never that card:
        // `left_out`.)
        map.layers()
            .rev()
            .filter(|l| crate::rescue::shows_layer(l))
            .filter(|l| !left_out(capturing, l.namespace()))
            .filter_map(|l| crate::shell::layer_frame(output, &map, l).map(|g| (l.clone(), g.rect.loc)))
            .collect()
    };
    let mut out = Vec::new();
    // A surface alone (`tree`): the Overlay layer's with its menus below.
    let tree = |renderer: &mut R, out: &mut Vec<_>, surface: &WlSurface, at: Point<f64, Logical>| {
        let elements: Vec<WaylandSurfaceRenderElement<R>> = render_elements_from_surface_tree(renderer, surface, at.to_physical(scale).to_i32_round(), scale, 1.0, Kind::Unspecified);
        out.extend(elements.into_iter().map(|e| OutputRenderElements::Space(SpaceRenderElements::Surface(e))));
    };
    let t = std::time::Instant::now();
    // The Overlay layer, its menus over each surface with their shadows
    // under them (`shell::shadow`), as Smithay draws a layer and its
    // popups but for the shadows: drawn whole, its menus had none
    // (Astra's review, 2026-11-28).
    for (l, at) in layers.iter().filter(|(l, _)| l.layer() == Layer::Overlay) {
        let start = std::time::Instant::now();
        let location = at.to_physical(scale).to_i32_round();
        for (popup, offset) in smithay::desktop::PopupManager::popups_for_surface(l.wl_surface()) {
            let from = (offset - popup.geometry().loc).to_f64().to_physical(scale).to_i32_round();
            let elements: Vec<WaylandSurfaceRenderElement<R>> = render_elements_from_surface_tree(renderer, popup.wl_surface(), location + from, scale, 1.0, Kind::Unspecified);
            out.extend(elements.into_iter().map(|e| OutputRenderElements::Space(SpaceRenderElements::Surface(e))));
            if let Some(shown) = crate::shell::shadow::casts(popup.wl_surface()) {
                let rect = Rectangle::new(location + from + shown.loc.to_physical_precise_round(scale), shown.size.to_physical_precise_round(scale));
                let shadow = crate::shell::shadow::elements(renderer, popup.wl_surface(), rect, scale, 1.0);
                out.extend(shadow.into_iter().map(|e| OutputRenderElements::Space(SpaceRenderElements::Element(Wrap::from(crate::shell::WindowRenderElement::Tab(e))))));
            }
        }
        let elements: Vec<WaylandSurfaceRenderElement<R>> = render_elements_from_surface_tree(renderer, l.wl_surface(), location, scale, 1.0, Kind::Unspecified);
        out.extend(elements.into_iter().map(|e| OutputRenderElements::Space(SpaceRenderElements::Surface(e))));
        slow_elements(start, || format!("layer {}", l.namespace()));
    }
    for (menu, at) in crate::shell::layer_menus(output, &crate::shell::MENU_LAYERS) {
        tree(renderer, &mut out, &menu, at);
        // Its shadow, under it (`shell::shadow`), as a window's menu has.
        if let Some(shown) = crate::shell::shadow::casts(&menu) {
            let rect = Rectangle::new((at + shown.loc.to_f64()).to_physical(scale).to_i32_round(), shown.size.to_physical_precise_round(scale));
            let shadow = crate::shell::shadow::elements(renderer, &menu, rect, scale, 1.0);
            out.extend(shadow.into_iter().map(|e| OutputRenderElements::Space(SpaceRenderElements::Element(Wrap::from(crate::shell::WindowRenderElement::Tab(e))))));
        }
    }
    // The windows' menus go here, over Deskbar (gathered with them).
    let menus_at = out.len();
    let mut menus = Vec::new();
    // The Top layer itself (Deskbar, banners), its menus over it all.
    for (l, at) in layers.iter().filter(|(l, _)| l.layer() == Layer::Top) {
        tree(renderer, &mut out, l.wl_surface(), *at);
    }
    part("gather: upper layers", t);
    let t = std::time::Instant::now();
    let window = |e| OutputRenderElements::Space(SpaceRenderElements::Element(Wrap::from(e)));
    if let (Some(region), Some(overview)) = (space.output_geometry(output), overview.filter(|o| o.shows(&output.name()))) {
        out.extend(overview.elements(renderer, output, region.loc, region.size));
    } else if let Some(region) = space.output_geometry(output) {
        // As `Space::render_elements_for_region` draws them, but for the
        // spotlight while switching: its dim under the windows it keeps
        // bright (the front ones), over the rest.
        let area = Rectangle::from_size(region.size.to_f64().to_physical(scale).to_i32_ceil());
        let mut dim = crate::spotlight::dim(&output.name(), area);
        let presel = crate::shell::autotile::presel_shown();
        // Sliding to the workspace beside under a swipe's fingers
        // (`swipe.rs`): the workspace's windows that far to the side
        // (not those on every workspace), a full-screen one too.
        let slide = crate::swipe::drawn(&output.name());
        let shift = |w: &WindowElement| -> Point<f64, Logical> {
            let slides = slide.as_ref().filter(|_| !w.meta().pip.get() && !w.meta().all_workspaces.get());
            (slides.map_or(0.0, |s| s.offset), 0.0).into()
        };
        for w in space.elements().rev() {
            let (Some(bbox), Some(at)) = (space.element_bbox(w), space.element_location(w)) else { continue };
            // (Its menus' shadows reach past it: a menu at a display's edge
            // throws one onto the display beside it: Astra's review,
            // 2026-11-29.)
            let reach = crate::shell::shadow::REACH;
            let bbox = Rectangle::new(bbox.loc - Point::from((reach, reach)), bbox.size + Size::from((2 * reach, 2 * reach)));
            // Behind the window Focus shows (`shell::modes`), or filling
            // a display (drawn by that one).
            // (Kept to another display: not drawn on this one.)
            if !region.overlaps(bbox) || w.meta().covered.get() || w.meta().fullscreen.get() && slide.is_none() || w.meta().confined.borrow().as_ref().is_some_and(|(_, c)| !c.overlaps(region)) {
                continue;
            }
            if dim.as_ref().is_some_and(|(bright, _)| !bright.contains(&w.id())) {
                out.push(window(WindowRenderElement::Decoration(dim.take().unwrap().1)));
            }
            // The half of its tile the next window takes (preselected): in
            // front of it, tinted.
            if let Some((_, dir)) = presel.filter(|(id, _)| *id == w.id())
                && let Some(frame) = space.element_geometry(w)
            {
                let half = crate::shell::autotile::presel_half(frame, dir);
                let at = Rectangle::new(half.loc - region.loc, half.size).to_f64().to_physical(scale).to_i32_round();
                out.push(window(WindowRenderElement::Decoration(presel_element(&output.name(), at))));
            }
            let location = ((at - SpaceElement::geometry(w).loc - region.loc).to_f64() + shift(w)).to_physical_precise_round(scale);
            let start = std::time::Instant::now();
            let elements: Vec<WindowRenderElement<R>> = w.render_parts(renderer, location, scale.into(), 1.0, false);
            menus.extend(w.menu_elements(renderer, location, scale.into(), 1.0).into_iter().map(window));
            slow_elements(start, || format!("window {} {:?}", w.id(), SpaceElement::geometry(w).size));
            out.extend(elements.into_iter().map(window));
        }
        if let Some((_, d)) = dim {
            out.push(window(WindowRenderElement::Decoration(d)));
        }
        // The workspace beside, coming in: its windows as they were left
        // (parked, each shows its last frame), as `workspace_picture`
        // draws them for a share of it.
        if let Some(slide) = &slide {
            let by: Point<f64, Logical> = (slide.beside_offset, 0.0).into();
            for (w, at) in &slide.beside {
                let location = ((*at - SpaceElement::geometry(w).loc - region.loc).to_f64() + by).to_physical_precise_round(scale);
                let elements: Vec<WindowRenderElement<R>> = w.render_parts(renderer, location, scale.into(), 1.0, false);
                out.extend(elements.into_iter().map(window));
            }
        }
    }
    out.splice(menus_at..menus_at, menus);
    part("gather: windows", t);
    // The lower layers themselves, without their menus.
    let t = std::time::Instant::now();
    for (l, at) in layers.iter().filter(|(l, _)| matches!(l.layer(), Layer::Bottom | Layer::Background)) {
        tree(renderer, &mut out, l.wl_surface(), *at);
    }
    part("gather: lower layers", t);
    out
}

thread_local! {
    /// The parts of the look being drawn and what each took, for the
    /// timings (`part`, `take_parts`).
    static PARTS: std::cell::RefCell<Vec<(&'static str, std::time::Duration)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Part `name` of a look done, since `start` (`Timings::phases`).
pub fn part(name: &'static str, start: std::time::Instant) {
    PARTS.with(|p| p.borrow_mut().push((name, start.elapsed())));
}

/// Part `name` of a look done, in `took` (Smithay's compositor phases,
/// `PHASE_HOOK`).
pub fn add_part(name: &'static str, took: std::time::Duration) {
    PARTS.with(|p| p.borrow_mut().push((name, took)));
}

/// The parts of the look just done (`part`).
pub fn take_parts() -> Vec<(&'static str, std::time::Duration)> {
    PARTS.with(|p| std::mem::take(&mut *p.borrow_mut()))
}

/// What took over 4 ms to gather (most likely importing a buffer it had
/// just committed), named by `what`, in the log.
fn slow_elements(start: std::time::Instant, what: impl FnOnce() -> String) {
    let took = start.elapsed();
    if took > std::time::Duration::from_millis(4) {
        tracing::info!("slow elements: {} took {:.1} ms", what(), took.as_secs_f64() * 1e3);
    }
}

pub fn output_elements<R>(
    output: &Output,
    space: &Space<WindowElement>,
    custom_elements: impl IntoIterator<Item = CustomRenderElements<R>>,
    renderer: &mut R,
    overview: Option<&crate::overview::Overview>,
    desktop_color: Color32F,
    locked: bool,
) -> (Vec<OutputRenderElements<R, WindowRenderElement<R>>>, Color32F)
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Clone + Send + 'static,
{
    let fullscreen = crate::shell::shown_fullscreen(space, output).is_some();
    let warm = keep_warm(output, fullscreen).map(|e| OutputRenderElements::Custom(CustomRenderElements::Warm(e)));
    if warm_uploads() {
        crate::shell::deco::warm_tab_upload(renderer);
    }
    let (mut elements, clear) = gather_elements(output, space, custom_elements, renderer, overview, desktop_color, locked);
    if let Some(warm) = warm {
        elements.insert(0, warm);
    }
    (elements, clear)
}

/// How long the GPU driver keeps memory for a frame's commands that no
/// frame used (Mesa's, at least; Asahi's drops it after about 2 s).
const WARM_EVERY: std::time::Duration = std::time::Duration::from_secs(1);
/// Kept warm this long after the last frame that drew something.
const WARM_FOR: std::time::Duration = std::time::Duration::from_secs(120);

/// The frames' memory kept warm (`keep_warm`): each screen's pixel, the
/// commit they share, when it last changed, and when a frame last drew
/// anything else.
struct Warm {
    ids: std::collections::HashMap<String, Id>,
    commit: CommitCounter,
    bumped: std::time::Instant,
    drawn: std::time::Instant,
    /// When the uploads that keep the driver's staging memory warm were
    /// last done (`warm_uploads`).
    uploaded: std::time::Instant,
    /// What each screen last had of the pixel (its commit, or none).
    shown: std::collections::HashMap<String, Option<CommitCounter>>,
    /// The screen whose frame being gathered changed its pixel.
    changed: Option<String>,
}

thread_local! {
    static WARM: std::cell::RefCell<Warm> = std::cell::RefCell::new(Warm {
        ids: Default::default(),
        commit: CommitCounter::default(),
        bumped: std::time::Instant::now(),
        drawn: std::time::Instant::now(),
        uploaded: std::time::Instant::now(),
        shown: Default::default(),
        changed: None,
    });
}

/// Whether the frames' memory is kept warm now (`keep_warm`): for
/// `WARM_FOR` after a frame last drew something, and never on a screen
/// nobody sits at (an agent's: `power::unattended`). What it buys is
/// the first frame after a pause 10–30 ms sooner, which nobody there
/// sees; what it cost there was a look a second, and a frame drawn, on
/// every agent's screen for two minutes after anything on it drew
/// (2026-11-20: an agent's screen sitting still woke its app_server 8
/// times a second for it, 2 without).
fn warm_now(unattended: bool, drawn_ago: std::time::Duration) -> bool {
    !unattended && drawn_ago <= WARM_FOR
}

/// A pixel of nothing in the screen's top left corner, changed every
/// second while the desktop is in use, so a frame is drawn: the GPU
/// driver keeps memory for a frame's commands only while frames use it,
/// and getting more maps it into the GPU's address space, which can hold
/// the CPU for tens of milliseconds while the GPU is busy (Apple's: the
/// first frames after a pause took 10–30 ms). Drawing a pixel costs
/// nothing to see. It stays, on top, its place in the stack kept: smithay
/// counts an element's place from the top, so a pixel coming and going
/// there moved every other element's and damaged the whole display, two
/// full redraws a second; kept, only its commit changes, and only its
/// pixel is drawn. Over a full-screen window it's there only for a frame
/// or two each second (and one more as it goes), so the window still
/// goes straight to the display between.
fn keep_warm(output: &Output, fullscreen: bool) -> Option<smithay::backend::renderer::element::solid::SolidColorRenderElement> {
    WARM.with(|w| {
        let mut w = w.borrow_mut();
        let now = std::time::Instant::now();
        if now - w.bumped >= WARM_EVERY && warm_now(crate::power::unattended(), now - w.drawn) {
            w.commit.increment();
            w.bumped = now;
        }
        // (Over a full-screen window, every screen's next frame, whatever
        // its rate.)
        let showing = (!fullscreen || now - w.bumped <= std::time::Duration::from_millis(30)).then_some(w.commit);
        let name = output.name();
        let changed = w.shown.insert(name.clone(), showing) != Some(showing);
        w.changed = changed.then(|| name.clone());
        showing?;
        let id = w.ids.entry(name).or_insert_with(Id::new).clone();
        Some(smithay::backend::renderer::element::solid::SolidColorRenderElement::new(id, Rectangle::from_size((1, 1).into()), w.commit, [0.0, 0.0, 0.0, 0.0], Kind::Unspecified))
    })
}

/// Whether this frame does the uploads that keep the driver's memory for
/// writing textures warm (once each time `keep_warm`'s pixel changes).
fn warm_uploads() -> bool {
    WARM.with(|w| {
        let mut w = w.borrow_mut();
        let due = w.uploaded < w.bumped;
        if due {
            w.uploaded = w.bumped;
        }
        due
    })
}

/// Whether the frame just gathered for `output` changed `keep_warm`'s
/// pixel: a resting display's look that found only that stays resting.
pub fn warm_changed(output: &Output) -> bool {
    WARM.with(|w| w.borrow().changed.as_deref() == Some(output.name().as_str()))
}

/// Whether displays rest (`OLO_REST=off`, or `Request::SetResting` at
/// run time, stops it). The first time on real displays it made the
/// desktop stutter: every pointer motion woke every resting display for a
/// look, each with a DRM test commit, up to four a frame, and a scroll's
/// glide went on at ten frames a second once nothing changed. Now pointer
/// motion and scrolling wake only the displays under the pointer, a woken
/// look comes a frame after the last at the soonest (for the next vblank),
/// and nothing rests while something of app_server's own moves
/// (`keeps_awake`): headless, scrolling as smooth as without (glides
/// smoother), a storm of pointer motion no dearer, an idle display ten
/// looks a second.
pub fn rests(_real: bool) -> bool {
    match REST.load(std::sync::atomic::Ordering::Relaxed) {
        ON => true,
        OFF => false,
        _ => {
            let from_env = match std::env::var("OLO_REST").as_deref() {
                Ok("on") => ON,
                Ok("off") => OFF,
                _ => DEFAULT,
            };
            let _ = REST.compare_exchange(UNSET, from_env, std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed);
            REST.load(std::sync::atomic::Ordering::Relaxed) != OFF
        }
    }
}

/// Resting on or off for every display from now (`Request::SetResting`),
/// or (None) as the backend has it.
pub fn set_rests(on: Option<bool>) {
    REST.store(
        match on {
            Some(true) => ON,
            Some(false) => OFF,
            None => DEFAULT,
        },
        std::sync::atomic::Ordering::Relaxed,
    );
}

static REST: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(UNSET);
const UNSET: u8 = 0;
const DEFAULT: u8 = 1;
const ON: u8 = 2;
const OFF: u8 = 3;

/// Frames in a row with nothing new after which a display rests: it
/// looks again only after `rest_for`, or at once when woken
/// (`Backend::wake`: a commit on it, input, a request, the windows
/// changing). Looking costs gathering every element on it and comparing
/// them: done 120 times a second for each display, it kept an idle
/// app_server at a fifth of a core. Few, as what comes next wakes it
/// anyway: a blinking cursor's frame was followed by twelve looks.
pub const IDLE_FRAMES: u32 = 3;
/// How long a resting display waits before it looks anyway (unless
/// woken): while the desktop is in use, until `keep_warm`'s pixel is due
/// (a second at most; not on an agent's screen, `warm_now`); then
/// `IDLE_SAFETY`, a safety net for something
/// that changed without waking it (none found: a headless shell session
/// used for minutes, windows opened, tiled, dragged, typed in, menus,
/// tips, the overview, the switcher, a volume key, 2026-11-07; the debug
/// line "a resting display found something new" says where). Before, it
/// looked every 100 ms, whatever: ten looks a second a display, each
/// gathering and comparing everything on it.
pub fn rest_for() -> std::time::Duration {
    WARM.with(|w| {
        let w = w.borrow();
        let now = std::time::Instant::now();
        if warm_now(crate::power::unattended(), now - w.drawn) {
            // (A hair after it's due, so the look changes it.)
            (w.bumped + WARM_EVERY).saturating_duration_since(now).max(std::time::Duration::from_millis(20)) + std::time::Duration::from_millis(2)
        } else {
            IDLE_SAFETY
        }
    })
}

/// A resting display's look when nothing at all is due (`rest_for`).
pub const IDLE_SAFETY: std::time::Duration = std::time::Duration::from_secs(10);

/// A frame was drawn (`drew`: anything at all): unless it was the
/// screens' frames for `keep_warm`'s pixel (any in the few milliseconds
/// after it changed), the desktop is in use.
pub fn frame_done(drew: bool) {
    WARM.with(|w| {
        let mut w = w.borrow_mut();
        let now = std::time::Instant::now();
        if drew && now - w.bumped > std::time::Duration::from_millis(60) {
            w.drawn = now;
        }
    });
}

fn gather_elements<R>(
    output: &Output,
    space: &Space<WindowElement>,
    custom_elements: impl IntoIterator<Item = CustomRenderElements<R>>,
    renderer: &mut R,
    overview: Option<&crate::overview::Overview>,
    desktop_color: Color32F,
    locked: bool,
) -> (Vec<OutputRenderElements<R, WindowRenderElement<R>>>, Color32F)
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Clone + Send + 'static,
{
    // The brightness / volume indicator, over everything but the pointer.
    let screen = space.output_geometry(output).map(|g| g.size).unwrap_or_default();
    let indicator = crate::osd::element(renderer, output, screen).map(|e| OutputRenderElements::Custom(CustomRenderElements::Overlay(e)));
    // A tab's cut title, whole (`tabtip`), as high.
    let tab_tip = crate::tabtip::element(renderer, output).map(|e| OutputRenderElements::Custom(CustomRenderElements::Overlay(e)));
    // A held letter's accents (`accents`), over the window typed in, a
    // full-screen one too.
    let accents = crate::accents::element(renderer, output).map(|e| OutputRenderElements::Custom(CustomRenderElements::Overlay(e)));
    // Clicks and keys shown (`showing`), as high: in captures too; and
    // under them the places a window being dragged can be let go into
    // (`shell::snap`).
    let mut shown: Vec<_> = crate::shell::snap::elements(renderer, output).into_iter().map(|e| OutputRenderElements::Custom(CustomRenderElements::Overlay(e))).collect();
    shown.extend(crate::showing::elements(renderer, output, screen).into_iter().map(|e| OutputRenderElements::Custom(CustomRenderElements::Overlay(e))));
    // Locked: nothing but what the caller passed (the pointer and the lock
    // screen) over an opaque background.
    if locked {
        let [r, g, b, a] = crate::lock::BACKGROUND;
        let mut elements: Vec<_> = custom_elements.into_iter().map(OutputRenderElements::from).collect();
        add_indicator(&mut elements, indicator);
        for e in shown {
            add_indicator(&mut elements, Some(e));
        }
        return (elements, Color32F::new(r, g, b, a));
    }
    // (In Rescue a full-screen window is put away with the rest. While its
    // workspace slides, it slides with the rest: `space_elements`.)
    if let Some(window) = crate::shell::shown_fullscreen(space, output).filter(|_| !crate::swipe::sliding(&output.name())) {
        let scale = output.current_scale().fractional_scale().into();
        // (Its menus drawn as every window's are, with their shadows, then
        // the window: drawn whole, its own context menu had none: Astra's
        // review, 2026-11-29.)
        let mut window_render_elements: Vec<WindowRenderElement<R>> = window.menu_elements(renderer, (0, 0).into(), scale, 1.0);
        window_render_elements.extend(window.render_parts::<R, WindowRenderElement<R>>(renderer, (0, 0).into(), scale, 1.0, false));
        // What's in front of it (a dialog, a new window), over it, as
        // `space_elements` draws windows, their menus over them all.
        let mut front = Vec::new();
        let mut menus = Vec::new();
        if let Some(region) = space.output_geometry(output) {
            for w in crate::shell::in_front_of_fullscreen(space, output, &window) {
                let Some(at) = space.element_location(&w) else { continue };
                let location = (at - SpaceElement::geometry(&w).loc - region.loc).to_physical_precise_round(scale);
                let menu: Vec<WindowRenderElement<R>> = w.menu_elements(renderer, location, scale, 1.0);
                menus.extend(menu.into_iter().map(|e| OutputRenderElements::Window(Wrap::from(e))));
                let parts: Vec<WindowRenderElement<R>> = w.render_parts(renderer, location, scale, 1.0, false);
                front.extend(parts.into_iter().map(|e| OutputRenderElements::Window(Wrap::from(e))));
            }
        }

        let elements = custom_elements
            .into_iter()
            .map(OutputRenderElements::from)
            .chain(menus)
            .chain(front)
            .chain(window_render_elements.into_iter().map(|e| OutputRenderElements::Window(Wrap::from(e))))
            .collect::<Vec<_>>();
        let mut elements = elements;
        add_indicator(&mut elements, indicator);
        add_indicator(&mut elements, accents);
        for e in shown {
            add_indicator(&mut elements, Some(e));
        }
        (elements, CLEAR_COLOR_FULLSCREEN)
    } else {
        let mut output_render_elements = custom_elements.into_iter().map(OutputRenderElements::from).collect::<Vec<_>>();
        // Preferences ▸ Display ▸ Identify, over the windows.
        output_render_elements.extend(crate::identify::element(renderer, output).map(|e| OutputRenderElements::Custom(CustomRenderElements::Overlay(e))));
        add_indicator(&mut output_render_elements, indicator);
        add_indicator(&mut output_render_elements, tab_tip);
        add_indicator(&mut output_render_elements, accents);
        for e in crate::shell::bundles::preview::elements(output) {
            add_indicator(&mut output_render_elements, Some(OutputRenderElements::Window(Wrap::from(WindowRenderElement::Decoration(e)))));
        }
        for e in shown {
            add_indicator(&mut output_render_elements, Some(e));
        }

        crate::shell::groups::mark_behind(space);
        crate::shell::modes::mark_covered(space);
        output_render_elements.extend(space_elements(renderer, space, output, overview));
        // The wallpaper goes under everything, over the workspace colour
        // (none in Rescue).
        let start = std::time::Instant::now();
        let wallpaper = if crate::rescue::active() { Vec::new() } else { crate::wallpaper::element(renderer, output) };
        output_render_elements.extend(wallpaper.into_iter().map(|e| OutputRenderElements::Custom(CustomRenderElements::Overlay(e))));
        // Under it, the colour of a workspace sliding in beside the one
        // showing (whose colour is the clear colour): `swipe.rs`.
        let height = (f64::from(screen.h) * output.current_scale().fractional_scale()).ceil() as i32;
        if let Some(fill) = crate::swipe::beside_fill(&output.name(), output.current_scale().fractional_scale(), height) {
            output_render_elements.push(OutputRenderElements::Custom(CustomRenderElements::Warm(fill)));
        }
        slow_elements(start, || "the wallpaper".into());
        part("gather: wallpaper", start);

        (output_render_elements, desktop_color)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_output<'a, 'd, R>(
    output: &'a Output,
    space: &'a Space<WindowElement>,
    custom_elements: impl IntoIterator<Item = CustomRenderElements<R>>,
    renderer: &'a mut R,
    framebuffer: &'a mut R::Framebuffer<'_>,
    damage_tracker: &'d mut OutputDamageTracker,
    age: usize,
    overview: Option<&crate::overview::Overview>,
    desktop_color: Color32F,
    locked: bool,
    fit: Option<Fit>,
) -> Result<RenderOutputResult<'d>, OutputDamageTrackerError<R::Error>>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Clone + Send + 'static,
{
    let start = std::time::Instant::now();
    let cpu = ThreadUse::now();
    let (elements, clear_color) = output_elements(output, space, custom_elements, renderer, overview, desktop_color, locked);
    let elements = frame(elements, fit);
    note_content(output, &elements);
    let gathered = start.elapsed();
    part("gather (all)", start);
    let t = std::time::Instant::now();
    let result = damage_tracker.render_output(renderer, framebuffer, age, &elements, clear_color);
    part("damage and draw", t);
    // A frame over a 120 Hz frame's time says where it went: gathering the
    // elements (which imports what clients committed) or drawing them.
    let took = start.elapsed();
    frame_done(result.as_ref().is_ok_and(|r| r.damage.is_some_and(|d| !d.is_empty())));
    // Which elements weren't in the output's last frame (a texture, or a
    // kind of drawing, new to the GPU may cost it more the first time).
    let ids: std::collections::HashSet<Id> = elements.iter().map(|e| e.id().clone()).collect();
    let new = LAST_IDS.with(|last| {
        let mut last = last.borrow_mut();
        let seen = last.entry(output.name()).or_default();
        let new = ids.difference(seen).count();
        *seen = ids;
        new
    });
    if took > std::time::Duration::from_micros(8_333) {
        let damaged: i64 = match &result {
            Ok(r) => r.damage.map_or(0, |d| d.iter().map(|r| r.size.w as i64 * r.size.h as i64).sum()),
            Err(_) => 0,
        };
        // (Whether it was working, waiting for the GPU or a lock, or
        // waiting for a CPU while others ran.)
        let used = ThreadUse::now().since(&cpu);
        tracing::info!(
            "slow frame on {}: {:.1} ms gathering {} elements ({new} new), {:.1} ms drawing {:.1} Mpx; {used}",
            output.name(),
            gathered.as_secs_f64() * 1e3,
            elements.len(),
            (took - gathered).as_secs_f64() * 1e3,
            damaged as f64 / 1e6,
        );
    }
    result
}

/// One element of a frame, as far as what it shows goes: which, its
/// content's commit, where, how see-through.
type Shown = (Id, CommitCounter, Rectangle<i32, Physical>, u32);

thread_local! {
    /// Whether the frames drawn now are watched (`watch_content`).
    static WATCHED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Each watched display's last frame, the keep-warm pixel aside.
    static CONTENT: std::cell::RefCell<std::collections::HashMap<String, Vec<Shown>>> = Default::default();
    /// Whether the frame just gathered shows something new.
    static CHANGED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// Whether the next frames are watched for what they show (someone takes
/// `EventKind::Painted`): only then is each compared with the last.
pub fn watch_content(on: bool) {
    WATCHED.with(|w| w.set(on));
}

/// Whether the frame just drawn showed anything new, `keep_warm`'s
/// pixel aside. True when not watched.
pub fn content_changed() -> bool {
    CHANGED.with(|c| c.get())
}

fn note_content<E: Element>(output: &Output, elements: &[E]) {
    if !WATCHED.with(|w| w.get()) {
        CHANGED.with(|c| c.set(true));
        return;
    }
    let scale = output.current_scale().fractional_scale();
    let name = output.name();
    let warm = WARM.with(|w| w.borrow().ids.get(&name).cloned());
    let now: Vec<Shown> = elements.iter().filter(|e| Some(e.id()) != warm.as_ref()).map(|e| (e.id().clone(), e.current_commit(), e.geometry(scale.into()), e.alpha().to_bits())).collect();
    let changed = CONTENT.with(|c| c.borrow_mut().insert(name, now.clone()).is_none_or(|last| last != now));
    CHANGED.with(|c| c.set(changed));
}

/// What this thread has used: CPU time, and how often it gave the CPU up
/// to wait (for the GPU, a lock, a file) or had it taken (by another
/// thread or program, its time up).
pub struct ThreadUse {
    pub cpu_ms: f64,
    pub waits: i64,
    pub preempted: i64,
    /// Pages it touched that weren't in memory: read back from swap or a
    /// file (major), or made (minor).
    pub major_faults: i64,
    pub minor_faults: i64,
}

impl ThreadUse {
    pub fn now() -> ThreadUse {
        // SAFETY: getrusage fills the struct it is given.
        let mut u: libc::rusage = unsafe { std::mem::zeroed() };
        unsafe { libc::getrusage(libc::RUSAGE_THREAD, &mut u) };
        let ms = |t: libc::timeval| t.tv_sec as f64 * 1e3 + t.tv_usec as f64 / 1e3;
        ThreadUse { cpu_ms: ms(u.ru_utime) + ms(u.ru_stime), waits: u.ru_nvcsw, preempted: u.ru_nivcsw, major_faults: u.ru_majflt, minor_faults: u.ru_minflt }
    }

    pub fn since(&self, before: &ThreadUse) -> ThreadUse {
        ThreadUse {
            cpu_ms: self.cpu_ms - before.cpu_ms,
            waits: self.waits - before.waits,
            preempted: self.preempted - before.preempted,
            major_faults: self.major_faults - before.major_faults,
            minor_faults: self.minor_faults - before.minor_faults,
        }
    }
}

impl std::fmt::Display for ThreadUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:.1} ms on a CPU, {} waits, {} times preempted, {} pages faulted in ({} from swap or files)",
            self.cpu_ms,
            self.waits,
            self.preempted,
            self.major_faults + self.minor_faults,
            self.major_faults
        )
    }
}

thread_local! {
    /// Each output's last frame's elements (`render_output`).
    static LAST_IDS: std::cell::RefCell<std::collections::HashMap<String, std::collections::HashSet<Id>>> = Default::default();
}

/// Render `output` offscreen and read it back (see screenshot.rs).
pub fn capture<R, T>(
    renderer: &mut R,
    output: &Output,
    space: &Space<WindowElement>,
    overlays: Vec<CustomRenderElements<R>>,
    overview: Option<&crate::overview::Overview>,
    clear_color: Color32F,
    locked: bool,
) -> Result<image::RgbaImage, String>
where
    R: Renderer + ImportAll + ImportMem + Offscreen<T> + ExportMem,
    T: Clone + 'static,
    R::TextureId: Clone + Send + 'static,
    R::Error: std::fmt::Display,
{
    let readback = capture_start(renderer, output, space, overlays, overview, clear_color, locked)?;
    offscreen_finish(renderer, readback)
}

/// [`capture`], its pixels on their way back ([`offscreen_start`]).
pub fn capture_start<R, T>(
    renderer: &mut R,
    output: &Output,
    space: &Space<WindowElement>,
    overlays: Vec<CustomRenderElements<R>>,
    overview: Option<&crate::overview::Overview>,
    clear_color: Color32F,
    locked: bool,
) -> Result<Readback<R::TextureMapping>, String>
where
    R: Renderer + ImportAll + ImportMem + Offscreen<T> + ExportMem,
    T: Clone + 'static,
    R::TextureId: Clone + Send + 'static,
    R::Error: std::fmt::Display,
{
    let size = crate::capture::size(output).ok_or("output has no mode")?;
    let scale = output.current_scale().fractional_scale();
    // (A screenshot is the screen as it is: never a recording's zoom.)
    let (elements, clear_color) = capture_elements(renderer, output, space, overlays, overview, clear_color, locked, None, false);
    offscreen_start(renderer, size, scale, &elements, clear_color)
}

thread_local! {
    /// Set while a capture's elements are gathered (`capture_elements`):
    /// a capture session's (a recording's, a screen share's: `zoomable`,
    /// true) or a screenshot's (an agent's look included, false); None
    /// while the screen's own are (`left_out`).
    static CAPTURING: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether the layer surface `namespace` names is left out of what's
/// gathered for `capturing` (`CAPTURING`). A capture session leaves out
/// what's only for the person's screen (a recording's controls,
/// `only_on_the_screen`). A screenshot is the screen as it is, but for
/// the card a Screenshot from before an upgrade puts up as it saves a
/// picture (`AFTER_NAMESPACE`): it was in the next one taken, Screenshot
/// putting away only the notifications' banners now. The screen itself
/// shows everything.
fn left_out(capturing: Option<bool>, namespace: &str) -> bool {
    match capturing {
        Some(true) => olo_protocol::recording::only_on_the_screen(namespace),
        Some(false) => namespace == olo_protocol::recording::AFTER_NAMESPACE,
        None => false,
    }
}

/// While alive, the elements gathered are a capture's: a capture
/// session's (`session`), or a screenshot's.
struct Capturing;

impl Capturing {
    fn new(session: bool) -> Capturing {
        CAPTURING.with(|c| c.set(Some(session)));
        Capturing
    }
}

impl Drop for Capturing {
    fn drop(&mut self) {
        CAPTURING.with(|c| c.set(None));
    }
}

/// What a picture of `output` shows (a mirror's is its source's, fitted),
/// with the pointer over it when `pointer` gives where it is and what it
/// shows; and the background. `zoomable`: a capture session's (a
/// recording, a screen share), drawn as a recording's zoom has it; a
/// screenshot never is.
#[allow(clippy::too_many_arguments)]
pub fn capture_elements<R>(
    renderer: &mut R,
    output: &Output,
    space: &Space<WindowElement>,
    mut overlays: Vec<CustomRenderElements<R>>,
    overview: Option<&crate::overview::Overview>,
    clear_color: Color32F,
    locked: bool,
    pointer: Option<(Point<f64, Logical>, &smithay::input::pointer::CursorImageStatus)>,
    zoomable: bool,
) -> (Vec<FrameElements<R, WindowRenderElement<R>>>, Color32F)
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: smithay::backend::renderer::Texture + Clone + Send + 'static,
{
    let _capturing = Capturing::new(zoomable);
    let source = mirror_source(output);
    let fit = source.as_ref().map(|s| fit_outputs(output, s, space));
    let from = source.as_ref().unwrap_or(output);
    // A recording's zoom (`zoom`; not a mirror's): drawn magnified, the
    // shortcut's key cap apart, in its place over it.
    let geo = space.output_geometry(from).unwrap_or_default();
    let zoom = if zoomable && fit.is_none() && !locked { crate::zoom::view(&from.name(), geo.size.to_f64(), pointer.map(|(at, _)| at - geo.loc.to_f64())) } else { None };
    if let Some((at, status)) = pointer {
        overlays.splice(0..0, pointer_elements(renderer, from, space, at, status));
    }
    // A recording's caption (captures only, over all, unzoomed).
    let caption = |renderer: &mut R| -> Vec<FrameElements<R, WindowRenderElement<R>>> {
        if !zoomable {
            return Vec::new();
        }
        let size = crate::capture::size(output).unwrap_or_default();
        crate::showing::caption_elements(renderer, size, output.current_scale().fractional_scale())
            .into_iter()
            .map(|e| FrameElements::Normal(OutputRenderElements::Custom(CustomRenderElements::Overlay(e))))
            .collect()
    };
    let Some((k, corner)) = zoom else {
        let (elements, clear_color) = output_elements::<R>(from, space, overlays, renderer, overview, clear_color, locked);
        let mut framed = frame(elements, fit);
        framed.splice(0..0, caption(renderer));
        return (framed, clear_color);
    };
    let ((elements, clear_color), chord) = crate::showing::apart(renderer, from, geo.size, |renderer| output_elements::<R>(from, space, overlays, renderer, overview, clear_color, locked));
    let scale = from.current_scale().fractional_scale();
    let offset = Point::<f64, Logical>::from((-corner.x * k, -corner.y * k)).to_physical(scale).to_i32_round();
    let mut framed = frame(elements, Some(Fit { factor: k, offset }));
    framed.splice(0..0, chord.into_iter().map(|e| FrameElements::Normal(OutputRenderElements::Custom(CustomRenderElements::Overlay(e)))));
    framed.splice(0..0, caption(renderer));
    (framed, clear_color)
}

/// A picture of window `id` alone, for a screen share of it: only what
/// its client draws (no tab or border), whole even when it is behind
/// another of its group's tabs, at the scale of the screen it is mostly
/// on; the elements, and its size in pixels and that scale. One `parked`
/// (on another workspace, hidden) is drawn from what it showed last, at
/// `output`'s scale (the display it's parked on, whose frame this is).
pub fn window_picture<R>(
    renderer: &mut R,
    space: &Space<WindowElement>,
    parked: &[WindowElement],
    output: &Output,
    id: u64,
) -> Option<(Vec<FrameElements<R, WindowRenderElement<R>>>, Size<i32, Physical>, f64)>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: smithay::backend::renderer::Texture + Clone + Send + 'static,
{
    let (window, scale) = match space.elements().find(|w| w.id() == id) {
        Some(w) => (w, space.outputs_for_element(w).first().map_or(1.0, |o| o.current_scale().fractional_scale())),
        None => (parked.iter().find(|w| w.id() == id)?, output.current_scale().fractional_scale()),
    };
    // Drawn from the client's corner: where the window is doesn't
    // matter (as Space draws it, `at - geometry` less the content's
    // place in that, `at` cancelling out).
    let location = (Point::<i32, Logical>::default() - window.content_offset()).to_f64().to_physical(scale).to_i32_round();
    let rect = Rectangle::new(Point::<i32, Logical>::default(), window.content_size());
    // Whole, though it is behind others in its group (marked so again
    // before the next frame).
    window.decoration().behind = false;
    let elements: Vec<WindowRenderElement<R>> = window.render_elements(renderer, location, scale.into(), 1.0);
    let size = rect.size.to_f64().to_physical(scale).to_i32_round();
    let elements = elements.into_iter().map(|e| FrameElements::Normal(OutputRenderElements::Window(Wrap::from(e)))).collect();
    (size.w > 0 && size.h > 0).then_some((elements, size, scale))
}

/// A picture of one of `output`'s workspaces while it shows another, for
/// a share of that workspace: as `space_elements` would draw it if it
/// showed, the layer surfaces over windows (Deskbar, banners; never a
/// recording's controls, and no menus) over `windows` (front first, each
/// where it is, `at`, and drawn from what it showed last, parked) over
/// the layer surfaces under windows, over the wallpaper. With a
/// recording's caption, as a capture of the display has.
pub fn workspace_picture<R>(renderer: &mut R, output: &Output, space: &Space<WindowElement>, windows: &[(WindowElement, Point<i32, Logical>)]) -> Vec<FrameElements<R, WindowRenderElement<R>>>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: smithay::backend::renderer::Texture + Clone + Send + 'static,
{
    let scale = output.current_scale().fractional_scale();
    let Some(region) = space.output_geometry(output) else { return Vec::new() };
    let layers: Vec<(LayerSurface, Point<f64, Logical>)> = {
        let map = layer_map_for_output(output);
        map.layers().rev().filter(|l| !olo_protocol::recording::only_on_the_screen(l.namespace())).filter_map(|l| crate::shell::layer_frame(output, &map, l).map(|g| (l.clone(), g.rect.loc))).collect()
    };
    let mut out: Vec<OutputRenderElements<R, WindowRenderElement<R>>> = Vec::new();
    let surfaces = |renderer: &mut R, out: &mut Vec<_>, of: &[Layer]| {
        for (l, at) in layers.iter().filter(|(l, _)| of.contains(&l.layer())) {
            let elements: Vec<WaylandSurfaceRenderElement<R>> = render_elements_from_surface_tree(renderer, l.wl_surface(), at.to_physical(scale).to_i32_round(), scale, 1.0, Kind::Unspecified);
            out.extend(elements.into_iter().map(|e| OutputRenderElements::Space(SpaceRenderElements::Surface(e))));
        }
    };
    surfaces(renderer, &mut out, &[Layer::Overlay, Layer::Top]);
    for (w, at) in windows {
        let location = (*at - SpaceElement::geometry(w).loc - region.loc).to_physical_precise_round(scale);
        let elements: Vec<WindowRenderElement<R>> = w.render_parts(renderer, location, scale.into(), 1.0, false);
        out.extend(elements.into_iter().map(|e| OutputRenderElements::Space(SpaceRenderElements::Element(Wrap::from(e)))));
    }
    surfaces(renderer, &mut out, &[Layer::Bottom, Layer::Background]);
    out.extend(crate::wallpaper::element(renderer, output).into_iter().map(|e| OutputRenderElements::Custom(CustomRenderElements::Overlay(e))));
    let size = crate::capture::size(output).unwrap_or_default();
    let caption = crate::showing::caption_elements(renderer, size, scale).into_iter().map(|e| OutputRenderElements::Custom(CustomRenderElements::Overlay(e)));
    caption.chain(out).map(FrameElements::Normal).collect()
}

/// The pointer as a capture of `output` draws it, if it is over it.
pub fn pointer_elements<R>(
    renderer: &mut R,
    output: &Output,
    space: &Space<WindowElement>,
    at: Point<f64, Logical>,
    status: &smithay::input::pointer::CursorImageStatus,
) -> Vec<CustomRenderElements<R>>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: smithay::backend::renderer::Texture + Clone + Send + 'static,
{
    let Some(geo) = space.output_geometry(output) else { return Vec::new() };
    captured_pointer(renderer, geo.to_f64(), output.current_scale().fractional_scale(), at, status)
}

/// The pointer as captures draw it into a picture of `area` (points, as
/// the screen has them) at `scale`, the real one being at `at`: where and
/// as large as `showing` has it for recordings (smoothed, larger), else
/// as the screen shows it, the built-in cursor for a named shape or the
/// client's surface. Larger, it's the built-in cursor drawn at that size
/// (a client's own stood in for by it, as screenshots do), never
/// enlarged. Nothing if it isn't over `area`.
pub fn captured_pointer<R>(renderer: &mut R, area: Rectangle<f64, Logical>, scale: f64, at: Point<f64, Logical>, status: &smithay::input::pointer::CursorImageStatus) -> Vec<CustomRenderElements<R>>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: smithay::backend::renderer::Texture + Clone + Send + 'static,
{
    let (at, size) = crate::showing::captured_pointer(at);
    if !area.contains(at) {
        return Vec::new();
    }
    let local = at - area.loc;
    if size > 1.0 {
        let Some(icon) = crate::cursor::pictured(status) else { return Vec::new() };
        let (buffer, image) = crate::cursor::buffer(icon, scale * size);
        let corner = local.to_physical(scale) - Point::from((f64::from(image.hotspot.0), f64::from(image.hotspot.1)));
        return picture(renderer, corner, &buffer, (image.size.0 as i32, image.size.1 as i32), None, Kind::Unspecified).map(CustomRenderElements::Overlay).into_iter().collect();
    }
    let mut pointer = crate::drawing::PointerElement::default();
    let named = crate::cursor::named(status).map(|icon| crate::cursor::buffer(icon, scale));
    if let Some((buffer, image)) = named.as_ref() {
        pointer.set_buffer(buffer.clone(), image);
    }
    pointer.set_status(status.clone());
    let hotspot = crate::cursor::hotspot(status, scale, named.as_ref().map(|(_, image)| image.as_ref()));
    let location = (local.to_physical(scale) - hotspot).to_i32_round();
    pointer.render_elements(renderer, location, scale.into(), 1.0)
}

/// The cursor alone, for a cursor capture (`capture::Captures::cursors`):
/// its picture with its top left at the buffer's, its hotspot where the
/// session says, at `scale` (the built-in cursor for a named shape, else
/// the client's surface).
pub fn cursor_picture<R>(
    renderer: &mut R,
    scale: f64,
    status: &smithay::input::pointer::CursorImageStatus,
    named: Option<&(MemoryRenderBuffer, std::sync::Arc<crate::cursor::Image>)>,
) -> Vec<CustomRenderElements<R>>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: smithay::backend::renderer::Texture + Clone + Send + 'static,
{
    let mut pointer = crate::drawing::PointerElement::default();
    if let Some((buffer, image)) = named {
        pointer.set_buffer(buffer.clone(), image);
    }
    pointer.set_status(status.clone());
    pointer.render_elements(renderer, Point::<i32, Physical>::from((0, 0)), scale.into(), 1.0)
}

/// Where window `id`'s content (what its client draws) starts on the
/// screen, if it's shown: as screenshots and Olo's IPC find it.
pub fn content_origin(space: &Space<WindowElement>, id: u64) -> Option<Point<i32, Logical>> {
    let w = space.elements().find(|w| w.id() == id)?;
    let at = space.element_location(w)?;
    Some(if w.decorated() { at - smithay::desktop::space::SpaceElement::geometry(w).loc + crate::shell::deco::content_offset() } else { at })
}

/// Draw `elements` into a new `size` buffer and read it back, top row first
/// (premultiplied RGBA).
pub fn offscreen<R, T, E>(renderer: &mut R, size: Size<i32, Physical>, scale: f64, elements: &[E], clear_color: Color32F) -> Result<image::RgbaImage, String>
where
    R: Renderer + Offscreen<T> + ExportMem,
    R::Error: std::fmt::Display,
    R::TextureId: 'static,
    T: Clone + 'static,
    E: RenderElement<R>,
{
    let readback = offscreen_start(renderer, size, scale, elements, clear_color)?;
    offscreen_finish(renderer, readback)
}

/// A picture drawn offscreen on its way back from the GPU
/// ([`offscreen_start`]): its pixels copied into a buffer of the
/// renderer's, which [`offscreen_finish`] maps.
pub struct Readback<M> {
    mapping: M,
    size: Size<i32, Physical>,
}

/// Draw `elements` offscreen and ask for the pixels back, without waiting
/// for them: the GPU draws and copies while app_server goes on, and
/// [`offscreen_finish`] (once a fence says it's done: headless's shots)
/// takes them without waiting.
pub fn offscreen_start<R, T, E>(renderer: &mut R, size: Size<i32, Physical>, scale: f64, elements: &[E], clear_color: Color32F) -> Result<Readback<R::TextureMapping>, String>
where
    R: Renderer + Offscreen<T> + ExportMem,
    R::Error: std::fmt::Display,
    R::TextureId: 'static,
    T: Clone + 'static,
    E: RenderElement<R>,
{
    if size.w <= 0 || size.h <= 0 {
        return Err("nothing to capture".into());
    }
    let buffer_size: Size<i32, Buffer> = (size.w, size.h).into();
    let err = |e: R::Error| e.to_string();
    let mut target = kept_target(renderer, buffer_size).map_err(err)?;
    let mapping = {
        let mut fb = renderer.bind(&mut target).map_err(err)?;
        let mut damage_tracker = OutputDamageTracker::new(size, scale, Transform::Normal);
        damage_tracker.render_output(renderer, &mut fb, 0, elements, clear_color).map_err(|e| format!("{e:?}"))?;
        renderer.copy_framebuffer(&fb, Rectangle::from_size(buffer_size), Fourcc::Abgr8888).map_err(err)?
    };
    Ok(Readback { mapping, size })
}

/// The pixels of a [`Readback`] (waiting for the GPU if it isn't done).
pub fn offscreen_finish<R>(renderer: &mut R, readback: Readback<R::TextureMapping>) -> Result<image::RgbaImage, String>
where
    R: ExportMem,
    R::Error: std::fmt::Display,
{
    let Readback { mapping, size } = readback;
    let flipped = mapping.flipped();
    let data = renderer.map_texture(&mapping).map_err(|e| e.to_string())?.to_vec();
    let mut img = image::RgbaImage::from_raw(size.w as u32, size.h as u32, data).ok_or("short read")?;
    // GL reads back bottom-up unless the mapping already accounts for it.
    if !flipped {
        image::imageops::flip_vertical_in_place(&mut img);
    }
    Ok(img)
}

thread_local! {
    /// The last offscreen target (a screenshot's: 33 MB at 4K), kept for
    /// the next of the same size in the same GL context (an agent's looks,
    /// a recording's frames) rather than made for each, and let go of
    /// `TARGET_KEPT` after its last use ([`let_go_of_kept_target`]).
    static TARGET: std::cell::RefCell<Option<KeptTarget>> = const { std::cell::RefCell::new(None) };
}

struct KeptTarget {
    context: smithay::backend::renderer::ErasedContextId,
    size: Size<i32, Buffer>,
    texture: Box<dyn std::any::Any>,
    used: std::time::Instant,
}

/// How long an offscreen target is kept after its last use.
const TARGET_KEPT: std::time::Duration = std::time::Duration::from_secs(10);

/// An offscreen target of `size` in `renderer`'s context: the one kept, or
/// a new one (kept in its place).
fn kept_target<R, T>(renderer: &mut R, size: Size<i32, Buffer>) -> Result<T, R::Error>
where
    R: Renderer + Offscreen<T>,
    R::TextureId: 'static,
    T: Clone + 'static,
{
    let context = renderer.context_id().erased();
    let kept = TARGET.with(|t| {
        let mut t = t.borrow_mut();
        let k = t.as_mut().filter(|k| k.context == context && k.size == size)?;
        k.used = std::time::Instant::now();
        k.texture.downcast_ref::<T>().cloned()
    });
    if let Some(texture) = kept {
        return Ok(texture);
    }
    let texture = renderer.create_buffer(Fourcc::Abgr8888, size)?;
    TARGET.with(|t| *t.borrow_mut() = Some(KeptTarget { context, size, texture: Box::new(texture.clone()), used: std::time::Instant::now() }));
    Ok(texture)
}

/// Let the kept offscreen target go once it's been unused `TARGET_KEPT`
/// (each frame asks: nothing is held while shots are taken, and it goes
/// with the next frame after that).
pub fn let_go_of_kept_target() {
    TARGET.with(|t| {
        let mut t = t.borrow_mut();
        if t.as_ref().is_some_and(|k| k.used.elapsed() >= TARGET_KEPT) {
            *t = None;
        }
    });
}

#[cfg(test)]
mod mirror_tests {
    use super::*;

    #[test]
    fn fits_and_centres() {
        // 16:10 onto 16:9: full height, bars left and right.
        let f = fit((2560, 1600).into(), (1920, 1080).into());
        assert!((f.factor - 0.675).abs() < 1e-9);
        assert_eq!(f.offset, (96, 0).into());
        // The same shape: edge to edge.
        assert_eq!(fit((1280, 800).into(), (2560, 1600).into()), Fit { factor: 2.0, offset: (0, 0).into() });
    }
}

/// The preselection's tint over `area` (physical, on `output`): the
/// keyboard-navigation colour, a third opaque, premultiplied; its commit
/// moved on only as it changes, so the display draws it once.
fn presel_element(output: &str, area: Rectangle<i32, Physical>) -> smithay::backend::renderer::element::solid::SolidColorRenderElement {
    use std::{collections::HashMap, sync::Mutex};
    static DRAWN: Mutex<Option<HashMap<String, (Id, smithay::backend::renderer::utils::CommitCounter, Rectangle<i32, Physical>, [f32; 4])>>> = Mutex::new(None);
    let c = crate::theme::palette().keyboard_navigation;
    let a = 0.33;
    let color = [c[0] as f32 / 255.0 * a, c[1] as f32 / 255.0 * a, c[2] as f32 / 255.0 * a, a];
    let mut drawn = DRAWN.lock().unwrap_or_else(|e| e.into_inner());
    let (id, commit, last, last_color) = drawn.get_or_insert_with(HashMap::new).entry(output.to_owned()).or_insert_with(|| (Id::new(), Default::default(), area, color));
    if *last != area || *last_color != color {
        commit.increment();
        *last = area;
        *last_color = color;
    }
    smithay::backend::renderer::element::solid::SolidColorRenderElement::new(id.clone(), area, *commit, color, Kind::Unspecified)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What's only for the person's screen is never in a recording or a share; a screenshot is the screen as
    /// it is (a recording's controls in it too), but for the card a Screenshot from before an upgrade put up
    /// as it saved (in the next picture taken, as the new one puts away only the notifications' banners).
    #[test]
    fn what_each_capture_leaves_out() {
        use olo_protocol::recording::{AFTER_NAMESPACE, CONTROLS_NAMESPACE};
        assert!(left_out(Some(true), CONTROLS_NAMESPACE) && left_out(Some(true), AFTER_NAMESPACE));
        assert!(!left_out(Some(false), CONTROLS_NAMESPACE) && left_out(Some(false), AFTER_NAMESPACE));
        assert!(!left_out(None, CONTROLS_NAMESPACE) && !left_out(None, AFTER_NAMESPACE));
        for capturing in [Some(true), Some(false), None] {
            assert!(!left_out(capturing, "olo.notifications") && !left_out(capturing, "deskbar"));
        }
    }

    /// The frames' memory is kept warm for a while after something drew,
    /// and never on a screen nobody sits at.
    #[test]
    fn nothing_is_kept_warm_on_a_screen_nobody_sits_at() {
        let (just, long) = (std::time::Duration::from_secs(1), WARM_FOR + std::time::Duration::from_secs(1));
        assert!(warm_now(false, just));
        assert!(!warm_now(false, long));
        assert!(!warm_now(true, just));
        assert!(!warm_now(true, long));
    }
}
