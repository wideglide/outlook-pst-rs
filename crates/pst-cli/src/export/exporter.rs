//! PST message exporter
//!
//! Handles reading PST message data and writing exported HTML files.

use super::html::convert_to_html;
use super::metadata::{format_metadata, sanitize_filename};
use crate::error::Result;
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

/// Represents a message to be exported
#[derive(Debug, Clone)]
pub struct MessageData {
    /// Email subject line
    pub subject: String,
    /// Sender email address
    pub from: String,
    /// Primary recipients
    pub to: Vec<String>,
    /// Carbon copy recipients
    pub cc: Vec<String>,
    /// Blind carbon copy recipients
    pub bcc: Vec<String>,
    /// Message date
    pub date: String,
    /// Message-ID header
    pub message_id: Option<String>,
    /// HTML body content
    pub body_html: Option<String>,
    /// Compressed RTF body
    pub body_rtf: Option<Vec<u8>>,
    /// Plain text body
    pub body_plain: Option<String>,
    /// Internal folder path
    pub folder_path: String,
    /// Message attachments
    pub attachments: Vec<Attachment>,
    /// Full message headers
    pub headers: Option<String>,
    /// Message size in bytes
    pub size_bytes: Option<u64>,
    /// Message flags (read, flagged, etc.)
    pub flags: Vec<String>,
    /// Whether this message is a draft/unsent item
    pub is_draft: bool,
    /// Canonical conversation id (`PidTagConversationId`, 16 bytes) when present
    pub conversation_id: Option<Vec<u8>>,
    /// Raw conversation index bytes (`PidTagConversationIndex`) when present
    pub conversation_index: Option<Vec<u8>>,
}

/// Represents an email attachment
#[derive(Debug, Clone)]
pub struct Attachment {
    /// Attachment filename
    pub filename: String,
    /// Attachment binary data
    pub data: Vec<u8>,
    /// MIME type (if available)
    pub content_type: Option<String>,
    /// `PidTagAttachContentId` for `cid:` inline reference matching
    pub content_id: Option<String>,
    /// `PidTagAttachContentLocation` for content-location inline reference matching
    pub content_location: Option<String>,
}

/// Deterministic plan for exporting one message's attachments.
///
/// Built once before writing `message.html` so that inline-reference rewriting
/// and file output share the same resolved filenames.
#[derive(Debug, Clone)]
pub struct AttachmentExportPlan {
    /// Ordered entries, one per attachment.
    pub entries: Vec<AttachmentExportPlanEntry>,
}

/// A single entry in the attachment export plan.
#[derive(Debug, Clone)]
pub struct AttachmentExportPlanEntry {
    /// Index into the original `MessageData.attachments` vec.
    pub attachment_index: usize,
    /// Sanitized, collision-resolved filename that will be written to disk.
    pub resolved_filename: String,
    /// Relative path from `message.html` to this file (same directory).
    pub relative_path: String,
    /// Normalized content-id lookup keys (lowercase, angle brackets stripped).
    pub content_id_keys: Vec<String>,
    /// Normalized content-location lookup keys (lowercase).
    pub content_location_keys: Vec<String>,
}

/// Export filenames that attachments must never overwrite.
const RESERVED_EXPORT_FILENAMES: &[&str] = &["message.html", "metadata.txt", "headers.txt"];

