//! Paints original PDF objects as selectable SVG text, paths and source figures.
use super::{Matrix, Stroke};
use crate::{
    model::{PART_LIMIT, Properties, Result},
    output,
    render::{escape, uri},
};
use std::fmt::Write;

type Point = (f32, f32);
type Color = [u8; 3];
type Clip = Option<usize>;

#[derive(Default)]
pub(super) struct Path {
    data: String,
    first: Option<Point>,
    last: Option<Point>,
    clip: Option<bool>,
}

impl Path {
    fn draw(&mut self, command: char, points: &[Point]) {
        if self.data.len() >= PART_LIMIT / 16
            || points
                .iter()
                .any(|&(x, y)| !x.is_finite() || !y.is_finite())
        {
            return;
        }
        self.data.push(command);
        for &(x, y) in points {
            let _ = write!(self.data, "{x:.3} {y:.3} ");
        }
    }

    pub(super) fn point(&mut self, command: &str, point: Point) {
        if command == "m" {
            self.first = Some(point);
            self.draw('M', &[point]);
        } else if self.last.is_some() {
            self.draw('L', &[point]);
        } else {
            return;
        }
        self.last = Some(point);
    }

    pub(super) fn rect(&mut self, corners: [Point; 4]) {
        self.point("m", corners[0]);
        for point in &corners[1..] {
            self.point("l", *point);
        }
        self.close();
    }

    pub(super) fn curve(&mut self, points: &[Point], command: &str) {
        let Some(start) = self.last else { return };
        let curve = match (command, points) {
            ("c", [a, b, end]) => [*a, *b, *end],
            ("v", [b, end]) => [start, *b, *end],
            ("y", [a, end]) => [*a, *end, *end],
            _ => return,
        };
        self.draw('C', &curve);
        self.last = Some(curve[2]);
    }

    pub(super) fn close(&mut self) {
        if self.last.is_some() {
            self.draw('Z', &[]);
            self.last = self.first;
        }
    }

    pub(super) fn clip(&mut self, even_odd: bool) {
        self.clip = Some(even_odd);
    }
}

struct ClipPath {
    data: String,
    parent: Clip,
    even_odd: bool,
}

enum Object {
    Text {
        value: String,
        transform: Matrix,
        size: f32,
        width: f32,
        font: Font,
        paint: Color,
    },
    Image {
        name: String,
        transform: Matrix,
    },
    Path {
        data: String,
        fill: Option<Color>,
        stroke: Option<Stroke>,
        even_odd: bool,
    },
}

#[derive(Clone, Copy)]
pub(super) struct Font {
    family: &'static str,
    math: bool,
    bold: bool,
    italic: bool,
}

impl Font {
    pub(super) fn new(name: &[u8]) -> Self {
        let decoded = String::from_utf8_lossy(name);
        let decoded = if decoded.contains('\u{fffd}') {
            encoding_rs::EUC_KR.decode_without_bom_handling(name).0
        } else {
            decoded
        };
        let name = decoded.to_ascii_lowercase();
        let math = name.contains("hyhwpeq");
        let sans = [
            "helvetica",
            "arial",
            "gothic",
            "고딕",
            "그래픽",
            "디나루",
            "gulim",
            "돋움",
        ]
        .iter()
        .any(|part| name.contains(part));
        Self {
            math,
            family: if math {
                "Cambria Math, STIX Two Math, serif"
            } else if name.contains("timesnewroman") || name.contains("times-") {
                "Times New Roman, Liberation Serif, serif"
            } else if name.contains("courier") || name.contains("mono") {
                "Consolas, monospace"
            } else if name.contains("gulim") {
                "GulimChe, Gulim, Malgun Gothic, sans-serif"
            } else if sans {
                "Malgun Gothic, Arial, sans-serif"
            } else {
                "Batang, Noto Serif CJK KR, Times New Roman, serif"
            },
            bold: ["bold", "heavy", "견고딕", "태고딕", "태명조", "중고딕"]
                .iter()
                .any(|part| name.contains(part)),
            italic: name.contains("italic") || name.contains("oblique"),
        }
    }
}

pub struct PageLayout {
    bounds: [f32; 4],
    rotation: i64,
    unit: f64,
    objects: Vec<(Clip, Object)>,
    clips: Vec<ClipPath>,
    bytes: usize,
}

impl PageLayout {
    pub(super) fn new(bounds: [f32; 4], rotation: i64, unit: f64) -> Option<Self> {
        let [left, bottom, right, top] = bounds;
        (bounds.into_iter().all(f32::is_finite)
            && (0.01..=1e6).contains(&(right - left))
            && (0.01..=1e6).contains(&(top - bottom))
            && unit <= 75_000.)
            .then(|| Self {
                bounds,
                rotation: rotation.rem_euclid(360),
                unit,
                objects: Vec::new(),
                clips: Vec::new(),
                bytes: 0,
            })
    }

