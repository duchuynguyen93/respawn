//! When to ask HoYoLAB for what, and when to bother the user. Pure: every function takes the
//! time (and the jitter) as an argument, so nothing here reads a clock or a random source and
//! the tests need no fake one.
//!
//! Rules (plan M4): notes every 15 minutes per game with a jitter of +-60 s, at once when the
//! page opens, 60 s after the game exited; a rate-limit or "notes off" answer pauses a game for
//! an hour; other errors retry after 5 min, doubling up to 30 min. The check-in is due after
//! 00:05 UTC+8 plus a fixed jitter of 0-30 min per game and day.

use super::notes::Note;

pub const NOTE_EVERY_SECS: u64 = 15 * 60;
pub const NOTE_JITTER_SECS: i64 = 60;
pub const BLOCKED_SECS: u64 = 60 * 60;
pub const ERROR_RETRY_SECS: u64 = 5 * 60;
pub const ERROR_RETRY_MAX_SECS: u64 = 30 * 60;
pub const AFTER_EXIT_SECS: u64 = 60;
/// HoYoverse servers reset the check-in at 00:00 UTC+8.
pub const SERVER_UTC_OFFSET: i64 = 8 * 3600;
pub const CHECKIN_AFTER_RESET_SECS: u64 = 5 * 60;
pub const CHECKIN_JITTER_MAX_SECS: u64 = 30 * 60;
pub const CHECKIN_RETRY_SECS: u64 = 30 * 60;
pub const CHECKIN_RETRY_MAX_SECS: u64 = 2 * 3600;
/// Local hour of the "daily tasks are not done" reminder.
pub const REMINDER_HOUR: i64 = 20;

/// When the next note request of one game is due.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotePlan {
    next_at: u64,
    /// Rate limit, notes switched off, bad cookie: nothing is asked before this unless forced.
    blocked_until: u64,
    failures: u32,
}

impl NotePlan {
    /// Due at once.
    pub fn new(now: u64) -> NotePlan {
        NotePlan {
            next_at: now,
            blocked_until: 0,
            failures: 0,
        }
    }

    pub fn next_at(&self) -> u64 {
        self.next_at.max(self.blocked_until)
    }

    pub fn blocked_until(&self) -> Option<u64> {
        (self.blocked_until > 0).then_some(self.blocked_until)
    }

    pub fn due(&self, now: u64) -> bool {
        now >= self.next_at()
    }

    /// A note arrived. `jitter` is in `-NOTE_JITTER_SECS..=NOTE_JITTER_SECS`.
    pub fn after_ok(&mut self, now: u64, jitter: i64) {
        let jitter = jitter.clamp(-NOTE_JITTER_SECS, NOTE_JITTER_SECS);
        self.failures = 0;
        self.blocked_until = 0;
        self.next_at = (now + NOTE_EVERY_SECS).saturating_add_signed(jitter);
    }

    /// 10101 / -500004 (too often), 10102 / 10104 (notes off or not allowed), bad cookie.
    pub fn after_blocked(&mut self, now: u64) {
        self.blocked_until = now + BLOCKED_SECS;
        self.next_at = self.blocked_until;
    }

    /// Network trouble or an answer nobody understands.
    pub fn after_error(&mut self, now: u64) {
        self.failures = self.failures.saturating_add(1);
        let shift = (self.failures - 1).min(6);
        let delay = (ERROR_RETRY_SECS << shift).min(ERROR_RETRY_MAX_SECS);
        self.next_at = now + delay;
    }

    /// The page opened: ask now, unless the game is paused.
    pub fn poke(&mut self, now: u64) {
        self.next_at = self.next_at.min(now);
    }

    /// The user asked: ask now, pause or not.
    pub fn force(&mut self, now: u64) {
        self.blocked_until = 0;
        self.next_at = now;
    }

    /// The game just closed: stamina was spent, look again soon.
    pub fn game_exited(&mut self, now: u64) {
        self.next_at = self.next_at.min(now + AFTER_EXIT_SECS);
    }
}

/// Day number of `now` on the HoYoverse server clock (UTC+8).
pub fn server_day(now: u64) -> i64 {
    (now as i64 + SERVER_UTC_OFFSET).div_euclid(86_400)
}

/// Unix seconds of 00:00 UTC+8 of server day `day`.
pub fn server_day_start(day: i64) -> u64 {
    (day * 86_400 - SERVER_UTC_OFFSET).max(0) as u64
}

