//! Talks to HoYoLAB. The HTTP part sits behind [`HoyoHttp`] so request building, fallback and
//! error handling are tested without a network. Requests carry the cookie in a header: nothing
//! here prints one, request values are never part of an error, and every error text goes
//! through [`redact`].
//!
//! Two request styles ("variants") exist for every call, because the two reference clients
//! (Starward and genshin.py) disagree and neither has been checked against the live server
//! from this code: [`Variant::Starward`] first, [`Variant::GenshinPy`] when the server answers
//! in a way that looks like a rejected request. The variant that worked is remembered.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cookie::Cookie;
use super::ds;
use super::games::{DsKind, HoyolabGame, NoteRoute};
use super::notes::{Note, parse_note};
use crate::gacha::client::{HttpResponse, SplitMix};
use crate::gacha::store::valid_uid;

const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_BODY: u64 = 1024 * 1024;
const LANG: &str = "en-us";
const REFERER: &str = "https://act.hoyolab.com/";
const STARWARD_UA: &str = "Mozilla/5.0 (Linux; Android 17) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/157.0.0.0 Mobile Safari/537.36 miHoYoBBSOversea/4.24.0";
const GENSHINPY_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/58.0.3029.110 Safari/537.36";
/// Keys whose value is cut out of any error text.
const SECRET_KEYS: &[&str] = &[
    "ltoken_v2",
    "ltuid_v2",
    "ltmid_v2",
    "cookie_token_v2",
    "account_mid_v2",
    "account_id_v2",
    "role_id",
    "uid",
];

/// Replaces the value after every secret `key=` in `text` with `***`: cookie values, and the
/// game uid that is part of request URLs.
pub fn redact(text: &str) -> String {
    let mut out = text.to_string();
    for key in SECRET_KEYS {
        let needle = format!("{key}=");
        let mut result = String::with_capacity(out.len());
        let lower = out.to_ascii_lowercase();
        let mut at = 0;
        while let Some(found) = lower[at..].find(&needle) {
            let start = at + found;
            // `uid=` inside `role_uid=` and the like is still hidden; that is fine.
            let value_start = start + needle.len();
            result.push_str(&out[at..value_start]);
            result.push_str("***");
            let rest = &out[value_start..];
            let end = rest
                .find(|c: char| {
                    matches!(c, '&' | ';' | '#' | '"' | '\'' | ',') || c.is_whitespace()
                })
                .unwrap_or(rest.len());
            at = value_start + end;
        }
        result.push_str(&out[at..]);
        out = result;
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

/// One request. `Debug` leaves out the headers (the cookie is one of them) and the query.
#[derive(Clone, PartialEq, Eq)]
pub struct HoyoRequest {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
}

impl std::fmt::Debug for HoyoRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let path = self.url.split('?').next().unwrap_or_default();
        write!(f, "{:?} {path}", self.method)
    }
}

impl HoyoRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

pub trait HoyoHttp: Send + Sync {
    /// One request. `Err` is a transport failure (the text may be shown, after [`redact`]).
    fn send(&self, req: &HoyoRequest) -> Result<HttpResponse, String>;

    /// Called before every request to space them out. Does nothing by default; the real client
    /// sleeps 300-500 ms.
    fn pause(&self) {}
}

/// The real client: ureq, 15 s timeout, no cookie jar (the cookie is a plain header).
pub struct UreqHoyo {
    agent: ureq::Agent,
    delay: bool,
    rng: std::sync::Mutex<SplitMix>,
}

impl UreqHoyo {
    pub fn new() -> UreqHoyo {
        Self::build(true)
    }

    pub fn without_delay() -> UreqHoyo {
        Self::build(false)
    }

    fn build(delay: bool) -> UreqHoyo {
        let builder = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .user_agent(GENSHINPY_UA)
            .http_status_as_error(false);
        #[cfg(windows)]
        let builder = builder.tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        );
        UreqHoyo {
            agent: builder.build().into(),
            delay,
            rng: std::sync::Mutex::new(SplitMix::from_time()),
        }
    }
}

