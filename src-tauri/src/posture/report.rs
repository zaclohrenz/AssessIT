//! The cloud risk report: ranking the findings, the headline, and the PDF.
//!
//! The page only draws what this module hands it, and the PDF is written here too (with printpdf and a bundled
//! font), so the numbers on screen and in the file come from one place.

use chrono::{DateTime, Utc};
use serde::Serialize;
use std::collections::BTreeMap;

use super::{Coverage, Finding, PostureData, ReadError};

// ---------------- the report ----------------

#[derive(Serialize, Clone)]
pub struct FindingRow {
    #[serde(flatten)]
    pub finding: Finding,
    pub controls: Vec<String>,
}

#[derive(Serialize)]
pub struct ProviderView {
    pub id: String,
    pub label: String,
    pub p1: Vec<FindingRow>,
    pub p2: Vec<FindingRow>,
    pub nr: Vec<FindingRow>,
}

#[derive(Serialize)]
pub struct Contributor {
    pub check_id: String,
    pub title: String,
    pub provider: String,
    pub priority: String,
    pub count: usize,
    /// Share of all open findings, 0 to 100.
    pub share: f64,
    pub resources: Vec<String>,
    pub controls: Vec<String>,
}

#[derive(Serialize)]
pub struct RunInfo {
    pub label: String,
    pub mode: String,
    pub when: String,
    pub commit: String,
}

#[derive(Serialize)]
pub struct Report {
    /// "ok", "warn" or "bad".
    pub tone: &'static str,
    pub headline: String,
    pub total: usize,
    pub p1: usize,
    pub p2: usize,
    pub nr: usize,
    pub errors: Vec<ReadError>,
    pub incomplete: bool,
    /// Highest first.
    pub findings: Vec<FindingRow>,
    /// The checks behind the findings, biggest first.
    pub contributors: Vec<Contributor>,
    pub providers: Vec<ProviderView>,
    pub coverage: Vec<Coverage>,
    pub runs: Vec<RunInfo>,
    pub latest_run: String,
    /// Every scan in the report ran on the sample files, not a real account.
    pub sample: bool,
}

/// The providers the page always shows, in this order; anything else in the database follows.
const PROVIDERS: [(&str, &str); 5] = [
    ("google-cloud", "Google Cloud"),
    ("google-workspace", "Google Workspace"),
    ("entra", "Microsoft Entra"),
    ("azure", "Azure subscriptions"),
    ("aws", "AWS"),
];

fn package_label(package: &str) -> &str {
    match package {
        "checks.google" => "Google Cloud and Workspace",
        "checks.entra" => "Microsoft Entra",
        "checks.azure" => "Azure subscriptions",
        "checks.aws" => "AWS",
        other => other,
    }
}

/// The cloud a finding belongs to. The same names the report page uses.
pub fn cloud_label(provider: &str) -> &str {
    match provider {
        "google-cloud" => "GCP",
        "google-workspace" => "Workspace",
        "entra" => "Entra",
        "azure" => "Azure",
        "aws" => "AWS",
        other => other,
    }
}

fn rank(priority: &str) -> u8 {
    match priority {
        "P1" => 0,
        "P2" => 1,
        _ => 2,
    }
}

pub fn level_label(priority: &str) -> &'static str {
    match priority {
        "P1" => "Level 1",
        "P2" => "Level 2",
        _ => "Not rated",
    }
}

/// "3.6" before "3.10": numbers inside a label compare as numbers.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn chunks(s: &str) -> Vec<(bool, String)> {
        let mut out: Vec<(bool, String)> = Vec::new();
        for c in s.chars() {
            let digit = c.is_ascii_digit();
            match out.last_mut() {
                Some((d, text)) if *d == digit => text.push(c),
                _ => out.push((digit, c.to_string())),
            }
        }
        out
    }
    let (x, y) = (chunks(a), chunks(b));
    for (p, q) in x.iter().zip(y.iter()) {
        let ord = if p.0 && q.0 {
            let (n, m) = (p.1.trim_start_matches('0'), q.1.trim_start_matches('0'));
            n.len().cmp(&m.len()).then_with(|| n.cmp(m))
        } else {
            p.1.to_lowercase().cmp(&q.1.to_lowercase())
        };
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    x.len().cmp(&y.len())
}

