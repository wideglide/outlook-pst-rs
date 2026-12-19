//! Content hash generation for duplicate detection fallback

use sha2::{Digest, Sha256};
use std::fmt::Write;

/// Generate SHA-256 content hash from message fields
/// Used as fallback identifier when Message-ID is missing.
/// Each field is length-prefixed so boundary shifts cannot collide.
#[must_use]
pub fn generate_content_hash(
    subject: Option<&str>,
    date: Option<&str>,
    from: Option<&str>,
    body: Option<&str>,
) -> String {
    let mut hasher = Sha256::new();

    for field in [subject, date, from, body] {
        let bytes = field.unwrap_or("").as_bytes();
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    }

    // Return lowercase hex-encoded hash
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_content_hash_consistency() {
        let subject = Some("Test Subject");
        let date = Some("2024-01-15");
        let from = Some("sender@example.com");
        let body = Some("Message body");

        let hash1 = generate_content_hash(subject, date, from, body);
        let hash2 = generate_content_hash(subject, date, from, body);

        // Same input produces same hash
        assert_eq!(hash1, hash2);
        assert_eq!(hash1.len(), 64); // SHA-256 produces 64 hex characters
    }

    #[test]
    fn test_content_hash_different_messages() {
        let hash1 = generate_content_hash(
            Some("Subject 1"),
            Some("2024-01-15"),
            Some("sender@example.com"),
            Some("Body 1"),
        );

        let hash2 = generate_content_hash(
            Some("Subject 2"),
            Some("2024-01-15"),
            Some("sender@example.com"),
            Some("Body 1"),
        );

        // Different messages produce different hashes
        assert_ne!(hash1, hash2);
    }

    #[test]
    fn test_content_hash_none_fields() {
        let hash = generate_content_hash(None, None, None, None);

        // Should not panic, should produce valid hash
        assert_eq!(hash.len(), 64);
    }

    #[test]
    fn test_content_hash_length_prefix_prevents_boundary_collision() {
        let hash1 = generate_content_hash(Some("ab"), Some("c"), Some(""), Some(""));
        let hash2 = generate_content_hash(Some("a"), Some("bc"), Some(""), Some(""));
        assert_ne!(hash1, hash2);
    }
}
