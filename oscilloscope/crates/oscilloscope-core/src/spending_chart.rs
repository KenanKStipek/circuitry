//! Which part of the run the Signal's chart shows, and where its
//! cursor is (`design/tui-design.md` §2.2).

/// The time a column can stand for when the chart is zoomed, in
/// seconds, with its name in the title.
pub const ZOOM_STEPS: [(f64, &str); 10] = [
    (0.05, "50 ms"),
    (0.1, "100 ms"),
    (0.2, "200 ms"),
    (0.5, "500 ms"),
    (1.0, "1 s"),
    (2.0, "2 s"),
    (5.0, "5 s"),
    (10.0, "10 s"),
    (30.0, "30 s"),
    (60.0, "1 min"),
];

/// The run as the chart last drew it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ChartSize {
    pub length_s: f64,
    pub width: usize,
    pub ended: bool,
}

/// The columns on the chart, counted from the run's start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    pub column_s: f64,
    pub first: usize,
    pub width: usize,
}

impl Window {
    pub fn whole(length_s: f64, width: usize) -> Self {
        Window {
            column_s: length_s / width.max(1) as f64,
            first: 0,
            width,
        }
    }

    pub fn start_s(&self) -> f64 {
        self.first as f64 * self.column_s
    }

    pub fn end_s(&self) -> f64 {
        (self.first + self.width) as f64 * self.column_s
    }

    /// Where `at_s` is on the chart, in columns from its left end. Below
    /// zero or past the width when it isn't on it.
    pub fn x(&self, at_s: f64) -> f64 {
        at_s / self.column_s.max(1e-9) - self.first as f64
    }
}

/// What `+`, `-`, `←` and `→` chose.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ChartView {
    /// An index into [`ZOOM_STEPS`], or `None` for the whole run.
    zoom: Option<usize>,
    /// The time the cursor is on, or `None` for now.
    cursor_s: Option<f64>,
    /// The first column of a zoomed chart with a cursor, which stands
    /// still while the run goes on.
    first: Option<usize>,
}

impl ChartView {
    fn shorter_than_run(step: usize, size: ChartSize) -> bool {
        ZOOM_STEPS[step].0 * (size.width as f64) < size.length_s
    }

    /// The step the chart is drawn at.
    pub fn zoom_step(&self, size: ChartSize) -> Option<usize> {
        self.zoom.filter(|&step| Self::shorter_than_run(step, size))
    }

    /// The run's last column. On the whole run it is the chart's, which
    /// a division by the column's length can round past.
    fn last_column(&self, window: Window, size: ChartSize) -> usize {
        let columns = match self.zoom_step(size) {
            None => size.width,
            Some(_) => (size.length_s / window.column_s).ceil() as usize,
        };
        columns.saturating_sub(1)
    }

    fn column_of(at_s: f64, window: Window) -> usize {
        (at_s / window.column_s.max(1e-9)) as usize
    }

    pub fn window(&self, size: ChartSize) -> Window {
        let whole = Window::whole(size.length_s, size.width);
        let Some(step) = self.zoom_step(size) else {
            return whole;
        };
        let mut window = Window {
            column_s: ZOOM_STEPS[step].0,
            ..whole
        };
        let latest = (self.last_column(window, size) + 1).saturating_sub(size.width);
        window.first = match self.cursor_s {
            None => latest,
            Some(at_s) => {
                let column = Self::column_of(at_s, window);
                let first = self.first.unwrap_or(column.saturating_sub(size.width / 2));
                let nearest = (column + 1).saturating_sub(size.width);
                first.clamp(nearest, column).min(latest)
            }
        };
        window
    }

    /// Whether the chart shows the run's last column. The end of its
    /// window can be just below the run's, so columns are compared.
    pub fn reaches_the_end(&self, size: ChartSize) -> bool {
        let window = self.window(size);
        window.first + window.width > self.last_column(window, size)
    }

    /// The cursor's column on the chart, and the time of its middle.
    pub fn cursor(&self, size: ChartSize) -> Option<(usize, f64)> {
        let window = self.window(size);
        let last = self.last_column(window, size);
        let column = Self::column_of(self.cursor_s?, window).min(last);
        let middle_s = (column as f64 + 0.5) * window.column_s;
        Some((column.checked_sub(window.first)?, middle_s))
    }

    /// Puts the cursor in the middle, as far as the run reaches, and
    /// the chart stands still from there.
    fn zoom_to(&mut self, step: Option<usize>, size: ChartSize) {
        if step == self.zoom {
            return;
        }
        self.zoom = step;
        self.first = None;
        self.first = self.cursor_s.map(|_| self.window(size).first);
    }

    pub fn zoom_in(&mut self, size: ChartSize) {
        let finer = match self.zoom_step(size) {
            Some(step) => Some(step.saturating_sub(1)),
            None => (0..ZOOM_STEPS.len())
                .rev()
                .find(|&step| Self::shorter_than_run(step, size)),
        };
        self.zoom_to(finer, size);
    }

    pub fn zoom_out(&mut self, size: ChartSize) {
        let coarser = self.zoom_step(size).map(|step| step + 1);
        let coarser =
            coarser.filter(|&step| step < ZOOM_STEPS.len() && Self::shorter_than_run(step, size));
        self.zoom_to(coarser, size);
    }

