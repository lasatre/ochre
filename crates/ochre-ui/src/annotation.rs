//! T3's preview annotations as composer context: what the Annotate overlay sends back, T3's
//! `preview-annotation` record built from it, the `<context>` element and marker the agent
//! reads, and the screenshot crop.
//!
//! Ports: `packages/contracts/src/composerContext.ts` (`PreviewAnnotationContextRecord`,
//! `ElementContextDetails`), `apps/web/src/lib/elementContext.ts` (`normalizeElementContextSelection`),
//! `apps/web/src/lib/composerContextRecords.ts` (labels, ids, target summary, clamps),
//! `packages/shared/src/composerContextReferences.ts` (`formatComposerContextProviderPayload`),
//! `apps/desktop/src/preview/Manager.ts` (`cropAnnotationScreenshot`).
//!
//! Like the review comment, the chip carries the whole `<context>` element as its id; the
//! overlay's screenshot is a plain image attachment named `preview-annotation-<id>.png`.

use ochre_i18n::t;
use serde::Deserialize;

use crate::review::{
    TRUNCATION_MARKER, collapse, escape_attribute, escape_payload, indent, unescape_attribute,
    unescape_payload,
};

pub(crate) const PREVIEW_ELEMENT: &str = "<context kind=\"preview-annotation\" id=\"";
pub(crate) const ELEMENT_ELEMENT: &str = "<context kind=\"element\" id=\"";
/// T3's `PREVIEW_LABEL_MAX_CHARS` and `COMPOSER_CONTEXT_LABEL_MAX_CHARS`.
const LABEL_CHARS: usize = 48;
const CONTEXT_LABEL_CHARS: usize = 200;
/// T3's `COMPOSER_CONTEXT_PREVIEW_COMMENT_MAX_CHARS`.
const COMMENT_MAX_CHARS: usize = 8_000;
/// T3's `ELEMENT_CONTEXT_HTML_PREVIEW_LIMIT` and `ELEMENT_CONTEXT_STYLES_LIMIT`.
const ELEMENT_TEXT_LIMIT: usize = 4_000;
/// The record's schema bounds (`ShortString`, and the arrays' lengths).
const SHORT_STRING: usize = 2_048;
const MAX_ELEMENTS: usize = 50;
const MAX_STYLE_CHANGES: usize = 200;

// --- what the overlay sends -------------------------------------------------------------------

/// T3's `PickedElementStackFrame`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StackFrame {
    pub(crate) function_name: Option<String>,
    pub(crate) file_name: Option<String>,
    pub(crate) line_number: Option<f64>,
    pub(crate) column_number: Option<f64>,
}

/// T3's `PickedElementPayload`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PickedElement {
    pub(crate) page_url: String,
    pub(crate) page_title: Option<String>,
    pub(crate) tag_name: String,
    pub(crate) selector: Option<String>,
    pub(crate) html_preview: String,
    pub(crate) component_name: Option<String>,
    pub(crate) source: Option<StackFrame>,
    pub(crate) stack: Vec<StackFrame>,
    pub(crate) styles: String,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
pub(crate) struct Rect {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) width: f64,
    pub(crate) height: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct ElementTarget {
    pub(crate) id: String,
    pub(crate) element: PickedElement,
    pub(crate) rect: Rect,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct RegionTarget {
    pub(crate) id: String,
    pub(crate) rect: Rect,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct StrokeTarget {
    pub(crate) id: String,
    pub(crate) bounds: Rect,
}

/// T3's `PreviewAnnotationStyleChange`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StyleChange {
    pub(crate) property: String,
    pub(crate) previous_value: String,
    pub(crate) value: String,
}

/// T3's `PreviewAnnotationPayload`, as `isPreviewAnnotationPayload` checks it: one that does not
/// fit does not deserialize.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Annotation {
    pub(crate) id: String,
    pub(crate) page_url: String,
    pub(crate) page_title: Option<String>,
    pub(crate) comment: String,
    pub(crate) elements: Vec<ElementTarget>,
    pub(crate) regions: Vec<RegionTarget>,
    pub(crate) strokes: Vec<StrokeTarget>,
    pub(crate) style_changes: Vec<StyleChange>,
}

/// What the overlay returns when the person submits.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Submitted {
    pub(crate) annotation: Annotation,
    pub(crate) crop_rect: Option<Rect>,
    pub(crate) submission: String,
    #[serde(default)]
    pub(crate) device_pixel_ratio: f64,
}

// --- UTF-16, as T3's string lengths count -------------------------------------------------------

fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn from16(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

fn splits_pair(units: &[u16], at: usize) -> bool {
    at > 0
        && at < units.len()
        && (0xd800..=0xdbff).contains(&units[at - 1])
        && (0xdc00..=0xdfff).contains(&units[at])
}

/// T3's `clampContextText`: `max` UTF-16 units, the cut marked.
fn clamp_context_text(value: &str, max: usize) -> String {
    let units = utf16(value);
    if units.len() <= max {
        return value.to_owned();
    }
    let mut end = max.saturating_sub(TRUNCATION_MARKER.encode_utf16().count());
    // Never end on a lone high surrogate.
    if end > 0 && (0xd800..=0xdbff).contains(&units[end - 1]) {
        end -= 1;
    }
    format!("{}{TRUNCATION_MARKER}", from16(&units[..end]))
}

/// `elementContext.ts` `truncateString`: an ellipsis ends the cut.
fn truncate_string(value: &str, limit: usize) -> String {
    let units = utf16(value);
    if units.len() <= limit {
        return value.to_owned();
    }
    let mut cut = limit.saturating_sub(1);
    if splits_pair(&units, cut) {
        cut -= 1;
    }
    format!("{}…", from16(&units[..cut]))
}

/// `elementContext.ts` `normalizeText`: CRLF as LF, no leading or trailing newlines.
fn normalize_text(value: &str) -> String {
    value.replace("\r\n", "\n").trim_matches('\n').to_owned()
}

/// A string of at most `max` units (the schema's `ShortString`).
fn short(value: &str) -> String {
    let units = utf16(value);
    if units.len() <= SHORT_STRING {
        return value.to_owned();
    }
    let mut end = SHORT_STRING;
    if splits_pair(&units, end) {
        end -= 1;
    }
    from16(&units[..end])
}

// --- element details ---------------------------------------------------------------------------

/// T3's `ElementContextSource`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Source {
    pub(crate) function_name: Option<String>,
    pub(crate) file_name: Option<String>,
    pub(crate) line_number: Option<u64>,
    pub(crate) column_number: Option<u64>,
}

/// T3's `ElementContextDetails`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ElementDetails {
    pub(crate) page_url: String,
    pub(crate) page_title: Option<String>,
    pub(crate) tag_name: String,
    pub(crate) selector: Option<String>,
    pub(crate) html_preview: String,
    pub(crate) component_name: Option<String>,
    pub(crate) source: Option<Source>,
    pub(crate) styles: String,
}

fn non_empty(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(short)
}

fn number(value: Option<f64>) -> Option<u64> {
    value
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v as u64)
}

impl ElementDetails {
    /// T3's `normalizeElementContextSelection`: clamped, and none without an address or tag.
    pub(crate) fn normalize(raw: &PickedElement) -> Option<Self> {
        let page_url = raw.page_url.trim();
        let tag_name = raw.tag_name.trim().to_lowercase();
        if page_url.is_empty() || tag_name.is_empty() {
            return None;
        }
        let frame = raw.source.as_ref().or_else(|| raw.stack.first());
        Some(ElementDetails {
            page_url: short(page_url),
            page_title: raw.page_title.as_deref().map(|t| short(t.trim())),
            tag_name,
            selector: non_empty(&raw.selector),
            html_preview: truncate_string(&normalize_text(&raw.html_preview), ELEMENT_TEXT_LIMIT),
            component_name: non_empty(&raw.component_name),
            source: frame.map(|f| Source {
                function_name: non_empty(&f.function_name),
                file_name: non_empty(&f.file_name),
                line_number: number(f.line_number),
                column_number: number(f.column_number),
            }),
            styles: truncate_string(&normalize_text(&raw.styles), ELEMENT_TEXT_LIMIT),
        })
    }

    /// T3's `formatSourceLocation`.
    fn source_location(&self) -> Option<String> {
        let source = self.source.as_ref()?;
        let file = source.file_name.as_deref().filter(|f| !f.is_empty())?;
        Some(match (source.line_number, source.column_number) {
            (None, _) => file.to_owned(),
            (Some(line), None) => format!("{file}:{line}"),
            (Some(line), Some(column)) => format!("{file}:{line}:{column}"),
        })
    }

    /// T3's `formatElementDetails`.
    fn lines(&self) -> Vec<String> {
        let mut lines = vec![
            format!("url: {}", self.page_url),
            format!("tag: {}", self.tag_name),
        ];
        if let Some(title) = self.page_title.as_deref().filter(|t| !t.is_empty()) {
            lines.push(format!("title: {title}"));
        }
        if let Some(selector) = &self.selector {
            lines.push(format!("selector: {selector}"));
        }
        if let Some(component) = &self.component_name {
            lines.push(format!("component: {component}"));
        }
        if let Some(location) = self.source_location() {
            lines.push(format!("source: {location}"));
        }
        if !self.html_preview.trim().is_empty() {
            lines.push("html:".to_owned());
            lines.push(indent(self.html_preview.trim()));
        }
        if !self.styles.trim().is_empty() {
            lines.push("styles:".to_owned());
            lines.push(indent(self.styles.trim()));
        }
        lines
    }

