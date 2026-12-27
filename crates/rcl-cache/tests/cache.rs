//! Tests of the build cache: keys, sizes, builds, locks, the trim and the
//! permissions of the directory.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use rcl_cache::{Cache, Error, Inputs, Key, PROGRAM, USED, parse_size};

/// A directory for one test, removed at the end.
struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Temp {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("cache-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create the directory of the test");
        Temp(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const INPUTS: Inputs = Inputs {
    ir: b"define i32 @main() {\n  ret i32 0\n}\n",
    pack: "1111111111111111111111111111111111111111111111111111111111111111",
    kit: "2222222222222222222222222222222222222222222222222222222222222222",
    link: "objects",
    variant: "normal",
};

/// A key that differs by `n`.
fn key(n: usize) -> Key {
    let ir = format!("; {n}\n");
    Key::new(&Inputs {
        ir: ir.as_bytes(),
        ..INPUTS
    })
}

#[test]
fn each_part_of_the_key_changes_it() {
    let base = Key::new(&INPUTS);
    assert_eq!(base, Key::new(&INPUTS), "the same inputs give the same key");
    assert_eq!(base.as_str().len(), 64);
    assert!(
        base.as_str()
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    );
    let rows = [
        Inputs {
            ir: b"define i32 @main() {\n  ret i32 1\n}\n",
            ..INPUTS
        },
        Inputs {
            pack: "3333333333333333333333333333333333333333333333333333333333333333",
            ..INPUTS
        },
        Inputs {
            kit: "3333333333333333333333333333333333333333333333333333333333333333",
            ..INPUTS
        },
        Inputs {
            link: "merged",
            ..INPUTS
        },
        Inputs {
            variant: "test",
            ..INPUTS
        },
    ];
    let mut keys = vec![base];
    for inputs in rows {
        let key = Key::new(&inputs);
        assert!(!keys.contains(&key), "{inputs:?}");
        keys.push(key);
    }
}

#[test]
fn sizes_have_the_form_of_the_size_limits() {
    let rows: [(&str, Option<u64>); 12] = [
        ("1000000", Some(1_000_000)),
        ("1B", Some(1)),
        ("4KiB", Some(4096)),
        ("512MiB", Some(512 << 20)),
        ("2GiB", Some(2 << 30)),
        ("1TiB", Some(1 << 40)),
        ("0", None),
        ("0GiB", None),
        ("", None),
        ("1 GiB", None),
        ("1gib", None),
        ("99999999999TiB", None),
    ];
    for (text, size) in rows {
        assert_eq!(parse_size(text), size, "{text:?}");
    }
}

/// Builds a program of `bytes` bytes into the work directory, with an
/// intermediate file next to it.
fn build(work: &Path, bytes: usize) -> Result<PathBuf, Error> {
    fs::write(work.join("scenario.ll"), "; the module").expect("write");
    let program = work.join("a.out");
    fs::write(&program, vec![b'x'; bytes]).expect("write");
    Ok(program)
}

/// The names in a directory, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = match fs::read_dir(dir) {
        Ok(read) => read
            .map(|e| {
                e.expect("an entry")
                    .file_name()
                    .into_string()
                    .expect("utf-8")
            })
            .collect(),
        Err(_) => Vec::new(),
    };
    names.sort();
    names
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).expect("metadata").permissions().mode() & 0o777
}

#[test]
fn a_program_is_built_once_and_published_as_its_entry() {
    let temp = Temp::new("build");
    let cache = Cache::open(&temp.0, u64::MAX).expect("open");
    assert_eq!(mode(&temp.0.join("build")), 0o700);
    let key = key(1);
    assert_eq!(cache.get(&key), None);

    let program = cache
        .program(&key, |work| build(work, 10))
        .expect("a build");
    let entry = cache.entry(&key);
    assert!(program.built);
    assert_eq!(program.path, entry.join(PROGRAM));
    assert_eq!(
        entry.parent().map(Path::file_name),
        Some(Some(key.as_str()[..2].as_ref()))
    );
    assert_eq!(names(&entry), [PROGRAM, USED]);
    assert_eq!(mode(&program.path), 0o500);
    assert_eq!(names(&cache.root().join("work")), Vec::<String>::new());
    assert_eq!(names(&cache.root().join("lock")), Vec::<String>::new());

    let again = cache
        .program(&key, |_| -> Result<PathBuf, Error> {
            panic!("a program in the cache is not built again")
        })
        .expect("a hit");
    assert_eq!(again.path, program.path);
    assert!(!again.built);
    assert_eq!(cache.get(&key), Some(program.path));
}

