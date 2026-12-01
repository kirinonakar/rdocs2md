use crate::{
    flow::{Flow, Rules, style_props},
    formatting,
    model::*,
    office::{charts as office_charts, part_relationships, slides},
    package::*,
};
use std::collections::{HashMap, HashSet};
mod charts;
use charts::{ChartSources, WorksheetTracks};

pub(crate) const INDEXED_COLORS: [&str; 56] = [
    "#000000", "#FFFFFF", "#FF0000", "#00FF00", "#0000FF", "#FFFF00", "#FF00FF", "#00FFFF",
    "#800000", "#008000", "#000080", "#808000", "#800080", "#008080", "#C0C0C0", "#808080",
    "#9999FF", "#993366", "#FFFFCC", "#CCFFFF", "#660066", "#FF8080", "#0066CC", "#CCCCFF",
    "#000080", "#FF00FF", "#FFFF00", "#00FFFF", "#800080", "#800000", "#008080", "#0000FF",
    "#00CCFF", "#CCFFFF", "#CCFFCC", "#FFFF99", "#99CCFF", "#FF99CC", "#CC99FF", "#FFCC99",
    "#3366FF", "#33CCCC", "#99CC00", "#FFCC00", "#FF9900", "#FF6600", "#666699", "#969696",
    "#003366", "#339966", "#003300", "#333300", "#993300", "#993366", "#333399", "#333333",
];

pub(crate) fn indexed_color(index: usize) -> Option<&'static str> {
    INDEXED_COLORS
        .get(if index < 8 { index } else { index - 8 })
        .copied()
}

pub(crate) fn record_hidden_axis(sec: &mut Section, key: &str, axis: &SectionRange) {
    if !axis.0.is_empty() {
        let ranges: Vec<_> = axis
            .0
            .iter()
            .map(|&(a, b)| {
                if a == b {
                    a.to_string()
                } else {
                    format!("{a}-{b}")
                }
            })
            .collect();
        sec.properties.insert(key.into(), ranges.join(","));
    }
}

pub(crate) fn hide_cell_axis(cell: &mut Cell, key: &str) {
    cell.properties.insert(key.into(), "true".into());
    cell.properties.insert("hidden".into(), "true".into());
}

pub(crate) fn ods_axis_hidden(axis: N, sheet: N) -> bool {
    matches!(attr(axis, "visibility"), Some("collapse" | "filter"))
        || axis
            .ancestors()
            .skip(1)
            .take_while(|&n| n != sheet)
            .any(|n| {
                matches!(tag(n), "table-column-group" | "table-row-group")
                    && matches!(attr(n, "display"), Some("false" | "0"))
            })
}

