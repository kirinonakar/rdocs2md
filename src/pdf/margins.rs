//! Detect running text from repeated, isolated baselines in the page margins.
use super::{Pdf, page_frame};
use crate::model::{Block, Result, Section};
use std::collections::HashMap;

#[derive(Hash, PartialEq, Eq)]
struct Key {
    top: bool,
    distance: i32,
    text: String,
}

struct Candidate {
    key: Key,
    index: usize,
    y: f32,
}

fn signature(text: &str, page: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // Match standalone folios (including numbering after a cover), page
    // counters, and page numbers appended to a running title.
    let plain = text.trim_matches(|c: char| c.is_whitespace() || "-–—·()[]".contains(c));
    let lower = plain.to_lowercase();
    let counter = lower.strip_prefix("page ").unwrap_or(&lower);
    let number = counter
        .split_once(" of ")
        .or_else(|| counter.split_once('/'))
        .filter(|(_, total)| total.trim().parse::<u32>().is_ok())
        .map_or(counter, |(n, _)| n)
        .trim_end_matches(['쪽', '頁'])
        .trim();
    if number.parse::<u32>().is_ok() {
        return String::from("#");
    }
    let n = page.to_string();
    // Require punctuation between a title and a variable folio. For
    // example, "Chapter 1" and "Chapter 2" are different headings.
    let separator = ['|', '·', '—', '–', '-'];
    if let Some(title) = text.strip_suffix(&n).map(str::trim_end)
        && title.ends_with(separator)
    {
        return format!("{title} #");
    }
    if let Some(title) = text.strip_prefix(&n).map(str::trim_start)
        && title.starts_with(separator)
    {
        return format!("# {title}");
    }
    text
}

fn candidates(section: &Section, bottom: f32, top: f32) -> Vec<Candidate> {
    let margin = ((top - bottom) * 0.09).min(72.);
    let mut found = Vec::new();
    let mut body = false;
    let mut body_top = f32::NEG_INFINITY;
    let mut body_bottom = f32::INFINITY;
    for (index, block) in section.blocks.iter().enumerate() {
        let Block::Paragraph {
            heading,
            runs,
            properties,
            ..
        } = block
        else {
            body |= matches!(block, Block::Table { .. });
            continue;
        };
        let coord = |key: &str| properties.get(key)?.parse::<f32>().ok();
        let Some(y) = coord("y_pt") else { continue };
        let last = coord("last_y_pt").unwrap_or(y);
        let distance = (top - y).min(y - bottom);
        if distance > margin {
            body = true;
            body_top = body_top.max(y);
            body_bottom = body_bottom.min(last);
            continue;
        }
        let Some(size) = coord("h_pt") else {
            continue;
        };
        if distance < 0.
            || *heading != 0
            || (last - y).abs() > 1.2
            || size > 14.
            || runs.iter().any(|r| {
                r.image.is_some()
                    || r.mathml.is_some()
                    || r.latex.is_some()
                    || !r.visibility_flags.is_empty()
            })
            || runs.iter().map(|r| r.text.len()).sum::<usize>() > 480
        {
            continue;
        }
        let text: String = runs.iter().map(|r| r.text.as_str()).collect();
        if text.trim().is_empty() {
            continue;
        }
        found.push(Candidate {
            key: Key {
                top: top - y < y - bottom,
                distance: (distance / 4.).round() as i32,
                text: signature(&text, section.index.unwrap_or_default()),
            },
            index,
            y,
        });
        // Dense content in the margin is unlikely to be a running title.
        if found.len() > 8 {
            return Vec::new();
        }
    }
    found.retain(|item| {
        let y = item.y;
        body && if item.key.top {
            y - body_top > 16.
        } else {
            body_bottom - y > 16.
        }
    });
    found
}

pub(super) fn remove(sections: &mut [Section], pdf: &Pdf, pages: &[lopdf::ObjectId]) -> Result<()> {
    if sections.len() < 2 {
        return Ok(());
    }
    let mut per_page = Vec::with_capacity(sections.len());
    for section in sections.iter() {
        crate::limits::check_request()?;
        let frame = section
            .index
            .and_then(|n| pages.get(n - 1))
            .and_then(|&id| page_frame(pdf, id).0);
        per_page.push(match frame {
            Some([_, bottom, _, top]) if !section.properties.contains_key("page_error") => {
                candidates(section, bottom, top)
            }
            _ => Vec::new(),
        });
    }
    let mut counts = HashMap::new();
    for items in &per_page {
        for (i, item) in items.iter().enumerate() {
            if !items[..i].iter().any(|other| other.key == item.key) {
                *counts.entry(&item.key).or_insert(0usize) += 1;
            }
        }
    }
    let threshold = sections.len().div_ceil(2).max(2);
    for (section, items) in sections.iter_mut().zip(&per_page) {
        // Filter reflowed blocks only. Document HTML uses the original page objects.
        for item in items
            .iter()
            .rev()
            .filter(|item| counts[&item.key] >= threshold)
        {
            section.blocks.remove(item.index);
        }
    }
    Ok(())
}
