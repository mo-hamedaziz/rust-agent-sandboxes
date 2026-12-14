//! Workspace archives (step 13, ADR-0036): a folder packed as a gzip-compressed tar, and unpacked
//! into another folder, by the sandbox executor (into or out of `/workspace`) and by `agent-cli`
//! (out of or into a local folder).
//!
//! Both sides apply the same rules, so neither can be made to write outside its folder:
//! - only regular files and directories are carried; links (symbolic and hard) and special files
//!   are skipped and named in the report;
//! - entry paths are relative and never climb (`..`), and unpacking never writes through a link
//!   already in the destination: such entries are skipped too;
//! - sizes are capped ([`ARCHIVE_MAX_BYTES`] compressed, [`CONTENT_MAX_BYTES`] and
//!   [`MAX_ENTRIES`] unpacked). An archive is checked in full before anything is written, so one
//!   that breaks a rule writes nothing;
//! - modes are reduced to 0644, or 0755 for executables and directories; owners are not kept.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use globset::{Glob, GlobSet, GlobSetBuilder};
use tar::{Archive, Builder, EntryType, Header};

pub use crate::ARCHIVE_MAX_BYTES;
/// Largest total size of the files in one archive.
pub const CONTENT_MAX_BYTES: u64 = 128 * 1024 * 1024;
/// Most entries (files and directories) in one archive.
pub const MAX_ENTRIES: usize = 10_000;

/// What a pack or an unpack did.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Report {
    pub files: usize,
    pub dirs: usize,
    /// Total size of the files.
    pub bytes: u64,
    /// Entries left out, as `path (reason)`.
    pub skipped: Vec<String>,
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} and {} ({})",
            plural(self.files, "file", "files"),
            plural(self.dirs, "directory", "directories"),
            human(self.bytes)
        )?;
        if !self.skipped.is_empty() {
            const SHOWN: usize = 10;
            let mut names = self.skipped[..self.skipped.len().min(SHOWN)].join(", ");
            if self.skipped.len() > SHOWN {
                names.push_str(&format!(", and {} more", self.skipped.len() - SHOWN));
            }
            write!(f, "; skipped {}: {names}", self.skipped.len())?;
        }
        Ok(())
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// `1.5 MiB`, `312 B`.
pub fn human(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Glob patterns of paths to leave out, matched against each path relative to the root
/// (`venv`, `**/node_modules`, `*.pyc`). A matching directory is left out with everything in it.
pub fn exclusions(patterns: &[String]) -> Result<GlobSet, String> {
    let mut set = GlobSetBuilder::new();
    for p in patterns {
        set.add(Glob::new(p).map_err(|e| format!("exclude {p:?}: {e}"))?);
    }
    set.build().map_err(|e| e.to_string())
}

/// Pack `root` into a gzip-compressed tar. Fails if the result would break a cap.
pub fn pack(root: &Path, exclude: &[String]) -> Result<(Vec<u8>, Report), String> {
    let exclude = exclusions(exclude)?;
    let meta = fs::metadata(root).map_err(|e| format!("{}: {e}", root.display()))?;
    if !meta.is_dir() {
        return Err(format!("{}: not a directory", root.display()));
    }
    let out = Capped {
        buf: Vec::new(),
        cap: ARCHIVE_MAX_BYTES,
    };
    let mut tar = Builder::new(GzEncoder::new(out, Compression::default()));
    let mut report = Report::default();
    let walk = walkdir::WalkDir::new(root)
        .min_depth(1)
        .follow_links(false)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            e.path()
                .strip_prefix(root)
                .map(|rel| !exclude.is_match(rel))
                .unwrap_or(true)
        });
    for entry in walk {
        let entry = entry.map_err(|e| e.to_string())?;
        let rel = entry
            .path()
            .strip_prefix(root)
            .map_err(|e| e.to_string())?
            .to_path_buf();
        let kind = entry.file_type();
        if kind.is_dir() {
            count(&mut report, 0, true)?;
            let mut h = header(EntryType::Directory, 0, 0o755, &entry.metadata().ok());
            tar.append_data(&mut h, &rel, io::empty())
                .map_err(|e| pack_error(&rel, e))?;
        } else if kind.is_file() {
            let meta = entry.metadata().map_err(|e| e.to_string())?;
            let len = meta.len();
            count(&mut report, len, false)?;
            let mode = if meta.permissions().mode() & 0o111 != 0 {
                0o755
            } else {
                0o644
            };
            let file = File::open(entry.path()).map_err(|e| pack_error(&rel, e))?;
            let mut h = header(EntryType::Regular, len, mode, &Some(meta));
            // Exactly `len` bytes, even if the file changes while it is read.
            let data = file.take(len).chain(io::repeat(0)).take(len);
            tar.append_data(&mut h, &rel, data)
                .map_err(|e| pack_error(&rel, e))?;
        } else {
            report.skipped.push(format!(
                "{} ({})",
                rel.display(),
                if kind.is_symlink() {
                    "link"
                } else {
                    "special file"
                }
            ));
        }
    }
    let gz = tar.into_inner().map_err(|e| pack_error(Path::new(""), e))?;
    let out = gz.finish().map_err(|e| pack_error(Path::new(""), e))?;
    Ok((out.buf, report))
}

