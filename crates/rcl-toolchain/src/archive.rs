//! Archives on the disk and on the network: their digest, the download, the
//! unpacking into a read-only directory, and its publication by a rename.

use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ruzstd::decoding::{FrameDecoder, StreamingDecoder};
use sha2::{Digest, Sha256};

use crate::Error;

/// The SHA-256 of a file, in lowercase hex.
pub fn sha256_file(path: &Path) -> Result<String, Error> {
    let mut file = File::open(path).map_err(|e| Error::io(path, &e))?;
    copy_hashing(&mut file, &mut io::sink()).map_err(|e| Error::io(path, &e))
}

/// Copies the file `from` to the new file `to` and gives the SHA-256 of
/// the bytes that were written.
pub fn copy(from: &Path, to: &Path) -> Result<String, Error> {
    let mut file = File::open(from).map_err(|e| Error::io(from, &e))?;
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(to)
        .map_err(|e| Error::io(to, &e))?;
    let digest = copy_hashing(&mut file, &mut out).map_err(|e| Error::io(from, &e))?;
    out.sync_all().map_err(|e| Error::io(to, &e))?;
    Ok(digest)
}

/// Copies `from` to `to` and gives the SHA-256 of the bytes.
fn copy_hashing(from: &mut impl Read, to: &mut impl Write) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0; 1 << 16];
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hasher.update(&buf[..n]);
        to.write_all(&buf[..n])?;
    }
    Ok(hex(&hasher.finalize()))
}

/// Lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// How often a download starts before it fails.
const ATTEMPTS: u32 = 3;

/// The time between two calls of [`Network::progress`] in one attempt.
const TICK: Duration = Duration::from_millis(100);

/// How archives are downloaded.
#[derive(Debug, Clone, Copy)]
pub struct Network {
    /// The longest time without a byte of the server, and for the lookup of
    /// its address.
    pub idle: Duration,
    /// The pause before the second attempt. The next one is twice as long.
    pub pause: Duration,
    /// The largest size of a file, in bytes. toolchain.lock knows the digest
    /// of an archive and not its size.
    pub limit: u64,
    /// Gets the state of a download at the start and the end of an attempt
    /// and about ten times a second while bytes arrive, and `None` when the
    /// download is over.
    pub progress: Option<fn(Option<Progress<'_>>)>,
}

impl Default for Network {
    /// The limit is about ten times the size of the largest archive.
    fn default() -> Network {
        Network {
            idle: Duration::from_secs(30),
            pause: Duration::from_secs(1),
            limit: 512 << 20,
            progress: None,
        }
    }
}

/// The state of a download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress<'a> {
    /// The name of the file.
    pub name: &'a str,
    /// The attempt, from 1.
    pub attempt: u32,
    /// The bytes that this attempt has.
    pub done: u64,
    /// The size of the file, if the server gives it.
    pub total: Option<u64>,
}

/// Why an attempt failed.
enum Failed {
    /// Another attempt can succeed.
    Again(String),
    /// Another attempt would fail too.
    Final(String),
}

/// Copies the file at `url` into the file `to` and gives its SHA-256, with
/// the limits of [`Network::default`]. `url` is `https://…`, `http://…` or
/// `file:<path>`.
pub fn download(url: &str, to: &Path) -> Result<String, Error> {
    Network::default().download(url, to)
}

impl Network {
    /// Like [`download`], with these limits. An attempt that the network or
    /// the server broke off is made again, from the first byte.
    pub(crate) fn download(&self, url: &str, to: &Path) -> Result<String, Error> {
        let mut attempt = 1;
        let result = loop {
            match self.attempt(url, to, attempt) {
                Ok(digest) => break Ok(digest),
                Err(Failed::Final(e)) => break Err(e),
                Err(Failed::Again(e)) if attempt == ATTEMPTS => {
                    break Err(format!("{e} ({ATTEMPTS} attempts)"));
                }
                Err(Failed::Again(_)) => {
                    std::thread::sleep(self.pause * attempt);
                    attempt += 1;
                }
            }
        };
        if let Some(progress) = self.progress {
            progress(None);
        }
        result.map_err(|e| Error(format!("cannot download {url}: {e}")))
    }

