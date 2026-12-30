mod parsing;

use std::{
    io::Cursor,
    sync::{
        LazyLock, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use filtra_types::Primitive;
use image::{DynamicImage, ImageReader, RgbaImage};
use resvg::{
    tiny_skia::{Path, Pixmap, Point, Rect, Transform},
    usvg::{
        ClipPath, Error, Font, FontData, FontKey, FontResolver, FontdbResolver, Group, Image,
        ImageHrefResolver, ImageKind, Mask, Node, Options, Paint, Pattern, Resolvers, Tree,
        filter::Filter,
        fontdb,
        roxmltree::{Document, ParsingOptions},
    },
};

use self::parsing::parsing_cost;

use super::ThumbnailError;

/// The largest SVG that's rendered. Anyone can send an NFT, so what one can
/// make the wallet do is limited, here and by [`MAX_COST`].
const MAX_SVG_SIZE: usize = 10 * 1024 * 1024;

/// The most work that an SVG can ask for, which is roughly in nanoseconds (see
/// [`Cost`] and [`parsing_cost`]).
const MAX_COST: f32 = 1_000_000_000.0;

/// The cost of a pixel of anything that needs memory of its own: a layer, the
/// tile of a pattern, or an image. This also keeps the memory that they can
/// use together below 250 MB.
const PIXEL_COST: f32 = 16.0;

/// The cost of a pixel that's filled with a color, and with anything else.
const COLOR_COST: f32 = 4.0;
const PAINT_COST: f32 = 9.0;

/// The cost of a point of a path that's filled, of each row of pixels that a
/// line of it goes through, and of each two lines that could cross.
const FILL_POINT_COST: f32 = 100.0;
const ROW_COST: f32 = 30.0;
const CROSSING_COST: f32 = 0.5;

/// How many lines the outline of a stroke has for each point.
const STROKE_LINES: f32 = 2.0;

/// The cost of a point of a path that's stroked, which also takes far more
/// memory.
const STROKE_POINT_COST: f32 = 10_000.0;

/// The cost of a dash.
const DASH_COST: f32 = 200.0;

/// The most dashes that a line is drawn with.
const MAX_DASHES: f32 = 1_000_000.0;

/// The area that filters can work on, compared to the area of the image.
const FILTER_AREA: f32 = 25.0;

/// How often another font is looked for if one doesn't have a character. That
/// can mean going through every font on this device.
const MAX_FONT_SEARCHES: usize = 5;

/// System fonts are slow to find, so this only happens once an SVG has text.
static FONTS: LazyLock<FontdbResolver> = LazyLock::new(|| {
    FontdbResolver::new(|| {
        let mut fonts = fontdb::Database::new();
        fonts.load_system_fonts();
        fonts
    })
});

/// Rendering can't be interrupted, so there's only one at a time. Whatever an
/// SVG does, it can't take up more than one processor.
static RENDERING: Mutex<()> = Mutex::new(());

/// Renders an SVG so that its longest side has `size` pixels. Only what's
/// inside of the file is used. Links to other files are ignored, whether on
/// the internet or on this device.
pub(super) fn render_svg(bytes: &[u8], size: u32) -> Result<DynamicImage, ThumbnailError> {
    if bytes.len() > MAX_SVG_SIZE {
        return Err(ThumbnailError::SvgTooComplex);
    }

    let text = str::from_utf8(bytes).map_err(|_| Error::NotAnUtf8Str)?;

    // A few of these can stand for any amount of text.
    if text.contains("<!ENTITY") {
        return Err(ThumbnailError::SvgTooComplex);
    }

    let _rendering = RENDERING.lock().unwrap_or_else(PoisonError::into_inner);

    let parsing = ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let document = Document::parse_with_options(text, parsing).map_err(Error::ParsingFailed)?;

    if parsing_cost(&document).is_none_or(|cost| cost > MAX_COST) {
        return Err(ThumbnailError::SvgTooComplex);
    }

    let has_unsupported_image = AtomicBool::new(false);
    let fonts = LimitedFonts::default();
    let resolvers = Resolvers {
        image_href: ImageHrefResolver {
            resolve_data: Box::new(|mime, data, _, _| match mime {
                "image/png" => Some(ImageKind::PNG(data)),
                "image/jpg" | "image/jpeg" => Some(ImageKind::JPEG(data)),
                "image/gif" => Some(ImageKind::GIF(data)),
                "image/webp" => Some(ImageKind::WEBP(data)),
                // An SVG can have others inside of it, which could have more.
                _ => {
                    has_unsupported_image.store(true, Ordering::Relaxed);
                    None
                }
            }),
            // The default opens files on this device.
            resolve_string: Box::new(|_, _, _| None),
        },
        font: &fonts,
    };
    let tree = Tree::from_xmltree(&document, &Options::default(), &resolvers)?;

    if has_unsupported_image.load(Ordering::Relaxed) {
        return Err(ThumbnailError::SvgTooComplex);
    }

    let (width, height) = (tree.size().width(), tree.size().height());
    #[allow(clippy::cast_precision_loss)]
    let scale = size as f32 / width.max(height);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let pixels = |length: f32| ((length * scale).round() as u32).clamp(1, size);
    let transform = Transform::from_scale(scale, scale);

    let mut pixmap = Pixmap::new(pixels(width), pixels(height)).ok_or(Error::InvalidSize)?;

    #[allow(clippy::cast_precision_loss)]
    let canvas = pixmap.pixels().len() as f32;
    Cost::default()
        .nodes(tree.root(), transform, canvas)
        .ok_or(ThumbnailError::SvgTooComplex)?;

    resvg::render(&tree, transform, &mut pixmap.as_mut());

    let (width, height) = (pixmap.width(), pixmap.height());
    let image = RgbaImage::from_raw(width, height, pixmap.take_demultiplied());
    Ok(image.ok_or(Error::InvalidSize)?.into())
}

/// The system fonts, with a limit on how often they're searched for a
/// character. Fonts that were found before are tried first.
#[derive(Default)]
struct LimitedFonts {
    searches: AtomicUsize,
    found: Mutex<Vec<FontKey>>,
}

impl FontResolver for LimitedFonts {
    fn select_font(&self, font: &Font) -> Option<FontKey> {
        FONTS.select_font(font)
    }

    fn select_fallback(&self, c: char, font: &Font, used: &[FontKey]) -> Option<FontKey> {
        let mut found = self.found.lock().unwrap_or_else(PoisonError::into_inner);

        if let Some(key) = found.iter().find(|key| !used.contains(key)) {
            return Some(*key);
        }

        if self.searches.fetch_add(1, Ordering::Relaxed) >= MAX_FONT_SEARCHES {
            return None;
        }

        let key = FONTS.select_fallback(c, font, used)?;
        found.push(key);
        Some(key)
    }

    fn load(&self, key: FontKey) -> Option<FontData> {
        FONTS.load(key)
    }
}

/// Estimates how much work it is to render an SVG, by going through it in the
/// same way. Everything returns `None` once it's more than [`MAX_COST`].
///
/// `canvas` is the number of pixels of what's drawn on.
#[derive(Default)]
struct Cost(f32);

impl Cost {
    fn add(&mut self, cost: f32) -> Option<()> {
        self.0 += cost;
        // This is also false if it isn't a number.
        (self.0 <= MAX_COST).then_some(())
    }

    fn nodes(&mut self, group: &Group, transform: Transform, canvas: f32) -> Option<()> {
        for node in group.children() {
            match node {
                Node::Group(group) => self.group(group, transform, canvas)?,
                Node::Text(text) => self.group(text.flattened(), transform, canvas)?,
                Node::Image(image) => self.image(image, canvas)?,
                Node::Path(path) => {
                    let area = path
                        .stroke_bounding_box()
                        .map_or(0.0, |rect| area(rect, transform))
                        .min(canvas);

                    #[allow(clippy::cast_precision_loss)]
                    let points = path.data().points().len() as f32;

                    if let Some(fill) = path.fill() {
                        self.add(FILL_POINT_COST * points)?;
                        self.add(outline_cost(path.data(), transform, canvas, None))?;
                        self.paint(fill.paint(), transform, area)?;
                    }

                    if let Some(stroke) = path.stroke() {
                        self.add(STROKE_POINT_COST * points)?;
                        let width = Some(stroke.width().get());
                        self.add(outline_cost(path.data(), transform, canvas, width))?;
                        self.paint(stroke.paint(), transform, area)?;

                        if let Some(dashes) = stroke.dasharray() {
                            self.add(DASH_COST * dash_count(path.data(), dashes))?;
                        }
                    }
                }
            }
        }

        Some(())
    }

    fn group(&mut self, group: &Group, transform: Transform, canvas: f32) -> Option<()> {
        let transform = transform.pre_concat(group.transform());

        if !group.should_isolate() {
            return self.nodes(group, transform, canvas);
        }

        let largest = if group.filters().is_empty() {
            canvas
        } else {
            canvas * FILTER_AREA
        };
        let layer = group
            .layer_bounding_box()
            .map_or(0.0, |rect| area(rect.to_rect(), transform))
            .clamp(1.0, largest);

        self.add(PIXEL_COST * layer)?;
        self.nodes(group, transform, layer)?;

        for filter in group.filters() {
            self.filter(filter, transform, layer)?;
        }

        let mut clip_path = group.clip_path();
        while let Some(clip) = clip_path {
            self.clip(clip, transform, layer)?;
            clip_path = clip.clip_path();
        }

        let mut mask = group.mask();
        while let Some(current) = mask {
            self.mask(current, transform, layer)?;
            mask = current.mask();
        }

        Some(())
    }

    fn filter(&mut self, filter: &Filter, transform: Transform, layer: f32) -> Option<()> {
        for node in filter.nodes() {
            #[allow(clippy::cast_precision_loss)]
            let pixel = match &node.primitive {
                Primitive::Turbulence(noise) => 4.0 * noise.num_octaves.clamp(1, 32) as f32,
                Primitive::ConvolveMatrix(matrix) => 4.0 * matrix.kernel.len() as f32,
                Primitive::Image(root) => {
                    self.nodes(root, transform, layer)?;
                    0.0
                }
                Primitive::Merge(_) => PIXEL_COST * node.inputs.len() as f32,
                _ => 0.0,
            };

            self.add((PIXEL_COST + pixel) * layer)?;
        }

        Some(())
    }

    fn clip(&mut self, clip: &ClipPath, transform: Transform, layer: f32) -> Option<()> {
        self.add(PIXEL_COST * layer)?;
        self.nodes(clip.root(), transform.pre_concat(clip.transform()), layer)
    }

    fn mask(&mut self, mask: &Mask, transform: Transform, layer: f32) -> Option<()> {
        self.add(PIXEL_COST * layer)?;
        self.nodes(mask.root(), transform, layer)
    }

    fn paint(&mut self, paint: &Paint, transform: Transform, area: f32) -> Option<()> {
        match paint {
            Paint::Color(_) => self.add(COLOR_COST * area),
            Paint::LinearGradient(_) | Paint::RadialGradient(_) => self.add(PAINT_COST * area),
            Paint::Pattern(pattern) => {
                self.add(PAINT_COST * area)?;
                self.pattern(pattern, transform)
            }
        }
    }

    fn pattern(&mut self, pattern: &Pattern, transform: Transform) -> Option<()> {
        let (x, y) = transform.pre_concat(pattern.transform()).get_scale();
        let transform = Transform::from_scale(x, y);
        let tile = area(pattern.rect().to_rect(), transform).max(1.0);
        self.add(PIXEL_COST * tile)?;
        self.nodes(pattern.root(), transform, tile)
    }

    fn image(&mut self, image: &Image, canvas: f32) -> Option<()> {
        let (ImageKind::PNG(data)
        | ImageKind::JPEG(data)
        | ImageKind::GIF(data)
        | ImageKind::WEBP(data)) = image.kind()
        else {
            return None;
        };

        // It's decoded in its full size every time it's used.
        let (width, height) = ImageReader::new(Cursor::new(data.as_slice()))
            .with_guessed_format()
            .ok()?
            .into_dimensions()
            .ok()?;

        #[allow(clippy::cast_precision_loss)]
        self.add(PIXEL_COST * (width as f32 * height as f32 + canvas))
    }
}

/// The number of pixels that a rectangle takes up.
fn area(rect: Rect, transform: Transform) -> f32 {
    let (x, y) = transform.get_scale();
    (rect.width() * x).ceil() * (rect.height() * y).ceil()
}

/// The cost of the lines of a path, which are drawn row by row. The lines in a
/// row are kept in order, so it's far more work if many of them cross.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn outline_cost(path: &Path, transform: Transform, canvas: f32, stroke: Option<f32>) -> f32 {
    const PARTS: usize = 256;

    let height = |point: &Point| transform.ky * point.x + transform.sy * point.y;
    let (scale_x, scale_y) = transform.get_scale();
    let margin = stroke.map_or(0.0, |width| width * scale_x.max(scale_y));

    let (top, bottom) = path
        .points()
        .iter()
        .map(height)
        .fold((f32::MAX, f32::MIN), |(top, bottom), y| {
            (top.min(y), bottom.max(y))
        });
    let part = |y: f32| {
        let part = (y - top + margin) / (bottom - top + 2.0 * margin) * PARTS as f32;
        (part as usize).min(PARTS - 1)
    };

    // How many lines begin and end in each part of the height.
    let mut changes = [0.0; PARTS + 1];
    let mut rows = 0.0;

    for points in path.points().windows(2) {
        let (a, b) = (height(&points[0]), height(&points[1]));
        let (start, end) = (a.min(b) - margin, a.max(b) + margin);
        rows += (end - start).min(canvas) + 1.0;
        changes[part(start)] += 1.0;
        changes[part(end) + 1] -= 1.0;
    }

    let mut lines = 0.0;
    let mut most: f32 = 0.0;
    for change in changes {
        lines += change;
        most = most.max(lines);
    }

    let factor = if stroke.is_some() { STROKE_LINES } else { 1.0 };
    let crossings = factor * most * factor * path.points().len() as f32;
    ROW_COST * factor * rows + CROSSING_COST * crossings
}

fn dash_count(path: &Path, dashes: &[f32]) -> f32 {
    let length: f32 = path
        .points()
        .windows(2)
        .map(|points| (points[1] - points[0]).length())
        .sum();
    #[allow(clippy::cast_precision_loss)]
    let count = length / dashes.iter().sum::<f32>() * dashes.len() as f32;
    count.min(MAX_DASHES)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use image::{GenericImageView, Rgba};

    use crate::{Thumbnail, thumbnail};

    use super::*;

    const RED: Rgba<u8> = Rgba([255, 0, 0, 255]);
    const CLEAR: Rgba<u8> = Rgba([0, 0, 0, 0]);

    fn svg(attributes: &str, body: &str) -> String {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" {attributes}>{body}</svg>"#
        )
    }

    fn square(body: &str) -> String {
        svg(r#"viewBox="0 0 100 100""#, body)
    }

    fn render(svg: &str) -> Result<DynamicImage, ThumbnailError> {
        render_svg(svg.as_bytes(), 256)
    }

    #[test]
    fn test_svg_thumbnail() {
        let image = square(r##"<rect width="50" height="100" fill="#f00"/>"##);

        for mime in ["image/svg+xml", "Image/SVG+XML; charset=utf-8"] {
            let Thumbnail { icon, thumbnail } = thumbnail(image.as_bytes(), mime).unwrap().unwrap();
            let icon = image::load_from_memory(&icon).unwrap();
            let thumbnail = image::load_from_memory(&thumbnail).unwrap();

            assert_eq!(icon.dimensions(), (64, 64));
            assert_eq!(thumbnail.dimensions(), (256, 256));

            for image in [icon, thumbnail] {
                let (width, height) = image.dimensions();
                assert_eq!(image.get_pixel(width / 4, height / 2), RED);
                assert_eq!(image.get_pixel(width / 4 * 3, height / 2), CLEAR);
            }
        }

        assert!(thumbnail(image.as_bytes(), "text/plain").unwrap().is_none());
    }

    #[test]
    fn test_svg_dimensions() {
        for (attributes, expected) in [
            (r#"viewBox="0 0 10 5""#, (256, 128)),
            (r#"width="1000" height="4000""#, (64, 256)),
            (r#"width="1e9" height="1""#, (256, 1)),
        ] {
            let image = render(&svg(attributes, "<path d=\"M0 0h9v9z\"/>")).unwrap();
            assert_eq!(image.dimensions(), expected, "{attributes}");
        }
    }

    #[test]
    fn test_svg_semitransparent() {
        let image = render(&square(
            r##"<rect width="100" height="100" fill="#f00" opacity=".5"/>"##,
        ))
        .unwrap();
        let Rgba([red, green, blue, alpha]) = image.get_pixel(128, 128);
        assert!(red >= 254 && green == 0 && blue == 0);
        assert!((127..=128).contains(&alpha));
    }

    #[test]
    fn test_svg_images() {
        let inner = base64_png();
        let embedded =
            format!(r#"<image width="100" height="100" href="data:image/png;base64,{inner}"/>"#);
        let image = render(&square(&embedded)).unwrap();
        assert_eq!(image.get_pixel(128, 128), RED);
    }

    #[test]
    fn test_svg_does_not_open_files() {
        let path = std::env::temp_dir().join(format!("sage-svg-{}.png", std::process::id()));
        fs::write(&path, png()).unwrap();

        let absolute = path.display().to_string();
        let url = format!("file:///{}", absolute.replace('\\', "/"));

        for href in [&absolute, &url] {
            for name in ["href", "xlink:href"] {
                let body = format!(r#"<image width="100" height="100" {name}="{href}"/>"#);
                let filter = format!(
                    r#"<filter id="f"><feImage {name}="{href}"/></filter><rect width="100" height="100" filter="url(#f)"/>"#
                );

                for body in [body, filter] {
                    let image = render(&square(&body)).unwrap();
                    assert!(image.to_rgba8().pixels().all(|pixel| *pixel == CLEAR));
                }
            }
        }

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn test_svg_limits_work() {
        let noise = r#"<filter id="f"><feTurbulence numOctaves="9" baseFrequency=".9"/></filter>"#;
        let used = r#"<rect width="100" height="100" filter="url(#f)"/>"#;
        let kernel = "1 ".repeat(8100);

        // Ten copies of ten copies, and so on.
        let nested = (1..10).fold(
            r#"<g id="a0"><rect width="9" height="9"/></g>"#.to_string(),
            |body, i| {
                let used = format!(r##"<use xlink:href="#a{}"/>"##, i - 1).repeat(10);
                format!(r#"{body}<g id="a{i}">{used}</g>"#)
            },
        );

        // Only the size is there, which is 20,000 by 20,000 pixels.
        let large_gif = [b"GIF89a".as_slice(), &[0x20, 0x4e, 0x20, 0x4e, 0, 0, 0]].concat();

        for body in [
            format!("{noise}{}", used.repeat(3000)),
            format!(
                r#"<filter id="f"><feConvolveMatrix order="90" kernelMatrix="{kernel}"/></filter>{}"#,
                used.repeat(300)
            ),
            r#"<g opacity=".5"><path d="M0 0h99v99z"/><path d="M0 0h99v99z"/></g>"#.repeat(3000),
            // A filter that's large, and does more than its length says.
            format!(
                r#"<filter id="f" x="-2" y="-2" width="5" height="5">{}</filter>{}"#,
                r#"<feTurbulence numOctaves="9" baseFrequency=".9"/>"#.repeat(4),
                used.repeat(100)
            ),
            format!(
                r#"<filter id="f" x="-2" y="-2" width="5" height="5"><feMerge>{}</feMerge></filter>{used}"#,
                r#"<feMergeNode in="SourceGraphic"/>"#.repeat(20_000)
            ),
            // Groups in each other, which all need their memory at the same time.
            format!(
                r#"<filter id="f" x="-2" y="-2" width="5" height="5"><feOffset/></filter>{}<path d="M0 0h99v99z"/>{}"#,
                r#"<g filter="url(#f)">"#.repeat(300),
                "</g>".repeat(300)
            ),
            // Many large shapes, many points, and a line with many dashes.
            format!(
                r##"<path stroke="#f00" stroke-width="30" d="M0 0{}"/>"##,
                "q50 90 9 9t-9-9".repeat(30_000)
            ),
            r##"<path d="M0 0h99v99h-99z" fill="#f009"/>"##.repeat(50_000),
            r##"<path d="M0 0h99v99h-99z" stroke="#f00" stroke-dasharray=".001"/>"##.repeat(100),
            // Lines that cross, and ones that go through many rows.
            format!(r#"<path d="M0 0{}"/>"#, "L99 99L99 0L0 99L0 0".repeat(30_000)),
            format!(r#"<path d="M0 0{}"/>"#, "L50 99L51 0".repeat(100_000)),
            // An image and a pattern that need a lot of memory.
            format!(
                r#"<image width="9" height="9" href="{}"/>"#,
                crate::base64_data_uri(&large_gif, "image/gif")
            ),
            r#"<pattern id="p" width="9000" height="9000" patternUnits="userSpaceOnUse"><path d="M0 0h9v9z"/></pattern><rect width="9" height="9" fill="url(#p)"/>"#.to_string(),
            r#"<pattern id="p" width="1" height="1" patternTransform="scale(9000)"><path d="M0 0h9v9z"/></pattern><rect width="9" height="9" stroke="url(#p)"/>"#.to_string(),
            // Long text, many styles in a text, and text that's used many times.
            format!(r#"<text y="9">{}</text>"#, "Text ".repeat(10_000)),
            format!(
                r#"<text y="9">{}</text>"#,
                r#"<tspan fill="red">Text</tspan>"#.repeat(1000)
            ),
            format!(
                r#"<text id="t" y="9">{}</text>{}"#,
                "Text ".repeat(1000),
                r##"<use href="#t"/>"##.repeat(100)
            ),
            r##"<desc id="t">Text</desc><text y="9"><tref href="#t"/></text>"##.to_string(),
            // Styles that are slow to match, and ones that try to hide it.
            format!(
                "<style>{}</style>{}{}{}",
                "q .a {}".repeat(100),
                "<g>".repeat(500),
                r#"<path class="a"/>"#.repeat(5000),
                "</g>".repeat(500)
            ),
            format!(
                "<style>*{{{}}}</style>{}",
                "fill:red;".repeat(5000),
                r#"<path class="a"/>"#.repeat(20_000)
            ),
            r#"<style>q[a="}"] g[a="}"] g[a="}"] g{}</style>"#.to_string(),
            "<style>q/*}*/ g/*}*/ g/*}*/ g{}</style>".to_string(),
            // Long attributes that many others inherit.
            format!(
                r#"<g stroke="red" stroke-dasharray="{}">{}</g>"#,
                "1 ".repeat(30_000),
                r#"<path d="M0 0h9"/>"#.repeat(1000)
            ),
            format!(
                r#"<g font-family="{}">{}</g>"#,
                "font,".repeat(10_000),
                r#"<text y="9">Text</text>"#.repeat(1000)
            ),
            // Parts that are copied many times.
            format!(
                r#"<path id="a" d="M0 0{}"/>{}"#,
                "l1 1".repeat(10_000),
                r##"<use href="#a"/>"##.repeat(3000)
            ),
            format!(
                r#"<clipPath id="a">{}</clipPath><g clip-path="url(#a)">{}</g>"#,
                r#"<path d="M0 0h9v9z"/>"#.repeat(1000),
                r#"<path d="M0 0h9v9z" clip-path="url(#a)"/>"#.repeat(1000)
            ),
            format!(
                r#"<marker id="a">{}</marker><g marker-mid="url(#a)"><path d="M0 0{}"/></g>"#,
                r#"<path d="M0 0h9v9z"/>"#.repeat(1000),
                "l1 1".repeat(1000)
            ),
            nested,
            format!(
                r#"<g id="a">{}</g><g id="a"/>{}"#,
                r#"<path d="M0 0h9v9z"/>"#.repeat(300),
                r##"<use href="#a"/>"##.repeat(3000)
            ),
            // An SVG that's inside of another one.
            r#"<image width="9" height="9" href="data:image/svg+xml,<svg/>"/>"#.replace("<svg/>", "%3Csvg/%3E"),
            // Hidden in the places that a group can refer to.
            format!(
                r#"{noise}<mask id="m">{}</mask><rect width="9" height="9" mask="url(#m)"/>"#,
                used.repeat(3000)
            ),
            format!(
                r#"{noise}<pattern id="p" width="1" height="1">{}</pattern><rect width="9" height="9" fill="url(#p)"/>"#,
                used.repeat(3000)
            ),
        ] {
            let result = render(&square(&body));
            let start_of_body = &body[..body.len().min(200)];
            assert!(
                matches!(result, Err(ThumbnailError::SvgTooComplex)),
                "{start_of_body}"
            );
        }

        assert!(render(&square(&format!("{noise}{}", used.repeat(5)))).is_ok());

        let entities = format!(
            r#"<!DOCTYPE svg [<!ENTITY a "{}">]>{}"#,
            "a".repeat(100_000),
            square(&format!("<desc>{}</desc>", "&a;".repeat(100_000)))
        );
        assert!(matches!(
            render(&entities),
            Err(ThumbnailError::SvgTooComplex)
        ));

        let doctype = r#"<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd">"#;
        assert!(render(&format!("{doctype}{}", square(noise))).is_ok());

        let large = " ".repeat(MAX_SVG_SIZE);
        assert!(matches!(
            render(&square(&large)),
            Err(ThumbnailError::SvgTooComplex)
        ));
    }

    #[test]
    fn test_svg_invalid() {
        for invalid in [
            String::new(),
            "<html></html>".to_string(),
            square("<g>"),
            svg(r#"width="0" height="0""#, ""),
            square(&("<g>".repeat(20_000) + &"</g>".repeat(20_000))),
        ] {
            assert!(matches!(render(&invalid), Err(ThumbnailError::Svg(_))));
        }

        assert!(render_svg(b"\xff\xfe", 256).is_err());
    }

    fn png() -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        RgbaImage::from_pixel(4, 4, RED)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    fn base64_png() -> String {
        crate::base64_data_uri(&png(), "image/png")
            .split_once(',')
            .unwrap()
            .1
            .to_string()
    }
}