pub(super) fn address_label(r: usize, mut c: usize) -> String {
    let mut letters = Vec::new();
    loop {
        letters.push(char::from(b'A' + (c % 26) as u8));
        if c < 26 {
            break;
        }
        c = c / 26 - 1;
    }
    let column: String = letters.into_iter().rev().collect();
    format!("{column}{}", r + 1)
}
pub fn address(s: &str) -> Result<(usize, usize)> {
    let cut = s
        .find(|c: char| c.is_ascii_digit())
        .ok_or("invalid cell address")?;
    let mut col = 0usize;
    for c in s[..cut].bytes() {
        if !c.is_ascii_uppercase() {
            return Err("invalid cell column".into());
        }
        col = col
            .checked_mul(26)
            .and_then(|n| n.checked_add((c - b'A' + 1) as usize))
            .ok_or("invalid column")?;
    }
    let row = s[cut..].parse::<usize>()?;
    if !(1..=16384).contains(&col) || !(1..=1048576).contains(&row) {
        return Err("cell address out of range".into());
    }
    Ok((row - 1, col - 1))
}
pub struct Grid {
    covered: HashSet<(usize, usize)>,
    rows: Vec<Vec<Cell>>,
    start: usize,
    last: Option<usize>,
    cells: usize,
    pub hidden_rows: SectionRange,
    pub hidden_columns: SectionRange,
}
impl Grid {
    pub fn new() -> Self {
        Self {
            covered: HashSet::new(),
            rows: vec![],
            start: 0,
            last: None,
            cells: 0,
            hidden_rows: SectionRange::default(),
            hidden_columns: SectionRange::default(),
        }
    }
    pub fn add(&mut self, r: usize, c: usize, mut v: Cell, sec: &mut Section) -> Result<()> {
        if self.last.is_some_and(|prev| r > prev + 1) {
            self.flush(sec)
        }
        if self.rows.is_empty() {
            self.start = r
        }
        if r < self.start || c >= 16384 {
            return Err("invalid worksheet coordinates".into());
        }
        let idx = r - self.start;
        if idx >= CELL_LIMIT {
            return Err("row limit exceeded".into());
        }
        if self.rows.len() <= idx {
            self.rows.resize_with(idx + 1, Vec::new)
        }
        let row = &mut self.rows[idx];
        if row.len() <= c {
            self.cells += c + 1 - row.len();
            if self.cells > CELL_LIMIT {
                return Err("spreadsheet expansion limit exceeded".into());
            }
            row.resize_with(c + 1, Cell::default)
        }
        v.properties
            .entry("address".into())
            .or_insert_with(|| address_label(r, c));
        if self.hidden_rows.contains(r + 1) {
            hide_cell_axis(&mut v, "hidden_row");
        }
        if self.hidden_columns.contains(c + 1) {
            hide_cell_axis(&mut v, "hidden_column");
        }
        row[c] = v;
        self.last = Some(r);
        Ok(())
    }
    pub fn flush(&mut self, sec: &mut Section) {
        if !self.rows.is_empty() {
            if !self.covered.is_empty() {
                for (i, row) in self.rows.iter_mut().enumerate() {
                    let mut col = 0;
                    row.retain(|_| {
                        let keep = !self.covered.contains(&(self.start + i, col));
                        col += 1;
                        keep
                    })
                }
            }
            sec.blocks.push(Block::Table {
                rows: std::mem::take(&mut self.rows),
            })
        }
        self.last = None;
    }
}

#[derive(Default)]
struct XlsxStyle {
    number_format: String,
    cell: Properties,
    font: Style,
}

fn xlsx_rgb(value: &str) -> Option<String> {
    let rgb = if value.len() == 8 {
        value.get(2..)?
    } else {
        value
    };
    (rgb.len() == 6).then(|| formatting::color(rgb)).flatten()
}

fn tint(color: String, factor: f64) -> Option<String> {
    let hex = color.strip_prefix('#')?;
    let rgb = [0, 2, 4].map(|i| {
        u8::from_str_radix(hex.get(i..i + 2).unwrap_or_default(), 16).map(|n| f64::from(n) / 255.)
    });
    let [r, g, b] = rgb;
    let [r, g, b] = [r.ok()?, g.ok()?, b.ok()?];
    let (min, max) = (r.min(g).min(b), r.max(g).max(b));
    let light = (min + max) / 2.;
    let next = if factor < 0. {
        light * (1. + factor)
    } else {
        light + (1. - light) * factor
    };
    let span = light.min(1. - light);
    let scale = if span > 0. {
        next.min(1. - next) / span
    } else {
        0.
    };
    let [r, g, b] = [r, g, b].map(|n| ((next + (n - light) * scale) * 255.).round() as u8);
    Some(format!("#{r:02X}{g:02X}{b:02X}"))
}

