//! Terminal output for the backend's [`report`](crate::core::report) calls:
//! messages are printed, progress is drawn as one bar on stderr.

use crate::core::report::{ProgressInfo, Sink};
use indicatif::{ProgressBar, ProgressStyle};
use std::sync::Mutex;

#[derive(Default)]
pub struct Terminal {
    bar: Mutex<Option<ProgressBar>>,
}

impl Terminal {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<ProgressBar>> {
        self.bar.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Sink for Terminal {
    fn line(&self, text: String) {
        match &*self.lock() {
            // A hidden bar (output is not a terminal) would swallow the line.
            Some(bar) if !bar.is_hidden() => bar.println(text),
            _ => println!("{text}"),
        }
    }

    fn progress(&self, progress: Option<ProgressInfo>) {
        let mut slot = self.lock();
        match progress {
            Some(info) => {
                let bar = slot.get_or_insert_with(|| {
                    let bar = ProgressBar::new(info.total);
                    bar.set_style(
                        ProgressStyle::with_template(
                            "{msg} [{bar:30.cyan/blue}] {pos}/{len} ({eta})",
                        )
                        .unwrap_or_else(|_| ProgressStyle::default_bar())
                        .progress_chars("=> "),
                    );
                    bar
                });
                if bar.length() != Some(info.total) {
                    bar.set_length(info.total);
                }
                bar.set_message(info.label);
                bar.set_position(info.done);
            }
            None => {
                if let Some(bar) = slot.take() {
                    bar.finish_and_clear();
                }
            }
        }
    }
}
