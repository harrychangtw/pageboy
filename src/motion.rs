//! Describes movement in words and numbers, for models that only see stills or
//! nothing at all.
//!
//! The page is measured, not looked at: a script records where every element is
//! on each drawn frame, and this module works out what moved, how far, for how
//! long and along what curve. Pictures are only needed for canvas and video.

use crate::snapshot::cut;
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Debug, Deserialize)]
pub struct Recording {
    /// When each frame was drawn, in milliseconds from the start.
    pub frames: Vec<f64>,
    pub tracks: Vec<Track>,
    pub unwatched: usize,
    pub declared: Vec<Declared>,
    /// Clock time at which the recording began, to line pictures up with it.
    pub epoch: f64,
    pub width: f64,
    pub height: f64,
    pub reduced: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub index: usize,
    pub parent: Option<usize>,
    pub name: String,
    pub text: String,
    pub is_new: bool,
    /// Time, x, y, width, height and opacity, noted whenever one of them changed.
    pub points: Vec<[f64; 6]>,
}

/// An animation the page declared through CSS or the animation API.
#[derive(Debug, Deserialize)]
pub struct Declared {
    pub target: String,
    pub kind: String,
    pub name: String,
    pub properties: Vec<String>,
    pub duration: f64,
    pub endless: bool,
    pub easing: String,
}

const X: usize = 1;
const Y: usize = 2;
const W: usize = 3;
const H: usize = 4;
const OPACITY: usize = 5;

/// One element's movement, worked out from its track.
#[derive(Debug)]
struct Motion {
    what: String,
    start: f64,
    end: f64,
    /// For sorting: how much of the window was involved.
    weight: f64,
    note: String,
}

impl Recording {
    /// The time span in which anything moved, for choosing pictures.
    pub fn span(&self) -> Option<(f64, f64)> {
        let motions = self.motions();
        let start = motions.iter().map(|m| m.start).min_by(f64::total_cmp)?;
        let end = motions.iter().map(|m| m.end).max_by(f64::total_cmp)?;
        Some((start, end))
    }

    pub fn moved(&self) -> bool {
        !self.motions().is_empty()
    }

    /// Tracks that say something their parent's track doesn't already say. When
    /// a drawer slides in, its links move with it, and only the drawer counts.
    fn own_tracks(&self) -> Vec<&Track> {
        let by_index: HashMap<_, _> = self.tracks.iter().map(|t| (t.index, t)).collect();
        self.tracks
            .iter()
            .filter(|t| {
                let Some(parent) = t.parent.and_then(|p| by_index.get(&p)) else { return true };
                !t.carried_by(parent)
            })
            .collect()
    }

    fn motions(&self) -> Vec<Motion> {
        let window = self.width * self.height;
        let mut motions: Vec<_> =
            self.own_tracks().iter().filter_map(|t| t.describe(window, &self.frames, &self.declared)).collect();
        motions.sort_by(|a, b| b.weight.total_cmp(&a.weight));
        motions
    }