    fn push(&mut self, clip: Clip, object: Object, bytes: usize) {
        self.bytes = self.bytes.saturating_add(bytes);
        if self.bytes <= PART_LIMIT / 4 {
            self.objects.push((clip, object));
        }
    }

    pub(super) fn add_text(
        &mut self,
        clip: Clip,
        value: &str,
        transform: Matrix,
        size: f32,
        width: f32,
        font: Font,
        paint: Color,
    ) {
        if value.trim().is_empty()
            || !transform.0.into_iter().all(f32::is_finite)
            || !size.is_finite()
            || !width.is_finite()
            || size <= 0.
        {
            return;
        }
        if font.math && value == "─" && width > 0. {
            // HYhwpEQ draws its radical and fraction bars above the glyph origin.
            let bottom = size * 0.584;
            let top = size * 0.624;
            let mut bar = Path::default();
            bar.rect([
                transform.point(0., bottom),
                transform.point(width, bottom),
                transform.point(width, top),
                transform.point(0., top),
            ]);
            let mut bar_clip = clip;
            self.finish_path(bar, &mut bar_clip, "f", paint, Stroke::default());
            return;
        }
        let value: String = value
            .chars()
            .filter(|c| !c.is_control() || *c == '\t')
            .collect();
        let bytes = 192 + value.len();
        self.push(
            clip,
            Object::Text {
                value,
                transform,
                size,
                width,
                font,
                paint,
            },
            bytes,
        );
    }

    pub(super) fn add_image(&mut self, clip: Clip, name: &str, transform: Matrix) {
        if transform.0.into_iter().all(f32::is_finite) {
            self.push(
                clip,
                Object::Image {
                    name: name.into(),
                    transform,
                },
                144 + name.len(),
            );
        }
    }

    pub(super) fn finish_path(
        &mut self,
        mut path: Path,
        clip: &mut Clip,
        operation: &str,
        fill: Color,
        stroke: Stroke,
    ) {
        let filled = matches!(operation, "f" | "F" | "f*" | "B" | "B*" | "b" | "b*");
        let stroked = matches!(operation, "S" | "s" | "B" | "B*" | "b" | "b*");
        if matches!(operation, "s" | "b" | "b*") {
            path.close();
        }
        if path.data.is_empty() {
            return;
        }
        let previous_clip = *clip;
        if let Some(even_odd) = path.clip
            && self.clips.len() < 8192
            && self.bytes <= PART_LIMIT / 4
        {
            let parent = *clip;
            *clip = Some(self.clips.len());
            self.bytes += 144 + path.data.len();
            self.clips.push(ClipPath {
                data: path.data.clone(),
                parent,
                even_odd,
            });
        }
        if filled || stroked {
            let bytes = 144 + path.data.len();
            self.push(
                previous_clip,
                Object::Path {
                    data: path.data,
                    fill: filled.then_some(fill),
                    stroke: stroked.then_some(stroke),
                    even_odd: operation.ends_with('*'),
                },
                bytes,
            );
        }
    }

    pub(crate) fn sizes(&self) -> ([f32; 2], [f64; 2]) {
        let [left, bottom, right, top] = self.bounds;
        let mut size = [right - left, top - bottom];
        if matches!(self.rotation, 90 | 270) {
            size.swap(0, 1);
        }
        (size, size.map(|value| f64::from(value) * self.unit))
    }

    pub(crate) fn images(&self) -> impl Iterator<Item = &str> {
        self.objects.iter().filter_map(|(_, object)| match object {
            Object::Image { name, .. } => Some(name.as_str()),
            _ => None,
        })
    }

