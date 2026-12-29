//! The archive AirDrop uploads: a CPIO of the files in one of two compressions.
//!
//! Photos, videos and other packed files gain nothing from compression, so they
//! are only wrapped in the format, which gives the length of the upload before
//! a byte of it is read. Anything else is compressed on several cores.

use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use flate2::{Compress, Compression, Crc, FlushCompress, Status};
use owly_airdrop::driver::sender::{dir_entry, file_entry};
use owly_airdrop::proto::archive::compress::{Compressor, DVZIP_PIECE, dvzip_chunk};
use owly_airdrop::proto::archive::cpio;
use owly_airdrop::proto::archive::extract::RelPath;
use owly_airdrop::proto::messages::{AskFile, Offer};
use owly_airdrop::proto::sender::uti;

/// The most a stored deflate block can hold.
const BLOCK: usize = 0xffff;
/// How much one thread compresses at a time.
const SHARE: usize = 16 * DVZIP_PIECE;
/// How many pieces to try, spread over the files, and what has to be left of
/// them for compression not to be worth the wait.
const SAMPLES: u64 = 32;
const INCOMPRESSIBLE: f64 = 0.95;

const GZIP_HEADER: [u8; 10] = [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
/// An empty last block, stored and compressed.
const LAST_STORED: [u8; 5] = [1, 0, 0, 0xff, 0xff];
const LAST_DEFLATED: [u8; 2] = [3, 0];

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn cancelled(stop: &AtomicBool) -> io::Result<()> {
    if stop.load(Ordering::Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

struct Item {
    header: Vec<u8>,
    path: PathBuf,
    size: u64,
}

pub struct Archive {
    root: Vec<u8>,
    items: Vec<Item>,
    files: Vec<AskFile>,
}

impl Archive {
    /// Looks at the files without reading them.
    pub fn new(paths: &[PathBuf]) -> io::Result<Self> {
        let mut items = Vec::new();
        let mut files: Vec<AskFile> = Vec::new();
        let mut root = None;
        for (n, path) in paths.iter().enumerate() {
            let shown = path.display();
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| invalid(format!("{shown} has no UTF-8 file name")))?;
            RelPath::file_name(name).map_err(|e| invalid(e.to_string()))?;
            if files.iter().any(|f| f.name == name) {
                return Err(invalid(format!("two files are called {name}")));
            }
            let meta = std::fs::metadata(path)?;
            if !meta.is_file() || meta.len() > cpio::ODC_MAX_SIZE {
                return Err(invalid(format!("{shown} cannot go into an archive")));
            }
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            root.get_or_insert_with(|| {
                let mut entry = dir_entry(".", mtime);
                entry.ino = 1;
                cpio::odc_header(&entry)
            });
            let bom_path = format!("./{name}");
            items.push(Item {
                header: cpio::odc_header(&file_entry(&bom_path, meta.len(), n as u32 + 2, mtime)),
                path: path.clone(),
                size: meta.len(),
            });
            files.push(AskFile {
                name: name.into(),
                file_type: uti(name, false).into(),
                size: Some(meta.len()),
                bom_path,
                is_directory: false,
            });
        }
        let root = root.ok_or_else(|| invalid("nothing to send".into()))?;
        Ok(Archive { root, items, files })
    }

    /// Uncompressed file data only, matching FileSize in /Ask.
    pub fn file_bytes(&self) -> u64 {
        self.items.iter().map(|item| item.size).sum()
    }

    pub fn offer(&self) -> Offer {
        Offer::Files(self.files.clone())
    }

    fn len(&self) -> u64 {
        let items = self.items.iter().map(|i| i.header.len() as u64 + i.size);
        self.root.len() as u64 + items.sum::<u64>() + cpio::odc_trailer().len() as u64
    }

    /// The whole archive as one stream. A file that has grown since is sent as
    /// it was announced; one that has shrunk is an error.
    fn reader(&self) -> impl Read + '_ {
        let items = self
            .items
            .iter()
            .flat_map(|i| [Part::Bytes(&i.header), Part::File(i)]);
        Parts {
            rest: std::iter::once(Part::Bytes(&self.root)).chain(items),
            trailer: Some(cpio::odc_trailer()),
            now: Box::new(io::empty()),
            left: 0,
        }
    }

    /// Whether compressing would hardly make the files smaller.
    pub fn is_packed(&self) -> io::Result<bool> {
        let total = self.file_bytes();
        let piece = DVZIP_PIECE as u64;
        if total <= SAMPLES * piece {
            return Ok(false);
        }
        let (mut before, mut after) = (0, 0);
        let mut start = 0;
        let mut positions = (0..SAMPLES).map(|n| total / SAMPLES * n).peekable();
        for item in &self.items {
            let mut file = None;
            while let Some(at) = positions.next_if(|at| *at < start + item.size) {
                let file = match &mut file {
                    Some(file) => file,
                    none => none.insert(File::open(&item.path)?),
                };
                file.seek(SeekFrom::Start(at - start))?;
                let mut sample = Vec::with_capacity(DVZIP_PIECE);
                file.take(piece).read_to_end(&mut sample)?;
                before += sample.len();
                after += dvzip_chunk(&sample, Compression::fast()).len();
            }
            start += item.size;
        }
        Ok(after as f64 > before as f64 * INCOMPRESSIBLE)
    }

    /// How long the archive is when it is only wrapped.
    pub fn stored_len(&self, kind: Compressor) -> u64 {
        let len = self.len();
        let blocks = |n: u64| 5 * n.div_ceil(BLOCK as u64);
        let piece = DVZIP_PIECE as u64;
        let (pieces, rest) = (len / piece, len % piece);
        let framing = pieces * blocks(piece) + blocks(rest);
        match kind {
            // A length, a zlib header and a checksum for each piece.
            Compressor::DvZip => len + framing + 10 * len.div_ceil(piece),
            Compressor::Gzip => len + framing + (GZIP_HEADER.len() + LAST_STORED.len() + 8) as u64,
        }
    }

    /// Hands the wrapped archive to `out` a piece at a time.
    pub fn store(
        &self,
        kind: Compressor,
        mut out: impl FnMut(Vec<u8>) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut reader = self.reader();
        let mut crc = Crc::new();
        let mut wrapped = Vec::new();
        if kind == Compressor::Gzip {
            wrapped.extend(GZIP_HEADER);
        }
        let mut piece = Vec::with_capacity(DVZIP_PIECE);
        loop {
            piece.clear();
            (&mut reader)
                .take(DVZIP_PIECE as u64)
                .read_to_end(&mut piece)?;
            if piece.is_empty() {
                break;
            }
            wrapped.reserve(piece.len() + 20);
            let blocks = 5 * piece.len().div_ceil(BLOCK);
            if kind == Compressor::DvZip {
                wrapped.extend(((piece.len() + blocks + 6) as u32).to_be_bytes());
                // Deflate with a 32 KB window, fastest level.
                wrapped.extend([0x78, 1]);
            } else {
                crc.update(&piece);
            }
            let mut left = piece.len();
            for block in piece.chunks(BLOCK) {
                left -= block.len();
                // Each DVZip piece is a stream of its own and so has a last
                // block. The gzip stream goes on.
                wrapped.push((kind == Compressor::DvZip && left == 0).into());
                let len = block.len() as u16;
                wrapped.extend(len.to_le_bytes());
                wrapped.extend((!len).to_le_bytes());
                wrapped.extend_from_slice(block);
            }
            if kind == Compressor::DvZip {
                wrapped.extend(adler2::adler32_slice(&piece).to_be_bytes());
            }
            out(std::mem::take(&mut wrapped))?;
        }
        if kind == Compressor::Gzip {
            wrapped.extend(LAST_STORED);
            wrapped.extend(crc.sum().to_le_bytes());
            wrapped.extend(crc.amount().to_le_bytes());
            out(wrapped)?;
        }
        Ok(())
    }

    /// Compresses the archive into a temporary file and returns that, rewound,
    /// with its length. Gives up soon after `stop` is set.
    pub fn compress(&self, kind: Compressor, stop: &AtomicBool) -> io::Result<(File, u64)> {
        // Leaves some cores to everything else.
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2));
        let mut reader = self.reader();
        let mut crc = Crc::new();
        let mut spool = tempfile::tempfile()?;
        let mut out = BufWriter::new(&mut spool);
        if kind == Compressor::Gzip {
            out.write_all(&GZIP_HEADER)?;
        }
        let mut batch = Vec::with_capacity(threads * SHARE);
        loop {
            cancelled(stop)?;
            batch.clear();
            (&mut reader)
                .take((threads * SHARE) as u64)
                .read_to_end(&mut batch)?;
            if batch.is_empty() {
                break;
            }
            let done: Vec<_> = std::thread::scope(|scope| {
                let shares: Vec<_> = batch
                    .chunks(SHARE)
                    .map(|share| scope.spawn(move || compress_share(kind, share)))
                    .collect();
                shares.into_iter().map(|share| share.join()).collect()
            });
            for share in done {
                let (compressed, sum) =
                    share.map_err(|_| io::Error::other("a compression thread failed"))??;
                out.write_all(&compressed)?;
                crc.combine(&sum);
            }
        }
        if kind == Compressor::Gzip {
            out.write_all(&LAST_DEFLATED)?;
            out.write_all(&crc.sum().to_le_bytes())?;
            out.write_all(&crc.amount().to_le_bytes())?;
        }
        out.flush()?;
        drop(out);
        let len = spool.stream_position()?;
        spool.rewind()?;
        Ok((spool, len))
    }
}

