use super::{Plugins, supervisor::PluginSnapshot};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use gpui::{
    App, IntoElement, ObjectFit, RenderImage, RenderOnce, Window, div, img, prelude::*, px,
};
use image::{DynamicImage, Frame, Limits, codecs::png::PngDecoder};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    io::Cursor,
    sync::Arc,
};

const MAX_IMAGES: usize = 64;
pub(super) const MAX_IMAGES_PER_TREE: usize = 16;
const MAX_ENCODED: usize = 256 * 1024;
const MAX_DIMENSION: u32 = 512;
type ImageKey = [u8; 32];

thread_local! {
    static DECODED: RefCell<VecDeque<PngImage>> = const { RefCell::new(VecDeque::new()) };
    static IMAGE_BUDGET: Cell<Option<usize>> = const { Cell::new(None) };
}

pub(super) fn deserialize_with_image_limit<T: serde::de::DeserializeOwned>(
    line: &str,
) -> serde_json::Result<T> {
    let previous = IMAGE_BUDGET.replace(Some(MAX_IMAGES_PER_TREE));
    let result = serde_json::from_str(line);
    IMAGE_BUDGET.set(previous);
    result
}

#[derive(Clone, Debug)]
pub(crate) struct PngImage {
    key: ImageKey,
    encoded: Arc<str>,
    render: Arc<RenderImage>,
}

impl PartialEq for PngImage {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl PngImage {
    fn decode(encoded: String) -> Result<Self> {
        ensure!(encoded.len() <= MAX_ENCODED, "PNG data exceeds 256 KiB");
        let mut key = ImageKey::default();
        key.copy_from_slice(digest(&SHA256, encoded.as_bytes()).as_ref());
        DECODED.with_borrow_mut(|cache| {
            if let Some(index) = cache.iter().position(|entry| entry.key == key)
                && let Some(image) = cache.remove(index)
            {
                cache.push_back(image.clone());
                return Ok(image);
            }
            let bytes = STANDARD.decode(&encoded).context("invalid PNG base64")?;
            let mut limits = Limits::default();
            limits.max_image_width = Some(MAX_DIMENSION);
            limits.max_image_height = Some(MAX_DIMENSION);
            limits.max_alloc = Some(4 * 1024 * 1024);
            let decoder = PngDecoder::with_limits(Cursor::new(bytes), limits)
                .context("invalid PNG or dimensions exceed 512×512")?;
            let mut rgba = DynamicImage::from_decoder(decoder)
                .context("failed to decode PNG pixels")?
                .into_rgba8();
            for pixel in rgba.pixels_mut() {
                pixel.0.swap(0, 2);
            }
            let image = Self {
                key,
                encoded: encoded.into(),
                render: Arc::new(RenderImage::new([Frame::new(rgba)])),
            };
            if cache.len() == MAX_IMAGES {
                cache.pop_front();
            }
            cache.push_back(image.clone());
            Ok(image)
        })
    }
}

impl Serialize for PngImage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.encoded)
    }
}

impl<'de> Deserialize<'de> for PngImage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if let Some(remaining) = IMAGE_BUDGET.get() {
            let remaining = remaining.checked_sub(1).ok_or_else(|| {
                serde::de::Error::custom(format!(
                    "UI tree exceeds max images {MAX_IMAGES_PER_TREE}"
                ))
            })?;
            IMAGE_BUDGET.set(Some(remaining));
        }
        Self::decode(String::deserialize(deserializer)?)
            .map_err(|err| serde::de::Error::custom(format!("{err:#}")))
    }
}

#[derive(Default)]
pub(super) struct ImageBank(BTreeMap<ImageKey, Arc<RenderImage>>);

impl ImageBank {
    pub(super) fn refresh(&mut self, snapshot: &PluginSnapshot) -> Vec<Arc<RenderImage>> {
        let mut wanted = BTreeMap::new();
        for plugin in &snapshot.plugins {
            let rendered_blocks = plugin.block_surfaces.values().map(|block| &block.tree);
            for tree in plugin.surfaces.values().chain(rendered_blocks) {
                tree.for_each_image(&mut |image| {
                    if wanted.contains_key(&image.key) {
                        return;
                    }
                    if wanted.len() == MAX_IMAGES {
                        let largest = wanted.last_key_value().map(|(key, _)| *key);
                        if largest.is_some_and(|largest| image.key >= largest) {
                            return;
                        }
                        wanted.pop_last();
                    }
                    wanted.insert(image.key, &image.render);
                });
            }
        }
        self.replace(wanted)
    }

    fn replace(&mut self, wanted: BTreeMap<ImageKey, &Arc<RenderImage>>) -> Vec<Arc<RenderImage>> {
        let mut old = std::mem::take(&mut self.0);
        self.0 = wanted
            .into_iter()
            .map(|(key, image)| (key, old.remove(&key).unwrap_or_else(|| image.clone())))
            .collect();
        old.into_values().collect()
    }
}