#[test]
fn a_program_that_is_not_whole_is_built_again() {
    let temp = Temp::new("whole");
    let cache = Cache::open(&temp.0, u64::MAX).expect("open");
    let key = key(1);
    let get = || {
        cache
            .program(&key, |work| build(work, 10))
            .expect("a program")
    };
    let program = get().path;
    let used = cache.entry(&key).join(USED);
    // What a crash of the system can leave: the file without its content,
    // or with a part of it, or without the note of its size.
    type Damage<'a> = &'a dyn Fn() -> std::io::Result<()>;
    let write = |bytes: &[u8]| {
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700))?;
        fs::write(&program, bytes)
    };
    let damages: [Damage; 5] = [
        &|| write(b""),
        &|| write(b"xxxx"),
        &|| fs::remove_file(&program),
        &|| fs::write(&used, ""),
        &|| fs::remove_file(&used),
    ];
    for (i, damage) in damages.iter().enumerate() {
        damage().expect("damage the entry");
        assert_eq!(cache.get(&key), None, "damage {i}");
        let again = get();
        assert!(again.built, "damage {i}");
        assert_eq!(again.path, program);
        assert_eq!(fs::read(&program).expect("read"), b"xxxxxxxxxx");
        assert!(!get().built, "damage {i}");
    }
}

#[test]
fn an_entry_stays_while_its_program_starts() {
    let temp = Temp::new("hold");
    let cache = Cache::open(&temp.0, 0).expect("open");
    let key = key(1);
    let (program, held) = cache.hold(&key, |work| build(work, 1)).expect("a build");
    age(&cache.entry(&key).join(USED), 40 * DAY);
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        for remove in [Cache::clean, Cache::trim] {
            let (cache, send) = (&cache, send.clone());
            scope.spawn(move || {
                remove(cache).expect("remove the entry");
                send.send(()).expect("send");
            });
        }
        let early = receive.recv_timeout(Duration::from_millis(200));
        assert!(early.is_err() && program.exists());
        drop(held);
        // On macOS the loader can still need the path after exec closes
        // the lock. The old timestamp predates this launch.
        #[cfg(target_os = "macos")]
        {
            assert!(receive.recv_timeout(Duration::from_millis(200)).is_err());
            assert!(program.exists());
        }
        for _ in 0..2 {
            receive.recv().expect("the end of the removal");
        }
    });
    assert!(!program.exists());
}

#[test]
fn a_cleaner_waiting_on_an_old_entry_leaves_its_replacement_alone() {
    let temp = Temp::new("replacement");
    let cache = Cache::open(&temp.0, 0).expect("open");
    let key = key(1);
    let original = cache.program(&key, |work| build(work, 1)).unwrap();
    let held = fs::File::open(original.path.with_file_name(USED)).unwrap();
    held.lock().unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let cleaner = scope.spawn(|| {
            cache.clean().unwrap();
            send.send(()).unwrap();
        });
        assert!(receive.recv_timeout(Duration::from_millis(200)).is_err());
        // The first cleaner unlinks the entry while holding its lock.
        fs::remove_dir_all(cache.entry(&key)).unwrap();
        let next = cache.program(&key, |work| build(work, 2)).unwrap();
        age(&next.path.with_file_name(USED), DAY);
        drop(held);
        cleaner.join().unwrap();
        assert_eq!(fs::read(next.path).unwrap(), b"xx");
    });
}

#[test]
fn a_failed_build_leaves_nothing() {
    let temp = Temp::new("failed");
    let cache = Cache::open(&temp.0, u64::MAX).expect("open");
    let key = key(1);
    let err = cache
        .program(&key, |work| {
            fs::write(work.join("scenario.ll"), "x").expect("write");
            Err(Error("lld failed".to_owned()))
        })
        .expect_err("a failure");
    assert_eq!(err.0, "lld failed");
    assert_eq!(cache.get(&key), None);
    assert_eq!(names(cache.root()), ["lock", "work"]);
    assert_eq!(names(&cache.root().join("work")), Vec::<String>::new());
    assert_eq!(names(&cache.root().join("lock")), Vec::<String>::new());
}

