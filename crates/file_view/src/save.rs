//! Saving for the file view.

use std::fmt;
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{App, Context, PromptLevel, Task, Window};

use async_channel::Sender;
use project::TextFile;

use super::FileView;
use super::texts::texts;

const SAVE_ERROR_CLOSE: &str = "OK";

#[derive(Clone, Debug)]
pub enum SaveError {
    NotUtf8,
    Io(Arc<io::Error>),
}

type SaveResult = Result<(), SaveError>;

/// The document at the moment the save started, which is the source of the write.
struct WriteJob {
    path: PathBuf,
    file: TextFile,
    state: u64,
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SaveError::NotUtf8 => write!(f, "files that are not UTF-8 cannot be saved"),
            SaveError::Io(error) => error.fmt(f),
        }
    }
}

/// Opens a window that says "cannot save 'name'" and gives the reason, in the language of the
/// screens. The returned future finishes when the window is closed.
pub fn report_save_error(
    name: &str,
    error: &SaveError,
    window: &mut Window,
    cx: &mut App,
) -> impl Future<Output = ()> + use<> {
    let texts = texts(cx);
    let detail = match error {
        SaveError::NotUtf8 => texts.not_utf8.to_owned(),
        SaveError::Io(error) => error.to_string(),
    };
    let answered = window.prompt(
        PromptLevel::Critical,
        &(texts.cannot_save_title)(name),
        Some(&detail),
        &[SAVE_ERROR_CLOSE],
        cx,
    );
    async move {
        let _ = answered.await;
    }
}

impl FileView {
    pub fn is_dirty(&self) -> bool {
        self.history.is_dirty()
    }

    /// Overwrites the original file with the current document. Edits made during the write are not
    /// counted as saved. Does nothing when the file is not loaded, and returns `Err` without
    /// writing when the file is not UTF-8. Called during a write, it waits for that write to finish
    /// and then writes once more with the document at that time (pending saves coalesce into one,
    /// and all of them finish with the result of the last write). When `set_path` is called during
    /// a write, the document is written again to the new path.
    pub fn save(&mut self, cx: &mut Context<Self>) -> Task<SaveResult> {
        let Some(file) = self.file() else {
            return Task::ready(Ok(()));
        };
        if !file.is_utf8() {
            return Task::ready(Err(SaveError::NotUtf8));
        }
        let (answer, answered) = async_channel::bounded(1);
        self.queued_saves.push(answer);
        if !self.saving {
            self.saving = true;
            let mut next = self.take_write();
            cx.spawn(async move |this, cx| {
                while let Some((job, answers)) = next {
                    let state = job.state;
                    let written = job.file.clone();
                    let target = job.path.clone();
                    let result = cx
                        .background_executor()
                        .spawn(async move { project::write_text_file(&job.path, &job.file) })
                        .await
                        .map_err(|error| SaveError::Io(Arc::new(error)));
                    let mut answers = answers;
                    next = this
                        .update(cx, |view, cx| {
                            if view.path != target {
                                if let Ok(left) = &result
                                    && let Err(error) =
                                        project::remove_left_behind(&target, &view.path, left)
                                {
                                    log::warn!("failed to remove {}: {error}", target.display());
                                }
                                view.queued_saves.append(&mut answers);
                            } else if result.is_ok() {
                                view.finish_save(state, written, cx);
                            }
                            view.take_write()
                        })
                        .ok()
                        .flatten();
                    let result = result.map(drop);
                    for answer in answers {
                        let _ = answer.try_send(result.clone());
                    }
                }
            })
            .detach();
        }
        cx.spawn(async move |_, _| answered.recv().await.unwrap_or(Ok(())))
    }

    /// Coalesces pending saves and keeps the current document as the write job. When no save is
    /// pending, the write job ends.
    fn take_write(&mut self) -> Option<(WriteJob, Vec<Sender<SaveResult>>)> {
        let answers = std::mem::take(&mut self.queued_saves);
        let Some(file) = self.file().filter(|_| !answers.is_empty()) else {
            for answer in answers {
                let _ = answer.try_send(Ok(()));
            }
            self.saving = false;
            return None;
        };
        let job = WriteJob {
            path: self.path.clone(),
            file: file.clone(),
            state: self.history.state(),
        };
        self.history.close();
        Some((job, answers))
    }

    fn finish_save(&mut self, state: u64, written: TextFile, cx: &mut Context<Self>) {
        self.history.mark_saved_at(state);
        self.saved_disk = Some(written);
        self.saved_epoch += 1;
        self.conflict = None;
        self.deleted = false;
        cx.notify();
    }

    /// Saves, and opens a window with the reason on failure. Does nothing during a conversion.
    pub fn save_with_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked.is_some() || self.file().is_none() {
            return;
        }
        if self.needs_overwrite_confirmation() {
            self.confirm_overwrite(window, cx);
            return;
        }
        self.save_and_report(window, cx);
    }

    pub(super) fn save_and_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.file_name();
        let saving = self.save(cx);
        cx.spawn_in(window, async move |_, cx| {
            let Err(error) = saving.await else {
                return;
            };
            let closed = cx
                .update(|window, cx| report_save_error(&name, &error, window, cx))
                .ok();
            if let Some(closed) = closed {
                closed.await;
            }
        })
        .detach();
    }
}
