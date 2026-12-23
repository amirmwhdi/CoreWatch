//! The numbers behind a [`Graph`](super::Graph): values with the time they
//! were taken, breaks where nothing was measured, and what of a long history
//! is drawn. No GTK here, so it is tested directly.

use std::collections::VecDeque;

/// One moment of a graph.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    /// When it was measured, in µs on a clock that counts suspend.
    pub t: i64,
    pub value: f32,
    /// The second line's value (upload next to download).
    pub second: f32,
    /// Nothing was measured between the point before and this one: the
    /// computer slept, or the readings failed. No line is drawn across.
    pub after_gap: bool,
}

/// A silence longer than this is a break, however long the interval.
const GAP_AT_LEAST_US: i64 = 2_500_000;

/// The longest silence that is no break when values come every `interval` µs.
fn longest_wait(interval: i64) -> i64 {
    GAP_AT_LEAST_US.max(interval.saturating_mul(3))
}

/// Whether `elapsed` µs without a value is a break when values come every
/// `interval` µs. One late or missed value is not; and going from fast to
/// slow updates is not.
pub fn is_gap(elapsed: i64, interval: i64) -> bool {
    elapsed > longest_wait(interval)
}

/// The time at the right edge of a scrolling graph. The newest value starts
/// one interval past the edge and reaches it as the next one is due. When
/// that one is late the line waits there, and only moves on, leaving empty
/// space, once the silence is a break.
pub fn right_edge(now: i64, newest: i64, interval: i64) -> i64 {
    let waited = now - newest;
    if waited <= interval {
        now - interval
    } else {
        newest + (waited - longest_wait(interval)).max(0)
    }
}

/// Drop the points that have left a graph whose left edge is at `start`,
/// but keep the last one before it: the line reaches the edge.
pub fn prune(points: &mut VecDeque<Point>, start: i64) {
    while points.get(1).is_some_and(|next| next.t <= start) {
        points.pop_front();
    }
}

/// The largest value of both lines, at least `floor`.
pub fn peak(points: &VecDeque<Point>, floor: f32) -> f32 {
    points
        .iter()
        .fold(floor, |top, p| top.max(p.value).max(p.second))
}

/// The next step of a graph's top toward `target`; `None` once it is close
/// enough to be there.
pub fn ease(shown: f32, target: f32) -> Option<f32> {
    let next = shown + (target - shown) * 0.15;
    ((target - next).abs() > target.abs() * 0.002).then_some(next)
}

/// The most often a scrolling graph is drawn, in times a second. The lines
/// move slowly: more than this is hard to see, and costs as much each time.
const MOST_DRAWN: f32 = 10.0;

/// How many pixels a line that scrolls at `speed` pixels a second moves at
/// once: whole ones, or it would limp.
pub fn scroll_step(speed: f32) -> f32 {
    (speed / MOST_DRAWN).ceil().max(1.0)
}

/// From this share of the whole processor on, there is no time for scrolling
/// graphs; below [`ROOM`] there is again.
const OVERLOAD: f32 = 0.9;
const ROOM: f32 = 0.7;

/// Whether the processor, `usage` of it busy, became `overloaded` or is no
/// longer; `None` when nothing changed.
pub fn overload(overloaded: bool, usage: f32) -> Option<bool> {
    let now = if overloaded {
        usage >= ROOM
    } else {
        usage >= OVERLOAD
    };
    (now != overloaded).then_some(now)
}

/// How much time one drawn point covers, for a graph `width` pixels wide
/// that shows `span` µs: 0 (every value drawn) unless there are more values
/// than about one per two pixels.
pub fn bucket_us(points: usize, width: f32, span: i64) -> i64 {
    if points as f32 <= width / 2.0 {
        return 0;
    }
    // Two points are drawn per bucket: its lowest and its highest value.
    let buckets = (width / 3.0).max(8.0) as i64;
    (span / buckets).max(1)
}

/// A stretch without a break, as (time, value).
pub type Line = Vec<(i64, f32)>;

/// The lowest and highest of the values that share a bucket.
struct Extremes {
    bucket: i64,
    low: (i64, f32),
    high: (i64, f32),
}

impl Extremes {
    fn add(&mut self, here: (i64, f32)) {
        if here.1 < self.low.1 {
            self.low = here;
        }
        if here.1 > self.high.1 {
            self.high = here;
        }
    }

    /// Add them to `line`, in the order they were measured.
    fn finish(self, line: &mut Line) {
        let (first, second) = if self.low.0 <= self.high.0 {
            (self.low, self.high)
        } else {
            (self.high, self.low)
        };
        line.push(first);
        if second.0 != first.0 {
            line.push(second);
        }
    }
}

