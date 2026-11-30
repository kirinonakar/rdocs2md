use super::{XlsxStyle, address, display_number};
use crate::{formatting, model::*, office::charts::Points, package::*};
use std::collections::{BTreeMap, HashMap, hash_map::Entry};

type Position = (usize, usize);
type ChartCells = HashMap<Position, ChartCell>;

struct ChartCell {
    value: String,
    displayed: Option<String>,
    numeric: bool,
}

pub(super) struct ChartSources<'a> {
    paths: HashMap<String, &'a String>,
    shared: &'a [String],
    styles: &'a [XlsxStyle],
    epoch1904: bool,
    sheets: HashMap<String, ChartCells>,
    budget: (usize, usize),
}

impl<'a> ChartSources<'a> {
    pub fn new(
        sheets: &[N],
        rels: &'a HashMap<String, String>,
        shared: &'a [String],
        styles: &'a [XlsxStyle],
        epoch1904: bool,
    ) -> Self {
        let paths = sheets
            .iter()
            .filter_map(|&sheet| {
                Some((
                    attr(sheet, "name")?.to_lowercase(),
                    rels.get(attr(sheet, "id")?)?,
                ))
            })
            .collect();
        Self {
            paths,
            shared,
            styles,
            epoch1904,
            sheets: HashMap::new(),
            budget: (0, 0),
        }
    }

    pub fn points(
        &mut self,
        pkg: &mut Package,
        current: (&str, N),
        reference: &str,
        numeric: bool,
    ) -> Result<Points> {
        let reference = reference.trim().trim_start_matches('=');
        let (sheet, range) = reference.rsplit_once('!').unwrap_or((current.0, reference));
        let sheet = sheet
            .strip_prefix('\'')
            .and_then(|s| s.strip_suffix('\''))
            .map_or_else(
                || sheet.to_lowercase(),
                |s| s.replace("''", "'").to_lowercase(),
            );
        let (first, last) = range.split_once(':').unwrap_or((range, range));
        let position = |s: &str| address(&s.replace('$', "").to_ascii_uppercase());
        let (Ok((r0, c0)), Ok((r1, c1))) = (position(first), position(last)) else {
            return Ok(Points::new());
        };
        if r0 > r1 || c0 > c1 || r0 != r1 && c0 != c1 || (r1 - r0).max(c1 - c0) >= CELL_LIMIT {
            return Ok(Points::new());
        }
        let Some(path) = self.paths.get(&sheet) else {
            return Ok(Points::new());
        };
        let cells = match self.sheets.entry(sheet) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let mut usage = self.budget;
                let load =
                    |root| chart_cells(root, self.shared, self.styles, self.epoch1904, &mut usage);
                let mut load = load;
                let cells = if entry.key() == &current.0.to_lowercase() {
                    load(current.1)?
                } else {
                    let text = pkg.text(path)?;
                    load(xml(&text)?.root_element())?
                };
                self.budget = usage;
                entry.insert(cells)
            }
        };
        let mut data = Points::new();
        for (index, position) in (r0..=r1)
            .flat_map(|r| (c0..=c1).map(move |c| (r, c)))
            .enumerate()
        {
            if let Some(cell) = cells.get(&position)
                && (!numeric || cell.numeric)
            {
                data.insert(
                    index,
                    if numeric {
                        &cell.value
                    } else {
                        cell.displayed.as_ref().unwrap_or(&cell.value)
                    }
                    .clone(),
                );
            }
        }
        Ok(data)
    }
}

fn chart_cells(
    root: N,
    shared: &[String],
    styles: &[XlsxStyle],
    epoch1904: bool,
    usage: &mut (usize, usize),
) -> Result<ChartCells> {
    let mut cells = HashMap::new();
    let mut next_row = 0;
    for row in child(root, "sheetData")
        .into_iter()
        .flat_map(|n| n.children().filter(|n| tag(*n) == "row"))
    {
        crate::limits::check_request()?;
        let index = attr(row, "r")
            .and_then(|n| n.parse::<usize>().ok())
            .and_then(|n| n.checked_sub(1))
            .unwrap_or(next_row);
        next_row = index.saturating_add(1);
        let mut next_col = 0;
        for cell in row.children().filter(|n| tag(*n) == "c") {
            let pos = attr(cell, "r")
                .and_then(|a| address(a).ok())
                .unwrap_or((index, next_col));
            next_col = pos.1 + 1;
            let raw = child(cell, "v").and_then(|v| v.text()).unwrap_or("");
            let typ = attr(cell, "t").unwrap_or("n");
            let value = match typ {
                "s" => raw
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| shared.get(i))
                    .cloned()
                    .unwrap_or_default(),
                "inlineStr" => child(cell, "is")
                    .into_iter()
                    .flat_map(|n| desc(n, "t"))
                    .map(all_text)
                    .collect(),
                "b" => match raw {
                    "0" => "FALSE",
                    "1" => "TRUE",
                    _ => raw,
                }
                .into(),
                _ => raw.into(),
            };
            if value.is_empty() {
                continue;
            }
            let displayed = if typ == "n" {
                let format = attr(cell, "s")
                    .and_then(|s| s.parse::<usize>().ok())
                    .and_then(|i| styles.get(i))
                    .and_then(|style| style.number_format.parse::<u16>().ok());
                format
                    .zip(raw.parse::<f64>().ok())
                    .and_then(|(id, n)| display_number(n, id, epoch1904))
            } else {
                None
            };
            usage.0 += 1;
            usage.1 += value.len() + displayed.as_ref().map_or(0, String::len);
            if usage.0 > CELL_LIMIT || usage.1 > PART_LIMIT {
                return Err("worksheet chart reference data exceeds limit".into());
            }
            let numeric = typ == "n" && raw.parse::<f64>().is_ok_and(f64::is_finite);
            cells.insert(
                pos,
                ChartCell {
                    value,
                    displayed,
                    numeric,
                },
            );
        }
    }
    Ok(cells)
}

