use crate::{
    pipeline::{self, Source},
    settings::Settings,
};
use anyhow::{Context, Result, ensure};
use crossbeam_channel::{Receiver, Sender};
use image::RgbaImage;
use squoosh_i18n::t;
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

#[derive(Clone, Debug)]
pub struct Task {
    pub id: u64,
    pub path: PathBuf,
    pub relative_path: PathBuf,
    pub settings: Settings,
}
#[derive(Clone, Debug)]
pub struct ImportedFile {
    pub path: PathBuf,
    pub relative_path: PathBuf,
}
pub struct PreviewSide {
    pub image: RgbaImage,
    pub bytes: u64,
    pub dimensions: (u32, u32),
}
pub enum Event {
    Imported(Vec<ImportedFile>),
    ImportError(String),
    Inspected {
        id: u64,
        thumbnail: RgbaImage,
        dimensions: (u32, u32),
        bytes: u64,
        warning: Option<String>,
    },
    InspectError {
        id: u64,
        error: String,
    },
    Preview {
        generation: u64,
        sides: [Result<PreviewSide, String>; 2],
        warning: Option<String>,
    },
    PreviewError {
        generation: u64,
        error: String,
    },
    Stage {
        id: u64,
        stage: String,
    },
    Finished {
        id: u64,
        result: Result<(PathBuf, u64), String>,
    },
    Skipped {
        id: u64,
        reason: String,
    },
    BatchDone {
        cancelled: bool,
    },
}
pub enum Command {
    Import {
        paths: Vec<PathBuf>,
        recursive: bool,
    },
    Inspect {
        id: u64,
        path: PathBuf,
    },
    Preview {
        generation: u64,
        path: PathBuf,
        settings: Box<Settings>,
    },
    Batch {
        tasks: Vec<Task>,
        directory: PathBuf,
        cancel: Arc<AtomicBool>,
    },
    Stop,
}
pub struct Worker {
    pub commands: Sender<Command>,
    pub events: Receiver<Event>,
    pub latest_preview: Arc<std::sync::atomic::AtomicU64>,
}
fn collect(paths: Vec<PathBuf>, recursive: bool) -> Result<Vec<ImportedFile>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut directories = HashSet::new();
    let mut pending: Vec<(PathBuf, bool, Option<PathBuf>)> =
        paths.into_iter().rev().map(|p| (p, true, None)).collect();
    while let Some((path, explicit, root)) = pending.pop() {
        if path.is_dir() {
            let canonical = dunce::canonicalize(&path)?;
            if !directories.insert(canonical) {
                continue;
            }
            let root = root.or_else(|| path.parent().map(Path::to_path_buf));
            for entry in fs::read_dir(path)? {
                let entry = entry?;
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    if recursive && !kind.is_symlink() {
                        pending.push((entry.path(), false, root.clone()));
                    }
                } else if !kind.is_symlink() {
                    pending.push((entry.path(), false, root.clone()));
                }
            }
        } else if explicit || pipeline::supported(&path) {
            let canonical = dunce::canonicalize(&path).unwrap_or(path);
            if seen.insert(canonical.clone()) {
                let relative_path = root
                    .as_ref()
                    .and_then(|r| dunce::canonicalize(r).ok())
                    .and_then(|r| canonical.strip_prefix(r).ok().map(Path::to_path_buf))
                    .unwrap_or_else(|| PathBuf::from(canonical.file_name().unwrap_or_default()));
                out.push(ImportedFile {
                    path: canonical,
                    relative_path,
                });
            }
        }
        ensure!(
            out.len() + pending.len() <= 100_000,
            t("Limit of 100,000 files exceeded")
        );
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}
fn display_side(
    path: &Path,
    source: &Source,
    settings: &Settings,
    index: usize,
) -> Result<PreviewSide> {
    let (image, bytes) = if settings.sides[index].format.is_none() {
        (
            pipeline::rotate(&source.image, settings.rotation),
            source.bytes,
        )
    } else {
        let c = pipeline::convert_file(
            path,
            source,
            settings,
            index,
            &AtomicBool::new(false),
            |_| {},
        )?;
        (c.image, c.bytes.len() as u64)
    };
    let dimensions = image.dimensions();
    // Keep native pixels for useful 1:1 inspection, subject to the source pixel limit.
    Ok(PreviewSide {
        image,
        bytes,
        dimensions,
    })
}