/// Build a deterministic attachment export plan from a message's attachments.
///
/// Applies filename sanitization, reserves core export filenames
/// (`message.html`, `metadata.txt`, `headers.txt`), and resolves collisions
/// case-insensitively with numeric suffixes so HTML rewriting and file output
/// always agree on unique filenames.
#[must_use]
pub fn build_attachment_plan(attachments: &[Attachment]) -> AttachmentExportPlan {
    let mut entries = Vec::with_capacity(attachments.len());
    let mut used_filenames: HashSet<String> = RESERVED_EXPORT_FILENAMES
        .iter()
        .map(|name| name.to_ascii_lowercase())
        .collect();

    for (idx, attachment) in attachments.iter().enumerate() {
        let base_filename = sanitize_filename(&attachment.filename);
        let mut filename = base_filename.clone();

        // Loop until we find a truly unused filename (case-insensitive for macOS/Windows).
        if used_filenames.contains(&filename.to_ascii_lowercase()) {
            let mut count: u32 = 2;
            loop {
                let candidate = if let Some(dot_pos) = base_filename.rfind('.') {
                    let (name, ext) = base_filename.split_at(dot_pos);
                    format!("{name}_{count}{ext}")
                } else {
                    format!("{base_filename}_{count}")
                };
                if !used_filenames.contains(&candidate.to_ascii_lowercase()) {
                    filename = candidate;
                    break;
                }
                count += 1;
            }
        }
        used_filenames.insert(filename.to_ascii_lowercase());

        let relative_path = filename.clone();

        // Normalize content_id: strip angle brackets, lowercase
        let content_id_keys = attachment
            .content_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|cid| {
                let normalized = cid
                    .trim()
                    .trim_start_matches('<')
                    .trim_end_matches('>')
                    .to_lowercase();
                vec![normalized]
            })
            .unwrap_or_default();

        // Normalize content_location: lowercase
        let content_location_keys = attachment
            .content_location
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|loc| vec![loc.trim().to_lowercase()])
            .unwrap_or_default();

        entries.push(AttachmentExportPlanEntry {
            attachment_index: idx,
            resolved_filename: filename,
            relative_path,
            content_id_keys,
            content_location_keys,
        });
    }

    AttachmentExportPlan { entries }
}

impl MessageData {
    /// Create an example message for testing
    #[cfg(test)]
    #[must_use]
    pub fn example() -> Self {
        Self {
            subject: "Test Message".to_string(),
            from: "sender@example.com".to_string(),
            to: vec!["recipient@example.com".to_string()],
            cc: vec![],
            bcc: vec![],
            date: "2026-02-05T10:00:00Z".to_string(),
            message_id: Some("test@example.com".to_string()),
            body_html: Some("<p>This is a test message</p>".to_string()),
            body_rtf: None,
            body_plain: None,
            folder_path: "Inbox".to_string(),
            attachments: vec![],
            headers: None,
            size_bytes: Some(1024),
            flags: vec![],
            is_draft: false,
            conversation_id: None,
            conversation_index: None,
        }
    }
}

/// Exporter for writing message files to disk
pub struct MessageExporter {
    /// Base output directory
    pub output_dir: PathBuf,
}

impl MessageExporter {
    /// Create a new message exporter
    #[must_use]
    pub fn new(output_dir: PathBuf) -> Self {
        Self { output_dir }
    }

    /// Export a message to the specified numbered directory
    /// If `is_duplicate` is true, exports to duplicates/ subdirectory
    ///
    /// When `attachment_plan` is provided and the message has an HTML body,
    /// inline `cid:` and content-location references are rewritten to the
    /// corresponding local attachment filenames from the plan.
    ///
    /// # Errors
    ///
    /// Returns an error if the output directory cannot be created or the HTML file cannot be written.
    pub fn export_message(
        &self,
        message: &MessageData,
        sequence_number: u32,
        is_duplicate: bool,
        conversation_folder: Option<&str>,
        attachment_plan: Option<&AttachmentExportPlan>,
    ) -> Result<PathBuf> {
        let message_dir = self.message_dir(sequence_number, is_duplicate, conversation_folder);

        // Create directory
        fs::create_dir_all(&message_dir).map_err(|_e| {
            crate::error::Error::Export(crate::error::ExportError::OutputConflict(
                message_dir.clone(),
            ))
        })?;

        let html_content = render_message_html(message, attachment_plan);

        // Write message.html file
        let html_path = message_dir.join("message.html");
        fs::write(&html_path, html_content).map_err(|e| {
            crate::error::Error::Export(crate::error::ExportError::MessageFailed(
                sequence_number,
                format!("Failed to write message.html: {e}"),
            ))
        })?;

        Ok(html_path)
    }

    /// Write metadata file for a message (optional)
    ///
    /// # Errors
    ///
    /// Returns an error if the metadata file cannot be written.
    pub fn write_metadata(
        &self,
        message: &MessageData,
        sequence_number: u32,
        is_duplicate: bool,
        conversation_folder: Option<&str>,
        keywords_found: &[String],
        emails_found: &[String],
    ) -> Result<()> {
        let metadata_path = self
            .message_dir(sequence_number, is_duplicate, conversation_folder)
            .join("metadata.txt");

        let metadata_content = format_metadata(message, keywords_found, emails_found);

        fs::write(&metadata_path, metadata_content).map_err(|e| {
            crate::error::Error::Export(crate::error::ExportError::MessageFailed(
                sequence_number,
                format!("Failed to write metadata: {e}"),
            ))
        })?;

        Ok(())
    }