    fn attempt(&self, url: &str, to: &Path, attempt: u32) -> Result<String, Failed> {
        let mut state = Progress {
            name: url.rsplit('/').next().unwrap_or(url),
            attempt,
            done: 0,
            total: None,
        };
        self.report(state);
        if let Some(path) = url.strip_prefix("file:") {
            let file = File::open(path).map_err(|e| Failed::Final(format!("{path}: {e}")))?;
            return self.receive(file, to, state);
        }
        let response = agent(self.idle)
            .get(url)
            .call()
            .map_err(|e| self.failed(e))?;
        state.total = response.body().content_length();
        if state.total.is_some_and(|n| n > self.limit) {
            return Err(self.too_large());
        }
        self.receive(response.into_body().into_reader(), to, state)
    }

    /// Writes `from` to the file `to` and gives the SHA-256 of the bytes.
    fn receive(
        &self,
        mut from: impl Read,
        to: &Path,
        mut state: Progress<'_>,
    ) -> Result<String, Failed> {
        let local = |e: io::Error| Failed::Final(format!("{}: {e}", to.display()));
        let mut out = File::create(to).map_err(local)?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0; 1 << 16];
        self.report(state);
        let mut told = Instant::now();
        loop {
            let n = match from.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(self.failed(e.into())),
            };
            state.done += n as u64;
            if state.done > self.limit {
                return Err(self.too_large());
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n]).map_err(local)?;
            if told.elapsed() >= TICK {
                self.report(state);
                told = Instant::now();
            }
        }
        self.report(state);
        out.sync_all().map_err(local)?;
        Ok(hex(&hasher.finalize()))
    }

    fn report(&self, state: Progress<'_>) {
        if let Some(progress) = self.progress {
            progress(Some(state));
        }
    }

    fn too_large(&self) -> Failed {
        Failed::Final(format!("the file is larger than {} bytes", self.limit))
    }

    /// Whether another attempt can help after `error`. A host without an
    /// address is most often a machine without a network, which should not
    /// wait for its answer.
    fn failed(&self, error: ureq::Error) -> Failed {
        use ureq::{Error as E, Timeout};
        match error {
            E::Timeout(Timeout::PerRead) => Failed::Again(format!(
                "the server sent nothing for {} s",
                self.idle.as_secs_f32()
            )),
            E::Timeout(_) | E::Io(_) | E::ConnectionFailed | E::StatusCode(408 | 429 | 500..) => {
                Failed::Again(error.to_string())
            }
            _ => Failed::Final(error.to_string()),
        }
    }
}

/// The HTTP client: rustls on ring with the roots of webpki-roots. The
/// default configuration of ureq takes the proxy from the variables
/// `ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY`.
///
/// ureq tries the addresses of a host one after the other and shares the
/// time to connect among them, the first getting the most. A network
/// without a route for IPv6 would spend all of it on the IPv6 addresses,
/// which a resolver gives first, so [`Interleave`] alternates the families.
fn agent(idle: Duration) -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    use ureq::unversioned::transport::DefaultConnector;
    // The design takes ring, the provider of the runtime. rustls marks it
    // deprecated because ring has no post-quantum key exchange; a download
    // is checked against its digest, so the connection protects no secret.
    #[allow(deprecated)]
    let crypto = Arc::new(rustls::crypto::ring::default_provider());
    let config = ureq::Agent::config_builder()
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::Rustls)
                .unversioned_rustls_crypto_provider(crypto)
                .root_certs(RootCerts::WebPki)
                .build(),
        )
        .timeout_resolve(Some(idle))
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_per_read(Some(idle))
        .build();
    ureq::Agent::with_parts(config, DefaultConnector::new(), Interleave::default())
}

