//! Decoded image data and UI-thread playback state.
//!
//! `ImageSource` is intentionally immutable and `Send + Sync`: decoding happens on a
//! worker and the UI only reads already-decoded frames. Playback lives in `ImageAsset`,
//! which is shared by the asset store and the corresponding `DrawOp::Asset`; advancing a
//! frame therefore does not require rebuilding the layout.

use super::assets::Pixels;
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Frames shorter than this are treated as this long. A zero-delay GIF would otherwise
/// make `advance` spin, and ~50 fps is already faster than most animated images need.
const MIN_FRAME_DELAY: Duration = Duration::from_millis(20);

/// Upper bound on catching up after the view was hidden or scrolled away. The lazy
/// sources decode on their own worker, but a large budget would still request hundreds of
/// frames ahead; a few steps absorb a late tick, then the playback clock restarts at the
/// current frame.
const MAX_CATCHUP_STEPS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AnimationLoop {
    Infinite,
    Finite(u32),
}

pub(crate) trait ImageSource: Send + Sync {
    fn pixel_size(&self) -> (u32, u32);
    fn frame_count(&self) -> usize;
    fn frame(&self, index: usize) -> Option<Arc<Pixels>>;
    fn delay(&self, index: usize) -> Duration;
    fn loop_count(&self) -> AnimationLoop;

    fn is_animated(&self) -> bool {
        self.frame_count() > 1
    }
}

pub(crate) struct StaticImage {
    pixels: Arc<Pixels>,
}

impl StaticImage {
    pub(crate) fn new(pixels: Pixels) -> Self {
        Self {
            pixels: Arc::new(pixels),
        }
    }

    pub(crate) fn from_arc(pixels: Arc<Pixels>) -> Self {
        Self { pixels }
    }
}

impl ImageSource for StaticImage {
    fn pixel_size(&self) -> (u32, u32) {
        (self.pixels.width, self.pixels.height)
    }

    fn frame_count(&self) -> usize {
        1
    }

    fn frame(&self, index: usize) -> Option<Arc<Pixels>> {
        (index == 0).then(|| Arc::clone(&self.pixels))
    }

    fn delay(&self, _index: usize) -> Duration {
        Duration::ZERO
    }

    fn loop_count(&self) -> AnimationLoop {
        AnimationLoop::Finite(1)
    }
}

pub(crate) struct AnimatedImage {
    frames: Vec<Arc<Pixels>>,
    delays: Vec<Duration>,
    loop_count: AnimationLoop,
}

impl AnimatedImage {
    pub(crate) fn new(
        frames: Vec<Arc<Pixels>>,
        delays: Vec<Duration>,
        loop_count: AnimationLoop,
    ) -> Option<Self> {
        if frames.len() < 2 || frames.len() != delays.len() {
            return None;
        }
        let (width, height) = (frames[0].width, frames[0].height);
        if frames
            .iter()
            .any(|pixels| pixels.width != width || pixels.height != height)
        {
            return None;
        }
        Some(Self {
            frames,
            delays,
            loop_count,
        })
    }
}

impl ImageSource for AnimatedImage {
    fn pixel_size(&self) -> (u32, u32) {
        (self.frames[0].width, self.frames[0].height)
    }

    fn frame_count(&self) -> usize {
        self.frames.len()
    }

    fn frame(&self, index: usize) -> Option<Arc<Pixels>> {
        self.frames.get(index).cloned()
    }

    fn delay(&self, index: usize) -> Duration {
        self.delays.get(index).copied().unwrap_or(Duration::ZERO)
    }

    fn loop_count(&self) -> AnimationLoop {
        self.loop_count
    }
}

#[derive(Clone, Copy)]
struct Playback {
    frame: usize,
    started: Instant,
    loops_done: u32,
    finished: bool,
}

/// A decoded image plus its UI-thread playback cursor. This is shared by `Asset` and the
/// `DrawOp`s produced from it, so a frame update is visible without a re-layout.
pub(crate) struct ImageAsset {
    serial: u64,
    source: Arc<dyn ImageSource>,
    playback: Cell<Playback>,
}

static NEXT_IMAGE_ASSET_SERIAL: AtomicU64 = AtomicU64::new(1);

impl ImageAsset {
    pub(crate) fn new(source: Arc<dyn ImageSource>) -> Self {
        Self {
            serial: NEXT_IMAGE_ASSET_SERIAL.fetch_add(1, Ordering::Relaxed),
            source,
            playback: Cell::new(Playback {
                frame: 0,
                started: Instant::now(),
                loops_done: 0,
                finished: false,
            }),
        }
    }

