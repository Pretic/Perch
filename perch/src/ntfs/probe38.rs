//! Field diagnostics: never enumerate a volume or read the journal stream.
//! Query only its availability and the individual records of synthetic files.
use super::*;
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT},
    System::{
        Ioctl::{FSCTL_READ_FILE_USN_DATA, READ_FILE_USN_DATA},
        IO::DeviceIoControl,
    },
};

struct Sample(PathBuf);
impl Drop for Sample {
    fn drop(&mut self) {
        // Delete only files and empty directories created by this run.
        for dir in ["alpha", "beta"] {
            let sub = self.0.join(dir);
            for name in ["probe-a.txt", "probe-b.txt"] {
                let _ = fs::remove_file(sub.join(name));
            }
            let _ = fs::remove_dir(&sub);
        }
        let _ = fs::remove_dir(&self.0);
    }
}

fn stamp(path: &Path) -> Result<Record> {
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let arg = READ_FILE_USN_DATA {
        MinMajorVersion: 2,
        MaxMajorVersion: 2,
    };
    let mut out = [0u8; 4096];
    let mut used = 0;
    // SAFETY: synchronous, initialized buffers stay live and within bounds.
    unsafe {
        DeviceIoControl(
            HANDLE(f.as_raw_handle()),
            FSCTL_READ_FILE_USN_DATA,
            Some(std::ptr::from_ref(&arg).cast()),
            std::mem::size_of_val(&arg) as u32,
            Some(out.as_mut_ptr().cast()),
            out.len() as u32,
            Some(&mut used),
            None,
        )?;
    }
    let mut first = None;
    records(out.get(..used as usize).context("length")?, |record| {
        ensure!(first.is_none(), "count");
        first = Some(record);
        Ok(())
    })?;
    first.context("record")
}

pub(crate) fn run(root: &Path) -> Result<Value> {
    let start = Instant::now();
    ensure!(
        root.is_absolute() && bootstrap::valid_root(root),
        "field root"
    );
    let sample = root.join(format!(
        "journal-{:016x}",
        getrandom::u64().map_err(|_| anyhow::anyhow!("rng"))?
    ));
    fs::create_dir(&sample)?;
    let sample = Sample(sample);
    let dir = sample.0.join("alpha");
    let moved = sample.0.join("beta");
    fs::create_dir(&dir)?;
    let volume = native::Volume::open(&sample.0).ok();
    let journal = volume.as_ref().and_then(|v| v.query().ok());
    let first = dir.join("probe-a.txt");
    let second = dir.join("probe-b.txt");
    fs::write(&first, b"alpha-0001")?;
    let before = stamp(&first).ok();
    let parent = stamp(&dir).ok();
    fs::write(&first, b"alpha-0002")?;
    let after = stamp(&first).ok();
    let overwrite = fs::read(&first)? == b"alpha-0002";
    fs::rename(&first, &second)?;
    let renamed = stamp(&second).ok();
    let rename = !first.try_exists()? && fs::read(&second)? == b"alpha-0002";
    fs::rename(&dir, &moved)?;
    let dir_rename = !dir.try_exists()? && fs::read(moved.join("probe-b.txt"))? == b"alpha-0002";
    let new_parent = stamp(&moved).ok();
    let interval = journal.is_some_and(|j| {
        volume.as_ref().is_some_and(|v| {
            v.query().is_ok_and(|end| {
                end.journal == j.journal && end.first <= j.next && end.next > j.next
            })
        })
    });
    let file_usn = before.as_ref().is_some_and(|v| v.usn > 0);
    let verified = if let (Some(a), Some(b), Some(c), Some(d), Some(e)) =
        (before, after, renamed, parent, new_parent)
    {
        a.id == b.id
            && b.id == c.id
            && a.parent == d.id
            && b.parent == d.id
            && c.parent == d.id
            && d.id == e.id
            && a.usn < b.usn
            && b.usn < c.usn
            && d.usn < e.usn
    } else {
        false
    };
    let ok = overwrite
        && rename
        && dir_rename
        && (journal.is_none() || interval)
        && (!file_usn || verified)
        && (journal.is_none() || verified);
    drop(volume);
    drop(sample);
    Ok(json!({
        "available":journal.is_some(), "skipped":journal.is_none(),
        "file_usn":file_usn, "verified":verified, "interval":interval,
        "overwrite":overwrite, "rename":rename, "dir_rename":dir_rename, "ok":ok,
        "elapsed_ms":start.elapsed().as_millis() as u64
    }))
}
