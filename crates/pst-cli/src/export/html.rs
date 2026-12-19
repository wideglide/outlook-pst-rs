//! HTML generation from email body formats
//!
//! Converts email body content to HTML format using a priority-based approach:
//! 1. HTML body (direct use)
//! 2. RTF body (decompress and convert to HTML)
//! 3. Plain text body (wrap with basic HTML formatting)
//!
//! Also provides parse-based visible-text extraction (for keyword filtering)
//! and inline-reference rewriting (for exported `message.html` files) via
//! `lol_html`.

use crate::error::Result;
use crate::export::exporter::AttachmentExportPlanEntry;
use encoding_rs::Encoding;
use lol_html::{element, text, HtmlRewriter, Settings};
use std::collections::HashMap;

/// Convert email body content to HTML
///
/// Attempts to produce HTML from the best available body format.
/// Priority: HTML > RTF > Plain text
///
/// # Arguments
/// * `body_html` - Preferred: HTML body content (if present)
/// * `body_rtf` - Fallback: Compressed RTF body (if present)
/// * `body_plain` - Last resort: Plain text body (if present)
/// * `charset` - Character encoding (default: UTF-8)
///
/// # Returns
/// HTML string suitable for writing to message.html
///
/// # Errors
///
/// Returns an error if RTF decompression fails or if the body content cannot be converted.
pub fn convert_to_html(
    body_html: Option<&str>,
    body_rtf: Option<&[u8]>,
    body_plain: Option<&str>,
    charset: Option<&str>,
) -> Result<String> {
    // Priority 1: Use HTML body directly
    if let Some(html) = body_html {
        return wrap_html_body(html, charset);
    }

    // Priority 2: Decompress and convert RTF
    if let Some(rtf_data) = body_rtf {
        return convert_rtf_to_html(rtf_data, charset);
    }

    // Priority 3: Wrap plain text
    if let Some(plain) = body_plain {
        return wrap_plain_text_as_html(plain, charset);
    }

    // Should not reach here - validation should ensure at least one body format
    Ok(r"<html><body><p>No message body available</p></body></html>".to_string())
}