/// `YYYY-MM-DD` of a day number (days since 1970-01-01).
pub fn day_string(day: i64) -> String {
    // Howard Hinnant's civil_from_days.
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

fn fnv1a64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// The same for the whole day (and the same after a restart): a fresh random number on every
/// poll would make the check-in fire right after 00:05 almost every day.
pub fn checkin_jitter(day: i64, game_key: &str) -> u64 {
    fnv1a64(&format!("{game_key}:{day}")) % (CHECKIN_JITTER_MAX_SECS + 1)
}

/// The first moment the check-in of `day` may run.
pub fn checkin_ready_at(day: i64, game_key: &str) -> u64 {
    server_day_start(day) + CHECKIN_AFTER_RESET_SECS + checkin_jitter(day, game_key)
}

/// Whether the automatic check-in should run now. `settled_day` is the server day of the last
/// result that settled a day; `retry_at` holds back a day whose last attempt failed. A start of
/// the app late in the day is covered: the ready time of today is long past then.
pub fn checkin_due(
    now: u64,
    game_key: &str,
    settled_day: Option<i64>,
    retry_at: Option<u64>,
) -> bool {
    let today = server_day(now);
    settled_day != Some(today)
        && now >= checkin_ready_at(today, game_key)
        && retry_at.is_none_or(|t| now >= t)
}

/// When to try again after the `failures`-th failed attempt of a day (1-based).
pub fn checkin_retry_at(now: u64, failures: u32) -> u64 {
    let shift = failures.saturating_sub(1).min(4);
    now + (CHECKIN_RETRY_SECS << shift).min(CHECKIN_RETRY_MAX_SECS)
}

/// What the user is told through the tray.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    /// Stamina reached the threshold.
    StaminaHigh {
        current: u32,
        max: u32,
        full_at: Option<u64>,
    },
    ExpeditionsDone,
    /// Daily tasks are not finished and it is evening.
    DailyPending {
        done: u32,
        total: u32,
    },
    CheckInDone {
        total_days: Option<u32>,
    },
    /// HoYoLAB wants a captcha: check in by hand.
    CheckInNeedsVerification,
    /// The cookie was rejected: paste a new one.
    CookieExpired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotifyConfig {
    /// Notify when stamina reaches this; `None` turns it off.
    pub threshold: Option<u32>,
    pub expeditions: bool,
    pub daily_reminder: bool,
}

/// What was already announced, so a notice comes once per crossing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NotifyState {
    stamina: bool,
    expeditions: bool,
    reminded_day: Option<i64>,
}

/// Local day number and hour of `now` for a zone `offset_secs` east of UTC.
fn local_day_hour(now: u64, offset_secs: i64) -> (i64, i64) {
    let t = now as i64 + offset_secs;
    (t.div_euclid(86_400), t.rem_euclid(86_400) / 3600)
}

