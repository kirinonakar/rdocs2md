use crate::{model::*, package::*, render::escape};
use std::{collections::BTreeMap, fmt::Write as _};

pub(crate) type Points = BTreeMap<usize, String>;
const COLORS: [&str; 8] = [
    "#4472C4", "#C55A11", "#548235", "#7030A0", "#997300", "#15808C", "#A22543", "#536177",
];

struct Series {
    kind: String,
    grouping: String,
    name: String,
    categories: Points,
    values: Points,
}

pub(crate) struct Chart {
    pub blocks: Vec<Block>,
    pub graphic: Option<String>,
}

fn points(
    pkg: &mut Package,
    source: Option<N>,
    numeric: bool,
    resolve: &mut impl FnMut(&mut Package, &str, bool) -> Result<Points>,
) -> Result<Points> {
    let Some(source) = source else {
        return Ok(Points::new());
    };
    let mut cached = desc(source, "pt")
        .enumerate()
        .filter_map(|(ordinal, n)| {
            let index = attr(n, "idx")
                .and_then(|i| i.parse().ok())
                .unwrap_or(ordinal);
            Some((index, all_text(child(n, "v")?)))
        })
        // Multilevel category caches repeat indices. The innermost level comes first.
        .fold(Points::new(), |mut points, (index, text)| {
            points.entry(index).or_insert(text);
            points
        });
    if cached.is_empty() {
        if let Some(value) = child(source, "v") {
            cached.insert(0, all_text(value));
        } else if let Some(reference) = desc(source, "f").next().and_then(|n| n.text()) {
            return resolve(pkg, reference, numeric);
        }
    }
    Ok(cached)
}

pub(super) fn read(
    pkg: &mut Package,
    path: &str,
    positioned: bool,
    budget: &mut (usize, usize),
) -> Result<Option<Chart>> {
    read_with_sources(pkg, path, positioned, budget, |_, _, _| Ok(Points::new()))
}

