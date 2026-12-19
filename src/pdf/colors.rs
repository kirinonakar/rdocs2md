//! PDF vector and text paint. Fill and stroke have independent color spaces.
use super::{ColorModel, Object, Pdf, color_model, resolve_object, resource_dict};
use lopdf::Dictionary;
use std::{collections::HashMap, rc::Rc};

#[derive(Clone, Default)]
pub(super) enum Space {
    #[default]
    Gray,
    Rgb,
    Cmyk,
    Spot(Rc<Tint>),
    Unknown,
}

fn device(model: ColorModel) -> Space {
    match model {
        ColorModel::Gray => Space::Gray,
        ColorModel::Rgb => Space::Rgb,
        ColorModel::Cmyk => Space::Cmyk,
    }
}

fn model(pdf: &Pdf, obj: &Object) -> Option<ColorModel> {
    let obj = resolve_object(pdf, obj)?;
    if let Ok(name) = obj.as_name() {
        return color_model(name);
    }
    let parts = obj.as_array().ok()?;
    let family = resolve_object(pdf, parts.first()?)?.as_name().ok()?;
    if family == b"ICCBased" {
        let profile = resolve_object(pdf, parts.get(1)?)?.as_stream().ok()?;
        return match profile.dict.get(b"N").ok()?.as_i64().ok()? {
            1 => Some(ColorModel::Gray),
            3 => Some(ColorModel::Rgb),
            4 => Some(ColorModel::Cmyk),
            _ => None,
        };
    }
    color_model(family)
}

pub(super) struct Resources<'a> {
    pdf: &'a Pdf,
    names: Option<&'a Dictionary>,
    cache: HashMap<Vec<u8>, Space>,
}

impl<'a> Resources<'a> {
    pub(super) fn new(pdf: &'a Pdf, resources: Option<&'a Dictionary>) -> Self {
        Self {
            pdf,
            names: resource_dict(pdf, resources, b"ColorSpace"),
            cache: HashMap::new(),
        }
    }

    fn named(&mut self, name: &[u8]) -> Option<Space> {
        if let Some(m) = color_model(name) {
            return Some(device(m));
        }
        if let Some(space) = self.cache.get(name) {
            return Some(space.clone());
        }
        let obj = resolve_object(self.pdf, self.names?.get(name).ok()?)?;
        if let Some(m) = model(self.pdf, obj) {
            return Some(device(m));
        }
        let parts = obj.as_array().ok()?;
        if parts.first()?.as_name().ok()? != b"Separation" || self.cache.len() >= 128 {
            return None;
        }
        let alternate = model(self.pdf, parts.get(2)?)?;
        let function = resolve_object(self.pdf, parts.get(3)?)?;
        let space =
            Tint::read(function, alternate).map_or(Space::Unknown, |t| Space::Spot(Rc::new(t)));
        self.cache.insert(name.to_vec(), space.clone());
        Some(space)
    }

    pub(super) fn update(
        &mut self,
        space: &mut Space,
        op: &str,
        args: &[Object],
    ) -> Option<[u8; 3]> {
        match op {
            "cs" | "CS" => {
                *space = self
                    .named(args.first()?.as_name().ok()?)
                    .unwrap_or(Space::Unknown);
                return match space {
                    Space::Spot(t) => Some(t.rgb(1.)),
                    Space::Cmyk => Some(cmyk([0., 0., 0., 1.])),
                    Space::Unknown => None,
                    _ => Some([0; 3]),
                };
            }
            "g" | "G" => *space = Space::Gray,
            "rg" | "RG" => *space = Space::Rgb,
            "k" | "K" => *space = Space::Cmyk,
            _ => {}
        }
        let mut values = [0.; 4];
        for (value, arg) in values.iter_mut().zip(args) {
            *value = arg.as_float().ok()?.clamp(0., 1.);
        }
        match (space, args.len()) {
            (Space::Gray, 1) => Some([byte(values[0]); 3]),
            (Space::Rgb, 3) => Some([byte(values[0]), byte(values[1]), byte(values[2])]),
            (Space::Cmyk, 4) => Some(cmyk(values)),
            (Space::Spot(t), 1) => Some(t.rgb(values[0])),
            _ => None,
        }
    }
}

fn byte(v: f32) -> u8 {
    (v * 255.).round() as u8
}

pub(super) struct Tint {
    alternate: ColorModel,
    channels: usize,
    samples: Vec<u8>,
    ranges: [[f32; 2]; 4],
    decode: [[f32; 2]; 4],
    encode: [f32; 2],
}

