//! The daily check-in: read `/info`, and only when today is still open `POST /sign`.
//!
//! HoYoLAB may answer a sign request with a captcha (Geetest). That is never solved here: the
//! result is [`CheckInResult::NeedsVerification`] and the user checks in by hand. Source:
//! genshin.py `client/components/daily.py` and `errors.py` (`check_for_geetest`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::client::{ErrorClass, HoyoError, HoyoHttp, HoyoRequest, Method, call, classify, redact};
use super::cookie::Cookie;
use super::games::HoyolabGame;

const LANG: &str = "en-us";
const REFERER: &str = "https://act.hoyolab.com/";
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/58.0.3029.110 Safari/537.36";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CheckInResult {
    /// Signed in just now. `total_days` is the month's count after it, when known.
    Done { total_days: Option<u32> },
    /// Today was already done (by hand, or by an earlier run).
    AlreadyDone,
    /// HoYoLAB wants a captcha: check in by hand today.
    NeedsVerification,
    /// The cookie is rejected.
    CookieExpired,
    /// Anything else; the text is already redacted. Not stored: the next attempt is allowed.
    Failed(String),
}

impl CheckInResult {
    /// A result that settles today: no more attempts until the next server day.
    pub fn settles_the_day(&self) -> bool {
        !matches!(self, CheckInResult::Failed(_))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Info,
    Sign,
}

fn request(game: &HoyolabGame, cookie: &Cookie, step: Step) -> HoyoRequest {
    let (method, path) = match step {
        Step::Info => (Method::Get, "info"),
        Step::Sign => (Method::Post, "sign"),
    };
    HoyoRequest {
        method,
        url: format!(
            "{}/{path}?act_id={}&lang={LANG}",
            game.sign_base, game.act_id
        ),
        headers: vec![
            ("Accept", "application/json".to_string()),
            ("Cookie", cookie.header()),
            ("User-Agent", USER_AGENT.into()),
            ("Referer", REFERER.into()),
            ("x-rpc-signgame", game.signgame.into()),
        ],
    }
}

/// genshin.py `check_for_geetest`, applied to a whole response body: a captcha retcode, or a
/// `gt_result` (or the data itself when there is none) with a non-zero `risk_code` and a
/// `gt` and `challenge` to solve. A missing `risk_code` or `success` counts as non-zero, like
/// in the source; a response with none of these fields is not a captcha.
pub fn needs_geetest(root: &Value) -> bool {
    if let Some(code) = root.get("retcode").and_then(Value::as_i64)
        && classify(code) == ErrorClass::Geetest
    {
        return true;
    }
    let Some(data) = root
        .get("data")
        .filter(|d| d.as_object().is_some_and(|o| !o.is_empty()))
    else {
        return false;
    };
    let gt_result = data.get("gt_result").unwrap_or(data);
    if gt_result.as_object().is_none_or(|o| o.is_empty()) {
        return false;
    }
    let non_empty = |k: &str| {
        gt_result
            .get(k)
            .is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty()) || v.is_number())
    };
    let is_zero = |k: &str| gt_result.get(k).and_then(Value::as_i64) == Some(0);
    !is_zero("risk_code") && non_empty("gt") && non_empty("challenge") && !is_zero("success")
}

/// `/info`: is today signed, and how many days this month. Read only.
pub fn check_info(
    http: &dyn HoyoHttp,
    game: &HoyolabGame,
    cookie: &Cookie,
) -> Result<(bool, u32), HoyoError> {
    let data = call(http, &request(game, cookie, Step::Info))?.into_data()?;
    let signed = match data.get("is_sign") {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64() == Some(1),
        _ => return Err(HoyoError::Parse("info without is_sign".into())),
    };
    let days = data
        .get("total_sign_day")
        .and_then(Value::as_u64)
        .and_then(|d| u32::try_from(d).ok())
        .unwrap_or(0);
    Ok((signed, days))
}

fn failed(e: &HoyoError) -> CheckInResult {
    match e.class() {
        ErrorClass::CookieInvalid => CheckInResult::CookieExpired,
        ErrorClass::Geetest => CheckInResult::NeedsVerification,
        ErrorClass::AlreadyClaimed => CheckInResult::AlreadyDone,
        _ => CheckInResult::Failed(redact(&e.to_string())),
    }
}

