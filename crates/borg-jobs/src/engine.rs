use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs::{self, File, FileTimes, OpenOptions},
    io::{self, Read, Write},
    ops::Add,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use borg_drives::{Drives, Work};

use crate::{
    Ask, Control, Decision, Event, Outcome, Pace, Progress, Spec, Totals,
    control::Stopped,
    place::{inside, respelled, same_place},
    plan::{Item, Kind, Mounts, Root, Seen, scan},
};

const CHUNK: u64 = 4 * 1024 * 1024;
const REPORT_EVERY: Duration = Duration::from_millis(50);
const PARTIAL_PREFIX: &str = ".";
const PARTIAL_SUFFIX: &str = ".borg-partial";
const FIRST_COPY: u32 = 2;
const BUFFERED_FILE_BYTES: usize = 1024 * 1024;
const BATCH_BYTES: usize = 64 * 1024 * 1024;
const BATCH_FILES: usize = 4096;
/// How long a copy may take before Borg asks first.
pub const COPY_PATIENCE: Duration = Duration::from_secs(120);

struct BufferedFile<'a> {
    item: &'a Item,
    dest: PathBuf,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct Batch<'a> {
    files: Vec<BufferedFile<'a>>,
    bytes: usize,
}

impl Batch<'_> {
    fn full(&self) -> bool {
        self.files.len() >= BATCH_FILES || self.bytes + BUFFERED_FILE_BYTES > BATCH_BYTES
    }
}

#[derive(Debug)]
enum Halt {
    Stopped,
    Failed(String),
}

impl From<Stopped> for Halt {
    fn from(_: Stopped) -> Self {
        Self::Stopped
    }
}

#[derive(Debug)]
enum Fault {
    Io(io::Error),
    Halt(Halt),
}

impl From<io::Error> for Fault {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<Stopped> for Fault {
    fn from(stopped: Stopped) -> Self {
        Self::Halt(stopped.into())
    }
}

impl From<Halt> for Fault {
    fn from(halt: Halt) -> Self {
        Self::Halt(halt)
    }
}

struct Anchor {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Anchor {
    fn of(target: &Path) -> Option<Self> {
        let path = if fs::metadata(target).is_ok_and(|meta| meta.is_dir()) {
            target.to_path_buf()
        } else {
            target.parent()?.to_path_buf()
        };
        let meta = fs::metadata(&path).ok()?;
        Some(Self { path, device: meta.dev(), inode: meta.ino() })
    }

