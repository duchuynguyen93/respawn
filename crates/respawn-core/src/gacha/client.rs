//! Talks to the history API. The HTTP part sits behind [`GachaHttp`] so pagination and error
//! handling are tested without a network. Request URLs hold the authkey: nothing here prints
//! one, and every error text goes through [`redact`].
//!
//! Paging follows Starward (`GachaLogClient.GetGachaLogByTypeAsync`): pages of 20, newest
//! first, `end_id` = id of the last item of the previous page, until a short page or an id the
//! history already has.

use std::time::Duration;

use serde_json::Value;

use super::games::GachaGame;
use super::store::{GachaItem, valid_uid};
use super::url::{GachaUrl, redact};

pub const PAGE_SIZE: u32 = 20;
/// Language the history is requested in, so names are the same whatever language the game page
/// was opened in (the off-banner check for Genshin matches English names).
pub const DEFAULT_LANG: &str = "en-us";
const MAX_PAGES: u32 = 2000;
const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_BODY: u64 = 4 * 1024 * 1024;
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

pub trait GachaHttp: Send + Sync {
    /// One GET. `Err` is a transport failure (the text may be shown, after [`redact`]).
    fn get(&self, url: &str) -> Result<HttpResponse, String>;

    /// Called before every request to space them out. Does nothing by default; the real client
    /// sleeps 300-500 ms.
    fn pause(&self) {}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchError {
    Network(String),
    /// The caller asked to stop (the app is closing).
    Cancelled,
    Status(u16),
    Parse(String),
    /// The authkey is gone or invalid: open the history page in the game again.
    KeyExpired {
        retcode: i64,
        message: String,
    },
    Api {
        retcode: i64,
        message: String,
    },
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::Network(m) => write!(f, "network: {}", redact(m)),
            FetchError::Cancelled => write!(f, "cancelled"),
            FetchError::Status(s) => write!(f, "http status {s}"),
            FetchError::Parse(m) => write!(f, "unexpected response: {}", redact(m)),
            FetchError::KeyExpired { retcode, message } => {
                write!(f, "key expired ({retcode}: {})", redact(message))
            }
            FetchError::Api { retcode, message } => {
                write!(f, "api error {retcode}: {}", redact(message))
            }
        }
    }
}

impl std::error::Error for FetchError {}

/// SplitMix64: a few lines of well mixed numbers, enough to jitter a delay.
pub struct SplitMix(u64);

impl SplitMix {
    pub fn seeded(seed: u64) -> SplitMix {
        SplitMix(seed)
    }

    pub fn from_time() -> SplitMix {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0x9e37_79b9, |d| d.as_nanos() as u64);
        SplitMix(nanos ^ 0x9e37_79b9_7f4a_7c15)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Uniform in `lo..=hi`.
    pub fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next_u64() % (hi - lo + 1)
    }
}

/// The real client: ureq, 15 s timeout, a generic browser user agent, no cookies.
pub struct UreqHttp {
    agent: ureq::Agent,
    delay: bool,
    rng: std::sync::Mutex<SplitMix>,
}

impl UreqHttp {
    /// With the 300-500 ms pause between requests.
    pub fn new() -> UreqHttp {
        Self::build(true)
    }

    pub fn without_delay() -> UreqHttp {
        Self::build(false)
    }

    fn build(delay: bool) -> UreqHttp {
        let builder = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .user_agent(USER_AGENT)
            .http_status_as_error(false);
        #[cfg(windows)]
        let builder = builder.tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        );
        UreqHttp {
            agent: builder.build().into(),
            delay,
            rng: std::sync::Mutex::new(SplitMix::from_time()),
        }
    }
}

impl Default for UreqHttp {
    fn default() -> Self {
        Self::new()
    }
}

impl GachaHttp for UreqHttp {
    fn get(&self, url: &str) -> Result<HttpResponse, String> {
        let mut resp = self
            .agent
            .get(url)
            .call()
            .map_err(|e| redact(&e.to_string()))?;
        let status = resp.status().as_u16();
        let body = resp
            .body_mut()
            .with_config()
            .limit(MAX_BODY)
            .read_to_string()
            .map_err(|e| redact(&e.to_string()))?;
        Ok(HttpResponse { status, body })
    }

    fn pause(&self) {
        if !self.delay {
            return;
        }
        let ms = self.rng.lock().map_or(400, |mut r| r.range(300, 500));
        std::thread::sleep(Duration::from_millis(ms));
    }
}

/// A number the API sent as a string or as a JSON number.
fn text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn int(v: &Value) -> Option<i64> {
    text(v)?.parse().ok()
}