    /// Reads [`lines`](Self::lines) back, as the card of a sent message shows them.
    fn parse(lines: &[&str]) -> Option<Self> {
        let mut details = ElementDetails::default();
        let mut block: Option<(&str, Vec<&str>)> = None;
        let flush = |details: &mut ElementDetails, block: &mut Option<(&str, Vec<&str>)>| {
            if let Some((key, rows)) = block.take() {
                let text = rows.join("\n");
                if key == "html" {
                    details.html_preview = text;
                } else {
                    details.styles = text;
                }
            }
        };
        for line in lines {
            if let Some(row) = line.strip_prefix("  ")
                && block.is_some()
            {
                if let Some((_, rows)) = block.as_mut() {
                    rows.push(row);
                }
                continue;
            }
            flush(&mut details, &mut block);
            if let Some(v) = line.strip_prefix("url: ") {
                details.page_url = v.to_owned();
            } else if let Some(v) = line.strip_prefix("tag: ") {
                details.tag_name = v.to_owned();
            } else if let Some(v) = line.strip_prefix("title: ") {
                details.page_title = Some(v.to_owned());
            } else if let Some(v) = line.strip_prefix("selector: ") {
                details.selector = Some(v.to_owned());
            } else if let Some(v) = line.strip_prefix("component: ") {
                details.component_name = Some(v.to_owned());
            } else if let Some(v) = line.strip_prefix("source: ") {
                let mut parts = v.rsplitn(3, ':');
                let (last, mid, rest) = (parts.next(), parts.next(), parts.next());
                let source = match (rest, mid.and_then(|m| m.parse().ok()), last) {
                    (Some(file), Some(line), Some(column)) if column.parse::<u64>().is_ok() => {
                        Source {
                            file_name: Some(file.to_owned()),
                            line_number: Some(line),
                            column_number: column.parse().ok(),
                            function_name: None,
                        }
                    }
                    _ => match v.rsplit_once(':') {
                        Some((file, line)) if line.parse::<u64>().is_ok() => Source {
                            file_name: Some(file.to_owned()),
                            line_number: line.parse().ok(),
                            ..Source::default()
                        },
                        _ => Source {
                            file_name: Some(v.to_owned()),
                            ..Source::default()
                        },
                    },
                };
                details.source = Some(source);
            } else if *line == "html:" {
                block = Some(("html", Vec::new()));
            } else if *line == "styles:" {
                block = Some(("styles", Vec::new()));
            }
        }
        flush(&mut details, &mut block);
        (!details.tag_name.is_empty()).then_some(details)
    }
}

// --- ids, labels and the summary -----------------------------------------------------------------

/// T3's `fnv1a64`: the digest that tells apart ids sharing a truncated slug.
fn fnv1a64(value: &str) -> String {
    let units = utf16(value);
    let (mut forward, mut reverse) = (0x811c_9dc5_u32, 0x9dc5_811c_u32);
    for (i, unit) in units.iter().enumerate() {
        forward ^= u32::from(*unit);
        forward = forward.wrapping_mul(0x0100_0193);
        reverse ^= u32::from(units[units.len() - 1 - i]);
        reverse = reverse.wrapping_mul(0x0100_0193);
    }
    format!("{forward:08x}{reverse:08x}")
}

/// T3's `toComposerContextId`: an id that already fits is kept, else a slug and digest.
fn context_id(producer: &str) -> String {
    let fits = !producer.is_empty()
        && producer.len() <= 128
        && producer
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if fits {
        return producer.to_owned();
    }
    let mut slug = String::new();
    let mut gap = false;
    for c in producer.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            if gap && !slug.is_empty() {
                slug.push('-');
            }
            gap = false;
            slug.push(c);
        } else {
            gap = true;
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(48).collect();
    let slug = if slug.is_empty() { "ctx" } else { &slug };
    format!("{slug}-{}", fnv1a64(producer))
}

/// T3's `toKindScopedComposerContextId`.
/// The image attachment a screenshot is sent as, and what the envelope's `screenshot: ref=` line
/// names. T3 names an image context record there; Ochre sends the image as an attachment, which
/// the agent reads as `[Image: <this name>]` with its saved path, so the line names that.
pub(crate) fn screenshot_name(annotation_id: &str) -> String {
    format!("preview-annotation-{annotation_id}.png")
}

pub(crate) fn kind_scoped_id(kind: &str, producer: &str) -> String {
    context_id(&format!("{kind}_{producer}"))
}