    fn holds(&self) -> bool {
        fs::metadata(&self.path).is_ok_and(|meta| (meta.dev(), meta.ino()) == (self.device, self.inode))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sticky {
    Ask,
    Always,
    Never,
}

struct Job<'a> {
    drives: &'a Drives,
    control: &'a Control,
    emit: &'a mut dyn FnMut(Event),
    done: Totals,
    total: Totals,
    skipped: u64,
    overwrite: Sticky,
    errors: Sticky,
    current: PathBuf,
    reported: Option<Instant>,
    anchor: Option<Anchor>,
    moving: bool,
    touched: BTreeSet<PathBuf>,
}

pub fn run(spec: &Spec, drives: &Drives, control: &Control, emit: &mut dyn FnMut(Event)) -> Outcome {
    let mut job = Job::new(drives, control, emit);
    job.moving = matches!(spec, Spec::Move { .. });
    let ended = job.execute(spec);
    let outcome = job.outcome(ended);
    (job.emit)(Event::Finished(outcome.clone()));
    outcome
}

pub fn clear(seen: &[Seen], drives: &Drives, control: &Control, emit: &mut dyn FnMut(Event)) -> Outcome {
    let mut job = Job::new(drives, control, emit);
    let ended = job.clear(seen);
    job.outcome(ended)
}

/// What a copy, or a move to another drive, reads and writes; a delete or a move on one drive
/// moves no data.
fn pace<'s>(drives: &'s Drives, spec: &'s Spec, bytes: u64) -> Option<Pace<'s>> {
    let (Spec::Copy { sources, target, .. } | Spec::Move { sources, target }) = spec else { return None };
    let from = drives.drive(sources.first()?);
    let to = drives.drive(target);
    if matches!(spec, Spec::Move { .. }) && from.id == to.id {
        return None;
    }
    let work = Work::default().read(&from, bytes).write(&to, bytes);
    Some(Pace { drives, work, path: target, file: false, patience: COPY_PATIENCE })
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn numbered(path: &Path, n: u32) -> PathBuf {
    let stem = path.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
    let name = match path.extension() {
        Some(ext) if !stem.is_empty() => format!("{stem} ({n}).{}", ext.to_string_lossy()),
        _ => format!("{} ({n})", path.file_name().map(|name| name.to_string_lossy()).unwrap_or_default()),
    };
    path.with_file_name(name)
}

fn unique(path: &Path) -> PathBuf {
    unique_by(path, exists)
}

/// The first free "name (2).ext", "name (3).ext", … beside `path`, for Keep both, where
/// `taken` says whether a name is in use.
pub fn unique_by(path: &Path, mut taken: impl FnMut(&Path) -> bool) -> PathBuf {
    (FIRST_COPY..).map(|n| numbered(path, n)).find(|candidate| !taken(candidate)).unwrap_or_else(|| path.to_path_buf())
}

fn partial(dest: &Path) -> PathBuf {
    let name = dest.file_name().map(OsString::from).unwrap_or_default();
    let mut hidden = OsString::from(PARTIAL_PREFIX);
    hidden.push(name);
    hidden.push(PARTIAL_SUFFIX);
    dest.with_file_name(hidden)
}

fn finish_metadata(item: &Item, dest: &Path) {
    let _ = fs::set_permissions(dest, fs::Permissions::from_mode(item.mode));
    if let (Some(modified), Ok(file)) = (item.modified, File::open(dest)) {
        let _ = file.set_times(FileTimes::new().set_modified(modified));
    }
}

/// What a copied file takes from its source, set through the open file so it lands on the file
/// the copy wrote and nowhere else.
fn finish_file(item: &Item, file: &File) {
    let _ = file.set_permissions(fs::Permissions::from_mode(item.mode));
    if let Some(modified) = item.modified {
        let _ = file.set_times(FileTimes::new().set_modified(modified));
    }
}

/// A new file for a copy to write into. Whatever is at that name, a copy left half written or a
/// link put in its place, is removed first, and the file is made only where nothing is, so a
/// copy never writes through a link to somewhere else.
fn fresh(temporary: &Path) -> io::Result<File> {
    match fs::remove_file(temporary) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    OpenOptions::new().write(true).create_new(true).open(temporary)
}

fn modified(path: &Path) -> Option<std::time::SystemTime> {
    fs::symlink_metadata(path).and_then(|meta| meta.modified()).ok()
}

impl<'j> Job<'j> {
    fn new(drives: &'j Drives, control: &'j Control, emit: &'j mut dyn FnMut(Event)) -> Self {
        Self {
            drives,
            control,
            emit,
            done: Totals::default(),
            total: Totals::default(),
            skipped: 0,
            overwrite: Sticky::Ask,
            errors: Sticky::Ask,
            current: PathBuf::new(),
            reported: None,
            anchor: None,
            moving: false,
            touched: BTreeSet::new(),
        }
    }
}

impl Job<'_> {
    fn outcome(&self, ended: Result<(), Halt>) -> Outcome {
        match ended {
            Ok(()) => Outcome::Done { done: self.done, skipped: self.skipped },
            Err(Halt::Stopped) => Outcome::Cancelled { done: self.done },
            Err(Halt::Failed(message)) => Outcome::Failed(message),
        }
    }

    fn clear(&mut self, seen: &[Seen]) -> Result<(), Halt> {
        self.total = seen.iter().map(|seen| seen.item.totals()).fold(Totals::default(), Totals::add);
        for seen in seen.iter().rev() {
            self.control.checkpoint()?;
            self.current = seen.path().to_path_buf();
            let mut removed = false;
            let settled = self.retrying(&seen.item, |_| {
                removed = seen.removed()?;
                Ok(())
            })?;
            if removed {
                self.done = self.done.add(seen.item.totals());
                self.report(false);
            } else if settled {
                self.skip(&seen.item);
            }
        }
        self.report(true);
        Ok(())
    }

    fn execute(&mut self, spec: &Spec) -> Result<(), Halt> {
        let mounts = if matches!(spec, Spec::Copy { .. }) { Mounts::Cross } else { Mounts::Stop };
        let roots = self.scan(spec.sources(), mounts)?;
        if let Spec::Copy { target, .. } | Spec::Move { target, .. } = spec {
            self.anchor = Anchor::of(target);
        }
        self.total = roots.iter().map(Root::totals).fold(Totals::default(), Totals::add);
        let pace = pace(self.drives, spec, self.total.bytes);
        if let Some(pace) = &pace
            && !pace.ask(self.control, self.emit)
        {
            return Err(Halt::Stopped);
        }
        let started = Instant::now();
        let single = roots.len() == 1;
        let mut batch = Batch::default();
        for root in &roots {
            match spec {
                Spec::Copy { target, optimize_hdd, .. } => {
                    self.copy_root(root, &destination(root, target, single), *optimize_hdd, &mut batch)?;
                }
                Spec::Move { target, .. } if single && respelled(&root.source, target) => {
                    self.move_root(root, target)?
                }
                Spec::Move { target, .. } => self.move_root(root, &destination(root, target, single))?,
                Spec::Delete { .. } => self.delete_root(root, true)?,
            }
        }
        self.flush_batch(&mut batch)?;
        self.report(true);
        if let Some(pace) = &pace {
            pace.learn(started);
        }
        Ok(())
    }

    fn report(&mut self, force: bool) {
        let due = self.reported.is_none_or(|at| at.elapsed() >= REPORT_EVERY);
        if force || due {
            self.reported = Some(Instant::now());
            (self.emit)(Event::Progress(Progress {
                done: self.done,
                total: self.total,
                current: self.current.clone(),
            }));
        }
    }

    fn scan(&mut self, sources: &[PathBuf], mounts: Mounts) -> Result<Vec<Root>, Halt> {
        let mut roots = Vec::new();
        let mut before = Totals::default();
        for source in sources {
            if let Some(root) = self.scan_one(source, before, mounts)? {
                before = before.add(root.totals());
                roots.push(root);
            }
        }
        Ok(roots)
    }

    /// Scans one source, again for as long as the user answers a failure with Retry, and gives
    /// nothing for a source they chose to leave out.
    fn scan_one(&mut self, source: &Path, before: Totals, mounts: Mounts) -> Result<Option<Root>, Halt> {
        loop {
            let emit = &mut *self.emit;
            let mut last: Option<Instant> = None;
            let mut seen = |found: Totals| {
                if last.is_none_or(|at| at.elapsed() >= REPORT_EVERY) {
                    last = Some(Instant::now());
                    emit(Event::Scanning(before.add(found)));
                }
            };
            match scan(source, mounts, &mut seen) {
                Ok(root) => return Ok(Some(root)),
                Err(error) => {
                    if self.forgive(source, &error)? {
                        return Ok(None);
                    }
                }
            }
        }
    }

    fn forgive(&mut self, path: &Path, error: &io::Error) -> Result<bool, Halt> {
        if self.errors == Sticky::Always {
            return Ok(true);
        }
        (self.emit)(Event::Asking(Ask::Failure { path: path.to_path_buf(), message: error.to_string() }));
        match self.control.ask() {
            Decision::Skip | Decision::KeepBoth | Decision::Overwrite | Decision::Proceed => Ok(true),
            Decision::SkipAll | Decision::OverwriteAll | Decision::Always(_) => {
                self.errors = Sticky::Always;
                Ok(true)
            }
            Decision::Retry => Ok(false),
            Decision::Cancel => Err(Halt::Stopped),
        }
    }

    fn retrying(
        &mut self,
        item: &Item,
        mut operation: impl FnMut(&mut Self) -> Result<(), Fault>,
    ) -> Result<bool, Halt> {
        loop {
            let before = self.done;
            match operation(self) {
                Ok(()) => return Ok(true),
                Err(Fault::Halt(halt)) => return Err(halt),
                Err(Fault::Io(error)) => {
                    self.done = before;
                    let retry = !self.forgive(&item.source, &error)?;
                    if !retry {
                        self.skip(item);
                        return Ok(false);
                    }
                }
            }
        }
    }

    fn guard(&self) -> Result<(), Halt> {
        match &self.anchor {
            Some(anchor) if !anchor.holds() => {
                let path = anchor.path.display().to_string();
                Err(Halt::Failed(borg_i18n::tr!(job_target_changed, path = path)))
            }
            _ => Ok(()),
        }
    }

    fn touch(&mut self, written: &Path) {
        if let Some(dir) = written.parent().filter(|_| self.moving) {
            self.touched.insert(dir.to_path_buf());
        }
    }

    fn settle(&mut self) -> Result<(), Halt> {
        self.guard()?;
        let dirs = std::mem::take(&mut self.touched);
        let failed = |dir: &Path, error: io::Error| Halt::Failed(format!("{}: {error}", dir.display()));
        for dir in &dirs {
            sync_dir(dir).map_err(|error| failed(dir, error))?;
        }
        match dirs.first() {
            Some(dir) => flush_drive(dir).map_err(|error| failed(dir, error)),
            None => Ok(()),
        }
    }

    fn skip(&mut self, item: &Item) {
        self.skipped += 1;
        self.done = self.done.add(item.totals());
        self.report(false);
    }

    fn resolve(&mut self, item: &Item, dest: PathBuf) -> Result<Option<PathBuf>, Halt> {
        loop {
            if !exists(&dest) {
                return Ok(Some(dest));
            }
            if self.moving && same_place(&item.source, &dest) {
                return Ok(None);
            }
            match self.overwrite {
                Sticky::Always => return Ok(Some(dest)),
                Sticky::Never => return Ok(None),
                Sticky::Ask => {}
            }
            let sizes = (item.totals().bytes, fs::symlink_metadata(&dest).map(|meta| meta.len()).unwrap_or_default());
            let newer = item.modified.zip(modified(&dest)).is_some_and(|(source, target)| source > target);
            (self.emit)(Event::Asking(Ask::Conflict {
                source: item.source.clone(),
                target: dest.clone(),
                sizes,
                newer,
            }));
            match self.control.ask() {
                Decision::Overwrite => return Ok(Some(dest)),
                Decision::OverwriteAll => {
                    self.overwrite = Sticky::Always;
                    return Ok(Some(dest));
                }
                Decision::Skip | Decision::Proceed => return Ok(None),
                Decision::SkipAll | Decision::Always(_) => {
                    self.overwrite = Sticky::Never;
                    return Ok(None);
                }
                Decision::KeepBoth => return Ok(Some(unique(&dest))),
                Decision::Retry => {}
                Decision::Cancel => return Err(Halt::Stopped),
            }
        }
    }

    fn copy_root<'a>(
        &mut self,
        root: &'a Root,
        dest_root: &Path,
        optimize_hdd: bool,
        batch: &mut Batch<'a>,
    ) -> Result<bool, Halt> {
        let dest_root = if dest_root == root.source { unique(dest_root) } else { dest_root.to_path_buf() };
        let is_dir = root.items.first().is_some_and(|item| item.kind == Kind::Dir);
        if is_dir {
            refuse_inside(root, &dest_root)?;
        }

        let mut complete = true;
        let mut made = Vec::new();
        let mut renamed: Option<PathBuf> = None;
        for item in &root.items {
            self.control.checkpoint()?;
            let base = renamed.as_deref().unwrap_or(&dest_root);
            let dest =
                if item.relative.as_os_str().is_empty() { base.to_path_buf() } else { base.join(&item.relative) };
            self.current = item.source.clone();
            if optimize_hdd && matches!(item.kind, Kind::File(size) if size <= BUFFERED_FILE_BYTES as u64) {
                if batch.full() {
                    complete &= self.flush_batch(batch)?;
                }
                let mut bytes = None;
                let loaded = self.retrying(item, |job| {
                    bytes = job.read_buffered(item)?;
                    Ok(())
                })?;
                if !loaded {
                    complete = false;
                    continue;
                }
                if let Some(bytes) = bytes {
                    batch.bytes += bytes.len();
                    batch.files.push(BufferedFile { item, dest, bytes });
                    self.current = item.source.clone();
                    self.report(false);
                    continue;
                }
            }
            complete &= self.flush_batch(batch)?;
            self.current = item.source.clone();
            let copied = match &item.kind {
                Kind::Dir => self.make_dir(item, &dest, &mut made, &mut renamed)?,
                Kind::File(_) => match self.resolve(item, dest)? {
                    Some(dest) => self.retrying(item, |job| job.copy_file(item, &dest))?,
                    None => {
                        self.skip(item);
                        false
                    }
                },
                Kind::Link(link) => match self.resolve(item, dest)? {
                    Some(dest) => self.retrying(item, |job| job.copy_link(item, link, &dest))?,
                    None => {
                        self.skip(item);
                        false
                    }
                },
                Kind::Mount => {
                    self.skip(item);
                    false
                }
            };
            complete &= copied;
        }
        if is_dir {
            complete &= self.flush_batch(batch)?;
        }
        made.iter().rev().for_each(|(item, dest): &(Item, PathBuf)| finish_metadata(item, dest));
        Ok(complete)
    }