/// Write the exact requested relative path without renaming or replacing files.
pub fn write_tree_output(
    directory: &Path,
    relative: &Path,
    bytes: &[u8],
    cancel: &AtomicBool,
) -> Result<PathBuf> {
    ensure!(
        !relative.as_os_str().is_empty()
            && relative
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
        t("Invalid relative output path")
    );
    ensure!(directory.is_dir(), t("The output folder does not exist"));
    pipeline::check_cancel(cancel)?;
    let target = directory.join(relative);
    let parent = target.parent().unwrap();
    let root = dunce::canonicalize(directory)?;
    let mut current = root.clone();
    // Check each existing directory before creating descendants through it.
    for part in relative.parent().unwrap_or(Path::new("")).components() {
        current.push(part.as_os_str());
        if !current.exists() {
            fs::create_dir(&current)?;
        }
        ensure!(
            dunce::canonicalize(&current)?.starts_with(&root),
            t("Output path leaves the output folder")
        );
    }
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    pipeline::check_cancel(cancel)?;
    persist_noclobber(temp, &target).map_err(|e| e.error)?;
    Ok(target)
}
/// Antivirus scanners on Windows briefly lock freshly written files, which
/// makes the rename fail with a sharing violation: retry for about a second.
fn persist_noclobber(
    mut temp: tempfile::NamedTempFile,
    target: &Path,
) -> Result<fs::File, tempfile::PersistError> {
    for _ in 0..20 {
        match temp.persist_noclobber(target) {
            Err(e) if cfg!(windows) && matches!(e.error.raw_os_error(), Some(5 | 32)) => {
                temp = e.file;
                thread::sleep(Duration::from_millis(50));
            }
            result => return result,
        }
    }
    temp.persist_noclobber(target)
}
pub fn write_output(
    directory: &Path,
    input: &Path,
    extension: &str,
    bytes: &[u8],
    cancel: &AtomicBool,
) -> Result<PathBuf> {
    ensure!(directory.is_dir(), t("The output folder does not exist"));
    let mut temp = tempfile::NamedTempFile::new_in(directory)
        .context(t("The output folder is not writable"))?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    let stem = input.file_stem().unwrap_or(std::ffi::OsStr::new("image"));
    for suffix in 0..100_000 {
        pipeline::check_cancel(cancel)?;
        let mut name = stem.to_os_string();
        if suffix > 0 {
            name.push(format!("_{suffix}"));
        }
        name.push(format!(".{extension}"));
        let target = directory.join(name);
        // Also avoid replacing the input through lexical/canonical aliases.
        if target == input {
            continue;
        }
        match persist_noclobber(temp, &target) {
            Ok(_) => return Ok(target),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                temp = error.file
            }
            Err(error) => return Err(error.error.into()),
        }
    }
    anyhow::bail!("Trop de noms de sortie en conflit")
}
impl Worker {
    pub fn new(wake: impl Fn() + Send + 'static) -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        let (events_tx, events) = crossbeam_channel::bounded(4);
        let latest_preview = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let latest = latest_preview.clone();
        thread::Builder::new()
            .name("squoosh-conversion".into())
            .spawn(move || {
                let send = |event| {
                    let ok = events_tx.send(event).is_ok();
                    wake();
                    ok
                };
                while let Ok(command) = rx.recv() {
                    let outcome =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match command {
                            Command::Stop => false,
                            Command::Import { paths, recursive } => {
                                match collect(paths, recursive) {
                                    Ok(paths) => {
                                        send(Event::Imported(paths));
                                    }
                                    Err(e) => {
                                        send(Event::ImportError(format!("{e:#}")));
                                    }
                                }
                                true
                            }
                            Command::Inspect { id, path } => {
                                match pipeline::load(&path) {
                                    Ok(source) => {
                                        let dimensions = source.image.dimensions();
                                        send(Event::Inspected {
                                            id,
                                            thumbnail: image::imageops::thumbnail(
                                                &source.image,
                                                64,
                                                64,
                                            ),
                                            dimensions,
                                            bytes: source.bytes,
                                            warning: source.warning,
                                        });
                                    }
                                    Err(e) => {
                                        send(Event::InspectError {
                                            id,
                                            error: format!("{e:#}"),
                                        });
                                    }
                                }
                                true
                            }
                            Command::Preview {
                                generation,
                                path,
                                settings,
                            } => {
                                if latest.load(Ordering::Relaxed) != generation {
                                    return true;
                                }
                                match pipeline::load(&path) {
                                    Ok(source) => {
                                        let left = display_side(&path, &source, &settings, 0)
                                            .map_err(|e| format!("{e:#}"));
                                        if latest.load(Ordering::Relaxed) != generation {
                                            return true;
                                        }
                                        let right = display_side(&path, &source, &settings, 1)
                                            .map_err(|e| format!("{e:#}"));
                                        if latest.load(Ordering::Relaxed) == generation {
                                            send(Event::Preview {
                                                generation,
                                                sides: [left, right],
                                                warning: source.warning,
                                            });
                                        }
                                    }
                                    Err(e) => {
                                        send(Event::PreviewError {
                                            generation,
                                            error: format!("{e:#}"),
                                        });
                                    }
                                }
                                true
                            }
                            Command::Batch {
                                tasks,
                                directory,
                                cancel,
                            } => {
                                for task in tasks {
                                    if cancel.load(Ordering::Relaxed) {
                                        break;
                                    }
                                    let mut relative = task.relative_path.clone();
                                    if !task.settings.keep_original_format {
                                        if let Some(format) = task.settings.sides[task.settings.export_side].format {
                                            let ext = relative.extension().and_then(|e| e.to_str()).unwrap_or("");
                                            if !(ext.eq_ignore_ascii_case(format.extension()) || (format == squoosh_codecs::Format::Jpeg && ext.eq_ignore_ascii_case("jpeg"))) {
                                                relative.set_extension(format.extension());
                                            }
                                        }
                                    } else if !task.path.extension().and_then(|e| e.to_str()).is_some_and(|e| ["jpg", "jpeg", "png", "webp", "avif"].contains(&e.to_ascii_lowercase().as_str())) {
                                        send(Event::Skipped { id: task.id, reason: t("Original-format compression is unavailable for this file. Choose JPEG, PNG, WebP or AVIF.").into() });
                                        continue;
                                    }
                                    if directory.join(&relative).exists() {
                                        send(Event::Skipped { id: task.id, reason: t("Output already exists; filename preserved").into() });
                                        continue;
                                    }
                                    let result = (|| -> Result<(PathBuf, u64)> {
                                        send(Event::Stage {
                                            id: task.id,
                                            stage: t("Reading").into(),
                                        });
                                        let source = pipeline::load(&task.path)?;
                                        let result = pipeline::convert_file(
                                            &task.path,
                                            &source,
                                            &task.settings,
                                            task.settings.export_side,
                                            &cancel,
                                            |stage| {
                                                send(Event::Stage {
                                                    id: task.id,
                                                    stage: stage.into(),
                                                });
                                            },
                                        )?;
                                        send(Event::Stage {
                                            id: task.id,
                                            stage: t("Writing").into(),
                                        });
                                        let output = write_tree_output(
                                            &directory,
                                            &relative,
                                            &result.bytes,
                                            &cancel,
                                        )?;
                                        Ok((output, result.bytes.len() as u64))
                                    })()
                                    .map_err(|e| format!("{e:#}"));
                                    if !send(Event::Finished {
                                        id: task.id,
                                        result,
                                    }) {
                                        return false;
                                    }
                                }
                                send(Event::BatchDone {
                                    cancelled: cancel.load(Ordering::Relaxed),
                                });
                                true
                            }
                        }));
                    match outcome {
                        Ok(true) => {}
                        Ok(false) => break,
                        Err(_) => {
                            send(Event::ImportError(
                                t("Internal processing error; the engine was restarted").into(),
                            ));
                            send(Event::BatchDone { cancelled: true });
                        }
                    }
                }
            })
            .expect("conversion worker");
        Self {
            commands: tx,
            events,
            latest_preview,
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
    }
}
