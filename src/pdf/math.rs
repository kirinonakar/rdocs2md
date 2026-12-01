//! Reconstructs equations from the positions and advances of HYhwpEQ glyphs.

use crate::render::escape;

#[derive(Clone, Debug)]
pub(super) struct Glyph {
    pub x: f32,
    pub end: f32,
    pub y: f32,
    pub size: f32,
    pub text: String,
    vector_bar: bool,
    formula: Option<Formula>,
}

impl Glyph {
    pub(super) fn new(x: f32, end: f32, y: f32, size: f32, text: &str) -> Self {
        Self {
            x,
            end,
            y,
            size,
            text: text.into(),
            vector_bar: false,
            formula: None,
        }
    }

    fn fold(mut self, end: f32, y: f32, formula: Formula) -> Self {
        self.end = end;
        self.y = y;
        self.text.clear();
        self.formula = Some(formula);
        self
    }

    pub(super) fn is_rule(&self) -> bool {
        self.text == "─"
    }

    // The font draws the rule well above the text origin. The same glyph is
    // stretched horizontally for both a fraction bar and a radical overline.
    pub(super) fn rule_y(&self) -> f32 {
        self.y + self.size * 0.604
    }

    pub(super) fn path_rule(left: f32, right: f32, y: f32, size: f32) -> Self {
        Self::new(left, right, y - size * 0.604, size, "─")
    }

    fn arrowhead(&self, head: &Self) -> bool {
        head.text == "▸"
            && (head.x - self.end).abs() <= self.size * 0.38
            && (head.y - self.y).abs() <= self.size * 0.13
    }

    fn fraction_baseline(&self) -> f32 {
        self.rule_y() - self.size * 0.28
    }

    fn centre(&self) -> f32 {
        (self.x + self.end) * 0.5
    }

    pub(super) fn adjacent(&self, other: &Self) -> bool {
        let size = self.size.max(other.size);
        let gap = (self.x.max(other.x) - self.end.min(other.end)).max(0.);
        if self.is_rule() || other.is_rule() {
            let (bar, glyph) = if self.is_rule() {
                (self, other)
            } else {
                (other, self)
            };
            let dy = bar.rule_y() - glyph.y;
            if bar.vector_bar {
                return bar.arrowhead(glyph)
                    || !glyph.is_rule()
                        && glyph.centre() >= bar.x - size * 0.15
                        && glyph.centre() <= bar.end + size * 0.42
                        && (size * 0.65..=size * 1.26).contains(&dy);
            }
            return (glyph.centre() >= bar.x - size * 0.22
                && glyph.centre() <= bar.end + size * 0.22
                && (-size * 1.20..=size * 1.60).contains(&dy))
                || glyph.text == "√"
                    && gap <= size * 0.24
                    && (0.3 * size..=1.6 * size).contains(&dy)
                || gap <= size * 0.66 && (glyph.y - bar.fraction_baseline()).abs() <= size * 0.13
                || bar.arrowhead(glyph);
        }
        let dy = (self.y - other.y).abs();
        if dy <= size * 0.16 {
            return gap <= size * 0.7;
        }
        if operator_with_limits(self) || operator_with_limits(other) {
            return dy <= size * 0.98 && gap <= size * 0.49;
        }
        let small = self.size.min(other.size);
        if matches!(
            self.text.as_str(),
            "√" | "(" | ")" | "{" | "}" | "[" | "]" | "|" | "∫" | "∑"
        ) || matches!(
            other.text.as_str(),
            "√" | "(" | ")" | "{" | "}" | "[" | "]" | "|" | "∫" | "∑"
        ) {
            return dy <= size * 0.78 && gap <= size * 0.45;
        }
        small <= size * 0.84
            && (dy <= size * 0.86 && gap <= size * 0.46 || dy <= size * 1.04 && gap <= size * 0.14)
    }
}