/// "2026-12-07 21:34 UTC": the same text in the app and the PDF, whatever the reader's time zone.
pub fn fmt_run(iso: &str) -> String {
    DateTime::parse_from_rfc3339(iso).map(|d| d.with_timezone(&Utc).format("%Y-%m-%d %H:%M UTC").to_string()).unwrap_or_else(|_| iso.to_string())
}

fn plural(n: usize, what: &str) -> String {
    format!("{n} {what} finding{}", if n == 1 { "" } else { "s" })
}

pub fn build(d: &PostureData) -> Report {
    let mut by_check_controls: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for c in &d.controls {
        by_check_controls.entry(c.check_id.as_str()).or_default().push(format!("{} {} {}", c.framework, c.version, c.control_id));
    }
    let rows: Vec<FindingRow> = d.findings.iter().map(|f| {
        let mut controls = by_check_controls.get(f.check_id.as_str()).cloned().unwrap_or_default();
        controls.sort_by(|a, b| natural_cmp(a, b));
        FindingRow { finding: f.clone(), controls }
    }).collect();

    let mut ids: Vec<&str> = PROVIDERS.iter().map(|(id, _)| *id).collect();
    let mut extra: Vec<&str> = rows.iter().map(|r| r.finding.provider.as_str()).filter(|p| !p.is_empty() && !ids.contains(p)).collect();
    extra.sort();
    extra.dedup();
    ids.extend(extra);
    let providers: Vec<ProviderView> = ids.iter().map(|id| {
        let label = PROVIDERS.iter().find(|(i, _)| i == id).map(|(_, l)| *l).unwrap_or(id);
        let mine = |pred: &dyn Fn(&str) -> bool| rows.iter().filter(|r| r.finding.provider == *id && pred(&r.finding.priority)).cloned().collect::<Vec<_>>();
        ProviderView { id: (*id).into(), label: label.into(), p1: mine(&|p| p == "P1"), p2: mine(&|p| p == "P2"), nr: mine(&|p| p != "P1" && p != "P2") }
    }).collect();

    // Same order as the providers, so the rows keep a stable order.
    let all: Vec<FindingRow> = providers.iter().flat_map(|v| v.p1.iter().chain(v.p2.iter()).chain(v.nr.iter()).cloned()).collect();
    let mut by_check: BTreeMap<&str, Vec<&FindingRow>> = BTreeMap::new();
    for f in &all {
        by_check.entry(f.finding.check_id.as_str()).or_default().push(f);
    }
    let mut contributors: Vec<Contributor> = by_check.values().map(|rows| Contributor {
        check_id: rows[0].finding.check_id.clone(),
        title: rows[0].finding.title.clone(),
        provider: rows[0].finding.provider.clone(),
        priority: rows[0].finding.priority.clone(),
        count: rows.len(),
        share: if all.is_empty() { 0.0 } else { 100.0 * rows.len() as f64 / all.len() as f64 },
        resources: rows.iter().filter_map(|r| r.finding.resource.clone()).filter(|s| !s.is_empty()).collect(),
        controls: rows[0].controls.clone(),
    }).collect();
    contributors.sort_by(|a, b| rank(&a.priority).cmp(&rank(&b.priority)).then(b.count.cmp(&a.count)).then(a.check_id.cmp(&b.check_id)));
    let order: BTreeMap<&str, usize> = contributors.iter().enumerate().map(|(i, c)| (c.check_id.as_str(), i)).collect();
    let mut findings = all.clone();
    findings.sort_by(|a, b| {
        rank(&a.finding.priority).cmp(&rank(&b.finding.priority))
            .then(order[a.finding.check_id.as_str()].cmp(&order[b.finding.check_id.as_str()]))
            .then(a.finding.resource.clone().unwrap_or_default().cmp(&b.finding.resource.clone().unwrap_or_default()))
    });

    let p1 = all.iter().filter(|f| f.finding.priority == "P1").count();
    let p2 = all.iter().filter(|f| f.finding.priority == "P2").count();
    let nr = all.len() - p1 - p2;
    let incomplete = !d.errors.is_empty();
    // A scan that could not read everything never says "clear".
    let tone = if p1 > 0 { "bad" } else if p2 > 0 || nr > 0 || incomplete { "warn" } else { "ok" };
    let headline = if incomplete {
        let so_far = if all.is_empty() { String::new() } else { format!(", {} so far", plural(all.len(), "open")) };
        format!("INCOMPLETE SCAN: {} read{} failed{so_far}", d.errors.len(), if d.errors.len() == 1 { "" } else { "s" })
    } else if p1 > 0 {
        format!("ACTION NEEDED: {}", plural(p1, "Level 1"))
    } else if p2 > 0 {
        format!("REVIEW: {}", plural(p2, "Level 2"))
    } else if nr > 0 {
        format!("REVIEW: {}", plural(nr, "unrated"))
    } else {
        "NO OPEN FINDINGS".into()
    };
    let runs: Vec<RunInfo> = d.runs.iter().map(|r| RunInfo {
        label: package_label(&r.package).into(), mode: r.mode.clone(), when: r.started_utc.clone(), commit: r.commit_hash.clone().unwrap_or_else(|| "unknown".into()),
    }).collect();
    let latest_run = runs.iter().map(|r| r.when.clone()).max().unwrap_or_default();
    let sample = !runs.is_empty() && runs.iter().all(|r| r.mode == "fixtures");
    Report {
        tone, headline, total: all.len(), p1, p2, nr, errors: d.errors.clone(), incomplete, findings, contributors, providers,
        coverage: d.coverage.clone(), runs, latest_run, sample,
    }
}

