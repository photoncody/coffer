//! Questions for the user, such as "Close Steam?".
//!
//! While the main window is open they appear inside its page, where a game
//! controller can answer them as well as the mouse and keyboard: a native
//! Windows dialog can't be worked with a controller. Without the main window
//! (the status window of a game started from Steam) they are native dialogs.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime, State};
use tokio::sync::oneshot;

pub const MAIN_WINDOW: &str = "main";

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Info,
    Warning,
}

/// A question shown in the page, sent as a `question` event.
#[derive(Debug, Clone, Serialize)]
pub struct Question {
    pub id: u64,
    pub title: String,
    pub message: String,
    pub kind: Kind,
    /// The choices, in order. The last one is the way out: Escape, B on a
    /// controller and closing the window choose it.
    pub buttons: Vec<String>,
}

/// The questions the page is showing, waiting for an answer.
#[derive(Default)]
pub struct Questions {
    next_id: AtomicU64,
    /// The page in the main window has loaded and shows questions.
    page_ready: AtomicBool,
    open: Mutex<BTreeMap<u64, (Question, oneshot::Sender<usize>)>>,
}

impl Questions {
    /// Gives up on every open question, as if each was answered with its
    /// last button. For when the main window closes.
    pub fn cancel_all(&self) {
        self.page_ready.store(false, Ordering::SeqCst);
        self.open.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// Asks the user and returns the index of the chosen button. `buttons` has
/// two or three entries; the last one is the way out.
pub async fn ask<R: Runtime>(app: &AppHandle<R>, title: &str, message: String, kind: Kind, buttons: &[&str]) -> usize {
    let cancel = buttons.len().saturating_sub(1);
    let window = app.get_webview_window(MAIN_WINDOW);
    let questions = app.try_state::<Questions>();
    if let (Some(window), Some(questions)) = (window, questions)
        && questions.page_ready.load(Ordering::SeqCst)
    {
        let question = Question {
            id: questions.next_id.fetch_add(1, Ordering::SeqCst),
            title: title.to_string(),
            message,
            kind,
            buttons: buttons.iter().map(|b| b.to_string()).collect(),
        };
        let (reply, answer) = oneshot::channel();
        questions.open.lock().unwrap_or_else(|e| e.into_inner()).insert(question.id, (question.clone(), reply));
        let _ = window.emit_to(MAIN_WINDOW, "question", question);
        // The question may come while a game runs, or after it closed.
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return answer.await.unwrap_or(cancel).min(cancel);
    }
    native(app, title, message, kind, buttons).await
}

async fn native<R: Runtime>(app: &AppHandle<R>, title: &str, message: String, kind: Kind, buttons: &[&str]) -> usize {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult};
    let cancel = buttons.len().saturating_sub(1);
    let labels: Vec<String> = buttons.iter().map(|b| b.to_string()).collect();
    let (app, title) = (app.clone(), title.to_string());
    tauri::async_runtime::spawn_blocking(move || {
        let choices = match labels.as_slice() {
            [first, second, third] => {
                MessageDialogButtons::YesNoCancelCustom(first.clone(), second.clone(), third.clone())
            }
            [first, second] => MessageDialogButtons::OkCancelCustom(first.clone(), second.clone()),
            [first] => MessageDialogButtons::OkCustom(first.clone()),
            [] => MessageDialogButtons::Ok,
            _ => unreachable!("at most three buttons"),
        };
        let mut dialog = app
            .dialog()
            .message(message)
            .title(title)
            .kind(match kind {
                Kind::Info => MessageDialogKind::Info,
                Kind::Warning => MessageDialogKind::Warning,
            })
            .buttons(choices);
        // In front of the status window of a game started from Steam.
        if let Some(window) = app.get_webview_window(crate::steamcmd::LAUNCH_WINDOW) {
            let _ = window.show();
            dialog = dialog.parent(&window);
        }
        let chosen = |label: &str| labels.iter().position(|l| l == label);
        match dialog.blocking_show_with_result() {
            MessageDialogResult::Yes | MessageDialogResult::Ok => 0,
            MessageDialogResult::No if labels.len() == 3 => 1,
            MessageDialogResult::Custom(label) => chosen(&label).unwrap_or(cancel),
            _ => cancel,
        }
    })
    .await
    .unwrap_or(cancel)
}

/// Called by the page when it is ready to show questions: returns the ones
/// already waiting (after the page reloaded, say).
#[tauri::command]
pub fn open_questions(questions: State<'_, Questions>) -> Vec<Question> {
    questions.page_ready.store(true, Ordering::SeqCst);
    questions.open.lock().unwrap_or_else(|e| e.into_inner()).values().map(|(q, _)| q.clone()).collect()
}

/// The user chose button `choice` of question `id`.
#[tauri::command]
pub fn answer_question(questions: State<'_, Questions>, id: u64, choice: usize) {
    let open = questions.open.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    if let Some((_, reply)) = open {
        let _ = reply.send(choice);
    }
}
