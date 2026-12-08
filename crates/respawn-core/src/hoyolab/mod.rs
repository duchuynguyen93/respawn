//! M4 HoYoLAB: real-time notes (resin / trailblaze power / battery charge, expeditions, daily
//! tasks) and an optional daily check-in for Genshin Impact, Honkai: Star Rail and Zenless
//! Zone Zero, Global.
//!
//! The user pastes the HoYoLAB cookie; it is a secret (see [`cookie`], [`secret`]). Source of
//! the endpoints, headers and models: Starward (MIT, Copyright (c) 2023 Scighost) and genshin.py
//! (MIT, seriaati/genshin.py), see [`games`] and [`client`]. Nothing here solves a captcha:
//! when HoYoLAB asks for one the check-in is left to the user.
//!
//! Endpoints are taken from those two projects and have not been checked against the live
//! server from this code: the probe (`respawn-probe --hoyolab-test`) does that.

pub mod checkin;
pub mod client;
pub mod cookie;
pub mod ds;
pub mod games;
pub mod hub;
pub mod mock;
pub mod notes;
pub mod schedule;
pub mod secret;
pub mod store;

pub use checkin::{CheckInResult, check_info, needs_geetest, run_check_in};
pub use client::{
    ErrorClass, HoyoError, HoyoHttp, HoyoRequest, Role, UreqHoyo, Variant, fetch_note,
    fetch_note_with, fetch_roles, fetch_roles_with, redact,
};
pub use cookie::{Cookie, CookieError, mask};
pub use games::{GAMES, HoyolabGame, game_by_key};
pub use hub::{ErrorKind, HoyolabEvent, HoyolabGameStatus, HoyolabHub, HoyolabStatus, Notice};
pub use mock::{MockHoyoHttp, mock_cookie};
pub use notes::{Expedition, Extra, Note};
pub use schedule::{NoticeKind, NotifyConfig};
pub use secret::{MemorySecretStore, Secret, SecretStore};
pub use store::{CheckInRecord, GameConfig, HoyolabStore, StateFile};
