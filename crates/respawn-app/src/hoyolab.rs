//! State behind the HoYoLAB tab of the HoYoverse page: the last status the service sent, the
//! errors worth showing and a few pure helpers (countdown text, stamina colour). No GPUI here;
//! the page itself is in `ui/hoyolab.rs`.

use std::collections::HashMap;

use respawn_core::hoyolab::{
    CheckInResult, ErrorKind, HoyolabEvent, HoyolabGameStatus, HoyolabStatus,
};

use crate::theme;

/// The two tabs of the HoYoverse page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HoyoTab {
    Gacha,
    Notes,
}

pub struct HoyoState {
    pub tab: HoyoTab,
    /// Nothing until the service has sent the first status.
    pub status: Option<HoyolabStatus>,
    /// The last error per game; the `None` key is an error of the sign-in itself.
    pub errors: HashMap<Option<&'static str>, (ErrorKind, String)>,
    /// Text of the last failed check-in per game (a failure is not stored by the core).
    pub checkin_failed: HashMap<&'static str, String>,
}

impl HoyoState {
    pub fn new() -> Self {
        HoyoState {
            tab: HoyoTab::Gacha,
            status: None,
            errors: HashMap::new(),
            checkin_failed: HashMap::new(),
        }
    }

    pub fn signed_in(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.signed_in)
    }

    pub fn game(&self, key: &str) -> Option<&HoyolabGameStatus> {
        self.status.as_ref()?.games.iter().find(|g| g.game == key)
    }

    /// Folds one service event in. `Notice` is not state: the app shows it.
    pub fn apply(&mut self, ev: &HoyolabEvent) {
        match ev {
            HoyolabEvent::Status(s) => {
                if s.signed_in {
                    self.errors.remove(&None);
                } else {
                    // A "bad cookie" answer comes before this status: keep it.
                    self.errors.retain(|k, _| k.is_none());
                    self.checkin_failed.clear();
                }
                self.status = Some(s.clone());
            }
            HoyolabEvent::Note(n) => {
                self.errors.remove(&Some(n.game));
            }
            HoyolabEvent::CheckIn { game, result } => match result {
                CheckInResult::Failed(msg) => {
                    self.checkin_failed.insert(game, msg.clone());
                }
                _ => {
                    self.checkin_failed.remove(game);
                }
            },
            HoyolabEvent::Error {
                game,
                kind,
                message,
            } => {
                self.errors.insert(*game, (*kind, message.clone()));
            }
            HoyolabEvent::Account { .. } | HoyolabEvent::Notice(_) => {}
        }
    }
}

/// "3h 12m", "42m", "<1m".
pub fn duration_text(secs: u64) -> String {
    let mins = secs / 60;
    match (mins / 60, mins % 60) {
        (0, 0) => "<1m".into(),
        (0, m) => format!("{m}m"),
        (h, m) => format!("{h}h {m:02}m"),
    }
}

fn lerp_channel(a: u32, b: u32, t: f32) -> u32 {
    (a as f32 + (b as f32 - a as f32) * t).round() as u32
}

/// Linear blend of two `0xRRGGBB` colours.
pub fn lerp_color(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0., 1.);
    let ch = |shift: u32| lerp_channel((a >> shift) & 0xFF, (b >> shift) & 0xFF, t);
    ch(16) << 16 | ch(8) << 8 | ch(0)
}

/// Cool while there is room, warm as the bar fills: blue up to 60 %, amber from 100 %.
pub fn stamina_color(cur: u32, max: u32) -> u32 {
    let ratio = if max == 0 {
        0.
    } else {
        cur as f32 / max as f32
    };
    lerp_color(theme::STAMINA_COOL, theme::WARN, (ratio - 0.6) / 0.4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use respawn_core::hoyolab::Note;

    #[test]
    fn duration_formats() {
        assert_eq!(duration_text(0), "<1m");
        assert_eq!(duration_text(59), "<1m");
        assert_eq!(duration_text(42 * 60), "42m");
        assert_eq!(duration_text(3 * 3600 + 12 * 60), "3h 12m");
        assert_eq!(duration_text(3600), "1h 00m");
    }

    #[test]
    fn colours_blend() {
        assert_eq!(lerp_color(0x000000, 0xFFFFFF, 0.), 0x000000);
        assert_eq!(lerp_color(0x000000, 0xFFFFFF, 1.), 0xFFFFFF);
        assert_eq!(stamina_color(0, 200), theme::STAMINA_COOL);
        assert_eq!(stamina_color(200, 200), theme::WARN);
    }

    #[test]
    fn errors_follow_events() {
        let mut s = HoyoState::new();
        s.apply(&HoyolabEvent::Error {
            game: None,
            kind: ErrorKind::BadCookie,
            message: String::new(),
        });
        s.apply(&HoyolabEvent::Error {
            game: Some("hk4e"),
            kind: ErrorKind::NotesNotPublic,
            message: String::new(),
        });
        let status = |signed_in| HoyolabStatus {
            signed_in,
            masked_uid: None,
            persistent: false,
            signing_in: false,
            games: Vec::new(),
        };
        // Signed out: the sign-in error stays, the game one goes.
        s.apply(&HoyolabEvent::Status(status(false)));
        assert!(s.errors.contains_key(&None));
        assert!(!s.errors.contains_key(&Some("hk4e")));
        s.apply(&HoyolabEvent::Status(status(true)));
        assert!(s.errors.is_empty());
        s.apply(&HoyolabEvent::Error {
            game: Some("hk4e"),
            kind: ErrorKind::RateLimited,
            message: String::new(),
        });
        s.apply(&HoyolabEvent::Note(Note {
            game: "hk4e",
            uid: "1".into(),
            stamina: (1, 200),
            full_at: None,
            reserve: None,
            daily: None,
            expeditions: Vec::new(),
            extras: Vec::new(),
            raw_ok_at: 0,
        }));
        assert!(s.errors.is_empty());
    }
}
