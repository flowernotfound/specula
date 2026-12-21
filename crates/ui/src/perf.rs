use std::fmt;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::{App, Window};
use launch::perf_env::LAUNCH_NS_ENV;

const PERF_LOG_TARGET: &str = "perf";
pub const REPORT_INTERVAL: Duration = Duration::from_secs(1);
const MEMORY_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Debug, PartialEq, Eq)]
pub struct InvalidLaunchNs {
    value: String,
}

impl fmt::Display for InvalidLaunchNs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "environment variable {LAUNCH_NS_ENV} has the value \"{}\", which is not an integer number of nanoseconds\nhint: set it to an integer of 0 or more or unset it",
            self.value
        )
    }
}

impl std::error::Error for InvalidLaunchNs {}

/// Returns `Ok(None)` when unset, and `Err` for a value that cannot be read as `u64`.
pub fn parse_launch_ns(value: Option<&str>) -> Result<Option<u64>, InvalidLaunchNs> {
    let Some(value) = value else {
        return Ok(None);
    };
    value.parse::<u64>().map(Some).map_err(|_| InvalidLaunchNs {
        value: value.to_owned(),
    })
}

fn elapsed_since_launch(now_ns: u128, launch_ns: u64) -> Duration {
    let elapsed_ns = now_ns.saturating_sub(u128::from(launch_ns));
    Duration::from_nanos(u64::try_from(elapsed_ns).unwrap_or(u64::MAX))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameStats {
    pub frames: usize,
    pub window: Duration,
    pub p50: Duration,
    pub p95: Duration,
    pub max: Duration,
}

/// Returns the value at `percent` using the nearest-rank method; `sorted` is ascending and
/// non-empty.
fn nearest_rank(sorted: &[Duration], percent: usize) -> Duration {
    let rank = (sorted.len() * percent).div_ceil(100).max(1);
    sorted[rank - 1]
}

struct FrameWindow {
    started: Instant,
    frames: usize,
    intervals: Vec<Duration>,
    last_render: Option<Instant>,
}

impl FrameWindow {
    fn new(started: Instant) -> FrameWindow {
        FrameWindow {
            started,
            frames: 0,
            intervals: Vec::new(),
            last_render: None,
        }
    }

    fn record(&mut self, now: Instant) {
        self.frames += 1;
        if let Some(last) = self.last_render {
            self.intervals.push(now.saturating_duration_since(last));
        }
        self.last_render = Some(now);
    }

    /// After a window in which nothing was drawn, the next frame's interval is not counted.
    fn take(&mut self, now: Instant) -> FrameStats {
        let frames = self.frames;
        let window = now.saturating_duration_since(self.started);
        self.started = now;
        let mut intervals = std::mem::take(&mut self.intervals);
        self.frames = 0;
        if frames == 0 {
            self.last_render = None;
        }
        intervals.sort_unstable();
        if intervals.is_empty() {
            return FrameStats {
                frames,
                window,
                p50: Duration::ZERO,
                p95: Duration::ZERO,
                max: Duration::ZERO,
            };
        }
        FrameStats {
            frames,
            window,
            p50: nearest_rank(&intervals, 50),
            p95: nearest_rank(&intervals, 95),
            max: intervals[intervals.len() - 1],
        }
    }
}

impl FrameStats {
    /// Returns 0 when the window length is 0.
    pub fn fps(&self) -> f64 {
        let seconds = self.window.as_secs_f64();
        if seconds == 0.0 {
            return 0.0;
        }
        self.frames as f64 / seconds
    }
}

fn millis(duration: Duration) -> String {
    format!("{:.2}", duration.as_secs_f64() * 1000.0)
}

pub fn format_frames(stats: &FrameStats, refresh_interval: Option<Duration>) -> String {
    let refresh = refresh_interval.map_or_else(|| "unknown".to_owned(), millis);
    format!(
        "perf frames count={} window_ms={} fps={:.1} p50_ms={} p95_ms={} max_ms={} refresh_ms={refresh}",
        stats.frames,
        millis(stats.window),
        stats.fps(),
        millis(stats.p50),
        millis(stats.p95),
        millis(stats.max),
    )
}

fn format_startup(elapsed: Duration, from_launch: bool) -> String {
    let origin = if from_launch { "launch" } else { "main" };
    format!("perf startup ms={} origin={origin}", millis(elapsed))
}

fn format_input(elapsed: Duration) -> String {
    format!("perf input ms={}", millis(elapsed))
}

pub fn format_highlight(elapsed: Duration, bytes: usize) -> String {
    format!("perf highlight ms={} bytes={bytes}", millis(elapsed))
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MemoryTotal {
    pub resident_bytes: u64,
    pub scrollback_rows: usize,
    pub terminals: usize,
}

impl MemoryTotal {
    pub fn add(&mut self, usage: &ghostty_vt::MemoryUsage) {
        self.resident_bytes += usage.resident_bytes;
        self.scrollback_rows += usage.scrollback_rows;
        self.terminals += 1;
    }
}

pub fn format_memory(total: &MemoryTotal) -> String {
    format!(
        "perf memory resident_bytes={} scrollback_rows={} terminals={}",
        total.resident_bytes, total.scrollback_rows, total.terminals
    )
}

pub struct Tick {
    pub frames: FrameStats,
    pub memory_due: bool,
}

pub struct Perf {
    frames: FrameWindow,
    started: Instant,
    launch_ns: Option<u64>,
    startup_pending: bool,
    key_pressed_at: Option<Instant>,
    last_memory: Option<Instant>,
    memory_interval: Duration,
}

impl Perf {
    pub fn new(started: Instant, launch_ns: Option<u64>) -> Perf {
        Perf {
            frames: FrameWindow::new(started),
            started,
            launch_ns,
            startup_pending: true,
            key_pressed_at: None,
            last_memory: None,
            memory_interval: MEMORY_INTERVAL,
        }
    }

    pub fn record_frame(&mut self, now: Instant) {
        self.frames.record(now);
    }

    /// Returns true only on the first call.
    pub fn take_startup_pending(&mut self) -> bool {
        std::mem::take(&mut self.startup_pending)
    }

    pub fn startup_line(&self, now: Instant) -> String {
        match self.launch_ns {
            Some(launch_ns) => {
                let now_ns = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |since| since.as_nanos());
                format_startup(elapsed_since_launch(now_ns, launch_ns), true)
            }
            None => format_startup(now.saturating_duration_since(self.started), false),
        }
    }

    /// Returns false when the result of the previous key has not been reported yet.
    pub fn key_down(&mut self, now: Instant) -> bool {
        if self.key_pressed_at.is_some() {
            return false;
        }
        self.key_pressed_at = Some(now);
        true
    }

    pub fn input_line(&mut self, now: Instant) -> Option<String> {
        let pressed = self.key_pressed_at.take()?;
        Some(format_input(now.saturating_duration_since(pressed)))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn is_waiting_for_frame(&self) -> bool {
        self.key_pressed_at.is_some()
    }

    pub fn tick(&mut self, now: Instant) -> Tick {
        let memory_due = self
            .last_memory
            .is_none_or(|last| now.saturating_duration_since(last) >= self.memory_interval);
        if memory_due {
            self.last_memory = Some(now);
        }
        Tick {
            frames: self.frames.take(now),
            memory_due,
        }
    }
}

pub fn emit(line: &str) {
    log::info!(target: PERF_LOG_TARGET, "{line}");
}

/// Lets `info` logs of `perf` through regardless of the `RUST_LOG` level.
pub fn allow_perf_logs(builder: &mut env_logger::Builder) {
    builder.filter_module(PERF_LOG_TARGET, log::LevelFilter::Info);
}

/// Calls `callback` at the start of the next frame after drawing.
/// The callbacks of `on_next_frame` run before the frame is drawn.
pub fn after_next_draw(window: &Window, callback: impl FnOnce(&mut Window, &mut App) + 'static) {
    window.on_next_frame(move |window, _| window.on_next_frame(callback));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    fn stats_for_intervals(intervals_ms: &[u64]) -> FrameStats {
        let mut now = Instant::now();
        let mut window = FrameWindow::new(now);
        window.record(now);
        for interval in intervals_ms {
            now += ms(*interval);
            window.record(now);
        }
        window.take(now)
    }

    // Summary: From a list of intervals, computes the frame count, 50%, 95%, and maximum using the
    // nearest-rank method.
    #[test]
    fn stats_use_nearest_rank() {
        // Arrange: List twenty intervals from 1 to 20 ms in descending order.
        let intervals: Vec<u64> = (1..=20).rev().collect();

        // Act: Record 21 frames and aggregate them.
        let stats = stats_for_intervals(&intervals);

        // Assert: The 50% value is 10 ms, the 95% value is 19 ms, and the maximum is 20 ms.
        assert_eq!(
            stats,
            FrameStats {
                frames: 21,
                window: ms(210),
                p50: ms(10),
                p95: ms(19),
                max: ms(20),
            }
        );
    }

    // Summary: With only one interval, every value equals that interval.
    #[test]
    fn single_interval_is_every_percentile() {
        // Act & Assert: Aggregating two frames with a 7 ms interval gives 7 ms for 50%, 95%, and
        // the maximum.
        assert_eq!(
            stats_for_intervals(&[7]),
            FrameStats {
                frames: 2,
                window: ms(7),
                p50: ms(7),
                p95: ms(7),
                max: ms(7),
            }
        );
    }

    // Summary: A window in which nothing was drawn has a frame count of 0 and intervals of 0.
    #[test]
    fn empty_window_is_zero() {
        // Act & Assert: Aggregating with nothing recorded gives 0 for everything.
        let start = Instant::now();
        assert_eq!(
            FrameWindow::new(start).take(start),
            FrameStats {
                frames: 0,
                window: Duration::ZERO,
                p50: Duration::ZERO,
                p95: Duration::ZERO,
                max: Duration::ZERO,
            }
        );
    }

    // Summary: An interval that spans windows is counted when the previous window had frames, and
    // not counted otherwise.
    #[test]
    fn idle_window_resets_interval_origin() {
        // Arrange: Aggregate a window in which only one frame was drawn.
        let start = Instant::now();
        let mut window = FrameWindow::new(start);
        window.record(start);
        window.take(start + ms(1_000));

        // Act: Draw 10 ms later in the next window and aggregate.
        window.record(start + ms(10));
        let continued = window.take(start + ms(2_000));

        // Assert: The 10 ms across the window boundary is counted as an interval.
        assert_eq!((continued.frames, continued.max), (1, ms(10)));

        // Act: Insert a window in which nothing is drawn, then draw afterward and aggregate.
        window.take(start + ms(3_000));
        window.record(start + ms(5_000));
        let after_idle = window.take(start + ms(6_000));

        // Assert: The time while drawing was stopped is not counted as an interval.
        assert_eq!((after_idle.frames, after_idle.max), (1, Duration::ZERO));
    }

    // Summary: The memory record is computed only after the interval has passed since the last one.
    #[test]
    fn memory_is_due_after_interval() {
        // Arrange: Create a Perf with a 10 second memory interval and finish the first tick.
        let start = Instant::now();
        let mut perf = Perf::new(start, None);
        perf.memory_interval = Duration::from_secs(10);
        assert!(perf.tick(start + Duration::from_secs(1)).memory_due);

        // Act & Assert: It is not computed 9 seconds after the last one, is computed at 10 seconds,
        // and is not computed again right after.
        assert!(!perf.tick(start + Duration::from_secs(10)).memory_due);
        assert!(perf.tick(start + Duration::from_secs(11)).memory_due);
        assert!(!perf.tick(start + Duration::from_secs(12)).memory_due);
    }

    // Summary: The first tick computes memory without waiting for the interval.
    #[test]
    fn first_tick_reports_memory() {
        // Arrange: Create a Perf with the default interval.
        let start = Instant::now();
        let mut perf = Perf::new(start, None);

        // Act & Assert: It is computed at the first tick, one second after startup.
        assert!(perf.tick(start + Duration::from_secs(1)).memory_due);
    }

    // Summary: The default memory interval is 60 seconds.
    #[test]
    fn default_memory_interval_is_sixty_seconds() {
        // Arrange: Create a Perf with the default interval and finish the first tick.
        let start = Instant::now();
        let mut perf = Perf::new(start, None);
        assert!(perf.tick(start).memory_due);

        // Act & Assert: It is not computed 59 seconds after the last one, and is computed at 60
        // seconds.
        assert!(!perf.tick(start + Duration::from_secs(59)).memory_due);
        assert!(perf.tick(start + Duration::from_secs(60)).memory_due);
    }

    // Summary: The window length is measured from the take time, and fps is divided by that length.
    #[test]
    fn window_length_and_fps_use_actual_elapsed_time() {
        // Arrange: Open a window and draw two frames.
        let start = Instant::now();
        let mut window = FrameWindow::new(start);
        window.record(start + ms(100));
        window.record(start + ms(600));

        // Act: Aggregate at 1250 ms, just past one second, then aggregate again one second later.
        let first = window.take(start + ms(1_250));
        let second = window.take(start + ms(2_250));

        // Assert: The first window is 1250 ms at 1.6 fps, and the next is 1000 ms measured from the
        // time of the previous aggregation.
        assert_eq!((first.frames, first.window), (2, ms(1_250)));
        assert!((first.fps() - 1.6).abs() < 1e-9, "{}", first.fps());
        assert_eq!((second.frames, second.window), (0, ms(1_000)));
        assert_eq!(second.fps(), 0.0);
    }

    // Summary: The first window of Perf is measured from the startup time.
    #[test]
    fn first_window_starts_at_launch() {
        // Arrange: Create a Perf and draw one frame.
        let start = Instant::now();
        let mut perf = Perf::new(start, None);
        perf.record_frame(start + ms(10));

        // Act: Tick at 1100 ms.
        let tick = perf.tick(start + ms(1_100));

        // Assert: The window is 1100 ms.
        assert_eq!(tick.frames.window, ms(1_100));
    }

    // Summary: The wait for the startup record is true only the first time.
    #[test]
    fn startup_is_pending_only_once() {
        // Arrange: Create a Perf.
        let mut perf = Perf::new(Instant::now(), None);

        // Act & Assert: The first call returns true, and later calls return false.
        assert!(perf.take_startup_pending());
        assert!(!perf.take_startup_pending());
        assert!(!perf.take_startup_pending());
    }

    // Summary: Startup time is measured from the origin in the environment variable when present,
    // and from the start of main otherwise.
    #[test]
    fn startup_origin_prefers_launch_time() {
        // Arrange: Create a Perf without an origin and a Perf whose origin is the epoch.
        let start = Instant::now();
        let from_main = Perf::new(start, None);
        let from_launch = Perf::new(start, Some(0));

        // Act: Build the line for 250 ms later.
        let main_line = from_main.startup_line(start + ms(250));
        let launch_line = from_launch.startup_line(start + ms(250));

        // Assert: The line from main shows 250 ms, and the line from the launch time shows
        // origin=launch.
        assert_eq!(main_line, "perf startup ms=250.00 origin=main");
        assert!(launch_line.ends_with("origin=launch"), "{launch_line}");
    }

    // Summary: The elapsed time is 0 even when the launch time is later than now.
    #[test]
    fn elapsed_since_launch_saturates() {
        // Act & Assert: It is 0 when the origin is in the future, and the difference when it is in
        // the past.
        assert_eq!(elapsed_since_launch(1_000, 2_000), Duration::ZERO);
        assert_eq!(elapsed_since_launch(3_000_000, 1_000_000), ms(2));
    }

    // Summary: The launch time environment variable accepts only integers.
    #[test]
    fn launch_ns_parsing() {
        // Act & Assert: Unset gives None, an integer gives that value, and a non-integer value
        // gives an error.
        assert_eq!(parse_launch_ns(None), Ok(None));
        assert_eq!(parse_launch_ns(Some("123")), Ok(Some(123)));
        let error = parse_launch_ns(Some("1.5")).unwrap_err();
        assert_eq!(
            error.to_string(),
            "environment variable SPECULA_LAUNCH_NS has the value \"1.5\", which is not an integer number of nanoseconds\nhint: set it to an integer of 0 or more or unset it"
        );
    }

    // Summary: A key wait holds only one entry until its result is reported.
    #[test]
    fn key_wait_is_reported_once() {
        // Arrange: Create a Perf and press a key.
        let start = Instant::now();
        let mut perf = Perf::new(start, None);
        assert!(perf.key_down(start));

        // Act & Assert: A second press while waiting does not start a new wait, and input_line
        // returns a line once and then None.
        assert!(!perf.key_down(start + ms(1)));
        assert_eq!(
            perf.input_line(start + ms(16)).as_deref(),
            Some("perf input ms=16.00")
        );
        assert_eq!(perf.input_line(start + ms(17)), None);
    }

    fn passes_filter(logger: &env_logger::Logger, target: &str, level: log::Level) -> bool {
        logger.matches(
            &log::Record::builder()
                .target(target)
                .level(level)
                .args(format_args!(""))
                .build(),
        )
    }

    // Summary: Perf logs pass at info even when the default level is warn, while other info logs do
    // not.
    #[test]
    fn perf_info_passes_default_warn_filter() {
        // Arrange: Add a setting that lets perf logs through to a Builder whose level is warn.
        let mut builder = env_logger::Builder::new();
        builder.parse_filters("warn");
        allow_perf_logs(&mut builder);

        // Act: Build the logger.
        let logger = builder.build();

        // Assert: The info log of perf passes, and the info log of another target does not.
        assert!(passes_filter(&logger, PERF_LOG_TARGET, log::Level::Info));
        assert!(!passes_filter(&logger, "app", log::Level::Info));
        assert!(passes_filter(&logger, "app", log::Level::Warn));
    }

    // Summary: A log line has a key=value form that scripts can aggregate.
    #[test]
    fn log_lines_are_key_value() {
        // Act & Assert: The frames and memory lines have the specified form.
        let stats = FrameStats {
            frames: 60,
            window: ms(1_250),
            p50: ms(16),
            p95: Duration::from_micros(16_700),
            max: ms(20),
        };
        assert_eq!(
            format_frames(&stats, Some(Duration::from_micros(8_333))),
            "perf frames count=60 window_ms=1250.00 fps=48.0 p50_ms=16.00 p95_ms=16.70 max_ms=20.00 refresh_ms=8.33"
        );
        assert_eq!(
            format_frames(&stats, None),
            "perf frames count=60 window_ms=1250.00 fps=48.0 p50_ms=16.00 p95_ms=16.70 max_ms=20.00 refresh_ms=unknown"
        );
        let usage = ghostty_vt::MemoryUsage {
            resident_bytes: 1234,
            scrollback_rows: 56,
        };
        let mut total = MemoryTotal::default();
        total.add(&usage);
        assert_eq!(
            format_memory(&total),
            "perf memory resident_bytes=1234 scrollback_rows=56 terminals=1"
        );
    }

    // Summary: Memory is the total and count over all the added terminals.
    #[test]
    fn memory_total_sums_every_terminal() {
        // Arrange: Prepare three terminals with different usage.
        let usages =
            [(1_000, 10), (2_000, 20), (4_000, 40)].map(|(resident_bytes, scrollback_rows)| {
                ghostty_vt::MemoryUsage {
                    resident_bytes,
                    scrollback_rows,
                }
            });

        // Act: Add them in order.
        let mut total = MemoryTotal::default();
        for usage in &usages {
            total.add(usage);
        }

        // Assert: The byte and row counts are totals, and the terminal count is 3.
        assert_eq!(
            total,
            MemoryTotal {
                resident_bytes: 7_000,
                scrollback_rows: 70,
                terminals: 3,
            }
        );
    }
}