// ---------------- the PDF ----------------

use printpdf::path::{PaintMode, WindingOrder};
use printpdf::*;
use std::io::{BufWriter, Cursor};

const REGULAR: &[u8] = include_bytes!("../../assets/fonts/Roboto-Regular.ttf");
const BOLD: &[u8] = include_bytes!("../../assets/fonts/Roboto-Medium.ttf");

const PAGE_W: f32 = 612.0;
const PAGE_H: f32 = 792.0;
const MARGIN: f32 = 40.0;
const TOP: f32 = 40.0;
const BOTTOM: f32 = 52.0;
const CONTENT_W: f32 = PAGE_W - 2.0 * MARGIN;
const PAD: f32 = 4.0;

type Rgbf = (f32, f32, f32);
const fn hex(v: u32) -> Rgbf {
    (((v >> 16) & 255) as f32 / 255.0, ((v >> 8) & 255) as f32 / 255.0, (v & 255) as f32 / 255.0)
}
const NAVY: Rgbf = hex(0x1f3a5f);
const MUTED: Rgbf = hex(0x5b6475);
const INK: Rgbf = hex(0x1d2433);
const RULE: Rgbf = hex(0xdde2ea);
const HEAD_FILL: Rgbf = hex(0xf4f6f9);
const LINK: Rgbf = hex(0x1d4ed8);

/// (fill, ink) for a tone.
fn tone_colors(tone: &str) -> (Rgbf, Rgbf) {
    match tone {
        "ok" => (hex(0xe3f4e8), hex(0x14532d)),
        "warn" => (hex(0xfff1bf), hex(0x5c4400)),
        "bad" => (hex(0xfde2e1), hex(0x7f1d1d)),
        _ => (hex(0xeef0f4), INK),
    }
}

fn priority_tone(p: &str) -> &'static str {
    match p {
        "P1" => "bad",
        "P2" => "warn",
        _ => "muted",
    }
}

fn pt(v: f32) -> Mm {
    Mm::from(Pt(v))
}

fn color(c: Rgbf) -> Color {
    Color::Rgb(Rgb::new(c.0, c.1, c.2, None))
}

struct Face<'a> {
    parsed: ttf_parser::Face<'a>,
}

