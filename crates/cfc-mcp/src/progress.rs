//! The progress of a run as the client of a tool call is told it.
//!
//! The core reports its progress on the thread a run works on: now and then while
//! it scans, and once per file while it builds the document. A client that asked
//! for progress (a `progressToken` in its request) is sent some of those reports as
//! `notifications/progress`: at most one per [`INTERVAL`], and none that would have
//! to wait, because a run is not to be held up by whoever watches it.

use cfc_core::Progress;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// The least time between two notifications of a run.
pub const INTERVAL: Duration = Duration::from_millis(250);

/// How many updates wait to be sent before the next ones are dropped.
const WAITING: usize = 4;

/// What a client is told about a run at one moment.
#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    /// How far the run is. It never falls from one update of a run to the next.
    pub progress: f64,
    /// What `progress` runs up to, where that is known.
    pub total: Option<f64>,
    /// The same for a person.
    pub message: String,
}

/// The reports of the core as updates for a client: one unit of progress per entry
/// the scan has visited, then, for a run with a budget of tokens, one per file
/// that has been offered a place, then one per selected file.
///
/// A run reports its scan in entries, the fitting of its files into a budget in
/// files, and its document in files. A client is told one number that only grows,
/// so each is counted on from the last report of what came before; the message
/// says what the number is made of.
#[derive(Debug, Default)]
struct Scale {
    /// The entries the scan had visited when it last reported.
    scanned: usize,
    /// The files that had been offered a place when the fitting last reported.
    offered: usize,
}

impl Scale {
    /// The update for `progress`; `None` for a kind of progress this server does
    /// not know yet.
    fn update(&mut self, progress: &Progress<'_>) -> Option<Update> {
        match progress {
            Progress::Scanning(scan) => {
                self.scanned = self.scanned.max(scan.files_scanned);
                Some(Update {
                    progress: self.scanned as f64,
                    total: None,
                    message: format!("Scanning: {} entries", self.scanned),
                })
            }
            Progress::Fitting {
                offered,
                candidates,
                taken,
            } => {
                self.offered = self.offered.max(*offered);
                Some(Update {
                    progress: (self.scanned + self.offered) as f64,
                    total: None,
                    message: format!(
                        "Fitting into the token budget: {} of {candidates} files, {taken} fit",
                        self.offered
                    ),
                })
            }
            Progress::Appended {
                file,
                appended,
                selected,
            } => Some(self.file(*appended, *selected, file.display_path)),
            Progress::PassedOver {
                display_path,
                appended,
                selected,
                ..
            } => Some(self.file(*appended, *selected, display_path)),
            _ => None,
        }
    }

    fn file(&self, appended: usize, selected: usize, display_path: &str) -> Update {
        let before = self.scanned + self.offered;
        Update {
            progress: (before + appended) as f64,
            total: Some((before + selected) as f64),
            message: format!("File {appended} of {selected}: {display_path}"),
        }
    }
}

/// The updates of a run, for the task that sends them.
pub type Updates = mpsc::Receiver<Update>;