    pub fn report(&self) -> String {
        let mut out = String::new();
        let mut motions = self.motions();
        let total = motions.len();
        motions.truncate(8);
        motions.sort_by(|a, b| a.start.total_cmp(&b.start));

        // Identical siblings, such as a list easing in, are told once.
        let mut grouped: Vec<(Motion, usize, f64)> = vec![];
        for m in motions {
            let kind = |m: &Motion| m.what.split(' ').next().map(str::to_owned);
            match grouped.iter_mut().find(|(g, ..)| kind(g) == kind(&m) && g.note == m.note) {
                Some((_, count, last)) => (*count, *last) = (*count + 1, m.start),
                None => grouped.push((m, 1, 0.0)),
            }
        }
        for (n, (m, count, last)) in grouped.iter().enumerate() {
            let times = if *count > 1 {
                format!(" (and {} more like it, the last starting at {last:.0} ms)", count - 1)
            } else {
                String::new()
            };
            out.push_str(&format!("{}. {}{times}: {}, {:.0} to {:.0} ms.\n", n + 1, m.what, m.note, m.start, m.end));
        }
        if total > 8 {
            out.push_str(&format!("{} smaller movements are left out.\n", total - 8));
        }
        for d in &self.declared {
            let paint_only = !d.properties.is_empty()
                && !d.properties.iter().any(|p| {
                    [
                        "transform",
                        "opacity",
                        "width",
                        "height",
                        "left",
                        "top",
                        "right",
                        "bottom",
                        "translate",
                        "scale",
                        "rotate",
                    ]
                    .contains(&p.as_str())
                });
            let turns = d.properties.iter().any(|p| p == "rotate" || p == "transform")
                && !grouped.iter().any(|(m, ..)| m.what.starts_with(&d.target));
            if paint_only || turns {
                let forever = if d.endless { ", repeating forever" } else { "" };
                out.push_str(&format!(
                    "{} animates {} over {:.0} ms ({}{forever}).\n",
                    d.target,
                    d.properties.join(" and "),
                    d.duration,
                    d.easing
                ));
            }
        }
        if let Some(smoothness) = self.smoothness() {
            out.push_str(&smoothness);
        }
        if self.reduced {
            out.push_str("This browser asks pages for reduced motion, so the page may be animating less than usual.\n");
        }
        if self.unwatched > 0 {
            out.push_str("The page is very large, so some elements were not watched.\n");
        }
        out
    }

    /// Frame timing over the stretch where things moved.
    fn smoothness(&self) -> Option<String> {
        let (start, end) = self.span()?;
        let gaps: Vec<f64> =
            self.frames.windows(2).filter(|w| w[1] >= start && w[0] <= end).map(|w| w[1] - w[0]).collect();
        if gaps.len() < 3 {
            return None;
        }
        // The usual gap comes from the whole recording, as a short animation may be all stutter.
        let mut all: Vec<f64> = self.frames.windows(2).map(|w| w[1] - w[0]).collect();
        all.sort_by(f64::total_cmp);
        let usual = all[all.len() / 2].max(1.0);
        let worst = gaps.iter().copied().fold(0.0, f64::max);
        let dropped: f64 = gaps.iter().map(|g| (g / usual).round() - 1.0).filter(|d| *d > 0.0).sum();
        Some(if dropped >= 1.0 {
            format!(
                "Smoothness: {dropped:.0} of {:.0} frames dropped while moving, and the longest freeze was {worst:.0} ms (a frame is usually {usual:.0} ms).\n",
                gaps.len() as f64 + dropped
            )
        } else {
            format!("Smoothness: no frames dropped (one every {usual:.0} ms).\n")
        })
    }
}

impl Track {
    /// The state at a time: the last change at or before it.
    fn at(&self, t: f64) -> &[f64; 6] {
        let next = self.points.partition_point(|p| p[0] <= t);
        &self.points[next.saturating_sub(1)]
    }

    fn carried_by(&self, parent: &Track) -> bool {
        if parent.is_new && self.is_new && self.points.len() < 2 {
            return true;
        }
        let origin = |t: &Track| t.points.iter().find(|p| p[OPACITY] > 0.0).copied();
        let (Some(a), Some(b)) = (origin(self), origin(parent)) else { return true };
        self.points.iter().all(|p| {
            let q = parent.at(p[0]);
            if p[OPACITY] == 0.0 {
                return q[OPACITY] == 0.0;
            }
            let moves_alike = (p[X] - a[X] - (q[X] - b[X])).abs() < 1.5 && (p[Y] - a[Y] - (q[Y] - b[Y])).abs() < 1.5;
            let resizes_alike = (p[W] - a[W]).abs() < 1.5 && (p[H] - a[H]).abs() < 1.5;
            // Inside something that's being scaled, everything shifts and scales too.
            let scaled = (q[W] - b[W]).abs() > 1.5
                && (p[W] / a[W].max(1.0) - q[W] / b[W].max(1.0)).abs() < 0.05
                && (p[H] / a[H].max(1.0) - q[H] / b[H].max(1.0)).abs() < 0.05;
            ((moves_alike && resizes_alike) || scaled) && p[OPACITY] == a[OPACITY]
        })
    }