pub(super) fn mark_vector_bars(glyphs: &mut [Glyph]) {
    let heads: Vec<_> = glyphs.iter().filter(|g| g.text == "▸").cloned().collect();
    for bar in glyphs.iter_mut().filter(|g| g.is_rule()) {
        bar.vector_bar = heads.iter().any(|head| bar.arrowhead(head));
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Formula {
    pub latex: String,
    pub mathml: String,
}

impl Formula {
    pub(super) fn append(&mut self, other: Formula) {
        if self.latex.ends_with(|c: char| c.is_ascii_alphabetic())
            && other.latex.starts_with(|c: char| c.is_ascii_alphabetic())
            && self
                .latex
                .rsplit(|c: char| !c.is_ascii_alphabetic())
                .next()
                .is_some_and(|word| self.latex[..self.latex.len() - word.len()].ends_with('\\'))
        {
            self.latex.push(' ');
        }
        self.latex.push_str(&other.latex);
        self.mathml.push_str(&other.mathml);
    }

    fn row(&self) -> String {
        format!("<mrow>{}</mrow>", self.mathml)
    }

    pub(super) fn cases(rows: Vec<(Self, Self)>) -> Self {
        let latex = rows
            .iter()
            .map(|(value, condition)| format!("{} & {}", value.latex, condition.latex))
            .collect::<Vec<_>>()
            .join(r" \\ ");
        let mathml: String = rows
            .into_iter()
            .map(|(value, condition)| {
                format!(
                    "<mtr><mtd>{}</mtd><mtd>{}</mtd></mtr>",
                    value.row(),
                    condition.row()
                )
            })
            .collect();
        Self {
            latex: format!(r"\begin{{cases}}{latex}\end{{cases}}"),
            mathml: format!(
                r#"<mrow><mo stretchy="true">{{</mo><mtable columnalign="left left">{mathml}</mtable></mrow>"#
            ),
        }
    }

    fn fraction(num: Self, den: Self) -> Self {
        Self {
            latex: format!("\\frac{{{}}}{{{}}}", num.latex, den.latex),
            mathml: format!("<mfrac>{}{}</mfrac>", num.row(), den.row()),
        }
    }

    fn radical(body: Self, index: Option<Self>) -> Self {
        if let Some(index) = index {
            Self {
                latex: format!("\\sqrt[{}]{{{}}}", index.latex, body.latex),
                mathml: format!("<mroot>{}{}</mroot>", body.row(), index.row()),
            }
        } else {
            Self {
                latex: format!("\\sqrt{{{}}}", body.latex),
                mathml: format!("<msqrt>{}</msqrt>", body.row()),
            }
        }
    }

    fn accent(self, command: &str, symbol: &str) -> Self {
        Self {
            latex: format!("\\{command}{{{}}}", self.latex),
            mathml: format!(
                r#"<mover accent="true">{}<mo>{symbol}</mo></mover>"#,
                self.row()
            ),
        }
    }

    fn scripts(mut self, sub: Self, sup: Self, limits: bool) -> Self {
        let lower = !sub.latex.is_empty();
        let upper = !sup.latex.is_empty();
        let tag = match (lower, upper, limits) {
            (false, false, _) => return self,
            (true, true, true) => "munderover",
            (true, false, true) => "munder",
            (false, true, true) => "mover",
            (true, true, false) => "msubsup",
            (true, false, false) => "msub",
            (false, true, false) => "msup",
        };
        if lower {
            self.latex.push_str(&format!("_{{{}}}", sub.latex));
        }
        if upper {
            self.latex.push_str(&format!("^{{{}}}", sup.latex));
        }
        self.mathml = format!(
            "<{tag}><mrow>{}</mrow>{}{}</{tag}>",
            self.mathml,
            if lower { sub.row() } else { String::new() },
            if upper { sup.row() } else { String::new() }
        );
        self
    }
}

pub(super) fn reconstruct(glyphs: Vec<Glyph>) -> Option<(Formula, f32, f32)> {
    let (body, y, size) = assemble(glyphs, 0)?;
    (!body.latex.is_empty()).then_some((body, y, size))
}

fn assemble(mut items: Vec<Glyph>, depth: usize) -> Option<(Formula, f32, f32)> {
    if depth < 12 {
        fold_radicals(&mut items, depth);
        fold_accents(&mut items, depth);
        fold_fractions(&mut items, depth);
    }
    items.retain(|g| !g.is_rule() && g.text != "▸");
    items.sort_by(|a, b| a.x.total_cmp(&b.x));
    fold_words(&mut items);
    linear(items, depth)
}

fn take(items: &mut Vec<Glyph>, indices: &[usize]) -> Vec<Glyph> {
    let mut taken = Vec::with_capacity(indices.len());
    for &i in indices.iter().rev() {
        taken.push(items.remove(i));
    }
    taken
}

fn fold_radicals(items: &mut Vec<Glyph>, depth: usize) {
    loop {
        let matched = items
            .iter()
            .enumerate()
            .filter(|(_, g)| g.text == "√")
            .filter_map(|(i, sign)| {
                let bar = items
                    .iter()
                    .enumerate()
                    .filter(|(_, g)| {
                        g.is_rule()
                            && (g.x - sign.end).abs() <= sign.size * 0.52
                            && (sign.size * 0.40..=sign.size * 1.58)
                                .contains(&(g.rule_y() - sign.y))
                    })
                    .min_by(|(_, a), (_, b)| {
                        (a.x - sign.end).abs().total_cmp(&(b.x - sign.end).abs())
                    });
                if let Some((j, bar)) = bar {
                    Some((i, Some(j), bar.x, bar.end, bar.rule_y()))
                } else {
                    let next = items
                        .iter()
                        .filter(|g| {
                            !g.is_rule()
                                && !g.text.is_empty()
                                && g.x >= sign.end - sign.size * 0.24
                                && (g.y - sign.y).abs() <= sign.size * 0.25
                        })
                        .min_by(|a, b| a.x.total_cmp(&b.x))?;
                    (next.x - sign.end <= sign.size * 0.6).then_some((
                        i,
                        None,
                        next.x,
                        next.end,
                        sign.y + sign.size,
                    ))
                }
            })
            .min_by(|a, b| (a.3 - a.2).total_cmp(&(b.3 - b.2)));
        let Some((i, overline, start, end, top)) = matched else {
            break;
        };
        let sign = items[i].clone();
        let mut radicand = Vec::new();
        let mut index = Vec::new();
        for (j, g) in items.iter().enumerate() {
            if j == i || Some(j) == overline {
                continue;
            }
            if g.size <= sign.size * 0.72
                && g.x >= sign.x - sign.size * 0.3
                && g.end <= start + sign.size * 0.15
                && (sign.size * 0.14..=sign.size * 0.92).contains(&(g.y - sign.y))
            {
                index.push(j);
            } else if g.centre() >= start - sign.size * 0.19
                && g.centre() <= end + sign.size * 0.10
                && g.y >= sign.y - sign.size * 1.05
                && (if g.is_rule() { g.rule_y() } else { g.y }) < top - sign.size * 0.12
            {
                radicand.push(j);
            }
        }
        let Some((body, baseline, _)) = assembled(items, &radicand, depth) else {
            // A rule can be present even when all the radicand glyphs were lost.
            items[i].text = "√ ".into();
            continue;
        };
        let index_formula = assembled(items, &index, depth).map(|(body, _, _)| body);
        let mut consumed: Vec<_> = radicand.into_iter().chain(index).chain(overline).collect();
        consumed.push(i);
        consumed.sort_unstable();
        take(items, &consumed);
        items.push(sign.fold(end, baseline, Formula::radical(body, index_formula)));
    }
}

fn assembled(items: &[Glyph], indices: &[usize], depth: usize) -> Option<(Formula, f32, f32)> {
    assemble(
        indices.iter().map(|&i| items[i].clone()).collect(),
        depth + 1,
    )
}

fn fold_accents(items: &mut Vec<Glyph>, depth: usize) {
    loop {
        let matched = items
            .iter()
            .enumerate()
            .filter(|(_, g)| g.is_rule())
            .find_map(|(i, bar)| {
                let head = items
                    .iter()
                    .enumerate()
                    .find(|(_, g)| bar.arrowhead(g))
                    .map(|(i, _)| i);
                let width = bar.end - bar.x;
                let body: Vec<_> = items
                    .iter()
                    .enumerate()
                    .filter(|(_, g)| {
                        g.centre() >= bar.x - bar.size * 0.15
                            && g.centre() <= bar.end + bar.size * 0.42
                            && (bar.size * 0.52..=bar.size * 1.24).contains(&(bar.rule_y() - g.y))
                            && (g.size - bar.size).abs() <= bar.size * 0.20
                            && g.text.chars().next().is_some_and(char::is_alphabetic)
                    })
                    .map(|(j, _)| j)
                    .collect();
                let ink_width = body.first().map_or(0., |_| {
                    let left = body
                        .iter()
                        .map(|&j| items[j].x)
                        .fold(f32::INFINITY, f32::min);
                    let right = body
                        .iter()
                        .map(|&j| items[j].end)
                        .fold(f32::NEG_INFINITY, f32::max);
                    right - left
                });
                let has_above = items.iter().any(|g| {
                    g.centre() >= bar.x
                        && g.centre() <= bar.end
                        && (bar.size * 0.05..=bar.size * 1.3).contains(&(g.y - bar.rule_y()))
                });
                (ink_width >= width * 0.57 && (head.is_some() || !has_above))
                    .then_some((i, head, body))
            });
        let Some((i, head, mut body)) = matched else {
            break;
        };
        let Some((value, y, _)) = assembled(items, &body, depth) else {
            break;
        };
        let bar = items[i].clone();
        body.push(i);
        body.extend(head);
        body.sort_unstable();
        take(items, &body);
        let (command, symbol) = if head.is_some() {
            ("overrightarrow", "→")
        } else {
            ("overline", "¯")
        };
        items.push(bar.clone().fold(bar.end, y, value.accent(command, symbol)));
    }
}

fn fold_fractions(items: &mut Vec<Glyph>, depth: usize) {
    loop {
        let best = items
            .iter()
            .enumerate()
            .filter(|(_, g)| g.is_rule())
            .filter_map(|(i, bar)| {
                let mut above = Vec::new();
                let mut below = Vec::new();
                for (j, g) in items.iter().enumerate() {
                    if g.is_rule()
                        || g.text == "▸"
                        || g.centre() < bar.x - bar.size * 0.10
                        || g.centre() > bar.end + bar.size * 0.10
                    {
                        continue;
                    }
                    let dy = g.y - bar.rule_y();
                    if (bar.size * 0.04..=bar.size * 1.17).contains(&dy) {
                        above.push(j);
                    } else if (-bar.size * 1.63..=-bar.size * 0.52).contains(&dy) {
                        below.push(j);
                    }
                }
                (!above.is_empty() && !below.is_empty()).then_some((i, above, below))
            })
            .min_by(|a, b| {
                let width = |i: usize| items[i].end - items[i].x;
                width(a.0).total_cmp(&width(b.0))
            });
        let Some((i, above, below)) = best else { break };
        let Some((num, _, _)) = assembled(items, &above, depth) else {
            break;
        };
        let Some((den, _, _)) = assembled(items, &below, depth) else {
            break;
        };
        let bar = items[i].clone();
        let mut consumed: Vec<_> = above.into_iter().chain(below).chain([i]).collect();
        consumed.sort_unstable();
        take(items, &consumed);
        let baseline = bar.fraction_baseline();
        items.push(
            bar.clone()
                .fold(bar.end, baseline, Formula::fraction(num, den)),
        );
    }
}

fn command(word: &str) -> Option<&'static str> {
    Some(match word {
        "lim" => "\\lim",
        "sin" => "\\sin",
        "cos" => "\\cos",
        "tan" => "\\tan",
        "log" => "\\log",
        "ln" => "\\ln",
        "max" => "\\max",
        "min" => "\\min",
        "sup" => "\\sup",
        "inf" => "\\inf",
        "det" => "\\det",
        "gcd" => "\\gcd",
        "exp" => "\\exp",
        "mod" => "\\bmod",
        _ => return None,
    })
}

fn fold_words(items: &mut Vec<Glyph>) {
    // A subscript may be between the letters in x order. Follow the baseline
    // when joining the individually positioned roman letters of an operator.
    let mut i = 0;
    while i < items.len() {
        let first = &items[i];
        if first.text.len() != 1 || !first.text.as_bytes()[0].is_ascii_lowercase() {
            i += 1;
            continue;
        }
        let mut word = first.text.clone();
        let mut letters = vec![i];
        let mut end = first.end;
        for (j, g) in items.iter().enumerate().skip(i + 1) {
            if g.x - end > first.size * 0.17 {
                break;
            }
            if (g.y - first.y).abs() > first.size * 0.11
                || (g.size - first.size).abs() > first.size * 0.1
            {
                continue;
            }
            if g.text.len() != 1 || !g.text.as_bytes()[0].is_ascii_lowercase() {
                break;
            }
            word.push_str(&g.text);
            letters.push(j);
            end = g.end;
            if command(&word).is_some() {
                break;
            }
        }
        if command(&word).is_some() {
            let first = &mut items[i];
            first.text = word;
            first.end = end;
            take(items, &letters[1..]);
        }
        i += 1;
    }
}

fn same_baseline(a: &Glyph, b: &Glyph) -> bool {
    (a.y - b.y).abs() <= a.size.min(b.size) * 0.135
}

fn operator_with_limits(g: &Glyph) -> bool {
    matches!(
        g.text.as_str(),
        "lim" | "∑" | "∏" | "max" | "min" | "sup" | "inf"
    )
}

fn accepts_script(g: &Glyph) -> bool {
    g.formula.is_some()
        || g.text.chars().next().is_some_and(|c| {
            c.is_alphabetic()
                || c.is_numeric()
                || matches!(c, ')' | ']' | '}' | '|' | '∫' | '∑' | '∏' | '∞')
        })
}

fn script_base(row: &[Glyph], g: &Glyph) -> Option<usize> {
    row.iter()
        .enumerate()
        .filter_map(|(i, base)| {
            if !accepts_script(base) || g.size >= base.size * 0.92 {
                return None;
            }
            let gap = g.x - base.end;
            let centre = g.centre();
            let operator_limit = operator_with_limits(base)
                && centre >= base.x - base.size * 0.25
                && centre <= base.end + base.size * 0.22;
            if operator_limit {
                Some((i, -base.size))
            } else if (-base.size * 0.80..=base.size * 0.62).contains(&gap)
                && g.x > base.x + base.size * 0.10
            {
                Some((i, gap.abs() + if gap < 0. { base.size * 0.10 } else { 0. }))
            } else {
                None
            }
        })
        .min_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(i, _)| i)
}