pub(crate) fn read_with_sources(
    pkg: &mut Package,
    path: &str,
    positioned: bool,
    budget: &mut (usize, usize),
    mut resolve: impl FnMut(&mut Package, &str, bool) -> Result<Points>,
) -> Result<Option<Chart>> {
    let xml_text = pkg.text(path)?;
    let tree = xml(&xml_text)?;
    let root = tree.root_element();
    let Some(chart) = child(root, "chart") else {
        return Ok(None);
    };
    let Some(plot) = child(chart, "plotArea") else {
        return Ok(None);
    };
    let mut title = String::new();
    if let Some(tx) = child(chart, "title").and_then(|n| child(n, "tx")) {
        let text: Vec<_> = desc(tx, "p")
            .map(|n| desc(n, "t").map(all_text).collect::<String>())
            .collect();
        title = if text.is_empty() {
            points(pkg, Some(tx), false, &mut resolve)?
                .into_values()
                .next()
                .unwrap_or_default()
        } else {
            text.join(" ")
        };
    }
    let mut series = Vec::new();
    let mut blocks = Vec::new();
    budget.1 = budget.1.saturating_add(title.len() + path.len());
    if budget.1 > PART_LIMIT {
        return Err("Office chart text exceeds limit".into());
    }
    let plot_supported = desc(plot, "logBase").next().is_none();
    let bubbles = child(plot, "bubbleChart").is_some();
    let mut rows = Vec::new();
    for kind in plot.children().filter(|n| tag(*n).ends_with("Chart")) {
        let grouping = child(kind, "grouping")
            .and_then(|n| attr(n, "val"))
            .unwrap_or("standard");
        for n in kind.children().filter(|n| tag(*n) == "ser") {
            crate::limits::check_request()?;
            let name = points(pkg, child(n, "tx"), false, &mut resolve)?
                .into_values()
                .next()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| format!("Series {}", series.len() + 1));
            let xy = child(n, "xVal").is_some();
            let categories = points(
                pkg,
                child(n, "cat").or_else(|| child(n, "xVal")),
                xy,
                &mut resolve,
            )?;
            let values = points(
                pkg,
                child(n, "val").or_else(|| child(n, "yVal")),
                true,
                &mut resolve,
            )?;
            let sizes = points(pkg, child(n, "bubbleSize"), true, &mut resolve)?;
            let kind = match (
                tag(kind),
                child(kind, "barDir").and_then(|n| attr(n, "val")),
            ) {
                ("barChart", Some("bar")) => "horizontal",
                ("barChart", _) => "column",
                (kind, _) => kind,
            };
            let indices: std::collections::BTreeSet<_> = categories
                .keys()
                .chain(values.keys())
                .chain(sizes.keys())
                .copied()
                .collect();
            for index in indices {
                let category = categories
                    .get(&index)
                    .cloned()
                    .unwrap_or_else(|| index.saturating_add(1).to_string());
                let value = values.get(&index).map(String::as_str).unwrap_or_default();
                let size = sizes.get(&index).map(String::as_str).unwrap_or_default();
                budget.0 = budget.0.saturating_add(if bubbles { 4 } else { 3 });
                budget.1 = budget
                    .1
                    .saturating_add(name.len() + category.len() + value.len() + size.len());
                if budget.0 > CELL_LIMIT || budget.1 > PART_LIMIT {
                    return Err("Office chart data exceeds limit".into());
                }
                let mut row = vec![Cell::text(&name), Cell::text(category), Cell::text(value)];
                if bubbles {
                    row.push(Cell::text(size));
                }
                rows.push(row);
            }
            series.push(Series {
                kind: kind.into(),
                grouping: grouping.into(),
                name,
                categories,
                values,
            });
        }
    }
    if !rows.is_empty() || !title.trim().is_empty() {
        blocks.push(Block::Paragraph {
            heading: 0,
            list: None,
            runs: vec![Run::text(if title.trim().is_empty() {
                "Chart"
            } else {
                &title
            })],
            properties: Properties::from([
                ("role".into(), "chart-title".into()),
                ("source".into(), path.into()),
            ]),
        });
    }
    if !rows.is_empty() {
        let xy = series
            .iter()
            .all(|s| matches!(s.kind.as_str(), "scatterChart" | "bubbleChart"));
        let labels = if xy {
            ["Series", "X", "Y"]
        } else {
            ["Series", "Category", "Value"]
        };
        let mut headings: Vec<_> = labels.into_iter().map(Cell::text).collect();
        if bubbles {
            headings.push(Cell::text("Size"));
        }
        rows.insert(0, headings);
        blocks.push(Block::Table { rows });
    }
    let graphic = if positioned && plot_supported {
        graphic(&title, &series)?
    } else {
        None
    };
    budget.1 = budget
        .1
        .saturating_add(graphic.as_ref().map_or(0, String::len));
    if budget.1 > PART_LIMIT {
        return Err("Office chart graphic exceeds limit".into());
    }
    Ok((!blocks.is_empty()).then_some(Chart { blocks, graphic }))
}