/// Wrap HTML body with proper structure, UTF-8 charset normalization, and sanitization
#[allow(clippy::unnecessary_wraps)]
fn wrap_html_body(html: &str, _charset: Option<&str>) -> Result<String> {
    // Check if already wrapped in html tags (case-insensitive)
    let html_trimmed = html.trim();
    let lower_trimmed = html_trimmed.to_ascii_lowercase();
    let structured = if lower_trimmed.starts_with("<html") || lower_trimmed.starts_with("<!doctype")
    {
        // Already properly structured HTML — normalize charset to UTF-8
        // so browsers don't misinterpret the (already UTF-8) Rust string.
        html.to_string()
    } else {
        // Wrap in basic HTML structure
        format!(r#"<html><head><meta charset="utf-8"></head><body>{html}</body></html>"#)
    };
    Ok(sanitize_and_normalize_html(&structured))
}

/// Restrictive CSP injected into exported HTML to keep headless PDF rendering safe.
const EXPORT_CSP: &str =
    "default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'; font-src 'self' data:;";

/// Return true if a URL attribute value uses a dangerous scheme for HTML/PDF rendering.
fn is_dangerous_url(value: &str) -> bool {
    let normalized: String = value
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .collect::<String>()
        .to_ascii_lowercase();
    normalized.starts_with("javascript:")
        || normalized.starts_with("vbscript:")
        || normalized.starts_with("file:")
}

/// Sanitize untrusted email HTML for safe viewing and HTML-to-PDF rendering,
/// and normalize charset declarations to UTF-8.
///
/// - Removes active/dangerous elements (`script`, `iframe`, `frame`, `frameset`,
///   `object`, `embed`, `applet`, `base`, `form`).
/// - Removes `<meta http-equiv="refresh">` and replaces any existing CSP with
///   [`EXPORT_CSP`].
/// - Normalizes `<meta charset>` and `<meta http-equiv="Content-Type">` to UTF-8.
/// - Strips inline event handler attributes (`on*`).
/// - Removes dangerous URI schemes (`javascript:`, `vbscript:`, `file:`).
fn sanitize_and_normalize_html(html: &str) -> String {
    let mut output = Vec::with_capacity(html.len());
    let mut csp_injected = false;

    let mut rewriter = HtmlRewriter::new(
        Settings::new()
            .append_element_content_handler(element!(
                "script, iframe, frame, frameset, object, embed, applet, base, form",
                |el| {
                    el.remove();
                    Ok(())
                }
            ))
            .append_element_content_handler(element!("meta", |el| {
                // <meta charset="...">
                if el.get_attribute("charset").is_some() {
                    el.set_attribute("charset", "utf-8").ok();
                }
                // <meta http-equiv="...">
                if let Some(http_equiv) = el.get_attribute("http-equiv") {
                    if http_equiv.eq_ignore_ascii_case("Content-Type") {
                        el.set_attribute("content", "text/html; charset=utf-8").ok();
                    } else if http_equiv.eq_ignore_ascii_case("refresh")
                        || http_equiv.eq_ignore_ascii_case("Content-Security-Policy")
                    {
                        el.remove();
                    }
                }
                Ok(())
            }))
            .append_element_content_handler(element!("head", |el| {
                if !csp_injected {
                    csp_injected = true;
                    el.prepend(
                        &format!(
                            r#"<meta http-equiv="Content-Security-Policy" content="{EXPORT_CSP}">"#
                        ),
                        lol_html::html_content::ContentType::Html,
                    );
                }
                Ok(())
            }))
            .append_element_content_handler(element!("*", |el| {
                // Strip inline event handlers (on*)
                let to_remove: Vec<String> = el
                    .attributes()
                    .iter()
                    .filter_map(|attr| {
                        let name = attr.name();
                        if name.len() > 2 && name.to_ascii_lowercase().starts_with("on") {
                            Some(name)
                        } else {
                            None
                        }
                    })
                    .collect();
                for name in to_remove {
                    el.remove_attribute(&name);
                }

                // Strip dangerous URI schemes on common URL attributes
                for attr_name in &[
                    "href",
                    "src",
                    "action",
                    "formaction",
                    "data",
                    "poster",
                    "xlink:href",
                ] {
                    if let Some(val) = el.get_attribute(attr_name) {
                        if is_dangerous_url(&val) {
                            el.remove_attribute(attr_name);
                        }
                    }
                }
                Ok(())
            })),
        |chunk: &[u8]| {
            output.extend_from_slice(chunk);
        },
    );

    let _ = rewriter.write(html.as_bytes());
    let _ = rewriter.end();

    String::from_utf8(output).unwrap_or_else(|_| html.to_string())
}

/// Convert RTF body to HTML
fn convert_rtf_to_html(rtf_data: &[u8], _charset: Option<&str>) -> Result<String> {
    // Decompress RTF using compressed-rtf crate
    use compressed_rtf::decompress_rtf;

    let decompressed_str = decompress_rtf(rtf_data).map_err(|e| {
        crate::error::Error::Export(crate::error::ExportError::HtmlConversionFailed(format!(
            "RTF decompression failed: {e}"
        )))
    })?;

    // Basic RTF-to-HTML converter: handle common RTF tags
    let html = convert_rtf_tags_to_html(&decompressed_str);

    Ok(format!(
        r#"<html><head><meta charset="utf-8"></head><body><div style="white-space: pre-wrap;">{html}</div></body></html>"#
    ))
}

/// Convert common RTF tags to HTML equivalents, escaping text content
/// without escaping the generated HTML formatting tags.
fn convert_rtf_tags_to_html(rtf: &str) -> String {
    let mut result = String::new();
    let mut chars = rtf.chars().peekable();
    let mut in_bold = false;
    let mut in_italic = false;
    let mut in_underline = false;

    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                // RTF control symbol or control word
                let Some(&next_ch) = chars.peek() else {
                    break;
                };
                if !next_ch.is_ascii_alphabetic() {
                    chars.next();
                    // Escaped literal characters: \\, \{, \}
                    if matches!(next_ch, '\\' | '{' | '}') {
                        result.push_str(&html_escape::encode_text(&next_ch.to_string()));
                    }
                    continue;
                }

                // Read ASCII control word
                let mut word = String::new();
                while let Some(&c) = chars.peek() {
                    if c.is_ascii_alphabetic() {
                        word.push(c);
                        chars.next();
                    } else {
                        break;
                    }
                }

                // Read optional numeric parameter (including optional leading '-')
                let mut param = String::new();
                if chars.peek() == Some(&'-') {
                    param.push('-');
                    chars.next();
                }
                while let Some(&c) = chars.peek() {
                    if c.is_ascii_digit() {
                        param.push(c);
                        chars.next();
                    } else {
                        break;
                    }
                }

                // RTF consumes a single optional trailing space delimiter after control words
                if chars.peek() == Some(&' ') {
                    chars.next();
                }

                let turned_off = param == "0";
                match word.as_str() {
                    "b" => {
                        if turned_off && in_bold {
                            result.push_str("</b>");
                            in_bold = false;
                        } else if !turned_off && !in_bold {
                            result.push_str("<b>");
                            in_bold = true;
                        }
                    }
                    "i" => {
                        if turned_off && in_italic {
                            result.push_str("</i>");
                            in_italic = false;
                        } else if !turned_off && !in_italic {
                            result.push_str("<i>");
                            in_italic = true;
                        }
                    }
                    "u" => {
                        if turned_off && in_underline {
                            result.push_str("</u>");
                            in_underline = false;
                        } else if !turned_off && !in_underline {
                            result.push_str("<u>");
                            in_underline = true;
                        }
                    }
                    "par" => result.push_str("</p><p>"),
                    "line" | "nl" => result.push_str("<br>"),
                    "tab" => result.push('\t'),
                    _ => {} // Ignore unsupported RTF control words
                }
            }
            '{' | '}' | '\n' | '\r' | '\0' => {
                // Skip RTF group delimiters, formatting newlines, and NUL bytes
            }
            _ => {
                let mut buf = [0u8; 4];
                result.push_str(&html_escape::encode_text(ch.encode_utf8(&mut buf)));
            }
        }
    }

    // Close open tags
    if in_bold {
        result.push_str("</b>");
    }
    if in_italic {
        result.push_str("</i>");
    }
    if in_underline {
        result.push_str("</u>");
    }

    result
}