impl Default for UreqHoyo {
    fn default() -> Self {
        Self::new()
    }
}

impl HoyoHttp for UreqHoyo {
    fn send(&self, req: &HoyoRequest) -> Result<HttpResponse, String> {
        let result = match req.method {
            Method::Get => {
                let mut b = self.agent.get(&req.url);
                for (k, v) in &req.headers {
                    b = b.header(*k, v.as_str());
                }
                b.call()
            }
            Method::Post => {
                let mut b = self.agent.post(&req.url);
                for (k, v) in &req.headers {
                    b = b.header(*k, v.as_str());
                }
                b.send_empty()
            }
        };
        let mut resp = result.map_err(|e| redact(&e.to_string()))?;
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

/// Which request style.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Variant {
    Starward,
    GenshinPy,
}

impl Variant {
    pub const ALL: [Variant; 2] = [Variant::Starward, Variant::GenshinPy];

    pub fn name(self) -> &'static str {
        match self {
            Variant::Starward => "starward",
            Variant::GenshinPy => "genshinpy",
        }
    }

    pub fn other(self) -> Variant {
        match self {
            Variant::Starward => Variant::GenshinPy,
            Variant::GenshinPy => Variant::Starward,
        }
    }

    /// The order to try: the remembered variant first.
    pub fn order(prefer: Option<Variant>) -> [Variant; 2] {
        let first = prefer.unwrap_or(Variant::Starward);
        [first, first.other()]
    }
}

/// What a retcode means for us.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorClass {
    /// 10001, -100, 10103: the cookie is wrong or expired.
    CookieInvalid,
    /// 10101, -500004, -110, 1028: asked too often.
    RateLimited,
    /// 10102: real-time notes are not switched on in the Battle Chronicle.
    NotesNotPublic,
    /// 10104: no permission to see the notes.
    NotesDenied,
    /// 10035, 5003, 10041, 1034: a captcha is needed. Positive 5003; -5003 is "already claimed".
    Geetest,
    /// -5003: the check-in was done already.
    AlreadyClaimed,
    Network,
    Other,
}

pub fn classify(retcode: i64) -> ErrorClass {
    match retcode {
        10001 | -100 | 10103 => ErrorClass::CookieInvalid,
        10101 | -500_004 | -110 | 1028 => ErrorClass::RateLimited,
        10102 => ErrorClass::NotesNotPublic,
        10104 => ErrorClass::NotesDenied,
        10035 | 5003 | 10041 | 1034 => ErrorClass::Geetest,
        -5003 => ErrorClass::AlreadyClaimed,
        _ => ErrorClass::Other,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HoyoError {
    Network(String),
    Status(u16),
    Parse(String),
    Api { retcode: i64, message: String },
}

impl HoyoError {
    pub fn class(&self) -> ErrorClass {
        match self {
            HoyoError::Network(_) => ErrorClass::Network,
            HoyoError::Api { retcode, .. } => classify(*retcode),
            HoyoError::Status(_) | HoyoError::Parse(_) => ErrorClass::Other,
        }
    }

    /// The server may simply not like this request style: answer with a status other than 200,
    /// something that is not the usual JSON, or a retcode nobody knows. A clear answer (bad
    /// cookie, too often, notes off, captcha) would be the same with the other style.
    pub fn try_other_variant(&self) -> bool {
        match self {
            HoyoError::Network(_) => false,
            HoyoError::Status(_) | HoyoError::Parse(_) => true,
            HoyoError::Api { retcode, .. } => classify(*retcode) == ErrorClass::Other,
        }
    }
}

impl std::fmt::Display for HoyoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HoyoError::Network(m) => write!(f, "network: {}", redact(m)),
            HoyoError::Status(s) => write!(f, "http status {s}"),
            HoyoError::Parse(m) => write!(f, "unexpected response: {}", redact(m)),
            HoyoError::Api { retcode, message } => {
                write!(f, "api error {retcode}: {}", redact(message))
            }
        }
    }
}