fn count(report: &mut Report, len: u64, dir: bool) -> Result<(), String> {
    if dir {
        report.dirs += 1;
    } else {
        report.files += 1;
        report.bytes += len;
    }
    if report.files + report.dirs > MAX_ENTRIES {
        return Err(format!("more than {MAX_ENTRIES} files and directories"));
    }
    if report.bytes > CONTENT_MAX_BYTES {
        return Err(format!(
            "the files add up to more than {}",
            human(CONTENT_MAX_BYTES)
        ));
    }
    Ok(())
}

fn pack_error(rel: &Path, e: io::Error) -> String {
    if e.kind() == io::ErrorKind::FileTooLarge {
        format!(
            "the archive would be larger than {} compressed",
            human(ARCHIVE_MAX_BYTES as u64)
        )
    } else if rel.as_os_str().is_empty() {
        e.to_string()
    } else {
        format!("{}: {e}", rel.display())
    }
}

fn header(kind: EntryType, size: u64, mode: u32, meta: &Option<fs::Metadata>) -> Header {
    let mut h = Header::new_gnu();
    h.set_entry_type(kind);
    h.set_size(size);
    h.set_mode(mode);
    let mtime = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    h.set_mtime(mtime);
    h
}

/// A buffer that refuses to grow past `cap`.
struct Capped {
    buf: Vec<u8>,
    cap: usize,
}

impl Write for Capped {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.buf.len() + data.len() > self.cap {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "archive cap reached",
            ));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// One entry of an archive being unpacked, after the checks.
enum Planned {
    Dir(Vec<String>),
    File(Vec<String>),
    Skip(String),
}

/// Unpack a gzip-compressed tar into `root`, which must exist. Files already there are
/// overwritten; others are kept. The archive is checked in full first: if it breaks a rule,
/// nothing is written.
pub fn unpack(archive: &[u8], root: &Path) -> Result<Report, String> {
    if archive.len() > ARCHIVE_MAX_BYTES {
        return Err(format!(
            "the archive is larger than {} compressed",
            human(ARCHIVE_MAX_BYTES as u64)
        ));
    }
    let meta = fs::symlink_metadata(root).map_err(|e| format!("{}: {e}", root.display()))?;
    if !meta.is_dir() {
        return Err(format!("{}: not a directory", root.display()));
    }

    // Pass 1: read every header, check paths, kinds and caps. Nothing is written.
    let mut plan = Vec::new();
    let mut check = Report::default();
    let mut tar = Archive::new(GzDecoder::new(archive));
    for entry in tar.entries().map_err(bad_archive)? {
        let entry = entry.map_err(bad_archive)?;
        let raw = entry.path().map_err(bad_archive)?.into_owned();
        let parts = parts(&raw)?;
        let shown = raw.display().to_string();
        let planned = match entry.header().entry_type() {
            EntryType::Directory => {
                count(&mut check, 0, true)?;
                Planned::Dir(parts)
            }
            EntryType::Regular | EntryType::Continuous => {
                let size = entry.header().size().map_err(bad_archive)?;
                count(&mut check, size, false)?;
                if parts.is_empty() {
                    return Err(format!("{shown}: a file entry without a name"));
                }
                Planned::File(parts)
            }
            EntryType::Symlink | EntryType::Link => Planned::Skip(format!("{shown} (link)")),
            _ => Planned::Skip(format!("{shown} (special file)")),
        };
        plan.push(planned);
    }

    // Pass 2: write. Entries come back in the same order as in pass 1.
    let mut report = Report::default();
    let mut tar = Archive::new(GzDecoder::new(archive));
    for (entry, planned) in tar.entries().map_err(bad_archive)?.zip(plan) {
        let mut entry = entry.map_err(bad_archive)?;
        match planned {
            Planned::Skip(why) => report.skipped.push(why),
            Planned::Dir(parts) => match make_dirs(root, &parts)? {
                Ok(_) => report.dirs += usize::from(!parts.is_empty()),
                Err(why) => report.skipped.push(why),
            },
            Planned::File(parts) => {
                let (name, dirs) = parts.split_last().expect("checked in pass 1");
                let dir = match make_dirs(root, dirs)? {
                    Ok(dir) => dir,
                    Err(why) => {
                        report.skipped.push(why);
                        continue;
                    }
                };
                let target = dir.join(name);
                let shown = parts.join("/");
                match fs::symlink_metadata(&target) {
                    Ok(m) if m.file_type().is_symlink() => {
                        // Replace the link itself; what it points to is not touched.
                        fs::remove_file(&target).map_err(|e| format!("{shown}: {e}"))?;
                    }
                    Ok(m) if m.is_dir() => {
                        report
                            .skipped
                            .push(format!("{shown} (a directory is in the way)"));
                        continue;
                    }
                    _ => {}
                }
                let header = entry.header();
                let size = header.size().map_err(bad_archive)?;
                let mode = if header.mode().unwrap_or(0) & 0o111 != 0 {
                    0o755
                } else {
                    0o644
                };
                let mtime = header.mtime().unwrap_or(0);
                let mut file = OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(mode)
                    .custom_flags(libc_nofollow())
                    .open(&target)
                    .map_err(|e| format!("{shown}: {e}"))?;
                io::copy(&mut (&mut entry).take(size), &mut file)
                    .map_err(|e| format!("{shown}: {e}"))?;
                file.set_permissions(fs::Permissions::from_mode(mode))
                    .map_err(|e| format!("{shown}: {e}"))?;
                if mtime > 0 {
                    let _ = file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(mtime));
                }
                report.files += 1;
                report.bytes += size;
            }
        }
    }
    Ok(report)
}

