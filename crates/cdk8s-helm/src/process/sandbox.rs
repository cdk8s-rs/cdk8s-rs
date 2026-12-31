//! The private directory of a Helm run, and the environment that points
//! into it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::HelmError;
use super::helm::KIRITIMATI;

/// A private directory, `0700` on unix, created new (never reused: an
/// existing path is an error, so it cannot be a planted link), and removed
/// with its contents on drop, panics included.
///
/// Helm's home, cache, config and data directories live in it, with an
/// empty plugin directory: Helm sees no repository, plugin, registry login
/// or post-renderer of the user. It also holds the time zone file of the
/// determinism check's second render.
#[derive(Debug)]
pub(crate) struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    /// A new sandbox in the system temporary directory.
    pub(crate) fn new() -> Result<Self, HelmError> {
        Self::new_in(&std::env::temp_dir())
    }

    pub(crate) fn new_in(parent: &Path) -> Result<Self, HelmError> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let mut attempts = 0;
        loop {
            let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = parent.join(format!("cdk8s-helm-{}-{n}-{nanos:08x}", std::process::id()));
            match private_dir(&root) {
                Ok(()) => break Self::populate(root),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempts < 16 => attempts += 1,
                Err(e) => break Err(HelmError::Sandbox(e)),
            }
        }
    }

    fn populate(root: PathBuf) -> Result<Self, HelmError> {
        let sandbox = Self { root };
        for dir in ["home", "cache", "config", "data", "plugins", "work", "zoneinfo", "zoneinfo/Pacific"] {
            private_dir(&sandbox.root.join(dir)).map_err(HelmError::Sandbox)?;
        }
        std::fs::write(sandbox.zone_file(), fixed_zone(KIRITIMATI_OFFSET, b"+14\0")).map_err(HelmError::Sandbox)?;
        Ok(sandbox)
    }

    #[cfg(all(test, unix))]
    pub(crate) fn path(&self) -> &Path {
        &self.root
    }

    /// Where Helm runs, and where a later step copies the chart.
    pub(crate) fn work_dir(&self) -> PathBuf {
        self.root.join("work")
    }

    /// The time zone file `TZ` names for [`KIRITIMATI`].
    pub(crate) fn zone_file(&self) -> PathBuf {
        self.root.join("zoneinfo").join(KIRITIMATI)
    }

    /// The whole environment of a Helm run; nothing else is inherited.
    /// `TZ` is set on every run: without it Helm formats dates in the
    /// machine's time zone.
    ///
    /// For [`KIRITIMATI`], `TZ` is the path of [`zone_file`](Self::zone_file),
    /// not the name. Go, in which Helm is written, looks a name up in the
    /// system's time zone files and, when they are missing, uses UTC without
    /// an error: both renders of the determinism check would be in UTC. `UTC`
    /// needs no file. On Windows, Go ignores `TZ`.
    pub(crate) fn environment(&self, tz: &str) -> Vec<(OsString, OsString)> {
        let dir = |name: &str| self.root.join(name).into_os_string();
        let tz = if tz == KIRITIMATI { self.zone_file().into_os_string() } else { tz.into() };
        vec![
            ("HOME".into(), dir("home")),
            ("HELM_CACHE_HOME".into(), dir("cache")),
            ("HELM_CONFIG_HOME".into(), dir("config")),
            ("HELM_DATA_HOME".into(), dir("data")),
            ("HELM_PLUGINS".into(), dir("plugins")),
            ("KUBECONFIG".into(), if cfg!(windows) { "NUL" } else { "/dev/null" }.into()),
            ("TZ".into(), tz),
        ]
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// UTC+14, in seconds.
const KIRITIMATI_OFFSET: i32 = 14 * 60 * 60;

/// A time zone file (TZif version 1, RFC 9636) for a zone that is always
/// `offset` seconds from UTC. `abbreviation` ends with a NUL.
fn fixed_zone(offset: i32, abbreviation: &[u8; 4]) -> Vec<u8> {
    let mut file = b"TZif".to_vec();
    file.extend([0; 16]); // the version, then reserved bytes
    // No UT/local or standard/wall indicator, leap second or transition;
    // one type of local time and the bytes of its abbreviation.
    for count in [0_u32, 0, 0, 0, 1, 4] {
        file.extend(count.to_be_bytes());
    }
    file.extend(offset.to_be_bytes());
    file.extend([0, 0]); // no daylight saving time; the abbreviation at index 0
    file.extend(abbreviation);
    file
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg_attr(not(unix), expect(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}