fn linear(items: Vec<Glyph>, depth: usize) -> Option<(Formula, f32, f32)> {
    let baseline = items
        .iter()
        .filter(|g| {
            !matches!(
                g.text.as_str(),
                "(" | ")" | "{" | "}" | "|" | "[" | "]" | "∫" | "∑" | "∏"
            )
        })
        .max_by_key(|g| {
            let aligned = items
                .iter()
                .filter(|o| same_baseline(g, o) && o.size >= g.size * 0.86)
                .count();
            // A long limit or exponent can contain more glyphs than its base.
            (g.size.log2() * 16.).round() as i32 + aligned.min(8) as i32
        })
        .or_else(|| items.iter().max_by(|a, b| a.size.total_cmp(&b.size)))?;
    let (y, size) = (baseline.y, baseline.size);
    let mut row = Vec::new();
    let mut raised = Vec::new();
    let mut lowered = Vec::new();
    for g in items {
        let dy = g.y - y;
        let delimiter = matches!(
            g.text.as_str(),
            "(" | ")" | "{" | "}" | "|" | "[" | "]" | "∫" | "∑" | "∏"
        );
        if dy.abs() <= size.min(g.size) * 0.135
            || delimiter && g.size >= size * 0.90 && dy.abs() <= g.size * 0.70
            || depth >= 12
        {
            row.push(g);
        } else if dy > 0. {
            raised.push(g);
        } else {
            lowered.push(g);
        }
    }
    let mut scripts = vec![(Vec::new(), Vec::new()); row.len()];
    let mut loose = Vec::new();
    for (upper, parts) in [(true, raised), (false, lowered)] {
        for group in parts.chunk_by(|a, b| {
            (b.x - a.end) <= a.size.max(b.size) * 0.57
                && (a.y - b.y).abs() <= a.size.max(b.size) * 0.48
        }) {
            if let Some(i) = script_base(&row, &group[0]) {
                let target = if upper {
                    &mut scripts[i].1
                } else {
                    &mut scripts[i].0
                };
                target.extend_from_slice(group);
            } else {
                loose.extend(group.iter().cloned().map(|g| (g, (Vec::new(), Vec::new()))));
            }
        }
    }
    let mut row: Vec<_> = row.into_iter().zip(scripts).chain(loose).collect();
    row.sort_by(|(a, _), (b, _)| a.x.total_cmp(&b.x));
    let mut body = Formula::default();
    for (g, (sub, sup)) in row {
        let limits = operator_with_limits(&g);
        let base = g.formula.unwrap_or_else(|| atom(&g.text));
        let script =
            |glyphs| assemble(glyphs, depth + 1).map_or_else(Formula::default, |(f, _, _)| f);
        body.append(base.scripts(script(sub), script(sup), limits));
    }
    Some((body, y, size))
}

