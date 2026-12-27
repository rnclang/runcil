//! Tests of the verified way and of `RUNCIL_TOOLCHAIN`. They need no
//! release: they write small archives, make a lock of them with the
//! function behind `cargo xtask lock --from`, and serve them from a local
//! HTTP server in the place of the release address.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rcl_toolchain::{Entry, Kind, Lock, Network, Progress, Source, Target, Toolchain};
use sha2::{Digest, Sha256};

/// A directory for one test, removed at the end.
struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Temp {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "toolchain-{name}-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        rcl_toolchain::remove(&dir).expect("remove an old directory");
        fs::create_dir_all(&dir).expect("create the directory of the test");
        Temp(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = rcl_toolchain::remove(&self.0);
    }
}

/// An archive `.tar.zst` with regular files, each with its mode.
fn archive(files: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    for (path, data, mode) in files {
        let mut header = tar::Header::new_ustar();
        header.set_size(data.len() as u64);
        header.set_mode(*mode);
        header.set_entry_type(tar::EntryType::Regular);
        tar.append_data(&mut header, path, *data)
            .expect("append a file");
    }
    let tar = tar.into_inner().expect("finish the tar");
    ruzstd::encoding::compress_to_vec(&tar[..], ruzstd::encoding::CompressionLevel::Fastest)
}

/// `pack.json` or `kit.json` for files.
fn manifest(kind: Kind, system: &str, llvm: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
    let key = if kind == Kind::Pack { "target" } else { "host" };
    let files: serde_json::Map<String, serde_json::Value> = files
        .iter()
        .map(|(name, data)| ((*name).to_owned(), hex(&Sha256::digest(data)).into()))
        .collect();
    let mut json = serde_json::json!({ key: system, "llvm": llvm, "files": files });
    if kind == Kind::Kit {
        json["programs"] = serde_json::json!({ "lld": "bin/rust-lld" });
    }
    serde_json::to_vec_pretty(&json).expect("JSON")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn host() -> Target {
    Target::host().expect("the tests run on a supported system")
}

/// The archives of a kit for this machine and of the packs of this machine
/// and of `linux/arm64`, written into `dir`.
fn write_archives(dir: &Path) {
    let rt: &[u8] = b"runtime bitcode";
    let lld: &[u8] = b"#!/bin/sh\n";
    for target in [host(), Target::parse("linux/arm64").expect("a target")] {
        let pack = manifest(Kind::Pack, target.rust(), "23.1.5", &[("rt.bc", rt)]);
        let bytes = archive(&[("pack.json", &pack, 0o644), ("rt.bc", rt, 0o644)]);
        fs::write(dir.join(target.pack_archive()), bytes).expect("write a pack");
    }
    let kit = manifest(
        Kind::Kit,
        host().kit_host(),
        "23.1.5",
        &[("bin/rust-lld", lld)],
    );
    let bytes = archive(&[("kit.json", &kit, 0o644), ("bin/rust-lld", lld, 0o755)]);
    fs::write(dir.join(host().kit_archive()), bytes).expect("write a kit");
}

/// A pack for glibc belongs to a target of its own name, and no target of a
/// program takes it.
#[test]
fn a_pack_for_glibc_has_another_name() {
    let linux = Target::parse("linux/amd64").expect("a target");
    let glibc = linux.glibc().expect("Linux has glibc");
    assert_eq!(glibc.name(), "linux/amd64");
    assert_eq!(glibc.label(), "linux/amd64-glibc");
    assert_eq!(linux.label(), "linux/amd64");
    assert_eq!(glibc.pack_archive(), "pack-linux-amd64-gnu.tar.zst");
    assert_eq!(glibc.kit_archive(), linux.kit_archive());
    assert_eq!(Target::by_rust("x86_64-unknown-linux-gnu"), Some(glibc));
    assert!(Target::all().all(|t| t != glibc));
    assert!(Target::parse("linux/amd64-glibc").is_err());
    let mac = Target::parse("darwin/arm64").expect("a target");
    assert_eq!(mac.glibc(), None);

    // A damaged one is repaired with the option that names it.
    let archives = Temp::new("glibc-archives");
    let rt: &[u8] = b"runtime bitcode";
    let pack = manifest(Kind::Pack, glibc.rust(), "23.1.5", &[("rt.bc", rt)]);
    let bytes = archive(&[("pack.json", &pack, 0o644), ("rt.bc", rt, 0o644)]);
    fs::write(archives.0.join(glibc.pack_archive()), bytes).expect("write a pack");
    let lock = Toolchain::lock_from_dir(&archives.0).expect("a lock");
    let cache = Temp::new("glibc-cache");
    let toolchain = toolchain(lock, &cache.0);
    let part = toolchain.pack(glibc).expect("the pack");
    assert_eq!(part.label(), "linux/amd64-glibc");
    let error = toolchain
        .pack(linux)
        .expect_err("the lock has no such pack");
    assert!(error.0.contains("(pack-linux-amd64.tar.zst)"), "{error}");
    damage(&part.dir, "change");
    let parts = toolchain.verify().expect("verify");
    let repair = parts[0].repair.as_deref().expect("a way out");
    assert!(
        repair.contains("fetch --target linux/amd64 --libc glibc`"),
        "{repair}"
    );
}

/// Serves files at `http://127.0.0.1:<port>/<name>` and gives the address.
fn serve(files: HashMap<String, Vec<u8>>) -> String {
    answer(move |name, stream| {
        let reply = match files.get(name) {
            Some(body) => [&head(body.len()), &body[..]].concat(),
            None => {
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
            }
        };
        let _ = stream.write_all(&reply);
    })
}

/// The first part of an answer with a file of `length` bytes.
fn head(length: usize) -> Vec<u8> {
    format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n").into_bytes()
}

/// Starts an HTTP server and gives its address. `reply` gets the name of
/// each file that is asked for and the connection, in a thread of its own.
/// The connection closes when it returns.
fn answer(reply: impl Fn(&str, &mut TcpStream) + Send + Sync + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a port");
    let address = format!("http://{}", listener.local_addr().expect("an address"));
    let reply = Arc::new(reply);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let reply = Arc::clone(&reply);
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().expect("clone the stream"));
                let mut request = String::new();
                let _ = reader.read_line(&mut request);
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) if line == "\r\n" => break,
                        Ok(_) => {}
                    }
                }
                let path = request.split(' ').nth(1).unwrap_or("/");
                reply(path.trim_start_matches('/'), &mut stream);
            });
        }
    });
    address
}