/// `O_NOFOLLOW`: opening the file fails if it is a link (it was just removed if it was one).
fn libc_nofollow() -> i32 {
    libc::O_NOFOLLOW
}

fn bad_archive(e: io::Error) -> String {
    format!("not a valid gzip-compressed tar archive: {e}")
}

/// The normal components of an entry path. `.` is dropped; absolute paths and `..` are refused.
fn parts(path: &Path) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for c in path.components() {
        match c {
            Component::Normal(part) => match part.to_str() {
                Some(s) => out.push(s.to_string()),
                None => return Err(format!("{}: the name is not UTF-8", path.display())),
            },
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "{}: the path climbs out of the folder",
                    path.display()
                ));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "{}: absolute paths are not allowed",
                    path.display()
                ));
            }
        }
    }
    Ok(out)
}

/// Create the directories `parts` under `root`, never through a link. The outer `Err` is an I/O
/// failure; the inner one a reason to skip the entry.
fn make_dirs(root: &Path, parts: &[String]) -> Result<Result<PathBuf, String>, String> {
    let mut dir = root.to_path_buf();
    for (i, part) in parts.iter().enumerate() {
        dir.push(part);
        let shown = parts[..=i].join("/");
        match fs::symlink_metadata(&dir) {
            Ok(m) if m.is_dir() => {}
            Ok(m) if m.file_type().is_symlink() => {
                return Ok(Err(format!(
                    "{} (goes through the link {shown})",
                    parts.join("/")
                )));
            }
            Ok(_) => {
                return Ok(Err(format!(
                    "{} (the file {shown} is in the way)",
                    parts.join("/")
                )));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&dir).map_err(|e| format!("{shown}: {e}"))?;
                fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))
                    .map_err(|e| format!("{shown}: {e}"))?;
            }
            Err(e) => return Err(format!("{shown}: {e}")),
        }
    }
    Ok(Ok(dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn tree(root: &Path) {
        fs::create_dir_all(root.join("src/deep")).unwrap();
        fs::write(root.join("README.md"), "hello\n").unwrap();
        fs::write(root.join("src/deep/a b.txt"), "spaced\n").unwrap();
        fs::write(root.join("run.sh"), "#!/bin/sh\necho hi\n").unwrap();
        fs::set_permissions(root.join("run.sh"), fs::Permissions::from_mode(0o750)).unwrap();
        fs::create_dir_all(root.join("venv/lib")).unwrap();
        fs::write(root.join("venv/lib/big"), "x").unwrap();
        symlink("/etc/passwd", root.join("passwd")).unwrap();
    }

    /// A raw tar with one entry, the path written into the header bytes as given.
    fn raw_tar(path: &str, kind: EntryType, data: &[u8], link: Option<&str>) -> Vec<u8> {
        let mut h = Header::new_gnu();
        h.as_mut_bytes()[..path.len()].copy_from_slice(path.as_bytes());
        h.set_entry_type(kind);
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        if let Some(l) = link {
            h.set_link_name(l).unwrap();
        }
        h.set_cksum();
        let mut b = Builder::new(Vec::new());
        b.append(&h, data).unwrap();
        gzip(&b.into_inner().unwrap())
    }

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(data).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn a_folder_round_trips_without_links_or_excluded_paths() {
        let from = tempfile::tempdir().unwrap();
        tree(from.path());
        let (bytes, packed) = pack(from.path(), &["venv".into()]).unwrap();
        assert_eq!((packed.files, packed.dirs), (3, 2), "{packed}");
        assert_eq!(packed.skipped, vec!["passwd (link)".to_string()]);

        let to = tempfile::tempdir().unwrap();
        let unpacked = unpack(&bytes, to.path()).unwrap();
        assert_eq!((unpacked.files, unpacked.dirs), (3, 2), "{unpacked}");
        assert_eq!(
            fs::read_to_string(to.path().join("src/deep/a b.txt")).unwrap(),
            "spaced\n"
        );
        let mode = |p: &str| {
            fs::metadata(to.path().join(p))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode("run.sh"), 0o755);
        assert_eq!(mode("README.md"), 0o644);
        assert!(!to.path().join("venv").exists());
        assert!(fs::symlink_metadata(to.path().join("passwd")).is_err());
    }

    #[test]
    fn paths_that_climb_or_are_absolute_are_refused_and_nothing_is_written() {
        let to = tempfile::tempdir().unwrap();
        for path in ["../escape.txt", "a/../../escape.txt", "/tmp/escape.txt"] {
            let err =
                unpack(&raw_tar(path, EntryType::Regular, b"x", None), to.path()).unwrap_err();
            assert!(
                err.contains("climbs out") || err.contains("absolute"),
                "{path}: {err}"
            );
        }
        assert_eq!(fs::read_dir(to.path()).unwrap().count(), 0);
        // The control: the same entry, inside the folder, is written.
        unpack(
            &raw_tar("inside.txt", EntryType::Regular, b"x", None),
            to.path(),
        )
        .unwrap();
        assert!(to.path().join("inside.txt").exists());
    }

    #[test]
    fn links_in_an_archive_are_skipped() {
        let to = tempfile::tempdir().unwrap();
        for kind in [EntryType::Symlink, EntryType::Link] {
            let r = unpack(&raw_tar("l", kind, b"", Some("/etc/passwd")), to.path()).unwrap();
            assert_eq!(r.skipped, vec!["l (link)".to_string()]);
        }
        assert!(fs::symlink_metadata(to.path().join("l")).is_err());
    }

    #[test]
    fn unpacking_never_writes_through_a_link_already_in_the_folder() {
        let outside = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        symlink(outside.path(), to.path().join("dir")).unwrap();
        symlink(outside.path().join("f"), to.path().join("file")).unwrap();
        let r = unpack(
            &raw_tar("dir/x.txt", EntryType::Regular, b"x", None),
            to.path(),
        )
        .unwrap();
        assert!(r.skipped[0].contains("goes through the link dir"), "{r}");
        // A link where a file goes is replaced by the file; its target is not written.
        unpack(
            &raw_tar("file", EntryType::Regular, b"new", None),
            to.path(),
        )
        .unwrap();
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
        assert_eq!(fs::read_to_string(to.path().join("file")).unwrap(), "new");
    }

    #[test]
    fn caps_are_enforced_before_anything_is_written() {
        let to = tempfile::tempdir().unwrap();
        // A small archive that claims a huge file (a gzip bomb).
        let mut h = Header::new_gnu();
        h.set_path("bomb").unwrap();
        h.set_size(CONTENT_MAX_BYTES + 1);
        h.set_entry_type(EntryType::Regular);
        h.set_cksum();
        let bytes = gzip(h.as_bytes());
        let err = unpack(&bytes, to.path()).unwrap_err();
        assert!(err.contains("more than 128.0 MiB"), "{err}");
        assert_eq!(fs::read_dir(to.path()).unwrap().count(), 0);

        let err = unpack(&vec![0; ARCHIVE_MAX_BYTES + 1], to.path()).unwrap_err();
        assert!(err.contains("larger than 8.0 MiB"), "{err}");
        assert!(
            unpack(b"not gzip", to.path())
                .unwrap_err()
                .contains("not a valid")
        );
    }

    #[test]
    fn packing_stops_at_the_compressed_cap() {
        let from = tempfile::tempdir().unwrap();
        // Random-looking bytes do not compress.
        let mut x: u64 = 1;
        let data: Vec<u8> = (0..ARCHIVE_MAX_BYTES + 1024)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect();
        fs::write(from.path().join("noise"), data).unwrap();
        let err = pack(from.path(), &[]).unwrap_err();
        assert!(err.contains("larger than 8.0 MiB compressed"), "{err}");
    }
}