fn pair(array: &[Object], i: usize) -> Option<[f32; 2]> {
    let a = array.get(i)?.as_float().ok()?;
    let b = array.get(i + 1)?.as_float().ok()?;
    (a.is_finite() && b.is_finite()).then_some([a, b])
}

impl Tint {
    // One-dimensional, linearly interpolated 8-bit sampled tint function.
    fn read(function: &Object, alternate: ColorModel) -> Option<Self> {
        let stream = function.as_stream().ok()?;
        let dict = &stream.dict;
        let channels = super::model_space(alternate).channels;
        if dict.get(b"FunctionType").ok()?.as_i64().ok()? != 0
            || dict.get(b"BitsPerSample").ok()?.as_i64().ok()? != 8
            || dict.get(b"Order").and_then(Object::as_i64).unwrap_or(1) != 1
            || pair(dict.get(b"Domain").ok()?.as_array().ok()?, 0)? != [0., 1.]
        {
            return None;
        }
        let [count] = dict.get(b"Size").ok()?.as_array().ok()?.as_slice() else {
            return None;
        };
        let count = usize::try_from(count.as_i64().ok()?).ok()?;
        if !(1..=4096).contains(&count) || stream.content.len() > 65536 {
            return None;
        }
        let mut samples = stream.get_plain_content_with_limit(65536).ok()?;
        if samples.len() < count * channels {
            return None;
        }
        samples.truncate(count * channels);
        let range = dict.get(b"Range").ok()?.as_array().ok()?;
        let mapping = dict
            .get(b"Decode")
            .and_then(Object::as_array)
            .unwrap_or(range);
        let mut ranges = [[0.; 2]; 4];
        let mut decode = [[0.; 2]; 4];
        for (i, r) in ranges.iter_mut().enumerate().take(channels) {
            *r = pair(range, 2 * i)?;
            if r[0] > r[1] {
                return None;
            }
            decode[i] = pair(mapping, 2 * i)?;
        }
        let encode = match dict.get(b"Encode") {
            Ok(v) => pair(v.as_array().ok()?, 0)?,
            Err(_) => [0., (count - 1) as f32],
        };
        Some(Self {
            alternate,
            channels,
            samples,
            ranges,
            decode,
            encode,
        })
    }

    fn rgb(&self, tint: f32) -> [u8; 3] {
        let last = self.samples.len() / self.channels - 1;
        let pos = (self.encode[0] * (1. - tint) + self.encode[1] * tint).clamp(0., last as f32);
        let lo = pos as usize;
        let hi = (lo + 1).min(last);
        let frac = pos.fract();
        let mut values = [0.; 4];
        for (i, v) in values.iter_mut().enumerate().take(self.channels) {
            let sample = |n: usize| self.samples[n * self.channels + i] as f32 / 255.;
            let value = sample(lo) * (1. - frac) + sample(hi) * frac;
            let [a, b] = self.decode[i];
            let [min, max] = self.ranges[i];
            *v = (a * (1. - value) + b * value).clamp(min, max).clamp(0., 1.);
        }
        match self.alternate {
            ColorModel::Gray => [byte(values[0]); 3],
            ColorModel::Rgb => [byte(values[0]), byte(values[1]), byte(values[2])],
            ColorModel::Cmyk => cmyk(values),
        }
    }
}

// Interpolate the 16 neighboring samples in a 4D print color grid.
// Generated offline by tools/cmyk_grid.py. No color library at runtime.
fn cmyk(ink: [f32; 4]) -> [u8; 3] {
    const GRID: &[u8; 9 * 9 * 9 * 9 * 3] = include_bytes!("cmyk.bin");
    let scaled = ink.map(|v| v * 8.);
    let mut rgb = [0.; 3];
    for corner in 0..16 {
        let mut index = 0;
        let mut weight = 1.;
        for (axis, x) in scaled.iter().enumerate() {
            let base = (*x as usize).min(7);
            let high = (corner >> axis) & 1;
            let fraction = x - base as f32;
            index = index * 9 + base + high;
            weight *= if high == 1 { fraction } else { 1. - fraction };
        }
        for (i, c) in rgb.iter_mut().enumerate() {
            *c += weight * GRID[index * 3 + i] as f32;
        }
    }
    rgb.map(|v| v.round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn print_tints_are_distinct_from_black_and_paper() {
        assert_eq!(cmyk([0.; 4]), [255; 3]);
        let [r, g, b] = cmyk([0.15, 0., 0.04, 0.045]);
        assert!(r > 195 && g > r && b > g && b < 245);
        let [r, g, b] = cmyk([1., 0., 0.27, 0.3]);
        assert!(r < 10 && g > 120 && b > g);
    }
}
