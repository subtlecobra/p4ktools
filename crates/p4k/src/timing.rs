//! Wall-clock stage timing for the slow, lazily built things (archive indexes, record tables, the zone compile).
//!
//! Nothing is printed unless `$EDITORSC_TIMING` or `$P4K_TIMING` is set; then every stage goes to stderr as
//! `timing: <title>: <stage> <ms>`, and a [`Stages`] prints its total when it is finished.  The switch is read once per process.

use std::sync::OnceLock;
use std::time::Instant;

/// Whether the timing lines are wanted (`$EDITORSC_TIMING` or `$P4K_TIMING` set to anything).
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("EDITORSC_TIMING").is_some() || std::env::var_os("P4K_TIMING").is_some()
    })
}

/// One timing line for something that took `secs` (no-op when timing is off).
pub fn note(what: &str, secs: f64) {
    if on() {
        eprintln!("timing: {} {:.1} ms", what, secs * 1000.0);
    }
}

/// Runs `f`, with a timing line when timing is on.
pub fn timed<T>(what: &str, f: impl FnOnce() -> T) -> T {
    if !on() {
        return f();
    }
    let t = Instant::now();
    let r = f();
    note(what, t.elapsed().as_secs_f64());
    r
}

/// Consecutive stages of one job: `mark("x")` closes the stage that ran since the previous mark (or since `new`).
pub struct Stages {
    title: &'static str,
    start: Instant,
    last: Instant,
    rows: Vec<(String, f64)>,
}

impl Stages {
    pub fn new(title: &'static str) -> Stages {
        let now = Instant::now();
        Stages {
            title,
            start: now,
            last: now,
            rows: vec![],
        }
    }

    /// The time since the previous mark is booked under `stage` (marks with the same name add up).
    pub fn mark(&mut self, stage: &str) {
        if !on() {
            return;
        }
        let now = Instant::now();
        let d = now.duration_since(self.last).as_secs_f64();
        self.last = now;
        match self.rows.iter_mut().find(|(s, _)| s == stage) {
            Some(r) => r.1 += d,
            None => self.rows.push((stage.to_string(), d)),
        }
    }

    /// The stages recorded so far, in first-mark order (empty when timing is off).
    pub fn rows(&self) -> &[(String, f64)] {
        &self.rows
    }

    /// Prints the table (no-op when timing is off).
    pub fn finish(self) {
        if !on() {
            return;
        }
        for (s, d) in &self.rows {
            eprintln!("timing: {}: {:<28} {:>8.1} ms", self.title, s, d * 1000.0);
        }
        eprintln!(
            "timing: {}: {:<28} {:>8.1} ms",
            self.title,
            "TOTAL",
            self.start.elapsed().as_secs_f64() * 1000.0
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_add_up_by_name_when_on() {
        // the switch is process-wide and read once: the test only checks the bookkeeping that is active in this process
        let mut s = Stages::new("t");
        s.mark("a");
        s.mark("b");
        s.mark("a");
        if on() {
            assert_eq!(
                s.rows().iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
                ["a", "b"]
            );
        } else {
            assert!(s.rows().is_empty());
        }
        assert_eq!(timed("x", || 3), 3);
    }
}
