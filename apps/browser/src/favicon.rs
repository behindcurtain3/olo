//! Site icons remain in memory for the life of the page. Hub owns
//! fetching them, including CSP, redirects and private browsing.

use olo_kit::{Bounds, Painter, Pixels, RenderImage};
use std::sync::{Arc, OnceLock};

pub struct Favicon {
    source: image::RgbaImage,
    // Olo accepts any scale from 0.5 to 4. A 16 point icon can
    // therefore use any whole device size from 8 to 64 pixels.
    icons: [OnceLock<Arc<RenderImage>>; 64 - 8 + 1],
}

impl Favicon {
    pub fn read(width: u32, height: u32, premultiplied: bool, pixels: Vec<u32>) -> Option<Arc<Self>> {
        if !(1..=64).contains(&width) || !(1..=64).contains(&height) || pixels.len() != (width * height) as usize {
            return None;
        }
        let mut data = Vec::with_capacity(pixels.len() * 4);
        for pixel in pixels {
            let mut components = pixel.to_le_bytes();
            if !premultiplied {
                let a = u16::from(components[3]);
                for channel in &mut components[..3] {
                    *channel = ((u16::from(*channel) * a + 127) / 255) as u8;
                }
            }
            data.extend(components);
        }
        Some(Arc::new(Self { source: image::RgbaImage::from_raw(width, height, data)?, icons: [const { OnceLock::new() }; 64 - 8 + 1] }))
    }

    pub fn paint(&self, g: &mut Painter, r: Bounds<Pixels>) -> bool {
        // TabStrip reserves 16 points. Keep each device size separate so
        // moving a window back to its last display costs no second resize.
        let size = (f32::from(r.size.width) * g.scale_factor()).round() as u32;
        if !(8..=64).contains(&size) {
            return false;
        }
        let image = self.icons[(size - 8) as usize].get_or_init(|| {
            let mut raster = image::imageops::resize(&self.source, size, size, image::imageops::FilterType::Triangle);
            // Filter premultiplied channels. RenderImage expects straight BGRA.
            for pixel in raster.pixels_mut() {
                let a = u16::from(pixel[3]);
                if (1..255).contains(&a) {
                    for c in &mut pixel.0[..3] {
                        *c = ((u16::from(*c) * 255 + a / 2) / a).min(255) as u8;
                    }
                }
            }
            Arc::new(RenderImage::new([image::Frame::new(raster)]))
        });
        g.paint_image(r, Default::default(), image.clone(), 0, false).is_ok()
    }
}