    /// Export attachments for a message using a pre-computed plan.
    ///
    /// # Errors
    ///
    /// Returns an error if an attachment file cannot be written.
    pub fn write_attachments(
        &self,
        message: &MessageData,
        sequence_number: u32,
        is_duplicate: bool,
        conversation_folder: Option<&str>,
        plan: &AttachmentExportPlan,
    ) -> Result<()> {
        if message.attachments.is_empty() {
            return Ok(());
        }

        let message_dir = self.message_dir(sequence_number, is_duplicate, conversation_folder);

        for entry in &plan.entries {
            let attachment = &message.attachments[entry.attachment_index];
            let attachment_path = message_dir.join(&entry.resolved_filename);
            fs::write(&attachment_path, &attachment.data).map_err(|e| {
                crate::error::Error::Export(crate::error::ExportError::MessageFailed(
                    sequence_number,
                    format!(
                        "Failed to write attachment {}: {e}",
                        entry.resolved_filename
                    ),
                ))
            })?;
        }

        Ok(())
    }

    /// Write message headers to headers.txt (optional)
    ///
    /// # Errors
    ///
    /// Returns an error if the headers file cannot be written.
    pub fn write_headers(
        &self,
        message: &MessageData,
        sequence_number: u32,
        is_duplicate: bool,
        conversation_folder: Option<&str>,
    ) -> Result<()> {
        let headers_path = self
            .message_dir(sequence_number, is_duplicate, conversation_folder)
            .join("headers.txt");

        let headers_content = message.headers.as_deref().unwrap_or("No headers available");

        fs::write(&headers_path, headers_content).map_err(|e| {
            crate::error::Error::Export(crate::error::ExportError::MessageFailed(
                sequence_number,
                format!("Failed to write headers: {e}"),
            ))
        })?;

        Ok(())
    }

    fn message_dir(
        &self,
        sequence_number: u32,
        is_duplicate: bool,
        conversation_folder: Option<&str>,
    ) -> PathBuf {
        let seq_str = format!("{sequence_number:05}");
        let mut dir = self.output_dir.clone();

        if is_duplicate {
            dir.push("duplicates");
        }

        if let Some(folder) = conversation_folder {
            dir.push(folder);
        }

        dir.push(seq_str);
        dir
    }
}

/// Render a [`MessageData`] value into a complete, sanitized HTML document
/// with its metadata header block injected.
pub(crate) fn render_message_html(
    message: &MessageData,
    attachment_plan: Option<&AttachmentExportPlan>,
) -> String {
    let body_html = convert_to_html(
        message.body_html.as_deref(),
        message.body_rtf.as_deref(),
        message.body_plain.as_deref(),
        None,
    )
    .unwrap_or_else(|_| {
        r"<html><body><p>Error converting message body</p></body></html>".to_string()
    });

    let body_html = match attachment_plan {
        Some(plan) if !plan.entries.is_empty() => {
            super::html::rewrite_inline_references(&body_html, &plan.entries)
        }
        _ => body_html,
    };

    inject_message_header(&body_html, message)
}

