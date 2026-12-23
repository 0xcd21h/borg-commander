use std::{
    fs::{self, Metadata},
    os::unix::fs::MetadataExt,
    path::Path,
};

type Identity = (u64, u64);

fn identity(meta: &Metadata) -> Identity {
    (meta.dev(), meta.ino())
}

fn folder_of(path: &Path) -> Option<Identity> {
    fs::metadata(path.parent()?).ok().map(|meta| identity(&meta))
}

fn listed(path: &Path) -> bool {
    path.parent()
        .and_then(|parent| fs::read_dir(parent).ok())
        .is_some_and(|entries| entries.flatten().any(|entry| Some(entry.file_name().as_os_str()) == path.file_name()))
}

fn same_folder(first: &Path, second: &Path) -> bool {
    folder_of(first).is_some_and(|folder| folder_of(second) == Some(folder))
}

pub(crate) fn same_place(source: &Path, dest: &Path) -> bool {
    let (Ok(from), Ok(to)) = (fs::symlink_metadata(source), fs::symlink_metadata(dest)) else { return false };
    let one_name = || same_folder(source, dest) && (source.file_name() == dest.file_name() || !listed(dest));
    identity(&from) == identity(&to) && (from.is_dir() || one_name())
}

pub(crate) fn respelled(source: &Path, dest: &Path) -> bool {
    source.file_name() != dest.file_name() && same_folder(source, dest) && same_place(source, dest)
}

pub(crate) fn inside(dest: &Path, folder: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(folder) else { return false };
    let holder = dest.ancestors().skip(1).find_map(|ancestor| ancestor.canonicalize().ok());
    let within = |holder: &Path| {
        holder.ancestors().any(|ancestor| fs::metadata(ancestor).is_ok_and(|found| identity(&found) == identity(&meta)))
    };
    meta.is_dir() && (dest.starts_with(folder) || holder.is_some_and(|holder| within(&holder)))
}