    fn read_buffered(&self, item: &Item) -> Result<Option<Vec<u8>>, Fault> {
        self.control.checkpoint()?;
        let mut source = File::open(&item.source)?.take((BUFFERED_FILE_BYTES + 1) as u64);
        let mut bytes = Vec::new();
        source.read_to_end(&mut bytes)?;
        self.control.checkpoint()?;
        Ok((bytes.len() <= BUFFERED_FILE_BYTES).then_some(bytes))
    }

    fn flush_batch(&mut self, batch: &mut Batch<'_>) -> Result<bool, Halt> {
        let mut complete = true;
        for file in batch.files.drain(..) {
            self.control.checkpoint()?;
            self.current = file.item.source.clone();
            match self.resolve(file.item, file.dest)? {
                Some(dest) => {
                    complete &= self.retrying(file.item, |job| job.copy_data(file.item, &dest, Some(&file.bytes)))?
                }
                None => {
                    self.skip(file.item);
                    complete = false;
                }
            }
        }
        batch.bytes = 0;
        Ok(complete)
    }

    fn make_dir(
        &mut self,
        item: &Item,
        dest: &Path,
        made: &mut Vec<(Item, PathBuf)>,
        renamed: &mut Option<PathBuf>,
    ) -> Result<bool, Halt> {
        let dest = match fs::metadata(dest) {
            Ok(meta) if meta.is_dir() => dest.to_path_buf(),
            Ok(_) => match self.resolve(item, dest.to_path_buf())? {
                Some(target) if target != dest => {
                    if item.relative.as_os_str().is_empty() {
                        *renamed = Some(target.clone());
                    }
                    target
                }
                Some(target) => {
                    let removed = self.retrying(item, |job| {
                        job.guard()?;
                        fs::remove_file(&target).map_err(Fault::Io)
                    })?;
                    if !removed {
                        return Ok(false);
                    }
                    target
                }
                None => {
                    self.skip(item);
                    return Ok(false);
                }
            },
            Err(_) => dest.to_path_buf(),
        };
        let created = self.retrying(item, |job| {
            job.guard()?;
            match fs::create_dir(&dest) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
                other => other.map_err(Fault::Io),
            }
        })?;
        if created {
            self.touch(&dest);
            made.push((item.clone(), dest));
        }
        Ok(created)
    }