#[derive(IntoElement)]
pub(super) struct ImageWidget {
    key: ImageKey,
    width: f32,
    height: f32,
    radius: f32,
}

impl ImageWidget {
    pub(super) fn new(image: &PngImage, width: f32, height: f32, radius: f32) -> Self {
        Self {
            key: image.key,
            width,
            height,
            radius,
        }
    }
}

impl RenderOnce for ImageWidget {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let width = px(self.width);
        let height = px(self.height);
        div().w(width).h(height).flex_none().children(
            cx.global::<Plugins>()
                .images
                .borrow()
                .0
                .get(&self.key)
                .cloned()
                .map(|image| {
                    img(image)
                        .w(width)
                        .h(height)
                        .object_fit(ObjectFit::Contain)
                        .rounded(px(self.radius.min(self.width.min(self.height) / 2.0)))
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::protocol::{PluginToHost, UiNode, parse_message};
    use image::{ImageEncoder, Rgba, RgbaImage, codecs::png::PngEncoder};
    use serde_json::json;

    fn encoded(width: u32, rgba: [u8; 4]) -> String {
        let pixels = RgbaImage::from_pixel(width, 1, Rgba(rgba));
        let mut png = Vec::new();
        PngEncoder::new(&mut png)
            .write_image(&pixels, width, 1, image::ExtendedColorType::Rgba8)
            .expect("encode fixture");
        STANDARD.encode(png)
    }

    fn message(png: &str, width: f32, radius: f32) -> String {
        json!({"type":"render", "surface_id":"badge", "tree":{
            "type":"image", "png_base64": png, "width":width, "height":16, "radius":radius
        }})
        .to_string()
    }

    #[test]
    fn validates_png_and_bounds_before_render() {
        let png = encoded(16, [26, 47, 230, 128]);
        assert!(parse_message(&message(&png, 16., 2.)).is_ok());
        for (png, width, radius) in [
            ("!&".to_owned(), 16., 2.),
            (STANDARD.encode("not PNG"), 16., 2.),
            (encoded(513, [0; 4]), 16., 2.),
            ("A".repeat(MAX_ENCODED + 1), 16., 2.),
            (png.clone(), 1025., 2.),
            (png.clone(), 0., 2.),
            (png, 16., -1.),
        ] {
            assert!(parse_message(&message(&png, width, radius)).is_err());
        }
    }

    #[test]
    fn rejects_excess_images_before_decoding_and_resets_budget_after_errors() {
        let path = |i: usize| encoded(1, [i as u8, 0, 0, 255]);
        let node = |png: String| {
            json!({
                "type": "image", "png_base64": png, "width": 16, "height": 16
            })
        };
        let mut nodes: Vec<_> = (0..MAX_IMAGES_PER_TREE).map(|i| node(path(i))).collect();
        let render = |nodes: &[serde_json::Value]| {
            json!({"type":"render", "surface_id":"badge", "tree":{
                "type":"row", "children":nodes
            }})
            .to_string()
        };
        let at_limit = render(&nodes);
        nodes.push(node("not even a PNG".into()));
        let error = parse_message(&render(&nodes)).unwrap_err();
        assert!(error.to_string().contains("UI tree exceeds max images"));

        let PluginToHost::Render { mut tree, .. } = parse_message(&at_limit).unwrap() else {
            panic!("expected render");
        };
        let UiNode::Row { children, .. } = &mut tree else {
            panic!("expected row");
        };
        children.push(children[0].clone());
        assert!(
            tree.validate()
                .unwrap_err()
                .to_string()
                .contains("UI tree exceeds max images")
        );
    }

    #[test]
    fn converts_bgra_and_reuses_pixels_until_lru_eviction() {
        let data = encoded(1, [26, 47, 230, 128]);
        let first = PngImage::decode(data.clone()).expect("decode fixture");
        assert_eq!(
            first.render.as_bytes(0),
            Some([230, 47, 26, 128].as_slice())
        );
        let reused = PngImage::decode(data.clone()).expect("reuse fixture");
        assert!(Arc::ptr_eq(&first.render, &reused.render));
        for value in 0..64 {
            PngImage::decode(encoded(1, [value, 0, 0, 255])).expect("decode fixture");
        }
        let decoded_again = PngImage::decode(data).expect("decode evicted fixture");
        assert!(!Arc::ptr_eq(&first.render, &decoded_again.render));

        let mut bank = ImageBank::default();
        assert!(
            bank.replace(BTreeMap::from([(first.key, &first.render)]))
                .is_empty()
        );
        assert!(
            bank.replace(BTreeMap::from([(first.key, &decoded_again.render)]))
                .is_empty()
        );
        let removed = bank.replace(BTreeMap::new());
        assert_eq!(removed, [first.render]);
    }
}