fn graphic(title: &str, series: &[Series]) -> Result<Option<String>> {
    let Some(first) = series.first() else {
        return Ok(None);
    };
    let kind = first.kind.as_str();
    if series.len() == 1 && matches!(kind, "pieChart" | "doughnutChart" | "pie3DChart") {
        return pie(title, first, kind == "doughnutChart");
    }
    if kind == "scatterChart"
        && series.len() <= COLORS.len()
        && series.iter().all(|s| s.kind == kind)
    {
        return scatter(title, series);
    }
    let horizontal = kind == "horizontal";
    let bars = horizontal || kind == "column";
    let stacked = bars && first.grouping == "stacked";
    if !matches!(kind, "column" | "horizontal" | "lineChart" | "areaChart")
        || (!stacked && !matches!(first.grouping.as_str(), "standard" | "clustered"))
        || series.len() > COLORS.len()
        || series.iter().any(|s| {
            s.kind != kind || s.grouping != first.grouping || s.categories != first.categories
        })
    {
        return Ok(None);
    }
    let count = series
        .iter()
        .flat_map(|s| s.values.last_key_value())
        .map(|(&i, _)| i)
        .chain(first.categories.last_key_value().map(|(&i, _)| i))
        .max()
        .map_or(0, |i| i.saturating_add(1));
    if !(1..=256).contains(&count) {
        return Ok(None);
    }
    let parse = |text: &String| text.parse::<f64>().ok().filter(|n| n.is_finite());
    let scale = series
        .iter()
        .flat_map(|s| s.values.values())
        .filter_map(parse)
        .map(f64::abs)
        .reduce(f64::max);
    let Some(scale) = scale else { return Ok(None) };
    let mut totals = vec![[0.; 2]; count];
    let extents: Vec<Vec<Option<[f64; 2]>>> = series
        .iter()
        .map(|s| {
            (0..count)
                .map(|i| {
                    s.values.get(&i).and_then(parse).map(|n| {
                        let value = n / scale.max(f64::MIN_POSITIVE);
                        if stacked {
                            let total = &mut totals[i][usize::from(value < 0.)];
                            let before = *total;
                            *total += value;
                            [before, *total]
                        } else {
                            [0., value]
                        }
                    })
                })
                .collect()
        })
        .collect();
    let lo = extents
        .iter()
        .flatten()
        .flatten()
        .flatten()
        .fold(0_f64, |a, &b| a.min(b));
    let hi = extents
        .iter()
        .flatten()
        .flatten()
        .flatten()
        .fold(0_f64, |a, &b| a.max(b));
    let mut svg = chart_background(title)?;
    let (left, top, w, h) = (
        if horizontal { 116. } else { 60. },
        45.,
        if horizontal { 492. } else { 548. },
        234.,
    );
    let domain = if hi > lo { hi - lo } else { 1. };
    let axis = |value| {
        let fraction = (value - lo) / domain;
        if horizontal {
            left + w * fraction
        } else {
            top + h * (1. - fraction)
        }
    };
    let zero = axis(0.);
    let slot = if horizontal { h } else { w } / count as f64;
    let group = slot * 0.72 / if stacked { 1. } else { series.len() as f64 };
    writeln!(
        svg,
        "<rect x=\"{left}\" y=\"{top}\" width=\"{w}\" height=\"{h}\" fill=\"none\" stroke=\"#CBD5E1\"/>"
    )?;
    if horizontal {
        writeln!(svg, "<path d=\"M {zero} {top} v {h}\" stroke=\"#64748B\"/>")?;
    } else {
        writeln!(
            svg,
            "<path d=\"M {left} {zero} h {w}\" stroke=\"#64748B\"/>"
        )?;
    }
    let ticks = if scale == 0. { 0..=0 } else { 0..=4 };
    for tick in ticks {
        let value = lo * (1. - f64::from(tick) / 4.) + hi * f64::from(tick) / 4.;
        let at = axis(value);
        let value = value * scale;
        let text = if value != 0. && !(0.01..1e5).contains(&value.abs()) {
            format!("{value:.1e}")
        } else {
            format!("{value:.2}")
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_owned()
        };
        if horizontal {
            writeln!(
                svg,
                "<text x=\"{at:.2}\" y=\"299\" text-anchor=\"middle\" font-size=\"11\">{text}</text>"
            )?;
        } else {
            writeln!(
                svg,
                "<text x=\"54\" y=\"{at:.2}\" text-anchor=\"end\" dominant-baseline=\"middle\" font-size=\"11\">{text}</text>"
            )?;
        }
    }
    let base = if horizontal { top } else { left };
    for (index, text) in &first.categories {
        if index % count.div_ceil(if horizontal { 12 } else { 8 }) != 0 {
            continue;
        }
        let at = base + (*index as f64 + 0.5) * slot;
        let label = svg_label(text, if horizontal { 15 } else { 10 });
        if horizontal {
            writeln!(
                svg,
                "<text x=\"108\" y=\"{at:.2}\" text-anchor=\"end\" dominant-baseline=\"middle\" font-size=\"12\">{label}</text>"
            )?;
        } else {
            writeln!(
                svg,
                "<text x=\"{at:.2}\" y=\"299\" text-anchor=\"middle\" font-size=\"12\">{label}</text>"
            )?;
        }
    }
    for (i, data) in extents.iter().enumerate() {
        let color = COLORS[i];
        legend(
            &mut svg,
            &series[i].name,
            color,
            24 + i % 4 * 151,
            318 + i / 4 * 19,
        )?;
        let mut previous = None;
        for (index, &value) in data.iter().enumerate() {
            let Some([lower, upper]) = value else {
                previous = None;
                continue;
            };
            let center = base + (index as f64 + 0.5) * slot;
            let at = axis(upper);
            if !bars {
                if let Some((x, y)) = previous {
                    if kind == "areaChart" {
                        writeln!(
                            svg,
                            "<path d=\"M {x:.2} {zero:.2} L {x:.2} {y:.2} L {center:.2} {at:.2} L {center:.2} {zero:.2} Z\" fill=\"{color}\" fill-opacity=\"0.28\"/>"
                        )?;
                    }
                    writeln!(
                        svg,
                        "<path d=\"M {x:.2} {y:.2} L {center:.2} {at:.2}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"2\"/>"
                    )?;
                }
                writeln!(
                    svg,
                    "<circle cx=\"{center:.2}\" cy=\"{at:.2}\" r=\"3\" fill=\"{color}\"/>"
                )?;
                previous = Some((center, at));
            } else {
                let band = if stacked {
                    center - group / 2.
                } else {
                    center + (i as f64 - series.len() as f64 / 2.) * group
                };
                let start = axis(lower);
                let (low, extent) = (at.min(start), (at - start).abs());
                let [x, y, w, h] = if horizontal {
                    [low, band, extent, group]
                } else {
                    [band, low, group, extent]
                };
                writeln!(
                    svg,
                    "<rect x=\"{x:.2}\" y=\"{y:.2}\" width=\"{w:.2}\" height=\"{h:.2}\" fill=\"{color}\"/>"
                )?;
            }
        }
    }
    Ok(Some(svg))
}

