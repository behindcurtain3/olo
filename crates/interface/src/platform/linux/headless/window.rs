//! Olo: a window with no display, for drawing a view where nothing shows
//! it: the layout lint's tests (`olo_kit::lint`) lay a window out and
//! record what it draws, with Olo's text system and fonts, at any scale.
//! It has a size and a scale and says so as a compositor would (a resize
//! asked for is given at once); nothing is rasterised or shown. Its atlas
//! hands out tiles of the right sizes without keeping their pixels.
//!
//! An offscreen window (`WindowKind::Offscreen`) is one of these, at the
//! scale it was opened for: where there's a GPU (a program on a display)
//! it is given the context's atlas and a renderer of its own, and the
//! frame drawn after a capture (`PlatformWindow::capture`) is read back
//! as a PNG; where there isn't, a capture says so in words.

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{Arc, Mutex},
};

use raw_window_handle as rwh;

use crate::{
    AtlasKey, AtlasTextureId, AtlasTextureKind, AtlasTile, Bounds, DevicePixels, GpuSpecs, Pixels, PlatformAtlas, PlatformDisplay, PlatformInput, PlatformWindow, Point, RequestFrameOptions, Scene,
    Size, TileId, WindowParams,
};

#[derive(Default)]
struct Callbacks {
    input: Option<Box<dyn FnMut(PlatformInput)>>,
    active: Option<Box<dyn FnMut(bool)>>,
    resize: Option<Box<dyn FnMut(Size<Pixels>, f32)>>,
    close: Option<Box<dyn FnOnce()>>,
}

struct State {
    size: Size<Pixels>,
    scale: f32,
    title: String,
    suspended: bool,
    callbacks: Callbacks,
    /// Where its external pictures show, as it was last told
    /// (`place_externals`).
    externals: Vec<(u64, Bounds<Pixels>)>,
}

pub(crate) struct HeadlessWindow {
    state: Rc<RefCell<State>>,
    atlas: Arc<dyn PlatformAtlas>,
    /// An offscreen window's: it was opened as one.
    offscreen: bool,
    /// Where it draws, for an offscreen window with a GPU.
    renderer: Option<RefCell<crate::platform::blade::OffscreenRenderer>>,
    /// What hears the next frame drawn (`PlatformWindow::capture`).
    capture: Capture,
    /// Its sight watches (in the kit's own tests only: elsewhere a
    /// window with no display can't be watched).
    #[cfg(test)]
    sights: RefCell<Vec<u64>>,
}

type Capture = RefCell<Option<Box<dyn FnOnce(Result<crate::OffscreenPicture, String>) + Send>>>;

/// What a window with no display did for its sight watches, in turn, by
/// watch (in the kit's own tests only, where it takes watches: what a
/// compositor would have been sent).
#[cfg(test)]
pub(crate) static SIGHT_NOTES: Mutex<Vec<(u64, SightNote)>> = Mutex::new(Vec::new());

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SightNote {
    /// The watch was marked.
    Mark,
    /// A frame was drawn while it watched, with this many quads.
    Frame(usize),
}

impl HeadlessWindow {
    pub(crate) fn new(params: WindowParams) -> HeadlessWindow {
        let (offscreen, scale) = match params.kind {
            crate::WindowKind::Offscreen { scale_hundredths } => (true, scale_hundredths as f32 / 100.0),
            _ => (false, 1.0),
        };
        HeadlessWindow {
            state: Rc::new(RefCell::new(State { size: params.bounds.size, scale, title: String::new(), suspended: false, callbacks: Callbacks::default(), externals: Vec::new() })),
            atlas: Arc::new(HeadlessAtlas::default()),
            offscreen,
            renderer: None,
            capture: RefCell::new(None),
            #[cfg(test)]
            sights: RefCell::default(),
        }
    }

    /// An offscreen window that draws (`WindowKind::Offscreen`), with
    /// the GPU's context: its glyphs and pictures in the context's atlas,
    /// drawn into a texture of its own.
    pub(crate) fn offscreen(params: WindowParams, context: &crate::platform::blade::BladeContext) -> HeadlessWindow {
        let mut window = HeadlessWindow::new(params);
        window.atlas = context.atlas();
        window.renderer = Some(RefCell::new(crate::platform::blade::OffscreenRenderer::new(context)));
        window
    }

    /// Says its size and scale as a compositor would.
    fn tell_size(&self) {
        let (size, scale, callback) = {
            let mut state = self.state.borrow_mut();
            (state.size, state.scale, state.callbacks.resize.take())
        };
        if let Some(mut callback) = callback {
            callback(size, scale);
            self.state.borrow_mut().callbacks.resize.get_or_insert(callback);
        }
    }
}

impl rwh::HasWindowHandle for HeadlessWindow {
    fn window_handle(&self) -> Result<rwh::WindowHandle<'_>, rwh::HandleError> {
        Err(rwh::HandleError::Unavailable)
    }
}

impl rwh::HasDisplayHandle for HeadlessWindow {
    fn display_handle(&self) -> Result<rwh::DisplayHandle<'_>, rwh::HandleError> {
        Err(rwh::HandleError::Unavailable)
    }
}

impl PlatformWindow for HeadlessWindow {
    fn is_maximized(&self) -> bool {
        false
    }

    fn content_size(&self) -> Size<Pixels> {
        self.state.borrow().size
    }

    /// (Given at once, as asked: a window that sizes itself to what it
    /// shows gets that size.)
    fn resize(&mut self, size: Size<Pixels>) {
        self.state.borrow_mut().size = size;
        self.tell_size();
    }

    fn scale_factor(&self) -> f32 {
        self.state.borrow().scale
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        None
    }

    fn activate(&self) {}