#[test]
fn builds_of_one_key_at_the_same_time_build_once() {
    let temp = Temp::new("threads");
    let cache = Cache::open(&temp.0, u64::MAX).expect("open");
    let key = key(1);
    let builds = AtomicUsize::new(0);
    let paths: Vec<PathBuf> = std::thread::scope(|s| {
        let threads: Vec<_> = (0..8)
            .map(|_| {
                s.spawn(|| {
                    cache
                        .program(&key, |work| {
                            builds.fetch_add(1, Ordering::SeqCst);
                            std::thread::sleep(Duration::from_millis(100));
                            build(work, 10)
                        })
                        .expect("a program")
                        .path
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|t| t.join().expect("a thread"))
            .collect()
    });
    assert_eq!(builds.load(Ordering::SeqCst), 1);
    assert!(paths.iter().all(|p| *p == cache.entry(&key).join(PROGRAM)));
}

/// Sets the modification time of `path` to `age` ago.
fn age(path: &Path, age: Duration) {
    let file = fs::File::open(path).expect("open");
    file.set_modified(SystemTime::now() - age)
        .expect("set the time");
}

const MINUTE: Duration = Duration::from_secs(60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

#[test]
fn trim_leaves_the_lock_of_an_active_build_alone() {
    let temp = Temp::new("active-lock");
    let cache = Cache::open(&temp.0, u64::MAX).expect("open");
    let key = key(1);
    let lock = cache.root().join("lock").join(key.as_str());
    cache
        .program(&key, |work| {
            age(&lock, 2 * DAY);
            cache.trim().expect("trim while building");
            assert!(lock.exists(), "a second builder could bypass the lock");
            build(work, 1)
        })
        .expect("publish");
    assert!(!lock.exists());
}

#[test]
fn trim_removes_old_work_unused_entries_and_the_least_recently_used() {
    let temp = Temp::new("trim");
    // Each row: the time since the last use, the size, whether the entry
    // stays a trim with the limit 100, and whether it stays a second trim
    // with the limit 10. An entry used in the last hour always stays.
    let rows = [
        (40 * DAY, 10, false, false),
        (10 * DAY, 60, false, false),
        (5 * DAY, 30, true, false),
        (2 * DAY, 30, true, false),
        (30 * MINUTE, 20, true, true),
        (MINUTE, 10, true, true),
    ];
    let cache = Cache::open(&temp.0, 100).expect("open");
    let mut keys = Vec::new();
    for (n, (used, size, ..)) in rows.iter().enumerate() {
        let key = key(n);
        cache
            .program(&key, |work| build(work, *size))
            .expect("a build");
        age(&cache.entry(&key).join(USED), *used);
        keys.push(key);
    }
    let old = cache.work().expect("a work directory");
    age(&old, 2 * DAY);
    let new = cache.work().expect("a work directory");
    let lock = cache.root().join("lock").join(key(99).as_str());
    fs::write(&lock, "").expect("write");
    age(&lock, 2 * DAY);

    cache.trim().expect("trim");
    for ((used, size, stays, _), key) in rows.iter().zip(&keys) {
        assert_eq!(
            cache.entry(key).exists(),
            *stays,
            "used {used:?} ago, {size} bytes"
        );
    }
    assert!(!old.exists());
    assert!(new.exists());
    assert!(!lock.exists());

    Cache::open(&temp.0, 10)
        .expect("open")
        .trim()
        .expect("trim");
    for ((used, size, _, stays), key) in rows.iter().zip(&keys) {
        assert_eq!(
            cache.entry(key).exists(),
            *stays,
            "used {used:?} ago, {size} bytes, limit 10"
        );
    }
}

#[test]
fn a_build_trims_at_most_once_a_day() {
    let temp = Temp::new("daily");
    let cache = Cache::open(&temp.0, u64::MAX).expect("open");
    let unused = |n: usize| {
        let key = key(n);
        cache.program(&key, |work| build(work, 1)).expect("a build");
        age(&cache.entry(&key).join(USED), 40 * DAY);
        key
    };
    let first = unused(1);
    let stamp = cache.root().join("trimmed");
    age(&stamp, 2 * DAY);
    cache
        .program(&key(2), |work| build(work, 1))
        .expect("a build");
    assert!(
        !cache.entry(&first).exists(),
        "the last trim was two days ago"
    );

    let second = unused(3);
    cache
        .program(&key(4), |work| build(work, 1))
        .expect("a build");
    assert!(cache.entry(&second).exists(), "the last trim was just now");
}

#[test]
fn clean_removes_every_entry() {
    let temp = Temp::new("clean");
    let cache = Cache::open(&temp.0, u64::MAX).expect("open");
    for n in 0..5 {
        cache
            .program(&key(n), |work| build(work, 1))
            .expect("a build");
    }
    cache.clean().expect("clean");
    for n in 0..5 {
        assert_eq!(cache.get(&key(n)), None);
    }
    assert!(names(cache.root()).iter().all(|n| n.len() != 2));
}

#[test]
fn a_directory_that_others_can_write_is_refused() {
    let temp = Temp::new("refused");
    // Each row: the directory whose mode changes, and the mode.
    let rows = [
        ("", 0o775),
        ("", 0o757),
        ("build", 0o770),
        ("toolchain", 0o707),
    ];
    for (dir, mode) in rows {
        let cache = temp.0.join(format!("{dir}-{mode:o}"));
        let changed = if dir.is_empty() {
            cache.clone()
        } else {
            cache.join(dir)
        };
        fs::create_dir_all(&changed).expect("mkdir");
        fs::set_permissions(&changed, fs::Permissions::from_mode(mode)).expect("chmod");
        let err = rcl_cache::check(&cache).expect_err("refused");
        assert_eq!(Cache::open(&cache, u64::MAX), Err(err.clone()));
        assert!(
            err.0.starts_with(&format!("{}: ", changed.display())),
            "{err}"
        );
        // A change of the mode keeps what another user put there.
        assert!(!err.0.contains("chmod"), "{err}");
    }
    let fine = temp.0.join("fine");
    rcl_cache::check(&fine).expect("a directory that does not exist yet");
    fs::create_dir_all(&fine).expect("mkdir");
    fs::set_permissions(&fine, fs::Permissions::from_mode(0o755)).expect("chmod");
    Cache::open(&fine, u64::MAX).expect("a directory that only its owner can write");
}