/// The files of `dir`, by name.
fn read_files(dir: &Path) -> HashMap<String, Vec<u8>> {
    fs::read_dir(dir)
        .expect("read the directory")
        .map(|e| {
            let e = e.expect("an entry");
            (
                e.file_name().into_string().expect("a name"),
                fs::read(e.path()).expect("read a file"),
            )
        })
        .collect()
}

/// A toolchain with `lock`, a cache in `cache`, and nothing else.
fn toolchain(lock: Lock, cache: &Path) -> Toolchain {
    Toolchain {
        lock,
        development: Vec::new(),
        release: None,
        cache: cache.join("toolchain"),
        offline: false,
        network: Network::default(),
    }
}

/// The lock of the archives in `dir`, with the address `address`.
fn lock_at(dir: &Path, address: &str) -> Lock {
    let mut lock = Toolchain::lock_from_dir(dir).expect("a lock of the archives");
    lock.packs = Some(address.to_owned());
    lock.kits = Some(address.to_owned());
    lock
}

#[test]
fn the_lock_of_a_directory_names_each_archive() {
    let temp = Temp::new("lock");
    write_archives(&temp.0);
    fs::write(temp.0.join("notes.txt"), "not an archive").expect("write");
    let lock = Toolchain::lock_from_dir(&temp.0).expect("a lock");
    let address = format!(
        "file:{}",
        fs::canonicalize(&temp.0).expect("a path").display()
    );
    assert_eq!(lock.packs.as_deref(), Some(address.as_str()));
    assert_eq!(lock.kits.as_deref(), Some(address.as_str()));
    let names: Vec<(Kind, &str)> = lock
        .archives
        .iter()
        .map(|a| (a.kind, a.name.as_str()))
        .collect();
    let mut packs = vec![host().pack_archive(), "pack-linux-arm64.tar.zst".to_owned()];
    packs.sort();
    packs.dedup();
    let mut expected: Vec<(Kind, &str)> = packs.iter().map(|n| (Kind::Pack, n.as_str())).collect();
    let kit = host().kit_archive();
    expected.push((Kind::Kit, &kit));
    assert_eq!(names, expected);
    for a in &lock.archives {
        let bytes = fs::read(temp.0.join(&a.name)).expect("read");
        assert_eq!(a.digest, hex(&Sha256::digest(&bytes)));
    }
    assert_eq!(Lock::parse(&lock.to_string()), Ok(lock));

    let empty = Temp::new("lock-empty");
    let err = Toolchain::lock_from_dir(&empty.0).expect_err("no archive");
    assert!(err.0.contains("has no archive"), "{err}");
}

#[test]
fn fetch_downloads_checks_and_unpacks_read_only() {
    let archives = Temp::new("fetch-archives");
    write_archives(&archives.0);
    let address = serve(read_files(&archives.0));
    let lock = lock_at(&archives.0, &address);
    let cache = Temp::new("fetch-cache");
    let toolchain = toolchain(lock.clone(), &cache.0);

    let parts = toolchain.fetch(&[host()]).expect("fetch");
    assert_eq!(parts.len(), 2);
    for part in &parts {
        let archive = lock
            .by_digest(&part.digest)
            .expect("an archive of the lock");
        assert_eq!(part.kind, archive.kind);
        assert_eq!(part.source, Source::Cache);
        assert_eq!(part.dir, cache.0.join("toolchain").join(&archive.digest));
        assert_eq!(part.verify(), Vec::<String>::new());
        let mode = |p: &Path| fs::metadata(p).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode(&part.dir), 0o555);
        assert_eq!(mode(&part.dir.join(part.kind.manifest())), 0o444);
    }
    let parts = toolchain.resolve(host()).expect("resolve");
    let lld = parts.kit.program("lld").expect("the program lld");
    assert_eq!(
        fs::metadata(&lld).expect("metadata").permissions().mode() & 0o777,
        0o555
    );
    assert_eq!(parts.warnings(), Vec::<String>::new());

    let entries = toolchain.list().expect("list");
    let present = entries
        .iter()
        .filter(|e| matches!(e, Entry::Present(_)))
        .count();
    let missing: Vec<&str> = entries
        .iter()
        .filter_map(|e| match e {
            Entry::Missing(a, _) => Some(a.name.as_str()),
            Entry::Present(_) => None,
        })
        .collect();
    assert_eq!(present, 2);
    if host().name() != "linux/arm64" {
        assert_eq!(missing, ["pack-linux-arm64.tar.zst"]);
    }
    // Nothing is left in the work directory.
    let tmp = fs::read_dir(cache.0.join("toolchain/tmp")).expect("tmp");
    assert_eq!(tmp.count(), 0);

    // A process that stopped between the rename and the change of the
    // mode left a writable part. The next lookup makes it read-only.
    let dir = &parts.pack.dir;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).expect("chmod");
    toolchain.resolve(host()).expect("resolve");
    assert_eq!(
        fs::metadata(dir).expect("metadata").permissions().mode() & 0o777,
        0o555
    );
}

