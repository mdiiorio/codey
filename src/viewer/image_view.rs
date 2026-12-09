//! An image file, shown in place of the editor. `crate::file` read only its
//! header; the pixels are decoded here, off the main thread, into a texture
//! this view owns, so it is freed when another file replaces it.

use std::io::Cursor;
use std::path::Path;

use image::AnimationDecoder as _;

use super::*;
use crate::file::ImageFile;

pub(super) struct ShownImage {
    pub(super) file: ImageFile,
    state: Decoding,
    /// Decoding; dropping it stops a decode no longer wanted.
    _task: Task<()>,
}

enum Decoding {
    Pending,
    Done(Arc<RenderImage>),
    Failed(SharedString),
}

impl ShownImage {
    /// Start decoding `file`; the result goes into `slot(view)`, if this is
    /// still the image there, and the view is redrawn.
    pub(super) fn new<V: 'static>(
        file: ImageFile,
        window: &mut Window,
        cx: &mut Context<V>,
        slot: fn(&mut V) -> &mut Option<ShownImage>,
    ) -> Self {
        let path = file.path.clone();
        let task = cx.spawn_in(window, async move |view, cx| {
            let decoded = cx.background_spawn(async move { decode(&path) }).await;
            let _ = view.update_in(cx, |view, _, cx| {
                if let Some(shown) = slot(view) {
                    shown.state = match decoded {
                        Ok(image) => Decoding::Done(image),
                        Err(err) => Decoding::Failed(err.into()),
                    };
                    cx.notify();
                }
            });
        });
        Self { file, state: Decoding::Pending, _task: task }
    }

    /// Free the texture, if it was drawn. Call before dropping.
    pub(super) fn release(self, window: &mut Window, cx: &mut App) {
        if let Decoding::Done(image) = self.state {
            cx.drop_image(image, Some(window));
        }
    }

    /// The picture centred in the space given, scaled down to fit if it is
    /// larger, never up.
    pub(super) fn element(&self, theme: &Theme) -> AnyElement {
        let base = div().size_full().p_4().flex().items_center().justify_center();
        match &self.state {
            Decoding::Done(image) => {
                base.child(img(ImageSource::Render(image.clone())).size_full().object_fit(ObjectFit::ScaleDown)).into_any_element()
            }
            Decoding::Pending => base.into_any_element(),
            Decoding::Failed(err) => {
                let name = self.file.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                base.text_sm().text_color(theme.muted_foreground).child(format!("{name}: {err}")).into_any_element()
            }
        }
    }
}

/// The image's frames (several for an animated GIF), as GPUI draws them.
fn decode(path: &Path) -> Result<Arc<RenderImage>, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let format = image::guess_format(&bytes).map_err(|e| e.to_string())?;
    let mut frames = if format == image::ImageFormat::Gif {
        let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(&bytes)).map_err(|e| e.to_string())?;
        decoder.into_frames().collect_frames().map_err(|e| e.to_string())?
    } else {
        let mut reader = image::ImageReader::with_format(Cursor::new(&bytes), format);
        // `file::MAX_IMAGE_SIDE` already bounds the size; the crate's own
        // limit (512 MB) would refuse images within it.
        reader.no_limits();
        let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
        let orientation = image::ImageDecoder::orientation(&mut decoder).map_err(|e| e.to_string())?;
        let mut image = image::DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
        image.apply_orientation(orientation);
        vec![image::Frame::new(image.into_rgba8())]
    };
    if frames.is_empty() {
        return Err("no frames".into());
    }
    // RGBA to the BGRA GPUI's textures hold.
    for frame in &mut frames {
        for pixel in frame.buffer_mut().chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
    }
    Ok(Arc::new(RenderImage::new(frames)))
}
