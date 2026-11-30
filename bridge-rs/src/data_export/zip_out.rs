//! A zip written as it is made, straight into the HTTP answer (never whole in memory, never on the disk): the zip
//! crate's stream mode (each entry's sizes and CRC after its data), its bytes handed in chunks to a bounded channel
//! the response's body reads. A slow phone slows the writing; a phone gone, or the export called off, stops it.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use bytes::Bytes;
use chrono::TimeZone;
use chrono_tz::Tz;
use tokio::sync::mpsc;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// The size of the chunks the body gets.
pub const CHUNK: usize = 256 * 1024;
/// A phone that reads nothing for this long is gone (its part stops, another device may be sent one; the same device
/// asking again stops it at once, mod.rs `free_for`).
pub const STALLED: std::time::Duration = std::time::Duration::from_secs(300);

/// The chunks' way to the response, as a `Write`.
pub struct Out {
    tx: mpsc::Sender<Result<Bytes, io::Error>>,
    buf: Vec<u8>,
    cancel: Arc<AtomicBool>,
    /// Bytes handed to the body.
    pub sent: Arc<AtomicU64>,
    /// Failed once (the phone gone, called off), or told to stop (`quiet`, the part failed elsewhere): what is
    /// written after is dropped, so the zip writer's own end (when it is dropped half-way) writes into nothing.
    dead: bool,
    quiet: Arc<AtomicBool>,
}

impl Out {
    pub fn new(tx: mpsc::Sender<Result<Bytes, io::Error>>, cancel: Arc<AtomicBool>) -> Out {
        Out { tx, buf: Vec::with_capacity(CHUNK), cancel, sent: Arc::default(), dead: false, quiet: Arc::default() }
    }

    /// Set: nothing more is written (before the zip writer is dropped on a failure).
    pub fn quiet(&self) -> Arc<AtomicBool> {
        self.quiet.clone()
    }

    fn fail(&mut self, err: io::Error) -> io::Error {
        self.dead = true;
        self.buf.clear();
        err
    }

    fn push(&mut self) -> io::Result<()> {
        if self.buf.is_empty() || self.dead || self.quiet.load(Ordering::Relaxed) {
            return Ok(());
        }
        let mut chunk = Bytes::from(std::mem::replace(&mut self.buf, Vec::with_capacity(CHUNK)));
        let len = chunk.len() as u64;
        // waits for the phone to read, but never past a call-off nor a phone that stopped reading
        let since = std::time::Instant::now();
        loop {
            match self.tx.try_send(Ok(chunk)) {
                Ok(()) => break,
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    return Err(self.fail(io::Error::new(io::ErrorKind::BrokenPipe, "the phone went away")));
                }
                Err(mpsc::error::TrySendError::Full(back)) => {
                    if self.cancel.load(Ordering::Relaxed) {
                        return Err(self.fail(io::Error::other("the export was called off")));
                    }
                    if since.elapsed() > STALLED {
                        return Err(self.fail(io::Error::new(io::ErrorKind::TimedOut, "the phone stopped reading")));
                    }
                    chunk = back.expect("what was sent");
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
            }
        }
        self.sent.fetch_add(len, Ordering::Relaxed);
        Ok(())
    }
}

impl Write for Out {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.dead || self.quiet.load(Ordering::Relaxed) {
            return Ok(data.len());
        }
        if self.cancel.load(Ordering::Relaxed) {
            return Err(self.fail(io::Error::other("the export was called off")));
        }
        self.buf.extend_from_slice(data);
        if self.buf.len() >= CHUNK {
            self.push()?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.push()
    }
}

pub type Zip = ZipWriter<zip::write::StreamWriter<Out>>;

pub fn new(out: Out) -> Zip {
    ZipWriter::new_stream(out)
}

/// The zip's own errors as I/O ones.
fn io_err(err: zip::result::ZipError) -> io::Error {
    match err {
        zip::result::ZipError::Io(e) => e,
        other => io::Error::other(other.to_string()),
    }
}

/// Files that are compressed already (photos, audio, video, PDF, office files, archives): deflated at its fastest
/// level, the others at the usual one.
fn compressed_already(name: &str) -> bool {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    [
        "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "avif", "mp3", "m4a", "aac", "ogg", "opus", "flac", "mp4",
        "m4v", "mov", "webm", "mkv", "avi", "pdf", "zip", "gz", "tgz", "bz2", "xz", "7z", "rar", "docx", "xlsx",
        "pptx", "odt", "ods", "odp", "key", "pages", "numbers", "epub",
    ]
    .contains(&ext.as_str())
}

/// A zip time (the person's wall clock) for Unix seconds.
pub fn zip_time(seconds: i64, zone: Tz) -> zip::DateTime {
    let Some(utc) = chrono::DateTime::<chrono::Utc>::from_timestamp(seconds, 0) else {
        return zip::DateTime::default();
    };
    let at = zone.from_utc_datetime(&utc.naive_utc());
    use chrono::{Datelike, Timelike};
    let year = at.year().clamp(1980, 2107) as u16;
    zip::DateTime::from_date_and_time(
        year,
        at.month() as u8,
        at.day() as u8,
        at.hour() as u8,
        at.minute() as u8,
        at.second() as u8,
    )
    .unwrap_or_default()
}