/// Build an HTML header block with message metadata and inject it after `<body>`.
fn inject_message_header(html: &str, message: &MessageData) -> String {
    use html_escape::encode_text;
    use std::fmt::Write;

    let mut header = String::from(
        r#"<div style="font-family:system-ui,-apple-system,Segoe UI,Roboto,Ubuntu,Arial,sans-serif;font-size:14px;border-bottom:3px solid #ccc;padding-bottom:8px;margin-bottom:12px;">"#,
    );

    let _ = writeln!(
        header,
        "<b>Subject:</b> {}<br>",
        encode_text(&message.subject)
    );
    let _ = writeln!(header, "<b>From:</b> {}<br>", encode_text(&message.from));
    let _ = writeln!(header, "<b>Date:</b> {}<br>", encode_text(&message.date));
    let _ = writeln!(
        header,
        "<b>To:</b> {}<br>",
        encode_text(&message.to.join("; "))
    );

    if !message.cc.is_empty() {
        let _ = writeln!(
            header,
            "<b>CC:</b> {}<br>",
            encode_text(&message.cc.join("; "))
        );
    }
    if !message.bcc.is_empty() {
        let _ = writeln!(
            header,
            "<b>BCC:</b> {}<br>",
            encode_text(&message.bcc.join("; "))
        );
    }

    header.push_str("</div>\n");

    // Insert as the first child of the real <body> element via lol_html so
    // occurrences of "<body" inside comments or scripts are ignored.
    let mut injected = false;
    let mut output = Vec::with_capacity(html.len() + header.len());
    let mut rewriter = lol_html::HtmlRewriter::new(
        lol_html::Settings::new().append_element_content_handler(lol_html::element!(
            "body",
            |el| {
                if !injected {
                    injected = true;
                    el.prepend(&header, lol_html::html_content::ContentType::Html);
                }
                Ok(())
            }
        )),
        |chunk: &[u8]| {
            output.extend_from_slice(chunk);
        },
    );

    let _ = rewriter.write(html.as_bytes());
    let _ = rewriter.end();

    if injected {
        if let Ok(result) = String::from_utf8(output) {
            return result;
        }
    }

    // Fallback: prepend header inside a wrapper
    format!(
        r#"<html><head><meta charset="utf-8"></head><body>
{header}{html}</body></html>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_export_message_creates_directory() {
        let temp_dir = TempDir::new().unwrap();
        let exporter = MessageExporter::new(temp_dir.path().to_path_buf());
        let message = MessageData::example();

        let result = exporter.export_message(&message, 1, false, None, None);
        assert!(result.is_ok());

        let message_dir = temp_dir.path().join("00001");
        assert!(message_dir.exists());
    }

    #[test]
    fn test_export_message_writes_html() {
        let temp_dir = TempDir::new().unwrap();
        let exporter = MessageExporter::new(temp_dir.path().to_path_buf());
        let message = MessageData::example();

        exporter
            .export_message(&message, 1, false, None, None)
            .unwrap();

        let html_path = temp_dir.path().join("00001").join("message.html");
        assert!(html_path.exists());

        let content = fs::read_to_string(&html_path).unwrap();
        assert!(content.contains("test message") || content.contains("Test"));
    }

    #[test]
    fn test_write_metadata() {
        let temp_dir = TempDir::new().unwrap();
        let exporter = MessageExporter::new(temp_dir.path().to_path_buf());
        let message = MessageData::example();

        exporter
            .export_message(&message, 1, false, None, None)
            .unwrap();
        exporter
            .write_metadata(
                &message,
                1,
                false,
                None,
                &["keyword1".to_string()],
                &["test@example.com".to_string()],
            )
            .unwrap();

        let metadata_path = temp_dir.path().join("00001").join("metadata.txt");
        assert!(metadata_path.exists());

        let content = fs::read_to_string(&metadata_path).unwrap();
        assert!(content.contains("Test Message"));
        assert!(content.contains("keyword1"));
    }

    #[test]
    fn test_build_attachment_plan_reserves_core_filenames_and_handles_chains() {
        let make = |name: &str| Attachment {
            filename: name.to_string(),
            data: vec![1],
            content_type: None,
            content_id: None,
            content_location: None,
        };
        let attachments = vec![
            make("message.html"),
            make("doc_2.pdf"),
            make("doc.pdf"),
            make("doc.pdf"),
        ];
        let plan = build_attachment_plan(&attachments);
        let names: Vec<&str> = plan
            .entries
            .iter()
            .map(|e| e.resolved_filename.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["message_2.html", "doc_2.pdf", "doc.pdf", "doc_3.pdf"]
        );
    }

    #[test]
    fn test_inject_message_header_ignores_commented_body_tag() {
        let html = "<html><!-- <body>fake</body> --><body><p>Real</p></body></html>";
        let msg = MessageData::example();
        let injected = inject_message_header(html, &msg);
        let comment_end = injected.find("-->").unwrap();
        let header_pos = injected.find("<b>Subject:</b>").unwrap();
        assert!(
            header_pos > comment_end,
            "header injected inside comment: {injected}"
        );
    }
}