impl Face<'_> {
    fn width(&self, text: &str, size: f32) -> f32 {
        let upm = self.parsed.units_per_em() as f32;
        text.chars().map(|c| {
            let id = self.parsed.glyph_index(c).unwrap_or(ttf_parser::GlyphId(0));
            self.parsed.glyph_hor_advance(id).unwrap_or(0) as f32
        }).sum::<f32>() * size / upm
    }
}

struct Para {
    text: String,
    size: f32,
    bold: bool,
    color: Rgbf,
    link: Option<String>,
    /// Space above this paragraph.
    gap: f32,
}

fn para(text: impl Into<String>, size: f32, bold: bool, color: Rgbf) -> Para {
    Para { text: text.into(), size, bold, color, link: None, gap: 0.0 }
}

impl Para {
    fn gap(mut self, g: f32) -> Self {
        self.gap = g;
        self
    }
    fn link(mut self, url: &str) -> Self {
        self.link = Some(url.into());
        self
    }
}

enum Kind {
    Paras(Vec<Para>, bool),
    /// A rating pill: label and tone.
    Pill(String, &'static str),
    CheckBox,
}

struct Cell {
    kind: Kind,
    fill: Option<Rgbf>,
}

fn text_cell(paras: Vec<Para>) -> Cell {
    Cell { kind: Kind::Paras(paras, false), fill: None }
}
fn right(paras: Vec<Para>) -> Cell {
    Cell { kind: Kind::Paras(paras, true), fill: None }
}
fn th(text: &str) -> Cell {
    Cell { kind: Kind::Paras(vec![para(text, 8.0, true, MUTED)], false), fill: Some(HEAD_FILL) }
}
fn pill(priority: &str) -> Cell {
    Cell { kind: Kind::Pill(level_label(priority).into(), priority_tone(priority)), fill: None }
}

struct Pdf<'a> {
    doc: PdfDocumentReference,
    pages: Vec<(PdfPageIndex, PdfLayerIndex)>,
    y: f32,
    regular: IndirectFontRef,
    bold: IndirectFontRef,
    reg_face: Face<'a>,
    bold_face: Face<'a>,
}

