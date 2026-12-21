//! Conflicts between unsaved edits and external changes on disk.

use gpui::{
    ClickEvent, Context, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, PromptLevel, Stateful, StatefulInteractiveElement, Styled, Window, div, px,
};
use project::TextFile;

use super::FileView;
use super::texts::texts;

const BAR_HEIGHT_PX: f32 = 30.0;
const BAR_FONT_SIZE_PX: f32 = 12.0;

pub struct Conflict {
    pub disk: TextFile,
    pub overwrite_approved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskChange {
    SameAsSaved,
    SameAsConflict,
    New,
}

pub struct Fetched {
    pub file: TextFile,
    pub change: DiskChange,
    pub saved_epoch: u64,
}

impl DiskChange {
    pub fn compare(
        disk: &TextFile,
        saved: Option<&TextFile>,
        conflict: Option<&TextFile>,
    ) -> DiskChange {
        let same = |other: Option<&TextFile>| {
            other.is_some_and(|other| disk.changed_range(other).is_none())
        };
        if same(saved) {
            DiskChange::SameAsSaved
        } else if same(conflict) {
            DiskChange::SameAsConflict
        } else {
            DiskChange::New
        }
    }
}

impl FileView {
    pub fn has_conflict(&self) -> bool {
        self.conflict.is_some()
    }

    pub(super) fn apply_disk_change(&mut self, disk: TextFile, change: DiskChange) {
        match change {
            DiskChange::SameAsSaved => self.conflict = None,
            DiskChange::SameAsConflict => {}
            DiskChange::New => {
                self.conflict = Some(Conflict {
                    disk,
                    overwrite_approved: false,
                })
            }
        }
    }

    pub(super) fn reload_if_conflict_resolved_by_history(&mut self, cx: &mut Context<Self>) {
        if self.conflict.is_some() && !self.history.is_dirty() {
            self.reload(cx);
        }
    }

    pub(super) fn discard_edits_for_conflict(&mut self, cx: &mut Context<Self>) {
        if self.marked.is_some() {
            return;
        }
        let Some(conflict) = self.conflict.take() else {
            return;
        };
        self.saved_disk = Some(conflict.disk.clone());
        self.saved_epoch += 1;
        self.reload_as_step(conflict.disk, cx);
        cx.notify();
    }

    fn keep_edits_for_conflict(&mut self, cx: &mut Context<Self>) {
        if let Some(conflict) = self.conflict.as_mut() {
            conflict.overwrite_approved = true;
            cx.notify();
        }
    }

    pub(super) fn needs_overwrite_confirmation(&self) -> bool {
        self.conflict
            .as_ref()
            .is_some_and(|conflict| !conflict.overwrite_approved)
    }

    pub(super) fn confirm_overwrite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let texts = texts(cx);
        let answer = window.prompt(
            PromptLevel::Warning,
            &(texts.overwrite_prompt)(&self.file_name()),
            None,
            &[texts.overwrite, texts.discard_edits, texts.cancel],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            match answer.await {
                Ok(0) => {
                    this.update_in(cx, |view, window, cx| view.save_and_report(window, cx))
                        .ok();
                }
                Ok(1) => {
                    this.update(cx, |view, cx| view.discard_edits_for_conflict(cx))
                        .ok();
                }
                _ => {}
            };
        })
        .detach();
    }

    fn conflict_button(
        &self,
        id: &'static str,
        label: &'static str,
        action: impl Fn(&mut FileView, &mut Context<FileView>) + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .px(px(8.0))
            .h(px(BAR_HEIGHT_PX - 8.0))
            .rounded(px(self.theme.radius.small))
            .bg(self.theme.surface.raised)
            .hover(|style| style.bg(self.theme.surface.hover))
            .child(label)
            .debug_selector(|| id.into())
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| action(this, cx)))
    }

    pub(super) fn render_conflict_bar(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if !self.needs_overwrite_confirmation() {
            return None;
        }
        let texts = texts(cx);
        Some(
            div()
                .id("conflict-bar")
                .flex()
                .flex_row()
                .flex_none()
                .items_center()
                .gap(px(8.0))
                .w_full()
                .h(px(BAR_HEIGHT_PX))
                .px(px(8.0))
                .bg(self.theme.status.conflict_surface)
                .text_size(px(BAR_FONT_SIZE_PX))
                .text_color(self.theme.text.primary)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _: &MouseDownEvent, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    }),
                )
                .child(
                    div()
                        .debug_selector(|| {
                            format!("conflict-bar-message:{}", texts.conflict_bar_message)
                        })
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .child(texts.conflict_bar_message),
                )
                .child(self.conflict_button(
                    "conflict-reload",
                    texts.reload,
                    |this, cx| this.discard_edits_for_conflict(cx),
                    cx,
                ))
                .child(self.conflict_button(
                    "conflict-keep",
                    texts.keep_edits,
                    |this, cx| this.keep_edits_for_conflict(cx),
                    cx,
                )),
        )
    }
}
