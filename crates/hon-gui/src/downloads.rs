//! Chapters downloading in the background, one at a time, and the ones waiting their turn.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

use crate::task::Task;
use hon_core::comicinfo::ComicInfo;
use hon_core::download::{Format, chapter_path, fetch_pages, write_chapter};
use hon_core::model::{ChapterNo, ChapterRef};
use hon_core::sources::Source;
use tokio::runtime::Handle;

/// A chapter to download into its series' folder.
#[derive(Debug, Clone)]
pub struct Job {
    pub id: u64,
    pub series: i64,
    /// The series' title, which its download folder is named after.
    pub title: String,
    pub chapter: ChapterRef,
}

#[derive(Debug, Clone)]
pub enum Msg {
    /// Job `id` has this many of its pages.
    Progress(u64, usize, usize),
    Done(u64, Result<PathBuf, String>),
    /// Stops a job, or takes it off the queue.
    Cancel(u64),
    /// Queues a failed job again.
    Retry(u64),
    ClearFailed,
}

/// Where a chapter is in the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Waiting,
    /// Pages done of the total, once the total is known.
    Running(usize, usize),
    Failed,
}

/// The job downloading now.
pub struct Running {
    pub job: Job,
    pub done: usize,
    pub total: usize,
    abort: tokio::task::AbortHandle,
}

#[derive(Default)]
pub struct Queue {
    pub waiting: VecDeque<Job>,
    pub running: Option<Running>,
    pub failed: Vec<(Job, String)>,
    next: u64,
}

/// What a running download sends back.
enum Event {
    Progress(usize, usize),
    Done(Result<PathBuf, String>),
}

impl Queue {
    /// Queues a chapter, unless it's queued or downloading already. A failed try of it is
    /// dropped, since this one replaces it.
    pub fn push(&mut self, series: i64, title: &str, chapter: ChapterRef) {
        if matches!(
            self.state(series, chapter.number),
            Some((_, State::Waiting | State::Running(..)))
        ) {
            return;
        }
        self.failed
            .retain(|(j, _)| !(j.series == series && j.chapter.number == chapter.number));
        self.next += 1;
        self.waiting.push_back(Job {
            id: self.next,
            series,
            title: title.to_string(),
            chapter,
        });
    }

    /// Where chapter `n` of `series` is in the queue, and its job's id.
    pub fn state(&self, series: i64, n: ChapterNo) -> Option<(u64, State)> {
        let is = |j: &Job| j.series == series && j.chapter.number == n;
        if let Some(r) = self.running.as_ref().filter(|r| is(&r.job)) {
            return Some((r.job.id, State::Running(r.done, r.total)));
        }
        if let Some(j) = self.waiting.iter().find(|j| is(j)) {
            return Some((j.id, State::Waiting));
        }
        self.failed
            .iter()
            .find(|(j, _)| is(j))
            .map(|(j, _)| (j.id, State::Failed))
    }

    /// Chapters downloading or waiting to.
    pub fn pending(&self) -> usize {
        self.waiting.len() + usize::from(self.running.is_some())
    }

    pub fn is_empty(&self) -> bool {
        self.pending() == 0 && self.failed.is_empty()
    }

    /// Takes a job off the queue, or stops it when it's downloading. Returns whether it
    /// was the running one.
    pub fn cancel(&mut self, id: u64) -> bool {
        if self.running.as_ref().is_some_and(|r| r.job.id == id) {
            if let Some(r) = self.running.take() {
                r.abort.abort();
            }
            return true;
        }
        self.waiting.retain(|j| j.id != id);
        self.failed.retain(|(j, _)| j.id != id);
        false
    }

    pub fn retry(&mut self, id: u64) {
        if let Some(i) = self.failed.iter().position(|(j, _)| j.id == id) {
            let (job, _) = self.failed.remove(i);
            self.waiting.push_back(job);
        }
    }