fn xlsx_styles(root: N, theme: &slides::Palette) -> Vec<XlsxStyle> {
    let entries = |group, name| {
        child(root, group)
            .into_iter()
            .flat_map(move |n| n.children().filter(move |c| tag(*c) == name))
    };
    let indexed: Vec<_> = desc(root, "indexedColors")
        .next()
        .into_iter()
        .flat_map(|n| n.children().filter(|n| tag(*n) == "rgbColor"))
        .map(|n| attr(n, "rgb").and_then(xlsx_rgb))
        .collect();
    let color = |n: N| {
        let index = |key| attr(n, key).and_then(|n| n.parse::<usize>().ok());
        let base = attr(n, "rgb")
            .and_then(xlsx_rgb)
            .or_else(|| {
                let index = index("indexed")?;
                if index >= 64 {
                    return None;
                }
                indexed
                    .get(index)
                    .cloned()
                    .flatten()
                    .or_else(|| indexed_color(index).map(str::to_owned))
            })
            .or_else(|| {
                let key = [
                    "lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4",
                    "accent5", "accent6", "hlink", "folHlink",
                ]
                .get(index("theme")?)?;
                theme.get(*key).cloned()
            })?;
        if let Some(amount) =
            formatting::units(attr(n, "tint"), 1.).filter(|&n| (-1. ..=1.).contains(&n) && n != 0.)
        {
            tint(base, amount)
        } else {
            Some(base)
        }
    };
    let borders: Vec<_> = entries("borders", "border")
        .map(|node| {
            let mut props = Properties::new();
            for (side, key) in formatting::SIDES.into_iter().zip(formatting::BORDERS) {
                let Some(edge) = child(node, side) else {
                    continue;
                };
                let (width, style) = match attr(edge, "style") {
                    Some("double") => ("3px", "double"),
                    Some("medium") => ("2px", "solid"),
                    Some("thick") => ("3px", "solid"),
                    Some(
                        "mediumDashed" | "mediumDashDot" | "mediumDashDotDot" | "slantDashDot",
                    ) => ("2px", "dashed"),
                    Some("dashed" | "dashDot" | "dashDotDot") => ("1px", "dashed"),
                    Some("dotted" | "hair") => ("1px", "dotted"),
                    Some("thin") => ("1px", "solid"),
                    _ => continue,
                };
                let shade = child(edge, "color").and_then(color);
                props.insert(
                    key.into(),
                    formatting::border(style, width, shade.as_deref()),
                );
            }
            props
        })
        .collect();
    let fills: Vec<_> = entries("fills", "fill")
        .map(|n| {
            child(n, "patternFill")
                .filter(|p| attr(*p, "patternType") == Some("solid"))
                .and_then(|p| child(p, "fgColor"))
                .and_then(color)
        })
        .collect();
    let fonts: Vec<_> = entries("fonts", "font")
        .map(|n| {
            let mut font = Style::default();
            style_props(n, &mut font);
            font.font = child(n, "name")
                .and_then(|n| attr(n, "val"))
                .map(str::to_owned);
            font.size = formatting::units(child(n, "sz").and_then(|n| attr(n, "val")), 1.)
                .map(|n| format!("{n}pt"));
            font.color = child(n, "color").and_then(color);
            font
        })
        .collect();
    entries("cellXfs", "xf")
        .map(|node| {
            let index = |key| attr(node, key).and_then(|v| v.parse::<usize>().ok());
            let mut style = XlsxStyle {
                number_format: attr(node, "numFmtId").unwrap_or("0").into(),
                cell: index("borderId")
                    .and_then(|i| borders.get(i))
                    .cloned()
                    .unwrap_or_default(),
                font: index("fontId")
                    .and_then(|i| fonts.get(i))
                    .cloned()
                    .unwrap_or_default(),
            };
            if let Some(shade) = index("fillId")
                .and_then(|i| fills.get(i))
                .and_then(Option::as_ref)
            {
                style.cell.insert("background-color".into(), shade.clone());
            }
            if let Some(align) = child(node, "alignment") {
                for (source, key) in [("horizontal", "text-align"), ("vertical", "vertical-align")]
                {
                    if let Some(v) = attr(align, source) {
                        formatting::box_property(&mut style.cell, key, v);
                    }
                }
                if matches!(attr(align, "wrapText"), Some("1" | "true")) {
                    style.cell.insert("white-space".into(), "pre-wrap".into());
                }
            }
            style
        })
        .collect()
}