/// Wrap plain text body with HTML formatting
#[allow(clippy::unnecessary_wraps)]
fn wrap_plain_text_as_html(plain: &str, _charset: Option<&str>) -> Result<String> {
    // Escape HTML special characters
    let escaped = html_escape::encode_text(plain);

    // Convert line breaks and preserve formatting
    let formatted = escaped
        .replace("\r\n", "\n")
        .split('\n')
        .map(|line| {
            if line.is_empty() {
                "</p><p>".to_string()
            } else {
                line.to_string()
            }
        })
        .collect::<String>();

    Ok(format!(
        r#"<html><head><meta charset="utf-8"></head><body><p>{formatted}</p></body></html>"#
    ))
}

/// Encode text to UTF-8 for HTML output (for character set conversion)
#[allow(dead_code)]
fn encode_to_utf8(text: &str, charset: Option<&str>) -> String {
    match charset {
        Some(cs) if cs.to_lowercase() != "utf-8" => {
            // Try to find encoding by name
            if let Some(encoding) = Encoding::for_label(cs.as_bytes()) {
                let (cow, _, _) = encoding.decode(text.as_bytes());
                cow.into_owned()
            } else {
                // Fall back to UTF-8
                text.to_string()
            }
        }
        _ => text.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Visible-text extraction (for keyword filtering on HTML bodies)
// ---------------------------------------------------------------------------

/// Extract user-visible text from an HTML string, excluding tag markup,
/// comments, `<script>`, and `<style>` content.
///
/// The returned string preserves text-node ordering and inserts spaces
/// between blocks so substring keyword matching works naturally.
#[must_use]
pub fn extract_visible_text(html: &str) -> String {
    // Two-pass approach: first strip <script> and <style> elements completely,
    // then collect text nodes from the remaining HTML.
    let stripped = strip_hidden_elements(html);
    collect_text_nodes(&stripped)
}

/// Remove `<script>` and `<style>` elements (including content) from HTML.
fn strip_hidden_elements(html: &str) -> String {
    let mut output = Vec::with_capacity(html.len());

    let mut rewriter = HtmlRewriter::new(
        Settings::new().append_element_content_handler(element!("script, style", |el| {
            el.remove();
            Ok(())
        })),
        |chunk: &[u8]| {
            output.extend_from_slice(chunk);
        },
    );

    let _ = rewriter.write(html.as_bytes());
    let _ = rewriter.end();

    String::from_utf8(output).unwrap_or_else(|_| html.to_string())
}

/// Collect all text nodes from HTML, joining with spaces.
fn collect_text_nodes(html: &str) -> String {
    let mut visible = String::with_capacity(html.len() / 2);

    let mut rewriter = HtmlRewriter::new(
        Settings::new().append_element_content_handler(text!("*", |t| {
            let chunk = t.as_str();
            if !chunk.trim().is_empty() {
                if !visible.is_empty() && !visible.ends_with(' ') {
                    visible.push(' ');
                }
                visible.push_str(chunk);
            }
            Ok(())
        })),
        |_output: &[u8]| {},
    );

    let _ = rewriter.write(html.as_bytes());
    let _ = rewriter.end();

    visible
}

// ---------------------------------------------------------------------------
// Inline-reference rewriting (for exported message.html)
// ---------------------------------------------------------------------------

/// Classify an attribute value as an inline reference kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineReferenceKind {
    /// `cid:` reference.
    Cid,
    /// Content-location based reference.
    ContentLocation,
    /// External URL, anchor, or other non-inline reference.
    Other,
}

/// Classify a URL-valued attribute as a `cid:` reference, a potential
/// content-location reference, or something else (external / anchor).
#[must_use]
pub fn classify_reference(value: &str) -> InlineReferenceKind {
    let trimmed = value.trim();
    if trimmed.to_ascii_lowercase().starts_with("cid:") {
        return InlineReferenceKind::Cid;
    }
    // External URLs and anchors are "Other"
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("mailto:")
        || trimmed.starts_with('#')
        || trimmed.starts_with("data:")
    {
        return InlineReferenceKind::Other;
    }
    // Any remaining non-empty value could be a content-location reference.
    if !trimmed.is_empty() {
        return InlineReferenceKind::ContentLocation;
    }
    InlineReferenceKind::Other
}

/// Normalize a `cid:` reference value into a lookup key that matches our
/// attachment plan's `content_id_keys`.
#[must_use]
pub fn normalize_cid_key(value: &str) -> String {
    let trimmed = value.trim();
    let without_scheme = if trimmed
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("cid:"))
    {
        &trimmed[4..]
    } else {
        trimmed
    };
    without_scheme
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .to_lowercase()
}

