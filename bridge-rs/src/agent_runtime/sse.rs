//! The model adapters and internal MCP use one JSON value per SSE data line.
//! An HTTP body chunk can end anywhere, even inside a UTF-8 code point.
#[derive(Default)]
pub(super) struct Lines {
    bytes: Vec<u8>,
    start: usize,
    scanned: usize,
}

impl Lines {
    pub fn push(&mut self, chunk: &[u8]) {
        self.bytes.drain(..self.start);
        self.scanned -= self.start;
        self.start = 0;
        self.bytes.extend_from_slice(chunk);
    }

    pub fn is_blank(&self) -> bool {
        self.bytes[self.start..].iter().all(u8::is_ascii_whitespace)
    }

    pub fn next_data(&mut self) -> Result<Option<&str>, String> {
        while let Some(offset) = self.bytes[self.scanned..].iter().position(|&b| b == b'\n') {
            let end = self.scanned + offset;
            let line = std::str::from_utf8(&self.bytes[self.start..end])
                .map_err(|_| "invalid UTF-8 in SSE stream".to_string())?;
            self.start = end + 1;
            self.scanned = self.start;
            if let Some(data) = line.strip_prefix("data:") {
                return Ok(Some(data.trim()));
            }
        }
        self.scanned = self.bytes.len();
        Ok(None)
    }
}

#[test]
fn sse_utf8_every_split_including_data_prefix_and_crlf() {
    let wire = ": comment\r\ndata: éç🏃\r\n\r\ndata: next\n".as_bytes();
    for split in 0..=wire.len() {
        let mut lines = Lines::default();
        let mut data = Vec::new();
        for part in [&wire[..split], &wire[split..]] {
            lines.push(part);
            while let Some(value) = lines.next_data().unwrap() {
                data.push(value.to_owned());
            }
        }
        assert_eq!(data, ["éç🏃", "next"], "split at byte {split}");
        assert!(lines.is_blank());
    }
    let mut lines = Lines::default();
    lines.push(b"data: \xc3");
    assert_eq!(lines.next_data().unwrap(), None);
    lines.push(b"x\n");
    assert!(lines.next_data().is_err());
}
