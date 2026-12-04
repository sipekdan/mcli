//! Progress and log reporting for long-running launcher work.
//!
//! The backend was written for a terminal (`println!` plus progress bars).
//! In the GUI every background job installs its own [`Sink`] as a tokio
//! task-local, so messages and progress land in that job's log instead of
//! stdout, without threading a reporter through every function. Outside a
//! job (unit tests, early startup) messages fall back to stdout.

use std::sync::Arc;

pub trait Sink: Send + Sync {
    fn line(&self, text: String);
    /// `None` clears the progress bar.
    fn progress(&self, progress: Option<ProgressInfo>);
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProgressInfo {
    pub label: String,
    pub done: u64,
    pub total: u64,
}

tokio::task_local! {
    static SINK: Arc<dyn Sink>;
}

/// Run `fut` with `sink` receiving everything it reports.
pub async fn scope<F: std::future::Future>(sink: Arc<dyn Sink>, fut: F) -> F::Output {
    SINK.scope(sink, fut).await
}

/// The sink of the current job, for handing to a blocking thread.
pub fn current() -> Option<Arc<dyn Sink>> {
    SINK.try_with(Arc::clone).ok()
}

pub fn line(text: String) {
    let mut text = Some(text);
    if SINK
        .try_with(|sink| sink.line(text.take().unwrap_or_default()))
        .is_err()
    {
        println!("{}", text.unwrap_or_default());
    }
}

/// A counter shown as a progress bar while it is alive.
pub struct Progress {
    sink: Option<Arc<dyn Sink>>,
    label: String,
    done: u64,
    total: u64,
}

impl Progress {
    pub fn new(label: impl Into<String>, total: u64) -> Self {
        let progress = Self {
            sink: current(),
            label: label.into(),
            done: 0,
            total,
        };
        progress.publish();
        progress
    }

    pub fn inc(&mut self, n: u64) {
        self.done += n;
        self.publish();
    }

    fn publish(&self) {
        if let Some(sink) = &self.sink {
            sink.progress(Some(ProgressInfo {
                label: self.label.clone(),
                done: self.done,
                total: self.total,
            }));
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        if let Some(sink) = &self.sink {
            sink.progress(None);
        }
    }
}

/// `println!` for launcher code: goes to the current job's log.
macro_rules! say {
    ($($arg:tt)*) => {
        $crate::core::report::line(format!($($arg)*))
    };
}
pub(crate) use say;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Collect {
        lines: Mutex<Vec<String>>,
        progress: Mutex<Vec<Option<ProgressInfo>>>,
    }

    impl Sink for Collect {
        fn line(&self, text: String) {
            self.lines.lock().unwrap().push(text);
        }
        fn progress(&self, progress: Option<ProgressInfo>) {
            self.progress.lock().unwrap().push(progress);
        }
    }

    #[tokio::test]
    async fn routes_lines_and_progress_to_the_scoped_sink() {
        let sink = Arc::new(Collect::default());
        scope(sink.clone(), async {
            say!("hello {}", 1);
            let mut p = Progress::new("files", 2);
            p.inc(1);
            p.inc(1);
        })
        .await;
        assert_eq!(*sink.lines.lock().unwrap(), ["hello 1"]);
        let progress = sink.progress.lock().unwrap();
        assert_eq!(progress.len(), 4); // 0/2, 1/2, 2/2, cleared
        assert_eq!(progress[2].as_ref().unwrap().done, 2);
        assert!(progress[3].is_none());
    }

    #[test]
    fn falls_back_to_stdout_outside_a_job() {
        say!("no sink here");
        let _ = Progress::new("x", 1); // must not panic
    }
}