fn compress_share(kind: Compressor, share: &[u8]) -> io::Result<(Vec<u8>, Crc)> {
    let mut crc = Crc::new();
    let mut out = Vec::with_capacity(share.len() / 2);
    if kind == Compressor::DvZip {
        for piece in share.chunks(DVZIP_PIECE) {
            out.extend(dvzip_chunk(piece, Compression::fast()));
        }
        return Ok((out, crc));
    }
    // One part of a longer deflate stream. The flush ends it on a whole byte,
    // where the next part can follow.
    crc.update(share);
    let mut deflate = Compress::new(Compression::fast(), false);
    loop {
        out.reserve(64 << 10);
        let read = deflate.total_in() as usize;
        let status = deflate
            .compress_vec(&share[read..], &mut out, FlushCompress::Sync)
            .map_err(io::Error::other)?;
        // Output space to spare means that the flush is complete.
        if deflate.total_in() as usize == share.len() && out.len() < out.capacity() {
            return Ok((out, crc));
        }
        if status == Status::StreamEnd {
            return Err(io::Error::other("compression ended early"));
        }
    }
}

enum Part<'a> {
    Bytes(&'a [u8]),
    File(&'a Item),
}

/// Reads one part after another, each to the length it was announced with.
struct Parts<'a, I> {
    rest: I,
    trailer: Option<Vec<u8>>,
    now: Box<dyn Read + 'a>,
    left: u64,
}