pub fn xlsx(
    pkg: &mut Package,
    mut doc: Document,
    root: N,
    rels: &HashMap<String, String>,
    types: &HashMap<String, String>,
    range: Option<&SectionRange>,
    preserve_layout: bool,
) -> Result<Document> {
    if tag(root) != "workbook" {
        return Err("invalid Excel workbook".into());
    }
    let mut shared = Vec::new();
    if let Some(path) = types.get("sharedStrings") {
        let s = pkg.text(path)?;
        let x = xml(&s)?;
        for si in desc(x.root(), "si") {
            shared.push(
                desc(si, "t")
                    .filter(|t| !t.ancestors().any(|n| tag(n) == "rPh"))
                    .map(all_text)
                    .collect::<String>(),
            )
        }
    }
    let mut fmts = HashMap::new();
    let mut xf = Vec::new();
    if let Some(path) = types.get("styles") {
        let s = pkg.text(path)?;
        let x = xml(&s)?;
        for n in desc(x.root(), "numFmt") {
            if let (Some(k), Some(v)) = (attr(n, "numFmtId"), attr(n, "formatCode")) {
                fmts.insert(k.to_string(), v.to_string());
            }
        }
        if let Some(root) = x.root().first_element_child() {
            let theme = slides::palette(pkg, types.get("theme")).unwrap_or_default();
            xf = xlsx_styles(root, &theme);
        }
    }
    let mut text_budget = 0usize;
    let epoch1904 = child(root, "workbookPr")
        .is_some_and(|n| matches!(attr(n, "date1904"), Some("1" | "true")));
    let sheets: Vec<_> = desc(root, "sheet").collect();
    let mut chart_sources = ChartSources::new(&sheets, rels, &shared, &xf, epoch1904);
    let mut chart_budget = (0, 0);
    for i in section_indices(range, sheets.len())? {
        let sheet = sheets[i];
        let path = attr(sheet, "id")
            .and_then(|id| rels.get(id))
            .ok_or("missing sheet relationship")?;
        let s = pkg.text(path)?;
        let x = xml(&s)?;
        let mut sec = Section::new("sheet", path).indexed(i);
        sec.title = attr(sheet, "name").unwrap_or("").into();
        if let Some(state) = attr(sheet, "state") {
            sec.properties.insert("state".into(), state.into());
            if matches!(state, "hidden" | "veryHidden") {
                sec.properties.insert("hidden".into(), "true".into());
            }
        }
        let parts = part_relationships(pkg, path)?;
        let mut links = HashMap::new();
        for link in desc(x.root(), "hyperlink") {
            if let Some(pos) = attr(link, "ref") {
                let to = attr(link, "id")
                    .and_then(|id| parts.ids.get(id))
                    .cloned()
                    .or_else(|| attr(link, "location").map(|v| format!("#{v}")));
                if let Some(to) = to {
                    links.insert(pos, to);
                }
            }
        }
        let mut merges = HashMap::new();
        let mut grid = Grid::new();
        let mut hidden_columns = Vec::new();
        for col in
            desc(x.root(), "col").filter(|n| matches!(attr(*n, "hidden"), Some("1" | "true")))
        {
            let start = attr(col, "min")
                .ok_or("hidden column range start missing")?
                .parse::<usize>()?;
            let end = attr(col, "max")
                .ok_or("hidden column range end missing")?
                .parse::<usize>()?;
            if start == 0 || start > end || end > 16384 {
                return Err("hidden column range out of bounds".into());
            }
            hidden_columns.push((start, end));
        }
        grid.hidden_columns = SectionRange::from_spans(hidden_columns);
        record_hidden_axis(&mut sec, "hidden_columns", &grid.hidden_columns);
        let mut merge_area = 0usize;
        for m in desc(x.root(), "mergeCell") {
            if let Some((a, b)) = attr(m, "ref").and_then(|s| s.split_once(':')) {
                let (ra, ca) = address(a)?;
                let (rb, cb) = address(b)?;
                if rb >= ra && cb >= ca {
                    merge_area =
                        merge_area.saturating_add((rb - ra + 1).saturating_mul(cb - ca + 1));
                    if merge_area > CELL_LIMIT {
                        return Err("worksheet merged area exceeds limit".into());
                    }
                    for r in ra..=rb {
                        for c in ca..=cb {
                            if (r, c) != (ra, ca) {
                                grid.covered.insert((r, c));
                            }
                        }
                    }
                    merges.insert((ra, ca), (rb - ra + 1, cb - ca + 1));
                }
            }
        }
        let mut next_row = 0;
        let mut hidden_rows = Vec::new();
        for row in desc(x.root(), "row") {
            let r = match attr(row, "r") {
                Some(n) => n.parse::<usize>()?.checked_sub(1).ok_or("invalid row")?,
                None => next_row,
            };
            if r >= 1048576 {
                return Err("row out of bounds".into());
            }
            next_row = r + 1;
            let hidden = matches!(attr(row, "hidden"), Some("1" | "true"));
            if hidden {
                hidden_rows.push((r + 1, r + 1));
            }
            let mut next_col = 0;
            for n in row.children().filter(|n| tag(*n) == "c") {
                let pos = attr(n, "r")
                    .map(address)
                    .transpose()?
                    .unwrap_or((r, next_col));
                next_col = pos.1 + 1;
                let raw = child(n, "v").and_then(|v| v.text()).unwrap_or("");
                let typ = attr(n, "t").unwrap_or("n");
                let text = match typ {
                    "s" => shared
                        .get(raw.parse::<usize>()?)
                        .ok_or("shared string out of bounds")?
                        .as_str(),
                    "b" if raw == "1" => "TRUE",
                    "b" if raw == "0" => "FALSE",
                    _ => raw,
                };
                text_budget = text_budget.saturating_add(text.len());
                if text_budget > PART_LIMIT {
                    return Err("spreadsheet text limit exceeded".into());
                }
                let mut c = Cell::text(if typ == "inlineStr" {
                    desc(n, "t").map(all_text).collect::<String>()
                } else {
                    text.into()
                });
                if let Some(f) = child(n, "f") {
                    c.properties.insert("formula".into(), all_text(f));
                    c.properties.insert("cached_value".into(), raw.into());
                }
                if let Some(a) = attr(n, "r") {
                    c.properties.insert("address".into(), a.into());
                    if let Some(l) = links.get(a) {
                        for run in &mut c.runs {
                            run.link = Some(l.clone())
                        }
                    }
                }
                if hidden {
                    hide_cell_axis(&mut c, "hidden_row");
                }
                if let Some(style) = attr(n, "s")
                    .and_then(|v| v.parse::<usize>().ok())
                    .and_then(|i| xf.get(i))
                {
                    let id = &style.number_format;
                    if typ == "n"
                        && let (Ok(num), Ok(format)) = (raw.parse::<f64>(), id.parse::<u16>())
                        && let Some(value) = display_number(num, format, epoch1904)
                    {
                        c.runs[0].text = value;
                        c.properties.insert("raw_value".into(), raw.into());
                    }
                    c.properties.extend(style.cell.clone());
                    c.runs[0].style = style.font.clone();
                    c.properties
                        .insert("number_format".into(), fmts.get(id).unwrap_or(id).clone());
                } else if let Some(style) = xf.first() {
                    c.properties.extend(style.cell.clone());
                    c.runs[0].style = style.font.clone();
                }
                if let Some((h, w)) = merges.get(&pos) {
                    if *h > 1 {
                        c.rowspan = Some(*h)
                    }
                    if *w > 1 {
                        c.colspan = Some(*w)
                    }
                }
                grid.add(pos.0, pos.1, c, &mut sec)?;
            }
        }
        grid.flush(&mut sec);
        let mut drawings = Vec::new();
        let mut tracks = None;
        for path in
            desc(x.root(), "drawing").filter_map(|n| parts.object(attr(n, "id")?, "drawing"))
        {
            crate::limits::check_request()?;
            let parsed = xlsx_drawings(
                pkg,
                path,
                &mut drawings,
                &mut text_budget,
                |pkg, anchor, frame, chart_path| {
                    let chart = office_charts::read_with_sources(
                        pkg,
                        chart_path,
                        preserve_layout,
                        &mut chart_budget,
                        |pkg, reference, numeric| {
                            chart_sources.points(
                                pkg,
                                (&sec.title, x.root_element()),
                                reference,
                                numeric,
                            )
                        },
                    );
                    let chart = match chart {
                        Ok(Some(chart)) => chart,
                        Ok(None) => return Ok(None),
                        Err(_) => {
                            crate::limits::check_request()?;
                            doc.warn("Some worksheet chart data could not be read.");
                            return Ok(None);
                        }
                    };
                    let [width, height] = tracks
                        .get_or_insert_with(|| WorksheetTracks::read(x.root_element()))
                        .chart_size(anchor, frame);
                    let mut properties = worksheet_anchor(anchor);
                    properties.insert("source".into(), chart_path.into());
                    properties.insert("width-pt".into(), width.to_string());
                    properties.insert("height-pt".into(), height.to_string());
                    Ok(Some(Block::Chart {
                        properties,
                        blocks: chart.blocks,
                        graphic: chart.graphic.map(ChartGraphic),
                    }))
                },
            );
            if parsed.is_err() {
                crate::limits::check_request()?;
                doc.warn("Some worksheet drawings could not be read.");
            }
        }
        if !drawings.is_empty() {
            anchor_drawings(&mut sec, drawings);
        }
        record_hidden_axis(
            &mut sec,
            "hidden_rows",
            &SectionRange::from_spans(hidden_rows),
        );
        doc.sections.push(sec);
    }
    Ok(doc)
}