    /// Moves the cursor by columns. Now is the last column while the run
    /// goes on, and past it once the run has ended.
    pub fn move_cursor(&mut self, by: isize, size: ChartSize) {
        if size.width == 0 || size.length_s <= 0.0 {
            return;
        }
        let window = self.window(size);
        let now = self.last_column(window, size) + usize::from(size.ended);
        let from = self.cursor(size).map_or(now, |(x, _)| window.first + x);
        let to = from.saturating_add_signed(by);
        self.first = Some(window.first);
        if to >= now {
            self.back_to_now();
        } else {
            self.cursor_s = Some((to as f64 + 0.5) * window.column_s);
            self.first = Some(self.window(size).first);
        }
    }

    pub fn to_start(&mut self) {
        self.cursor_s = Some(0.0);
        self.first = Some(0);
    }

    pub fn back_to_now(&mut self) {
        self.cursor_s = None;
        self.first = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(length_s: f64, ended: bool) -> ChartSize {
        ChartSize {
            length_s,
            width: 100,
            ended,
        }
    }

    #[test]
    fn plus_starts_at_the_coarsest_step_shorter_than_the_run_and_minus_goes_back() {
        let run = size(250.0, false);
        let mut view = ChartView::default();
        let name = |view: &ChartView| view.zoom_step(run).map(|step| ZOOM_STEPS[step].1);
        assert_eq!(name(&view), None);
        let finer = ["2 s", "1 s", "500 ms", "200 ms", "100 ms", "50 ms", "50 ms"];
        for step in finer {
            view.zoom_in(run);
            assert_eq!(name(&view), Some(step));
        }
        for step in ["100 ms", "200 ms", "500 ms", "1 s", "2 s"] {
            view.zoom_out(run);
            assert_eq!(name(&view), Some(step));
        }
        view.zoom_out(run);
        assert_eq!(name(&view), None);
        // The coarsest step of all goes back to the whole run too.
        let long = size(90_000.0, false);
        view.zoom_in(long);
        assert_eq!(view.zoom_step(long), Some(9));
        view.zoom_out(long);
        assert_eq!(view.zoom_step(long), None);
        // No step is shorter than a run of four seconds.
        view.zoom_in(size(4.0, false));
        assert_eq!(view, ChartView::default());
    }

    #[test]
    fn a_zoomed_chart_ends_now_and_stands_still_under_a_cursor() {
        let mut view = ChartView::default();
        view.zoom_in(size(250.0, false));
        assert_eq!(view.window(size(250.0, false)).first, 25);
        assert_eq!(view.window(size(260.0, false)).first, 30);
        view.move_cursor(-1, size(260.0, false));
        assert_eq!(view.cursor(size(260.0, false)), Some((98, 257.0)));
        assert_eq!(view.window(size(300.0, false)).first, 30);
        // Past its left end the chart moves with the cursor.
        for _ in 0..100 {
            view.move_cursor(-1, size(300.0, false));
        }
        assert_eq!(view.window(size(300.0, false)).first, 28);
        assert_eq!(view.cursor(size(300.0, false)), Some((0, 57.0)));
        view.back_to_now();
        assert_eq!(view.window(size(300.0, false)).first, 50);
    }

    #[test]
    fn after_a_zoom_the_chart_stands_still_under_the_cursor() {
        let mut view = ChartView::default();
        view.move_cursor(-1, size(1000.0, false));
        assert_eq!(view.cursor(size(1000.0, false)), Some((98, 985.0)));
        for (zoom, first) in [
            (ChartView::zoom_in as fn(&mut ChartView, ChartSize), 100),
            (ChartView::zoom_in, 400),
            (ChartView::zoom_out, 100),
        ] {
            zoom(&mut view, size(1000.0, false));
            assert_eq!(view.window(size(1000.0, false)).first, first);
            // The run goes on, and leaves room for the middle.
            assert_eq!(view.window(size(1900.0, false)).first, first);
        }
    }

    #[test]
    fn the_cursor_stops_at_the_runs_start_and_past_its_end_is_now() {
        let run = size(50.0, false);
        let mut view = ChartView::default();
        view.to_start();
        assert_eq!(view.cursor(run), Some((0, 0.25)));
        view.move_cursor(-1, run);
        assert_eq!(view.cursor(run), Some((0, 0.25)));
        view.move_cursor(1, run);
        assert_eq!(view.cursor(run), Some((1, 0.75)));
        view.back_to_now();
        view.move_cursor(1, run);
        assert_eq!(view.cursor(run), None);
        // The last column is now's own while the run goes on.
        view.move_cursor(-1, run);
        assert_eq!(view.cursor(run).map(|(x, _)| x), Some(98));
        view.move_cursor(1, run);
        assert_eq!(view.cursor(run), None);
        let ended = size(50.0, true);
        view.move_cursor(-1, ended);
        assert_eq!(view.cursor(ended).map(|(x, _)| x), Some(99));
        view.move_cursor(1, ended);
        assert_eq!(view.cursor(ended), None);
    }

    #[test]
    fn the_cursor_stays_on_the_chart_where_the_division_rounds_up() {
        let run = ChartSize {
            length_s: 49.0,
            width: 44,
            ended: true,
        };
        assert!(run.length_s / Window::whole(run.length_s, run.width).column_s > 44.0);
        let mut view = ChartView::default();
        view.move_cursor(-1, run);
        assert_eq!(view.cursor(run).map(|(x, _)| x), Some(43));
        view.move_cursor(1, run);
        assert_eq!(view.cursor(run), None);
    }

    #[test]
    fn zooming_keeps_the_cursor_on_its_time_in_the_middle() {
        let run = size(1000.0, true);
        let mut view = ChartView::default();
        view.to_start();
        for _ in 0..40 {
            view.move_cursor(1, run);
        }
        assert_eq!(view.cursor(run), Some((40, 405.0)));
        view.zoom_in(run);
        assert_eq!(view.cursor(run), Some((50, 407.5)));
    }
}