/// The notices a fresh note calls for. Each kind comes once per crossing: stamina again only
/// after it fell below the threshold, expeditions again after some were out again, the daily
/// reminder once per local day.
pub fn evaluate(
    state: &mut NotifyState,
    note: &Note,
    cfg: &NotifyConfig,
    now: u64,
    local_offset_secs: i64,
) -> Vec<NoticeKind> {
    let mut out = Vec::new();
    let at_threshold = cfg.threshold.is_some_and(|t| note.stamina.0 >= t);
    if at_threshold && !state.stamina {
        out.push(NoticeKind::StaminaHigh {
            current: note.stamina.0,
            max: note.stamina.1,
            full_at: note.full_at,
        });
    }
    state.stamina = at_threshold;

    let all_done = cfg.expeditions && note.expeditions_all_done();
    if all_done && !state.expeditions {
        out.push(NoticeKind::ExpeditionsDone);
    }
    state.expeditions = all_done;

    if cfg.daily_reminder
        && let Some((done, total)) = note.daily
        && done < total
    {
        let (day, hour) = local_day_hour(now, local_offset_secs);
        if hour >= REMINDER_HOUR && state.reminded_day != Some(day) {
            state.reminded_day = Some(day);
            out.push(NoticeKind::DailyPending { done, total });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::notes::{Expedition, Note};
    use super::*;

    const T0: u64 = 1_700_000_000;

    #[test]
    fn note_plan_cadence_and_jitter() {
        let mut p = NotePlan::new(T0);
        assert!(p.due(T0));
        p.after_ok(T0, 0);
        assert!(!p.due(T0 + 899));
        assert!(p.due(T0 + 900));
        p.after_ok(T0, 60);
        assert_eq!(p.next_at(), T0 + 960);
        p.after_ok(T0, -60);
        assert_eq!(p.next_at(), T0 + 840);
        // A jitter out of range is cut to the limit.
        p.after_ok(T0, 100_000);
        assert_eq!(p.next_at(), T0 + 960);
    }

    #[test]
    fn rate_limit_pauses_an_hour_and_only_force_overrides() {
        let mut p = NotePlan::new(T0);
        p.after_blocked(T0);
        assert!(!p.due(T0 + 3599));
        assert!(p.due(T0 + 3600));
        assert_eq!(p.blocked_until(), Some(T0 + 3600));
        // Opening the page must not break the pause; the refresh button does.
        p.poke(T0 + 10);
        assert!(!p.due(T0 + 10));
        p.game_exited(T0 + 20);
        assert!(!p.due(T0 + 100));
        p.force(T0 + 30);
        assert!(p.due(T0 + 30));
        assert_eq!(p.blocked_until(), None);
    }

    #[test]
    fn errors_back_off_5_10_20_30_30_and_success_resets() {
        let mut p = NotePlan::new(T0);
        let mut delays = Vec::new();
        for _ in 0..5 {
            p.after_error(T0);
            delays.push(p.next_at() - T0);
        }
        assert_eq!(delays, [300, 600, 1200, 1800, 1800]);
        p.after_ok(T0, 0);
        p.after_error(T0);
        assert_eq!(p.next_at() - T0, 300);
    }

    #[test]
    fn poke_and_game_exit_bring_the_next_poll_forward_only() {
        let mut p = NotePlan::new(T0);
        p.after_ok(T0, 0);
        p.game_exited(T0 + 100);
        assert_eq!(p.next_at(), T0 + 160);
        let mut p = NotePlan::new(T0);
        p.after_ok(T0, 0);
        p.poke(T0 + 5);
        assert!(p.due(T0 + 5));
        // Exit when the next poll is nearer than 60 s: unchanged.
        let mut p = NotePlan::new(T0);
        p.after_ok(T0, 0);
        p.game_exited(T0 + 890);
        assert_eq!(p.next_at(), T0 + 900);
    }

    #[test]
    fn server_day_and_dates() {
        // 2026-12-08 00:00 UTC+8 = 2026-12-07 16:00 UTC.
        let reset = 1_796_659_200u64;
        assert_eq!(day_string(server_day(reset)), "2026-12-08");
        assert_eq!(day_string(server_day(reset - 1)), "2026-12-07");
        assert_eq!(server_day_start(server_day(reset + 5)), reset);
        assert_eq!(day_string(0), "1970-01-01");
        assert_eq!(day_string(19_782), "2024-02-29");
        assert_eq!(day_string(11_016), "2000-02-29");
    }

    #[test]
    fn checkin_jitter_is_stable_bounded_and_differs() {
        let a = checkin_jitter(20_000, "hk4e");
        assert_eq!(a, checkin_jitter(20_000, "hk4e"));
        assert!(a <= CHECKIN_JITTER_MAX_SECS);
        let spread: std::collections::HashSet<u64> = (20_000..20_100)
            .map(|d| checkin_jitter(d, "hkrpg"))
            .collect();
        assert!(spread.len() > 50);
        assert!(spread.iter().all(|j| *j <= CHECKIN_JITTER_MAX_SECS));
    }

    #[test]
    fn checkin_due_rules() {
        let day = server_day(T0);
        let ready = checkin_ready_at(day, "hk4e");
        assert_eq!(
            ready,
            server_day_start(day) + 300 + checkin_jitter(day, "hk4e")
        );
        // Not before 00:05 + jitter, then due, from startup too.
        assert!(!checkin_due(ready - 1, "hk4e", Some(day - 1), None));
        assert!(checkin_due(ready, "hk4e", Some(day - 1), None));
        assert!(checkin_due(ready + 40_000, "hk4e", None, None));
        // Settled today: never again today, due tomorrow.
        assert!(!checkin_due(ready + 50, "hk4e", Some(day), None));
        let tomorrow = checkin_ready_at(day + 1, "hk4e");
        assert!(checkin_due(tomorrow, "hk4e", Some(day), None));
        // A failed attempt waits for its retry time.
        assert!(!checkin_due(ready + 10, "hk4e", None, Some(ready + 100)));
        assert!(checkin_due(ready + 100, "hk4e", None, Some(ready + 100)));
    }

    #[test]
    fn checkin_retry_backoff() {
        let d: Vec<u64> = (1..=6).map(|f| checkin_retry_at(0, f)).collect();
        assert_eq!(d, [1800, 3600, 7200, 7200, 7200, 7200]);
    }

    fn note(cur: u32, exp: &[bool], daily: Option<(u32, u32)>) -> Note {
        Note {
            game: "hk4e",
            uid: "1".into(),
            stamina: (cur, 200),
            full_at: Some(T0 + 1000),
            reserve: None,
            daily,
            expeditions: exp
                .iter()
                .map(|d| Expedition {
                    done: *d,
                    remaining_secs: 0,
                })
                .collect(),
            extras: Vec::new(),
            raw_ok_at: T0,
        }
    }

    const CFG: NotifyConfig = NotifyConfig {
        threshold: Some(180),
        expeditions: true,
        daily_reminder: true,
    };

    #[test]
    fn stamina_notice_once_per_crossing() {
        let mut s = NotifyState::default();
        assert!(evaluate(&mut s, &note(179, &[], None), &CFG, T0, 0).is_empty());
        let got = evaluate(&mut s, &note(181, &[], None), &CFG, T0, 0);
        assert_eq!(
            got,
            vec![NoticeKind::StaminaHigh {
                current: 181,
                max: 200,
                full_at: Some(T0 + 1000)
            }]
        );
        // Still above: silent, also at the cap.
        assert!(evaluate(&mut s, &note(190, &[], None), &CFG, T0, 0).is_empty());
        assert!(evaluate(&mut s, &note(200, &[], None), &CFG, T0, 0).is_empty());
        // Spent below the threshold, then back up: one more.
        assert!(evaluate(&mut s, &note(20, &[], None), &CFG, T0, 0).is_empty());
        assert_eq!(
            evaluate(&mut s, &note(182, &[], None), &CFG, T0, 0).len(),
            1
        );
    }

    #[test]
    fn stamina_notice_can_be_switched_off() {
        let off = NotifyConfig {
            threshold: None,
            ..CFG
        };
        let mut s = NotifyState::default();
        assert!(evaluate(&mut s, &note(200, &[], None), &off, T0, 0).is_empty());
        // Exactly at the threshold counts.
        let mut s = NotifyState::default();
        assert_eq!(
            evaluate(&mut s, &note(180, &[], None), &CFG, T0, 0).len(),
            1
        );
    }

    #[test]
    fn expeditions_notice_once_until_one_goes_out_again() {
        let mut s = NotifyState::default();
        assert!(evaluate(&mut s, &note(0, &[true, false], None), &CFG, T0, 0).is_empty());
        assert_eq!(
            evaluate(&mut s, &note(0, &[true, true], None), &CFG, T0, 0),
            vec![NoticeKind::ExpeditionsDone]
        );
        assert!(evaluate(&mut s, &note(0, &[true, true], None), &CFG, T0, 0).is_empty());
        assert!(evaluate(&mut s, &note(0, &[true, false], None), &CFG, T0, 0).is_empty());
        assert_eq!(
            evaluate(&mut s, &note(0, &[true, true], None), &CFG, T0, 0).len(),
            1
        );
        // No expeditions (ZZZ): never.
        assert!(evaluate(&mut s, &note(0, &[], None), &CFG, T0, 0).is_empty());
        let off = NotifyConfig {
            expeditions: false,
            ..CFG
        };
        assert!(
            evaluate(
                &mut NotifyState::default(),
                &note(0, &[true], None),
                &off,
                T0,
                0
            )
            .is_empty()
        );
    }

    #[test]
    fn daily_reminder_after_20_local_once_per_day() {
        // T0 = 2023-11-14 22:13:20 UTC. With +7 h that is 05:13 the next day: too early.
        let mut s = NotifyState::default();
        let n = note(0, &[], Some((2, 4)));
        assert!(evaluate(&mut s, &n, &CFG, T0, 7 * 3600).is_empty());
        // Local 20:00 exactly: 22:13:20 UTC is 22:13 at +0; use -2:13:20 => 20:00:00.
        let off = -(2 * 3600 + 13 * 60 + 20);
        assert_eq!(
            evaluate(&mut s, &n, &CFG, T0, off),
            vec![NoticeKind::DailyPending { done: 2, total: 4 }]
        );
        assert!(evaluate(&mut s, &n, &CFG, T0 + 600, off).is_empty());
        // Next local day, same hour: again. Finished tasks: no.
        assert_eq!(evaluate(&mut s, &n, &CFG, T0 + 86_400, off).len(), 1);
        let done = note(0, &[], Some((4, 4)));
        assert!(evaluate(&mut s, &done, &CFG, T0 + 2 * 86_400, off).is_empty());
        let none = note(0, &[], None);
        assert!(evaluate(&mut s, &none, &CFG, T0 + 3 * 86_400, off).is_empty());
        let off_cfg = NotifyConfig {
            daily_reminder: false,
            ..CFG
        };
        assert!(evaluate(&mut NotifyState::default(), &n, &off_cfg, T0, off).is_empty());
    }
}