    fn copy_file(&mut self, item: &Item, dest: &Path) -> Result<(), Fault> {
        self.copy_data(item, dest, None)
    }

    fn copy_data(&mut self, item: &Item, dest: &Path, bytes: Option<&[u8]>) -> Result<(), Fault> {
        self.guard()?;
        let temporary = partial(dest);
        let copied = match bytes {
            Some(bytes) => self.write_buffered(bytes, &temporary),
            None => self.stream(item, &temporary),
        };
        let moving = self.moving;
        let result = copied.and_then(|file| {
            finish_file(item, &file);
            if moving {
                rustix::fs::fsync(&file).map_err(io::Error::from)?;
            }
            fs::rename(&temporary, dest).map_err(Fault::Io)
        });
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result?;
        self.touch(dest);
        self.done.files += 1;
        self.report(false);
        Ok(())
    }

    fn write_buffered(&mut self, bytes: &[u8], temporary: &Path) -> Result<File, Fault> {
        let mut out = fresh(temporary)?;
        for chunk in bytes.chunks(CHUNK as usize) {
            self.control.checkpoint()?;
            out.write_all(chunk)?;
            self.done.bytes += chunk.len() as u64;
            self.report(false);
        }
        Ok(out)
    }

    fn stream(&mut self, item: &Item, temporary: &Path) -> Result<File, Fault> {
        let mut source = File::open(&item.source)?;
        let mut out = fresh(temporary)?;
        loop {
            self.control.checkpoint()?;
            let copied = io::copy(&mut (&mut source).take(CHUNK), &mut out)?;
            if copied == 0 {
                return Ok(out);
            }
            self.done.bytes += copied;
            self.report(false);
        }
    }