    fn describe(&self, window: f64, frames: &[f64], declared: &[Declared]) -> Option<Motion> {
        let what = if self.name == "html" {
            "the page itself (scrolling)".to_owned()
        } else if self.text.is_empty() {
            self.name.clone()
        } else {
            format!("{} \"{}\"", self.name, cut(&self.text, 30))
        };
        let shown = |p: &[f64; 6]| p[OPACITY] > 0.0;
        let area = |p: &[f64; 6]| (p[W] * p[H]).min(window) / window;
        let biggest = self.points.iter().map(area).fold(0.0, f64::max);

        let seen: Vec<_> = self.points.iter().copied().filter(shown).collect();
        let (first, last) = (seen.first()?, seen.last()?);
        let started_hidden = !shown(&self.points[0]) || self.is_new;
        let ends_hidden = !shown(self.points.last()?);

        let mut parts = vec![];
        let (dx, dy) = (last[X] - first[X], last[Y] - first[Y]);
        let (dw, dh) = (last[W] - first[W], last[H] - first[H]);
        let mut main = None;
        // Growing from the centre shifts the corner, which isn't movement.
        let centred = |d: f64, size: f64| (d + size / 2.0).abs() < 2.0 && size.abs() > 1.5;
        let moves_x = dx.abs() > 1.5 && !centred(dx, dw);
        let moves_y = dy.abs() > 1.5 && !centred(dy, dh);
        if moves_x || moves_y {
            let mut ways = vec![];
            if moves_x {
                ways.push(format!("{} {:.0} px", if dx > 0.0 { "right" } else { "left" }, dx.abs()));
            }
            if moves_y {
                ways.push(format!("{} {:.0} px", if dy > 0.0 { "down" } else { "up" }, dy.abs()));
            }
            parts.push(format!("moves {}", ways.join(" and ")));
            main = Some(if dx.abs() >= dy.abs() { X } else { Y });
        }
        if dw.abs() > 1.5 || dh.abs() > 1.5 {
            let grows = if dw + dh > 0.0 { "grows" } else { "shrinks" };
            parts.push(format!("{grows} from {:.0}×{:.0} to {:.0}×{:.0} px", first[W], first[H], last[W], last[H]));
            main = main.or(Some(if dw.abs() >= dh.abs() { W } else { H }));
        }
        if (last[OPACITY] - first[OPACITY]).abs() > 0.05 {
            let fades = if last[OPACITY] > first[OPACITY] { "fades in" } else { "fades out" };
            let from = if started_hidden { 0.0 } else { first[OPACITY] };
            let to = if ends_hidden { 0.0 } else { last[OPACITY] };
            parts.push(format!("{fades} from {:.0}% to {:.0}%", from * 100.0, to * 100.0));
            main = main.or(Some(OPACITY));
        }

        // Back where it began, yet it moved in between: a shake, a pulse, a bounce.
        let mut turns = 0;
        if main.is_none() && seen.len() > 3 {
            let reach = |i: usize| {
                let values = seen.iter().map(|p| p[i]);
                values.clone().fold(f64::MIN, f64::max) - values.fold(f64::MAX, f64::min)
            };
            let widest = [X, Y, W, H].into_iter().max_by(|&a, &b| reach(a).total_cmp(&reach(b)))?;
            let (i, unit) = if reach(widest) > 1.5 { (widest, "px") } else { (OPACITY, "opacity") };
            if reach(i) > if i == OPACITY { 0.1 } else { 1.5 } {
                turns = reversals(&seen, i);
                let way = match i {
                    X => "sideways",
                    Y => "up and down",
                    OPACITY => "in and out",
                    _ => "in size",
                };
                let amount =
                    if unit == "px" { format!("{:.0} px", reach(i)) } else { format!("{:.0}%", reach(i) * 100.0) };
                parts.push(if turns > 1 {
                    format!("goes back and forth {way} by {amount}, turning {turns} times")
                } else {
                    format!("moves {way} by {amount} and comes back")
                });
                main = Some(i);
            }
        }

        let changes: Vec<_> = self.points.windows(2).collect();
        let start = if self.is_new && self.points.len() == 1 {
            self.points[0][0]
        } else {
            changes.first()?[0][0].max(changes[0][1][0] - 17.0)
        };
        let end = self.points.last()?[0];
        match main {
            None if started_hidden && !ends_hidden => parts.push("appears at once, with no transition".into()),
            None if ends_hidden && !started_hidden => parts.push("disappears at once, with no transition".into()),
            None => return None,
            Some(i) => {
                if turns == 0 {
                    parts.push(curve(&seen, i, frames));
                }
                if ends_hidden {
                    parts.push("then is hidden".into());
                }
            }
        }
        if let Some(d) = declared.iter().find(|d| self.name.starts_with(&d.target) && d.duration > 0.0) {
            let source = match d.kind.as_str() {
                "CSSTransition" => format!("CSS transition on {}", d.name),
                "CSSAnimation" => format!("CSS animation \"{}\"", d.name),
                _ => "script animation".to_owned(),
            };
            let forever = if d.endless { ", repeating forever" } else { "" };
            parts.push(format!("declared as {source}, {:.0} ms, {}{forever}", d.duration, d.easing));
        }
        Some(Motion { what, start, end, weight: biggest, note: parts.join(", ") })
    }
}