/// The resolver of ureq, with the addresses in the order IPv6, IPv4, IPv6
/// and so on, starting with the family of the first address (RFC 8305,
/// section 4).
#[derive(Debug, Default)]
struct Interleave(ureq::unversioned::resolver::DefaultResolver);

impl ureq::unversioned::resolver::Resolver for Interleave {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        // The resolver of ureq reports a name without an address as an
        // error of the connection, which another attempt could cure.
        let addrs = self.0.resolve(uri, config, timeout).map_err(|e| match e {
            ureq::Error::Io(_) => ureq::Error::HostNotFound,
            e => e,
        })?;
        let Some(first) = addrs.first() else {
            return Ok(addrs);
        };
        let (mut same, mut other): (Vec<_>, Vec<_>) =
            addrs.iter().partition(|a| a.is_ipv6() == first.is_ipv6());
        same.reverse();
        other.reverse();
        let mut out = self.empty();
        while let Some(a) = same.pop() {
            out.push(a);
            if let Some(b) = other.pop() {
                out.push(b);
            }
        }
        while let Some(b) = other.pop() {
            out.push(b);
        }
        Ok(out)
    }
}

/// Unpacks the archive `.tar.zst` at `archive` into the new directory
/// `into`, and makes every file and every directory below it read-only.
/// `into` itself stays writable, so that it can be renamed; [`publish`]
/// makes it read-only.
///
/// An archive may hold regular files and directories only, at relative
/// paths without `..`.
pub fn unpack(archive: &Path, into: &Path) -> Result<(), Error> {
    let fail = |e: io::Error| Error(format!("cannot unpack {}: {e}", archive.display()));
    let file = File::open(archive).map_err(|e| Error::io(archive, &e))?;
    let zstd = Frames::new(BufReader::new(file)).map_err(fail)?;
    let mut tar = tar::Archive::new(zstd);
    fs::create_dir(into).map_err(|e| Error::io(into, &e))?;
    for entry in tar.entries().map_err(fail)? {
        let mut entry = entry.map_err(fail)?;
        let path = entry.path().map_err(fail)?.into_owned();
        let Some(relative) = relative(&path) else {
            return Err(Error(format!(
                "{} holds the entry {}, which is not a plain relative path",
                archive.display(),
                path.display()
            )));
        };
        let dest = into.join(&relative);
        match entry.header().entry_type() {
            tar::EntryType::Directory => {
                fs::create_dir_all(&dest).map_err(|e| Error::io(&dest, &e))?;
            }
            tar::EntryType::Regular => {
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent).map_err(|e| Error::io(parent, &e))?;
                }
                let executable = entry.header().mode().map_err(fail)? & 0o111 != 0;
                let mut out = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&dest)
                    .map_err(|e| Error::io(&dest, &e))?;
                io::copy(&mut entry, &mut out).map_err(fail)?;
                // After a crash of the system, the rename of the part could
                // be on the disk without this content.
                out.sync_all().map_err(|e| Error::io(&dest, &e))?;
                let mode = if executable { 0o555 } else { 0o444 };
                set_mode(&dest, mode)?;
            }
            tar::EntryType::XGlobalHeader => {}
            other => {
                return Err(Error(format!(
                    "{} holds the entry {} of the kind {other:?}; a part holds files and directories only",
                    archive.display(),
                    path.display()
                )));
            }
        }
    }
    read_only_dirs(into, false)
}

/// The path of an entry without `.`, if it has only plain names.
fn relative(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::Normal(name) => out.push(name),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// Makes every directory below `dir` read-only, and `dir` itself if `top`.
fn read_only_dirs(dir: &Path, top: bool) -> Result<(), Error> {
    for entry in fs::read_dir(dir).map_err(|e| Error::io(dir, &e))? {
        let entry = entry.map_err(|e| Error::io(dir, &e))?;
        if entry
            .file_type()
            .map_err(|e| Error::io(&entry.path(), &e))?
            .is_dir()
        {
            read_only_dirs(&entry.path(), true)?;
        }
    }
    if top {
        set_mode(dir, 0o555)?;
    }
    Ok(())
}

fn set_mode(path: &Path, mode: u32) -> Result<(), Error> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(|e| Error::io(path, &e))
}