fn options(name: &str, mtime: i64, zone: Tz) -> SimpleFileOptions {
    SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(if compressed_already(name) { 1 } else { 6 }))
        .last_modified_time(zip_time(mtime, zone))
        .unix_permissions(0o644)
}

/// An entry from bytes.
pub fn put(zip: &mut Zip, name: &str, data: &[u8], mtime: i64, zone: Tz) -> io::Result<()> {
    zip.start_file(name, options(name, mtime, zone)).map_err(io_err)?;
    zip.write_all(data)
}

/// How a file's copy went.
pub enum Copied {
    Whole,
    /// Reading it failed part of the way: the entry holds what was read (its CRC is that part's).
    Cut,
}

/// An entry from a file, at most `limit` bytes of it. A failed write stops (Err); a failed read cuts the entry.
pub fn copy(
    zip: &mut Zip,
    name: &str,
    mut file: std::fs::File,
    mtime: i64,
    zone: Tz,
    limit: u64,
) -> io::Result<Copied> {
    zip.start_file(name, options(name, mtime, zone)).map_err(io_err)?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut left = limit;
    while left > 0 {
        let want = buf.len().min(left as usize);
        let n = match file.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Ok(Copied::Cut),
        };
        zip.write_all(&buf[..n])?;
        left -= n as u64;
    }
    Ok(Copied::Whole)
}

/// The zip's end (its central directory) written and every byte handed to the body: its way out, given back (the
/// body ends once it is dropped).
pub fn finish(zip: Zip) -> io::Result<Out> {
    let mut out = zip.finish().map_err(io_err)?.into_inner();
    out.flush()?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bytes no compression shrinks (xorshift).
    fn noise(len: usize, seed: u64) -> Vec<u8> {
        let mut x = seed | 1;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect()
    }

    #[test]
    fn a_zip_streamed_in_chunks_opens_as_any_zip() {
        let (tx, mut rx) = mpsc::channel(1024);
        let cancel = Arc::new(AtomicBool::new(false));
        let zone: Tz = "Europe/Paris".parse().unwrap();
        let big = noise(3 * CHUNK, 7);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("photo.jpg"), &big).unwrap();
        let sent = std::thread::spawn(move || {
            let out = Out::new(tx, cancel);
            let sent = out.sent.clone();
            let mut zip = new(out);
            put(&mut zip, "BipAgents/LISEZ-MOI.txt", "Tes données".as_bytes(), 1_762_117_081, zone).unwrap();
            let file = std::fs::File::open(dir.path().join("photo.jpg")).unwrap();
            copy(&mut zip, "BipAgents/Agents/Vie/photo.jpg", file, 1_762_117_081, zone, u64::MAX).unwrap();
            drop(finish(zip).unwrap());
            sent.load(Ordering::Relaxed)
        })
        .join()
        .unwrap();
        let mut chunks = Vec::new();
        while let Ok(chunk) = rx.try_recv() {
            chunks.push(chunk.unwrap());
        }
        assert!(chunks.len() >= 3, "written in chunks, not whole: {}", chunks.len());
        assert!(chunks.iter().all(|c| c.len() <= CHUNK + 64 * 1024));
        let whole: Vec<u8> = chunks.concat();
        assert_eq!(whole.len() as u64, sent);
        let mut archive = zip::ZipArchive::new(io::Cursor::new(whole)).unwrap();
        let mut text = String::new();
        archive.by_name("BipAgents/LISEZ-MOI.txt").unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, "Tes données");
        let mut photo = Vec::new();
        let mut entry = archive.by_name("BipAgents/Agents/Vie/photo.jpg").unwrap();
        assert_eq!(entry.last_modified().map(|t| (t.year(), t.month(), t.day(), t.hour())), Some((2025, 11, 2, 21)));
        entry.read_to_end(&mut photo).unwrap();
        assert_eq!(photo, big);
    }

    #[test]
    fn called_off_or_gone_it_stops() {
        let (tx, rx) = mpsc::channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let zone: Tz = "UTC".parse().unwrap();
        drop(rx); // the phone went away
        let mut zip = new(Out::new(tx, cancel.clone()));
        let data = noise(2 * CHUNK, 9);
        assert!(put(&mut zip, "a.bin", &data, 0, zone).is_err());
        drop(zip); // its own end writes into nothing (no panic, no noise)
        let (tx, _rx) = mpsc::channel(64);
        let mut zip = new(Out::new(tx, cancel.clone()));
        cancel.store(true, Ordering::Relaxed);
        assert!(put(&mut zip, "a.bin", &data, 0, zone).is_err());
    }
}