/// One check-in for `game`: info first, sign only when today is open.
pub fn run_check_in(http: &dyn HoyoHttp, game: &HoyolabGame, cookie: &Cookie) -> CheckInResult {
    let (signed, days) = match check_info(http, game, cookie) {
        Ok(v) => v,
        Err(e) => return failed(&e),
    };
    if signed {
        return CheckInResult::AlreadyDone;
    }
    let env = match call(http, &request(game, cookie, Step::Sign)) {
        Ok(env) => env,
        Err(e) => return failed(&e),
    };
    // Rebuild the root so the captcha check sees exactly what the server sent.
    let root =
        serde_json::json!({"retcode": env.retcode, "message": env.message, "data": env.data});
    if needs_geetest(&root) {
        return CheckInResult::NeedsVerification;
    }
    match env.into_data() {
        Ok(_) => CheckInResult::Done {
            total_days: Some(days + 1),
        },
        Err(e) => failed(&e),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::client::testutil::*;
    use super::super::games::game_by_key;
    use super::*;

    const INFO_OPEN: &str = r#"{"retcode":0,"message":"OK","data":{"total_sign_day":4,"today":"2026-12-08","is_sign":false,"first_bind":false}}"#;
    const INFO_DONE: &str =
        r#"{"retcode":0,"message":"OK","data":{"total_sign_day":5,"is_sign":true}}"#;

    /// info answers `info`, every POST gets `sign`.
    fn server(info: &'static str, sign: &'static str) -> Fake {
        Fake::new(move |req| match req.method {
            Method::Get => ok(info),
            Method::Post => ok(sign),
        })
    }

    fn run(f: &Fake) -> CheckInResult {
        run_check_in(f, game_by_key("hkrpg").unwrap(), &cookie())
    }

    fn posts(f: &Fake) -> usize {
        f.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.method == Method::Post)
            .count()
    }

    #[test]
    fn already_signed_today_never_posts() {
        let f = server(INFO_DONE, "unused");
        assert_eq!(run(&f), CheckInResult::AlreadyDone);
        assert_eq!(posts(&f), 0);
    }

    #[test]
    fn open_day_signs_once() {
        let f = server(
            INFO_OPEN,
            r#"{"retcode":0,"message":"OK","data":{"code":"ok"}}"#,
        );
        assert_eq!(
            run(&f),
            CheckInResult::Done {
                total_days: Some(5)
            }
        );
        assert_eq!(posts(&f), 1);
        let reqs = f.requests.lock().unwrap();
        assert_eq!(
            reqs[1].url,
            "https://sg-public-api.hoyolab.com/event/luna/hkrpg/os/sign?act_id=e202303301540311&lang=en-us"
        );
        assert_eq!(reqs[1].header("x-rpc-signgame"), Some("hkrpg"));
        assert_eq!(reqs[1].header("Referer"), Some("https://act.hoyolab.com/"));
        assert!(
            reqs[1]
                .header("Cookie")
                .unwrap()
                .contains("ltuid_v2=12345678")
        );
        assert_eq!(reqs[1].header("DS"), None);
    }

    #[test]
    fn minus_5003_means_already_claimed() {
        let f = server(
            INFO_OPEN,
            r#"{"retcode":-5003,"message":"Traveler, you've already checked in today","data":null}"#,
        );
        assert_eq!(run(&f), CheckInResult::AlreadyDone);
    }

    #[test]
    fn geetest_by_retcode_is_not_solved() {
        for code in [10035, 5003, 10041, 1034] {
            let body: &'static str = Box::leak(
                format!(r#"{{"retcode":{code},"message":"x","data":null}}"#).into_boxed_str(),
            );
            let f = server(INFO_OPEN, body);
            assert_eq!(run(&f), CheckInResult::NeedsVerification, "{code}");
            assert_eq!(posts(&f), 1);
        }
    }

    #[test]
    fn geetest_by_gt_result_with_retcode_zero() {
        let nested = r#"{"retcode":0,"message":"OK","data":{"code":"","risk_code":5001,"gt":"abc","challenge":"def","success":1,"is_risk":true,"gt_result":{"risk_code":5001,"gt":"abc","challenge":"def","success":1,"is_risk":true}}}"#;
        assert_eq!(
            run(&server(INFO_OPEN, nested)),
            CheckInResult::NeedsVerification
        );
        let flat = r#"{"retcode":0,"message":"OK","data":{"risk_code":375,"gt":"abc","challenge":"def","success":1}}"#;
        assert_eq!(
            run(&server(INFO_OPEN, flat)),
            CheckInResult::NeedsVerification
        );
    }

    #[test]
    fn a_normal_success_is_not_a_geetest() {
        // No captcha fields at all, empty data, and a risk_code of 0.
        for body in [
            r#"{"retcode":0,"message":"OK","data":{"code":"ok"}}"#,
            r#"{"retcode":0,"message":"OK","data":{}}"#,
            r#"{"retcode":0,"message":"OK","data":null}"#,
            r#"{"retcode":0,"message":"OK","data":{"gt_result":{"risk_code":0,"gt":"","challenge":"","success":0}}}"#,
            r#"{"retcode":0,"message":"OK","data":{"risk_code":0,"gt":"abc","challenge":"def","success":1}}"#,
        ] {
            assert!(
                !needs_geetest(&serde_json::from_str(body).unwrap()),
                "{body}"
            );
            assert!(
                matches!(run(&server(INFO_OPEN, body)), CheckInResult::Done { .. }),
                "{body}"
            );
        }
        // gt and challenge present but success 0: the captcha was already passed.
        assert!(!needs_geetest(
            &json!({"retcode":0,"data":{"risk_code":5001,"gt":"a","challenge":"b","success":0}})
        ));
    }

    #[test]
    fn bad_cookie_network_and_junk() {
        let f = server(r#"{"retcode":-100,"message":"login","data":null}"#, "");
        assert_eq!(run(&f), CheckInResult::CookieExpired);
        assert_eq!(posts(&f), 0);
        let f = Fake::new(|_| Err("timeout role_id=800000001".into()));
        let r = run(&f);
        assert!(matches!(&r, CheckInResult::Failed(m) if !m.contains("800000001")));
        assert!(!r.settles_the_day());
        assert!(matches!(
            run(&server("<html>", "")),
            CheckInResult::Failed(_)
        ));
        assert!(matches!(
            run(&server(r#"{"retcode":0,"data":{"nope":1}}"#, "")),
            CheckInResult::Failed(_)
        ));
        let f = server(INFO_OPEN, r#"{"retcode":-1,"message":"boom","data":null}"#);
        assert!(matches!(run(&f), CheckInResult::Failed(m) if m.contains("-1")));
    }

    #[test]
    fn info_alone_signs_nothing() {
        let f = server(INFO_OPEN, "unused");
        let g = game_by_key("hk4e").unwrap();
        assert_eq!(check_info(&f, g, &cookie()).unwrap(), (false, 4));
        assert_eq!(posts(&f), 0);
        assert_eq!(
            f.urls()[0],
            "https://sg-hk4e-api.hoyolab.com/event/sol/info?act_id=e202102251931481&lang=en-us"
        );
    }
}
