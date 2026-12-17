//! A producer keeps each buffer until the compositor releases the last
//! frame using it. A frame that never reached the compositor can go back
//! as soon as the display thread drops it.
use super::ExternalBuffer;
use std::{io, os::fd::AsRawFd, sync::Arc};

/// The memory behind an external frame. A bitmap uses a single sealed
/// file. A dma-buf can have several planes when the modifier needs them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalMemory {
    Bitmap,
    DmaBuf,
}

/// The compositor's answer for one surface commit. A buffer can return
/// to the producer before its presentation time is known.
#[derive(Clone, Copy, Debug)]
pub enum FramePresentation {
    /// Time on CLOCK_MONOTONIC. Hardware means the display reported
    /// both the timestamp and completion of the update.
    Presented {
        at: std::time::Duration,
        hardware: bool,
    },
    Discarded,
    UnsupportedClock,
    Unavailable,
}

pub(super) type PresentationCallback = Box<dyn FnOnce(FramePresentation) + Send + Sync>;

/// A displayable region at the top left of a possibly larger allocation.
/// The producer gives the same buffer ID on each use of the same storage.
/// The release callback belongs to this use, even on a cache hit.
pub struct ExternalFrame {
    pub(crate) buffer: ExternalBuffer,
    pub(crate) memory: ExternalMemory,
    pub(crate) size: [u32; 2],
    pub(crate) damage: [i32; 4],
    pub(crate) submitted: Option<Box<dyn FnOnce(u64) + Send + Sync>>,
    pub(crate) presentation: Option<PresentationCallback>,
    pub(crate) failed: Arc<dyn Fn(u64) + Send + Sync>,
}

impl Drop for ExternalFrame {
    fn drop(&mut self) {
        (self.buffer.released)(self.buffer.id);
    }
}

impl ExternalFrame {
    /// Observe submission to the display, for example to diagnose late frames.
    /// A discarded or rejected frame never calls this. Submission does not
    /// mean that the display has shown or finished reading the buffer.
    pub fn on_submit(mut self, callback: impl FnOnce(u64) + Send + Sync + 'static) -> Self {
        self.submitted = Some(Box::new(callback));
        self
    }

    /// Request display feedback for this frame if it reaches submission.
    /// The callback runs on the display thread and must not block. A
    /// disconnect can interrupt feedback even after a successful commit.
    pub fn on_presentation(mut self, callback: impl FnOnce(FramePresentation) + Send + Sync + 'static) -> Self {
        self.presentation = Some(Box::new(callback));
        self
    }

    /// Check the allocation on a worker before posting it to the window.
    /// Damage is [left, top, width, height] in buffer pixels. An empty
    /// rectangle requests a full redraw. A failed import calls `failed`
    /// before the producer gets the buffer back.
    pub fn checked(buffer: ExternalBuffer, memory: ExternalMemory, size: [u32; 2], damage: [i32; 4], failed: Arc<dyn Fn(u64) + Send + Sync>) -> io::Result<Self> {
        let mut frame = Self { buffer, memory, size, damage, failed, submitted: None, presentation: None };
        let b = &frame.buffer;
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Invalid external frame");
        let [width, height] = size;
        if width == 0 || height == 0 || width > b.width || height > b.height || b.width > 16384 || b.height > 16384 || !(1..=4).contains(&b.planes.len()) {
            return Err(invalid());
        }
        let fourcc = b.fourcc.to_le_bytes();
        let bitmap = memory == ExternalMemory::Bitmap;
        if !matches!(&fourcc, b"XR24" | b"AR24" | b"XB24" | b"AB24") || (bitmap && (!matches!(&fourcc, b"XR24" | b"AR24") || b.modifier != 0 || b.planes.len() != 1)) {
            return Err(invalid());
        }
        for (i, p) in b.planes.iter().enumerate() {
            if p.stride == 0 || p.stride > i32::MAX as u32 || (i == 0 && p.stride < b.width * 4) {
                return Err(invalid());
            }
            // SAFETY: fstat writes to our stat and borrows the live descriptor.
            let mut stat = std::mem::MaybeUninit::uninit();
            if unsafe { libc::fstat(p.fd.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
                return Err(io::Error::last_os_error());
            }
            let bytes = unsafe { stat.assume_init() }.st_size;
            // Tiling and compression change the size of non-linear planes.
            // Only the importing driver can validate their complete layout.
            let rows = if i == 0 && b.modifier == 0 { b.height } else { 1 };
            let end = u64::from(p.offset) + u64::from(rows) * u64::from(p.stride);
            if bytes <= 0 || end > bytes as u64 || (bitmap && end > i32::MAX as u64) {
                return Err(invalid());
            }
            #[cfg(target_os = "linux")]
            if bitmap {
                // SAFETY: F_GET_SEALS takes no third argument.
                let seals = unsafe { libc::fcntl(p.fd.as_raw_fd(), libc::F_GET_SEALS) };
                if seals < 0 || seals & libc::F_SEAL_SHRINK == 0 {
                    return Err(invalid());
                }
            }
        }
        let [x, y, w, h] = damage;
        let left = x.max(0);
        let top = y.max(0);
        let right = x.saturating_add(w).min(width as i32);
        let bottom = y.saturating_add(h).min(height as i32);
        frame.damage = if left < right && top < bottom { [left, top, right - left, bottom - top] } else { [0, 0, width as i32, height as i32] };
        Ok(frame)
    }

    pub(crate) fn reject(&self) {
        (self.failed)(self.buffer.id);
    }
}