impl Pdf<'_> {
    fn layer(&self) -> PdfLayerReference {
        let (p, l) = *self.pages.last().expect("a page exists");
        self.doc.get_page(p).get_layer(l)
    }

    fn new_page(&mut self) {
        let (p, l) = self.doc.add_page(pt(PAGE_W), pt(PAGE_H), "Layer 1");
        self.pages.push((p, l));
        self.y = TOP;
    }

    /// Starts a new page unless `h` more points fit on this one.
    fn ensure(&mut self, h: f32) -> bool {
        if self.y + h > PAGE_H - BOTTOM {
            self.new_page();
            true
        } else {
            false
        }
    }

    fn face(&self, bold: bool) -> &Face<'_> {
        if bold { &self.bold_face } else { &self.reg_face }
    }

    fn width(&self, text: &str, size: f32, bold: bool) -> f32 {
        self.face(bold).width(text, size)
    }

    fn wrap(&self, text: &str, size: f32, bold: bool, width: f32) -> Vec<String> {
        let mut out = Vec::new();
        for line in text.split('\n') {
            let mut cur = String::new();
            for word in line.split_whitespace() {
                // A word wider than the column (a long resource id) is cut where it overflows.
                let mut word = word.to_string();
                while self.width(&word, size, bold) > width && word.chars().count() > 1 {
                    let mut cut = String::new();
                    for ch in word.chars() {
                        let mut t = cut.clone();
                        t.push(ch);
                        if self.width(&t, size, bold) > width && !cut.is_empty() {
                            break;
                        }
                        cut = t;
                    }
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                    word = word[cut.len()..].to_string();
                    out.push(cut);
                }
                let joined = if cur.is_empty() { word.clone() } else { format!("{cur} {word}") };
                if self.width(&joined, size, bold) <= width || cur.is_empty() {
                    cur = joined;
                } else {
                    out.push(std::mem::replace(&mut cur, word));
                }
            }
            out.push(cur);
        }
        out
    }

    fn text(&self, x: f32, baseline_from_top: f32, s: &str, size: f32, bold: bool, c: Rgbf) {
        let layer = self.layer();
        layer.set_fill_color(color(c));
        layer.use_text(s, size, pt(x), pt(PAGE_H - baseline_from_top), if bold { &self.bold } else { &self.regular });
    }

    fn rect(&self, x: f32, top: f32, w: f32, h: f32, fill: Option<Rgbf>, stroke: Option<(Rgbf, f32)>) {
        let layer = self.layer();
        let pts = vec![(Point::new(pt(x), pt(PAGE_H - top)), false), (Point::new(pt(x + w), pt(PAGE_H - top)), false),
            (Point::new(pt(x + w), pt(PAGE_H - top - h)), false), (Point::new(pt(x), pt(PAGE_H - top - h)), false)];
        if let Some(f) = fill {
            layer.set_fill_color(color(f));
            layer.add_polygon(Polygon { rings: vec![pts.clone()], mode: PaintMode::Fill, winding_order: WindingOrder::NonZero });
        }
        if let Some((c, width)) = stroke {
            layer.set_outline_color(color(c));
            layer.set_outline_thickness(width);
            layer.add_line(Line { points: pts, is_closed: true });
        }
    }

    fn hline(&self, y: f32, c: Rgbf) {
        let layer = self.layer();
        layer.set_outline_color(color(c));
        layer.set_outline_thickness(0.5);
        layer.add_line(Line { points: vec![(Point::new(pt(MARGIN), pt(PAGE_H - y)), false), (Point::new(pt(MARGIN + CONTENT_W), pt(PAGE_H - y)), false)], is_closed: false });
    }

    fn link(&self, x: f32, top: f32, w: f32, h: f32, url: &str) {
        self.layer().add_link_annotation(LinkAnnotation::new(
            printpdf::Rect::new(pt(x), pt(PAGE_H - top - h), pt(x + w), pt(PAGE_H - top)),
            Some(BorderArray::default()), Some(ColorArray::default()), Actions::uri(url.to_string()), Some(HighlightingMode::None),
        ));
    }

    fn paras_height(&self, paras: &[Para], width: f32) -> f32 {
        paras.iter().map(|p| p.gap + self.wrap(&p.text, p.size, p.bold, width).len() as f32 * p.size * 1.25).sum()
    }

    /// Draws paragraphs with their top at `top`; returns the height used.
    fn draw_paras(&self, paras: &[Para], x: f32, top: f32, width: f32, align_right: bool) -> f32 {
        let mut y = top;
        for p in paras {
            y += p.gap;
            for line in self.wrap(&p.text, p.size, p.bold, width) {
                let lw = self.width(&line, p.size, p.bold);
                let lx = if align_right { x + width - lw } else { x };
                self.text(lx, y + p.size, &line, p.size, p.bold, p.color);
                if let Some(url) = &p.link {
                    self.link(lx, y, lw, p.size * 1.25, url);
                    self.hline_at(lx, lw, y + p.size + 1.2, p.color);
                }
                y += p.size * 1.25;
            }
        }
        y - top
    }

    fn hline_at(&self, x: f32, w: f32, y: f32, c: Rgbf) {
        let layer = self.layer();
        layer.set_outline_color(color(c));
        layer.set_outline_thickness(0.5);
        layer.add_line(Line { points: vec![(Point::new(pt(x), pt(PAGE_H - y)), false), (Point::new(pt(x + w), pt(PAGE_H - y)), false)], is_closed: false });
    }

    /// A filled box with paragraphs inside.
    fn banner(&mut self, paras: Vec<Para>, fill: Rgbf, pad: f32) {
        let h = self.paras_height(&paras, CONTENT_W - 2.0 * pad) + 2.0 * pad;
        self.ensure(h);
        self.rect(MARGIN, self.y, CONTENT_W, h, Some(fill), None);
        self.draw_paras(&paras, MARGIN + pad, self.y + pad, CONTENT_W - 2.0 * pad, false);
        self.y += h + 8.0;
    }

    fn h2(&mut self, title: &str) {
        self.ensure(70.0);
        self.y += 14.0;
        self.text(MARGIN, self.y + 10.0, &title.to_uppercase(), 10.0, true, NAVY);
        self.y += 10.0 * 1.25 + 4.0;
    }

    fn note(&mut self, text: &str, size: f32) {
        let h = self.draw_note(text, size);
        self.y += h + 4.0;
    }

    fn draw_note(&mut self, text: &str, size: f32) -> f32 {
        let paras = [para(text, size, false, MUTED)];
        let h = self.paras_height(&paras, CONTENT_W);
        self.ensure(h);
        self.draw_paras(&paras, MARGIN, self.y, CONTENT_W, false);
        h
    }

    /// Column widths are given with `None` for the one column that takes the rest.
    fn table(&mut self, widths: &[Option<f32>], header: Vec<Cell>, rows: Vec<Vec<Cell>>) {
        let fixed: f32 = widths.iter().flatten().sum();
        let flex = (CONTENT_W - fixed).max(40.0);
        let cols: Vec<f32> = widths.iter().map(|w| w.unwrap_or(flex)).collect();
        let header_h = self.row_height(&header, &cols);
        self.ensure(header_h + 40.0);
        self.draw_row(&header, &cols, header_h, false);
        for row in &rows {
            let h = self.row_height(row, &cols);
            if self.ensure(h) {
                self.draw_row(&header, &cols, header_h, false);
            }
            self.draw_row(row, &cols, h, true);
        }
    }

    fn row_height(&self, row: &[Cell], cols: &[f32]) -> f32 {
        row.iter().zip(cols).map(|(c, w)| match &c.kind {
            Kind::Paras(p, _) => self.paras_height(p, w - 2.0 * PAD),
            Kind::Pill(..) => 12.0,
            Kind::CheckBox => 12.0,
        }).fold(0.0, f32::max) + 2.0 * PAD
    }

    fn draw_row(&mut self, row: &[Cell], cols: &[f32], h: f32, rule: bool) {
        let mut x = MARGIN;
        for (c, w) in row.iter().zip(cols) {
            if let Some(f) = c.fill {
                self.rect(x, self.y, *w, h, Some(f), None);
            }
            match &c.kind {
                Kind::Paras(p, r) => {
                    self.draw_paras(p, x + PAD, self.y + PAD, w - 2.0 * PAD, *r);
                }
                Kind::Pill(label, tone) => {
                    let (fill, ink) = tone_colors(tone);
                    self.rect(x + 1.0, self.y + PAD, w - 2.0, 12.0, Some(fill), None);
                    let lw = self.width(label, 7.0, true);
                    self.text(x + (w - lw) / 2.0, self.y + PAD + 8.6, label, 7.0, true, ink);
                }
                Kind::CheckBox => self.rect(x + 3.0, self.y + PAD + 1.0, 9.0, 9.0, None, Some((MUTED, 0.8))),
            }
            x += w;
        }
        self.y += h;
        if rule {
            self.hline(self.y, RULE);
        }
    }
}