#[test]
fn install_reads_the_archive_once() {
    let archives = Temp::new("once-archives");
    write_archives(&archives.0);
    let lock = Toolchain::lock_from_dir(&archives.0).expect("a lock");
    let cache = Temp::new("once-cache");
    let toolchain = toolchain(lock, &cache.0);
    // A named pipe gives its bytes once. An install that opened the file a
    // second time, to unpack it after the check of its digest, would wait
    // for ever, and could read other bytes than the checked ones.
    let pack = host().pack_archive();
    let bytes = fs::read(archives.0.join(&pack)).expect("read");
    let fifo = archives.0.join("pipe.tar.zst");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo");
    assert!(status.success());
    let writer = {
        let fifo = fifo.clone();
        std::thread::spawn(move || fs::write(fifo, bytes).expect("write the pipe"))
    };
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(toolchain.install(&fifo));
    });
    let part = receive
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("install reads the archive once and ends")
        .expect("install");
    writer.join().expect("the writer");
    assert_eq!(part.kind, Kind::Pack);
    assert_eq!(part.verify(), Vec::<String>::new());
}

#[test]
fn an_archive_with_one_changed_byte_is_refused() {
    let archives = Temp::new("changed-archives");
    write_archives(&archives.0);
    let lock = Toolchain::lock_from_dir(&archives.0).expect("a lock");
    let changed = Temp::new("changed-files");
    let mut files = read_files(&archives.0);
    for (name, bytes) in &mut files {
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        fs::write(changed.0.join(name), &bytes).expect("write");
    }
    let address = serve(files);
    let pack = host().pack_archive();

    // Each row: what is done, and a part of the message.
    let rows: [(&str, &str); 2] = [
        ("fetch", "toolchain.lock gives"),
        ("install", "toolchain.lock gives"),
    ];
    for (how, message) in rows {
        let cache = Temp::new("changed-cache");
        let mut lock = lock.clone();
        lock.packs = Some(address.clone());
        lock.kits = Some(address.clone());
        let toolchain = toolchain(lock, &cache.0);
        let err = match how {
            "fetch" => toolchain.fetch(&[host()]).expect_err("a changed archive"),
            _ => toolchain
                .install(&changed.0.join(&pack))
                .expect_err("a changed archive"),
        };
        assert!(err.0.contains(message), "{how}: {err}");
        assert!(err.0.contains("not installed"), "{how}: {err}");
        let parts = toolchain.verify().expect("verify");
        assert_eq!(parts, Vec::new(), "{how}");
    }
}

#[test]
fn offline_fetch_names_the_files_to_install() {
    let archives = Temp::new("offline-archives");
    write_archives(&archives.0);
    let lock = Toolchain::lock_from_dir(&archives.0).expect("a lock");
    let cache = Temp::new("offline-cache");
    let mut toolchain = toolchain(lock.clone(), &cache.0);
    toolchain.offline = true;

    let err = toolchain.fetch(&[host()]).expect_err("offline");
    for name in [host().kit_archive(), host().pack_archive()] {
        let archive = lock.by_name(&name).expect("an archive");
        assert!(err.0.contains(&lock.url(archive)), "{err}");
    }
    assert!(err.0.contains("runcil toolchain install"), "{err}");
    let err = toolchain.resolve(host()).expect_err("offline");
    for name in [host().kit_archive(), host().pack_archive()] {
        assert!(err.0.contains(&name), "{err}");
    }

    // Archives installed by hand make the same fetch work offline.
    for name in [host().kit_archive(), host().pack_archive()] {
        let part = toolchain.install(&archives.0.join(&name)).expect("install");
        assert_eq!(part.source, Source::Cache);
    }
    assert_eq!(toolchain.fetch(&[host()]).expect("fetch").len(), 2);
}

#[test]
fn fetch_reads_a_file_address() {
    let archives = Temp::new("file-archives");
    // The address of a directory with a space reads back from the text.
    let dir = archives.0.join("toolchain parts");
    fs::create_dir(&dir).expect("create the directory of the archives");
    write_archives(&dir);
    let lock = Toolchain::lock_from_dir(&dir).expect("a lock");
    let lock = Lock::parse(&lock.to_string()).expect("the text of the lock");
    assert!(
        lock.packs
            .as_deref()
            .is_some_and(|a| a.ends_with("/toolchain parts"))
    );
    let cache = Temp::new("file-cache");
    let all: Vec<Target> = [host(), Target::parse("linux/arm64").expect("a target")]
        .into_iter()
        .collect();
    let parts = toolchain(lock, &cache.0).fetch(&all).expect("fetch");
    assert_eq!(parts.len(), 3);
}