fn marker(n: N, axis: &str, max: usize) -> Option<(usize, f64)> {
    let index = child(n, axis)?.text()?.parse::<usize>().ok()?;
    let offset = formatting::units(
        child(n, &format!("{axis}Off")).and_then(|n| n.text()),
        12700.,
    )
    .filter(|v| v.abs() <= 10000.)
    .unwrap_or_default();
    (index < max).then_some((index, offset))
}

pub(super) struct WorksheetTracks {
    default: [f64; 2],
    columns: BTreeMap<usize, f64>,
    rows: BTreeMap<usize, f64>,
}

impl WorksheetTracks {
    pub fn read(root: N) -> Self {
        let formats = child(root, "sheetFormatPr");
        let read =
            |n, name| formatting::units(attr(n, name), 1.).filter(|n| (0. ..=1000.).contains(n));
        let points = |width: f64| (width * 7.).round() * 0.75;
        let default = [
            formats
                .and_then(|n| read(n, "defaultColWidth"))
                .map(points)
                .unwrap_or(48.),
            formats
                .and_then(|n| read(n, "defaultRowHeight"))
                .unwrap_or(15.),
        ];
        // Later column records override earlier ones without expanding a range more than once.
        let mut columns = BTreeMap::new();
        let mut remaining: std::collections::BTreeSet<_> = (0..16384).collect();
        let cols: Vec<_> = child(root, "cols")
            .into_iter()
            .flat_map(|n| n.children().filter(|n| tag(*n) == "col"))
            .collect();
        for col in cols.into_iter().rev() {
            let index = |key| attr(col, key)?.parse::<usize>().ok()?.checked_sub(1);
            let (Some(first), Some(last)) = (index("min"), index("max")) else {
                continue;
            };
            if first > last {
                continue;
            }
            let size = if matches!(attr(col, "hidden"), Some("1" | "true")) {
                0.
            } else if let Some(width) = read(col, "width") {
                points(width)
            } else {
                continue;
            };
            let indices: Vec<_> = remaining.range(first..=last).copied().collect();
            for index in indices {
                remaining.remove(&index);
                columns.insert(index, size);
            }
            if remaining.is_empty() {
                break;
            }
        }
        let mut rows = BTreeMap::new();
        let mut next = 0;
        for row in child(root, "sheetData")
            .into_iter()
            .flat_map(|n| n.children().filter(|n| tag(*n) == "row"))
        {
            let index = attr(row, "r")
                .and_then(|s| s.parse::<usize>().ok())
                .and_then(|n| n.checked_sub(1))
                .unwrap_or(next);
            next = index.saturating_add(1);
            let size = if matches!(attr(row, "hidden"), Some("1" | "true")) {
                Some(0.)
            } else {
                read(row, "ht")
            };
            if let Some(size) = size {
                rows.insert(index, size);
            }
        }
        Self {
            default,
            rows,
            columns,
        }
    }

    pub fn chart_size(&self, anchor: N, frame: N) -> [f64; 2] {
        let size = |ext| {
            let read = |key| {
                formatting::units(attr(ext, key), 12700.).filter(|n| (1. ..=10000.).contains(n))
            };
            Some([read("cx")?, read("cy")?])
        };
        child(anchor, "ext")
            .and_then(size)
            .or_else(|| {
                child(frame, "xfrm")
                    .and_then(|n| child(n, "ext"))
                    .and_then(size)
            })
            .or_else(|| {
                let (from, to) = (child(anchor, "from")?, child(anchor, "to")?);
                let span = |axis, max, default, tracks: &BTreeMap<usize, f64>| {
                    let (start, leading) = marker(from, axis, max)?;
                    let (end, trailing) = marker(to, axis, max)?;
                    if end < start {
                        return None;
                    }
                    let mut size = (end - start) as f64 * default + trailing - leading;
                    for (_, &track) in tracks.range(start..end) {
                        size += track - default;
                    }
                    (1. ..=10000.).contains(&size).then_some(size)
                };
                Some([
                    span("col", 16384, self.default[0], &self.columns)?,
                    span("row", 1048576, self.default[1], &self.rows)?,
                ])
            })
            .unwrap_or([480., 270.])
    }
}
