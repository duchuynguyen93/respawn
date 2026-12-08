//! M3 Gacha: reads the in-game history page URL from the webview cache, pulls the wish history
//! from the public history API, keeps it on disk (the server only keeps 6 months) and computes
//! pity / 50-50 statistics. Genshin Impact, Honkai: Star Rail and Zenless Zone Zero, Global.
//!
//! Source of the logic and tables: Starward (MIT, Copyright (c) 2023 Scighost), commit
//! 234f917. Only the webview cache file and the public API are used; the game process and its
//! memory are never touched. The authkey is a secret: see [`url::redact`].

pub mod client;
pub mod games;
pub mod locate;
pub mod mock;
pub mod stats;
pub mod store;
pub mod sync;
pub mod uigf;
pub mod url;

pub use client::{FetchError, GachaHttp, HttpResponse, UreqHttp};
pub use games::{Banner, GAMES, GachaGame, game_by_key};
pub use stats::{BannerStats, FiveStar, Outcome, compute};
pub use store::{Archive, GachaItem, GachaStore, StateFile, timezone_for_uid};
pub use sync::{
    GachaEvent, GachaGameStatus, GachaHub, GachaSyncState, SyncOutcome, SyncReport, sync_once,
};
pub use url::{GachaUrl, redact};

#[cfg(test)]
pub(crate) mod testutil {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use serde_json::json;

    use super::client::{GachaHttp, HttpResponse};
    use super::store::GachaItem;

    pub fn item(id: u64, gacha_type: u32, rank: u8) -> GachaItem {
        GachaItem {
            id: id.to_string(),
            gacha_type,
            item_id: String::new(),
            name: format!("n{id}"),
            item_type: "Character".into(),
            rank_type: rank,
            time: "2026-01-01 00:00:00".into(),
            gacha_id: None,
        }
    }

    /// A scripted history server: pages like the real one (newest first, `end_id` cursor).
    pub struct FakeServer {
        uid: String,
        banners: HashMap<u32, Vec<GachaItem>>,
        requests: Mutex<Vec<String>>,
        fail_on_request: Option<(usize, String)>,
        status: u16,
        down: bool,
        ignore_end_id: bool,
    }

    impl FakeServer {
        pub fn new(uid: &str) -> FakeServer {
            FakeServer {
                uid: uid.into(),
                banners: HashMap::new(),
                requests: Mutex::new(Vec::new()),
                fail_on_request: None,
                status: 200,
                down: false,
                ignore_end_id: false,
            }
        }

        /// Items of banner `code`, any order.
        pub fn with(mut self, code: u32, items: Vec<GachaItem>) -> FakeServer {
            self.banners.insert(code, items);
            self
        }

        /// The `n`th request (1-based) gets `body` instead of the real answer.
        pub fn fail_on_request(mut self, n: usize, body: &str) -> FakeServer {
            self.fail_on_request = Some((n, body.into()));
            self
        }

        pub fn fail_on_status(mut self, status: u16) -> FakeServer {
            self.status = status;
            self
        }

        pub fn network_down(mut self) -> FakeServer {
            self.down = true;
            self
        }

        pub fn ignore_end_id(mut self) -> FakeServer {
            self.ignore_end_id = true;
            self
        }

        pub fn request_count(&self) -> usize {
            self.requests.lock().unwrap().len()
        }

        /// Raw request URLs (they hold the test key).
        pub fn requests(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }
    }

    fn query_param<'a>(url: &'a str, key: &str) -> Option<&'a str> {
        url.split_once('?')?.1.split('&').find_map(|p| {
            let (k, v) = p.split_once('=')?;
            (k == key).then_some(v)
        })
    }

    impl GachaHttp for FakeServer {
        fn get(&self, url: &str) -> Result<HttpResponse, String> {
            let n = {
                let mut r = self.requests.lock().unwrap();
                r.push(url.to_string());
                r.len()
            };
            if self.down {
                return Err(format!("connection refused: {url}"));
            }
            if self.status != 200 {
                return Ok(HttpResponse {
                    status: self.status,
                    body: String::new(),
                });
            }
            if let Some((at, body)) = &self.fail_on_request
                && *at == n
            {
                return Ok(HttpResponse {
                    status: 200,
                    body: body.clone(),
                });
            }
            let code: u32 = query_param(url, "gacha_type")
                .or_else(|| query_param(url, "real_gacha_type"))
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let size: usize = query_param(url, "size")
                .and_then(|v| v.parse().ok())
                .unwrap_or(20);
            let end_id: u64 = if self.ignore_end_id {
                0
            } else {
                query_param(url, "end_id")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0)
            };
            let mut items: Vec<&GachaItem> = self
                .banners
                .get(&code)
                .map(|v| v.iter().collect())
                .unwrap_or_default();
            items.sort_by_key(|i| std::cmp::Reverse(i.id_num()));
            let list: Vec<_> = items
                .into_iter()
                .filter(|i| end_id == 0 || i.id_num() < end_id)
                .take(size)
                .map(|i| {
                    json!({
                        "uid": self.uid,
                        "gacha_type": i.gacha_type.to_string(),
                        "item_id": i.item_id,
                        "count": "1",
                        "time": i.time,
                        "name": i.name,
                        "lang": "en-us",
                        "item_type": i.item_type,
                        "rank_type": i.rank_type.to_string(),
                        "id": i.id,
                        "gacha_id": i.gacha_id,
                    })
                })
                .collect();
            Ok(HttpResponse {
                status: 200,
                body: json!({"retcode": 0, "message": "OK", "data": {"page": "1", "size": size.to_string(), "list": list, "region": "os_asia"}}).to_string(),
            })
        }
    }
}