fn reversals(points: &[[f64; 6]], i: usize) -> usize {
    let steps = points.windows(2).map(|w| w[1][i] - w[0][i]).filter(|d| d.abs() > 0.01);
    let mut last = 0.0;
    let mut turns = 0;
    for d in steps {
        if last * d < 0.0 {
            turns += 1;
        }
        last = d;
    }
    turns
}

/// Names the curve one value follows from its first state to its last.
fn curve(points: &[[f64; 6]], i: usize, frames: &[f64]) -> String {
    let (from, to) = (points[0][i], points[points.len() - 1][i]);
    let progress: Vec<(f64, f64)> = points.iter().map(|p| (p[0], (p[i] - from) / (to - from))).collect();
    // Movement begins at the last moment it was still at rest.
    let begin = progress.iter().rev().find(|p| p.1.abs() < 0.002).map_or(progress[0].0, |p| p.0);
    let begin = frames
        .iter()
        .copied()
        .filter(|f| *f < progress.iter().find(|p| p.1.abs() >= 0.002).map_or(0.0, |p| p.0))
        .fold(begin, f64::max);
    let finish = progress.iter().find(|p| p.1 >= 0.998).map_or(progress[progress.len() - 1].0, |p| p.0);
    let drawn = frames.iter().filter(|f| **f > begin && **f <= finish).count();
    if drawn <= 1 || progress.len() < 3 {
        return "in a single jump, with no easing".into();
    }
    let at = |share: f64| {
        let t = begin + (finish - begin) * share;
        let next = progress.iter().position(|p| p.0 >= t).unwrap_or(progress.len() - 1);
        if next == 0 {
            return progress[0].1;
        }
        let (a, b) = (progress[next - 1], progress[next]);
        a.1 + (b.1 - a.1) * ((t - a.0) / (b.0 - a.0).max(0.001)).clamp(0.0, 1.0)
    };
    let (early, middle, late) = (at(0.25), at(0.5), at(0.75));
    let peak = progress.iter().map(|p| p.1).fold(0.0, f64::max);
    let mut name = match () {
        _ if (early - 0.25).abs() < 0.06 && (middle - 0.5).abs() < 0.06 && (late - 0.75).abs() < 0.06 => {
            "at an even speed (linear)"
        }
        _ if early < 0.21 && late > 0.79 => "slow at both ends (ease-in-out)",
        _ if middle >= 0.5 => "fast then slowing (ease-out)",
        _ => "slow then speeding up (ease-in)",
    }
    .to_owned();
    if peak > 1.03 {
        // The way it settles is what one notices, not how it set off.
        let bounce = if reversals(points, i) > 1 { ", wobbling before it settles" } else { "" };
        name = format!("springy, overshooting by {:.0}%{bounce}", (peak - 1.0) * 100.0);
    }
    let biggest = progress.windows(2).map(|w| (w[1].1 - w[0].1).abs()).fold(0.0, f64::max);
    if biggest > 0.5 {
        name.push_str(&format!(", with {:.0}% of it in one jump", biggest * 100.0));
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(ms: f64) -> Vec<f64> {
        (0..).map(|n| n as f64 * 16.7).take_while(|t| *t <= ms).collect()
    }

    /// A track whose x follows `f` from 0 to 1 over 300 ms, after 100 ms of rest.
    fn slide(f: impl Fn(f64) -> f64) -> Recording {
        let frames = frames(800.0);
        let points = frames
            .iter()
            .map(|&t| [t, -280.0 + 280.0 * f(((t - 100.0) / 300.0).clamp(0.0, 1.0)), 0.0, 280.0, 600.0, 1.0])
            .collect::<Vec<_>>();
        let mut points = points;
        points.dedup_by(|b, a| a[1..] == b[1..]);
        Recording {
            frames,
            tracks: vec![Track {
                index: 0,
                parent: None,
                name: "nav#drawer".into(),
                text: "Home".into(),
                is_new: false,
                points,
            }],
            unwatched: 0,
            declared: vec![],
            epoch: 0.0,
            width: 1000.0,
            height: 700.0,
            reduced: false,
        }
    }

    #[test]
    #[allow(clippy::type_complexity)]
    fn curves_are_named() {
        let cases: [(fn(f64) -> f64, &str); 5] = [
            (|t| t, "linear"),
            (|t| 1.0 - (1.0 - t).powi(3), "ease-out"),
            (|t| t.powi(3), "ease-in)"),
            (|t| if t < 0.5 { 4.0 * t.powi(3) } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 }, "ease-in-out"),
            (|t| 1.0 + 2.70158 * (t - 1.0).powi(3) + 1.70158 * (t - 1.0).powi(2), "overshooting by 10%"),
        ];
        for (f, expected) in cases {
            let report = slide(f).report();
            assert!(report.contains(expected), "{expected}: {report}");
            assert!(report.contains("moves right 280 px"), "{report}");
        }
    }

    #[test]
    fn jumps_are_called_jumps() {
        let report = slide(|t| if t < 0.5 { 0.0 } else { 1.0 }).report();
        assert!(report.contains("single jump"), "{report}");
    }

    #[test]
    fn children_carried_along_are_not_repeated() {
        let mut recording = slide(|t| t);
        let mut child = recording.tracks[0].clone();
        (child.index, child.parent, child.name) = (1, Some(0), "a.link".into());
        child.points.iter_mut().for_each(|p| (p[X], p[W], p[H]) = (p[X] + 20.0, 100.0, 20.0));
        recording.tracks.push(child);
        assert!(!recording.report().contains("a.link"), "{}", recording.report());
    }

    #[test]
    fn dropped_frames_are_counted() {
        let mut recording = slide(|t| t);
        recording.frames.retain(|t| !(180.0..240.0).contains(t));
        let report = recording.report();
        assert!(report.contains("frames dropped while moving"), "{report}");
        assert!(slide(|t| t).report().contains("no frames dropped"));
    }

    #[test]
    fn a_shake_ends_where_it_began() {
        let report = slide(|t| if t == 0.0 || t == 1.0 { 0.0 } else { (t * 25.0).sin() / 20.0 }).report();
        assert!(report.contains("back and forth sideways"), "{report}");
    }

    #[test]
    fn stillness_reports_nothing() {
        let recording = slide(|_| 0.0);
        assert!(!recording.moved());
        assert_eq!(recording.report(), "");
    }
}