/// What the server of a row does with a request, given its number from 0.
type Reply = fn(usize, &[u8], &mut TcpStream);

#[test]
fn a_broken_download_starts_again_and_a_dead_one_ends() {
    let archives = Temp::new("network-archives");
    write_archives(&archives.0);
    // A fixed sleep can end before a delayed client even starts its
    // next read. Keep the connection idle until the client closes it.
    // The server timeout bounds the test if the client never gives up.
    fn idle(to: &mut TcpStream) {
        to.set_read_timeout(Some(Duration::from_secs(10)))
            .expect("bound the idle connection");
        let _ = to.read(&mut [0]);
    }
    fn half(body: &[u8]) -> Vec<u8> {
        [&head(body.len()), &body[..body.len() / 2]].concat()
    }
    fn full(body: &[u8]) -> Vec<u8> {
        [&head(body.len()), body].concat()
    }
    fn status(line: &str) -> Vec<u8> {
        format!("HTTP/1.1 {line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes()
    }

    // Each row: the name, the limit for the time without data in
    // milliseconds, the server, the number of requests that it gets, and a
    // part of the message, or none if the download succeeds.
    let rows: [(&str, u64, Reply, usize, Option<&str>); 7] = [
        (
            "an error of the server, then a cut answer, then the file",
            20_000,
            |n, body, to| {
                let reply = match n {
                    0 => status("503 Service Unavailable"),
                    1 => half(body),
                    _ => full(body),
                };
                let _ = to.write_all(&reply);
            },
            3,
            None,
        ),
        (
            "half of the file, and then nothing",
            200,
            |_, body, to| {
                let _ = to.write_all(&half(body));
                idle(to);
            },
            3,
            Some("the server sent nothing for 0.2 s (3 attempts)"),
        ),
        (
            "no answer at all",
            200,
            |_, _, to| idle(to),
            3,
            Some("the server sent nothing for 0.2 s (3 attempts)"),
        ),
        (
            "a slow server that goes on sending",
            1_000,
            |_, body, to| {
                let _ = to.write_all(&head(body.len()));
                for part in body.chunks(body.len().div_ceil(5)) {
                    std::thread::sleep(Duration::from_millis(300));
                    let _ = to.write_all(part);
                }
            },
            1,
            None,
        ),
        (
            "no such file",
            20_000,
            |_, _, to| {
                let _ = to.write_all(&status("404 Not Found"));
            },
            1,
            Some("404"),
        ),
        (
            "a size above the limit",
            20_000,
            |_, _, to| {
                let _ = to.write_all(&head(100_001));
            },
            1,
            Some("the file is larger than 100000 bytes"),
        ),
        (
            "an answer without an end",
            20_000,
            |_, _, to| {
                let _ = to.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
                while to.write_all(&[0; 1000]).is_ok() {}
            },
            1,
            Some("the file is larger than 100000 bytes"),
        ),
    ];
    for (name, idle, reply, requests, message) in rows {
        let files = read_files(&archives.0);
        let count = Arc::new(AtomicUsize::new(0));
        let address = {
            let count = Arc::clone(&count);
            answer(move |file, stream| {
                let n = count.fetch_add(1, Ordering::SeqCst);
                reply(n, &files[file], stream);
            })
        };
        let cache = Temp::new("network-cache");
        let mut toolchain = toolchain(lock_at(&archives.0, &address), &cache.0);
        toolchain.network = Network {
            idle: Duration::from_millis(idle),
            pause: Duration::from_millis(1),
            limit: 100_000,
            progress: None,
        };
        let result = toolchain.pack(host());
        match message {
            None => {
                let part = result.expect(name);
                assert_eq!(part.verify(), Vec::<String>::new(), "{name}");
            }
            Some(message) => {
                let err = result.expect_err(name);
                assert!(err.0.contains(message), "{name}: {err}");
                assert!(err.0.contains(&host().pack_archive()), "{name}: {err}");
            }
        }
        assert_eq!(count.load(Ordering::SeqCst), requests, "{name}");
        let tmp = fs::read_dir(cache.0.join("toolchain/tmp")).expect("tmp");
        assert_eq!(tmp.count(), 0, "{name}");
    }
}

#[test]
fn a_host_without_an_address_fails_at_once() {
    let archives = Temp::new("host-archives");
    write_archives(&archives.0);
    // A label has at most 63 characters, so no name server is asked.
    let address = format!("http://{}.test", "a".repeat(64));
    let cache = Temp::new("host-cache");
    let mut toolchain = toolchain(lock_at(&archives.0, &address), &cache.0);
    toolchain.network.pause = Duration::from_millis(1);
    let err = toolchain.pack(host()).expect_err("no address");
    assert!(err.0.ends_with(": host not found"), "{err}");
}

#[test]
fn a_download_tells_its_progress() {
    static STATES: Mutex<Vec<String>> = Mutex::new(Vec::new());
    fn note(state: Option<Progress<'_>>) {
        let text = state.map_or_else(
            || "end".to_owned(),
            |s| format!("{} {} {} {:?}", s.name, s.attempt, s.done, s.total),
        );
        STATES.lock().expect("the states").push(text);
    }
    let archives = Temp::new("progress-archives");
    write_archives(&archives.0);
    let files = read_files(&archives.0);
    let pack = host().pack_archive();
    let size = files[&pack].len();
    let count = AtomicUsize::new(0);
    let address = answer(move |file, stream| {
        let body = &files[file];
        if count.fetch_add(1, Ordering::SeqCst) == 0 {
            return;
        }
        let _ = stream.write_all(&[&head(body.len()), &body[..]].concat());
    });
    let cache = Temp::new("progress-cache");
    let mut toolchain = toolchain(lock_at(&archives.0, &address), &cache.0);
    toolchain.network.pause = Duration::from_millis(1);
    toolchain.network.progress = Some(note);
    toolchain.pack(host()).expect("a pack");
    let states = STATES.lock().expect("the states");
    assert_eq!(
        states[..3],
        [
            format!("{pack} 1 0 None"),
            format!("{pack} 2 0 None"),
            format!("{pack} 2 0 Some({size})"),
        ]
    );
    assert_eq!(
        states[states.len() - 2..],
        [format!("{pack} 2 {size} Some({size})"), "end".to_owned()]
    );
}

#[test]
fn verify_finds_a_changed_or_missing_file() {
    let archives = Temp::new("verify-archives");
    write_archives(&archives.0);
    let lock = Toolchain::lock_from_dir(&archives.0).expect("a lock");
    let cache = Temp::new("verify-cache");
    let toolchain = toolchain(lock, &cache.0);
    let part = toolchain
        .install(&archives.0.join(host().pack_archive()))
        .expect("install");
    let file = part.dir.join("rt.bc");

    // Each row: a change of the file, and a part of the message.
    let rows: [(&str, &str); 2] = [("change", "the digest is"), ("remove", "rt.bc")];
    for (change, message) in rows {
        fs::set_permissions(&part.dir, fs::Permissions::from_mode(0o755)).expect("chmod");
        if change == "change" {
            fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).expect("chmod");
            fs::write(&file, b"runtime bitcodE").expect("write");
        } else {
            fs::remove_file(&file).expect("remove");
        }
        let parts = toolchain.verify().expect("verify");
        assert_eq!(parts.len(), 1);
        let problems = &parts[0].problems;
        assert_eq!(problems.len(), 1, "{change}: {problems:?}");
        assert!(problems[0].contains(message), "{change}: {problems:?}");
    }
}

