//! Shows notices for the user in the current window, holding them until a window opens when there
//! is none.

use gpui::{App, Global, PromptLevel};

use crate::texts::texts;

struct PendingNotice {
    level: PromptLevel,
    message: String,
    detail: String,
}

#[derive(Default)]
struct NoticesWaitingForWindow(Vec<PendingNotice>);

impl Global for NoticesWaitingForWindow {}

struct OpenWindowWhenNone(fn(&mut App));

impl Global for OpenWindowWhenNone {}

/// Holds the function that the notice calls when no window exists; without it, the notice is only
/// queued.
pub fn set_open_window_when_none(open: fn(&mut App), cx: &mut App) {
    cx.set_global(OpenWindowWhenNone(open));
}

fn present_notice(notice: PendingNotice, cx: &mut App) -> bool {
    let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) else {
        cx.default_global::<NoticesWaitingForWindow>()
            .0
            .push(notice);
        return false;
    };
    let close = texts(cx).close_notice;
    let _ = window.update(cx, |_, window, cx| {
        let answered = window.prompt(
            notice.level,
            &notice.message,
            Some(&notice.detail),
            &[close],
            cx,
        );
        cx.spawn(async move |_| {
            let _ = answered.await;
        })
        .detach();
    });
    true
}

pub fn show_waiting_notices(cx: &mut App) {
    let waiting = std::mem::take(&mut cx.default_global::<NoticesWaitingForWindow>().0);
    for notice in waiting {
        present_notice(notice, cx);
    }
}

/// Shows a notice in the current window; when no window exists, queues the notice.
/// In that case, if a function was set by `set_open_window_when_none`, calls it to open a window.
pub fn show_notice(level: PromptLevel, message: &str, detail: &str, cx: &mut App) {
    let notice = PendingNotice {
        level,
        message: message.to_owned(),
        detail: detail.to_owned(),
    };
    if !present_notice(notice, cx)
        && let Some(open) = cx.try_global::<OpenWindowWhenNone>().map(|open| open.0)
    {
        open(cx);
    }
}
