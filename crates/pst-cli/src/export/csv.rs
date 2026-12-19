//! CSV export functionality for PST message metadata
//!
//! Generates a CSV summary file (emails.csv) with one row per processed message.

use crate::error::Result;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

/// CSV exporter managing spreadsheet generation
pub struct CsvExporter {
    writer: csv::Writer<BufWriter<File>>,
    rows_written: usize,
}

#[allow(clippy::missing_fields_in_debug)]
impl std::fmt::Debug for CsvExporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CsvExporter")
            .field("rows_written", &self.rows_written)
            .finish()
    }
}

/// Data for a single CSV row
#[derive(Debug, Clone)]
pub struct CsvRow {
    /// Message sequence number (1-based, zero-padded to 5 digits on output)
    pub sequence_number: u32,
    /// Email subject line
    pub subject: String,
    /// Sender display name and/or address
    pub from: String,
    /// To recipients (comma-separated)
    pub to: String,
    /// Delivery date in ISO-like format
    pub date: String,
    /// Message-ID header value
    pub message_id: String,
    /// Whether this message is a duplicate of a previously seen message
    pub is_duplicate: bool,
    /// Number of distinct keywords matched in subject and body
    pub keyword_count: usize,
    /// Number of distinct email addresses matched in From/To/CC/BCC fields
    pub email_match_count: usize,
    /// Message size in bytes
    pub size: u64,
    /// Number of attachments on the message
    pub attachment_count: usize,
    /// Conversation folder sequence (e.g. 00001) or empty string
    pub conv_number: String,
    /// Name of the originating PST store file
    pub pst_store_name: String,
    /// Export error indicator: 0 = success, 1 = export error
    pub error: u8,
}

impl CsvExporter {
    /// Create a new CSV exporter, writing to the specified path
    ///
    /// # Errors
    ///
    /// Returns an error if the output file cannot be created.
    pub fn new(path: impl AsRef<Path>) -> Result<Self> {
        let file = File::create(path)?;
        let writer = csv::Writer::from_writer(BufWriter::new(file));
        Ok(Self {
            writer,
            rows_written: 0,
        })
    }

    /// Write the CSV header row
    ///
    /// # Errors
    ///
    /// Returns an error on I/O failure when writing to the underlying file.
    pub fn write_header(&mut self) -> Result<()> {
        self.writer
            .write_record([
                "SequenceNumber",
                "Subject",
                "From",
                "To",
                "Date",
                "MessageId",
                "IsDuplicate",
                "KeywordCount",
                "EmailMatchCount",
                "Size",
                "AttachmentCount",
                "ConvNumber",
                "PST-StoreName",
                "Error",
            ])
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(())
    }

    /// Write a data row to the CSV
    ///
    /// # Errors
    ///
    /// Returns an error on I/O failure when writing to the underlying file.
    pub fn write_row(&mut self, row: &CsvRow) -> Result<()> {
        let seq = row.sequence_number.to_string();
        let subject = neutralize_csv_formula(&row.subject);
        let from = neutralize_csv_formula(&row.from);
        let to = neutralize_csv_formula(&row.to);
        let date = neutralize_csv_formula(&row.date);
        let message_id = neutralize_csv_formula(&row.message_id);
        let is_dup = row.is_duplicate.to_string();
        let kw_count = row.keyword_count.to_string();
        let em_count = row.email_match_count.to_string();
        let size = row.size.to_string();
        let att_count = row.attachment_count.to_string();
        let pst_store_name = neutralize_csv_formula(&row.pst_store_name);
        let error = row.error.to_string();

        self.writer
            .write_record([
                seq.as_str(),
                subject.as_ref(),
                from.as_ref(),
                to.as_ref(),
                date.as_ref(),
                message_id.as_ref(),
                is_dup.as_str(),
                kw_count.as_str(),
                em_count.as_str(),
                size.as_str(),
                att_count.as_str(),
                row.conv_number.as_str(),
                pst_store_name.as_ref(),
                error.as_str(),
            ])
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        self.rows_written += 1;
        Ok(())
    }

    /// Get the number of rows written (excluding header)
    #[must_use]
    pub fn rows_written(&self) -> usize {
        self.rows_written
    }

    /// Flush any buffered data to disk
    ///
    /// # Errors
    ///
    /// Returns an error on I/O failure when flushing the buffer.
    pub fn flush(&mut self) -> Result<()> {
        self.writer.flush()?;
        Ok(())
    }
}

/// Neutralize spreadsheet formula injection by prefixing risky leading characters with `'`.
fn neutralize_csv_formula(field: &str) -> std::borrow::Cow<'_, str> {
    if field.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        std::borrow::Cow::Owned(format!("'{field}"))
    } else {
        std::borrow::Cow::Borrowed(field)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_neutralize_csv_formula() {
        assert_eq!(neutralize_csv_formula("normal"), "normal");
        assert_eq!(
            neutralize_csv_formula("=cmd|'/C calc'!A0"),
            "'=cmd|'/C calc'!A0"
        );
        assert_eq!(neutralize_csv_formula("+123"), "'+123");
        assert_eq!(neutralize_csv_formula("-123"), "'-123");
        assert_eq!(neutralize_csv_formula("@SUM(A1)"), "'@SUM(A1)");
    }
}