fn worksheet_anchor(anchor: N) -> Properties {
    let mut props = Properties::new();
    if let Some(from) = child(anchor, "from") {
        let indices = || {
            let row = child(from, "row")?.text()?.parse::<usize>().ok()?;
            let col = child(from, "col")?.text()?.parse::<usize>().ok()?;
            (row < 1048576 && col < 16384).then_some((row, col))
        };
        if let Some((row, col)) = indices() {
            props.insert("address".into(), address_label(row, col));
        }
        for (element, key) in [("colOff", "anchor-x-pt"), ("rowOff", "anchor-y-pt")] {
            if let Some(pt) = formatting::units(child(from, element).and_then(|n| n.text()), 12700.)
                .filter(|v| v.abs() <= 10000.)
            {
                props.insert(key.into(), pt.to_string());
            }
        }
    }
    props
}

fn xlsx_drawings(
    pkg: &mut Package,
    path: &str,
    drawings: &mut Vec<Block>,
    text_budget: &mut usize,
    mut read_chart: impl FnMut(&mut Package, N, N, &str) -> Result<Option<Block>>,
) -> Result<()> {
    let s = pkg.text(path)?;
    let x = xml(&s)?;
    let parts = part_relationships(pkg, path)?;
    let rules = Rules::default();
    let flow = Flow {
        kind: "xlsx",
        base: path,
        rules: &rules,
    };
    for anchor in x
        .root_element()
        .children()
        .filter(|&n| matches!(tag(n), "oneCellAnchor" | "twoCellAnchor" | "absoluteAnchor"))
    {
        crate::limits::check_request()?;
        for pic in anchor
            .descendants()
            .filter(|n| matches!(tag(*n), "pic" | "graphicFrame"))
        {
            crate::limits::check_request()?;
            if drawings.len() >= CELL_LIMIT {
                return Err("worksheet drawing expansion limit exceeded".into());
            }
            if tag(pic) == "graphicFrame" {
                if let Some(path) = child(pic, "graphic")
                    .and_then(|n| child(n, "graphicData"))
                    .and_then(|n| child(n, "chart"))
                    .and_then(|n| parts.object(attr(n, "id")?, "chart"))
                    && let Some(chart) = read_chart(pkg, anchor, pic, path)?
                {
                    drawings.push(chart);
                }
                continue;
            }
            let Some(blip) = child(pic, "blipFill").and_then(|n| child(n, "blip")) else {
                continue;
            };
            let Some(image) = attr(blip, "embed").and_then(|id| parts.object(id, "image")) else {
                continue;
            };
            let label = child(pic, "nvPicPr")
                .and_then(|n| child(n, "cNvPr"))
                .and_then(|n| {
                    attr(n, "descr")
                        .filter(|n| !n.trim().is_empty())
                        .or_else(|| attr(n, "name"))
                })
                .unwrap_or("Picture");
            *text_budget = text_budget.saturating_add(label.len() + image.len());
            if *text_budget > PART_LIMIT {
                return Err("worksheet drawing expansion limit exceeded".into());
            }
            let mut props = worksheet_anchor(anchor);
            props.insert("role".into(), "worksheet-picture".into());
            drawings.push(Block::Paragraph {
                heading: 0,
                list: None,
                properties: props,
                runs: vec![Run {
                    text: label.into(),
                    image: Some(image.into()),
                    image_geometry: flow.image_geometry(blip),
                    ..Run::default()
                }],
            });
        }
    }
    Ok(())
}

