//! The stored log: one append-only file per local day.
//!
//! The terminal log is a window: it holds the last few hundred lines, it drops
//! `info` lines behind the `v` filter, and relative ages are only useful while
//! the screen is in front of you. This file is the record: every line that
//! reaches the in-memory log is appended here verbatim, with an absolute local
//! timestamp, whatever the display is showing.
//!
//! Naming follows the system's local day, so a session that runs past midnight
//! starts tomorrow's file without a restart. `time` is already part of the
//! build (ratatui's calendar widget), so this costs no new dependency.
//!
//! # Local time
//!
//! `time` leaves the soundness call for `local-offset` to the application: it
//! is only sound while no other thread mutates the process environment. This
//! program never calls `setenv` after startup, and neither does any dependency
//! at runtime, so the condition holds. If the offset cannot be determined (a
//! container without `/etc/localtime`), the timestamp falls back to UTC rather
//! than losing the line.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use time::OffsetDateTime;

use crate::app::Level;

/// Extension of one day's file.
pub const EXTENSION: &str = "log";

#[derive(Debug)]
pub struct LogFile {
    dir: PathBuf,
    /// Local day of the open file, `YYYY-MM-DD`.
    day: String,
    path: PathBuf,
    file: File,
}

impl LogFile {
    /// Open (or create) today's file in `dir`.
    ///
    /// The directory is created here, so a permissions problem is reported at
    /// startup instead of on the first shock.
    pub fn open(dir: &Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let now = local_now();
        let day = day_of(now);
        let path = dir.join(format!("{day}.{EXTENSION}"));
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self {
            dir: dir.to_owned(),
            day,
            path,
            file,
        })
    }

    /// The file currently being written.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Append one line, switching files when the local day has rolled over.
    pub fn write(&mut self, level: Level, text: &str) -> Result<(), String> {
        self.write_at(local_now(), level, text)
    }

    /// `write` with the clock supplied, so a day boundary is testable.
    fn write_at(&mut self, now: OffsetDateTime, level: Level, text: &str) -> Result<(), String> {
        let day = day_of(now);
        if day != self.day {
            self.rotate_to(&day)?;
        }
        let line = format!("{} {:<5} {}\n", stamp(now), level.label(), text);
        self.file
            .write_all(line.as_bytes())
            .map_err(|err| format!("{}: {err}", self.path.display()))
    }

    fn rotate_to(&mut self, day: &str) -> Result<(), String> {
        let path = self.dir.join(format!("{day}.{EXTENSION}"));
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|err| format!("{}: {err}", path.display()))?;
        self.file = file;
        self.path = path;
        self.day = day.to_owned();
        Ok(())
    }
}

/// The system's local time, or UTC when the offset cannot be determined.
fn local_now() -> OffsetDateTime {
    OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc())
}

/// `YYYY-MM-DD`, the file's name.
pub fn day_of(now: OffsetDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02}",
        now.year(),
        u8::from(now.month()),
        now.day()
    )
}

/// `YYYY-MM-DD HH:MM:SS`, the line's prefix.
pub fn stamp(now: OffsetDateTime) -> String {
    format!(
        "{} {:02}:{:02}:{:02}",
        day_of(now),
        now.hour(),
        now.minute(),
        now.second()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use time::UtcOffset;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("shocky-log-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    /// One hour ahead of UTC, `seconds` after the epoch.
    fn fixed(seconds: i64) -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(seconds)
            .expect("the epoch is a valid timestamp")
            .to_offset(UtcOffset::from_hms(1, 0, 0).expect("a whole-hour offset is valid"))
    }

    #[test]
    fn a_line_carries_the_local_date_and_a_padded_level() {
        assert_eq!(day_of(fixed(0)), "1970-01-01");
        assert_eq!(stamp(fixed(0)), "1970-01-01 01:00:00");
        // The offset is part of the timestamp, so a day boundary is the local
        // one, not UTC's.
        assert_eq!(
            day_of(fixed(0).to_offset(UtcOffset::from_hms(-1, 0, 0).unwrap())),
            "1969-12-31"
        );
    }

    #[test]
    fn every_line_is_appended_in_order() {
        let dir = temp_dir("append");
        let mut file = LogFile::open(&dir).expect("could not open the log file");
        let path = file.path().to_owned();

        file.write(Level::Info, "first").unwrap();
        file.write(Level::Warn, "second").unwrap();

        let text = fs::read_to_string(&path).expect("could not read the log file");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(lines[0].ends_with(" info  first"), "{:?}", lines[0]);
        assert!(lines[1].ends_with(" warn  second"), "{:?}", lines[1]);
        // The stamp is a fixed nineteen cells, so the level sits in a column
        // whatever the date is. Its own formatting is covered above.
        let (stamp, rest) = lines[0].split_at(19);
        assert_eq!(stamp.len(), 19, "{stamp:?}");
        assert_eq!(rest, " info  first", "{:?}", lines[0]);

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_new_day_starts_a_new_file_and_keeps_the_old_one() {
        let dir = temp_dir("rotate");
        let mut file = LogFile::open(&dir).expect("could not open the log file");

        file.write_at(fixed(0), Level::Info, "before midnight")
            .unwrap();
        let first = file.path().to_owned();
        file.write_at(fixed(86_400), Level::Info, "after midnight")
            .unwrap();
        let second = file.path().to_owned();

        assert_ne!(first, second);
        assert!(first.ends_with("1970-01-01.log"), "{first:?}");
        assert!(second.ends_with("1970-01-02.log"), "{second:?}");
        assert!(
            fs::read_to_string(&first)
                .unwrap()
                .contains("before midnight")
        );
        assert!(
            fs::read_to_string(&second)
                .unwrap()
                .contains("after midnight")
        );

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_directory_that_cannot_be_created_is_an_error_not_a_panic() {
        let path = temp_dir("blocked");
        // A regular file where the log directory should be.
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "not a directory").unwrap();

        let err = LogFile::open(&path).expect_err("a file is not a directory");
        assert!(err.kind() != std::io::ErrorKind::NotFound, "{err}");

        fs::remove_file(&path).unwrap();
    }
}