/// Damages the part in `dir`: a file of another content, no file, a manifest
/// that is no JSON, or a program that nobody can execute.
fn damage(dir: &Path, how: &str) {
    let chmod = |path: &Path, mode| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
    };
    chmod(dir, 0o755);
    let kit = dir.join("kit.json").exists();
    let file = dir.join(match (how, kit) {
        ("manifest", false) => "pack.json",
        ("manifest", true) => "kit.json",
        (_, false) => "rt.bc",
        (_, true) => "bin/rust-lld",
    });
    chmod(file.parent().expect("a directory"), 0o755);
    if how == "mode" {
        return chmod(&file, 0o644);
    }
    fs::remove_file(&file).expect("remove");
    if how != "remove" {
        fs::write(&file, "damaged").expect("write");
    }
}

#[test]
fn fetch_and_install_replace_a_damaged_part() {
    let archives = Temp::new("repair-archives");
    write_archives(&archives.0);
    let lock = Toolchain::lock_from_dir(&archives.0).expect("a lock");
    let pack = archives.0.join(host().pack_archive());
    let cache = Temp::new("repair-cache");
    let toolchain = toolchain(lock, &cache.0);
    let part = toolchain.install(&pack).expect("install");

    for how in ["change", "remove", "manifest"] {
        for with in ["fetch", "install"] {
            damage(&part.dir, how);
            if with == "fetch" {
                toolchain.fetch(&[host()]).expect("fetch");
            } else {
                toolchain.install(&pack).expect("install");
            }
            let parts = toolchain.verify().expect("verify");
            assert!(
                parts.iter().all(|p| p.problems.is_empty()),
                "{with} after {how}: {parts:?}"
            );
            assert!(
                parts.iter().any(|p| p.dir == part.dir),
                "{with} after {how}"
            );
            let mode = fs::metadata(&part.dir).expect("metadata").permissions();
            assert_eq!(mode.mode() & 0o777, 0o555, "{with} after {how}");
            let tmp = fs::read_dir(cache.0.join("toolchain/tmp")).expect("tmp");
            assert_eq!(tmp.count(), 0, "{with} after {how}");
        }
    }

    // Offline, a damaged part is one that has to be installed by hand.
    damage(&part.dir, "change");
    let mut offline = toolchain.clone();
    offline.offline = true;
    let err = offline.fetch(&[host()]).expect_err("offline");
    assert!(err.0.contains(&host().pack_archive()), "{err}");

    // A manifest that cannot be read stops a build, and the error says what
    // to do.
    damage(&part.dir, "manifest");
    let err = toolchain.pack(host()).expect_err("a damaged manifest");
    let repair = format!("`runcil toolchain fetch --target {}`", host().name());
    assert!(err.0.contains(&repair), "{err}");
}