fn anchor_drawings(sec: &mut Section, drawings: Vec<Block>) {
    let mut anchored: HashMap<String, Vec<usize>> = HashMap::new();
    let mut drawings: Vec<_> = drawings.into_iter().map(Some).collect();
    for (i, drawing) in drawings.iter().enumerate() {
        if let Some(Block::Paragraph { properties, .. } | Block::Chart { properties, .. }) = drawing
            && let Some(address) = properties.get("address")
        {
            anchored.entry(address.clone()).or_default().push(i);
        }
    }
    for block in &mut sec.blocks {
        if let Block::Table { rows } = block {
            for cell in rows.iter_mut().flatten() {
                if let Some(indices) = cell
                    .properties
                    .get("address")
                    .and_then(|a| anchored.remove(a))
                {
                    cell.blocks
                        .extend(indices.into_iter().filter_map(|i| drawings[i].take()));
                }
            }
        }
    }
    sec.blocks.extend(drawings.into_iter().flatten());
}

pub(crate) fn display_number(value: f64, fmt: u16, epoch1904: bool) -> Option<String> {
    if !value.is_finite() {
        return None;
    }
    match fmt {
        9 => return Some(format!("{:.0}%", value * 100.)),
        10 => return Some(format!("{:.2}%", value * 100.)),
        14..=22 | 45..=47 => {}
        _ => return None,
    }
    if !(0.0..=2958465.).contains(&value) {
        return None;
    }
    let serial = value.floor() as i64;
    // Convert Excel's date epoch, including the historical 1900 leap-day sentinel.
    let date = if !epoch1904 && serial == 60 {
        "1900-02-29".into()
    } else {
        let days = if epoch1904 {
            serial - 24107
        } else {
            serial - 25569 + i64::from(serial < 60)
        };
        let z = days + 719468;
        let era = z.div_euclid(146097);
        let day = z - era * 146097;
        let y = (day - day / 1460 + day / 36524 - day / 146096) / 365;
        let doy = day - (365 * y + y / 4 - y / 100);
        let m = (5 * doy + 2) / 153;
        let d = doy - (153 * m + 2) / 5 + 1;
        let month = if m < 10 { m + 3 } else { m - 9 };
        let year = y + era * 400 + i64::from(month <= 2);
        format!("{year:04}-{month:02}-{d:02}")
    };
    let seconds = (value.fract() * 86400.).round() as u32 % 86400;
    let time = format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    );
    Some(match fmt {
        14..=17 => date,
        22 => format!("{date} {time}"),
        46 => format!(
            "{:02}:{:02}:{:02}",
            (value * 24.).floor() as u64,
            seconds / 60 % 60,
            seconds % 60
        ),
        _ => time,
    })
}