/// One entry of `data.list`, with the account it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiItem {
    pub uid: String,
    pub item: GachaItem,
}

fn parse_item(v: &Value) -> Result<ApiItem, FetchError> {
    let bad = |what: &str| FetchError::Parse(format!("list item without a valid {what}"));
    let id = v.get("id").and_then(text).ok_or_else(|| bad("id"))?;
    if id.parse::<u64>().is_err() {
        return Err(bad("id"));
    }
    let uid = v.get("uid").and_then(text).unwrap_or_default();
    let gacha_type = v
        .get("gacha_type")
        .and_then(int)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| bad("gacha_type"))?;
    let rank_type = v
        .get("rank_type")
        .and_then(int)
        .and_then(|n| u8::try_from(n).ok())
        .ok_or_else(|| bad("rank_type"))?;
    let field = |k: &str| v.get(k).and_then(text).unwrap_or_default();
    let gacha_id = v.get("gacha_id").and_then(text).filter(|s| !s.is_empty());
    Ok(ApiItem {
        uid,
        item: GachaItem {
            id,
            gacha_type,
            item_id: field("item_id"),
            name: field("name"),
            item_type: field("item_type"),
            rank_type,
            time: field("time"),
            gacha_id,
        },
    })
}

/// Reads one response body: `{"retcode":0,"message":"OK","data":{"list":[...]}}`.
pub fn parse_response(body: &str) -> Result<Vec<ApiItem>, FetchError> {
    let v: Value =
        serde_json::from_str(body).map_err(|e| FetchError::Parse(format!("not JSON ({e})")))?;
    let retcode = v
        .get("retcode")
        .and_then(int)
        .ok_or_else(|| FetchError::Parse("no retcode".into()))?;
    if retcode != 0 {
        let message = v
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let expired = retcode == -101 || message.to_ascii_lowercase().contains("authkey");
        return Err(if expired {
            FetchError::KeyExpired { retcode, message }
        } else {
            FetchError::Api { retcode, message }
        });
    }
    match v.get("data").and_then(|d| d.get("list")) {
        Some(Value::Array(list)) => list.iter().map(parse_item).collect(),
        // `data: null` or no list: nothing in the last 6 months.
        _ => Ok(Vec::new()),
    }
}

/// Which page to ask for.
struct PageQuery<'a> {
    code: u32,
    page: u32,
    size: u32,
    end_id: &'a str,
    lang: Option<&'a str>,
}

fn request_page(
    http: &dyn GachaHttp,
    game: &GachaGame,
    url: &GachaUrl,
    q: &PageQuery<'_>,
) -> Result<Vec<ApiItem>, FetchError> {
    http.pause();
    let request = url.request_url(game, q.code, q.page, q.size, q.end_id, q.lang);
    // The transport error may quote the URL; keep the key out of the error value itself.
    let resp = http
        .get(&request)
        .map_err(|m| FetchError::Network(redact(&m)))?;
    if resp.status != 200 {
        return Err(FetchError::Status(resp.status));
    }
    parse_response(&resp.body)
}

/// The UID of the account behind the key: the first banner with any pull tells. `Ok(None)`
/// when no banner has a pull in the last 6 months.
pub fn fetch_uid(
    http: &dyn GachaHttp,
    game: &GachaGame,
    url: &GachaUrl,
    lang: Option<&str>,
) -> Result<Option<String>, FetchError> {
    let mut last_err = None;
    for banner in game.banners {
        let q = PageQuery {
            code: banner.code,
            page: 1,
            size: 1,
            end_id: "0",
            lang,
        };
        match request_page(http, game, url, &q) {
            Ok(list) => {
                if let Some(first) = list.into_iter().next() {
                    if !valid_uid(&first.uid) {
                        return Err(FetchError::Parse("list item without a valid uid".into()));
                    }
                    return Ok(Some(first.uid));
                }
            }
            // The key or the network is the problem: asking another banner will not help.
            Err(e @ (FetchError::KeyExpired { .. } | FetchError::Network(_))) => return Err(e),
            Err(e) => last_err = Some(e),
        }
    }
    match last_err {
        Some(e) => Err(e),
        None => Ok(None),
    }
}

