//! Metadata extraction and formatting
//!
//! Handles extracting and formatting message metadata to metadata.txt files.

use crate::error::Result;
use crate::export::exporter::MessageData;
use std::fmt::Write;
use std::fs;
use std::path::Path;

/// Extract and format metadata from a message
#[must_use]
pub fn format_metadata(
    message: &MessageData,
    keywords_found: &[String],
    emails_found: &[String],
) -> String {
    let mut output = String::new();

    // Subject
    let _ = writeln!(output, "Subject: {}", message.subject);

    // From
    let _ = writeln!(output, "From: {}", message.from);

    // To
    if message.to.is_empty() {
        output.push_str("To: N/A\n");
    } else {
        let _ = writeln!(output, "To: {}", message.to.join("; "));
    }

    // CC
    if message.cc.is_empty() {
        output.push_str("CC: N/A\n");
    } else {
        let _ = writeln!(output, "CC: {}", message.cc.join("; "));
    }

    // BCC
    if message.bcc.is_empty() {
        output.push_str("BCC: N/A\n");
    } else {
        let _ = writeln!(output, "BCC: {}", message.bcc.join("; "));
    }

    // Date
    let _ = writeln!(output, "Date: {}", message.date);

    // Message-ID
    let _ = writeln!(
        output,
        "Message-ID: {}",
        message.message_id.as_deref().unwrap_or("N/A")
    );

    if let Some(conversation_id) = &message.conversation_id {
        let hex_id = encode_hex_lower(conversation_id);
        let _ = writeln!(output, "ConversationId: {hex_id}");
    }

    if let Some(conversation_index) = &message.conversation_index {
        let hex_index = encode_hex_lower(conversation_index);
        let _ = writeln!(output, "ConversationIndex: {hex_index}");
    }

    // Folder
    let _ = writeln!(output, "Folder: {}", message.folder_path);

    // Size
    if let Some(size) = message.size_bytes {
        let _ = writeln!(output, "Size: {size} bytes");
    } else {
        output.push_str("Size: N/A\n");
    }

    // Attachments
    if message.attachments.is_empty() {
        output.push_str("Attachments: none\n");
    } else {
        let attachment_names: Vec<&str> = message
            .attachments
            .iter()
            .map(|a| a.filename.as_str())
            .collect();
        let _ = writeln!(
            output,
            "Attachments: {} (files: {})",
            attachment_names.len(),
            attachment_names.join(", ")
        );
    }

    // Flags
    if message.flags.is_empty() {
        output.push_str("Flags: none\n");
    } else {
        let _ = writeln!(output, "Flags: {}", message.flags.join(", "));
    }

    // Keywords (if any)
    if keywords_found.is_empty() {
        output.push_str("Keywords: none\n");
    } else {
        let _ = writeln!(output, "Keywords: {}", keywords_found.join(", "));
    }

    // Email matches (if any)
    if emails_found.is_empty() {
        output.push_str("Email Matches: none\n");
    } else {
        let _ = writeln!(output, "Email Matches: {}", emails_found.join(", "));
    }

    output
}

fn encode_hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Write metadata file to disk
///
/// # Errors
///
/// Returns an error if the file cannot be written to disk.
pub fn write_metadata_file(output_path: &Path, metadata_content: &str) -> Result<()> {
    fs::write(output_path, metadata_content).map_err(|e| {
        crate::error::Error::Export(crate::error::ExportError::MessageFailed(
            0,
            format!("Failed to write metadata.txt: {e}"),
        ))
    })
}

/// Check whether a filename stem matches a Windows reserved device name.
fn is_windows_reserved_name(filename: &str) -> bool {
    let stem = filename.split('.').next().unwrap_or(filename);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Truncate a filename to at most `max_bytes` UTF-8 bytes while trying to preserve its extension.
fn truncate_filename_bytes(filename: &str, max_bytes: usize) -> String {
    if filename.len() <= max_bytes {
        return filename.to_string();
    }

    if let Some(dot_pos) = filename.rfind('.') {
        let ext = &filename[dot_pos..];
        if ext.len() < max_bytes / 2 {
            let max_stem = max_bytes - ext.len();
            let mut stem_end = max_stem;
            while stem_end > 0 && !filename.is_char_boundary(stem_end) {
                stem_end -= 1;
            }
            return format!("{}{}", &filename[..stem_end], ext);
        }
    }

    let mut end = max_bytes;
    while end > 0 && !filename.is_char_boundary(end) {
        end -= 1;
    }
    filename[..end].to_string()
}

/// Sanitize filename for filesystem safety
/// Replaces unsafe characters with underscores, guards Windows reserved names,
/// and caps filename length to 255 UTF-8 bytes.
#[must_use]
pub fn sanitize_filename(filename: &str) -> String {
    let mut sanitized = String::new();

    for ch in filename.chars() {
        match ch {
            // Unsafe filesystem characters
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0' => {
                sanitized.push('_');
            }
            // Control characters
            ch if ch.is_control() => {
                sanitized.push('_');
            }
            // Safe characters
            _ => {
                sanitized.push(ch);
            }
        }
    }

    // Trim leading/trailing dots and spaces (unsafe on some filesystems)
    sanitized = sanitized.trim_matches(|c| c == '.' || c == ' ').to_string();

    // If empty after sanitization, use default name
    if sanitized.is_empty() {
        return "attachment".to_string();
    }

    if is_windows_reserved_name(&sanitized) {
        sanitized = format!("_{sanitized}");
    }

    truncate_filename_bytes(&sanitized, 255)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_filename_basic() {
        assert_eq!(sanitize_filename("document.pdf"), "document.pdf");
        assert_eq!(sanitize_filename("my file.txt"), "my file.txt");
    }

    #[test]
    fn test_sanitize_filename_unsafe_chars() {
        assert_eq!(sanitize_filename("file/path.txt"), "file_path.txt");
        assert_eq!(sanitize_filename("file\\path.txt"), "file_path.txt");
        assert_eq!(sanitize_filename("file:name.txt"), "file_name.txt");
        assert_eq!(sanitize_filename("file*?.txt"), "file__.txt");
        assert_eq!(sanitize_filename("file<>name.txt"), "file__name.txt");
    }

    #[test]
    fn test_sanitize_filename_dots() {
        assert_eq!(sanitize_filename(".hidden"), "hidden");
        assert_eq!(sanitize_filename("file."), "file");
        assert_eq!(sanitize_filename("..."), "attachment");
    }

    #[test]
    fn test_sanitize_filename_empty() {
        assert_eq!(sanitize_filename(""), "attachment");
        assert_eq!(sanitize_filename("   "), "attachment");
    }

    #[test]
    fn test_sanitize_filename_windows_reserved_and_length() {
        assert_eq!(sanitize_filename("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_filename("nul"), "_nul");
        let long = format!("{}.pdf", "a".repeat(300));
        let sanitized = sanitize_filename(&long);
        assert!(sanitized.len() <= 255);
        assert!(sanitized.ends_with(".pdf"));
    }
}