impl std::error::Error for HoyoError {}

/// A response with its retcode read; `data` is `Null` when absent.
#[derive(Clone, Debug, PartialEq)]
pub struct Envelope {
    pub retcode: i64,
    pub message: String,
    pub data: Value,
}

impl Envelope {
    /// The data when the retcode is 0, an [`HoyoError::Api`] otherwise.
    pub fn into_data(self) -> Result<Value, HoyoError> {
        if self.retcode == 0 {
            Ok(self.data)
        } else {
            Err(HoyoError::Api {
                retcode: self.retcode,
                message: self.message,
            })
        }
    }
}

pub fn parse_envelope(resp: &HttpResponse) -> Result<Envelope, HoyoError> {
    if resp.status != 200 {
        return Err(HoyoError::Status(resp.status));
    }
    let v: Value = serde_json::from_str(&resp.body)
        .map_err(|e| HoyoError::Parse(format!("not JSON ({e})")))?;
    let retcode = match v.get("retcode") {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    }
    .ok_or_else(|| HoyoError::Parse("no retcode".into()))?;
    Ok(Envelope {
        retcode,
        message: v
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        data: v.get("data").cloned().unwrap_or(Value::Null),
    })
}

/// Sends `req` and reads the envelope (retcode not checked).
pub fn call(http: &dyn HoyoHttp, req: &HoyoRequest) -> Result<Envelope, HoyoError> {
    http.pause();
    let resp = http.send(req).map_err(|m| HoyoError::Network(redact(&m)))?;
    parse_envelope(&resp)
}

/// One account of one game on the HoYoLAB account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Role {
    pub uid: String,
    /// `os_asia`, `prod_official_asia`, ...
    pub region: String,
    pub nickname: String,
    pub level: u32,
}

