//! Heap-free bounded text buffer shared by the mock voice paths.
//!
//! The crate does have `alloc`, but nothing on the capture → transcribe →
//! prompt path may allocate, so a transcript is built in a fixed byte array.
//! [`TextBuf::push_str`] reports truncation through its return value; nothing
//! in this file panics.

/// UTF-8 text capped at `N` bytes.
pub struct TextBuf<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> TextBuf<N> {
    pub fn new() -> Self {
        Self { bytes: [0; N], len: 0 }
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Appends `text` whole when it fits, otherwise leaves the buffer
    /// unchanged and returns `false`. Whole-string appends keep the contents
    /// valid UTF-8, so [`TextBuf::as_str`] never has to repair anything.
    pub fn push_str(&mut self, text: &str) -> bool {
        let bytes = text.as_bytes();
        let Some(end) = self.len.checked_add(bytes.len()) else {
            return false;
        };
        if end > N {
            return false;
        }
        self.bytes[self.len..end].copy_from_slice(bytes);
        self.len = end;
        true
    }

    pub fn as_str(&self) -> &str {
        match core::str::from_utf8(&self.bytes[..self.len]) {
            Ok(text) => text,
            Err(_) => "",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_and_read_back() {
        let mut text = TextBuf::<8>::new();
        assert!(text.is_empty());
        assert!(text.push_str("ab"));
        assert!(text.push_str("cd"));
        assert_eq!(text.as_str(), "abcd");
        assert_eq!(text.len(), 4);
    }

    #[test]
    fn full_buffer_reports_false_and_keeps_old_contents() {
        let mut text = TextBuf::<4>::new();
        assert!(text.push_str("abcd"));
        assert!(!text.push_str("e"));
        assert_eq!(text.as_str(), "abcd");
        assert_eq!(text.len(), 4);
        assert!(!text.push_str("abcde"));
        assert_eq!(text.as_str(), "abcd");
    }

    #[test]
    fn clear_empties_the_buffer() {
        let mut text = TextBuf::<32>::new();
        assert!(text.push_str("[mock stt] silence"));
        text.clear();
        assert!(text.is_empty());
        assert_eq!(text.len(), 0);
        assert_eq!(text.as_str(), "");
    }

    #[test]
    fn multibyte_text_is_never_split() {
        let mut text = TextBuf::<3>::new();
        assert!(text.push_str("é"));
        assert!(!text.push_str("€"));
        assert_eq!(text.as_str(), "é");
    }
}