    pub(crate) fn render(&self, out: &mut String, page: usize, links: &Properties) -> Result<()> {
        let [left, bottom, right, top] = self.bounds;
        let ([width, height], _) = self.sizes();
        let transform = match self.rotation {
            90 => [0., 1., 1., 0., -bottom, -left],
            180 => [-1., 0., 0., 1., right, -bottom],
            270 => [0., -1., -1., 0., top, right],
            _ => [1., 0., 0., -1., -left, top],
        };
        writeln!(
            out,
            "<svg class=\"pdf-canvas\" xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {width} {height}\" xml:space=\"preserve\">"
        )?;
        if !self.clips.is_empty() {
            writeln!(out, "<defs>")?;
            for (index, clip) in self.clips.iter().enumerate() {
                write!(out, "<clipPath id=\"pdf-{page}-clip-{index}\"")?;
                clip_attribute(out, clip.parent, page)?;
                let rule = winding(clip.even_odd);
                writeln!(
                    out,
                    "><path clip-rule=\"{rule}\" d=\"{}\"/></clipPath>",
                    clip.data
                )?;
            }
            writeln!(out, "</defs>")?;
        }
        write!(out, "<g")?;
        matrix(out, transform)?;
        writeln!(out, ">")?;
        for &(clip, ref object) in &self.objects {
            crate::limits::check_request()?;
            if clip.is_some() {
                out.push_str("<g");
                clip_attribute(out, clip, page)?;
                out.push('>');
            }
            match object {
                Object::Text {
                    value,
                    transform: basis,
                    size,
                    width,
                    font,
                    paint,
                } => {
                    let [a, b, c, d, e, f] = basis.0;
                    // PDFs may encode 10pt as a 1pt font with a 10x matrix.
                    // Move the scale into the SVG font size so minimum font
                    // settings and subpixel rounding aren't magnified as well.
                    let scale = c.hypot(d);
                    let scale = if scale.is_finite() && scale > 1. && *size < 4. {
                        scale
                    } else {
                        1.
                    };
                    let size = size * scale;
                    let width = width * scale;
                    // SVG glyphs use downward-positive Y; the PDF text matrix uses upward-positive Y.
                    write!(out, "<text")?;
                    matrix(out, [a / scale, b / scale, -c / scale, -d / scale, e, f])?;
                    write!(
                        out,
                        " font-size=\"{size:.4}\" font-family=\"{}\" fill=\"{}\"",
                        font.family,
                        color(*paint),
                    )?;
                    if width > 0. {
                        write!(
                            out,
                            " textLength=\"{width:.4}\" lengthAdjust=\"spacingAndGlyphs\""
                        )?;
                    }
                    if font.bold {
                        out.push_str(" font-weight=\"bold\"");
                    }
                    if font.italic {
                        out.push_str(" font-style=\"italic\"");
                    }
                    write!(out, ">{}</text>", escape(value))?;
                }
                Object::Image {
                    name,
                    transform: basis,
                } => {
                    if let Some(src) = links
                        .get(&output::inline_key(name))
                        .or_else(|| links.get(name))
                    {
                        let [a, b, c, d, _, _] = basis.0;
                        let (x, y) = basis.point(0., 1.);
                        out.push_str(
                            "<image width=\"1\" height=\"1\" preserveAspectRatio=\"none\"",
                        );
                        matrix(out, [a, b, -c, -d, x, y])?;
                        write!(out, " href=\"{}\"/>", escape(&uri(src)))?;
                    }
                }
                Object::Path {
                    data,
                    fill,
                    stroke,
                    even_odd,
                } => {
                    write!(
                        out,
                        "<path d=\"{data}\" fill-rule=\"{}\" fill=\"{}\"",
                        winding(*even_odd),
                        fill.map_or_else(|| "none".into(), color)
                    )?;
                    if let Some(stroke) = stroke {
                        write!(
                            out,
                            " stroke=\"{}\" stroke-width=\"{:.4}\"",
                            color(stroke.color),
                            stroke.width.max(0.12)
                        )?;
                        match stroke.style {
                            "dashed" => write!(
                                out,
                                " stroke-dasharray=\"{0:.3} {0:.3}\"",
                                stroke.width.max(0.3) * 3.
                            )?,
                            "dotted" => write!(
                                out,
                                " stroke-dasharray=\"{0:.3} {0:.3}\"",
                                stroke.width.max(0.3)
                            )?,
                            _ => {}
                        }
                    }
                    out.push_str("/>");
                }
            }
            if clip.is_some() {
                out.push_str("</g>");
            }
            out.push('\n');
            if out.len() > crate::model::EXPANSION_LIMIT {
                return Err("rendered document exceeds output limit".into());
            }
        }
        writeln!(out, "</g>\n</svg>")?;
        Ok(())
    }
}

fn clip_attribute(out: &mut String, clip: Clip, page: usize) -> Result<()> {
    if let Some(clip) = clip {
        write!(out, " clip-path=\"url(#pdf-{page}-clip-{clip})\"")?;
    }
    Ok(())
}

fn matrix(out: &mut String, [a, b, c, d, x, y]: [f32; 6]) -> Result<()> {
    write!(
        out,
        " transform=\"matrix({a:.5} {b:.5} {c:.5} {d:.5} {x:.4} {y:.4})\""
    )?;
    Ok(())
}

fn color([r, g, b]: Color) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn winding(even_odd: bool) -> &'static str {
    if even_odd { "evenodd" } else { "nonzero" }
}