    fn place_externals(&self, places: &[(u64, Bounds<Pixels>)]) {
        self.state.borrow_mut().externals = places.to_vec();
    }

    fn placed_externals(&self) -> Vec<(u64, Bounds<Pixels>)> {
        self.state.borrow().externals.clone()
    }

    fn set_title(&mut self, title: &str) {
        self.state.borrow_mut().title = title.to_owned();
    }

    fn toggle_fullscreen(&self) {}

    fn is_fullscreen(&self) -> bool {
        false
    }

    fn on_request_frame(&self, _: Box<dyn FnMut(RequestFrameOptions) -> bool>) {}

    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput)>) {
        self.state.borrow_mut().callbacks.input = Some(callback);
    }

    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.state.borrow_mut().callbacks.active = Some(callback);
    }

    fn on_hover_status_change(&self, _: Box<dyn FnMut(bool)>) {}

    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        self.state.borrow_mut().callbacks.resize = Some(callback);
    }

    fn on_moved(&self, _: Box<dyn FnMut()>) {}

    fn on_should_close(&self, _: Box<dyn FnMut() -> bool>) {}

    fn on_close(&self, callback: Box<dyn FnOnce()>) {
        self.state.borrow_mut().callbacks.close = Some(callback);
    }

    fn on_appearance_changed(&self, _: Box<dyn FnMut()>) {}

    fn is_suspended(&self) -> bool {
        self.state.borrow().suspended
    }

    fn draw(&self, scene: &Scene) -> bool {
        #[cfg(test)]
        for watch in self.sights.borrow().iter() {
            SIGHT_NOTES.lock().unwrap_or_else(|e| e.into_inner()).push((*watch, SightNote::Frame(scene.quads.len())));
        }
        let Some(done) = self.capture.borrow_mut().take() else { return true };
        let Some(renderer) = &self.renderer else {
            done(Err("there is no display here to draw on: it was laid out, not drawn".into()));
            return true;
        };
        let (size, scale) = {
            let state = self.state.borrow();
            (state.size, state.scale)
        };
        renderer.borrow_mut().draw(scene, size.to_device_pixels(scale), done);
        true
    }

    fn capture(&self, done: Box<dyn FnOnce(Result<crate::OffscreenPicture, String>) + Send>) {
        if !self.offscreen {
            done(Err("this window has no display and draws nothing".into()));
            return;
        }
        *self.capture.borrow_mut() = Some(done);
    }

    /// (An offscreen window's text is drawn for no display: greyscale,
    /// hinted below 2×, as designed at 2× and more, where a display's
    /// pixels are too small to need it.)
    fn text_rendering(&self) -> crate::TextRendering {
        if self.offscreen && self.state.borrow().scale >= 2.0 { crate::TextRendering::Unhinted } else { crate::TextRendering::default() }
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.atlas.clone()
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
        None
    }

    fn update_ime_position(&self, _: Bounds<Pixels>) {}

    fn set_headless_scale(&self, scale: f32) {
        self.state.borrow_mut().scale = scale;
        self.tell_size();
    }

    fn headless_input(&self, input: PlatformInput) {
        let callback = self.state.borrow_mut().callbacks.input.take();
        if let Some(mut callback) = callback {
            callback(input);
            self.state.borrow_mut().callbacks.input.get_or_insert(callback);
        }
    }

    fn headless_active(&self, active: bool) {
        let callback = self.state.borrow_mut().callbacks.active.take();
        if let Some(mut callback) = callback {
            callback(active);
            self.state.borrow_mut().callbacks.active.get_or_insert(callback);
        }
    }

    fn headless_suspended(&self, suspended: bool) {
        self.state.borrow_mut().suspended = suspended;
    }

    #[cfg(test)]
    fn watch_sight(&self, watch: u64, _f: crate::sight::SightCallback) {
        self.sights.borrow_mut().push(watch);
    }

    #[cfg(test)]
    fn mark_sight(&self, watch: u64) {
        if self.sights.borrow().contains(&watch) {
            SIGHT_NOTES.lock().unwrap_or_else(|e| e.into_inner()).push((watch, SightNote::Mark));
        }
    }

    #[cfg(test)]
    fn end_sight(&self, watch: u64) {
        self.sights.borrow_mut().retain(|w| *w != watch);
    }
}

impl Drop for HeadlessWindow {
    fn drop(&mut self) {
        let close = self.state.borrow_mut().callbacks.close.take();
        if let Some(close) = close {
            close();
        }
    }
}

/// Tiles of the sizes asked for, none of their pixels kept.
#[derive(Default)]
struct HeadlessAtlas(Mutex<(u32, HashMap<AtlasKey, AtlasTile>)>);

impl PlatformAtlas for HeadlessAtlas {
    fn get_or_insert_with<'a>(&self, key: &AtlasKey, build: &mut dyn FnMut() -> anyhow::Result<Option<(Size<DevicePixels>, std::borrow::Cow<'a, [u8]>)>>) -> anyhow::Result<Option<AtlasTile>> {
        if let Some(tile) = self.0.lock().unwrap_or_else(|e| e.into_inner()).1.get(key) {
            return Ok(Some(tile.clone()));
        }
        let Some((size, _)) = build()? else { return Ok(None) };
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.0 += 2;
        let tile = AtlasTile {
            texture_id: AtlasTextureId { index: state.0 - 1, kind: AtlasTextureKind::Monochrome },
            tile_id: TileId(state.0),
            padding: 0,
            bounds: Bounds { origin: Point::default(), size },
        };
        state.1.insert(key.clone(), tile.clone());
        Ok(Some(tile))
    }

    fn remove(&self, key: &AtlasKey) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).1.remove(key);
    }
}