/// Every pull of one banner newer than `known_max_id`, newest first. `on_page` gets the page
/// number before each request and returns false to stop. A failure anywhere throws away what was fetched: a banner that
/// is stored only from its newest pulls would never fill the older gap, because the next sync
/// stops at the newest stored id.
pub fn fetch_banner(
    http: &dyn GachaHttp,
    game: &GachaGame,
    url: &GachaUrl,
    code: u32,
    known_max_id: u64,
    lang: Option<&str>,
    on_page: &mut dyn FnMut(u32) -> bool,
) -> Result<Vec<GachaItem>, FetchError> {
    let mut out: Vec<GachaItem> = Vec::new();
    let mut end_id = "0".to_string();
    for page in 1..=MAX_PAGES {
        if !on_page(page) {
            return Err(FetchError::Cancelled);
        }
        let q = PageQuery {
            code,
            page,
            size: PAGE_SIZE,
            end_id: &end_id,
            lang,
        };
        let list = request_page(http, game, url, &q)?;
        let full_page = list.len() as u32 >= PAGE_SIZE;
        let Some(last) = list.last().map(|a| a.item.id.clone()) else {
            break;
        };
        let mut reached_known = false;
        for api in list {
            if api.item.id_num() <= known_max_id {
                reached_known = true;
            } else if !reached_known {
                out.push(api.item);
            }
        }
        if reached_known || !full_page {
            break;
        }
        if last == end_id {
            return Err(FetchError::Parse("paging does not advance".into()));
        }
        end_id = last;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::games::game_by_key;
    use super::*;
    use crate::gacha::testutil::{FakeServer, item};

    fn url() -> GachaUrl {
        GachaUrl::parse("https://x.test/p?authkey=SECRETKEY&lang=vi-vn").unwrap()
    }

    fn fetch(server: &FakeServer, code: u32, known: u64) -> Result<Vec<GachaItem>, FetchError> {
        let game = game_by_key("hk4e").unwrap();
        fetch_banner(
            server,
            game,
            &url(),
            code,
            known,
            Some("en-us"),
            &mut |_| true,
        )
    }

    #[test]
    fn splitmix_range_stays_inside_bounds() {
        let mut r = SplitMix::from_time();
        let mut seen_lo = u64::MAX;
        let mut seen_hi = 0;
        for _ in 0..2000 {
            let v = r.range(300, 500);
            assert!((300..=500).contains(&v));
            seen_lo = seen_lo.min(v);
            seen_hi = seen_hi.max(v);
        }
        assert!(seen_hi - seen_lo > 100);
        assert_eq!(SplitMix(1).range(7, 7), 7);
    }

    #[test]
    fn pages_until_a_short_page() {
        // 45 pulls: pages of 20, 20, 5.
        let server =
            FakeServer::new("800000001").with(301, (1..=45).map(|i| item(i, 301, 3)).collect());
        let items = fetch(&server, 301, 0).unwrap();
        assert_eq!(items.len(), 45);
        assert_eq!(items[0].id, "45");
        assert_eq!(items[44].id, "1");
        assert_eq!(server.request_count(), 3);
        // The query told the server what it needs to know.
        let first = &server.requests()[0];
        assert!(first.contains("gacha_type=301&page=1&size=20&end_id=0"));
        assert!(first.contains("lang=en-us"));
        assert!(server.requests()[1].contains("page=2&size=20&end_id=26"));
    }

    #[test]
    fn exact_multiple_of_page_size_asks_once_more_then_stops_on_empty() {
        let server =
            FakeServer::new("800000001").with(301, (1..=40).map(|i| item(i, 301, 3)).collect());
        assert_eq!(fetch(&server, 301, 0).unwrap().len(), 40);
        assert_eq!(server.request_count(), 3);
    }

    #[test]
    fn stops_at_the_newest_known_id_and_drops_older_items() {
        let server =
            FakeServer::new("800000001").with(301, (1..=100).map(|i| item(i, 301, 3)).collect());
        let items = fetch(&server, 301, 85).unwrap();
        assert_eq!(items.len(), 15);
        assert_eq!(items.last().unwrap().id, "86");
        // One page was enough: 100..81 contains the known id.
        assert_eq!(server.request_count(), 1);
        // Nothing new at all.
        assert_eq!(fetch(&server, 301, 100).unwrap().len(), 0);
    }

    #[test]
    fn empty_banner_is_fine() {
        let server = FakeServer::new("800000001");
        assert!(fetch(&server, 301, 0).unwrap().is_empty());
    }

    #[test]
    fn retcode_error_is_reported_and_partial_results_are_dropped() {
        let server = FakeServer::new("800000001")
            .with(301, (1..=60).map(|i| item(i, 301, 3)).collect())
            .fail_on_request(
                2,
                r#"{"retcode":-110,"message":"visit too frequently","data":null}"#,
            );
        let err = fetch(&server, 301, 0).unwrap_err();
        assert_eq!(
            err,
            FetchError::Api {
                retcode: -110,
                message: "visit too frequently".into()
            }
        );
    }

    #[test]
    fn expired_key_by_retcode_or_message() {
        let by_code = parse_response(r#"{"retcode":-101,"message":"timeout","data":null}"#);
        assert!(matches!(
            by_code,
            Err(FetchError::KeyExpired { retcode: -101, .. })
        ));
        let by_text = parse_response(r#"{"retcode":-100,"message":"authkey error","data":null}"#);
        assert!(matches!(
            by_text,
            Err(FetchError::KeyExpired { retcode: -100, .. })
        ));
        let other = parse_response(r#"{"retcode":-1,"message":"param error","data":null}"#);
        assert!(matches!(other, Err(FetchError::Api { retcode: -1, .. })));
    }

    #[test]
    fn network_and_http_status_errors() {
        let server = FakeServer::new("800000001").network_down();
        assert!(matches!(
            fetch(&server, 301, 0),
            Err(FetchError::Network(_))
        ));
        let server = FakeServer::new("800000001").fail_on_status(502);
        assert_eq!(fetch(&server, 301, 0), Err(FetchError::Status(502)));
    }

    #[test]
    fn garbage_responses_are_parse_errors() {
        assert!(matches!(
            parse_response("<html>"),
            Err(FetchError::Parse(_))
        ));
        assert!(matches!(parse_response("{}"), Err(FetchError::Parse(_))));
        assert!(matches!(
            parse_response(
                r#"{"retcode":0,"data":{"list":[{"id":"abc","gacha_type":"301","rank_type":"3"}]}}"#
            ),
            Err(FetchError::Parse(_))
        ));
        assert_eq!(
            parse_response(r#"{"retcode":0,"message":"OK","data":null}"#),
            Ok(vec![])
        );
    }

    #[test]
    fn response_fields_accept_strings_and_numbers_and_keep_gacha_id() {
        let body = r#"{"retcode":0,"message":"OK","data":{"page":"1","size":"20","list":[
            {"uid":"800000001","gacha_id":"2001","gacha_type":"11","item_id":"1003","count":"1","time":"2024-01-02 03:04:05","name":"Himeko","lang":"en-us","item_type":"Character","rank_type":5,"id":"1700000000000000001"}
        ]}}"#;
        let list = parse_response(body).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].uid, "800000001");
        let i = &list[0].item;
        assert_eq!((i.gacha_type, i.rank_type), (11, 5));
        assert_eq!(i.gacha_id.as_deref(), Some("2001"));
        assert_eq!(i.item_id, "1003");
        assert_eq!(i.time, "2024-01-02 03:04:05");
    }

    #[test]
    fn uid_comes_from_the_first_banner_with_a_pull() {
        let game = game_by_key("hk4e").unwrap();
        let server = FakeServer::new("812345678").with(302, vec![item(1, 302, 3)]);
        assert_eq!(
            fetch_uid(&server, game, &url(), None).unwrap(),
            Some("812345678".into())
        );
        // 100, 200, 301 were empty, 302 answered.
        assert_eq!(server.request_count(), 4);
        let none = FakeServer::new("812345678");
        assert_eq!(fetch_uid(&none, game, &url(), None).unwrap(), None);
    }

    #[test]
    fn uid_fetch_stops_on_expired_key() {
        let game = game_by_key("hk4e").unwrap();
        let server = FakeServer::new("1").fail_on_request(
            1,
            r#"{"retcode":-101,"message":"authkey timeout","data":null}"#,
        );
        assert!(matches!(
            fetch_uid(&server, game, &url(), None),
            Err(FetchError::KeyExpired { .. })
        ));
        assert_eq!(server.request_count(), 1);
    }

    #[test]
    fn stuck_paging_does_not_loop_forever() {
        // A server that ignores end_id and always returns the same full page.
        let server = FakeServer::new("800000001")
            .with(301, (1..=20).map(|i| item(i, 301, 3)).collect())
            .ignore_end_id();
        assert!(matches!(fetch(&server, 301, 0), Err(FetchError::Parse(_))));
    }

    #[test]
    fn errors_never_show_the_key() {
        let e = FetchError::Network("connect to https://h/p?authkey=SECRETKEY&x=1 failed".into());
        assert!(!e.to_string().contains("SECRETKEY"));
        let e = FetchError::Api {
            retcode: 1,
            message: "bad authkey=SECRETKEY".into(),
        };
        assert!(!e.to_string().contains("SECRETKEY"));
    }
}