fn svg_label(text: &str, len: usize) -> String {
    escape(&text.chars().take(len).collect::<String>())
}

fn chart_background(title: &str) -> Result<String> {
    let mut svg = String::new();
    let name = if title.trim().is_empty() {
        "Chart"
    } else {
        title
    };
    writeln!(
        svg,
        "<title>{}</title><rect width=\"640\" height=\"360\" fill=\"white\"/>",
        svg_label(name, 160)
    )?;
    if !title.trim().is_empty() {
        writeln!(
            svg,
            "<text x=\"320\" y=\"28\" text-anchor=\"middle\" font-size=\"19\">{}</text>",
            svg_label(title, 60)
        )?;
    }
    Ok(svg)
}

fn legend(svg: &mut String, name: &str, color: &str, x: usize, y: usize) -> Result<()> {
    writeln!(
        svg,
        "<rect x=\"{x}\" y=\"{y}\" width=\"12\" height=\"12\" fill=\"{color}\"/><text x=\"{}\" y=\"{}\" font-size=\"12\">{}</text>",
        x + 17,
        y + 11,
        svg_label(name, 19)
    )?;
    Ok(())
}

fn finite(value: &str) -> Option<f64> {
    value.parse::<f64>().ok().filter(|n| n.is_finite())
}

fn pie(title: &str, series: &Series, doughnut: bool) -> Result<Option<String>> {
    use std::f64::consts::{FRAC_PI_2, PI, TAU};
    let data: Vec<_> = series
        .values
        .iter()
        .filter_map(|(&i, s)| {
            let value = finite(s)?;
            (value > 0.).then_some((i, value))
        })
        .collect();
    if data.is_empty()
        || data.len() > 24
        || series
            .values
            .values()
            .filter_map(|v| finite(v))
            .any(|v| v < 0.)
    {
        return Ok(None);
    }
    let max = data.iter().map(|&(_, value)| value).fold(0_f64, f64::max);
    let total = data.iter().map(|&(_, value)| value / max).sum::<f64>();
    let mut angle = -FRAC_PI_2;
    let mut svg = chart_background(title)?;
    let (cx, cy, r) = (182., 184., 120.);
    let point = |angle: f64| (cx + r * angle.cos(), cy + r * angle.sin());
    for (n, &(i, value)) in data.iter().enumerate() {
        let color = COLORS[n % COLORS.len()];
        let label = series
            .categories
            .get(&i)
            .cloned()
            .unwrap_or_else(|| i.saturating_add(1).to_string());
        let arc = value / max / total * TAU;
        if arc >= TAU - 1e-12 {
            writeln!(
                svg,
                "<circle cx=\"{cx}\" cy=\"{cy}\" r=\"{r}\" fill=\"{color}\"/>"
            )?;
        } else if arc > 1e-12 {
            let (x0, y0) = point(angle);
            let (x1, y1) = point(angle + arc);
            let long = u8::from(arc > PI);
            writeln!(
                svg,
                "<path d=\"M {cx} {cy} L {x0:.3} {y0:.3} A {r} {r} 0 {long} 1 {x1:.3} {y1:.3} Z\" fill=\"{color}\"><title>{}</title></path>",
                svg_label(&label, 160)
            )?;
        }
        angle += arc;
        legend(
            &mut svg,
            &label,
            color,
            332 + n / 12 * 148,
            58 + (n % 12) * 21,
        )?;
    }
    if doughnut {
        writeln!(
            svg,
            "<circle cx=\"{cx}\" cy=\"{cy}\" r=\"60\" fill=\"white\"/>"
        )?;
    }
    Ok(Some(svg))
}

