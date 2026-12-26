use crate::files::FileError;
use std::fs::{File, OpenOptions};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

pub struct Source {
    pub(crate) input: Option<File>,
    pub(crate) name: String,
    _parents: Vec<File>,
}

#[derive(Clone)]
pub struct Destination {
    path: PathBuf,
    _parents: Arc<Vec<File>>,
}

fn local_absolute(path: &Path) -> bool {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::CurDir | Component::ParentDir))
    {
        return false;
    }
    if path.to_str().is_none_or(|path| {
        path.split(['/', '\\'])
            .any(|part| part == "." || part == "..")
    }) {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return false;
        }
        if path.components().any(|part| matches!(part, Component::Normal(name) if name.to_str().is_none_or(|name| name.contains(':') || name.ends_with(' ') || name.ends_with('.')))) {
            return false;
        }
    }
    true
}

fn regular(metadata: &std::fs::Metadata, directory: bool) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !metadata.file_type().is_symlink()
        && if directory {
            metadata.is_dir()
        } else {
            metadata.is_file()
        }
}

fn pin_parents(path: &Path) -> Result<Vec<File>, FileError> {
    if !local_absolute(path) {
        return Err(FileError);
    }
    let mut pinned = Vec::new();
    for parent in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if !regular(
            &std::fs::symlink_metadata(parent).map_err(|_| FileError)?,
            true,
        ) {
            return Err(FileError);
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options
                .share_mode(3)
                .custom_flags(0x0200_0000 | 0x0020_0000);
        }
        let handle = options.open(parent).map_err(|_| FileError)?;
        if !regular(&handle.metadata().map_err(|_| FileError)?, true) {
            return Err(FileError);
        }
        pinned.push(handle);
    }
    Ok(pinned)
}

impl Source {
    pub fn from_native_selection(path: &Path) -> Result<Self, FileError> {
        if !local_absolute(path) {
            return Err(FileError);
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| {
                !name.is_empty()
                    && name.encode_utf16().count() <= 255
                    && !name.chars().any(char::is_control)
            })
            .ok_or(FileError)?
            .to_owned();
        let parents = pin_parents(path.parent().ok_or(FileError)?)?;
        if !regular(
            &std::fs::symlink_metadata(path).map_err(|_| FileError)?,
            false,
        ) {
            return Err(FileError);
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1).custom_flags(0x0020_0000);
        }
        let input = options.open(path).map_err(|_| FileError)?;
        let metadata = input.metadata().map_err(|_| FileError)?;
        if !regular(&metadata, false)
            || metadata.len() == 0
            || metadata.len() > 9_007_199_254_740_991
        {
            return Err(FileError);
        }
        Ok(Self {
            input: Some(input),
            name,
            _parents: parents,
        })
    }
}

impl Destination {
    pub fn from_native_selection(path: &Path) -> Result<Self, FileError> {
        if !local_absolute(path) || path.file_name().is_none() {
            return Err(FileError);
        }
        let parents = pin_parents(path.parent().ok_or(FileError)?)?;
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if regular(&metadata, false) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(FileError),
        }
        Ok(Self {
            path: path.into(),
            _parents: Arc::new(parents),
        })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for Destination {
    fn as_ref(&self) -> &Path {
        self.path()
    }
}