fn atom(text: &str) -> Formula {
    if let Some(cmd) = command(text) {
        return Formula {
            latex: cmd.into(),
            mathml: format!("<mo>{text}</mo>"),
        };
    }
    let mut body = Formula::default();
    for c in text.chars().filter(|c| !c.is_whitespace()) {
        let latex = match c {
            '{' | '}' | '%' | '#' | '&' | '$' | '_' => format!("\\{c}"),
            '\\' => "\\backslash".into(),
            '~' => "\\sim".into(),
            _ => char_latex(c).map_or_else(|| c.to_string(), |s| s.trim_end().to_string()),
        };
        let tag = if c.is_ascii_digit() {
            "mn"
        } else if c.is_alphabetic() {
            "mi"
        } else {
            "mo"
        };
        let mathml = format!("<{tag}>{}</{tag}>", escape(&c.to_string()));
        body.append(Formula { latex, mathml });
    }
    body
}

fn char_latex(c: char) -> Option<&'static str> {
    Some(match c {
        '×' => "\\times ",
        '⋅' | '·' => "\\cdot ",
        '÷' => "\\div ",
        '±' => "\\pm ",
        '∓' => "\\mp ",
        '≤' | '≦' => "\\le ",
        '≥' | '≧' => "\\ge ",
        '≠' => "\\ne ",
        '≈' => "\\approx ",
        '≡' => "\\equiv ",
        '∼' => "\\sim ",
        '≪' => "\\ll ",
        '≫' => "\\gg ",
        '∞' => "\\infty ",
        '∑' => "\\sum ",
        '∏' => "\\prod ",
        '∫' => "\\int ",
        '∬' => "\\iint ",
        '∮' => "\\oint ",
        '∂' => "\\partial ",
        '∇' => "\\nabla ",
        '∈' => "\\in ",
        '∉' => "\\notin ",
        '⊂' => "\\subset ",
        '⊆' => "\\subseteq ",
        '∪' => "\\cup ",
        '∩' => "\\cap ",
        '∅' => "\\emptyset ",
        '→' => "\\to ",
        '←' => "\\leftarrow ",
        '↔' => "\\leftrightarrow ",
        '⇒' => "\\Rightarrow ",
        '⇔' => "\\Leftrightarrow ",
        '∴' => "\\therefore ",
        '∵' => "\\because ",
        '∠' => "\\angle ",
        '⊥' => "\\perp ",
        '∥' => "\\parallel ",
        '°' => "^{\\circ}",
        '′' => "'",
        '″' => "''",
        '−' | '–' => "-",
        '─' | '—' | '‒' => "",
        '…' => "\\ldots ",
        '⋯' => "\\cdots ",
        '∗' => "\\ast ",
        '∣' => "\\mid ",
        'α' => "\\alpha ",
        'β' => "\\beta ",
        'γ' => "\\gamma ",
        'δ' => "\\delta ",
        'ε' => "\\varepsilon ",
        'ζ' => "\\zeta ",
        'η' => "\\eta ",
        'θ' => "\\theta ",
        'ι' => "\\iota ",
        'κ' => "\\kappa ",
        'λ' => "\\lambda ",
        'μ' => "\\mu ",
        'ν' => "\\nu ",
        'ξ' => "\\xi ",
        'π' => "\\pi ",
        'ρ' => "\\rho ",
        'σ' => "\\sigma ",
        'τ' => "\\tau ",
        'υ' => "\\upsilon ",
        'φ' => "\\varphi ",
        'χ' => "\\chi ",
        'ψ' => "\\psi ",
        'ω' => "\\omega ",
        'Γ' => "\\Gamma ",
        'Δ' => "\\Delta ",
        'Θ' => "\\Theta ",
        'Λ' => "\\Lambda ",
        'Ξ' => "\\Xi ",
        'Π' => "\\Pi ",
        'Σ' => "\\Sigma ",
        'Φ' => "\\Phi ",
        'Ψ' => "\\Psi ",
        'Ω' => "\\Omega ",
        _ => return None,
    })
}