fn scatter(title: &str, series: &[Series]) -> Result<Option<String>> {
    let rows: Vec<Vec<[f64; 2]>> = series
        .iter()
        .map(|series| {
            series
                .values
                .iter()
                .filter_map(|(i, y)| Some([finite(series.categories.get(i)?)?, finite(y)?]))
                .collect()
        })
        .collect();
    let count = rows.iter().map(Vec::len).sum::<usize>();
    if count == 0 || count > 2048 {
        return Ok(None);
    }
    let scale = [0, 1].map(|axis| {
        rows.iter()
            .flatten()
            .map(|p| p[axis].abs())
            .fold(1_f64, f64::max)
    });
    let bounds = [0, 1].map(|axis| {
        rows.iter()
            .flatten()
            .map(|p| p[axis] / scale[axis])
            .fold([f64::INFINITY, f64::NEG_INFINITY], |[low, high], n| {
                [low.min(n), high.max(n)]
            })
    });
    let norm = |n: f64, i: usize| {
        let [low, high] = bounds[i];
        if high == low {
            0.5
        } else {
            ((n / scale[i] - low) / (high - low)).clamp(0., 1.)
        }
    };
    let mut svg = chart_background(title)?;
    svg.push_str(
        "<rect x=\"72\" y=\"50\" width=\"520\" height=\"226\" fill=\"none\" stroke=\"#CBD5E1\"/>",
    );
    for tick in 0..=4 {
        let fraction = f64::from(tick) / 4.;
        let (x, y) = (72. + 520. * fraction, 276. - 226. * fraction);
        let axis_tick = |i: usize| {
            let [low, high] = bounds[i];
            let value = (low * (1. - fraction) + high * fraction) * scale[i];
            if value != 0. && !(0.01..1e5).contains(&value.abs()) {
                format!("{value:.1e}")
            } else {
                format!("{value:.2}")
            }
        };
        writeln!(
            svg,
            "<text x=\"{x:.2}\" y=\"296\" text-anchor=\"middle\" font-size=\"11\">{}</text><text x=\"65\" y=\"{y:.2}\" text-anchor=\"end\" dominant-baseline=\"middle\" font-size=\"11\">{}</text>",
            axis_tick(0),
            axis_tick(1)
        )?;
    }
    for (i, points) in rows.iter().enumerate() {
        let color = COLORS[i];
        legend(
            &mut svg,
            &series[i].name,
            color,
            24 + i % 4 * 151,
            318 + i / 4 * 19,
        )?;
        for &[x, y] in points {
            let (cx, cy) = (72. + 520. * norm(x, 0), 276. - 226. * norm(y, 1));
            writeln!(
                svg,
                "<circle cx=\"{cx:.2}\" cy=\"{cy:.2}\" r=\"3\" fill=\"{color}\"><title>{x}, {y}</title></circle>"
            )?;
        }
    }
    Ok(Some(svg))
}