/// Renames the unpacked part `part` to `place` and makes it read-only. If
/// another process put a part there first, `part` is removed and the part
/// that is there stays: it came from an archive with the same digest.
///
/// `part` stays writable until the rename, because a directory that moves
/// to another parent must be writable to change its entry `..`. A process
/// that stops between the rename and the change of the mode leaves a
/// writable part; [`read_only`] repairs it when the part is found.
pub fn publish(part: &Path, place: &Path) -> Result<(), Error> {
    match fs::rename(part, place) {
        Ok(()) => set_mode(place, 0o555),
        Err(_) if place.is_dir() => remove(part).map_err(|e| Error::io(part, &e)),
        Err(e) => Err(Error::io(place, &e)),
    }
}

/// Moves the published part `place` to `to`, if there is one. A directory
/// that moves to another parent must be writable.
pub fn take_away(place: &Path, to: &Path) -> Result<(), Error> {
    if !place.is_dir() {
        return Ok(());
    }
    let moved = set_mode(place, 0o755)
        .and_then(|()| fs::rename(place, to).map_err(|e| Error::io(place, &e)));
    match moved {
        // Another process took it away first.
        Err(_) if !place.is_dir() => Ok(()),
        moved => moved,
    }
}

/// Whether this user can execute the file `path`: the modes, the owner and
/// the options of the file system decide.
pub fn executable(path: &Path) -> io::Result<()> {
    let name = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: access(2) reads `name`, which ends with a zero byte.
    match unsafe { libc::access(name.as_ptr(), libc::X_OK) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Makes the top directory of a published part read-only if it is not.
pub fn read_only(part: &Path) -> Result<(), Error> {
    let mode = fs::metadata(part)
        .map_err(|e| Error::io(part, &e))?
        .permissions()
        .mode();
    if mode & 0o222 != 0 {
        set_mode(part, 0o555)?;
    }
    Ok(())
}

/// Removes a directory tree that may hold read-only directories, such as
/// an unpacked part.
pub fn remove(path: &Path) -> io::Result<()> {
    fn writable(dir: &Path) -> io::Result<()> {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755))?;
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                writable(&entry.path())?;
            }
        }
        Ok(())
    }
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
        Ok(m) if !m.is_dir() => return fs::remove_file(path),
        Ok(_) => {}
    }
    writable(path)?;
    fs::remove_dir_all(path)
}

/// A new directory below `parent` with a name that no other process uses,
/// which only its owner can read and write.
pub fn new_dir(parent: &Path) -> Result<PathBuf, Error> {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    // Whoever can write one of these directories can put programs into it.
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .map_err(|e| Error::io(parent, &e))?;
    loop {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let name = format!(
            "{}-{nanos}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        );
        let dir = parent.join(name);
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(Error::io(&dir, &e)),
        }
    }
}

/// The content of a zstd stream with one frame or more.
struct Frames<R: BufRead> {
    decoder: Option<StreamingDecoder<R, FrameDecoder>>,
}

impl<R: BufRead> Frames<R> {
    fn new(input: R) -> io::Result<Self> {
        Ok(Frames {
            decoder: Some(StreamingDecoder::new(input).map_err(io::Error::other)?),
        })
    }
}

impl<R: BufRead> Read for Frames<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let Some(decoder) = self.decoder.as_mut() else {
                return Ok(0);
            };
            let n = decoder.read(buf)?;
            if n > 0 || buf.is_empty() {
                return Ok(n);
            }
            let Some(decoder) = self.decoder.take() else {
                return Ok(0);
            };
            let mut input = decoder.into_inner();
            if input.fill_buf()?.is_empty() {
                return Ok(0);
            }
            self.decoder = Some(StreamingDecoder::new(input).map_err(io::Error::other)?);
        }
    }
}