    pub(crate) fn serial(&self) -> u64 {
        self.serial
    }

    pub(crate) fn pixel_size(&self) -> (u32, u32) {
        self.source.pixel_size()
    }

    pub(crate) fn is_animated(&self) -> bool {
        self.source.is_animated()
    }

    pub(crate) fn current_frame(&self) -> usize {
        let count = self.source.frame_count();
        if count == 0 {
            return 0;
        }
        self.playback.get().frame.min(count - 1)
    }

    pub(crate) fn current_pixels(&self) -> Option<Arc<Pixels>> {
        self.source.frame(self.current_frame())
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.playback.get().finished
    }

    /// Advances the playback cursor to `now`. Returns whether the displayed frame changed.
    pub(crate) fn advance(&self, now: Instant) -> bool {
        if !self.source.is_animated() {
            return false;
        }
        let count = self.source.frame_count();
        if count == 0 {
            return false;
        }

        let mut playback = self.playback.get();
        if playback.finished {
            return false;
        }

        let mut changed = false;
        for _ in 0..MAX_CATCHUP_STEPS {
            let delay = self.source.delay(playback.frame).max(MIN_FRAME_DELAY);
            if now.saturating_duration_since(playback.started) < delay {
                break;
            }
            playback.started += delay;
            playback.frame += 1;
            changed = true;
            if playback.frame >= count {
                playback.frame = 0;
                playback.loops_done = playback.loops_done.saturating_add(1);
                if let AnimationLoop::Finite(loops) = self.source.loop_count()
                    && playback.loops_done >= loops
                {
                    playback.frame = count - 1;
                    playback.finished = true;
                    break;
                }
            }
        }
        // If a long pause exceeded the catch-up budget, resume from the current frame
        // instead of spending every future tick catching up.
        if now.saturating_duration_since(playback.started)
            >= self.source.delay(playback.frame).max(MIN_FRAME_DELAY)
        {
            playback.started = now;
        }
        self.playback.set(playback);
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixels(width: u32, height: u32, value: u8) -> Pixels {
        Pixels {
            width,
            height,
            bgra: vec![value; (width * height * 4) as usize],
        }
    }

    fn animated(loop_count: AnimationLoop) -> ImageAsset {
        ImageAsset::new(Arc::new(
            AnimatedImage::new(
                vec![Arc::new(pixels(1, 1, 1)), Arc::new(pixels(1, 1, 2))],
                vec![Duration::from_millis(20), Duration::from_millis(20)],
                loop_count,
            )
            .expect("two equal frames"),
        ))
    }

    #[test]
    fn static_images_never_advance() {
        let image = ImageAsset::new(Arc::new(StaticImage::new(pixels(1, 1, 1))));
        assert_eq!(image.current_frame(), 0);
        assert!(!image.advance(Instant::now() + Duration::from_secs(1)));
    }

    #[test]
    fn frames_advance_by_delay_and_loop() {
        let image = animated(AnimationLoop::Infinite);
        let start = Instant::now();
        assert!(!image.advance(start + Duration::from_millis(19)));
        assert!(image.advance(start + Duration::from_millis(20)));
        assert_eq!(image.current_frame(), 1);
        assert!(image.advance(start + Duration::from_millis(40)));
        assert_eq!(image.current_frame(), 0);
    }

    #[test]
    fn finite_animations_stop_on_the_last_frame() {
        let image = animated(AnimationLoop::Finite(1));
        let start = Instant::now();
        assert!(image.advance(start + Duration::from_millis(20)));
        assert!(image.advance(start + Duration::from_millis(40)));
        assert_eq!(image.current_frame(), 1);
        assert!(!image.advance(start + Duration::from_secs(2)));
    }

    #[test]
    fn zero_delays_are_clamped() {
        let image = ImageAsset::new(Arc::new(
            AnimatedImage::new(
                vec![Arc::new(pixels(1, 1, 1)), Arc::new(pixels(1, 1, 2))],
                vec![Duration::ZERO, Duration::ZERO],
                AnimationLoop::Infinite,
            )
            .expect("two equal frames"),
        ));
        let start = Instant::now();
        assert!(!image.advance(start + Duration::from_millis(1)));
        assert!(image.advance(start + Duration::from_millis(20)));
    }
}
