//! What one sees of the questions that wait while the window is behind others: how many there are, on
//! the app's icon, and a sign when a new one comes.

use std::collections::HashSet;

use studio_core::questions::Questions;
use tauri::{AppHandle, Manager, UserAttentionType, WebviewWindow};

/// The questions that were there before.
#[derive(Default)]
pub struct Attention {
    seen: HashSet<String>,
}

impl Attention {
    /// Whether one of them wasn't there before. Each one is new once.
    fn is_new(&mut self, questions: &Questions) -> bool {
        let ids = questions.questions.iter().map(|line| line.id.clone());
        let ids: HashSet<String> = ids.collect();
        let is_new = !ids.is_subset(&self.seen);
        self.seen = ids;
        is_new
    }

    /// Nothing depends on what a desktop can't do here.
    pub fn show(&mut self, app: &AppHandle, questions: &Questions) {
        let is_new = self.is_new(questions);
        let Some(window) = app.get_webview_window("main") else {
            return;
        };
        let waiting = questions.questions.len() + questions.answered.len();
        count(&window, waiting);
        if is_new && !window.is_focused().unwrap_or(true) {
            // The icon jumps once on macOS, and the taskbar's button is marked elsewhere.
            let _ = window.request_user_attention(Some(UserAttentionType::Informational));
        }
    }
}

#[cfg(not(windows))]
fn count(window: &WebviewWindow, waiting: usize) {
    let waiting = i64::try_from(waiting).ok().filter(|waiting| *waiting > 0);
    let _ = window.set_badge_count(waiting);
}

/// The taskbar has no numbers, only a small picture: a dot.
#[cfg(windows)]
fn count(window: &WebviewWindow, waiting: usize) {
    const SIDE: u32 = 16;
    let dot = || {
        let pixels = (0..SIDE * SIDE).flat_map(|at| {
            let from_middle = |at: u32| f64::from(at) + 0.5 - f64::from(SIDE) / 2.0;
            let (x, y) = (from_middle(at % SIDE), from_middle(at / SIDE));
            match x.hypot(y) <= 6.0 {
                true => [0xcb, 0xa6, 0xf7, 0xff],
                false => [0; 4],
            }
        });
        tauri::image::Image::new_owned(pixels.collect(), SIDE, SIDE)
    };
    let _ = window.set_overlay_icon((waiting > 0).then(dot));
}

#[cfg(test)]
mod tests {
    use studio_core::questions::QuestionLine;

    use super::*;

    fn questions(ids: &[&str]) -> Questions {
        let line = |id: &&str| QuestionLine {
            id: id.to_string(),
            run: None,
            run_name: String::new(),
            document: String::new(),
            step: String::new(),
            title: String::new(),
            asked_at: String::new(),
            by_model: false,
            countdown: None,
            paused: None,
        };
        Questions {
            questions: ids.iter().map(line).collect(),
            answered: Vec::new(),
            trouble: None,
        }
    }

    #[test]
    fn each_question_asks_for_attention_once() {
        let mut attention = Attention::default();
        assert!(!attention.is_new(&questions(&[])));
        assert!(attention.is_new(&questions(&["a/1"])));
        assert!(!attention.is_new(&questions(&["a/1"])));
        assert!(attention.is_new(&questions(&["a/1", "b/1"])));
        assert!(!attention.is_new(&questions(&["b/1"])));
    }
}