    /// Records how far job `id` is. Late news from a stopped job is ignored.
    pub fn progress(&mut self, id: u64, done: usize, total: usize) {
        if let Some(r) = self.running.as_mut().filter(|r| r.job.id == id) {
            r.done = done;
            r.total = total;
        }
    }

    /// Ends job `id`, keeping it among the failed when it failed. Returns the job when it
    /// was the one running.
    pub fn finish(&mut self, id: u64, result: &Result<PathBuf, String>) -> Option<Job> {
        let running = self.running.take_if(|r| r.job.id == id)?;
        if let Err(e) = result {
            self.failed.push((running.job.clone(), e.clone()));
        }
        Some(running.job)
    }

    /// Starts the next waiting job when none is running, on `sources`' copy of its source.
    pub fn start(
        &mut self,
        rt: &Handle,
        sources: &[Arc<dyn Source>],
        dir: PathBuf,
        format: Format,
    ) -> Task<Msg> {
        if self.running.is_some() {
            return Task::none();
        }
        let Some(job) = self.waiting.pop_front() else {
            return Task::none();
        };
        let Some(source) = sources
            .iter()
            .find(|s| s.id() == job.chapter.source)
            .cloned()
        else {
            let error = format!("{} isn't installed any more", job.chapter.source.name());
            self.failed.push((job, error));
            return self.start(rt, sources, dir, format);
        };
        let id = job.id;
        let path = chapter_path(&dir, &job.title, job.chapter.number, format);
        let chapter = job.chapter.clone();
        let info = ComicInfo::of(&job.title, &chapter, source.as_ref());
        let (tx, rx) = futures::channel::mpsc::unbounded();
        let task = rt.spawn(async move {
            let progress = tx.clone();
            let result = async {
                let pages = fetch_pages(source.as_ref(), &chapter, |done, total| {
                    let _ = progress.unbounded_send(Event::Progress(done, total));
                })
                .await?;
                tokio::task::spawn_blocking(move || {
                    write_chapter(&pages, format, &path, &info).map(|()| path)
                })
                .await?
            }
            .await;
            let _ = tx.unbounded_send(Event::Done(result.map_err(|e| format!("{e:#}"))));
        });
        self.running = Some(Running {
            job,
            done: 0,
            total: 0,
            abort: task.abort_handle(),
        });
        Task::run(rx, move |event| match event {
            Event::Progress(done, total) => Msg::Progress(id, done, total),
            Event::Done(result) => Msg::Done(id, result),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hon_core::model::SourceId;

    fn chapter(n: &str) -> ChapterRef {
        ChapterRef {
            source: SourceId::new("alpha", "Alpha"),
            id: n.into(),
            number: ChapterNo::parse(n).unwrap(),
            title: None,
            published: None,
        }
    }

    fn n(s: &str) -> ChapterNo {
        ChapterNo::parse(s).unwrap()
    }

    #[test]
    fn a_chapter_is_queued_once() {
        let mut q = Queue::default();
        q.push(1, "T", chapter("1"));
        q.push(1, "T", chapter("1"));
        q.push(2, "U", chapter("1"));
        assert_eq!(q.waiting.len(), 2);
        assert_eq!(q.state(1, n("1")).map(|s| s.1), Some(State::Waiting));
        assert_eq!(q.state(1, n("2")), None);
    }

    #[test]
    fn a_chapter_whose_source_is_gone_fails_and_the_next_starts() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut q = Queue::default();
        q.push(1, "T", chapter("1"));
        let _ = q.start(rt.handle(), &[], PathBuf::from("/nowhere"), Format::Cbz);
        assert!(q.running.is_none());
        assert_eq!(q.state(1, n("1")).map(|s| s.1), Some(State::Failed));
        assert!(q.failed[0].1.contains("Alpha isn't installed"));
        // Queuing it again replaces the failure.
        q.push(1, "T", chapter("1"));
        assert_eq!(q.state(1, n("1")).map(|s| s.1), Some(State::Waiting));
        assert!(q.failed.is_empty());
        let id = q.waiting[0].id;
        q.cancel(id);
        assert!(q.is_empty());
    }
}