/// The callback a run reports its progress to ([`cfc_core::Concat::on_progress`]),
/// and the updates it makes of the reports: at most one per `interval`, the first
/// report at once. An update is dropped rather than waited for when the ones
/// before it have not been taken yet.
pub fn throttled(interval: Duration) -> (impl FnMut(Progress<'_>) + Send + 'static, Updates) {
    let (sender, updates) = mpsc::channel(WAITING);
    let mut scale = Scale::default();
    let mut last_sent: Option<Instant> = None;
    let report = move |progress: Progress<'_>| {
        // Every report is looked at: the scale follows the scan.
        let Some(update) = scale.update(&progress) else {
            return;
        };
        let now = Instant::now();
        if last_sent.is_some_and(|last| now.duration_since(last) < interval) {
            return;
        }
        if sender.try_send(update).is_ok() {
            last_sent = Some(now);
        }
    };
    (report, updates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cfc_core::{CancellationToken, Concat, Header};
    use std::fs;

    /// The updates of a run over a project of `files` files, taken out of the
    /// channel as they come (it holds only so many).
    fn updates_of_a_run(files: usize, interval: Duration) -> Vec<Update> {
        let dir = tempfile::tempdir().unwrap();
        for number in 0..files {
            fs::write(dir.path().join(format!("file_{number:03}.txt")), "text\n").unwrap();
        }
        let (report, mut updates) = throttled(interval);
        let taken = std::thread::scope(|scope| {
            let taker = scope.spawn(move || {
                let mut taken = Vec::new();
                while let Some(update) = updates.blocking_recv() {
                    taken.push(update);
                }
                taken
            });
            Concat::new(dir.path())
                .header(Header::None)
                .cancel_with(CancellationToken::new())
                .on_progress(report)
                .run()
                .unwrap();
            taker.join().unwrap()
        });
        taken
    }

    #[test]
    fn a_file_is_counted_on_from_the_entries_of_the_scan() {
        let scan = |files_scanned| cfc_core::ScanProgress {
            files_scanned,
            large_files_skipped: 0,
            current_scanning_path: String::new(),
        };
        let mut scale = Scale::default();
        assert_eq!(
            scale.update(&Progress::Scanning(&scan(40))),
            Some(Update {
                progress: 40.0,
                total: None,
                message: "Scanning: 40 entries".to_string(),
            })
        );
        // A scan never counts backwards, and neither does the update.
        let update = scale.update(&Progress::Scanning(&scan(30))).unwrap();
        assert_eq!(update.progress, 40.0);

        assert_eq!(
            scale.file(1, 10, "project/a.txt"),
            Update {
                progress: 41.0,
                total: Some(50.0),
                message: "File 1 of 10: project/a.txt".to_string(),
            }
        );
        assert_eq!(scale.file(10, 10, "project/z.txt").progress, 50.0);

        // A run whose scan was too quick to report counts its files from nothing.
        let update = Scale::default().file(3, 4, "c.txt");
        assert_eq!((update.progress, update.total), (3.0, Some(4.0)));
    }

    /// Without a pause between them, every report the channel has room for is an
    /// update: the progress grows, and ends at the total.
    /// The fitting of a run with a budget lies between its scan and its files:
    /// the number goes on from the one to the other.
    #[test]
    fn the_fitting_of_a_budget_is_counted_on_from_the_scan_and_the_files_from_it() {
        let scan = cfc_core::ScanProgress {
            files_scanned: 100,
            large_files_skipped: 0,
            current_scanning_path: String::new(),
        };
        let mut scale = Scale::default();
        scale.update(&Progress::Scanning(&scan)).unwrap();
        let fitting = |offered, taken| Progress::Fitting {
            offered,
            candidates: 60,
            taken,
        };
        let update = scale.update(&fitting(20, 5)).unwrap();
        assert_eq!((update.progress, update.total), (120.0, None));
        assert_eq!(
            update.message,
            "Fitting into the token budget: 20 of 60 files, 5 fit"
        );
        let update = scale.update(&fitting(60, 9)).unwrap();
        assert_eq!(update.progress, 160.0);
        let file = scale.file(3, 9, "p/a.rs");
        assert_eq!((file.progress, file.total), (163.0, Some(169.0)));
    }

    #[test]
    fn the_updates_of_a_run_grow_up_to_its_total() {
        let updates = updates_of_a_run(40, Duration::ZERO);
        assert!(!updates.is_empty());
        let steps: Vec<f64> = updates.iter().map(|update| update.progress).collect();
        assert!(steps.windows(2).all(|pair| pair[0] < pair[1]), "{steps:?}");
        for update in &updates {
            assert!(update.total.is_none_or(|total| update.progress <= total));
        }
        let first_file = updates
            .iter()
            .find(|update| update.total.is_some())
            .unwrap();
        assert!(
            first_file.message.starts_with("File ") && first_file.message.contains(" of 40: "),
            "{}",
            first_file.message
        );
    }

    /// With a pause that is longer than the run, the first report is the only one.
    #[test]
    fn updates_are_at_least_the_interval_apart() {
        let updates = updates_of_a_run(40, Duration::from_secs(3600));
        assert_eq!(updates.len(), 1, "{updates:?}");
    }
}