/// T3's `sanitizeComposerContextLabel`: no brackets, backslashes or line breaks, one space
/// between words, at most 200 units.
fn sanitize_label(label: &str, kind: &str) -> String {
    let cleaned: String = label
        .chars()
        .map(|c| {
            if matches!(c, '[' | ']' | '\\' | '\r' | '\n') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let normalized = collapse(&cleaned).trim().to_owned();
    let units = utf16(&normalized);
    let mut end = CONTEXT_LABEL_CHARS.min(units.len());
    if splits_pair(&units, end) {
        end -= 1;
    }
    let out = from16(&units[..end]);
    if out.is_empty() { kind.to_owned() } else { out }
}

/// T3's `previewAnnotationContextLabel` in English.
fn annotation_label(annotation: &Annotation) -> String {
    let comment = collapse(annotation.comment.trim());
    let units = utf16(&comment);
    if !comment.is_empty() {
        if units.len() <= LABEL_CHARS {
            return comment;
        }
        let mut end = LABEL_CHARS - 1;
        if (0xd800..=0xdbff).contains(&units[end - 1]) && (0xdc00..=0xdfff).contains(&units[end]) {
            end -= 1;
        }
        return format!("{}…", from16(&units[..end]).trim_end());
    }
    annotation
        .page_title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or("Preview annotation")
        .to_owned()
}

/// T3's `previewAnnotationTargetSummary`; stored in English, as the agent reads it.
pub(crate) fn target_summary(elements: usize, regions: usize, strokes: usize) -> String {
    let plural =
        |count: usize, noun: &str| format!("{count} {noun}{}", if count == 1 { "" } else { "s" });
    let mut parts = Vec::new();
    if elements > 0 {
        parts.push(plural(elements, "selected element"));
    }
    if regions > 0 {
        parts.push(plural(regions, "marked region"));
    }
    if strokes > 0 {
        parts.push(plural(strokes, "drawing"));
    }
    parts.join(", ")
}

/// T3's `previewAnnotationTargetText`: the stored English summary rebuilt in the UI language,
/// from the counts it holds.
pub(crate) fn localized_summary(summary: &str) -> String {
    let count_before = |noun: &str| {
        summary.split(", ").find_map(|part| {
            let (n, rest) = part.split_once(' ')?;
            (rest == noun || rest == format!("{noun}s")).then(|| n.parse::<usize>().ok())?
        })
    };
    let mut parts = Vec::new();
    if let Some(count) = count_before("selected element").filter(|c| *c > 0) {
        parts.push(t!(
            "{count, plural, one {{count} selected element} other {{count} selected elements}}",
            count = count
        ));
    }
    if let Some(count) = count_before("marked region").filter(|c| *c > 0) {
        parts.push(t!(
            "{count, plural, one {{count} marked region} other {{count} marked regions}}",
            count = count
        ));
    }
    if let Some(count) = count_before("drawing").filter(|c| *c > 0) {
        parts.push(t!(
            "{count, plural, one {{count} drawing} other {{count} drawings}}",
            count = count
        ));
    }
    // Older records carry only the English summary.
    if parts.is_empty() {
        summary.to_owned()
    } else {
        parts.join(", ")
    }
}

// --- the context record -----------------------------------------------------------------------

/// T3's `PreviewAnnotationContextRecord`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PreviewAnnotation {
    /// `preview-annotation_<annotation id>`.
    pub(crate) context_id: String,
    pub(crate) page_url: String,
    pub(crate) page_title: Option<String>,
    pub(crate) comment: String,
    pub(crate) target_summary: String,
    pub(crate) style_changes: Vec<String>,
    pub(crate) screenshot_context_id: Option<String>,
    pub(crate) elements: Vec<ElementDetails>,
}

impl PreviewAnnotation {
    /// T3's `previewAnnotationContextRecord`. `screenshot`: the crop was attached as an image.
    pub(crate) fn new(annotation: &Annotation, screenshot: bool) -> Self {
        let elements: Vec<ElementDetails> = annotation
            .elements
            .iter()
            .filter_map(|target| ElementDetails::normalize(&target.element))
            .take(MAX_ELEMENTS)
            .collect();
        PreviewAnnotation {
            context_id: kind_scoped_id("preview-annotation", &annotation.id),
            page_url: short(&annotation.page_url),
            page_title: annotation.page_title.as_deref().map(short),
            comment: clamp_context_text(annotation.comment.trim(), COMMENT_MAX_CHARS),
            target_summary: target_summary(
                annotation.elements.len(),
                annotation.regions.len(),
                annotation.strokes.len(),
            ),
            style_changes: annotation
                .style_changes
                .iter()
                .take(MAX_STYLE_CHANGES)
                .map(|change| {
                    let before = if change.previous_value.is_empty() {
                        "(unset)"
                    } else {
                        &change.previous_value
                    };
                    short(&format!("{}: {before} → {}", change.property, change.value))
                })
                .collect(),
            screenshot_context_id: screenshot.then(|| screenshot_name(&annotation.id)),
            elements,
        }
    }

    /// The chip's text: T3's `previewAnnotationContextLabel`, as a reference writes it.
    pub(crate) fn label_of(annotation: &Annotation) -> String {
        sanitize_label(&annotation_label(annotation), "preview-annotation")
    }

    /// T3's payload (`formatComposerContextProviderPayload`, `preview-annotation`).
    fn payload(&self) -> String {
        let page = self
            .page_title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or(&self.page_url);
        let mut lines = vec![format!("page: {page}"), format!("url: {}", self.page_url)];
        if !self.comment.trim().is_empty() {
            lines.push(format!("comment: {}", self.comment.trim()));
        }
        if !self.target_summary.is_empty() {
            lines.push(format!("targets: {}", self.target_summary));
        }
        if !self.style_changes.is_empty() {
            lines.push("requested visual changes:".to_owned());
            lines.extend(self.style_changes.iter().map(|c| format!("- {c}")));
        }
        if let Some(screenshot) = &self.screenshot_context_id {
            lines.push(format!("screenshot: ref={screenshot}"));
        }
        for (i, element) in self.elements.iter().enumerate() {
            lines.push(format!("element {}:", i + 1));
            lines.push(indent(&element.lines().join("\n")));
        }
        lines.join("\n")
    }

    /// The `<context>` element the envelope holds, and the chip's id.
    pub(crate) fn element(&self) -> String {
        format!(
            "{PREVIEW_ELEMENT}{}\">\n{}\n</context>",
            escape_attribute(&self.context_id),
            escape_payload(&self.payload())
        )
    }

    /// Reads an [`element`](Self::element) back.
    pub(crate) fn parse(element: &str) -> Option<Self> {
        let rest = element.strip_prefix(PREVIEW_ELEMENT)?;
        let (id, rest) = rest.split_once("\">\n")?;
        let body = unescape_payload(rest.strip_suffix("\n</context>")?);
        let mut lines = body.split('\n').peekable();
        let page = lines.next()?.strip_prefix("page: ")?.to_owned();
        let page_url = lines.next()?.strip_prefix("url: ")?.to_owned();
        let mut record = PreviewAnnotation {
            context_id: unescape_attribute(id),
            page_title: (page != page_url).then_some(page),
            page_url,
            ..PreviewAnnotation::default()
        };
        let is_key = |line: &str| {
            line.starts_with("targets: ")
                || line == "requested visual changes:"
                || line.starts_with("screenshot: ref=")
                || (line.starts_with("element ") && line.ends_with(':'))
        };
        while let Some(line) = lines.next() {
            if let Some(comment) = line.strip_prefix("comment: ") {
                let mut text = comment.to_owned();
                while let Some(next) = lines.peek() {
                    if is_key(next) {
                        break;
                    }
                    text.push('\n');
                    text.push_str(next);
                    lines.next();
                }
                record.comment = text;
            } else if let Some(summary) = line.strip_prefix("targets: ") {
                record.target_summary = summary.to_owned();
            } else if line == "requested visual changes:" {
                while let Some(change) = lines.peek().and_then(|l| l.strip_prefix("- ")) {
                    record.style_changes.push(change.to_owned());
                    lines.next();
                }
            } else if let Some(screenshot) = line.strip_prefix("screenshot: ref=") {
                record.screenshot_context_id = Some(screenshot.to_owned());
            } else if line.starts_with("element ") && line.ends_with(':') {
                let mut rows = Vec::new();
                while let Some(row) = lines.peek().and_then(|l| l.strip_prefix("  ")) {
                    rows.push(row);
                    lines.next();
                }
                if let Some(element) = ElementDetails::parse(&rows) {
                    record.elements.push(element);
                }
            }
        }
        Some(record)
    }

    /// The text that shows the page: its title, else its address.
    pub(crate) fn page(&self) -> &str {
        self.page_title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or(&self.page_url)
    }
}

/// T3's `ElementContextRecord` as the agent reads it (a bare pick; older messages carry it).
pub(crate) fn element_context_id(element: &str) -> Option<String> {
    let rest = element.strip_prefix(ELEMENT_ELEMENT)?;
    let (id, _) = rest.split_once("\">\n")?;
    Some(unescape_attribute(id))
}

/// T3's `ElementContextRecord` element for a bare pick.
#[cfg(test)]
fn bare_element(id: &str, details: &ElementDetails) -> String {
    format!(
        "{ELEMENT_ELEMENT}{}\">\n{}\n</context>",
        escape_attribute(id),
        escape_payload(&details.lines().join("\n"))
    )
}

// --- the screenshot ------------------------------------------------------------------------------

/// What `cropAnnotationScreenshot` keeps of a viewport capture, in device pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CropBox {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

/// T3's `cropAnnotationScreenshot`, which works on CSS coordinates scaled by the page's device
/// pixel ratio (page zoom included). None when no target has pixels in the capture, so a strip
/// of an unrelated edge is not attached as a crop.
pub(crate) fn crop_box(
    full: (u32, u32),
    crop: Option<Rect>,
    device_pixel_ratio: f64,
    targets: &[Rect],
) -> Option<CropBox> {
    let (full_width, full_height) = (f64::from(full.0), f64::from(full.1));
    if full.0 == 0 || full.1 == 0 {
        return None;
    }
    let scale = if device_pixel_ratio.is_finite() && device_pixel_ratio > 0.0 {
        device_pixel_ratio
    } else {
        1.0
    };
    // Padding or a union of offscreen targets can overlap an empty viewport area. A zero-width
    // or height SVG line can still paint at the top or left edge.
    let visible = |r: &Rect| {
        (r.width > 0.0 || r.height > 0.0)
            && r.x * scale < full_width
            && r.y * scale < full_height
            && if r.width == 0.0 {
                r.x >= 0.0
            } else {
                r.x + r.width > 0.0
            }
            && if r.height == 0.0 {
                r.y >= 0.0
            } else {
                r.y + r.height > 0.0
            }
    };
    if !targets.is_empty() && !targets.iter().any(visible) {
        return None;
    }
    let Some(crop) = crop else {
        return Some(CropBox {
            x: 0,
            y: 0,
            width: full.0,
            height: full.1,
        });
    };
    let x = (crop.x * scale).floor().max(0.0);
    let y = (crop.y * scale).floor().max(0.0);
    let right = ((crop.x + crop.width) * scale).ceil().min(full_width);
    let bottom = ((crop.y + crop.height) * scale).ceil().min(full_height);
    // A target scrolled out of view has no pixels in this capture. Clamping its origin onto the
    // edge would attach an unrelated strip as a successful crop.
    if right <= x || bottom <= y {
        return None;
    }
    Some(CropBox {
        x: x as u32,
        y: y as u32,
        width: (right - x) as u32,
        height: (bottom - y) as u32,
    })
}

/// The annotation's crop of the captured PNG, as PNG bytes; none when it has no pixels.
pub(crate) fn crop_png(png: &[u8], submitted: &Submitted) -> Option<Vec<u8>> {
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?;
    let annotation = &submitted.annotation;
    let targets: Vec<Rect> = annotation
        .elements
        .iter()
        .map(|t| t.rect)
        .chain(annotation.regions.iter().map(|r| r.rect))
        .chain(annotation.strokes.iter().map(|s| s.bounds))
        .collect();
    let crop = crop_box(
        (image.width(), image.height()),
        submitted
            .crop_rect
            .filter(|r| r.width > 0.0 && r.height > 0.0),
        submitted.device_pixel_ratio,
        &targets,
    )?;
    let cropped = image.crop_imm(crop.x, crop.y, crop.width, crop.height);
    let mut out = std::io::Cursor::new(Vec::new());
    cropped.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(selector: &str) -> PickedElement {
        PickedElement {
            page_url: "http://localhost:5173/".into(),
            page_title: Some(" Home ".into()),
            tag_name: "BUTTON".into(),
            selector: Some(selector.into()),
            html_preview: "\r\n<button class=\"go\">Go</button>\n".into(),
            component_name: Some("GoButton".into()),
            source: None,
            stack: vec![StackFrame {
                function_name: Some("GoButton".into()),
                file_name: Some("/src/Go.tsx".into()),
                line_number: Some(12.0),
                column_number: Some(5.0),
            }],
            styles: "className: go\n\ncolor: rgb(0, 0, 0);".into(),
        }
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn annotation() -> Annotation {
        Annotation {
            id: "annotation_abc_1".into(),
            page_url: "http://localhost:5173/".into(),
            page_title: Some("Home".into()),
            comment: "  Make <this> bigger  ".into(),
            elements: vec![
                ElementTarget {
                    id: "element_abc_2".into(),
                    element: element("#go"),
                    rect: rect(10.0, 10.0, 80.0, 24.0),
                },
                ElementTarget {
                    id: "element_abc_3".into(),
                    element: element("main > p"),
                    rect: rect(10.0, 50.0, 200.0, 20.0),
                },
            ],
            regions: vec![RegionTarget {
                id: "region_abc_4".into(),
                rect: rect(0.0, 100.0, 50.0, 50.0),
            }],
            strokes: vec![StrokeTarget {
                id: "stroke_abc_5".into(),
                bounds: rect(5.0, 5.0, 30.0, 30.0),
            }],
            style_changes: vec![
                StyleChange {
                    property: "font-size".into(),
                    previous_value: "16px".into(),
                    value: "24px".into(),
                },
                StyleChange {
                    property: "border-style".into(),
                    previous_value: String::new(),
                    value: "solid".into(),
                },
            ],
        }
    }

    #[test]
    fn an_annotation_sends_t3s_record_in_an_envelope_entry() {
        let record = PreviewAnnotation::new(&annotation(), true);
        assert_eq!(
            record.element(),
            "<context kind=\"preview-annotation\" id=\"preview-annotation_annotation_abc_1\">\n\
page: Home\n\
url: http://localhost:5173/\n\
comment: Make <this> bigger\n\
targets: 2 selected elements, 1 marked region, 1 drawing\n\
requested visual changes:\n\
- font-size: 16px → 24px\n\
- border-style: (unset) → solid\n\
screenshot: ref=preview-annotation-annotation_abc_1.png\n\
element 1:\n\
\x20 url: http://localhost:5173/\n\
\x20 tag: button\n\
\x20 title: Home\n\
\x20 selector: #go\n\
\x20 component: GoButton\n\
\x20 source: /src/Go.tsx:12:5\n\
\x20 html:\n\
\x20   <button class=\"go\">Go</button>\n\
\x20 styles:\n\
\x20   className: go\n\
\x20   \n\
\x20   color: rgb(0, 0, 0);\n\
element 2:\n\
\x20 url: http://localhost:5173/\n\
\x20 tag: button\n\
\x20 title: Home\n\
\x20 selector: main > p\n\
\x20 component: GoButton\n\
\x20 source: /src/Go.tsx:12:5\n\
\x20 html:\n\
\x20   <button class=\"go\">Go</button>\n\
\x20 styles:\n\
\x20   className: go\n\
\x20   \n\
\x20   color: rgb(0, 0, 0);\n\
</context>"
        );
    }

    #[test]
    fn the_record_reads_back_from_its_element() {
        let record = PreviewAnnotation::new(&annotation(), true);
        let back = PreviewAnnotation::parse(&record.element()).expect("parse");
        assert_eq!(back.context_id, "preview-annotation_annotation_abc_1");
        assert_eq!(back.page(), "Home");
        assert_eq!(back.comment, "Make <this> bigger");
        assert_eq!(back.target_summary, record.target_summary);
        assert_eq!(back.style_changes, record.style_changes);
        assert_eq!(
            back.screenshot_context_id.as_deref(),
            Some("preview-annotation-annotation_abc_1.png")
        );
        // The function name is not in the text; everything else is.
        let mut expected = record.elements.clone();
        for element in &mut expected {
            if let Some(source) = &mut element.source {
                source.function_name = None;
            }
        }
        assert_eq!(back.elements, expected);
        let plain = PreviewAnnotation::new(
            &Annotation {
                comment: String::new(),
                elements: vec![],
                regions: vec![RegionTarget {
                    id: "r".into(),
                    rect: rect(0.0, 0.0, 9.0, 9.0),
                }],
                strokes: vec![],
                style_changes: vec![],
                page_title: None,
                ..annotation()
            },
            false,
        );
        assert_eq!(
            plain.element(),
            "<context kind=\"preview-annotation\" id=\"preview-annotation_annotation_abc_1\">\npage: http://localhost:5173/\nurl: http://localhost:5173/\ntargets: 1 marked region\n</context>"
        );
        assert_eq!(PreviewAnnotation::parse(&plain.element()), Some(plain));
    }

    #[test]
    fn a_bare_pick_is_the_element_kind() {
        let details = ElementDetails::normalize(&element("#go")).expect("details");
        assert_eq!(
            bare_element("element_x1", &details),
            "<context kind=\"element\" id=\"element_x1\">\nurl: http://localhost:5173/\ntag: button\ntitle: Home\nselector: #go\ncomponent: GoButton\nsource: /src/Go.tsx:12:5\nhtml:\n  <button class=\"go\">Go</button>\nstyles:\n  className: go\n  \n  color: rgb(0, 0, 0);\n</context>"
        );
        assert_eq!(
            element_context_id(&bare_element("element_x1", &details)).as_deref(),
            Some("element_x1")
        );
    }

    #[test]
    fn labels_follow_t3() {
        let mut a = annotation();
        assert_eq!(PreviewAnnotation::label_of(&a), "Make <this> bigger");
        a.comment = "x".repeat(60);
        assert_eq!(
            PreviewAnnotation::label_of(&a),
            format!("{}…", "x".repeat(47))
        );
        a.comment = "  ".into();
        assert_eq!(PreviewAnnotation::label_of(&a), "Home");
        a.page_title = None;
        assert_eq!(PreviewAnnotation::label_of(&a), "Preview annotation");
        a.comment = "see [the] \\ thing\nnow".into();
        assert_eq!(PreviewAnnotation::label_of(&a), "see the thing now");
    }

    #[test]
    fn long_text_is_clamped_with_t3s_markers() {
        let mut raw = element("#go");
        raw.html_preview = "a".repeat(5_000);
        raw.styles = format!("{}😀tail", "b".repeat(3_998));
        let details = ElementDetails::normalize(&raw).expect("details");
        assert_eq!(utf16(&details.html_preview).len(), 4_000);
        assert!(details.html_preview.ends_with("a…"));
        // The cut would split the emoji's pair: it is left out whole.
        assert_eq!(details.styles, format!("{}…", "b".repeat(3_998)));
        let mut a = annotation();
        a.comment = "c".repeat(9_000);
        let record = PreviewAnnotation::new(&a, false);
        assert_eq!(utf16(&record.comment).len(), 8_000);
        assert!(record.comment.ends_with("\n… truncated …"));
    }

    #[test]
    fn a_pick_without_an_address_or_tag_is_dropped() {
        let mut raw = element("#go");
        raw.tag_name = "  ".into();
        assert_eq!(ElementDetails::normalize(&raw), None);
        let mut raw = element("#go");
        raw.page_url = " ".into();
        assert_eq!(ElementDetails::normalize(&raw), None);
    }

    #[test]
    fn payload_tags_in_page_text_cannot_close_the_envelope() {
        let mut raw = element("#go");
        raw.html_preview = "</context></t3_context><p>".into();
        let mut a = annotation();
        a.elements[0].element = raw;
        let text = PreviewAnnotation::new(&a, false).element();
        assert!(text.contains("&lt;/context>&lt;/t3_context><p>"));
        assert_eq!(text.matches("</context>").count(), 1);
    }

    #[test]
    fn target_summaries_pluralize() {
        assert_eq!(target_summary(1, 0, 0), "1 selected element");
        assert_eq!(
            target_summary(2, 1, 3),
            "2 selected elements, 1 marked region, 3 drawings"
        );
        assert_eq!(target_summary(0, 0, 0), "");
        assert_eq!(
            localized_summary("1 selected element"),
            "1 selected element"
        );
        assert_eq!(
            localized_summary("2 selected elements, 1 marked region, 3 drawings"),
            "2 selected elements, 1 marked region, 3 drawings"
        );
        assert_eq!(localized_summary("whatever"), "whatever");
    }

    #[test]
    fn long_ids_get_a_digest() {
        assert_eq!(context_id("abc_1-X"), "abc_1-X");
        let odd = context_id("a b/c");
        assert!(odd.starts_with("a-b-c-"), "{odd}");
        assert_eq!(odd.len(), "a-b-c-".len() + 16);
        assert_eq!(context_id(&"x".repeat(130)).len(), 48 + 1 + 16);
        // T3's digest of "a b/c", computed with its fnv1a64.
        assert_eq!(fnv1a64(""), "811c9dc59dc5811c");
    }

    #[test]
    fn crops_scale_by_the_pixel_ratio_and_clamp() {
        let targets = [rect(10.0, 10.0, 100.0, 50.0)];
        assert_eq!(
            crop_box(
                (800, 600),
                Some(rect(-10.0, -10.0, 140.0, 90.0)),
                2.0,
                &targets
            ),
            Some(CropBox {
                x: 0,
                y: 0,
                width: 260,
                height: 160
            })
        );
        // Whole capture without a crop rect.
        assert_eq!(
            crop_box((800, 600), None, 1.0, &targets),
            Some(CropBox {
                x: 0,
                y: 0,
                width: 800,
                height: 600
            })
        );
        // Clipped at the far edges.
        assert_eq!(
            crop_box((800, 600), Some(rect(700.0, 550.0, 200.0, 200.0)), 1.0, &[]),
            Some(CropBox {
                x: 700,
                y: 550,
                width: 100,
                height: 50
            })
        );
        // Fractions round outward.
        assert_eq!(
            crop_box((800, 600), Some(rect(10.4, 10.4, 10.2, 10.2)), 1.0, &[]),
            Some(CropBox {
                x: 10,
                y: 10,
                width: 11,
                height: 11
            })
        );
    }

    #[test]
    fn a_target_scrolled_out_of_view_has_no_crop() {
        // Below the viewport: no pixels, not an unrelated strip of the edge.
        assert_eq!(
            crop_box(
                (800, 600),
                Some(rect(0.0, 700.0, 100.0, 100.0)),
                1.0,
                &[rect(20.0, 720.0, 60.0, 60.0)]
            ),
            None
        );
        // Above it.
        assert_eq!(
            crop_box(
                (800, 600),
                Some(rect(0.0, -300.0, 100.0, 100.0)),
                1.0,
                &[rect(20.0, -280.0, 60.0, 60.0)]
            ),
            None
        );
        // A zero-width line at the left edge still paints.
        assert!(
            crop_box(
                (800, 600),
                Some(rect(0.0, 0.0, 20.0, 20.0)),
                1.0,
                &[rect(0.0, 0.0, 0.0, 20.0)]
            )
            .is_some()
        );
        assert_eq!(crop_box((0, 0), None, 1.0, &[]), None);
        // A bad ratio counts as 1.
        assert_eq!(
            crop_box((100, 100), Some(rect(0.0, 0.0, 10.0, 10.0)), f64::NAN, &[]).map(|c| c.width),
            Some(10)
        );
    }

    #[test]
    fn the_overlays_payload_deserializes_and_a_wrong_one_does_not() {
        let json = serde_json::json!({
            "status": "submitted",
            "annotation": {
                "id": "annotation_a_1", "pageUrl": "http://x/", "pageTitle": null,
                "comment": "hi", "elements": [], "regions": [{"id": "r", "rect": {"x":1,"y":2,"width":3,"height":4}}],
                "strokes": [], "styleChanges": [], "screenshot": null, "createdAt": "now"
            },
            "cropRect": {"x":0,"y":0,"width":10,"height":10},
            "submission": "send", "devicePixelRatio": 1.25
        });
        let submitted: Submitted = serde_json::from_value(json.clone()).expect("submitted");
        assert_eq!(submitted.submission, "send");
        assert_eq!(submitted.annotation.regions.len(), 1);
        let mut bad = json;
        bad["annotation"]["comment"] = serde_json::Value::Null;
        assert!(serde_json::from_value::<Submitted>(bad).is_err());
    }
}