/// The lines to draw, one per stretch without a break. With buckets, each
/// gives its lowest and highest value at the times they were measured, so a
/// spike shorter than a pixel still shows. Buckets are counted from time 0:
/// they stay put while the graph scrolls.
pub fn lines(points: &VecDeque<Point>, bucket: i64, value: impl Fn(&Point) -> f32) -> Vec<Line> {
    let mut done: Vec<Line> = Vec::new();
    let mut line = Line::new();
    let mut open: Option<Extremes> = None;
    for p in points {
        let here = (p.t, value(p));
        if p.after_gap && !(line.is_empty() && open.is_none()) {
            open.take().into_iter().for_each(|e| e.finish(&mut line));
            done.push(std::mem::take(&mut line));
        }
        if bucket <= 0 {
            line.push(here);
            continue;
        }
        let number = p.t.div_euclid(bucket);
        match &mut open {
            Some(e) if e.bucket == number => e.add(here),
            _ => {
                let next = Extremes {
                    bucket: number,
                    low: here,
                    high: here,
                };
                open.replace(next)
                    .into_iter()
                    .for_each(|e| e.finish(&mut line));
            }
        }
    }
    open.into_iter().for_each(|e| e.finish(&mut line));
    if !line.is_empty() {
        done.push(line);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = 1_000_000;

    fn point(t: i64, value: f32) -> Point {
        Point {
            t,
            value,
            second: 0.0,
            after_gap: false,
        }
    }

    #[test]
    fn a_wide_graph_moves_by_more_pixels_not_more_often() {
        assert_eq!(scroll_step(0.3), 1.0);
        assert_eq!(scroll_step(9.0), 1.0);
        assert_eq!(scroll_step(15.0), 2.0);
        assert_eq!(scroll_step(60.0), 6.0);
    }

    #[test]
    fn scrolling_waits_for_clear_room() {
        assert_eq!(overload(false, 0.85), None);
        assert_eq!(overload(false, 0.95), Some(true));
        assert_eq!(overload(true, 0.85), None);
        assert_eq!(overload(true, 0.4), Some(false));
    }

    #[test]
    fn a_late_value_is_no_gap_and_a_sleep_is() {
        assert!(!is_gap(S, S));
        assert!(!is_gap(2 * S, S));
        assert!(is_gap(4 * S, S));
        // From every half second to every two seconds.
        assert!(!is_gap(2 * S, S / 2));
        assert!(!is_gap(5 * S, 2 * S));
        assert!(is_gap(3600 * S, 2 * S));
    }

    #[test]
    fn the_line_waits_for_a_late_value_and_then_moves_on() {
        let edge = |now| right_edge(now, 100 * S, S);
        assert_eq!(edge(100 * S), 99 * S);
        assert_eq!(edge(101 * S), 100 * S);
        assert_eq!(edge(102 * S), 100 * S);
        assert_eq!(edge(103 * S), 100 * S);
        assert_eq!(edge(110 * S), 107 * S);
        // Never back to the left.
        let mut last = 0;
        for tenth in 1000..1200 {
            let at = edge(tenth * S / 10);
            assert!(at >= last);
            last = at;
        }
    }

    #[test]
    fn lines_break_where_nothing_was_measured() {
        let mut points: VecDeque<Point> = (0..6).map(|i| point(i * S, i as f32)).collect();
        points[3].after_gap = true;
        let lines = lines(&points, 0, |p| p.value);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], [(0, 0.0), (S, 1.0), (2 * S, 2.0)]);
        assert_eq!(lines[1].len(), 3);
    }

    #[test]
    fn a_short_spike_survives_a_long_history() {
        let mut points: VecDeque<Point> = (0..3600).map(|i| point(i * S, 0.1)).collect();
        points[1800].value = 1.0;
        let bucket = bucket_us(points.len(), 96.0, 3600 * S);
        assert!(bucket > 0);
        let lines = lines(&points, bucket, |p| p.value);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].len() <= 80, "{}", lines[0].len());
        assert!(lines[0].contains(&(1800 * S, 1.0)));
        // In the order they were measured.
        assert!(lines[0].windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn buckets_stay_put_while_the_graph_scrolls() {
        let points: VecDeque<Point> = (0..1000)
            .map(|i| point(i * S, (i * 7 % 13) as f32))
            .collect();
        let before = lines(&points, 50 * S, |p| p.value);
        let mut later = points.clone();
        prune(&mut later, 100 * S);
        later.push_back(point(1000 * S, 5.0));
        let after = lines(&later, 50 * S, |p| p.value);
        assert!(after[0].starts_with(&before[0][4..10]));
    }

    #[test]
    fn a_gap_inside_a_bucket_splits_it() {
        let mut points: VecDeque<Point> = (0..4).map(|i| point(i * S, i as f32)).collect();
        points[2].after_gap = true;
        let lines = lines(&points, 100 * S, |p| p.value);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], [(0, 0.0), (S, 1.0)]);
        assert_eq!(lines[1], [(2 * S, 2.0), (3 * S, 3.0)]);
    }

    #[test]
    fn pruning_keeps_the_point_the_line_comes_from() {
        let mut points: VecDeque<Point> = (0..10).map(|i| point(i * S, 0.0)).collect();
        prune(&mut points, 4 * S + 1);
        assert_eq!(points[0].t, 4 * S);
    }

    #[test]
    fn the_top_eases_and_arrives() {
        assert_eq!(peak(&VecDeque::new(), 3.0), 3.0);
        let mut top = 1.0;
        let mut frames = 0;
        while let Some(next) = ease(top, 100.0) {
            assert!(next > top && next < 100.0);
            top = next;
            frames += 1;
        }
        assert!((10..100).contains(&frames));
    }
}