/// The kit of another machine is in `archives` too.
fn write_other_kit(archives: &Path) -> Target {
    let other = Target::all()
        .find(|t| t.kit_host() != host().kit_host())
        .expect("another machine");
    let lld: &[u8] = b"#!/bin/sh\n";
    let kit = manifest(
        Kind::Kit,
        other.kit_host(),
        "23.1.5",
        &[("bin/rust-lld", lld)],
    );
    let bytes = archive(&[("kit.json", &kit, 0o644), ("bin/rust-lld", lld, 0o755)]);
    fs::write(archives.join(other.kit_archive()), bytes).expect("write a kit");
    other
}

/// `verify` judges each part on its own, and the way out that it names for a
/// damaged one leaves no damaged part (#507, #508).
#[test]
fn the_repair_that_verify_names_repairs() {
    let archives = Temp::new("way-out-archives");
    write_archives(&archives.0);
    let other = write_other_kit(&archives.0);
    let linux = Target::parse("linux/arm64").expect("a target");
    let lock = Toolchain::lock_from_dir(&archives.0).expect("a lock");
    let digest = |name: &str| lock.by_name(name).expect("an archive").digest.clone();
    let host_kit = digest(&host().kit_archive());
    let other_kit = digest(&other.kit_archive());
    let host_pack = digest(&host().pack_archive());
    let linux_pack = digest(&linux.pack_archive());

    let clean = "This runcil does not use the part; `runcil toolchain clean` removes it";
    let fetch = "`runcil toolchain fetch` replaces a damaged part";
    let fetch_host = format!(
        "`runcil toolchain fetch --target {}` replaces a damaged part",
        host()
    );
    let fetch_linux = "`runcil toolchain fetch --target linux/arm64` replaces a damaged part";
    let unpack = "Unpack the full archive of this runcil again to replace the part";
    let build = "Build the part of RUNCIL_TOOLCHAIN again";
    // Each row: whether the full archive is next to the binary, the place of
    // the damaged part, its digest, and the way out.
    let rows: [(bool, &str, &str, &str); 9] = [
        (false, "cache", &host_kit, fetch),
        (false, "cache", &host_pack, &fetch_host),
        (false, "cache", &linux_pack, fetch_linux),
        (false, "cache", &other_kit, clean),
        (true, "cache", &host_kit, clean),
        (true, "cache", &host_pack, clean),
        (true, "full", &host_kit, unpack),
        (true, "full", &host_pack, unpack),
        (false, "development", &host_kit, build),
    ];
    for (full, place, digest, way_out) in rows {
        let temp = Temp::new("way-out");
        let at = |place: &str| toolchain(lock.clone(), &temp.0.join(place));
        // The kit of another machine was copied by hand.
        let fill = |to: &Toolchain| {
            to.fetch(&[host(), linux]).expect("fetch");
            to.install(&archives.0.join(other.kit_archive()))
                .expect("install");
        };
        let mut toolchain = at("cache");
        fill(&toolchain);
        if full {
            fill(&at("full"));
            toolchain.release = Some(temp.0.join("full/toolchain"));
        }
        if place == "development" {
            fill(&at("development"));
            toolchain.development = vec![temp.0.join("development/toolchain")];
        }
        let dir = temp.0.join(place).join("toolchain").join(digest);
        for how in ["change", "remove", "manifest", "mode"] {
            if how == "mode" && !dir.join("kit.json").exists() {
                continue;
            }
            let row = format!("{how} {place} {way_out} {full}");
            let before = toolchain.verify().expect("verify");
            assert!(
                before.iter().all(|p| p.problems.is_empty()),
                "{row}: {before:?}"
            );
            damage(&dir, how);
            let after = toolchain.verify().expect("verify");
            let failed: Vec<_> = after.iter().filter(|p| !p.problems.is_empty()).collect();
            assert_eq!(failed.len(), 1, "{row}: {failed:?}");
            assert_eq!(failed[0].dir, dir, "{row}");
            assert_eq!(failed[0].repair.as_deref(), Some(way_out), "{row}");
            assert_eq!(after.len(), before.len(), "{row}");
            // A manifest says what a part is, unless the lock knows it.
            if how != "manifest" || place != "development" {
                let label = &before
                    .iter()
                    .find(|p| p.dir == dir)
                    .expect("the part")
                    .label;
                assert_eq!(&failed[0].label, label, "{row}");
            }

            // What the sentence says.
            match way_out.split('`').nth(1) {
                Some("runcil toolchain clean") => {
                    assert_eq!(toolchain.clean(false).expect("clean"), [&*dir], "{row}");
                }
                Some(command) => {
                    let target = command.strip_prefix("runcil toolchain fetch");
                    let target = target.expect("a fetch").strip_prefix(" --target ");
                    let target = target.map_or(Ok(host()), Target::parse).expect("a target");
                    toolchain.fetch(&[target]).expect("fetch");
                }
                None => {
                    rcl_toolchain::remove(&dir).expect("remove");
                    fill(&at(place));
                }
            }
            let parts = toolchain.verify().expect("verify");
            assert!(
                parts.iter().all(|p| p.problems.is_empty()),
                "{row}: {parts:?}"
            );
            let kit = toolchain.kit().expect("a kit");
            let lld = std::process::Command::new(kit.program("lld").expect("lld"));
            assert!({ lld }.status().expect("start lld").success(), "{row}");
            // The next row starts with every part.
            fill(&at("cache"));
        }
        // An intact part that this machine does not need stays: it can be
        // for another runcil with the same cache, or for another machine.
        assert_eq!(
            toolchain.clean(false).expect("clean"),
            Vec::<PathBuf>::new()
        );
    }
}

