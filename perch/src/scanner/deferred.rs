//! Unlike a pre-order iterator that opens a directory before yielding it,
//! only start read_dir on the next step, after checking recall attributes.
//! Reuse DirEntry::metadata (from FindNextFile on Windows) for size and time.
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub(super) struct Walk {
    first: Option<PathBuf>,
    pending: Option<PathBuf>,
    stack: Vec<(PathBuf, fs::ReadDir)>,
}
pub(super) struct Entry {
    path: PathBuf,
    meta: fs::Metadata,
}
impl Entry {
    pub(super) fn path(&self) -> &Path {
        &self.path
    }
    pub(super) fn file_name(&self) -> &std::ffi::OsStr {
        self.path.file_name().unwrap_or_default()
    }
    pub(super) fn file_type(&self) -> fs::FileType {
        self.meta.file_type()
    }
    pub(super) fn metadata(&self) -> io::Result<fs::Metadata> {
        Ok(self.meta.clone())
    }
}
pub(super) struct Error {
    scope: bool,
    path: PathBuf,
    source: io::Error,
}
impl Error {
    pub(super) fn path(&self) -> Option<&Path> {
        Some(&self.path)
    }
    pub(super) fn depth(&self) -> usize {
        usize::from(!self.scope)
    }
    pub(super) fn io_error(&self) -> Option<&io::Error> {
        Some(&self.source)
    }
}
impl Walk {
    pub(super) fn new(p: &Path) -> Self {
        Self {
            first: Some(p.to_owned()),
            pending: None,
            stack: vec![],
        }
    }
    pub(super) fn skip_current_dir(&mut self) {
        self.pending = None;
    }
    pub(super) fn next(&mut self) -> Option<Result<Entry, Error>> {
        let entry = if let Some(path) = self.first.take() {
            let meta = match path.symlink_metadata() {
                Ok(m) => m,
                Err(source) => {
                    return Some(Err(Error {
                        scope: true,
                        path,
                        source,
                    }))
                }
            };
            Entry { path, meta }
        } else {
            if let Some(p) = self.pending.take() {
                if self.stack.len() >= 256 {
                    return Some(Err(Error {
                        scope: false,
                        path: p,
                        source: io::Error::other("文件夹层级过深"),
                    }));
                }
                match fs::read_dir(&p) {
                    Ok(rd) => self.stack.push((p, rd)),
                    Err(source) => {
                        return Some(Err(Error {
                            scope: false,
                            path: p,
                            source,
                        }))
                    }
                }
            }
            loop {
                let (parent, entries) = self.stack.last_mut()?;
                match entries.next() {
                    Some(Ok(e)) => match e.metadata() {
                        Ok(meta) => {
                            break Entry {
                                path: e.path(),
                                meta,
                            }
                        }
                        Err(source) => {
                            return Some(Err(Error {
                                scope: false,
                                path: e.path(),
                                source,
                            }))
                        }
                    },
                    Some(Err(source)) => {
                        return Some(Err(Error {
                            scope: false,
                            path: parent.clone(),
                            source,
                        }))
                    }
                    None => {
                        self.stack.pop();
                    }
                }
            }
        };
        if entry.meta.is_dir() && !entry.meta.is_symlink() {
            self.pending = Some(entry.path.clone());
        }
        Some(Ok(entry))
    }
}

#[cfg(test)]
impl Walk {
    pub(super) fn open_dirs(&self) -> usize {
        self.stack.len()
    }
}