    fn copy_link(&mut self, item: &Item, link: &Path, dest: &Path) -> Result<(), Fault> {
        self.guard()?;
        if fs::symlink_metadata(dest).is_ok_and(|meta| !meta.is_dir()) {
            fs::remove_file(dest)?;
        }
        symlink(link, dest)?;
        self.touch(dest);
        self.done = self.done.add(item.totals());
        self.report(false);
        Ok(())
    }

    fn move_root(&mut self, root: &Root, dest: &Path) -> Result<(), Halt> {
        let renamed = respelled(&root.source, dest);
        if !renamed && same_place(&root.source, dest) {
            self.done = self.done.add(root.totals());
            return Ok(());
        }
        let Some(first) = root.items.first() else { return Ok(()) };
        if first.kind == Kind::Mount {
            self.skip(first);
            return Ok(());
        }
        if first.kind == Kind::Dir {
            refuse_inside(root, dest)?;
        }
        let same_device = dest
            .parent()
            .and_then(|parent| fs::metadata(parent).ok())
            .is_some_and(|meta| std::os::unix::fs::MetadataExt::dev(&meta) == first.device);
        if same_device && (renamed || !exists(dest)) {
            self.current = root.source.clone();
            let moved = self.retrying(first, |job| {
                job.guard()?;
                fs::rename(&root.source, dest).map_err(Fault::Io)
            })?;
            if moved {
                self.done = self.done.add(root.totals());
                self.report(false);
            }
            return Ok(());
        }
        if self.copy_root(root, dest, false, &mut Batch::default())? {
            self.settle()?;
            self.delete_root(root, false)?;
        }
        Ok(())
    }