#[test]
fn a_damaged_part_of_the_full_archive_needs_the_archive() {
    let archives = Temp::new("full-archives");
    write_archives(&archives.0);
    let lock = Toolchain::lock_from_dir(&archives.0).expect("a lock");
    let full = Temp::new("full-lib");
    toolchain(lock.clone(), &full.0)
        .fetch(&[host()])
        .expect("fetch");
    let cache = Temp::new("full-cache");
    let mut toolchain = toolchain(lock, &cache.0);
    toolchain.release = Some(full.0.join("toolchain"));
    let part = toolchain.pack(host()).expect("a pack");
    assert_eq!(part.source, Source::Release);

    for how in ["change", "manifest"] {
        damage(&part.dir, how);
        let pack = archives.0.join(host().pack_archive());
        for result in [
            toolchain.fetch(&[host()]).map(|_| ()),
            toolchain.install(&pack).map(|_| ()),
        ] {
            let err = result.expect_err("a damaged part");
            assert!(err.0.contains("Unpack the full archive"), "{how}: {err}");
        }
    }
}

#[test]
fn clean_removes_parts_and_the_leftovers_of_a_download() {
    let archives = Temp::new("clean-archives");
    write_archives(&archives.0);
    let lock = Toolchain::lock_from_dir(&archives.0).expect("a lock");
    let cache = Temp::new("clean-cache");
    let toolchain = toolchain(lock, &cache.0);
    let used = toolchain
        .install(&archives.0.join(host().pack_archive()))
        .expect("install");
    let parts = cache.0.join("toolchain");
    let old = parts.join("0".repeat(64));
    let leftovers = |now: &str| {
        // An unpacked part of an interrupted download is read-only.
        for name in ["old", now] {
            let dir = parts.join("tmp").join(name).join("part/licenses");
            fs::create_dir_all(&dir).expect("mkdir");
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).expect("chmod");
        }
        let two_days = std::time::Duration::from_secs(48 * 60 * 60);
        fs::File::open(parts.join("tmp/old"))
            .and_then(|f| f.set_modified(std::time::SystemTime::now() - two_days))
            .expect("make it old");
    };
    let names = || {
        let mut names: Vec<String> = read_names(&parts.join("tmp"));
        names.sort();
        names
    };

    // Each row: what is done, and the parts that it removes.
    let rows: [(&str, Vec<&PathBuf>); 4] = [
        ("sweep", vec![]),
        ("install", vec![]),
        ("clean", vec![&old]),
        ("clean --all", vec![&old, &used.dir]),
    ];
    for (how, expected) in rows {
        fs::create_dir_all(old.join("bin")).expect("mkdir");
        fs::set_permissions(&old, fs::Permissions::from_mode(0o555)).expect("chmod");
        leftovers("new");
        let removed = match how {
            "sweep" => rcl_toolchain::sweep(&cache.0).map(|()| Vec::new()),
            "install" => toolchain
                .install(&archives.0.join(host().kit_archive()))
                .map(|kit| {
                    rcl_toolchain::remove(&kit.dir).expect("remove the kit");
                    Vec::new()
                }),
            _ => toolchain.clean(how.ends_with("--all")),
        }
        .expect(how);
        assert_eq!(removed.iter().collect::<Vec<_>>(), expected, "{how}");
        assert_eq!(names(), ["new"], "{how}");
        assert_eq!(old.exists(), expected.is_empty(), "{how}");
        assert_eq!(used.dir.exists(), expected.len() < 2, "{how}");
    }
}

/// The names in `dir`.
fn read_names(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .expect("read the directory")
        .map(|e| {
            let name = e.expect("an entry").file_name();
            name.into_string().expect("a name")
        })
        .collect()
}