fn region_ok(region: &str) -> bool {
    (1..=32).contains(&region.len())
        && region
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The roles of `game` in a `getUserGameRoles...` response, highest level first.
pub fn parse_roles(game: &HoyolabGame, data: &Value) -> Vec<Role> {
    let mut roles: Vec<Role> = data
        .get("list")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|r| {
                    let text = |k: &str| match r.get(k)? {
                        Value::String(s) => Some(s.trim().to_string()),
                        Value::Number(n) => Some(n.to_string()),
                        _ => None,
                    };
                    if let Some(biz) = text("game_biz")
                        && biz != game.game_biz
                    {
                        return None;
                    }
                    let uid = text("game_uid")?;
                    let region = text("region")?;
                    (valid_uid(&uid) && region_ok(&region)).then(|| Role {
                        uid,
                        region,
                        nickname: text("nickname").unwrap_or_default(),
                        level: text("level").and_then(|l| l.parse().ok()).unwrap_or(0),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    roles.sort_by_key(|r| std::cmp::Reverse(r.level));
    roles
}

fn lang_headers(h: &mut Vec<(&'static str, String)>) {
    h.push(("x-rpc-lang", LANG.into()));
    h.push(("x-rpc-language", LANG.into()));
}

pub fn roles_request(
    game: &HoyolabGame,
    variant: Variant,
    cookie: &Cookie,
    now: u64,
    rng: &mut SplitMix,
) -> HoyoRequest {
    let mut headers = vec![
        ("Accept", "application/json".to_string()),
        ("Cookie", cookie.header()),
    ];
    let url = match variant {
        Variant::Starward => {
            headers.push(("User-Agent", STARWARD_UA.into()));
            headers.push(("X-Requested-With", "com.mihoyo.hoyolab".into()));
            headers.push(("Referer", "https://act.hoyolab.com".into()));
            headers.push(("x-rpc-channel", "google".into()));
            lang_headers(&mut headers);
            format!(
                "https://api-account-os.hoyolab.com/binding/api/getUserGameRolesByCookieToken?game_biz={}",
                game.game_biz
            )
        }
        Variant::GenshinPy => {
            headers.push(("User-Agent", GENSHINPY_UA.into()));
            headers.push((
                "x-rpc-app_version",
                super::games::GENSHINPY_APP_VERSION.into(),
            ));
            headers.push(("x-rpc-client_type", "5".into()));
            lang_headers(&mut headers);
            headers.push(("DS", ds::genshinpy(now, rng)));
            format!(
                "https://api-os-takumi.mihoyo.com/binding/api/getUserGameRolesByCookie?game_biz={}",
                game.game_biz
            )
        }
    };
    HoyoRequest {
        method: Method::Get,
        url,
        headers,
    }
}

pub fn note_request(
    route: &NoteRoute,
    variant: Variant,
    role: &Role,
    cookie: &Cookie,
    now: u64,
    rng: &mut SplitMix,
) -> Result<HoyoRequest, HoyoError> {
    if !valid_uid(&role.uid) || !region_ok(&role.region) {
        return Err(HoyoError::Parse(
            "role with an unusable uid or region".into(),
        ));
    }
    let url = format!("{}?server={}&role_id={}", route.url, role.region, role.uid);
    let mut headers = vec![
        ("Accept", "application/json".to_string()),
        ("Cookie", cookie.header()),
    ];
    match variant {
        Variant::Starward => {
            headers.push(("User-Agent", STARWARD_UA.into()));
            headers.push(("Referer", REFERER.into()));
            headers.push(("x-rpc-channel", "google".into()));
            lang_headers(&mut headers);
        }
        Variant::GenshinPy => {
            headers.push(("User-Agent", GENSHINPY_UA.into()));
            lang_headers(&mut headers);
        }
    }
    headers.push(("x-rpc-app_version", route.app_version.into()));
    if let Some(ct) = route.client_type {
        headers.push(("x-rpc-client_type", ct.into()));
    }
    match route.ds {
        DsKind::None => {}
        DsKind::GenshinPy => headers.push(("DS", ds::genshinpy(now, rng))),
        DsKind::Web2 => headers.push(("DS", ds::web2(now, rng, &url))),
    }
    Ok(HoyoRequest {
        method: Method::Get,
        url,
        headers,
    })
}

pub fn route(game: &HoyolabGame, variant: Variant) -> &NoteRoute {
    match variant {
        Variant::Starward => &game.starward,
        Variant::GenshinPy => &game.genshinpy,
    }
}

/// Roles of `game` with one variant.
pub fn fetch_roles_with(
    http: &dyn HoyoHttp,
    game: &HoyolabGame,
    variant: Variant,
    cookie: &Cookie,
    now: u64,
    rng: &mut SplitMix,
) -> Result<Vec<Role>, HoyoError> {
    let req = roles_request(game, variant, cookie, now, rng);
    let data = call(http, &req)?.into_data()?;
    Ok(parse_roles(game, &data))
}

/// Roles of `game`, trying the remembered variant first. A "wrong cookie" answer also moves on
/// to the other variant here: the two ask for different cookie keys (`cookie_token_v2` and
/// `ltoken_v2`), so one of them may reject a cookie the other accepts.
pub fn fetch_roles(
    http: &dyn HoyoHttp,
    game: &HoyolabGame,
    cookie: &Cookie,
    prefer: Option<Variant>,
    now: u64,
    rng: &mut SplitMix,
) -> Result<(Vec<Role>, Variant), HoyoError> {
    let mut first_err: Option<HoyoError> = None;
    for variant in Variant::order(prefer) {
        match fetch_roles_with(http, game, variant, cookie, now, rng) {
            Ok(roles) => return Ok((roles, variant)),
            Err(e) => match e.class() {
                ErrorClass::Network | ErrorClass::RateLimited => return Err(e),
                _ => {
                    let keep_new = match &first_err {
                        None => true,
                        Some(old) => {
                            old.class() != ErrorClass::CookieInvalid
                                && e.class() == ErrorClass::CookieInvalid
                        }
                    };
                    if keep_new {
                        first_err = Some(e);
                    }
                }
            },
        }
    }
    Err(first_err.unwrap_or(HoyoError::Parse("no variant to try".into())))
}

/// The note of `role` with one variant.
pub fn fetch_note_with(
    http: &dyn HoyoHttp,
    game: &HoyolabGame,
    variant: Variant,
    role: &Role,
    cookie: &Cookie,
    now: u64,
    rng: &mut SplitMix,
) -> Result<Note, HoyoError> {
    let req = note_request(route(game, variant), variant, role, cookie, now, rng)?;
    let data = call(http, &req)?.into_data()?;
    parse_note(game.key, &role.uid, &data, now).map_err(HoyoError::Parse)
}

/// The note of `role`, trying the remembered variant first and the other one only when the
/// answer looks like the request itself was refused ([`HoyoError::try_other_variant`]). Returns
/// the variant that worked.
pub fn fetch_note(
    http: &dyn HoyoHttp,
    game: &HoyolabGame,
    role: &Role,
    cookie: &Cookie,
    prefer: Option<Variant>,
    now: u64,
    rng: &mut SplitMix,
) -> Result<(Note, Variant), HoyoError> {
    let mut first_err: Option<HoyoError> = None;
    for variant in Variant::order(prefer) {
        match fetch_note_with(http, game, variant, role, cookie, now, rng) {
            Ok(note) => return Ok((note, variant)),
            Err(e) if e.try_other_variant() => {
                first_err.get_or_insert(e);
            }
            Err(e) => return Err(e),
        }
    }
    Err(first_err.unwrap_or(HoyoError::Parse("no variant to try".into())))
}

#[cfg(test)]
pub(crate) mod testutil {
    use std::sync::Mutex;

    use super::*;

    type Responder = Box<dyn Fn(&HoyoRequest) -> Result<HttpResponse, String> + Send + Sync>;

    /// Answers every request with `responder` and keeps the requests.
    pub struct Fake {
        pub requests: Mutex<Vec<HoyoRequest>>,
        responder: Responder,
    }

    impl Fake {
        pub fn new(
            responder: impl Fn(&HoyoRequest) -> Result<HttpResponse, String> + Send + Sync + 'static,
        ) -> Fake {
            Fake {
                requests: Mutex::new(Vec::new()),
                responder: Box::new(responder),
            }
        }

        pub fn count(&self) -> usize {
            self.requests.lock().unwrap().len()
        }

        pub fn urls(&self) -> Vec<String> {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .map(|r| r.url.clone())
                .collect()
        }
    }

    impl HoyoHttp for Fake {
        fn send(&self, req: &HoyoRequest) -> Result<HttpResponse, String> {
            self.requests.lock().unwrap().push(req.clone());
            (self.responder)(req)
        }
    }

    pub fn ok(body: &str) -> Result<HttpResponse, String> {
        Ok(HttpResponse {
            status: 200,
            body: body.to_string(),
        })
    }

    pub fn status(code: u16) -> Result<HttpResponse, String> {
        Ok(HttpResponse {
            status: code,
            body: String::new(),
        })
    }

    pub fn cookie() -> Cookie {
        Cookie::parse("ltoken_v2=SECRETTOKEN; ltuid_v2=12345678; ltmid_v2=SECRETMID").unwrap()
    }

    pub fn role() -> Role {
        Role {
            uid: "800000001".into(),
            region: "os_asia".into(),
            nickname: "Trav".into(),
            level: 60,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::games::game_by_key;
    use super::testutil::*;
    use super::*;

    const GENSHIN_OK: &str = r#"{"retcode":0,"message":"OK","data":{"current_resin":120,"max_resin":200,"resin_recovery_time":"38400"}}"#;

    fn rng() -> SplitMix {
        SplitMix::seeded(1)
    }

    #[test]
    fn starward_request_has_no_ds_for_genshin_and_zzz_but_has_for_star_rail() {
        let c = cookie();
        let r = role();
        let hk4e = game_by_key("hk4e").unwrap();
        let req = note_request(
            &hk4e.starward,
            Variant::Starward,
            &r,
            &c,
            1_700_000_000,
            &mut rng(),
        )
        .unwrap();
        assert_eq!(
            req.url,
            "https://sg-act-public-api.hoyolab.com/event/game_record/app/genshin/api/dailyNote?server=os_asia&role_id=800000001"
        );
        assert_eq!(req.header("DS"), None);
        assert_eq!(req.header("x-rpc-client_type"), Some("5"));
        assert_eq!(req.header("x-rpc-app_version"), Some("4.24.0"));
        assert_eq!(req.header("Referer"), Some("https://act.hoyolab.com/"));
        assert!(
            req.header("Cookie")
                .unwrap()
                .contains("ltoken_v2=SECRETTOKEN")
        );

        let nap = game_by_key("nap").unwrap();
        let req = note_request(&nap.starward, Variant::Starward, &r, &c, 1, &mut rng()).unwrap();
        assert_eq!(req.header("DS"), None);
        assert_eq!(req.header("x-rpc-client_type"), None);

        let hsr = game_by_key("hkrpg").unwrap();
        let req = note_request(
            &hsr.starward,
            Variant::Starward,
            &r,
            &c,
            1_700_000_000,
            &mut rng(),
        )
        .unwrap();
        let sig = req.header("DS").unwrap();
        assert!(sig.starts_with("1700000000,"));
        // Signed over the sorted query of this very URL.
        let rnum: u32 = sig.split(',').nth(1).unwrap().parse().unwrap();
        assert_eq!(sig, ds::ds2(ds::SALT_WEB2, 1_700_000_000, rnum, &req.url));
    }

    #[test]
    fn genshinpy_request_is_signed_and_uses_its_own_urls() {
        let hsr = game_by_key("hkrpg").unwrap();
        let req = note_request(
            &hsr.genshinpy,
            Variant::GenshinPy,
            &role(),
            &cookie(),
            1_700_000_000,
            &mut rng(),
        )
        .unwrap();
        assert_eq!(
            req.url,
            "https://bbs-api-os.hoyolab.com/game_record/hkrpg/api/note?server=os_asia&role_id=800000001"
        );
        assert_eq!(req.header("x-rpc-app_version"), Some("1.5.0"));
        let sig = req.header("DS").unwrap();
        let parts: Vec<&str> = sig.split(',').collect();
        assert_eq!(
            parts[2],
            ds::md5_hex(&format!(
                "salt={}&t=1700000000&r={}",
                ds::SALT_GENSHINPY,
                parts[1]
            ))
        );
    }

    #[test]
    fn bad_role_never_reaches_a_url() {
        let hk4e = game_by_key("hk4e").unwrap();
        let mut r = role();
        r.uid = "1&x=2".into();
        assert!(
            note_request(
                &hk4e.starward,
                Variant::Starward,
                &r,
                &cookie(),
                1,
                &mut rng()
            )
            .is_err()
        );
        let mut r = role();
        r.region = "os/asia".into();
        assert!(
            note_request(
                &hk4e.starward,
                Variant::Starward,
                &r,
                &cookie(),
                1,
                &mut rng()
            )
            .is_err()
        );
    }

    #[test]
    fn starward_wins_when_it_works_and_is_remembered() {
        let hk4e = game_by_key("hk4e").unwrap();
        let fake = Fake::new(|_| ok(GENSHIN_OK));
        let (note, v) = fetch_note(&fake, hk4e, &role(), &cookie(), None, 100, &mut rng()).unwrap();
        assert_eq!(v, Variant::Starward);
        assert_eq!(note.stamina, (120, 200));
        assert_eq!(fake.count(), 1);
        // A remembered genshin.py variant is asked first.
        let fake = Fake::new(|_| ok(GENSHIN_OK));
        let (_, v) = fetch_note(
            &fake,
            hk4e,
            &role(),
            &cookie(),
            Some(Variant::GenshinPy),
            100,
            &mut rng(),
        )
        .unwrap();
        assert_eq!(v, Variant::GenshinPy);
        assert!(fake.urls()[0].starts_with("https://sg-public-api.hoyolab.com/"));
    }

    #[test]
    fn falls_back_when_the_request_looks_refused() {
        let hk4e = game_by_key("hk4e").unwrap();
        for first in [
            status(403),
            ok("<html>"),
            ok(r#"{"retcode":-10001,"message":"Malformed request","data":null}"#),
        ] {
            let first = std::sync::Mutex::new(Some(first));
            let fake = Fake::new(move |req| {
                if req.url.contains("/app/genshin/") {
                    first.lock().unwrap().take().unwrap_or_else(|| status(500))
                } else {
                    ok(GENSHIN_OK)
                }
            });
            let (_, v) =
                fetch_note(&fake, hk4e, &role(), &cookie(), None, 100, &mut rng()).unwrap();
            assert_eq!(v, Variant::GenshinPy);
            assert_eq!(fake.count(), 2);
        }
    }

    #[test]
    fn clear_answers_do_not_fall_back() {
        let hk4e = game_by_key("hk4e").unwrap();
        for (body, class) in [
            (
                r#"{"retcode":10001,"message":"x","data":null}"#,
                ErrorClass::CookieInvalid,
            ),
            (
                r#"{"retcode":10101,"message":"x","data":null}"#,
                ErrorClass::RateLimited,
            ),
            (
                r#"{"retcode":-500004,"message":"x","data":null}"#,
                ErrorClass::RateLimited,
            ),
            (
                r#"{"retcode":10102,"message":"x","data":null}"#,
                ErrorClass::NotesNotPublic,
            ),
            (
                r#"{"retcode":10104,"message":"x","data":null}"#,
                ErrorClass::NotesDenied,
            ),
        ] {
            let fake = Fake::new(move |_| ok(body));
            let err =
                fetch_note(&fake, hk4e, &role(), &cookie(), None, 100, &mut rng()).unwrap_err();
            assert_eq!(err.class(), class);
            assert_eq!(fake.count(), 1, "{body}");
        }
        let fake = Fake::new(|_| Err("connection refused".into()));
        let err = fetch_note(&fake, hk4e, &role(), &cookie(), None, 100, &mut rng()).unwrap_err();
        assert!(matches!(err, HoyoError::Network(_)));
        assert_eq!(fake.count(), 1);
    }

    #[test]
    fn both_variants_failing_reports_the_first_error() {
        let hk4e = game_by_key("hk4e").unwrap();
        let fake = Fake::new(|req| {
            if req.url.contains("/app/genshin/") {
                status(404)
            } else {
                status(502)
            }
        });
        let err = fetch_note(&fake, hk4e, &role(), &cookie(), None, 100, &mut rng()).unwrap_err();
        assert_eq!(err, HoyoError::Status(404));
        assert_eq!(fake.count(), 2);
    }

    #[test]
    fn roles_are_filtered_by_game_and_sorted_by_level() {
        let hk4e = game_by_key("hk4e").unwrap();
        let body = r#"{"retcode":0,"message":"OK","data":{"list":[
            {"game_biz":"hk4e_global","region":"os_asia","game_uid":"800000001","nickname":"A","level":40,"region_name":"Asia"},
            {"game_biz":"hk4e_global","region":"os_euro","game_uid":"700000002","nickname":"B","level":"60","region_name":"Europe"},
            {"game_biz":"hkrpg_global","region":"prod_official_asia","game_uid":"800000003","nickname":"C","level":70},
            {"game_biz":"hk4e_global","region":"os asia","game_uid":"800000004","nickname":"D","level":99},
            {"game_biz":"hk4e_global","region":"os_asia","game_uid":"not-a-uid","nickname":"E","level":99}
        ]}}"#;
        let fake = Fake::new(move |_| ok(body));
        let (roles, v) = fetch_roles(&fake, hk4e, &cookie(), None, 1, &mut rng()).unwrap();
        assert_eq!(v, Variant::Starward);
        assert_eq!(
            roles.iter().map(|r| r.uid.as_str()).collect::<Vec<_>>(),
            ["700000002", "800000001"]
        );
        assert_eq!(roles[0].level, 60);
        assert!(fake.urls()[0].contains("game_biz=hk4e_global"));
    }

    #[test]
    fn roles_try_the_other_style_even_for_a_cookie_error() {
        let hk4e = game_by_key("hk4e").unwrap();
        let fake = Fake::new(|req| {
            if req.url.contains("ByCookieToken") {
                ok(r#"{"retcode":-100,"message":"login","data":null}"#)
            } else {
                ok(
                    r#"{"retcode":0,"message":"OK","data":{"list":[{"game_biz":"hk4e_global","region":"os_asia","game_uid":"800000001","nickname":"A","level":1}]}}"#,
                )
            }
        });
        let (roles, v) = fetch_roles(&fake, hk4e, &cookie(), None, 1, &mut rng()).unwrap();
        assert_eq!(v, Variant::GenshinPy);
        assert_eq!(roles.len(), 1);
        assert!(fake.requests.lock().unwrap()[1].header("DS").is_some());
        // Both refuse the cookie: the cookie error is what the user sees.
        let fake = Fake::new(|req| {
            if req.url.contains("ByCookieToken") {
                ok(r#"{"retcode":-100,"message":"login","data":null}"#)
            } else {
                status(500)
            }
        });
        let err = fetch_roles(&fake, hk4e, &cookie(), None, 1, &mut rng()).unwrap_err();
        assert_eq!(err.class(), ErrorClass::CookieInvalid);
    }

    #[test]
    fn retcode_classes() {
        assert_eq!(classify(5003), ErrorClass::Geetest);
        assert_eq!(classify(-5003), ErrorClass::AlreadyClaimed);
        for c in [10035, 10041, 1034] {
            assert_eq!(classify(c), ErrorClass::Geetest);
        }
        assert_eq!(classify(0), ErrorClass::Other);
    }

    #[test]
    fn redact_hides_cookie_values_and_uids() {
        let t = "error for https://h/p?server=os_asia&role_id=800000001&x=1 with ltoken_v2=SECRETTOKEN; ltuid_v2=123 and LTMID_V2=Q";
        let r = redact(t);
        for secret in ["800000001", "SECRETTOKEN", "123 ", "=Q"] {
            assert!(!r.contains(secret), "{r}");
        }
        assert!(r.contains("server=os_asia"));
        let e = HoyoError::Network("failed role_id=800000001".into());
        assert!(!e.to_string().contains("800000001"));
        assert!(
            !format!(
                "{:?}",
                note_request(
                    &game_by_key("hk4e").unwrap().starward,
                    Variant::Starward,
                    &role(),
                    &cookie(),
                    1,
                    &mut rng()
                )
                .unwrap()
            )
            .contains("SECRET")
        );
    }

    #[test]
    fn envelope_reads_numbers_and_strings() {
        let r = HttpResponse {
            status: 200,
            body: r#"{"retcode":"-5003","message":"m"}"#.into(),
        };
        let e = parse_envelope(&r).unwrap();
        assert_eq!((e.retcode, e.data), (-5003, Value::Null));
        assert!(matches!(
            parse_envelope(&HttpResponse {
                status: 200,
                body: "{}".into()
            }),
            Err(HoyoError::Parse(_))
        ));
    }
}
