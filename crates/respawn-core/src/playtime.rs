use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::model::GameId;

const DAY_I: i64 = 86_400;

/// One play session, unix seconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub game: GameId,
    pub start: u64,
    pub end: u64,
}

#[derive(Clone, Debug, Default)]
pub struct PlayStats {
    sessions: Vec<Session>,
    total: HashMap<GameId, u64>,
    last: HashMap<GameId, u64>,
    utc_offset_secs: i64,
}

impl PlayStats {
    pub fn from_sessions(sessions: &[Session]) -> Self {
        let mut s = PlayStats {
            sessions: sessions.to_vec(),
            ..Default::default()
        };
        for x in sessions {
            *s.total.entry(x.game.clone()).or_default() += x.end.saturating_sub(x.start);
            let l = s.last.entry(x.game.clone()).or_default();
            *l = (*l).max(x.end);
        }
        s
    }

    /// Time zone offset used to cut days; 0 (UTC) by default.
    pub fn with_utc_offset(mut self, secs: i64) -> Self {
        self.utc_offset_secs = secs;
        self
    }

    /// Day number (`(unix + offset) / 86400`) for a unix time.
    pub fn local_day(&self, unix: u64) -> i64 {
        (unix as i64 + self.utc_offset_secs).div_euclid(DAY_I)
    }

    pub fn total(&self, id: &GameId) -> u64 {
        self.total.get(id).copied().unwrap_or(0)
    }

    pub fn last_played(&self, id: &GameId) -> Option<u64> {
        self.last.get(id).copied()
    }

    /// Seconds played per day for the last `days` days, oldest first, ending on
    /// `today_local_day` (see [`PlayStats::local_day`]). Sessions crossing midnight are split.
    pub fn daily(&self, id: &GameId, today_local_day: i64, days: usize) -> Vec<u64> {
        let mut out = vec![0u64; days];
        if days == 0 {
            return out;
        }
        let first_day = today_local_day - days as i64 + 1;
        let off = self.utc_offset_secs;
        for s in self
            .sessions
            .iter()
            .filter(|s| &s.game == id && s.end > s.start)
        {
            let (a, b) = (s.start as i64 + off, s.end as i64 + off);
            let mut day = a.div_euclid(DAY_I);
            while day * DAY_I < b {
                let (lo, hi) = (day * DAY_I, (day + 1) * DAY_I);
                if day >= first_day && day <= today_local_day {
                    out[(day - first_day) as usize] += (b.min(hi) - a.max(lo)) as u64;
                }
                day += 1;
            }
        }
        out
    }
}

/// "128h 40m", "42m", "<1m".
pub fn format_duration(secs: u64) -> String {
    let (h, m) = (secs / 3600, secs % 3600 / 60);
    match (h, m) {
        (0, 0) => "<1m".into(),
        (0, m) => format!("{m}m"),
        (h, m) => format!("{h}h {m}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400;

    fn id(s: &str) -> GameId {
        GameId(s.into())
    }
    fn sess(g: &str, start: u64, end: u64) -> Session {
        Session {
            game: id(g),
            start,
            end,
        }
    }

    #[test]
    fn totals_and_last() {
        let st =
            PlayStats::from_sessions(&[sess("a", 0, 100), sess("a", 500, 700), sess("b", 10, 20)]);
        assert_eq!(st.total(&id("a")), 300);
        assert_eq!(st.last_played(&id("a")), Some(700));
        assert_eq!(st.total(&id("zzz")), 0);
        assert_eq!(st.last_played(&id("zzz")), None);
    }

    #[test]
    fn daily_splits_midnight_and_clips() {
        // Day 10 is [864000, 950400). Session spans 23:00 day 9 .. 01:00 day 10 + one on day 10.
        let s = [
            sess("a", 10 * DAY - 3600, 10 * DAY + 3600),
            sess("a", 10 * DAY + 7200, 10 * DAY + 7260),
            sess("a", 0, 60),
        ];
        let st = PlayStats::from_sessions(&s);
        let d = st.daily(&id("a"), 10, 3);
        assert_eq!(d, [0, 3600, 3600 + 60]);
        assert_eq!(st.daily(&id("a"), 10, 0), Vec::<u64>::new());
    }

    #[test]
    fn daily_respects_offset() {
        // UTC+7: unix 17:00 UTC day 10 is 00:00 local day 11.
        let st = PlayStats::from_sessions(&[sess("a", 10 * DAY + 17 * 3600, 10 * DAY + 18 * 3600)])
            .with_utc_offset(7 * 3600);
        assert_eq!(st.local_day(10 * DAY + 17 * 3600), 11);
        assert_eq!(st.daily(&id("a"), 11, 2), [0, 3600]);
    }

    #[test]
    fn durations() {
        assert_eq!(format_duration(128 * 3600 + 40 * 60 + 5), "128h 40m");
        assert_eq!(format_duration(42 * 60), "42m");
        assert_eq!(format_duration(59), "<1m");
        assert_eq!(format_duration(3600), "1h 0m");
    }
}