    fn delete_root(&mut self, root: &Root, count: bool) -> Result<(), Halt> {
        let mounts: Vec<&Path> =
            root.items.iter().filter(|item| item.kind == Kind::Mount).map(|item| item.relative.as_path()).collect();
        for item in root.items.iter().rev() {
            self.control.checkpoint()?;
            self.current = item.source.clone();
            if item.kind == Kind::Mount {
                self.skip(item);
                continue;
            }
            if mounts.iter().any(|mount| mount.starts_with(&item.relative)) {
                continue;
            }
            let removed = self.retrying(item, |_| {
                match item.kind {
                    Kind::Dir | Kind::Mount => fs::remove_dir(&item.source),
                    Kind::File(_) | Kind::Link(_) => fs::remove_file(&item.source),
                }
                .map_err(Fault::Io)
            })?;
            if removed && count {
                self.done = self.done.add(item.totals());
                self.report(false);
            }
        }
        Ok(())
    }
}

fn sync_dir(dir: &Path) -> io::Result<()> {
    rustix::fs::fsync(File::open(dir)?).map_err(io::Error::from)
}

#[cfg(target_vendor = "apple")]
fn flush_drive(dir: &Path) -> io::Result<()> {
    rustix::fs::fcntl_fullfsync(File::open(dir)?).map_err(io::Error::from)
}

#[cfg(not(target_vendor = "apple"))]
fn flush_drive(_: &Path) -> io::Result<()> {
    Ok(())
}

fn refuse_inside(root: &Root, dest: &Path) -> Result<(), Halt> {
    if inside(dest, &root.source) {
        return Err(Halt::Failed(format!("{}: {}", root.source.display(), borg_i18n::tr!(copy_into_itself))));
    }
    Ok(())
}

fn destination(root: &Root, target: &Path, single: bool) -> PathBuf {
    let name = root.source.file_name().map(PathBuf::from).unwrap_or_default();
    match fs::metadata(target) {
        Ok(meta) if meta.is_dir() => target.join(name),
        _ if single => target.to_path_buf(),
        _ => target.join(name),
    }
}