#[test]
fn unsafe_entries_are_refused() {
    // Each row: the name of the entry, its kind, and a part of the message.
    let rows: [(&[u8], tar::EntryType, &str); 3] = [
        (
            b"../outside",
            tar::EntryType::Regular,
            "not a plain relative path",
        ),
        (
            b"/etc/outside",
            tar::EntryType::Regular,
            "not a plain relative path",
        ),
        (
            b"link",
            tar::EntryType::Symlink,
            "files and directories only",
        ),
    ];
    for (name, kind, message) in rows {
        let archives = Temp::new("unsafe-archives");
        let mut header = tar::Header::new_old();
        header.as_old_mut().name[..name.len()].copy_from_slice(name);
        header.set_entry_type(kind);
        header.set_size(0);
        header.set_mode(0o644);
        if kind == tar::EntryType::Symlink {
            header.set_link_name("/etc/passwd").expect("a link");
        }
        header.set_cksum();
        let mut tar = tar::Builder::new(Vec::new());
        tar.append(&header, &[][..]).expect("append");
        let tar = tar.into_inner().expect("finish");
        let bytes = ruzstd::encoding::compress_to_vec(
            &tar[..],
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        let file = archives.0.join(host().pack_archive());
        fs::write(&file, bytes).expect("write");
        let lock = Toolchain::lock_from_dir(&archives.0).expect("a lock");
        let cache = Temp::new("unsafe-cache");
        let err = toolchain(lock, &cache.0)
            .install(&file)
            .expect_err("an unsafe entry");
        assert!(err.0.contains(message), "{name:?}: {err}");
        assert!(
            !archives
                .0
                .parent()
                .expect("a parent")
                .join("outside")
                .exists()
        );
    }
}

#[test]
fn development_parts_come_first_and_are_not_verified() {
    let packs = Temp::new("dev-packs");
    let kits = Temp::new("dev-kits");
    let pack_dir = packs.0.join(host().name().replace('/', "-"));
    let kit_dir = kits.0.join(host().kit_host());
    fs::create_dir_all(packs.0.join("build")).expect("a directory without a part");
    fs::create_dir_all(&pack_dir).expect("mkdir");
    fs::create_dir_all(&kit_dir).expect("mkdir");
    let pack_json = manifest(Kind::Pack, host().rust(), "23.1.5", &[]);
    fs::write(pack_dir.join("pack.json"), &pack_json).expect("write");
    // The name sorts before the normal pack, and the pack is still not used.
    let test_dir = packs.0.join("a-test");
    fs::create_dir_all(&test_dir).expect("mkdir");
    let mut test: serde_json::Value = serde_json::from_slice(&pack_json).expect("JSON");
    test["variant"] = "test".into();
    fs::write(test_dir.join("pack.json"), test.to_string()).expect("write");

    // Each row: the LLVM of the kit, and the error, if any.
    let rows: [(&str, Option<&str>); 2] = [("23.1.5", None), ("22.1.2", Some("has LLVM 22.1.2"))];
    for (llvm, error) in rows {
        let kit_json = manifest(Kind::Kit, host().kit_host(), llvm, &[]);
        fs::write(kit_dir.join("kit.json"), &kit_json).expect("write");
        let cache = Temp::new("dev-cache");
        let mut toolchain = toolchain(Lock::default(), &cache.0);
        toolchain.development = vec![packs.0.clone(), kits.0.clone()];
        match (toolchain.resolve(host()), error) {
            (Ok(parts), None) => {
                assert_eq!(parts.pack.dir, pack_dir);
                assert_eq!(parts.kit.dir, kit_dir);
                assert_eq!(parts.pack.source, Source::Development);
                assert_eq!(parts.pack.digest, hex(&Sha256::digest(&pack_json)));
                assert_eq!(parts.kit.digest, hex(&Sha256::digest(&kit_json)));
                let warnings = parts.warnings();
                assert_eq!(warnings.len(), 2, "{warnings:?}");
                assert!(warnings.iter().all(|w| w.contains("is not verified")));
            }
            (Err(e), Some(message)) => assert!(e.0.contains(message), "{e}"),
            (other, _) => panic!("LLVM {llvm}: {other:?}"),
        }
    }
}

#[test]
fn a_lock_without_archives_has_no_released_toolchain() {
    let cache = Temp::new("empty");
    let toolchain = toolchain(Lock::default(), &cache.0);
    for err in [
        toolchain.resolve(host()).expect_err("no toolchain"),
        toolchain.fetch(&[host()]).expect_err("no toolchain"),
    ] {
        assert!(err.0.contains("has no released toolchain"), "{err}");
        // A release refuses RUNCIL_TOOLCHAIN, so it does not suggest it.
        assert_eq!(
            err.0.contains("RUNCIL_TOOLCHAIN"),
            !rcl_toolchain::RELEASE,
            "{err}"
        );
    }
}

#[test]
fn the_lock_of_this_crate_is_valid() {
    Lock::parse(rcl_toolchain::LOCK).expect("toolchain.lock of the repository");
}

#[test]
fn a_lock_that_is_not_valid_is_refused() {
    let digest = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
    // Each row: the text after the header, and a part of the message.
    let rows = [
        (
            format!("pack {digest} pack-linux-amd64.tar.zst"),
            "not the address of the packs",
        ),
        ("packs ftp://example.com".to_owned(), "does not start with"),
        (
            format!(
                "packs file:/x\npack {} pack-linux-amd64.tar.zst",
                &digest[1..]
            ),
            "not a SHA-256",
        ),
        (
            format!("packs file:/x\npack {digest} linux-amd64.tar.zst"),
            "not the name of a pack",
        ),
        (
            format!("kits file:/x\nkit {digest} pack-linux-amd64.tar.zst"),
            "not the name of a kit",
        ),
        (
            format!("packs file:/x\npack {digest} pack-a.tar.zst\npack {digest} pack-b.tar.zst"),
            "the same digest",
        ),
        ("rust 1.100.1\nrust 1.100.2".to_owned(), "given twice"),
        ("runtime".to_owned(), "cannot read the line"),
        ("source somewhere".to_owned(), "cannot read the line"),
    ];
    for (text, message) in rows {
        let text = format!("{}\n{text}\n", rcl_toolchain::HEADER);
        let err = Lock::parse(&text).expect_err(&text);
        assert!(err.contains(message), "{text}: {err}");
    }

    let text = format!(
        "{}\nruntime v0.1.0\npacks https://example.com/v0.1.0\npack {digest} pack-linux-amd64.tar.zst\nrust 1.100.1\nkits https://example.com/kit-1.100.1\n",
        rcl_toolchain::HEADER
    );
    let lock = Lock::parse(&text).expect("a lock");
    assert_eq!(lock.to_string(), text);
}