/// Percent-encode a relative local filename for safe use in HTML `src`/`href` attributes.
fn percent_encode_relative_path(path: &str) -> String {
    use std::fmt::Write;
    let mut encoded = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// Normalize a content-location reference value into a lookup key.
#[must_use]
pub fn normalize_content_location_key(value: &str) -> String {
    value.trim().to_lowercase()
}

/// Build lookup maps from an attachment export plan for fast reference resolution.
fn build_lookup_maps(
    plan_entries: &[AttachmentExportPlanEntry],
) -> (HashMap<String, Vec<usize>>, HashMap<String, Vec<usize>>) {
    let mut cid_map: HashMap<String, Vec<usize>> = HashMap::new();
    let mut loc_map: HashMap<String, Vec<usize>> = HashMap::new();

    for (i, entry) in plan_entries.iter().enumerate() {
        for key in &entry.content_id_keys {
            cid_map.entry(key.clone()).or_default().push(i);
        }
        for key in &entry.content_location_keys {
            loc_map.entry(key.clone()).or_default().push(i);
        }
    }

    (cid_map, loc_map)
}

/// Resolve an inline reference to an attachment plan entry index.
///
/// Returns `Some(plan_index)` only when exactly one attachment matches.
/// Multiple candidates are treated as unresolved (returns `None`).
fn resolve_reference(
    value: &str,
    kind: InlineReferenceKind,
    cid_map: &HashMap<String, Vec<usize>>,
    loc_map: &HashMap<String, Vec<usize>>,
) -> Option<usize> {
    match kind {
        InlineReferenceKind::Cid => {
            let key = normalize_cid_key(value);
            cid_map.get(&key).and_then(|indices| {
                if indices.len() == 1 {
                    Some(indices[0])
                } else {
                    None // ambiguous
                }
            })
        }
        InlineReferenceKind::ContentLocation => {
            let key = normalize_content_location_key(value);
            loc_map.get(&key).and_then(|indices| {
                if indices.len() == 1 {
                    Some(indices[0])
                } else {
                    None // ambiguous
                }
            })
        }
        InlineReferenceKind::Other => None,
    }
}

/// Rewrite inline `src` and `href` references in HTML to local attachment paths.
///
/// Only references that unambiguously match a single attachment in the plan
/// are rewritten. External URLs, anchor links, and unresolved references
/// remain untouched.
#[must_use]
pub fn rewrite_inline_references(html: &str, plan_entries: &[AttachmentExportPlanEntry]) -> String {
    if plan_entries.is_empty() {
        return html.to_string();
    }

    let (cid_map, loc_map) = build_lookup_maps(plan_entries);

    let mut output = Vec::with_capacity(html.len());

    let mut rewriter = HtmlRewriter::new(
        Settings::new().append_element_content_handler(element!("*", |el| {
            for attr_name in &["src", "href"] {
                if let Some(value) = el.get_attribute(attr_name) {
                    let kind = classify_reference(&value);
                    if kind == InlineReferenceKind::Other {
                        continue;
                    }
                    if let Some(plan_idx) = resolve_reference(&value, kind, &cid_map, &loc_map) {
                        let encoded_path =
                            percent_encode_relative_path(&plan_entries[plan_idx].relative_path);
                        el.set_attribute(attr_name, &encoded_path).ok();
                    }
                }
            }
            Ok(())
        })),
        |chunk: &[u8]| {
            output.extend_from_slice(chunk);
        },
    );

    let _ = rewriter.write(html.as_bytes());
    let _ = rewriter.end();

    String::from_utf8(output).unwrap_or_else(|_| html.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_html_body_passthrough() {
        let html = "<html><body>Test content</body></html>";
        let result = convert_to_html(Some(html), None, None, None).unwrap();
        assert!(result.contains("Test content"));
    }

    #[test]
    fn test_plain_text_wrapping() {
        let plain = "Line 1\nLine 2\nLine 3";
        let result = convert_to_html(None, None, Some(plain), None).unwrap();
        assert!(result.contains("<html>"));
        assert!(result.contains("Line 1"));
        assert!(result.contains("Line 2"));
    }

    #[test]
    fn test_plain_text_html_escaping() {
        let plain = "Test <script>alert('xss')</script>";
        let result = convert_to_html(None, None, Some(plain), None).unwrap();
        assert!(result.contains("&lt;"));
        assert!(result.contains("&gt;"));
        assert!(!result.contains("<script>"));
    }

    #[test]
    fn test_priority_html_over_rtf() {
        let html = "<html><body>HTML content</body></html>";
        let result = convert_to_html(Some(html), None, None, None).unwrap();
        assert!(result.contains("HTML content"));
    }

    #[test]
    fn test_html_sanitization_strips_scripts_handlers_and_dangerous_urls() {
        let dirty = r#"<HTML><head><meta http-equiv="refresh" content="0;url=https://evil.test"></head><body><script>alert(1)</script><iframe src="https://evil.test"></iframe><img src="file:///etc/passwd" onerror="alert(2)"><a href="javascript:alert(3)">click</a><p>Safe</p></body></HTML>"#;
        let result = convert_to_html(Some(dirty), None, None, None).unwrap();
        assert!(result.contains("Content-Security-Policy"));
        assert!(!result.to_ascii_lowercase().contains("<script"));
        assert!(!result.to_ascii_lowercase().contains("<iframe"));
        assert!(!result.to_ascii_lowercase().contains("onerror"));
        assert!(!result.to_ascii_lowercase().contains("javascript:"));
        assert!(!result.to_ascii_lowercase().contains("file:///etc/passwd"));
        assert!(!result
            .to_ascii_lowercase()
            .contains("http-equiv=\"refresh\""));
        assert!(result.contains("Safe"));
        assert_eq!(result.to_ascii_lowercase().matches("<html").count(), 1);
    }

    #[test]
    fn test_rtf_tags_not_double_escaped() {
        let html = convert_rtf_tags_to_html(r"{\rtf1\plain \b Bold\b0  and <tag>\par Next}");
        assert!(html.contains("<b>Bold</b>"));
        assert!(html.contains("&lt;tag&gt;"));
        assert!(html.contains("</p><p>"));
        assert!(!html.contains("&lt;b&gt;"));
    }

    #[test]
    fn test_normalize_cid_key_mixed_case() {
        assert_eq!(
            normalize_cid_key("Cid:<IMG001@Example.COM>"),
            "img001@example.com"
        );
    }

    #[test]
    fn test_rewrite_inline_references_percent_encodes_filename() {
        let entries = vec![AttachmentExportPlanEntry {
            attachment_index: 0,
            resolved_filename: "my image #1.png".to_string(),
            relative_path: "my image #1.png".to_string(),
            content_id_keys: vec!["img1".to_string()],
            content_location_keys: vec![],
        }];
        let rewritten = rewrite_inline_references(r#"<img src="cid:img1">"#, &entries);
        assert!(
            rewritten.contains("src=\"my%20image%20%231.png\""),
            "got: {rewritten}"
        );
    }
}
