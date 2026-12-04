//! Deleting files from the explorer: the "move to the Trash?" warning and
//! the deletion itself.

use std::path::{Path, PathBuf};

use config::Config;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::Workspace;
use crate::actions::{CancelDelete, ConfirmDelete, FocusActiveTerminal, DELETE_CONTEXT};
use crate::theme;
use crate::ui::text_button;

/// File or folder the warning is asking about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingDelete {
    pub(crate) path: PathBuf,
    pub(crate) is_dir: bool,
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

impl Workspace {
    /// Deletes `path`: at once, or after the warning when Settings asks for it.
    pub(crate) fn request_delete(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if !self.config.explorer.confirm_delete {
            self.move_to_trash(path, window, cx);
            return;
        }
        let is_dir = path.is_dir();
        self.pending_delete = Some(PendingDelete { path, is_dir });
        window.focus(&self.delete_focus, cx);
        cx.notify();
    }

    /// The warning was accepted: the file goes to the Trash.
    pub(crate) fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_delete.take() else {
            return;
        };
        self.move_to_trash(pending.path, window, cx);
        self.focus_active_terminal(&FocusActiveTerminal, window, cx);
        cx.notify();
    }

    /// The warning was dismissed; nothing is deleted.
    pub(crate) fn cancel_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_delete.take().is_some() {
            self.focus_active_terminal(&FocusActiveTerminal, window, cx);
            cx.notify();
        }
    }

    /// "Don't ask again" in the warning: turns it off, here and in the saved
    /// settings (or it would be back on the next launch). The warning stays
    /// up for the file it is asking about.
    pub(crate) fn disable_delete_warning(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut config = self.config.clone();
        config.explorer.confirm_delete = false;
        self.settings.update(cx, |s, cx| s.set_config(config.clone(), cx));
        self.apply_config(config, window, cx);
        // Only this setting: other changes not saved as defaults stay unsaved.
        let mut saved = Config::load();
        saved.explorer.confirm_delete = false;
        if let Err(e) = saved.save() {
            self.notify_user(format!("Could not save settings: {e:#}"), true, window, cx);
        }
    }

    /// Deletes off the UI thread and reports how it went. The explorer,
    /// the git panel and the change marks follow their file watchers.
    fn move_to_trash(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let name = file_name(&path);
        let work = cx.background_spawn(async move { fs_tools::trash::move_to_trash(&path) });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            // The workspace is gone with its window: nobody to tell.
            let _ = this.update_in(cx, |ws, window, cx| match result {
                Ok(_) => ws.notify_user(format!("“{name}” moved to the Trash"), false, window, cx),
                Err(e) => {
                    log::warn!("delete failed: {e:#}");
                    ws.notify_user(format!("Could not delete “{name}”: {e:#}"), true, window, cx);
                }
            });
        })
        .detach();
    }

    /// The "move to the Trash?" warning.
    pub(super) fn render_delete_dialog(&self, pending: &PendingDelete, cx: &mut Context<Self>) -> impl IntoElement {
        let name = file_name(&pending.path);
        let asking = self.config.explorer.confirm_delete;
        div()
            .id("delete-backdrop")
            .absolute()
            .inset_0()
            // Modal: nothing underneath reacts while it is open.
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(theme::backdrop()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("delete-dialog")
                    .key_context(DELETE_CONTEXT)
                    .track_focus(&self.delete_focus)
                    .on_action(cx.listener(|this, _: &CancelDelete, w, cx| this.cancel_delete(w, cx)))
                    .on_action(cx.listener(|this, _: &ConfirmDelete, w, cx| this.confirm_delete(w, cx)))
                    .w(px(440.))
                    .max_w(relative(0.9))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .border_1()
                    .border_color(rgb(theme::surface1()))
                    .bg(rgb(theme::mantle()))
                    .shadow_lg()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Move “{name}” to the Trash?")),
                    )
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .bg(rgb(theme::base()))
                            .text_xs()
                            .font_family("Menlo")
                            .text_color(rgb(theme::subtext()))
                            .child(terminal::display_path(&pending.path)),
                    )
                    .when(pending.is_dir, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(rgb(theme::subtext()))
                                .child("The folder goes with everything in it."),
                        )
                    })
                    .child(
                        div()
                            .id("delete-warning-note")
                            .text_xs()
                            .text_color(rgb(theme::overlay0()))
                            .child(if asking {
                                "This warning shows every time you delete from the explorer. Turn it off here or in Settings → Explorer."
                            } else {
                                "Warning turned off: from now on files are deleted without asking. Turn it back on in Settings → Explorer."
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .when(asking, |el| {
                                el.child(text_button(
                                    "delete-dont-ask",
                                    "Don't ask again",
                                    false,
                                    true,
                                    cx.listener(|this, _: &ClickEvent, w, cx| this.disable_delete_warning(w, cx)),
                                ))
                            })
                            .child(div().flex_1())
                            .child(text_button(
                                "delete-cancel",
                                "Cancel",
                                false,
                                true,
                                cx.listener(|this, _: &ClickEvent, w, cx| this.cancel_delete(w, cx)),
                            ))
                            .child(
                                text_button(
                                    "delete-confirm",
                                    "Move to Trash",
                                    true,
                                    true,
                                    cx.listener(|this, _: &ClickEvent, w, cx| this.confirm_delete(w, cx)),
                                )
                                .bg(rgb(theme::red()))
                                .text_color(rgb(theme::crust()))
                                .hover(|s| s.bg(rgb(theme::red())).opacity(0.9)),
                            ),
                    ),
            )
    }
}