/// The report as a PDF. `version` is the AssessIT version that made it and `generated` is when the file was made.
pub fn pdf(r: &Report, version: &str, generated: DateTime<Utc>) -> Result<Vec<u8>, String> {
    let v = format!("AssessIT v{}", version.trim_start_matches('v'));
    let stamp = if r.latest_run.is_empty() { "no scan".to_string() } else { format!("scan run {}", fmt_run(&r.latest_run)) };
    let (doc, page, layer) = PdfDocument::new("Cloud risk report", pt(PAGE_W), pt(PAGE_H), "Layer 1");
    let doc = doc.with_creator(v.clone()).with_subject(stamp.clone());
    let regular = doc.add_external_font(Cursor::new(REGULAR)).map_err(|e| e.to_string())?;
    let bold = doc.add_external_font(Cursor::new(BOLD)).map_err(|e| e.to_string())?;
    let mut p = Pdf {
        doc, pages: vec![(page, layer)], y: TOP, regular, bold,
        reg_face: Face { parsed: ttf_parser::Face::parse(REGULAR, 0).map_err(|e| e.to_string())? },
        bold_face: Face { parsed: ttf_parser::Face::parse(BOLD, 0).map_err(|e| e.to_string())? },
    };

    p.text(MARGIN, p.y + 20.0, "Cloud risk report", 20.0, true, NAVY);
    p.y += 26.0;
    p.text(MARGIN, p.y + 9.0, &format!("{v} · {stamp} · generated {}", fmt_run(&generated.to_rfc3339())), 9.5, false, MUTED);
    p.y += 20.0;

    if r.sample {
        let (fill, ink) = tone_colors("warn");
        p.banner(vec![para("SAMPLE DATA: this report was made from sample files, not from your accounts.", 9.5, true, ink)], fill, 6.0);
    }
    if r.incomplete {
        let (fill, ink) = tone_colors("bad");
        let mut paras = vec![para("THIS SCAN DID NOT READ EVERYTHING", 9.5, true, ink),
            para("Findings may be missing, and an empty result does not mean clean. Sign in with an account that can read everything and run it again.", 9.5, false, ink)];
        paras.extend(r.errors.iter().map(|e| para(format!("{}: {}", e.label, e.message), 8.0, false, ink)));
        p.banner(paras, fill, 6.0);
    }
    let (fill, ink) = tone_colors(r.tone);
    p.banner(vec![para(r.headline.clone(), 14.0, true, ink)], fill, 10.0);

    // Three tiles.
    let tiles = [("Level 1", r.p1, "bad", "The baseline every organization should meet: a CIS Level 1 control, or one in NIST's Low baseline"),
        ("Level 2", r.p2, "warn", "Extra hardening: a CIS Level 2 control, or one that first appears in NIST's Moderate baseline"),
        ("Not rated", r.nr, "warn", "No published control maps to this check yet, so it has no rating")];
    let tw = CONTENT_W / 3.0;
    let th_ = tiles.iter().map(|(k, n, _, s)| p.paras_height(&tile_paras(k, *n, s, INK), tw - 12.0) + 12.0).fold(0.0, f32::max);
    p.ensure(th_);
    for (i, (k, n, t, s)) in tiles.iter().enumerate() {
        let tone = if *n > 0 { *t } else { "ok" };
        let (fill, ink) = tone_colors(tone);
        let x = MARGIN + tw * i as f32;
        p.rect(x, p.y, tw, th_, Some(fill), None);
        p.draw_paras(&tile_paras(k, *n, s, ink), x + 6.0, p.y + 6.0, tw - 12.0, false);
    }
    p.y += th_;

    p.h2("Scans in this report");
    p.table(&[None, Some(112.0), Some(66.0), Some(90.0)], vec![th("Scan"), th("Run (UTC)"), th("Mode"), th("AssessIT release")],
        r.runs.iter().map(|x| vec![text_cell(vec![para(&x.label, 9.5, false, INK)]), text_cell(vec![para(fmt_run(&x.when), 9.5, false, INK)]),
            text_cell(vec![para(if x.mode == "fixtures" { "Sample data" } else { "Live" }, 9.5, false, INK)]), text_cell(vec![para(&x.commit, 9.5, false, INK)])]).collect());

    p.h2("Biggest contributors");
    if r.contributors.is_empty() {
        p.note("No open findings.", 9.5);
    } else {
        p.table(&[Some(52.0), Some(58.0), None, Some(48.0), Some(46.0)], vec![th("Rating"), th("Cloud"), th("Check"), th("Affected"), th("Share")],
            r.contributors.iter().map(|c| vec![pill(&c.priority), text_cell(vec![para(cloud_label(&c.provider), 9.5, false, INK)]), text_cell(vec![para(&c.title, 9.5, false, INK), para(&c.check_id, 7.5, false, MUTED)]),
                right(vec![para(c.count.to_string(), 9.5, false, INK)]), right(vec![para(format!("{:.0}%", c.share), 9.5, false, INK)])]).collect());
    }
    p.y += 4.0;
    p.note("The rating comes from the standards, not from us. Each check refers to published controls: CIS Benchmark controls where CIS has one, otherwise NIST SP 800-53 Rev 5. A finding is Level 1 if any of its controls is CIS Level 1 or in NIST's Low baseline, and Level 2 if they are all CIS Level 2 or NIST Moderate. Findings are ranked by that level first, then by how many resources they affect.", 8.0);

    p.h2("Findings, highest first");
    p.note("Tick the box beside a finding once it is fixed.", 8.0);
    if r.findings.is_empty() {
        p.note("No open findings.", 9.5);
    } else {
        let rows = r.findings.iter().map(|f| {
            let f = f;
            let mut stack = vec![para(&f.finding.title, 9.5, true, INK), para(&f.finding.check_id, 7.5, false, MUTED)];
            if let Some(e) = f.finding.evidence.as_deref().filter(|e| !e.is_empty()) {
                stack.push(para(e, 9.5, false, INK).gap(2.0));
            }
            stack.push(para(format!("Checked with: {}", f.finding.command.as_deref().unwrap_or("")), 7.0, false, MUTED).gap(2.0));
            if let Some(url) = f.finding.fix_url.as_deref().filter(|u| u.starts_with("https://")) {
                stack.push(para("How to fix it", 7.5, false, LINK).gap(2.0).link(url));
            }
            let controls = if f.controls.is_empty() { para("none mapped", 9.5, false, MUTED) } else { para(f.controls.join("\n"), 9.5, false, INK) };
            vec![Cell { kind: Kind::CheckBox, fill: None }, pill(&f.finding.priority), text_cell(vec![para(cloud_label(&f.finding.provider), 9.5, false, INK)]), text_cell(stack),
                text_cell(vec![para(f.finding.resource.as_deref().unwrap_or(""), 9.5, false, INK)]), text_cell(vec![controls])]
        }).collect();
        p.table(&[Some(16.0), Some(52.0), Some(52.0), None, Some(90.0), Some(90.0)], vec![th(""), th("Rating"), th("Cloud"), th("Finding"), th("Resource"), th("Controls")], rows);
    }

    p.h2("Controls these checks refer to");
    if r.coverage.is_empty() {
        p.note("The latest scans refer to no controls.", 9.5);
    } else {
        p.table(&[None, Some(70.0), Some(100.0)], vec![th("Framework"), th("Version"), th("Controls checked")],
            r.coverage.iter().map(|c| vec![text_cell(vec![para(&c.framework, 9.5, false, INK)]), text_cell(vec![para(&c.version, 9.5, false, INK)]), right(vec![para(c.checked.to_string(), 9.5, false, INK)])]).collect());
    }
    p.y += 4.0;
    p.note("These are the controls the checks refer to. It is not a share of the whole benchmark, and it says nothing about whether your environment passes them.", 8.0);

    // Footers go on last, when the page count is known.
    let total = p.pages.len();
    for (i, (pg, ly)) in p.pages.clone().into_iter().enumerate() {
        p.pages.push((pg, ly));
        let left = format!("{v} · {stamp}");
        let rightt = format!("Page {} of {total}", i + 1);
        let base = PAGE_H - 30.0;
        p.text(MARGIN, base, &left, 7.5, false, MUTED);
        let w = p.width(&rightt, 7.5, false);
        p.text(MARGIN + CONTENT_W - w, base, &rightt, 7.5, false, MUTED);
        p.pages.pop();
    }
    let mut out = BufWriter::new(Vec::new());
    p.doc.save(&mut out).map_err(|e| e.to_string())?;
    out.into_inner().map_err(|e| e.to_string())
}

fn tile_paras(key: &str, n: usize, sub: &str, ink: Rgbf) -> Vec<Para> {
    vec![para(key.to_uppercase(), 7.0, true, MUTED), para(n.to_string(), 16.0, true, ink), para(sub, 7.5, false, MUTED)]
}