impl<'a, I: Iterator<Item = Part<'a>>> Read for Parts<'a, I> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.left == 0 {
            let next: (Box<dyn Read + 'a>, u64) = match self.rest.next() {
                Some(Part::Bytes(bytes)) => (Box::new(bytes), bytes.len() as u64),
                Some(Part::File(item)) => (Box::new(File::open(&item.path)?), item.size),
                None => match self.trailer.take() {
                    Some(trailer) => {
                        let len = trailer.len() as u64;
                        (Box::new(io::Cursor::new(trailer)), len)
                    }
                    None => return Ok(0),
                },
            };
            (self.now, self.left) = next;
        }
        let want = buf
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let n = self.now.read(&mut buf[..want])?;
        if n == 0 && want > 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "a file shrank while sending",
            ));
        }
        self.left -= n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use owly_airdrop::proto::archive::compress::Decoder;

    const KINDS: [Compressor; 2] = [Compressor::DvZip, Compressor::Gzip];

    fn noise(len: usize) -> Vec<u8> {
        let mut x = 1u32;
        std::iter::repeat_with(|| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .take(len)
        .collect()
    }

    fn decode(kind: Compressor, mut input: &[u8]) -> Vec<u8> {
        let mut decoder = Decoder::new(kind, 4 << 20);
        let (mut out, mut buf) = (Vec::new(), vec![0; 100_000]);
        loop {
            let step = decoder.decode(input, &mut buf).unwrap();
            out.extend_from_slice(&buf[..step.produced]);
            input = &input[step.consumed..];
            if step.consumed == 0 && step.produced == 0 {
                break;
            }
        }
        assert!(decoder.at_boundary() && input.is_empty());
        out
    }

    fn archive(dir: &std::path::Path, files: &[(&str, Vec<u8>)]) -> (Archive, Vec<u8>) {
        let paths: Vec<_> = files
            .iter()
            .map(|(name, data)| {
                let path = dir.join(name);
                std::fs::write(&path, data).unwrap();
                path
            })
            .collect();
        let archive = Archive::new(&paths).unwrap();
        let mut plain = Vec::new();
        archive.reader().read_to_end(&mut plain).unwrap();
        assert_eq!(plain.len() as u64, archive.len());
        (archive, plain)
    }

    #[test]
    fn both_ways_give_the_archive_back() {
        let dir = tempfile::tempdir().unwrap();
        // Around the sizes where a block, a piece and a thread's share end.
        for size in [0, 1, BLOCK, DVZIP_PIECE, SHARE - 300, 3 * SHARE + 17] {
            let files = [
                ("a.jpg", noise(size)),
                ("b.txt", b"all the same ".repeat(size / 13)),
                ("empty", vec![]),
            ];
            let (archive, plain) = archive(dir.path(), &files);
            for kind in KINDS {
                let mut stored = Vec::new();
                archive
                    .store(kind, |piece| {
                        stored.extend(piece);
                        Ok(())
                    })
                    .unwrap();
                assert_eq!(stored.len() as u64, archive.stored_len(kind));
                assert!(decode(kind, &stored) == plain, "{kind:?} stored {size}");

                let (mut file, len) = archive.compress(kind, &AtomicBool::new(false)).unwrap();
                let mut compressed = Vec::new();
                file.read_to_end(&mut compressed).unwrap();
                assert_eq!(compressed.len() as u64, len);
                assert!(decode(kind, &compressed) == plain, "{kind:?} {size}");
            }
        }
    }

    /// A decoder that is not Owly's.
    #[test]
    fn gzip_reads_what_we_write() {
        let dir = tempfile::tempdir().unwrap();
        let (archive, plain) = archive(dir.path(), &[("a.bin", noise(3 * SHARE))]);
        let (mut file, _) = archive
            .compress(Compressor::Gzip, &AtomicBool::new(false))
            .unwrap();
        let mut stored = Vec::new();
        archive
            .store(Compressor::Gzip, |piece| {
                stored.extend(piece);
                Ok(())
            })
            .unwrap();
        let mut compressed = Vec::new();
        file.read_to_end(&mut compressed).unwrap();
        for data in [stored, compressed] {
            let path = dir.path().join("archive.gz");
            std::fs::write(&path, data).unwrap();
            let output = std::process::Command::new("gzip")
                .args(["-dc"])
                .arg(path)
                .output()
                .unwrap();
            assert!(output.status.success() && output.stdout == plain);
        }
    }

    #[test]
    fn only_packed_files_are_sent_as_they_are() {
        let dir = tempfile::tempdir().unwrap();
        let text = b"all the same ".repeat(300_000);
        let packed = |files: &[(&str, Vec<u8>)]| archive(dir.path(), files).0.is_packed().unwrap();
        assert!(packed(&[("a.mp4", noise(4_000_000))]));
        assert!(!packed(&[("a.log", text.clone())]));
        assert!(!packed(&[("a.mp4", noise(4_000_000)), ("a.log", text)]));
        // Too small for the difference to matter.
        assert!(!packed(&[("a.jpg", noise(50_000))]));
    }

    #[test]
    fn a_file_that_shrinks_is_an_error_and_one_that_grows_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let (archive, plain) = archive(dir.path(), &[("a", noise(100_000))]);
        std::fs::write(dir.path().join("a"), noise(100_001)).unwrap();
        let mut now = Vec::new();
        archive.reader().read_to_end(&mut now).unwrap();
        assert!(now == plain);
        std::fs::write(dir.path().join("a"), noise(99_999)).unwrap();
        assert!(archive.reader().read_to_end(&mut now).is_err());
        assert!(archive.store(Compressor::DvZip, |_| Ok(())).is_err());
    }
}
